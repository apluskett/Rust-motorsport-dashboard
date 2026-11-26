//! Backend predictions -> dashboard HTML -> browsers.
//!
//! The backend's `/ws` sends JSON `PredictionRecord`s (see
//! `backend/src/simulation/runner.rs`), but the htmx WebSocket extension in
//! the browser swaps in HTML. So the frontend server sits in between:
//!
//! ```text
//! backend /ws (JSON) -> run(): one client connection, reconnects
//!   -> render(): PredictionRecord -> DashboardView -> live_updates HTML
//!   -> Live: replay history + broadcast -> browser_ws(): browsers on /ws
//! ```
//!
//! Only the fields the panels need are read here; serde ignores the rest,
//! so the backend can add fields without breaking the dashboard.

use std::{sync::Arc, time::Duration};

use axum::{
    extract::{
        State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    response::Response,
};
use futures_util::StreamExt;
use serde::Deserialize;
use tokio::sync::{Mutex, broadcast, broadcast::error::RecvError};
use tokio_tungstenite::{connect_async, tungstenite::Message as BackendMessage};

use crate::live_updates::dashboard_update;
use crate::replay::{Replay, ReplayBuffer, Update};
use crate::track::{self, TrackOutline};
use crate::view::{
    CarRole, DashboardView, Gap, PlacePrediction, Recommendation, SectorCell, SectorTimes,
    TimeMark, TowerRow, TrackCar,
};

/// Positions shown for "our car": the most likely few, in position order.
const FOCUS_POSITIONS_SHOWN: usize = 3;

/// Lap time assumed for spacing dots until a real one arrives.
const DEFAULT_LAP_S: f64 = 75.0;

const MAX_RECONNECT_DELAY: Duration = Duration::from_secs(10);

// Don't wait forever for older browsers that don't send a resume message.
const RESUME_TIMEOUT: Duration = Duration::from_secs(2);

/// Shared dashboard updates and replay history.
#[derive(Clone)]
pub struct Live {
    updates: broadcast::Sender<Update>,
    history: Arc<Mutex<ReplayBuffer>>,
    /// Circuit of the latest update, so a page load draws the map the
    /// live feed is for (see `car_feed`'s `data-circuit`).
    track: Arc<std::sync::RwLock<Option<&'static TrackOutline>>>,
}

impl Live {
    pub fn new() -> Self {
        Self {
            updates: broadcast::channel(16).0,
            history: Arc::new(Mutex::new(ReplayBuffer::new(100))),
            track: Arc::new(std::sync::RwLock::new(None)),
        }
    }

    /// The circuit the live feed is at; `None` before any update or for a
    /// circuit with no outline.
    pub fn track(&self) -> Option<&'static TrackOutline> {
        *self.track.read().unwrap_or_else(|e| e.into_inner())
    }

    fn set_track(&self, track: Option<&'static TrackOutline>) {
        *self.track.write().unwrap_or_else(|e| e.into_inner()) = track;
    }

    // Store updates and broadcast them in sequence order.
    async fn publish(&self, html: String) {
        let mut history = self.history.lock().await;
        let update = history.push(html);

        // Keep the lock until the broadcast is sent so that
        // concurrent publishers cannot reorder messages.
        let _ = self.updates.send(update);
    }

    // Find the messages needed to catch a browser up.
    async fn replay_batch(&self, last_seq: u64) -> (Vec<Update>, bool) {
        let history = self.history.lock().await;

        let Some(latest) = history.latest() else {
            // The frontend may have restarted while a browser
            // still remembers its previous sequence number.
            //
            // If no history exists yet, tell the connection
            // to reset when its next update arrives.
            return (Vec::new(), last_seq > 0);
        };

        // The server may have restarted and reset its sequence.
        if last_seq > latest.seq {
            return (vec![latest.clone()], true);
        }

        match history.since(last_seq) {
            Replay::Messages(messages) => (messages, false),

            // History expired. The newest update contains the
            // complete dashboard panels, so it can resync the client.
            Replay::TooOld => (vec![latest.clone()], true),
        }
    }
}

// --- Backend side ------------------------------------------------------------

/// Stay connected to the backend's `/ws` for the life of the process.
pub fn spawn(backend_url: String, live: Live) {
    tokio::spawn(run(backend_url, live));
}

async fn run(url: String, live: Live) {
    let mut delay = Duration::from_secs(1);

    loop {
        match connect_async(url.as_str()).await {
            Ok((mut stream, _)) => {
                println!("Bridge connected to backend at {url}");
                delay = Duration::from_secs(1);

                while let Some(message) = stream.next().await {
                    match message {
                        Ok(BackendMessage::Text(text)) => {
                            if let Some((html, track)) = render_with_track(text.as_str()) {
                                // Before publishing, so a page loaded in
                                // reply to this update draws its circuit.
                                live.set_track(track);
                                live.publish(html).await;
                            }
                        }

                        Ok(BackendMessage::Close(_)) => break,

                        Ok(_) => {}

                        Err(error) => {
                            eprintln!("Bridge lost the backend: {error}");
                            break;
                        }
                    }
                }

                eprintln!("Bridge disconnected from backend; reconnecting");
            }

            Err(error) => {
                eprintln!("Bridge can't reach {url} ({error}); retrying in {delay:?}");
            }
        }

        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(MAX_RECONNECT_DELAY);
    }
}

// --- Browser side ------------------------------------------------------------

// Reconnecting browsers tell us their last processed sequence.
#[derive(Debug, Deserialize)]
struct ResumeRequest {
    #[serde(rename = "type")]
    kind: String,
    last_seq: u64,
}

fn parse_resume(text: &str) -> Option<u64> {
    let request: ResumeRequest = serde_json::from_str(text).ok()?;

    if request.kind == "resume" {
        Some(request.last_seq)
    } else {
        None
    }
}

// Attach a sequence number to the HTML without changing the panels.
fn frame(update: &Update, reset: bool) -> String {
    format!(
        "<!-- sprint6 seq={} reset={} -->\n{}",
        update.seq,
        if reset { 1 } else { 0 },
        update.html
    )
}

// Replay stored updates, or send a complete current snapshot.
//
// pending_reset handles the case where a frontend restarts while
// the browser still remembers a sequence from the previous run.
async fn replay_to(
    socket: &mut WebSocket,
    live: &Live,
    cursor: &mut u64,
    pending_reset: &mut bool,
) -> bool {
    let (messages, reset) = live.replay_batch(*cursor).await;

    // The browser remembers an old sequence, but the frontend
    // has no history because it restarted.
    //
    // Start counting from zero and mark the next new update
    // as a reset so the browser accepts sequence 1.
    if reset && messages.is_empty() {
        *cursor = 0;
        *pending_reset = true;
        return true;
    }

    for update in messages {
        let html = frame(&update, reset || *pending_reset);

        if socket.send(Message::Text(html.into())).await.is_err() {
            return false;
        }

        *cursor = update.seq;
        *pending_reset = false;
    }

    true
}

pub async fn browser_ws(ws: WebSocketUpgrade, State(live): State<Live>) -> Response {
    ws.on_upgrade(move |socket| serve_browser(socket, live))
}

/// One viewer's historic replay (settings → historic): its own connection
/// to the backend's replay socket at `url`, rendered the same way as live.
/// No shared history or resume: the replay belongs to this page alone, and
/// a reload simply starts reading it again from the newest record.
pub async fn serve_replay(mut socket: WebSocket, url: String) {
    let upstream = match connect_async(url.as_str()).await {
        Ok((stream, _)) => Some(stream),
        Err(error) => {
            eprintln!("Replay socket {url} unavailable: {error}");
            None
        }
    };
    let Some(mut upstream) = upstream else {
        let _ = socket.send(Message::Text(replay_ended_note().into())).await;
        return;
    };
    loop {
        tokio::select! {
            message = upstream.next() => match message {
                Some(Ok(BackendMessage::Text(text))) => {
                    if let Some((html, _)) = render_with_track(text.as_str())
                        && socket.send(Message::Text(html.into())).await.is_err()
                    {
                        break;
                    }
                }
                Some(Ok(BackendMessage::Close(_))) | Some(Err(_)) | None => {
                    let _ = socket.send(Message::Text(replay_ended_note().into())).await;
                    break;
                }
                Some(Ok(_)) => {}
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
        }
    }
}

/// Replaces the predictions panel when a replay is gone (it ended and
/// nobody was watching, or the backend restarted).
fn replay_ended_note() -> String {
    crate::templates::predictions::place_predictions(
        &[],
        &[],
        Some("This replay has ended. Choose Live, or load the file again, in Settings (⚙)."),
    )
    .into_string()
    .replacen("<section", "<section hx-swap-oob=\"true\"", 1)
}

async fn serve_browser(mut socket: WebSocket, live: Live) {
    // Subscribe first so updates made during the handshake are queued.
    let mut updates = live.updates.subscribe();

    // New clients send their last sequence number.
    // Older clients may not send one, so start from zero
    // after a short timeout rather than waiting forever.
    let mut cursor = match tokio::time::timeout(RESUME_TIMEOUT, socket.recv()).await {
        Ok(Some(Ok(Message::Text(text)))) => parse_resume(&text).unwrap_or(0),

        Err(_) => 0,

        _ => return,
    };

    let mut pending_reset = false;

    // Catch up before processing live broadcasts.
    if !replay_to(&mut socket, &live, &mut cursor, &mut pending_reset).await {
        return;
    }

    loop {
        tokio::select! {
            received = updates.recv() => {
                match received {
                    Ok(update) if update.seq <= cursor => {
                        // Already delivered during replay.
                    }

                    Ok(update) if update.seq == cursor + 1 => {
                        // If the frontend restarted, the first
                        // new message must reset the browser's
                        // remembered sequence number.
                        let html = frame(&update, pending_reset);

                        if socket
                            .send(Message::Text(html.into()))
                            .await
                            .is_err()
                        {
                            break;
                        }

                        cursor = update.seq;
                        pending_reset = false;
                    }

                    Ok(_) | Err(RecvError::Lagged(_)) => {
                        // A sequence gap occurred. Recover from history.
                        if !replay_to(
                            &mut socket,
                            &live,
                            &mut cursor,
                            &mut pending_reset,
                        )
                        .await
                        {
                            break;
                        }
                    }

                    Err(RecvError::Closed) => break,
                }
            }

            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Close(_)))
                    | Some(Err(_))
                    | None => break,

                    Some(Ok(Message::Text(text))) => {
                        if let Some(last_seq) = parse_resume(&text) {
                            cursor = last_seq;
                            pending_reset = false;

                            if !replay_to(
                                &mut socket,
                                &live,
                                &mut cursor,
                                &mut pending_reset,
                            )
                            .await
                            {
                                break;
                            }
                        }
                    }

                    Some(Ok(_)) => {}
                }
            }
        }
    }
}

// --- PredictionRecord -> DashboardView ---------------------------------------

#[derive(Debug, Deserialize)]
struct Record {
    #[serde(rename = "type")]
    kind: String,

    // Defaulted so the backend's `hello` (no lap) parses and is skipped
    // quietly, instead of being logged as unreadable.
    #[serde(default)]
    lap: u32,

    total_laps: Option<u32>,
    /// "São Paulo Grand Prix": picks the track map (`track::for_event`).
    event_name: Option<String>,
    session_type: Option<String>,
    /// `green`, `safety_car`, ... (the backend's `FlagState`).
    track_status: Option<String>,
    #[serde(default)]
    board: Vec<BoardRow>,

    #[serde(default)]
    predictions: Vec<Outcome>,

    focus: Option<Focus>,

    /// On a `board` record: why there are no predictions.
    paused: Option<String>,

    /// On a `board` record during a red flag: the predictions are the last
    /// ones from before it.
    frozen: Option<String>,

    /// What each candidate strategy is worth for our car. Absent on a
    /// board record and on older backends.
    #[serde(default)]
    strategy: Vec<StrategyRow>,

    /// The tyre numbers the run used, fitted to the race. Absent with the
    /// backend's TYRE_FIT off, and on older backends.
    tyre_fit: Option<TyreFitRecord>,
}

#[derive(Debug, Deserialize)]
struct TyreFitRecord {
    compounds: Vec<CompoundFitRow>,
    #[serde(default)]
    driver_wear_s_per_lap: std::collections::BTreeMap<String, f64>,
    fuel_s_per_lap: f64,
    dirty_air_penalty_s: f64,
    overtake_margin_s: f64,
    clean_laps: usize,
}

#[derive(Debug, Deserialize)]
struct CompoundFitRow {
    /// "Soft", "Medium", "Hard" (the backend's `Compound`).
    compound: String,
    params: CompoundParamsRow,
    laps: usize,
    wear_sd_s: f64,
}

#[derive(Debug, Deserialize)]
struct CompoundParamsRow {
    pace_offset_s: f64,
    degradation_s_per_lap: f64,
    life_laps: u32,
}

/// One row of the backend's strategy comparison, sorted best first.
#[derive(Debug, Deserialize)]
struct StrategyRow {
    label: String,
    expected_position: f64,
    win_probability: f64,
}

/// Turns the comparison into the two recommendation panels.
///
/// Offensive is the best option measured against leaving the stop to the
/// engine's own timing; defensive names the option that costs the most, so
/// the panel says what to avoid rather than repeating the same call twice.
/// Each confidence is that line's own win probability, not a separate
/// model output.
fn recommendations(record: &Record) -> (Recommendation, Recommendation) {
    let options = &record.strategy;

    let (Some(best), Some(worst)) = (options.first(), options.last()) else {
        return (Recommendation::pending(), Recommendation::pending());
    };

    let baseline = options
        .iter()
        .find(|option| option.label == "Pit when tyres are done")
        .unwrap_or(worst);

    let pct = |p: f64| Some((p * 100.0).round().clamp(0.0, 100.0) as u8);

    // Compare the numbers, not the labels: a gain this small is a tie, and
    // a tie means the current plan is as good as anything tested.
    let gain = baseline.expected_position - best.expected_position;
    let offensive = if best.label == baseline.label || gain < 0.05 {
        Recommendation {
            text: format!(
                "Hold the current plan. Nothing tested beats {}.",
                baseline.label.to_lowercase()
            ),
            confidence_pct: pct(best.win_probability),
        }
    } else {
        Recommendation {
            text: format!(
                "{} gains {:.1} places over {}.",
                best.label,
                gain,
                baseline.label.to_lowercase()
            ),
            confidence_pct: pct(best.win_probability),
        }
    };

    let defensive = if options.len() < 2 || worst.label == best.label {
        Recommendation {
            text: "Only one strategy tested; nothing to compare against.".into(),
            confidence_pct: None,
        }
    } else if worst.expected_position - best.expected_position < 0.05 {
        Recommendation {
            text: "Every option tested finishes about the same.".into(),
            confidence_pct: None,
        }
    } else {
        Recommendation {
            text: format!(
                "Avoid {}: {:.1} places worse than {}.",
                worst.label.to_lowercase(),
                worst.expected_position - best.expected_position,
                best.label.to_lowercase()
            ),
            confidence_pct: pct(worst.win_probability),
        }
    };

    (offensive, defensive)
}

#[derive(Debug, Deserialize)]
struct BoardRow {
    driver_number: u32,
    code: Option<String>,
    position: Option<u32>,
    #[serde(default)]
    lap_number: Option<u32>,
    gap_to_leader_ms: Option<i64>,
    #[serde(default)]
    interval_ms: Option<i64>,
    #[serde(default)]
    in_pit: bool,
    /// Latest S1/S2/S3, the session's fastest of each, and fastest lap.
    #[serde(default)]
    sectors_ms: [Option<i64>; 3],
    #[serde(default)]
    best_sectors_ms: [Option<i64>; 3],
    #[serde(default)]
    best_lap_ms: Option<i64>,
    last_lap_time_ms: Option<i64>,
    compound: Option<String>,
    tyre_age_laps: Option<u32>,
    #[serde(default)]
    pit_stops: u32,
    /// Out of the race: never drawn on the map.
    #[serde(default)]
    retired: bool,
    /// Live place on track, F1's raw coordinates (decimetres).
    #[serde(default)]
    x: Option<f64>,
    #[serde(default)]
    y: Option<f64>,
    /// F1 says the car is off track (e.g. in the garage): not drawn.
    #[serde(default)]
    on_track: Option<bool>,
    /// Recent live places as [epoch ms, x, y], raw F1 coordinates.
    #[serde(default)]
    trail: Vec<[f64; 3]>,
}

#[derive(Debug, Deserialize)]
struct Outcome {
    driver_number: u32,
    /// Average finishing place over the runs: the finishing order's key.
    #[serde(default)]
    expected_position: Option<f64>,

    /// `[0]` is P1.
    position_probs: Vec<f64>,
}

#[derive(Debug, Deserialize)]
struct Focus {
    driver_number: u32,
    ahead: Option<Neighbour>,
    behind: Option<Neighbour>,
    outcome: Option<Outcome>,
}

#[derive(Debug, Deserialize)]
struct Neighbour {
    driver_number: u32,
    gap_ms: Option<i64>,
}

/// A backend message as dashboard HTML; `None` for anything that isn't a
/// prediction or a board (the backend's `hello`) or doesn't parse. A board
/// is the live race with no simulation (e.g. under a safety car).
#[cfg(test)]
pub fn render(json: &str) -> Option<String> {
    render_with_track(json).map(|(html, _)| html)
}

/// `render`, plus the circuit outline the update is for.
fn render_with_track(json: &str) -> Option<(String, Option<&'static TrackOutline>)> {
    let record: Record = match serde_json::from_str(json) {
        Ok(record) => record,

        Err(error) => {
            eprintln!("Bridge skipped an unreadable backend message: {error}");
            return None;
        }
    };

    if record.kind != "prediction" && record.kind != "board" {
        return None;
    }

    let view = to_view(&record);
    Some((dashboard_update(&view).into_string(), view.track))
}

/// The page before any prediction arrives: empty live panels, so nothing
/// made up is ever shown as live.
pub fn waiting_view(ws_url: &str, track: Option<&'static TrackOutline>) -> DashboardView {
    let mut view = blank_view();
    view.ws_url = Some(ws_url.to_owned());
    view.track = track;

    view
}

/// The sample layout with every race-data field emptied. Only the team
/// name, the circuit and the snapshot buttons remain.
fn blank_view() -> DashboardView {
    DashboardView {
        track: None,
        lap: 0,
        total_laps: 0,
        tyres: None,
        tyre_wear: None,
        tyre_fit_detail: String::new(),
        session: "Waiting for data".into(),
        gap_ahead: None,
        gap_behind: None,
        cars_on_track: Vec::new(),
        offensive: Recommendation::pending(),
        defensive: Recommendation::pending(),
        predictions: Vec::new(),
        field: Vec::new(),
        predictions_note: None,
        tower: Vec::new(),
        sectors: None,
        selected_snapshot: None,
        ..DashboardView::sample()
    }
}

fn to_view(record: &Record) -> DashboardView {
    let mut view = blank_view();
    // The backend counts laps the leader has completed (0 all through lap
    // 1); F1's TV graphic shows the lap being run. Show the TV number,
    // capped so the finish reads 71 / 71, not 72 / 71. Sessions without a
    // lap count (practice, qualifying) keep the completed count.
    view.lap = match record.total_laps {
        Some(total) => (record.lap + 1).min(total),
        None => record.lap,
    };
    view.total_laps = record.total_laps.unwrap_or(record.lap);
    view.session = session(record);
    view.tyres = record
        .focus
        .as_ref()
        .and_then(|f| {
            record
                .board
                .iter()
                .find(|r| r.driver_number == f.driver_number)
        })
        .and_then(tyres);
    view.tyre_wear = tyre_wear(record);
    view.tyre_fit_detail = tyre_fit_detail(record);
    view.predictions = place_predictions(record);
    view.field = field_predictions(record);
    view.predictions_note = record.paused.clone().or_else(|| record.frozen.clone());
    view.track = record.event_name.as_deref().and_then(track::for_event);
    view.cars_on_track = view
        .track
        .map_or_else(Vec::new, |track| cars_on_track(record, track));
    view.tower = tower(record);
    view.sectors = sector_times(record);

    let (offensive, defensive) = recommendations(record);
    view.offensive = offensive;
    view.defensive = defensive;

    let position_of = |n: u32| {
        record
            .board
            .iter()
            .find(|r| r.driver_number == n)
            .and_then(|r| r.position)
    };

    let gap = |neighbour: &Option<Neighbour>, sign: f64| {
        let n = neighbour.as_ref()?;

        Some(Gap {
            position: position_of(n.driver_number)?,
            seconds: sign * n.gap_ms? as f64 / 1000.0,
        })
    };

    if let Some(focus) = &record.focus {
        view.gap_ahead = gap(&focus.ahead, 1.0);
        view.gap_behind = gap(&focus.behind, -1.0);
    }

    view
}

/// "Race", plus the flag whenever the field is not racing normally.
fn session(record: &Record) -> String {
    // The contract's codes (ingestion's shaping.py SESSION_TYPES).
    let name = match record.session_type.as_deref() {
        Some("R") => "Race",
        Some("Q") => "Qualifying",
        Some("SQ") => "Sprint qualifying",
        Some("FP1") => "Practice 1",
        Some("FP2") => "Practice 2",
        Some("FP3") => "Practice 3",
        Some(other) => other,
        None => "Session",
    };
    let flag = match record.track_status.as_deref() {
        Some("yellow") => "Yellow flag",
        Some("safety_car") => "Safety car",
        Some("vsc") => "Virtual safety car",
        Some("vsc_ending") => "VSC ending",
        Some("red") => "Red flag",
        _ => return name.to_owned(),
    };
    format!("{name} · {flag}")
}

/// Who our car is racing, from the focus: coloured the same everywhere.
fn role_of(record: &Record, n: u32) -> CarRole {
    match record.focus.as_ref() {
        Some(f) if f.driver_number == n => CarRole::Own,
        Some(f) if f.ahead.as_ref().is_some_and(|a| a.driver_number == n) => CarRole::Ahead,
        Some(f) if f.behind.as_ref().is_some_and(|b| b.driver_number == n) => CarRole::Behind,
        _ => CarRole::Other,
    }
}

/// The timing tower: running order, then retired cars. A lapped car has
/// no time gap, so it shows how many laps down it is.
fn tower(record: &Record) -> Vec<TowerRow> {
    let leader_laps = record
        .board
        .iter()
        .find(|r| r.position == Some(1))
        .and_then(|r| r.lap_number);
    let laps_down = |r: &BoardRow| {
        leader_laps
            .zip(r.lap_number)
            .map(|(l, c)| l.saturating_sub(c))
            .filter(|&n| n > 0)
    };
    let seconds = |ms: Option<i64>, r: &BoardRow| match (ms, laps_down(r)) {
        (Some(ms), _) => format!("+{:.3}", ms as f64 / 1000.0),
        (None, Some(n)) => format!("+{n} LAP{}", if n == 1 { "" } else { "S" }),
        (None, None) => "—".to_owned(),
    };

    let mut rows: Vec<&BoardRow> = record.board.iter().collect();
    // Running order; retired cars after everyone still racing.
    rows.sort_by_key(|r| (r.retired, r.position.is_none(), r.position));
    rows.into_iter()
        .map(|r| {
            let leader = r.position == Some(1) && !r.retired;
            // F1 doesn't always give the leader a numeric gap, so the
            // backend can't work out P2's interval; for P2 it's the gap.
            let interval_ms = r
                .interval_ms
                .or(r.gap_to_leader_ms.filter(|_| r.position == Some(2)));
            TowerRow {
                position: r.position,
                label: r
                    .code
                    .clone()
                    .unwrap_or_else(|| r.driver_number.to_string()),
                gap: if leader {
                    "Leader".into()
                } else {
                    seconds(r.gap_to_leader_ms, r)
                },
                interval: if leader {
                    "—".into()
                } else {
                    seconds(interval_ms, r)
                },
                compound: r.compound.clone(),
                tyre_laps: r.tyre_age_laps,
                role: role_of(record, r.driver_number),
                status: if r.retired {
                    Some("OUT")
                } else if r.in_pit {
                    Some("PIT")
                } else {
                    None
                },
            }
        })
        .collect()
}

/// Our car's latest sectors and lap beside its bests. Purple: fastest of
/// anyone this session; green: our own best.
fn sector_times(record: &Record) -> Option<SectorTimes> {
    let n = record.focus.as_ref()?.driver_number;
    let ours = record.board.iter().find(|r| r.driver_number == n)?;
    if ours.sectors_ms.iter().all(Option::is_none) && ours.last_lap_time_ms.is_none() {
        return None;
    }
    // Session bests across every car: index 0-2 sectors, 3 the lap.
    let session_best = |i: usize| {
        record
            .board
            .iter()
            .filter_map(|r| {
                if i < 3 {
                    r.best_sectors_ms[i]
                } else {
                    r.best_lap_ms
                }
            })
            .min()
    };
    let mark = |time: Option<i64>, own_best: Option<i64>, i: usize| match time {
        Some(t) if Some(t) == session_best(i) => TimeMark::Purple,
        Some(t) if Some(t) == own_best => TimeMark::Green,
        _ => TimeMark::None,
    };
    let lasts = [
        ours.sectors_ms[0],
        ours.sectors_ms[1],
        ours.sectors_ms[2],
        ours.last_lap_time_ms,
    ];
    let bests = [
        ours.best_sectors_ms[0],
        ours.best_sectors_ms[1],
        ours.best_sectors_ms[2],
        ours.best_lap_ms,
    ];
    // F1 doesn't time S1 or the whole lap from a standing start, so those
    // stay empty until lap 2's S1 and lap 2 itself are done.
    let opening = ours.lap_number.unwrap_or(0) <= 2
        && (ours.sectors_ms[0].is_none() || ours.last_lap_time_ms.is_none());
    Some(SectorTimes {
        neutralised: match record.track_status.as_deref() {
            Some("safety_car") => Some("SC"),
            Some("vsc" | "vsc_ending") => Some("VSC"),
            Some("red") => Some("RED"),
            _ => None,
        },
        note: opening.then_some(
            "No S1 or lap time on the opening lap: F1 doesn't time them from a standing start.",
        ),
        car: ours.code.clone().unwrap_or_else(|| n.to_string()),
        cells: ["S1", "S2", "S3", "Lap"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| SectorCell {
                name,
                last: lasts[i],
                best: bests[i],
                last_mark: mark(lasts[i], bests[i], i),
                best_mark: if bests[i].is_some() && bests[i] == session_best(i) {
                    TimeMark::Purple
                } else {
                    TimeMark::None
                },
            })
            .collect(),
    })
}

/// "MEDIUM · 12 laps · 1 stop", leaving out whatever timing hasn't sent.
fn tyres(row: &BoardRow) -> Option<String> {
    let compound = row.compound.clone()?;
    let mut parts = vec![compound];
    if let Some(age) = row.tyre_age_laps {
        parts.push(format!("{age} lap{}", if age == 1 { "" } else { "s" }));
    }
    let stops = row.pit_stops;
    parts.push(format!("{stops} stop{}", if stops == 1 { "" } else { "s" }));
    Some(parts.join(" · "))
}

/// Our compound's fitted wear (ours on top of it, if the fit has one) and
/// the clean laps on that compound behind it.
fn tyre_wear(record: &Record) -> Option<String> {
    let fit = record.tyre_fit.as_ref()?;
    let ours = record.focus.as_ref()?.driver_number;
    let row = record.board.iter().find(|r| r.driver_number == ours)?;
    let compound = row.compound.as_deref()?;
    let c = fit
        .compounds
        .iter()
        .find(|c| c.compound.eq_ignore_ascii_case(compound))?;
    let own = fit
        .driver_wear_s_per_lap
        .get(&ours.to_string())
        .copied()
        .unwrap_or(0.0);
    let wear = (c.params.degradation_s_per_lap + own).max(0.0);
    Some(if c.laps == 0 {
        format!("wear {wear:.3} s/lap · no laps yet (default)")
    } else {
        format!(
            "wear {wear:.3} s/lap · {} lap{}",
            c.laps,
            if c.laps == 1 { "" } else { "s" }
        )
    })
}

/// One line per dry compound, then the race-wide numbers.
fn tyre_fit_detail(record: &Record) -> String {
    let Some(fit) = &record.tyre_fit else {
        return String::new();
    };
    let mut lines: Vec<String> = fit
        .compounds
        .iter()
        .map(|c| {
            format!(
                "{}: wear {:.3} ± {:.3} s/lap, {:+.2} s vs soft, life {} laps ({} laps)",
                c.compound,
                c.params.degradation_s_per_lap,
                c.wear_sd_s,
                c.params.pace_offset_s,
                c.params.life_laps,
                c.laps
            )
        })
        .collect();
    lines.push(format!(
        "Fuel {:.3} s/lap · dirty air {:.2} s · overtake margin {:.2} s · {} clean laps",
        fit.fuel_s_per_lap, fit.dirty_air_penalty_s, fit.overtake_margin_s, fit.clean_laps
    ));
    lines.join("\n")
}

fn label_of(record: &Record, n: u32) -> String {
    record
        .board
        .iter()
        .find(|r| r.driver_number == n)
        .and_then(|r| r.code.clone())
        .unwrap_or_else(|| n.to_string())
}

fn is_ours(record: &Record, n: u32) -> bool {
    record.focus.as_ref().is_some_and(|f| f.driver_number == n)
}

/// Our car's most likely finishing positions, in position order. Empty
/// without a focus car (or before its first simulation).
fn place_predictions(record: &Record) -> Vec<PlacePrediction> {
    let Some(focus) = &record.focus else {
        return Vec::new();
    };
    let Some(outcome) = &focus.outcome else {
        return Vec::new();
    };
    let mut likely: Vec<(usize, f64)> =
        outcome.position_probs.iter().copied().enumerate().collect();
    likely.sort_by(|a, b| b.1.total_cmp(&a.1));
    likely.truncate(FOCUS_POSITIONS_SHOWN);
    likely.sort_by_key(|&(i, _)| i);
    likely
        .into_iter()
        .map(|(i, p)| PlacePrediction {
            position: i as u32 + 1,
            car_number: focus.driver_number,
            label: label_of(record, focus.driver_number),
            own: true,
            probability_pct: p * 100.0,
        })
        .collect()
}

/// Every simulated car in predicted finishing order (by average finishing
/// place), each with its chance of finishing in exactly that place.
/// Retired cars aren't simulated, so they aren't listed.
fn field_predictions(record: &Record) -> Vec<PlacePrediction> {
    let mut order: Vec<&Outcome> = record.predictions.iter().collect();
    // The backend already sends them in this order; sort anyway so the
    // panel never depends on it.
    order.sort_by(|a, b| {
        a.expected_position
            .unwrap_or(f64::MAX)
            .total_cmp(&b.expected_position.unwrap_or(f64::MAX))
    });
    order
        .into_iter()
        .enumerate()
        .map(|(i, o)| PlacePrediction {
            position: i as u32 + 1,
            car_number: o.driver_number,
            label: label_of(record, o.driver_number),
            own: is_ours(record, o.driver_number),
            probability_pct: o.position_probs.get(i).copied().unwrap_or(0.0) * 100.0,
        })
        .collect()
}

/// Dots on the track map. A car with a live position (`car_positions`) is
/// drawn exactly there. One without (no position feed, e.g. an older
/// recording) is placed by its gap to the leader as a fraction of a lap
/// behind him, with the leader at the start/finish line: spacing is real,
/// where the pack is on the circuit is not. That fallback is races only:
/// in practice and qualifying the gap is to the fastest lap, not a place on
/// track. Cars out of the race (retired, stopped, F1 says off track, or no
/// position at all) are left off, as are cars in the pit lane or garage
/// (F1 still says "on track" there, so they'd pile up at the pit building;
/// the tower shows them as PIT) and lapped cars with no live position.
fn cars_on_track(record: &Record, track: &TrackOutline) -> Vec<TrackCar> {
    let leader_lap_s = record
        .board
        .iter()
        .find(|r| r.position == Some(1))
        .and_then(|r| r.last_lap_time_ms)
        .filter(|&ms| ms > 0)
        .map_or(DEFAULT_LAP_S, |ms| ms as f64 / 1000.0);

    record
        .board
        .iter()
        .filter(|r| r.position.is_some() && !r.retired && !r.in_pit && r.on_track != Some(false))
        .filter_map(|r| {
            let label = r
                .code
                .clone()
                .unwrap_or_else(|| r.driver_number.to_string());
            let role = role_of(record, r.driver_number);

            if let (Some(x), Some(y)) = (r.x, r.y) {
                let [x, y] = track.feed_point(x, y);
                let trail = r
                    .trail
                    .iter()
                    .map(|&[at, x, y]| {
                        let [x, y] = track.feed_point(x, y);
                        [at, x, y]
                    })
                    .collect();
                return Some(TrackCar {
                    number: r.driver_number,
                    label,
                    x,
                    y,
                    role,
                    trail,
                });
            }

            if record.session_type.as_deref() != Some("R") {
                return None;
            }
            let gap_s = r.gap_to_leader_ms? as f64 / 1000.0;
            let progress = (-gap_s / leader_lap_s).rem_euclid(1.0);
            Some(TrackCar::at_progress(
                track,
                r.driver_number,
                &label,
                progress,
                role,
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Sprint 6: Check that updates are stored in order.
    #[tokio::test]
    async fn published_updates_are_stored_in_sequence() {
        let live = Live::new();

        live.publish("First".into()).await;
        live.publish("Second".into()).await;

        let (updates, reset) = live.replay_batch(0).await;

        assert!(!reset);
        assert_eq!(updates.len(), 2);

        assert_eq!(updates[0].seq, 1);
        assert_eq!(updates[0].html, "First");

        assert_eq!(updates[1].seq, 2);
        assert_eq!(updates[1].html, "Second");
    }

    // Sprint 6: Recover messages missed during a disconnect.
    #[tokio::test]
    async fn reconnect_recovers_missed_updates() {
        let live = Live::new();

        for text in ["First", "Second", "Third"] {
            live.publish(text.into()).await;
        }

        let (updates, reset) = live.replay_batch(1).await;

        assert!(!reset);

        assert_eq!(
            updates.iter().map(|u| u.seq).collect::<Vec<_>>(),
            vec![2, 3]
        );
    }

    // Sprint 6: Do not replay messages already received.
    #[tokio::test]
    async fn current_client_has_no_backlog() {
        let live = Live::new();

        live.publish("First".into()).await;

        let (updates, reset) = live.replay_batch(1).await;

        assert!(updates.is_empty());
        assert!(!reset);
    }

    // Sprint 6: Send the latest update when history expires.
    #[tokio::test]
    async fn expired_history_resets_to_latest() {
        let live = Live::new();

        for i in 1..=105 {
            live.publish(format!("Update {i}")).await;
        }

        let (updates, reset) = live.replay_batch(1).await;

        assert!(reset);
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].seq, 105);
        assert_eq!(updates[0].html, "Update 105");
    }

    // Sprint 6: Handle a client cursor from before a server restart.
    #[tokio::test]
    async fn server_restart_resets_cursor() {
        let live = Live::new();

        live.publish("New session".into()).await;

        let (updates, reset) = live.replay_batch(500).await;

        assert!(reset);
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].seq, 1);
    }

    // Sprint 6: Regression test for a frontend restart
    // before any new update has been published.
    //
    // Previously, the browser could remember sequence 50,
    // while the new frontend started counting from 1.
    // That caused all new updates to be ignored.
    #[tokio::test]
    async fn empty_restart_history_resets_next_live_update() {
        let live = Live::new();

        // The browser received update 50 before restart.
        let mut cursor = 50;
        let mut pending_reset = false;

        // The new frontend has no replay history yet.
        let (messages, reset) = live.replay_batch(cursor).await;

        assert!(messages.is_empty());
        assert!(reset);

        // Apply the empty-history recovery.
        if reset && messages.is_empty() {
            cursor = 0;
            pending_reset = true;
        }

        assert_eq!(cursor, 0);
        assert!(pending_reset);

        // Now the backend produces its first update.
        let mut subscriber = live.updates.subscribe();

        live.publish("First after restart".into()).await;

        let update = subscriber.recv().await.unwrap();

        // The server accepts sequence 1 instead of ignoring it.
        assert_eq!(update.seq, cursor + 1);

        // The reset flag tells the browser to accept
        // the new sequence even though it previously saw 50.
        assert_eq!(
            frame(&update, pending_reset),
            "<!-- sprint6 seq=1 reset=1 -->\nFirst after restart"
        );

        cursor = update.seq;
        pending_reset = false;

        assert_eq!(cursor, 1);
        assert!(!pending_reset);
    }

    // Sprint 6: Verify the sequence metadata sent to the browser.
    #[test]
    fn frames_include_sequence_metadata() {
        let update = Update {
            seq: 7,
            html: "<div>Dashboard</div>".into(),
        };

        assert_eq!(
            frame(&update, false),
            "<!-- sprint6 seq=7 reset=0 -->\n<div>Dashboard</div>"
        );

        assert_eq!(
            frame(&update, true),
            "<!-- sprint6 seq=7 reset=1 -->\n<div>Dashboard</div>"
        );
    }

    // Sprint 6: Check reconnect requests.
    #[test]
    fn parses_resume_requests() {
        assert_eq!(parse_resume(r#"{"type":"resume","last_seq":12}"#), Some(12));

        assert_eq!(parse_resume(r#"{"type":"other","last_seq":12}"#), None);

        assert_eq!(parse_resume("invalid json"), None);
    }

    /// Trimmed from a real São Paulo replay prediction.
    fn record(focus: bool) -> String {
        record_with_status(focus, "green")
    }

    fn record_with_status(focus: bool, status: &str) -> String {
        let focus = if focus {
            r#"{"driver_number": 4, "position": 1, "ahead": null,
                "behind": {"driver_number": 12, "gap_ms": 1824},
                "outcome": {"driver_number": 4, "win_prob": 0.56,
                            "podium_prob": 0.9, "expected_position": 1.8,
                            "position_probs": [0.56, 0.22, 0.12, 0.06, 0.04]}}"#
        } else {
            "null"
        };

        format!(
            r#"{{"type": "prediction", "lap": 12, "total_laps": 71,
                "event_name": "São Paulo Grand Prix",
                "track_status": "{status}", "session_type": "R",
                "sim_ms": 41.0,
                "board": [
                  {{"driver_number": 4, "code": "NOR", "position": 1,
                    "gap_to_leader_ms": 0, "last_lap_time_ms": 74360,
                    "compound": "MEDIUM", "tyre_age_laps": 9, "pit_stops": 1}},
                  {{"driver_number": 12, "code": "ANT", "position": 2,
                    "gap_to_leader_ms": 1824, "last_lap_time_ms": 74646}},
                  {{"driver_number": 5, "code": "BOR", "position": 20,
                    "gap_to_leader_ms": null, "last_lap_time_ms": null}}],
                "predictions": [
                  {{"driver_number": 4, "win_prob": 0.56, "podium_prob": 0.9,
                    "expected_position": 1.8, "position_probs": [0.56]}},
                  {{"driver_number": 12, "win_prob": 0.23, "podium_prob": 0.7,
                    "expected_position": 2.9, "position_probs": [0.23]}}],
                "focus": {focus}}}"#
        )
    }

    #[test]
    fn hello_and_garbage_render_nothing() {
        assert_eq!(render(r#"{"type":"hello","v":1}"#), None);
        assert_eq!(render("not json"), None);
    }

    #[test]
    fn board_under_safety_car_updates_the_dashboard_and_says_why() {
        let board = r#"{"type": "board", "lap": 3, "total_laps": 71,
            "track_status": "safety_car", "session_type": "R",
            "paused": "Paused under the safety car: laps behind it aren't race pace.",
            "board": [
              {"driver_number": 4, "code": "NOR", "position": 1,
               "gap_to_leader_ms": 0, "last_lap_time_ms": 110000,
               "compound": "MEDIUM", "tyre_age_laps": 3, "pit_stops": 0},
              {"driver_number": 12, "code": "ANT", "position": 2,
               "gap_to_leader_ms": 900, "last_lap_time_ms": 110400}],
            "predictions": [],
            "focus": {"driver_number": 4, "position": 1, "ahead": null,
                      "behind": {"driver_number": 12, "gap_ms": 900},
                      "outcome": null}}"#;

        let html = render(board).unwrap();
        assert_eq!(html.matches("hx-swap-oob=\"true\"").count(), 9);
        assert!(html.contains("4 / 71")); // 3 completed: on lap 4
        assert!(html.contains("Safety car"));
        assert!(html.contains("Paused under the safety car"));
        assert!(!html.contains("Waiting for simulation"));
        // Live board still drives the map and the focus car's panels.
        assert!(html.contains("NOR") && html.contains("ANT"));
        assert!(html.contains("MEDIUM · 3 laps · 0 stops"));
    }

    #[test]
    fn prediction_renders_every_live_panel_with_real_numbers() {
        let html = render(&record(false)).unwrap();
        assert_eq!(html.matches("hx-swap-oob=\"true\"").count(), 9);
        assert!(html.contains("13 / 71")); // 12 completed: on lap 13
        assert!(html.contains("id=\"predictions\""));
        assert!(html.contains("id=\"car-feed\""));

        // No focus car: just the finishing order, NOR first at 56%.
        assert!(html.contains("Predicted finishing order") && html.contains("56%"));
        assert!(!html.contains("most likely finish"));
        assert!(html.contains("NOR") && html.contains("ANT"));
        // Lapped BOR: in the tower, but no gap to place him on the map by.
        let feed = &html[html.find("id=\"car-feed\"").unwrap()..];
        let feed = &feed[..feed.find('>').unwrap()];
        assert!(!feed.contains("BOR"));
        assert!(html.contains(">BOR<"));
    }

    #[test]
    fn focus_car_shows_its_likeliest_positions_in_order() {
        let view = to_view(&serde_json::from_str(&record(true)).unwrap());

        let shown: Vec<(u32, u32)> = view
            .predictions
            .iter()
            .map(|p| (p.position, p.probability_pct.round() as u32))
            .collect();

        assert_eq!(shown, vec![(1, 56), (2, 22), (3, 12)]);

        assert!(view.predictions.iter().all(|p| p.car_number == 4));
        assert!(view.predictions.iter().all(|p| p.label == "NOR"));

        assert_eq!(view.gap_behind.as_ref().unwrap().position, 2);

        assert!(matches!(view.cars_on_track[0].role, CarRole::Own));

        assert!(matches!(view.cars_on_track[1].role, CarRole::Behind));

        // 12 laps completed: the leader is on lap 13.
        assert_eq!((view.lap, view.total_laps), (13, 71));
        assert_eq!(view.tyres.as_deref(), Some("MEDIUM · 9 laps · 1 stop"));
        assert_eq!(view.session, "Race");
    }

    #[test]
    fn session_shows_the_flag_when_the_field_is_neutralised() {
        let view =
            to_view(&serde_json::from_str(&record_with_status(false, "safety_car")).unwrap());
        assert_eq!(view.session, "Race · Safety car");
        // No focus car: no tyres to show, rather than someone else's.
        assert_eq!(view.tyres, None);
    }

    #[test]
    fn tyre_stat_shows_the_fitted_wear_and_its_laps() {
        let fit = r#", "tyre_fit": {"compounds": [
              {"compound": "Medium", "laps": 750, "wear_sd_s": 0.004,
               "params": {"pace_offset_s": 0.23, "degradation_s_per_lap": 0.056, "life_laps": 30}},
              {"compound": "Hard", "laps": 0, "wear_sd_s": 0.02,
               "params": {"pace_offset_s": 0.8, "degradation_s_per_lap": 0.03, "life_laps": 40}}],
            "driver_wear_s_per_lap": {"4": 0.004},
            "fuel_s_per_lap": 0.032, "dirty_air_penalty_s": 0.24,
            "overtake_margin_s": 0.15, "clean_laps": 954}}"#;
        let json = record(true);
        // Splice the fit in before the closing brace.
        let json = format!("{}{fit}", &json[..json.len() - 1]);
        let view = to_view(&serde_json::from_str(&json).unwrap());
        // Car 4 is on mediums: compound wear plus its own.
        assert_eq!(
            view.tyre_wear.as_deref(),
            Some("wear 0.060 s/lap · 750 laps")
        );
        assert!(view.tyre_fit_detail.contains("Hard: wear 0.030"));
        assert!(view.tyre_fit_detail.contains("954 clean laps"));

        // No fit (older backend, or TYRE_FIT off): nothing extra shown.
        let view = to_view(&serde_json::from_str(&record(true)).unwrap());
        assert_eq!(view.tyre_wear, None);
        assert_eq!(view.tyre_fit_detail, "");
    }

    #[test]
    fn frozen_predictions_stay_on_screen_with_a_note() {
        let json = record(true).replacen(
            r#""type": "prediction","#,
            r#""type": "board", "frozen": "Red flag: frozen at lap 12 until the restart.","#,
            1,
        );
        let html = render(&json).unwrap();
        assert!(html.contains("frozen-note"));
        assert!(html.contains("frozen at lap 12"));
        assert!(html.contains("Predicted finishing order"));
    }

    #[test]
    fn lap_counter_shows_the_lap_being_run() {
        let lap = |completed: u32, total: &str| {
            let json = format!(
                r#"{{"type": "board", "lap": {completed}, "total_laps": {total},
                "board": [], "predictions": []}}"#
            );
            let view = to_view(&serde_json::from_str(&json).unwrap());
            (view.lap, view.total_laps)
        };
        // Lights out until the leader first crosses the line: lap 1, not 0.
        assert_eq!(lap(0, "71"), (1, 71));
        assert_eq!(lap(49, "71"), (50, 71));
        // Last lap, and after the flag: never 72 / 71.
        assert_eq!(lap(70, "71"), (71, 71));
        assert_eq!(lap(71, "71"), (71, 71));
        // No lap count (practice, qualifying): unchanged.
        assert_eq!(lap(5, "null"), (5, 5));
    }

    #[test]
    fn live_update_carries_no_sample_numbers() {
        let html = render(&record(false)).unwrap();
        let sample = DashboardView::sample();
        assert!(!html.contains(&format!("{} / {}", sample.lap, sample.total_laps)));
        assert!(!html.contains("+1.842") && !html.contains("-2.115"));
        assert!(!html.contains(sample.tyres.as_deref().unwrap()));
    }

    use crate::track::interlagos;

    fn place(car: &TrackCar) -> [f64; 2] {
        [car.x, car.y]
    }

    #[test]
    fn without_positions_cars_are_spaced_by_gap_behind_the_leader() {
        let view = to_view(&serde_json::from_str(&record(false)).unwrap());
        let track = interlagos();

        // Leader on the line; 1.824 s behind on a 74.36 s lap: just short of it.
        assert_eq!(place(&view.cars_on_track[0]), track.point_at(0.0));
        assert_eq!(
            place(&view.cars_on_track[1]),
            track.point_at(1.0 - 1.824 / 74.36)
        );
        // Lapped BOR (no gap, no position) is left off.
        assert_eq!(view.cars_on_track.len(), 2);
    }

    #[test]
    fn cars_in_the_pits_are_off_the_map_and_practice_never_spaces_by_gap() {
        let board = r#"{"type": "board", "lap": 3, "session_type": "FP1",
            "event_name": "São Paulo Grand Prix",
            "board": [
              {"driver_number": 55, "code": "SAI", "position": 1,
               "gap_to_leader_ms": 0, "x": 100, "y": 200, "on_track": true},
              {"driver_number": 77, "code": "BOT", "position": 2, "in_pit": true,
               "gap_to_leader_ms": 900, "x": 50, "y": 50, "on_track": true},
              {"driver_number": 11, "code": "PER", "position": 3,
               "gap_to_leader_ms": 1200}],
            "predictions": [], "focus": null}"#;
        let view = to_view(&serde_json::from_str(board).unwrap());

        // BOT is in the garage; PER has no live position, and in practice
        // a gap is not a place on track.
        let numbers: Vec<u32> = view.cars_on_track.iter().map(|c| c.number).collect();
        assert_eq!(numbers, [55]);
    }

    #[test]
    fn live_positions_place_cars_and_retired_or_off_track_cars_are_removed() {
        let board = r#"{"type": "board", "lap": 20, "total_laps": 71,
            "event_name": "São Paulo Grand Prix",
            "board": [
              {"driver_number": 4, "code": "NOR", "position": 1,
               "gap_to_leader_ms": 0, "x": -4512, "y": 1873, "on_track": true,
               "trail": [[1762708800000, -4400, 1800], [1762708800250, -4512, 1873]]},
              {"driver_number": 12, "code": "ANT", "position": 2,
               "gap_to_leader_ms": 1824, "x": 2000, "y": -300, "on_track": true},
              {"driver_number": 16, "code": "LEC", "position": 19,
               "gap_to_leader_ms": 90000, "retired": true,
               "x": 100, "y": 100, "on_track": true},
              {"driver_number": 5, "code": "BOR", "position": 20,
               "gap_to_leader_ms": null, "x": 50, "y": 50, "on_track": false}],
            "predictions": [], "focus": null}"#;
        let view = to_view(&serde_json::from_str(board).unwrap());
        let track = interlagos();

        let numbers: Vec<u32> = view.cars_on_track.iter().map(|c| c.number).collect();
        assert_eq!(numbers, [4, 12]);
        assert_eq!(
            place(&view.cars_on_track[0]),
            track.feed_point(-4512.0, 1873.0)
        );
        // NOR's trail comes through on the same axes, times unchanged.
        let [at, x, y] = view.cars_on_track[0].trail[0];
        assert_eq!(at, 1_762_708_800_000.0);
        assert_eq!([x, y], track.feed_point(-4400.0, 1800.0));
        assert!(view.cars_on_track[1].trail.is_empty());
        assert_eq!(
            place(&view.cars_on_track[1]),
            track.feed_point(2000.0, -300.0)
        );
    }

    fn tower_record() -> Record {
        serde_json::from_str(
            r#"{"type": "board", "lap": 20, "total_laps": 71,
            "board": [
              {"driver_number": 4, "code": "NOR", "position": 1, "lap_number": 20,
               "gap_to_leader_ms": 0, "compound": "MEDIUM", "tyre_age_laps": 20,
               "sectors_ms": [28000, 30000, 18000], "best_sectors_ms": [27800, 30000, 17900],
               "best_lap_ms": 75700, "last_lap_time_ms": 76000},
              {"driver_number": 1, "code": "VER", "position": 2, "lap_number": 20,
               "gap_to_leader_ms": 1824, "interval_ms": null, "compound": "HARD",
               "tyre_age_laps": 3, "in_pit": false,
               "sectors_ms": [27900, 30100, 17800], "best_sectors_ms": [27900, 30100, 17800],
               "best_lap_ms": 76100, "last_lap_time_ms": 76200},
              {"driver_number": 16, "code": "LEC", "position": 19, "lap_number": 6,
               "gap_to_leader_ms": null, "retired": true},
              {"driver_number": 63, "code": "RUS", "position": 3, "lap_number": 20,
               "gap_to_leader_ms": 4000, "interval_ms": 2176, "in_pit": true},
              {"driver_number": 43, "code": "COL", "position": 18, "lap_number": 19,
               "gap_to_leader_ms": null, "interval_ms": null}],
            "predictions": [],
            "focus": {"driver_number": 1, "position": 2,
                      "ahead": {"driver_number": 4, "gap_ms": 1824},
                      "behind": {"driver_number": 63, "gap_ms": 2176}, "outcome": null}}"#,
        )
        .unwrap()
    }

    #[test]
    fn tower_lists_running_order_then_retired_cars() {
        let rows = tower(&tower_record());
        let order: Vec<&str> = rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(order, ["NOR", "VER", "RUS", "COL", "LEC"]);

        assert_eq!(
            (rows[0].gap.as_str(), rows[0].interval.as_str()),
            ("Leader", "—")
        );
        assert_eq!(
            (rows[1].gap.as_str(), rows[1].interval.as_str()),
            ("+1.824", "+1.824")
        );
        assert_eq!(rows[1].compound.as_deref(), Some("HARD"));
        assert_eq!(rows[1].tyre_laps, Some(3));
        assert_eq!(rows[1].role, CarRole::Own);
        assert_eq!(rows[0].role, CarRole::Ahead);
        assert_eq!(
            (rows[2].role, rows[2].status),
            (CarRole::Behind, Some("PIT"))
        );
        assert_eq!(rows[3].gap, "+1 LAP");
        assert_eq!(rows[4].status, Some("OUT"));
    }

    #[test]
    fn sector_times_mark_personal_and_session_bests() {
        let s = sector_times(&tower_record()).unwrap();
        assert_eq!(s.car, "VER");
        let marks: Vec<TimeMark> = s.cells.iter().map(|c| c.last_mark).collect();
        // S1 27.9 is VER's best but NOR has 27.8; S2 30.1 own best only;
        // S3 17.8 fastest of anyone; lap 76.2 slower than his 76.1 best.
        assert_eq!(
            marks,
            [
                TimeMark::Green,
                TimeMark::Green,
                TimeMark::Purple,
                TimeMark::None
            ]
        );
        assert_eq!(s.cells[3].best, Some(76_100));
        assert_eq!(s.cells[3].best_mark, TimeMark::None); // NOR's 75.7 is faster
    }

    #[test]
    fn opening_lap_explains_the_gaps_and_sc_times_are_tagged() {
        let mut record: Record = serde_json::from_str(
            r#"{"type": "board", "lap": 1, "total_laps": 71,
            "track_status": "safety_car",
            "board": [
              {"driver_number": 1, "code": "VER", "position": 15, "lap_number": 1,
               "gap_to_leader_ms": 9000, "sectors_ms": [null, 39288, 17131],
               "best_sectors_ms": [null, 39288, 17131], "last_lap_time_ms": null}],
            "predictions": [],
            "focus": {"driver_number": 1, "position": 15, "ahead": null,
                      "behind": null, "outcome": null}}"#,
        )
        .unwrap();
        let s = sector_times(&record).unwrap();
        assert!(s.note.is_some_and(|n| n.contains("opening lap")));
        assert_eq!(s.neutralised, Some("SC"));
        let html = dashboard_update(&to_view(&record)).into_string();
        assert!(html.contains("sector-note") && html.contains(">SC<"));

        // Later, racing, all times in: no note, no tag.
        record.track_status = Some("green".into());
        record.board[0].lap_number = Some(10);
        record.board[0].sectors_ms[0] = Some(21_320);
        record.board[0].last_lap_time_ms = Some(73_900);
        let s = sector_times(&record).unwrap();
        assert!(s.note.is_none() && s.neutralised.is_none());
    }

    #[test]
    fn tower_and_sectors_render_in_a_live_update() {
        let html = dashboard_update(&to_view(&tower_record())).into_string();
        assert!(html.contains("id=\"timing-tower\"") && html.contains("id=\"sector-times\""));
        assert!(html.contains("+1 LAP") && html.contains(">OUT<"));
        assert!(html.contains("1:16.200"));
        // VER on 3-lap-old hards: white H badge, laps in their own column.
        assert!(html.contains(r#"<span class="tyre-badge hard" title="HARD">H</span>"#));
        assert!(html.contains(r#"<td class="num laps">3</td>"#));
    }

    #[test]
    fn field_lists_every_simulated_car_in_predicted_order() {
        let record: Record = serde_json::from_str(
            r#"{"type": "prediction", "lap": 30, "total_laps": 71,
            "board": [
              {"driver_number": 1, "code": "VER", "position": 3, "gap_to_leader_ms": 4000},
              {"driver_number": 4, "code": "NOR", "position": 1, "gap_to_leader_ms": 0},
              {"driver_number": 12, "code": "ANT", "position": 2, "gap_to_leader_ms": 2000}],
            "predictions": [
              {"driver_number": 12, "win_prob": 0.3, "expected_position": 2.1,
               "position_probs": [0.3, 0.45, 0.25]},
              {"driver_number": 4, "win_prob": 0.6, "expected_position": 1.5,
               "position_probs": [0.6, 0.3, 0.1]},
              {"driver_number": 1, "win_prob": 0.1, "expected_position": 2.4,
               "position_probs": [0.1, 0.25, 0.65]}],
            "focus": {"driver_number": 1, "position": 3, "ahead": null, "behind": null,
                      "outcome": {"driver_number": 1, "win_prob": 0.1,
                                  "position_probs": [0.1, 0.25, 0.65]}}}"#,
        )
        .unwrap();
        let field = field_predictions(&record);
        let rows: Vec<(u32, &str, u32, bool)> = field
            .iter()
            .map(|p| {
                (
                    p.position,
                    p.label.as_str(),
                    p.probability_pct.round() as u32,
                    p.own,
                )
            })
            .collect();
        // Ordered by expected finish; each % is the chance of that exact place.
        assert_eq!(
            rows,
            [
                (1, "NOR", 60, false),
                (2, "ANT", 45, false),
                (3, "VER", 65, true)
            ]
        );

        let html = dashboard_update(&to_view(&record)).into_string();
        assert!(html.contains("VER — most likely finish"));
        assert!(html.contains(r#"<li class="own">"#));
    }

    #[test]
    fn waiting_page_shows_no_made_up_numbers() {
        let view = waiting_view("/ws", None);

        assert!(view.predictions.is_empty() && view.cars_on_track.is_empty());
        assert!(view.gap_ahead.is_none() && view.gap_behind.is_none() && view.tyres.is_none());
        assert_eq!(view.total_laps, 0);
        assert_eq!(view.offensive.confidence_pct, None);
        assert_eq!(view.ws_url.as_deref(), Some("/ws"));
    }
}
