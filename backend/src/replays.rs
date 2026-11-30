//! Historic mode: a viewer's own race file, played back privately.
//!
//! The dashboard's settings let a viewer swap the live feed for a race
//! they bring (BYOD). Each upload becomes a [`Replay`]: its own [`Feed`]
//! (so its own `LiveRace`), played at the chosen speed through the same
//! grid builder, tyre fit and Monte Carlo engine as the live race, with
//! its records broadcast to that viewer only.
//!
//! Kept apart from the live race on purpose:
//! - nothing is written to Postgres or the predictions file (it isn't this
//!   weekend's data, and the viewer's file may be anything);
//! - the live `AppState::live`, its triggers and its runner are never
//!   touched, so a replay can't disturb race-day predictions;
//! - at most [`MAX_REPLAYS`] run at once, each with fewer iterations than
//!   live, so replays can't starve the live simulation of CPU.
//!
//! Two upload formats: contract messages (one envelope per line, e.g. from
//! `replay.py export`), replayed as they are, or a raw F1 capture
//! (`captures/*.jsonl`), which only the Python ingestion service may shape
//! (CONVENTIONS.md), so it goes to ingestion's `/shape` first.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use chrono::DateTime;
use serde::Serialize;
use tokio::sync::{Mutex, RwLock, broadcast};

use crate::race_state::feed::{Applied, Feed};
use crate::race_state::state::RaceMessage;
use crate::simulation::runner::{
    Hold, LatestRun, RunInputs, RunnerSettings, board_record, hold, run_once,
};

/// Replays running at once, across every viewer.
pub const MAX_REPLAYS: usize = 4;
/// Monte Carlo iterations per replay run (live uses SIM_ITERATIONS).
const REPLAY_ITERATIONS: u32 = 3_000;
/// How often the replay steps the feed and updates the board.
const TICK: Duration = Duration::from_millis(250);
/// Least time between simulation runs, in wall time.
const SIM_INTERVAL: Duration = Duration::from_millis(1_000);
/// A quiet stretch in the file longer than this (feed time) is skipped:
/// the hour before a race, a long red flag.
const MAX_GAP_MS: i64 = 20_000;
/// A finished replay with nobody watching is dropped after this long.
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
/// Speed until lights out in a race: the build-up (often an hour in a
/// capture) isn't what anyone uploads a race to watch.
const PRE_START_SPEED: f64 = 600.0;
/// Speeds a viewer may pick (1 = real time).
pub const SPEEDS: [u32; 5] = [1, 5, 10, 30, 60];

/// What the upload turned out to be, for the viewer's confirmation.
#[derive(Debug, Clone, Serialize)]
pub struct ReplayInfo {
    pub id: u64,
    pub event_name: Option<String>,
    pub session_type: Option<String>,
    pub season: Option<u32>,
    /// Messages accepted, and rejected (as the ingest handler would).
    pub messages: usize,
    pub rejected: usize,
    pub speed: u32,
    /// "messages" or "capture".
    pub format: &'static str,
}

struct Replay {
    info: ReplayInfo,
    records: broadcast::Sender<Arc<str>>,
    latest: RwLock<Option<Arc<str>>>,
    /// The circuit's `track_outline` frame, once the file has given one.
    outline: RwLock<Option<Arc<str>>>,
    /// Viewers connected now.
    viewers: AtomicU64,
    /// Cars the viewers chose, for the strategy comparison.
    watched: std::sync::Mutex<Vec<u32>>,
}

/// Every replay running, by id.
#[derive(Clone, Default)]
pub struct Replays {
    running: Arc<Mutex<HashMap<u64, Arc<Replay>>>>,
    next_id: Arc<AtomicU64>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReplayError {
    /// Neither format, or nothing usable in it.
    Unreadable(String),
    /// A raw capture, and ingestion couldn't shape it.
    ShaperUnavailable(String),
    TooMany,
}

impl std::fmt::Display for ReplayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreadable(why) => write!(f, "{why}"),
            Self::ShaperUnavailable(why) => write!(
                f,
                "raw F1 captures are shaped by the ingestion service, which isn't reachable ({why}); \
                 upload contract messages instead (replay.py export)"
            ),
            Self::TooMany => write!(
                f,
                "{MAX_REPLAYS} historic replays are already running; try again shortly"
            ),
        }
    }
}

/// Which format a file is, from its first line that parses.
#[derive(Debug, PartialEq, Eq)]
pub enum Format {
    /// Contract envelopes: `{"v": 1, "type": ..., "payload": ...}`.
    Messages,
    /// A capture from fastf1_client.py: `{"recv": ..., "kind": ..., "msg": ...}`.
    Capture,
}

pub fn detect(body: &str) -> Option<Format> {
    body.lines()
        .filter(|l| !l.trim().is_empty())
        .take(20)
        .find_map(|line| {
            let value: serde_json::Value = serde_json::from_str(line).ok()?;
            let obj = value.as_object()?;
            if obj.contains_key("v") && obj.contains_key("type") && obj.contains_key("payload") {
                Some(Format::Messages)
            } else if obj.contains_key("recv") && obj.contains_key("kind") {
                Some(Format::Capture)
            } else {
                None
            }
        })
}

/// A message and when it was sent (feed time, epoch ms).
struct Timed {
    at_ms: Option<i64>,
    message: RaceMessage,
}

/// Every line that parses as an envelope, with its time. A full dry run
/// through a fresh `Feed` counts what the backend would accept.
fn parse(body: &str) -> Result<(Vec<Timed>, ReplayInfo), ReplayError> {
    let mut messages = Vec::new();
    let mut dry = Feed::default();
    let (mut accepted, mut rejected) = (0, 0);
    let mut first_session = None;
    for line in body.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(message) = serde_json::from_str::<RaceMessage>(line) else {
            rejected += 1;
            continue;
        };
        let at_ms = DateTime::parse_from_rfc3339(&message.sent_at)
            .ok()
            .map(|t| t.timestamp_millis());
        match dry.apply(message.clone()) {
            Ok(applied) => {
                accepted += 1;
                if matches!(applied, Applied::Session { .. })
                    && first_session.is_none()
                    && let Some(meta) = &dry.live.session
                {
                    first_session = Some(meta.clone());
                }
                messages.push(Timed { at_ms, message });
            }
            Err(_) => rejected += 1,
        }
    }
    let Some(session) = first_session else {
        return Err(ReplayError::Unreadable(
            "no session_start in that file: nothing to replay".into(),
        ));
    };
    // The session the file ends on is what the viewer came for.
    let last = dry.live.session.clone().unwrap_or(session);
    Ok((
        messages,
        ReplayInfo {
            id: 0,
            event_name: Some(last.event_name),
            session_type: Some(last.session_type),
            season: Some(last.season),
            messages: accepted,
            rejected,
            speed: 0,
            format: "messages",
        },
    ))
}

/// Ask ingestion to shape a raw capture into contract messages.
async fn shape(shaper_url: &str, body: String) -> Result<String, ReplayError> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| ReplayError::ShaperUnavailable(e.to_string()))?;
    let reply = client
        .post(shaper_url)
        .body(body)
        .send()
        .await
        .map_err(|e| ReplayError::ShaperUnavailable(e.to_string()))?;
    let status = reply.status();
    let text = reply
        .text()
        .await
        .map_err(|e| ReplayError::ShaperUnavailable(e.to_string()))?;
    if status.is_success() {
        Ok(text)
    } else {
        Err(ReplayError::Unreadable(text))
    }
}

impl Replays {
    /// Start a replay of `body`. `shaper_url` is ingestion's `/shape`.
    pub async fn start(
        &self,
        body: String,
        speed: u32,
        shaper_url: &str,
        settings: &RunnerSettings,
    ) -> Result<ReplayInfo, ReplayError> {
        if self.running.lock().await.len() >= MAX_REPLAYS {
            return Err(ReplayError::TooMany);
        }
        let (text, format) = match detect(&body) {
            Some(Format::Messages) => (body, "messages"),
            Some(Format::Capture) => (shape(shaper_url, body).await?, "capture"),
            None => {
                return Err(ReplayError::Unreadable(
                    "not a race file: expected contract messages or an F1 capture, one JSON object per line"
                        .into(),
                ));
            }
        };
        let (messages, mut info) = tokio::task::spawn_blocking(move || parse(&text))
            .await
            .map_err(|e| ReplayError::Unreadable(e.to_string()))??;

        let mut running = self.running.lock().await;
        if running.len() >= MAX_REPLAYS {
            return Err(ReplayError::TooMany);
        }
        info.id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        info.speed = if SPEEDS.contains(&speed) { speed } else { 10 };
        info.format = format;
        let replay = Arc::new(Replay {
            info: info.clone(),
            records: broadcast::channel(16).0,
            latest: RwLock::new(None),
            outline: RwLock::new(None),
            viewers: AtomicU64::new(0),
            watched: std::sync::Mutex::new(Vec::new()),
        });
        running.insert(info.id, Arc::clone(&replay));
        drop(running);

        let settings = RunnerSettings {
            iterations: REPLAY_ITERATIONS,
            output_path: None,
            ..settings.clone()
        };
        let registry = self.clone();
        tokio::spawn(async move {
            play(&replay, messages, &settings).await;
            // Keep the final board up while someone is watching.
            let mut idle_since = Instant::now();
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                if replay.viewers.load(Ordering::Relaxed) > 0 {
                    idle_since = Instant::now();
                } else if idle_since.elapsed() >= IDLE_TIMEOUT {
                    break;
                }
            }
            registry.running.lock().await.remove(&replay.info.id);
            println!("Historic replay {} ended", replay.info.id);
        });
        println!(
            "Historic replay {} started: {:?} {:?}, {} messages ({} rejected), {}x",
            info.id, info.event_name, info.session_type, info.messages, info.rejected, info.speed
        );
        Ok(info)
    }

    /// Subscribe to a replay: what a new viewer needs first (the circuit's
    /// outline and the newest record, when there are), every later message,
    /// and a guard that counts the viewer while it's held.
    pub async fn watch(
        &self,
        id: u64,
    ) -> Option<(Vec<Arc<str>>, broadcast::Receiver<Arc<str>>, Viewer)> {
        let replay = Arc::clone(self.running.lock().await.get(&id)?);
        let receiver = replay.records.subscribe();
        let first = [
            replay.outline.read().await.clone(),
            replay.latest.read().await.clone(),
        ]
        .into_iter()
        .flatten()
        .collect();
        replay.viewers.fetch_add(1, Ordering::Relaxed);
        Some((first, receiver, Viewer(replay)))
    }
}

/// Counts a connected viewer; dropping it uncounts them.
pub struct Viewer(Arc<Replay>);

impl Viewer {
    /// The cars this replay's viewer has chosen.
    pub fn watch(&self, mut drivers: Vec<u32>) {
        drivers.retain(|&n| n <= 199);
        drivers.truncate(22);
        *self.0.watched.lock().unwrap_or_else(|e| e.into_inner()) = drivers;
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        self.0.viewers.fetch_sub(1, Ordering::Relaxed);
    }
}

async fn publish(replay: &Replay, record: &impl Serialize) {
    let Ok(json) = serde_json::to_string(record) else {
        return;
    };
    let json: Arc<str> = Arc::from(json);
    *replay.latest.write().await = Some(Arc::clone(&json));
    let _ = replay.records.send(json);
}

/// Play every message at `speed`x the time between them, simulating as
/// the live runner would.
async fn play(replay: &Replay, messages: Vec<Timed>, settings: &RunnerSettings) {
    let speed = f64::from(replay.info.speed.max(1));
    let mut feed = Feed::default();
    let mut latest = LatestRun::Waiting;
    let mut next = 0;
    // Feed time now, advanced each tick.
    let mut clock_ms = messages.iter().find_map(|m| m.at_ms).unwrap_or(0);
    let mut shown_version = None;
    let mut simulated_version = None;
    let mut last_sim = Instant::now() - SIM_INTERVAL;
    let mut session_id = None;

    while next < messages.len() {
        tokio::time::sleep(TICK).await;
        let before_start = feed
            .live
            .session
            .as_ref()
            .is_some_and(|s| s.session_type == "R" && !feed.live.lights_out);
        let rate = if before_start {
            speed.max(PRE_START_SPEED)
        } else {
            speed
        };
        clock_ms += (TICK.as_millis() as f64 * rate) as i64;
        // Skip long quiet stretches instead of sitting through them.
        if let Some(at) = messages[next].at_ms
            && at - clock_ms > MAX_GAP_MS
        {
            clock_ms = at;
        }
        while next < messages.len() && messages[next].at_ms.is_none_or(|at| at <= clock_ms) {
            if let Ok(Applied::TrackOutline) = feed.apply(messages[next].message.clone())
                && let Some(outline) = &feed.live.track_outline
            {
                let frame: Arc<str> = Arc::from(outline.frame());
                *replay.outline.write().await = Some(Arc::clone(&frame));
                let _ = replay.records.send(frame);
            }
            next += 1;
        }
        if feed.live.session_id != session_id {
            // A new session in the file: nothing from the last one applies.
            session_id = feed.live.session_id;
            latest = LatestRun::Waiting;
        }

        let version = feed.live.version;
        if shown_version != Some(version) {
            shown_version = Some(version);
            let inputs = RunInputs::from_live(&feed.live);
            publish(replay, &board_record(inputs, settings, &latest)).await;
        }

        if simulated_version != Some(version) && last_sim.elapsed() >= SIM_INTERVAL {
            let mut inputs = RunInputs::from_live(&feed.live);
            inputs.watched = replay
                .watched
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            match hold(&inputs) {
                Some(Hold::BeforeStart) => {
                    latest =
                        LatestRun::Skipped(crate::simulation::runner::WAITING_FOR_START.into());
                }
                Some(Hold::RedFlag) => {}
                None => {
                    simulated_version = Some(version);
                    last_sim = Instant::now();
                    let job = settings.clone();
                    match tokio::task::spawn_blocking(move || run_once(inputs, &job)).await {
                        Ok(Ok(record)) => {
                            publish(replay, &record).await;
                            latest = LatestRun::Ran(Arc::new(record));
                        }
                        Ok(Err(reason)) => latest = LatestRun::Skipped(reason),
                        Err(_) => {}
                    }
                }
            }
        }
    }
    // The flag: one last board with the final order.
    let inputs = RunInputs::from_live(&feed.live);
    publish(replay, &board_record(inputs, settings, &latest)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = r#"{"v":1,"type":"session_start","seq":1,"sent_at":"2026-11-22T04:00:00.000Z","payload":{"season":2026,"event_name":"Las Vegas Grand Prix","session_type":"R","circuit":null,"started_at":null,"total_laps":50,"status":"started","source":"test","drivers":[{"driver_number":1,"code":"VER","full_name":null,"team":null}]}}"#;

    #[test]
    fn formats_are_told_apart() {
        assert_eq!(detect(SESSION), Some(Format::Messages));
        let capture = r#"{"recv":"2026-11-22T04:00:00+00:00","kind":"feed","msg":["TrackStatus",{"Status":"1"},null]}"#;
        assert_eq!(detect(capture), Some(Format::Capture));
        assert_eq!(detect("hello\nworld"), None);
        assert_eq!(detect(""), None);
    }

    #[test]
    fn a_file_without_a_session_is_refused() {
        let timing_only = SESSION.replace("session_start", "heartbeat");
        assert!(matches!(
            parse(&timing_only),
            Err(ReplayError::Unreadable(_))
        ));
    }

    #[test]
    fn parse_counts_what_the_backend_would_accept() {
        let body = format!("{SESSION}\nnot json\n{SESSION}\n");
        let (messages, info) = parse(&body).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!((info.messages, info.rejected), (2, 1));
        assert_eq!(info.event_name.as_deref(), Some("Las Vegas Grand Prix"));
        assert_eq!(messages[0].at_ms, Some(1_795_320_000_000)); // 2026-11-22T04:00Z
    }

    fn settings() -> RunnerSettings {
        RunnerSettings {
            iterations: 100,
            min_interval: Duration::ZERO,
            board_interval: Duration::ZERO,
            output_path: None,
            focus_driver: None,
            fit_tyres: true,
        }
    }

    #[tokio::test]
    async fn a_replay_plays_to_its_viewer_and_is_capped() {
        let replays = Replays::default();
        let info = replays
            .start(SESSION.into(), 60, "http://127.0.0.1:9/shape", &settings())
            .await
            .unwrap();
        assert_eq!(info.speed, 60);
        let (_, mut records, _viewer) = replays.watch(info.id).await.unwrap();
        let first = tokio::time::timeout(Duration::from_secs(5), records.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(first.contains("Las Vegas Grand Prix"));
        assert!(replays.watch(999).await.is_none());

        for _ in 1..MAX_REPLAYS {
            replays
                .start(SESSION.into(), 10, "", &settings())
                .await
                .unwrap();
        }
        assert_eq!(
            replays
                .start(SESSION.into(), 10, "", &settings())
                .await
                .err(),
            Some(ReplayError::TooMany)
        );
    }

    #[tokio::test]
    async fn a_capture_without_ingestion_says_what_to_do() {
        let capture = r#"{"recv":"2026-11-22T04:00:00+00:00","kind":"feed","msg":["TrackStatus",{"Status":"1"},null]}"#;
        let err = Replays::default()
            .start(capture.into(), 10, "http://127.0.0.1:9/shape", &settings())
            .await
            .unwrap_err();
        assert!(matches!(err, ReplayError::ShaperUnavailable(_)));
        assert!(err.to_string().contains("replay.py export"));
    }
}
