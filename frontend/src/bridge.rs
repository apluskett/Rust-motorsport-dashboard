//! Backend predictions -> dashboard HTML -> browsers.
//!
//! The backend's `/ws` sends JSON `PredictionRecord`s (see
//! `backend/src/simulation/runner.rs`), but the htmx WebSocket extension in
//! the browser swaps in HTML. So the frontend server sits in between:
//!
//! ```text
//! backend /ws (JSON) -> run(): one client connection, reconnects
//!   -> render(): PredictionRecord -> DashboardView -> live_updates HTML
//!   -> Live: latest fragment + broadcast -> browser_ws(): every browser on /ws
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
use tokio::sync::{RwLock, broadcast, broadcast::error::RecvError};
use tokio_tungstenite::{connect_async, tungstenite::Message as BackendMessage};

use crate::live_updates::dashboard_update;
use crate::view::{CarRole, DashboardView, Gap, PlacePrediction, Recommendation, TrackCar};

/// Positions shown for "our car": the most likely few, in position order.
const FOCUS_POSITIONS_SHOWN: usize = 4;
/// Cars shown when no focus car is set: the likeliest winners.
const WINNERS_SHOWN: usize = 5;
/// Lap time assumed for spacing dots until a real one arrives.
const DEFAULT_LAP_S: f64 = 75.0;
const MAX_RECONNECT_DELAY: Duration = Duration::from_secs(10);

/// The latest rendered update, and a channel that sends each new one.
#[derive(Clone)]
pub struct Live {
    latest: Arc<RwLock<Option<String>>>,
    updates: broadcast::Sender<String>,
}

impl Live {
    pub fn new() -> Self {
        Self {
            latest: Arc::new(RwLock::new(None)),
            updates: broadcast::channel(16).0,
        }
    }

    async fn publish(&self, html: String) {
        *self.latest.write().await = Some(html.clone());
        // No browsers connected is fine: the next one gets `latest`.
        let _ = self.updates.send(html);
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
                            if let Some(html) = render(text.as_str()) {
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

pub async fn browser_ws(ws: WebSocketUpgrade, State(live): State<Live>) -> Response {
    ws.on_upgrade(move |socket| serve_browser(socket, live))
}

async fn serve_browser(mut socket: WebSocket, live: Live) {
    // Subscribe before reading the latest, so nothing made in between is missed.
    let mut updates = live.updates.subscribe();
    let latest = live.latest.read().await.clone();
    if let Some(html) = latest
        && socket.send(Message::Text(html.into())).await.is_err()
    {
        return;
    }
    loop {
        tokio::select! {
            update = updates.recv() => match update {
                Ok(html) => {
                    if socket.send(Message::Text(html.into())).await.is_err() {
                        break;
                    }
                }
                // Each update replaces the whole panel, so skipping is safe.
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => break,
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => {} // the browser has nothing to say
            },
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
    session_type: Option<String>,
    /// `green`, `safety_car`, ... (the backend's `FlagState`).
    track_status: Option<String>,
    #[serde(default)]
    board: Vec<BoardRow>,
    #[serde(default)]
    predictions: Vec<Outcome>,
    focus: Option<Focus>,
}

#[derive(Debug, Deserialize)]
struct BoardRow {
    driver_number: u32,
    code: Option<String>,
    position: Option<u32>,
    gap_to_leader_ms: Option<i64>,
    last_lap_time_ms: Option<i64>,
    compound: Option<String>,
    tyre_age_laps: Option<u32>,
    #[serde(default)]
    pit_stops: u32,
}

#[derive(Debug, Deserialize)]
struct Outcome {
    driver_number: u32,
    win_prob: f64,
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
/// prediction (the backend's `hello`) or doesn't parse.
pub fn render(json: &str) -> Option<String> {
    let record: Record = match serde_json::from_str(json) {
        Ok(record) => record,
        Err(error) => {
            eprintln!("Bridge skipped an unreadable backend message: {error}");
            return None;
        }
    };
    if record.kind != "prediction" {
        return None;
    }
    Some(dashboard_update(&to_view(&record)).into_string())
}

/// The page before any prediction arrives: empty live panels, so nothing
/// made up is ever shown as live.
pub fn waiting_view(ws_url: &str) -> DashboardView {
    let mut view = blank_view();
    view.ws_url = Some(ws_url.to_owned());
    view
}

/// The sample layout with every race-data field emptied. Only the team
/// name, the circuit and the snapshot buttons remain.
fn blank_view() -> DashboardView {
    DashboardView {
        lap: 0,
        total_laps: 0,
        tyres: None,
        session: "Waiting for data".into(),
        gap_ahead: None,
        gap_behind: None,
        cars_on_track: Vec::new(),
        offensive: Recommendation::pending(),
        defensive: Recommendation::pending(),
        predictions: Vec::new(),
        selected_snapshot: None,
        ..DashboardView::sample()
    }
}

fn to_view(record: &Record) -> DashboardView {
    let mut view = blank_view();
    view.lap = record.lap;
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
    view.predictions = place_predictions(record);
    view.cars_on_track = cars_on_track(record);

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

/// With a focus car: its most likely finishing positions. Without one: the
/// likeliest winners, each shown as their chance of P1.
fn place_predictions(record: &Record) -> Vec<PlacePrediction> {
    if let Some(focus) = &record.focus
        && let Some(outcome) = &focus.outcome
    {
        let mut likely: Vec<(usize, f64)> =
            outcome.position_probs.iter().copied().enumerate().collect();
        likely.sort_by(|a, b| b.1.total_cmp(&a.1));
        likely.truncate(FOCUS_POSITIONS_SHOWN);
        likely.sort_by_key(|&(i, _)| i);
        return likely
            .into_iter()
            .map(|(i, p)| PlacePrediction {
                position: i as u32 + 1,
                car_number: focus.driver_number,
                probability_pct: p * 100.0,
            })
            .collect();
    }
    let mut winners: Vec<&Outcome> = record.predictions.iter().collect();
    winners.sort_by(|a, b| b.win_prob.total_cmp(&a.win_prob));
    winners
        .into_iter()
        .take(WINNERS_SHOWN)
        .map(|o| PlacePrediction {
            position: 1,
            car_number: o.driver_number,
            probability_pct: o.win_prob * 100.0,
        })
        .collect()
}

/// Dots on the track map. Timing data has no on-track positions, so each
/// car is placed by its gap to the leader as a fraction of a lap behind
/// him, with the leader at the start/finish line. Spacing is real; where
/// the pack is on the circuit is not. Lapped cars (no gap) are left off.
fn cars_on_track(record: &Record) -> Vec<TrackCar> {
    let leader_lap_s = record
        .board
        .iter()
        .find(|r| r.position == Some(1))
        .and_then(|r| r.last_lap_time_ms)
        .filter(|&ms| ms > 0)
        .map_or(DEFAULT_LAP_S, |ms| ms as f64 / 1000.0);
    let focus = record.focus.as_ref();
    let role = |n: u32| match focus {
        Some(f) if f.driver_number == n => CarRole::Own,
        Some(f) if f.ahead.as_ref().is_some_and(|a| a.driver_number == n) => CarRole::Ahead,
        Some(f) if f.behind.as_ref().is_some_and(|b| b.driver_number == n) => CarRole::Behind,
        _ => CarRole::Other,
    };
    record
        .board
        .iter()
        .filter(|r| r.position.is_some())
        .filter_map(|r| {
            let gap_s = r.gap_to_leader_ms? as f64 / 1000.0;
            Some(TrackCar {
                label: r
                    .code
                    .clone()
                    .unwrap_or_else(|| r.driver_number.to_string()),
                progress: (-gap_s / leader_lap_s).rem_euclid(1.0),
                role: role(r.driver_number),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn prediction_renders_every_live_panel_with_real_numbers() {
        let html = render(&record(false)).unwrap();
        assert_eq!(html.matches("hx-swap-oob=\"true\"").count(), 6);
        assert!(html.contains("12 / 71"));
        assert!(html.contains("id=\"predictions\""));
        assert!(html.contains("id=\"track-map\""));
        // No focus car: likeliest winners.
        assert!(html.contains("56%") && html.contains("23%"));
        assert!(html.contains("NOR") && html.contains("ANT"));
        assert!(!html.contains("BOR")); // lapped: no gap, not drawn
    }

    #[test]
    fn focus_car_shows_its_likeliest_positions_in_order() {
        let view = to_view(&serde_json::from_str(&record(true)).unwrap());
        let shown: Vec<(u32, u32)> = view
            .predictions
            .iter()
            .map(|p| (p.position, p.probability_pct.round() as u32))
            .collect();
        assert_eq!(shown, vec![(1, 56), (2, 22), (3, 12), (4, 6)]);
        assert!(view.predictions.iter().all(|p| p.car_number == 4));
        assert_eq!(view.gap_behind.as_ref().unwrap().position, 2);
        assert!(matches!(view.cars_on_track[0].role, CarRole::Own));
        assert!(matches!(view.cars_on_track[1].role, CarRole::Behind));
        assert_eq!((view.lap, view.total_laps), (12, 71));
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
    fn live_update_carries_no_sample_numbers() {
        let html = render(&record(false)).unwrap();
        let sample = DashboardView::sample();
        assert!(!html.contains(&format!("{} / {}", sample.lap, sample.total_laps)));
        assert!(!html.contains("+1.842") && !html.contains("-2.115"));
        assert!(!html.contains(sample.tyres.as_deref().unwrap()));
    }

    #[test]
    fn cars_are_spaced_by_gap_behind_the_leader() {
        let view = to_view(&serde_json::from_str(&record(false)).unwrap());
        assert_eq!(view.cars_on_track[0].progress, 0.0);
        let behind = view.cars_on_track[1].progress;
        // 1.824 s behind on a 74.36 s lap: just short of the line.
        assert!((behind - (1.0 - 1.824 / 74.36)).abs() < 1e-9);
    }

    #[test]
    fn waiting_page_shows_no_made_up_numbers() {
        let view = waiting_view("/ws");
        assert!(view.predictions.is_empty() && view.cars_on_track.is_empty());
        assert!(view.gap_ahead.is_none() && view.gap_behind.is_none() && view.tyres.is_none());
        assert_eq!(view.total_laps, 0);
        assert_eq!(view.offensive.confidence_pct, None);
        assert_eq!(view.ws_url.as_deref(), Some("/ws"));
    }
}
