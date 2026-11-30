//! Backend predictions -> dashboard HTML -> browsers.
//!
//! The backend's `/ws` sends JSON `PredictionRecord`s (see
//! `backend/src/simulation/runner.rs`), but the htmx WebSocket extension in
//! the browser swaps in HTML. So the frontend server sits in between:
//!
//! ```text
//! backend /ws (JSON) -> run(): one client connection, reconnects
//!   -> Live: replay history + broadcast of the JSON records
//!   -> browser_ws(): each browser on /ws, rendered for that viewer's car:
//!      render_for(): PredictionRecord + focus -> DashboardView -> HTML
//! ```
//!
//! Each viewer picks their own car (the header's driver menu). The page
//! sends `{"type": "focus", "driver": 81}`; that browser's updates are
//! rendered around car 81 from then on, and the bridge tells the backend
//! which cars are being watched (`{"type": "watch"}`) so it compares
//! strategies for them too. With no choice, the backend's FOCUS_DRIVER is
//! the car.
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
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::sync::{Mutex, broadcast, broadcast::error::RecvError, watch};
use tokio_tungstenite::{connect_async, tungstenite::Message as BackendMessage};

use crate::live_updates::dashboard_update;
use crate::replay::{Replay, ReplayBuffer, Update};
use crate::track::{self, TrackOutline};
use crate::view::{
    CarRole, DashboardView, FlagView, Gap, PlacePrediction, Recommendation, RosterEntry,
    SectorCell, SectorTimes, TimeMark, TowerRow, TrackCar, WeatherView,
};

/// Positions shown for "our car": the most likely few, in position order.
const FOCUS_POSITIONS_SHOWN: usize = 3;

/// Race pace over a qualifying lap: an outline's reference lap is usually
/// a flying lap, a few percent quicker than the race runs.
const RACE_PACE_FACTOR: f64 = 1.05;
/// Average lap speed assumed with no lap time at all, decimetres a second
/// (55 m/s, about 200 km/h).
const ASSUMED_SPEED_DM_S: f64 = 550.0;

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
    /// Each connected browser's chosen car, by connection.
    viewers: Arc<std::sync::Mutex<std::collections::BTreeMap<u64, u32>>>,
    /// Every chosen car, for the backend (`run` sends it on change).
    watched: Arc<watch::Sender<Vec<u32>>>,
    next_viewer: Arc<std::sync::atomic::AtomicU64>,
}

impl Live {
    pub fn new() -> Self {
        Self {
            updates: broadcast::channel(16).0,
            history: Arc::new(Mutex::new(ReplayBuffer::new(100))),
            track: Arc::new(std::sync::RwLock::new(None)),
            viewers: Arc::default(),
            watched: Arc::new(watch::channel(Vec::new()).0),
            next_viewer: Arc::default(),
        }
    }

    /// A browser chose a car (or `None`: back to the default).
    fn set_viewer(&self, viewer: u64, driver: Option<u32>) {
        let mut viewers = self.viewers.lock().unwrap_or_else(|e| e.into_inner());
        match driver {
            Some(d) => viewers.insert(viewer, d),
            None => viewers.remove(&viewer),
        };
        let mut cars: Vec<u32> = viewers.values().copied().collect();
        cars.sort_unstable();
        cars.dedup();
        self.watched.send_if_modified(|current| {
            let changed = *current != cars;
            *current = cars;
            changed
        });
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
    async fn publish(&self, json: String) {
        let mut history = self.history.lock().await;
        let update = history.push(json);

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

fn watch_message(cars: &[u32]) -> String {
    serde_json::json!({ "type": "watch", "drivers": cars }).to_string()
}

async fn run(url: String, live: Live) {
    let mut delay = Duration::from_secs(1);
    let mut watched = live.watched.subscribe();

    loop {
        match connect_async(url.as_str()).await {
            Ok((mut stream, _)) => {
                println!("Bridge connected to backend at {url}");
                delay = Duration::from_secs(1);
                // A fresh connection knows nothing of who's watching.
                let cars = watched.borrow_and_update().clone();
                if stream
                    .send(BackendMessage::Text(watch_message(&cars).into()))
                    .await
                    .is_err()
                {
                    continue;
                }

                loop {
                    tokio::select! {
                        message = stream.next() => match message {
                            Some(Ok(BackendMessage::Text(text))) => {
                                // The circuit's map: kept, and drawn by the
                                // next record's page (its data-circuit changes).
                                if crate::track_builder::register(text.as_str()) {
                                    continue;
                                }
                                // Only dashboard records go out; their HTML is
                                // made per browser, for its own car.
                                if let Some((_, track)) = render_with_track(text.as_str()) {
                                    // Before publishing, so a page loaded in
                                    // reply to this update draws its circuit.
                                    live.set_track(track);
                                    live.publish(text.to_string()).await;
                                }
                            }
                            Some(Ok(BackendMessage::Close(_))) | None => break,
                            Some(Ok(_)) => {}
                            Some(Err(error)) => {
                                eprintln!("Bridge lost the backend: {error}");
                                break;
                            }
                        },
                        changed = watched.changed() => {
                            if changed.is_err() {
                                break;
                            }
                            let cars = watched.borrow_and_update().clone();
                            if stream.send(BackendMessage::Text(watch_message(&cars).into())).await.is_err() {
                                break;
                            }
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

// Reconnecting browsers tell us their last processed sequence, and the
// car they're watching.
#[derive(Debug, Deserialize)]
struct ResumeRequest {
    #[serde(rename = "type")]
    kind: String,
    last_seq: u64,
    #[serde(default)]
    focus: Option<u32>,
}

#[cfg(test)]
fn parse_resume(text: &str) -> Option<u64> {
    let request: ResumeRequest = serde_json::from_str(text).ok()?;

    if request.kind == "resume" {
        Some(request.last_seq)
    } else {
        None
    }
}

/// What a browser sent: a resume (with its car), or a new choice of car.
#[derive(Debug, PartialEq)]
enum FromBrowser {
    Resume { last_seq: u64, focus: Option<u32> },
    Focus(Option<u32>),
}

#[derive(Debug, Deserialize)]
struct FocusRequest {
    #[serde(rename = "type")]
    kind: String,
    driver: Option<u32>,
}

fn parse_browser(text: &str) -> Option<FromBrowser> {
    if let Ok(r) = serde_json::from_str::<ResumeRequest>(text)
        && r.kind == "resume"
    {
        return Some(FromBrowser::Resume {
            last_seq: r.last_seq,
            focus: r.focus,
        });
    }
    let f: FocusRequest = serde_json::from_str(text).ok()?;
    (f.kind == "focus").then_some(FromBrowser::Focus(f.driver))
}

// Render an update for this browser's car and attach its sequence number
// without changing the panels. `None` if it doesn't render (never for a
// record `run` accepted).
fn frame(update: &Update, reset: bool, focus: Option<u32>) -> Option<String> {
    let (html, _) = render_for(&update.body, focus)?;
    Some(format!(
        "<!-- sprint6 seq={} reset={} -->\n{}",
        update.seq,
        if reset { 1 } else { 0 },
        html
    ))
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
    focus: Option<u32>,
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
        let Some(html) = frame(&update, reset || *pending_reset, focus) else {
            continue;
        };

        if socket.send(Message::Text(html.into())).await.is_err() {
            return false;
        }

        *cursor = update.seq;
        *pending_reset = false;
    }

    true
}

/// Send the newest update again, rendered for a newly chosen car. Marked
/// as a reset, so the page takes it though it has seen that sequence.
async fn rerender_latest(socket: &mut WebSocket, live: &Live, focus: Option<u32>) -> bool {
    let latest = live.history.lock().await.latest().cloned();
    match latest.and_then(|update| frame(&update, true, focus)) {
        Some(html) => socket.send(Message::Text(html.into())).await.is_ok(),
        None => true,
    }
}

async fn serve_browser(mut socket: WebSocket, live: Live) {
    let viewer = live
        .next_viewer
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // Subscribe first so updates made during the handshake are queued.
    let mut updates = live.updates.subscribe();

    // New clients send their last sequence number and car.
    // Older clients may not send one, so start from zero
    // after a short timeout rather than waiting forever.
    let (mut cursor, mut focus) = match tokio::time::timeout(RESUME_TIMEOUT, socket.recv()).await {
        Ok(Some(Ok(Message::Text(text)))) => match parse_browser(&text) {
            Some(FromBrowser::Resume { last_seq, focus }) => (last_seq, focus),
            Some(FromBrowser::Focus(focus)) => (0, focus),
            None => (0, None),
        },

        Err(_) => (0, None),

        _ => return,
    };
    live.set_viewer(viewer, focus);

    let mut pending_reset = false;

    // Catch up before processing live broadcasts.
    if replay_to(&mut socket, &live, &mut cursor, &mut pending_reset, focus).await {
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
                            if let Some(html) = frame(&update, pending_reset, focus)
                                && socket.send(Message::Text(html.into())).await.is_err()
                            {
                                break;
                            }

                            cursor = update.seq;
                            pending_reset = false;
                        }

                        Ok(_) | Err(RecvError::Lagged(_)) => {
                            // A sequence gap occurred. Recover from history.
                            if !replay_to(&mut socket, &live, &mut cursor, &mut pending_reset, focus)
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

                        Some(Ok(Message::Text(text))) => match parse_browser(&text) {
                            Some(FromBrowser::Resume { last_seq, focus: chosen }) => {
                                cursor = last_seq;
                                pending_reset = false;
                                if chosen != focus {
                                    focus = chosen;
                                    live.set_viewer(viewer, focus);
                                }
                                if !replay_to(&mut socket, &live, &mut cursor, &mut pending_reset, focus)
                                    .await
                                {
                                    break;
                                }
                            }
                            Some(FromBrowser::Focus(chosen)) => {
                                focus = chosen;
                                live.set_viewer(viewer, focus);
                                if !rerender_latest(&mut socket, &live, focus).await {
                                    break;
                                }
                            }
                            None => {}
                        },

                        Some(Ok(_)) => {}
                    }
                }
            }
        }
    }
    live.set_viewer(viewer, None);
}

/// One viewer's historic replay (settings → historic): its own connection
/// to the backend's replay socket at `url`, rendered the same way as live,
/// for the viewer's chosen car. No shared history or resume: the replay
/// belongs to this page alone, and a reload simply starts reading it again
/// from the newest record.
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
    let mut focus: Option<u32> = None;
    let mut latest: Option<String> = None;
    loop {
        tokio::select! {
            message = upstream.next() => match message {
                Some(Ok(BackendMessage::Text(text))) => {
                    if crate::track_builder::register(text.as_str()) {
                        continue;
                    }
                    if let Some((html, _)) = render_for(text.as_str(), focus)
                        && socket.send(Message::Text(html.into())).await.is_err()
                    {
                        break;
                    }
                    latest = Some(text.to_string());
                }
                Some(Ok(BackendMessage::Close(_))) | Some(Err(_)) | None => {
                    let _ = socket.send(Message::Text(replay_ended_note().into())).await;
                    break;
                }
                Some(Ok(_)) => {}
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(Message::Text(text))) => {
                    let chosen = match parse_browser(&text) {
                        Some(FromBrowser::Focus(f)) | Some(FromBrowser::Resume { focus: f, .. }) => f,
                        None => continue,
                    };
                    focus = chosen;
                    let cars: Vec<u32> = focus.into_iter().collect();
                    let _ = upstream.send(BackendMessage::Text(watch_message(&cars).into())).await;
                    if let Some(html) = latest.as_deref().and_then(|j| render_for(j, focus)).map(|(h, _)| h)
                        && socket.send(Message::Text(html.into())).await.is_err()
                    {
                        break;
                    }
                }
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

pub async fn browser_ws(ws: WebSocketUpgrade, State(live): State<Live>) -> Response {
    ws.on_upgrade(move |socket| serve_browser(socket, live))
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
    /// "Now" on the race's own clock (epoch ms): with each car's
    /// `lap_started_ms`, how far round its lap it is.
    #[serde(default)]
    clock_ms: Option<i64>,
    /// "São Paulo Grand Prix": picks the track map (`track::for_event`),
    /// or names the one `track_builder` learns for it.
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

    /// Strategy comparisons for every car someone is watching, keyed by
    /// car number (as text: JSON object keys).
    #[serde(default)]
    strategies: std::collections::BTreeMap<String, Vec<StrategyRow>>,
    #[serde(default)]
    weather: Option<WeatherRow>,
    /// Flags race control is showing individual cars now.
    #[serde(default)]
    driver_flags: Vec<DriverFlagRow>,
    #[serde(default)]
    chequered: bool,
    /// A race before lights out: no gaps between cars yet.
    #[serde(default)]
    before_start: bool,
}

#[derive(Debug, Deserialize)]
struct WeatherRow {
    air_temp_c: Option<f64>,
    track_temp_c: Option<f64>,
    humidity_pct: Option<f64>,
    pressure_hpa: Option<f64>,
    rainfall: Option<bool>,
    wind_speed_ms: Option<f64>,
    wind_direction_deg: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct DriverFlagRow {
    /// `blue`, `black_and_white`, `black`, `black_and_orange`.
    flag: String,
    driver_number: Option<u32>,
    message: String,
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
#[derive(Debug, Clone, Deserialize)]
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
    /// When it last crossed the line (epoch ms, the race's clock).
    #[serde(default)]
    lap_started_ms: Option<i64>,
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

#[derive(Debug, Clone, Deserialize)]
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
    render_for(json, None)
}

/// A backend record as dashboard HTML for a viewer watching `focus`
/// (`None`: the backend's own focus car, if any).
fn render_for(json: &str, focus: Option<u32>) -> Option<(String, Option<&'static TrackOutline>)> {
    let mut record: Record = match serde_json::from_str(json) {
        Ok(record) => record,

        Err(error) => {
            eprintln!("Bridge skipped an unreadable backend message: {error}");
            return None;
        }
    };

    if record.kind != "prediction" && record.kind != "board" {
        return None;
    }

    // Learn the circuit from the cars when there's no committed outline,
    // before drawing, so the update that completes the lap has the map.
    if let Some(event) = record.event_name.as_deref() {
        crate::track_builder::observe(
            event,
            record
                .board
                .iter()
                .map(|r| crate::track_builder::CarSample {
                    number: r.driver_number,
                    lap: r.lap_number,
                    racing: !r.retired && !r.in_pit && r.on_track != Some(false),
                    trail: &r.trail,
                }),
        );
    }

    refocus(&mut record, focus);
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

/// Point the record at the viewer's car: its neighbours and odds from the
/// board and predictions (as the backend's `focus_view` does), and its own
/// strategy comparison. A car not in this session leaves no focus at all,
/// rather than someone else's. Before lights out, no gaps.
fn refocus(record: &mut Record, driver: Option<u32>) {
    if let Some(n) = driver {
        record.focus = record
            .board
            .iter()
            .position(|r| r.driver_number == n)
            .map(|at| {
                let ours = &record.board[at];
                let neighbour = |other: &BoardRow| Neighbour {
                    driver_number: other.driver_number,
                    gap_ms: ours
                        .gap_to_leader_ms
                        .zip(other.gap_to_leader_ms)
                        .map(|(a, b)| (a - b).abs()),
                };
                let running = |r: &&BoardRow| r.position.is_some();
                Focus {
                    driver_number: n,
                    ahead: at
                        .checked_sub(1)
                        .and_then(|i| record.board.get(i))
                        .filter(running)
                        .map(neighbour),
                    behind: record.board.get(at + 1).filter(running).map(neighbour),
                    outcome: record
                        .predictions
                        .iter()
                        .find(|p| p.driver_number == n)
                        .cloned(),
                }
            });
        record.strategy = record
            .strategies
            .get(&n.to_string())
            .cloned()
            .unwrap_or_default();
    }
    if record.before_start
        && let Some(focus) = &mut record.focus
    {
        for side in [&mut focus.ahead, &mut focus.behind].into_iter().flatten() {
            side.gap_ms = None;
        }
    }
}

/// Every car in running order, for the driver menu.
fn roster(record: &Record) -> Vec<RosterEntry> {
    record
        .board
        .iter()
        .map(|r| RosterEntry {
            number: r.driver_number,
            code: r
                .code
                .clone()
                .unwrap_or_else(|| r.driver_number.to_string()),
        })
        .collect()
}

/// "WSW" for 247°.
fn compass(degrees: u32) -> &'static str {
    const POINTS: [&str; 16] = [
        "N", "NNE", "NE", "ENE", "E", "ESE", "SE", "SSE", "S", "SSW", "SW", "WSW", "W", "WNW",
        "NW", "NNW",
    ];
    POINTS[((f64::from(degrees % 360) / 22.5).round() as usize) % 16]
}

fn weather_view(record: &Record) -> Option<WeatherView> {
    let w = record.weather.as_ref()?;
    Some(WeatherView {
        air: w.air_temp_c.map(|t| format!("{t:.1}°C")),
        track: w.track_temp_c.map(|t| format!("{t:.1}°C")),
        humidity: w.humidity_pct.map(|h| format!("{h:.0}%")),
        pressure: w.pressure_hpa.map(|p| format!("{p:.0} hPa")),
        wind: w.wind_speed_ms.map(|v| match w.wind_direction_deg {
            Some(d) => format!("{v:.1} m/s {}", compass(d)),
            None => format!("{v:.1} m/s"),
        }),
        rain: w
            .rainfall
            .map(|r| if r { "Rain" } else { "Dry" }.to_owned()),
    })
}

/// The flag the viewer's car is seeing, most serious first: a red flag,
/// a black flag for it, the safety car, the VSC, its black-and-orange,
/// black-and-white or blue flag, a yellow on track, the chequered flag.
/// `None` is green. Sector yellows aren't per car (race control names a
/// marshal sector, not a car), so a yellow is the whole track's.
fn flag_view(record: &Record) -> Option<FlagView> {
    let ours = record.focus.as_ref().map(|f| f.driver_number);
    let car_flag = |kind: &str| {
        record
            .driver_flags
            .iter()
            .find(|f| f.flag == kind && f.driver_number.is_some() && f.driver_number == ours)
    };
    let view = |class: &'static str, label: &str| {
        Some(FlagView {
            class,
            label: label.to_owned(),
        })
    };
    let track = record.track_status.as_deref();
    if track == Some("red") {
        return view("red", "Red flag");
    }
    if let Some(f) = car_flag("black") {
        return view("black", &f.message);
    }
    match track {
        Some("safety_car") => return view("safety-car", "Safety car"),
        Some("vsc") => return view("vsc", "Virtual safety car"),
        Some("vsc_ending") => return view("vsc", "VSC ending"),
        _ => {}
    }
    for (kind, class) in [
        ("black_and_orange", "black-orange"),
        ("black_and_white", "black-white"),
        ("blue", "blue"),
    ] {
        if let Some(f) = car_flag(kind) {
            return view(class, &f.message);
        }
    }
    if track == Some("yellow") {
        return view("yellow", "Yellow flag");
    }
    if record.chequered {
        return view("chequered", "Chequered flag");
    }
    None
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
    view.roster = roster(record);
    view.focus = record.focus.as_ref().map(|f| f.driver_number);
    view.weather = weather_view(record);
    view.flag = flag_view(record);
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
    // Our car, but no comparison for it: say why, not "not live".
    if record.strategy.is_empty()
        && let Some(focus) = &record.focus
    {
        let row = record
            .board
            .iter()
            .find(|r| r.driver_number == focus.driver_number);
        let who = label_of(record, focus.driver_number);
        let text = if row.is_some_and(|r| r.retired || r.position.is_none()) {
            format!("{who} is out of the race: no strategy to compare.")
        } else if record.before_start {
            "Strategy recommendations start after lights out.".to_owned()
        } else {
            format!("Comparing strategies for {who}; they arrive with the next simulation.")
        };
        view.offensive = Recommendation {
            text: text.clone(),
            confidence_pct: None,
        };
        view.defensive = Recommendation {
            text,
            confidence_pct: None,
        };
    }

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
    name.to_owned()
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
                tyre_note: is_ours(record, r.driver_number)
                    .then(|| tyre_wear(record))
                    .flatten()
                    .map(|wear| format!("{wear}\n\n{}", tyre_fit_detail(record))),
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
/// drawn exactly there. One without (no position feed, e.g. a recording
/// made from timing only) is placed by how far round its lap it is: the
/// race clock's time since it last crossed the line, over its last lap
/// time. It stops just short of the line until timing says it crossed, so
/// a slow lap waits instead of running on into the next one. A car whose
/// last crossing we didn't see (we joined mid-lap) is placed in a race by
/// its gap behind the leader, a fraction of a lap behind him: spacing is
/// real, and the field moves with the leader once his crossing is known.
/// That fallback is races only: in practice and qualifying the gap is to
/// the fastest lap, not a place on track. Cars out of the race (retired,
/// stopped, F1 says off track, or no position at all) are left off, as are
/// cars in the pit lane or garage (F1 still says "on track" there, so
/// they'd pile up at the pit building; the tower shows them as PIT) and
/// lapped cars with no live position.
fn cars_on_track(record: &Record, track: &TrackOutline) -> Vec<TrackCar> {
    let leader = record.board.iter().find(|r| r.position == Some(1));
    let leader_lap_s = typical_lap_s(record, track);
    let leader_progress = leader
        .and_then(|r| lap_progress(record, r, leader_lap_s))
        .unwrap_or(0.0);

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

            if let (Some(now), Some(progress)) =
                (record.clock_ms, lap_progress(record, r, leader_lap_s))
            {
                // A made-up trail along the track, on the race clock, so
                // the page plays these cars back just as it plays live
                // positions: smoothly, a moment behind, following the
                // corners rather than cutting across them.
                let mut car = TrackCar::at_progress(track, r.driver_number, &label, progress, role);
                car.trail = synthetic_trail(r, now, leader_lap_s, track);
                return Some(car);
            }
            if record.session_type.as_deref() != Some("R") {
                return None;
            }
            let gap_s = r.gap_to_leader_ms? as f64 / 1000.0;
            let progress = (leader_progress - gap_s / leader_lap_s).rem_euclid(1.0);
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

/// A lap time for a car with none of its own: the leader's last lap, else
/// the fastest lap anyone has done, else the outline's reference lap at
/// race pace, else the lap's length at an assumed speed. (A fixed guess
/// was too quick for long laps: on Singapore's 98 s lap 1 every car ran
/// out of lap and stacked up at the line.)
fn typical_lap_s(record: &Record, track: &TrackOutline) -> f64 {
    let positive = |ms: i64| (ms > 0).then_some(ms as f64 / 1000.0);
    record
        .board
        .iter()
        .find(|r| r.position == Some(1))
        .and_then(|r| r.last_lap_time_ms)
        .and_then(positive)
        .or_else(|| {
            record
                .board
                .iter()
                .filter_map(|r| r.best_lap_ms.and_then(positive))
                .min_by(f64::total_cmp)
        })
        .or_else(|| track.reference_lap_s.map(|s| s * RACE_PACE_FACTOR))
        .unwrap_or_else(|| track.lap_length() / ASSUMED_SPEED_DM_S)
}

/// Where an overdue car (past its expected lap time, not yet over the
/// line) slows down to: it eases from here towards the line instead of
/// stopping, so overdue cars keep their order instead of stacking.
const EASE_FROM: f64 = 0.95;

/// How far round its lap (0–1) a car is, from the race clock and when it
/// last crossed the line; `None` when either is unknown. Its last lap time
/// paces it, else its best, else `typical_lap_s`. Never reaches 1: the
/// line is crossed when timing says so.
fn lap_progress(record: &Record, row: &BoardRow, typical_lap_s: f64) -> Option<f64> {
    lap_progress_at(row, record.clock_ms?, typical_lap_s)
}

/// Spacing and length of a timing-placed car's made-up trail: the same as
/// the backend keeps for live positions (`TRAIL_MS`).
const SYNTHETIC_STEP_MS: i64 = 250;
const SYNTHETIC_SPAN_MS: i64 = 4_000;

/// Where a timing-placed car was every `SYNTHETIC_STEP_MS` over the last
/// `SYNTHETIC_SPAN_MS` of race time, oldest first, as `[epoch ms, x, y]`
/// on the outline's axes. Only since it crossed the line: before that it
/// was on its previous lap, which an earlier update's trail already gave.
/// Steps are on whole multiples of the step, so consecutive updates give
/// the same sample times and the page doesn't see a car jitter.
fn synthetic_trail(
    row: &BoardRow,
    now_ms: i64,
    typical_lap_s: f64,
    track: &TrackOutline,
) -> Vec<[f64; 3]> {
    let Some(started) = row.lap_started_ms else {
        return Vec::new();
    };
    let newest = now_ms - now_ms.rem_euclid(SYNTHETIC_STEP_MS);
    (0..=SYNTHETIC_SPAN_MS / SYNTHETIC_STEP_MS)
        .rev()
        .map(|k| newest - k * SYNTHETIC_STEP_MS)
        .filter(|&at| at >= started)
        .filter_map(|at| {
            let [x, y] = track.point_at(lap_progress_at(row, at, typical_lap_s)?);
            Some([at as f64, x, y])
        })
        .collect()
}

/// `lap_progress` at a given moment on the race clock.
fn lap_progress_at(row: &BoardRow, now_ms: i64, typical_lap_s: f64) -> Option<f64> {
    let elapsed_s = (now_ms - row.lap_started_ms?) as f64 / 1000.0;
    let lap_s = row
        .last_lap_time_ms
        .or(row.best_lap_ms)
        .filter(|&ms| ms > 0)
        .map_or(typical_lap_s, |ms| ms as f64 / 1000.0);
    let fraction = (elapsed_s / lap_s).max(0.0);
    Some(if fraction <= EASE_FROM {
        fraction
    } else {
        // Same position and speed at EASE_FROM, then ever slower.
        let left = 1.0 - EASE_FROM;
        1.0 - left * (-(fraction - EASE_FROM) / left).exp()
    })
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
        assert_eq!(updates[0].body, "First");

        assert_eq!(updates[1].seq, 2);
        assert_eq!(updates[1].body, "Second");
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
        assert_eq!(updates[0].body, "Update 105");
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

        live.publish(record(false)).await;

        let update = subscriber.recv().await.unwrap();

        // The server accepts sequence 1 instead of ignoring it.
        assert_eq!(update.seq, cursor + 1);

        // The reset flag tells the browser to accept
        // the new sequence even though it previously saw 50.
        assert!(
            frame(&update, pending_reset, None)
                .unwrap()
                .starts_with("<!-- sprint6 seq=1 reset=1 -->\n")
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
            body: record(false),
        };

        let plain = frame(&update, false, None).unwrap();
        assert!(plain.starts_with("<!-- sprint6 seq=7 reset=0 -->\n"));
        assert!(plain.contains("id=\"predictions\""));
        assert!(
            frame(&update, true, None)
                .unwrap()
                .starts_with("<!-- sprint6 seq=7 reset=1 -->\n")
        );
        // Not a dashboard record: nothing to send.
        let hello = Update {
            seq: 8,
            body: r#"{"type":"hello","v":1}"#.into(),
        };
        assert_eq!(frame(&hello, false, None), None);
    }

    #[test]
    fn browsers_say_their_car_on_resume_or_when_they_change_it() {
        assert_eq!(
            parse_browser(r#"{"type":"resume","last_seq":3,"focus":81}"#),
            Some(FromBrowser::Resume {
                last_seq: 3,
                focus: Some(81)
            })
        );
        assert_eq!(
            parse_browser(r#"{"type":"resume","last_seq":3}"#),
            Some(FromBrowser::Resume {
                last_seq: 3,
                focus: None
            })
        );
        assert_eq!(
            parse_browser(r#"{"type":"focus","driver":12}"#),
            Some(FromBrowser::Focus(Some(12)))
        );
        assert_eq!(
            parse_browser(r#"{"type":"focus","driver":null}"#),
            Some(FromBrowser::Focus(None))
        );
        assert_eq!(parse_browser("junk"), None);
    }

    #[test]
    fn each_viewer_gets_the_page_for_their_own_car() {
        // Backend focus is car 4; this viewer chose 12.
        let (html, _) = render_for(&record(true), Some(12)).unwrap();
        let view = {
            let mut r: Record = serde_json::from_str(&record(true)).unwrap();
            refocus(&mut r, Some(12));
            to_view(&r)
        };
        assert_eq!(view.focus, Some(12));
        // 12 is P2: NOR (4) ahead of it, 1.824 s.
        assert_eq!(view.gap_ahead.as_ref().map(|g| g.position), Some(1));
        assert!(html.contains("data-focus=\"12\""));
        // No choice: the backend's car.
        let (default, _) = render_for(&record(true), None).unwrap();
        assert!(default.contains("data-focus=\"4\""));
        // A car not in the session: no focus, not someone else's.
        let (absent, _) = render_for(&record(true), Some(99)).unwrap();
        assert!(absent.contains("data-focus=\"\""));
    }

    #[test]
    fn the_viewers_watched_cars_reach_the_backend() {
        let live = Live::new();
        let mut watched = live.watched.subscribe();
        live.set_viewer(1, Some(81));
        live.set_viewer(2, Some(4));
        live.set_viewer(3, Some(81));
        assert_eq!(*watched.borrow_and_update(), vec![4, 81]);
        live.set_viewer(2, None);
        assert_eq!(*watched.borrow_and_update(), vec![81]);
    }

    #[test]
    fn the_bar_takes_the_colour_of_our_cars_flag() {
        let flagged = |status: &str, extra: &str| {
            let json = record_with_status(true, status);
            let json = format!("{}{extra}}}", &json[..json.len() - 1]);
            let r: Record = serde_json::from_str(&json).unwrap();
            flag_view(&r).map(|f| f.class)
        };
        let blue_for = |n: u32| {
            format!(
                r#", "driver_flags": [{{"flag": "blue", "driver_number": {n},
                    "message": "WAVED BLUE FLAG FOR CAR {n}"}}]"#
            )
        };
        assert_eq!(flagged("green", ""), None);
        assert_eq!(flagged("green", &blue_for(4)), Some("blue"), "our car (4)");
        assert_eq!(flagged("green", &blue_for(12)), None, "someone else's blue");
        assert_eq!(
            flagged("yellow", &blue_for(4)),
            Some("blue"),
            "ours beats a yellow"
        );
        assert_eq!(flagged("safety_car", &blue_for(4)), Some("safety-car"));
        assert_eq!(flagged("red", ""), Some("red"));
        assert_eq!(
            flagged("green", r#", "chequered": true"#),
            Some("chequered")
        );
    }

    #[test]
    fn a_chosen_car_without_a_comparison_says_why() {
        // Car 12 chosen; the backend compared strategies for car 4 only.
        let (html, _) = render_for(&record(true), Some(12)).unwrap();
        assert!(html.contains("Comparing strategies for ANT"));
        assert!(!html.contains("not live yet"));
    }

    #[test]
    fn weather_reads_like_the_broadcast() {
        let json = record(true);
        let json = format!(
            "{}{}}}",
            &json[..json.len() - 1],
            r#", "weather": {"air_temp_c": 11.6, "track_temp_c": 13.1, "humidity_pct": 37.9,
                "pressure_hpa": 945.0, "rainfall": false, "wind_speed_ms": 1.4,
                "wind_direction_deg": 204}"#
        );
        let view = to_view(&serde_json::from_str(&json).unwrap());
        let w = view.weather.unwrap();
        assert_eq!(w.air.as_deref(), Some("11.6°C"));
        assert_eq!(w.track.as_deref(), Some("13.1°C"));
        assert_eq!(w.wind.as_deref(), Some("1.4 m/s SSW"));
        assert_eq!(w.rain.as_deref(), Some("Dry"));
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
        assert_eq!(html.matches("hx-swap-oob=\"true\"").count(), 11);
        assert!(html.contains("4 / 71")); // 3 completed: on lap 4
        assert!(html.contains("Safety car"));
        assert!(html.contains("Paused under the safety car"));
        assert!(!html.contains("Waiting for simulation"));
        // Live board still drives the map and the focus car's panels.
        assert!(html.contains("NOR") && html.contains("ANT"));
        // Tyres are in the tower now, not the header.
        assert!(html.contains("tyre-badge medium"));
        assert!(!html.contains("MEDIUM · 3 laps · 0 stops"));
    }

    #[test]
    fn prediction_renders_every_live_panel_with_real_numbers() {
        let html = render(&record(false)).unwrap();
        assert_eq!(html.matches("hx-swap-oob=\"true\"").count(), 11);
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
    fn a_neutralised_field_shows_in_the_flag_not_the_session() {
        let view =
            to_view(&serde_json::from_str(&record_with_status(false, "safety_car")).unwrap());
        assert_eq!(view.session, "Race");
        assert_eq!(view.flag.map(|f| f.label).as_deref(), Some("Safety car"));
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

    /// A race with no position feed at `clock_ms`: NOR crossed the line at
    /// 1 000 000 on 90 s laps; ANT 2 s behind, crossing unknown (joined
    /// mid-lap); HUL crossed at 1 010 000 on 100 s laps.
    fn timing_only(clock_ms: i64) -> DashboardView {
        let board = format!(
            r#"{{"type": "board", "lap": 20, "total_laps": 71, "session_type": "R",
            "event_name": "São Paulo Grand Prix", "clock_ms": {clock_ms},
            "board": [
              {{"driver_number": 4, "code": "NOR", "position": 1, "gap_to_leader_ms": 0,
               "lap_started_ms": 1000000, "last_lap_time_ms": 90000}},
              {{"driver_number": 12, "code": "ANT", "position": 2, "gap_to_leader_ms": 2000,
               "last_lap_time_ms": 90000}},
              {{"driver_number": 27, "code": "HUL", "position": 3, "gap_to_leader_ms": 9000,
               "lap_started_ms": 1010000, "last_lap_time_ms": 100000}}],
            "predictions": [], "focus": null}}"#
        );
        to_view(&serde_json::from_str(&board).unwrap())
    }

    #[test]
    fn without_positions_cars_drive_round_on_the_race_clock() {
        let track = interlagos();
        let half = timing_only(1_045_000);
        let [nor, ant, hul] = [0, 1, 2].map(|i| place(&half.cars_on_track[i]));
        // 45 s into a 90 s lap: half way round.
        assert_eq!(nor, track.point_at(0.5));
        // Crossing unknown: 2 s behind the leader.
        assert_eq!(ant, track.point_at(0.5 - 2.0 / 90.0));
        // 35 s into a 100 s lap.
        assert_eq!(hul, track.point_at(0.35));

        // 30 s later everyone has moved on.
        let later = timing_only(1_075_000);
        assert_eq!(place(&later.cars_on_track[0]), track.point_at(75.0 / 90.0));
        assert_ne!(place(&later.cars_on_track[1]), ant);

        // Overdue: eases towards the line, never over it, in order.
        let overdue = timing_only(1_200_000);
        let nor = track.point_at(
            1.0 - (1.0 - EASE_FROM) * (-(200.0 / 90.0 - EASE_FROM) / (1.0 - EASE_FROM)).exp(),
        );
        assert_eq!(place(&overdue.cars_on_track[0]), nor);
        assert_ne!(
            place(&overdue.cars_on_track[0]),
            place(&overdue.cars_on_track[2])
        );
    }

    #[test]
    fn timing_placed_cars_get_a_trail_along_the_track_for_smooth_playback() {
        let track = interlagos();
        // 45 s into NOR's lap, 1 s into a crossing for HUL's next lap.
        let view = timing_only(1_045_100);
        let nor = &view.cars_on_track[0];
        let times: Vec<f64> = nor.trail.iter().map(|s| s[0]).collect();
        // Every 250 ms over the last 4 s of race time, oldest first, on
        // whole steps so the next update repeats the same times.
        assert_eq!(times.len(), 17);
        assert_eq!(times.first(), Some(&1_041_000.0));
        assert_eq!(times.last(), Some(&1_045_000.0));
        assert!(times.windows(2).all(|w| w[1] - w[0] == 250.0));
        // Along the track (not a straight line), ending where it's drawn.
        let [_, x, y] = nor.trail[nor.trail.len() - 1];
        assert_eq!([x, y], track.point_at(45.0 / 90.0));
        let [_, x0, y0] = nor.trail[0];
        assert_eq!([x0, y0], track.point_at(41.0 / 90.0));

        // Only since the car crossed the line.
        let just_crossed = timing_only(1_011_100);
        let hul = &just_crossed.cars_on_track[2];
        assert!(hul.trail.iter().all(|s| s[0] >= 1_010_000.0));
        assert_eq!(hul.trail.len(), 5);
        // A car whose crossing we never saw (placed by gap) has none.
        assert!(view.cars_on_track[1].trail.is_empty());
    }

    #[test]
    fn with_no_lap_times_cars_are_paced_on_the_outline_lap_not_a_guess() {
        let track = interlagos();
        let board = r#"{"type": "board", "lap": 0, "session_type": "R",
            "event_name": "São Paulo Grand Prix", "clock_ms": 1060000,
            "board": [
              {"driver_number": 4, "code": "NOR", "position": 1, "gap_to_leader_ms": 0,
               "lap_started_ms": 1000000},
              {"driver_number": 12, "code": "ANT", "position": 2, "gap_to_leader_ms": 800,
               "lap_started_ms": 1000800}],
            "predictions": [], "focus": null}"#;
        let record: Record = serde_json::from_str(board).unwrap();
        // Interlagos's committed outline has no reference lap: its length
        // at 55 m/s.
        let lap_s = track.lap_length() / ASSUMED_SPEED_DM_S;
        assert_eq!(typical_lap_s(&record, track), lap_s);
        let view = to_view(&record);
        // 60 s into a 77 s lap. (Paced on a fixed 75 s guess, Singapore's
        // 98 s lap 1 had every car at the line after 74 s.)
        assert_eq!(place(&view.cars_on_track[0]), track.point_at(60.0 / lap_s));
        assert_ne!(place(&view.cars_on_track[0]), place(&view.cars_on_track[1]));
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
