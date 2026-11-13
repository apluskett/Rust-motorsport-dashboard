//! Snapshot capture: the last minute of race data and predictions, kept in
//! memory so the dashboard's "Capture snapshot" buttons can save the last
//! N seconds to the database.
//!
//! ```text
//! /ingest timing_update, track_status ──┐
//!                                       ├─> RingBuffer (last RETAIN seconds)
//! simulation runner predictions ────────┘        │
//!                     POST /snapshots {seconds} ─┴─> state_snapshots row,
//!                                                    trigger_reason = 'capture'
//! ```
//!
//! "Last N seconds" is wall-clock time on the backend: what an operator
//! watched on the dashboard just before pressing the button. In a replay
//! at 10x speed, 15 seconds therefore holds about 150 seconds of race.
//!
//! Captures are saved with `trigger_reason = 'capture'`, so they can be
//! told apart from the `'periodic'` row written for every timing update.
//! That flag is what the data lake export (Sprint 9) selects on.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::broadcast::{self, error::RecvError};

/// How far back a capture can reach, unless SNAPSHOT_RETAIN_S says otherwise.
/// Matches the longest button on the dashboard.
pub const DEFAULT_RETAIN_S: u64 = 60;
/// Hard cap on buffered entries, so a flood of updates can't grow memory
/// without bound. A full 20-car race at 10x replay is well under this.
const MAX_ENTRIES: usize = 50_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    TimingUpdate,
    TrackStatus,
    Prediction,
}

#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    /// When the backend received or made it, Unix milliseconds.
    pub received_at_ms: u64,
    pub kind: EntryKind,
    /// The message payload as it arrived (timing, track status) or the
    /// prediction exactly as browsers got it.
    pub data: Value,
}

/// Entries in arrival order, oldest dropped once they are older than the
/// retention window or the buffer is full.
#[derive(Debug)]
pub struct RingBuffer {
    retain_ms: u64,
    max_entries: usize,
    entries: VecDeque<Entry>,
}

impl RingBuffer {
    pub fn new(retain: Duration, max_entries: usize) -> Self {
        Self {
            retain_ms: retain.as_millis() as u64,
            max_entries,
            entries: VecDeque::new(),
        }
    }

    /// The longest window a capture may ask for, in seconds.
    pub fn retain_s(&self) -> u64 {
        self.retain_ms / 1000
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn push_at(&mut self, now_ms: u64, kind: EntryKind, data: Value) {
        self.entries.push_back(Entry {
            received_at_ms: now_ms,
            kind,
            data,
        });
        let oldest_kept = now_ms.saturating_sub(self.retain_ms);
        while self
            .entries
            .front()
            .is_some_and(|e| e.received_at_ms < oldest_kept)
            || self.entries.len() > self.max_entries
        {
            self.entries.pop_front();
        }
    }

    /// Everything received in the `seconds` before `now_ms`, oldest first.
    pub fn window_at(&self, now_ms: u64, seconds: u64) -> Vec<Entry> {
        let from = now_ms.saturating_sub(seconds.saturating_mul(1000));
        self.entries
            .iter()
            .filter(|e| e.received_at_ms >= from)
            .cloned()
            .collect()
    }
}

/// The buffer shared by the ingest handler, the prediction recorder and
/// the capture endpoint. A std mutex: every hold is a short, await-free
/// push or copy.
#[derive(Debug, Clone)]
pub struct Snapshots(Arc<Mutex<RingBuffer>>);

impl Snapshots {
    pub fn new(retain: Duration) -> Self {
        Self(Arc::new(Mutex::new(RingBuffer::new(retain, MAX_ENTRIES))))
    }

    /// SNAPSHOT_RETAIN_S, or DEFAULT_RETAIN_S when unset or not a number.
    pub fn from_env() -> Self {
        let seconds = std::env::var("SNAPSHOT_RETAIN_S")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&s| s > 0)
            .unwrap_or(DEFAULT_RETAIN_S);
        Self::new(Duration::from_secs(seconds))
    }

    fn lock(&self) -> MutexGuard<'_, RingBuffer> {
        // A panic mid-push leaves the buffer usable; keep going with it.
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn record(&self, kind: EntryKind, data: Value) {
        self.lock().push_at(now_ms(), kind, data);
    }

    pub fn retain_s(&self) -> u64 {
        self.lock().retain_s()
    }

    pub fn window(&self, seconds: u64) -> Vec<Entry> {
        self.lock().window_at(now_ms(), seconds)
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Copy every prediction the runner broadcasts into the buffer. Takes a
/// receiver made before the runner starts, so the first one isn't missed.
pub async fn record_predictions(
    snapshots: Snapshots,
    mut predictions: broadcast::Receiver<Arc<str>>,
) {
    loop {
        match predictions.recv().await {
            Ok(json) => match serde_json::from_str::<Value>(&json) {
                Ok(value) => snapshots.record(EntryKind::Prediction, value),
                Err(error) => eprintln!("Snapshot buffer skipped a prediction: {error}"),
            },
            Err(RecvError::Lagged(skipped)) => {
                eprintln!("Snapshot buffer fell behind; {skipped} predictions not buffered");
            }
            Err(RecvError::Closed) => break,
        }
    }
}

/// How many of each kind a capture holds.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub timing_updates: usize,
    pub track_status: usize,
    pub predictions: usize,
}

pub fn counts(entries: &[Entry]) -> Counts {
    let mut counts = Counts::default();
    for entry in entries {
        match entry.kind {
            EntryKind::TimingUpdate => counts.timing_updates += 1,
            EntryKind::TrackStatus => counts.track_status += 1,
            EntryKind::Prediction => counts.predictions += 1,
        }
    }
    counts
}

/// The JSON saved in `state_snapshots.state` for one capture. Entries stay
/// in arrival order so a capture can be replayed as it happened.
pub fn capture_document(window_s: u64, requested_at_ms: u64, entries: &[Entry]) -> Value {
    json!({
        "kind": "capture",
        "window_s": window_s,
        "requested_at_ms": requested_at_ms,
        "first_at_ms": entries.first().map(|e| e.received_at_ms),
        "last_at_ms": entries.last().map(|e| e.received_at_ms),
        "counts": counts(entries),
        "entries": entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(retain_s: u64, max: usize) -> RingBuffer {
        RingBuffer::new(Duration::from_secs(retain_s), max)
    }

    #[test]
    fn old_entries_fall_out_of_the_window() {
        let mut b = buffer(60, 100);
        b.push_at(1_000, EntryKind::TimingUpdate, json!(1));
        b.push_at(30_000, EntryKind::TimingUpdate, json!(2));
        b.push_at(70_000, EntryKind::Prediction, json!(3));
        // 1_000 is more than 60 s before 70_000; 30_000 isn't.
        assert_eq!(b.len(), 2);
        assert_eq!(b.window_at(70_000, 60)[0].data, json!(2));
    }

    #[test]
    fn window_returns_only_the_last_n_seconds_oldest_first() {
        let mut b = buffer(60, 100);
        for (t, n) in [(10_000, 1), (50_000, 2), (55_000, 3), (59_000, 4)] {
            b.push_at(t, EntryKind::TimingUpdate, json!(n));
        }
        let got: Vec<Value> = b
            .window_at(60_000, 10)
            .into_iter()
            .map(|e| e.data)
            .collect();
        assert_eq!(got, vec![json!(2), json!(3), json!(4)]);
        assert_eq!(b.window_at(60_000, 60).len(), 4);
    }

    #[test]
    fn a_full_buffer_drops_the_oldest() {
        let mut b = buffer(60, 3);
        for n in 0..5 {
            b.push_at(1_000 + n, EntryKind::TimingUpdate, json!(n));
        }
        let got: Vec<Value> = b.window_at(2_000, 60).into_iter().map(|e| e.data).collect();
        assert_eq!(got, vec![json!(2), json!(3), json!(4)]);
    }

    #[test]
    fn retain_seconds_is_the_longest_capture() {
        assert_eq!(buffer(60, 10).retain_s(), 60);
    }

    #[test]
    fn capture_document_counts_each_kind_and_keeps_order() {
        let entries = vec![
            Entry {
                received_at_ms: 100,
                kind: EntryKind::TimingUpdate,
                data: json!({"driver_number": 4}),
            },
            Entry {
                received_at_ms: 150,
                kind: EntryKind::TrackStatus,
                data: json!({"status": "safety_car"}),
            },
            Entry {
                received_at_ms: 200,
                kind: EntryKind::Prediction,
                data: json!({"type": "prediction"}),
            },
        ];
        let doc = capture_document(15, 210, &entries);
        assert_eq!(doc["kind"], "capture");
        assert_eq!(doc["window_s"], 15);
        assert_eq!(doc["first_at_ms"], 100);
        assert_eq!(doc["last_at_ms"], 200);
        assert_eq!(
            doc["counts"],
            json!({"timing_updates": 1, "track_status": 1, "predictions": 1})
        );
        assert_eq!(doc["entries"][1]["kind"], "track_status");
        assert_eq!(doc["entries"][2]["data"]["type"], "prediction");
    }

    #[tokio::test]
    async fn broadcast_predictions_are_buffered() {
        let snapshots = Snapshots::new(Duration::from_secs(60));
        let (tx, rx) = broadcast::channel(4);
        let task = tokio::spawn(record_predictions(snapshots.clone(), rx));
        tx.send(Arc::from(r#"{"type":"prediction","lap":3}"#))
            .unwrap();
        drop(tx);
        task.await.unwrap();
        let window = snapshots.window(60);
        assert_eq!(window.len(), 1);
        assert_eq!(window[0].kind, EntryKind::Prediction);
        assert_eq!(window[0].data["lap"], 3);
    }
}
