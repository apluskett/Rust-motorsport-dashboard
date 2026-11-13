//! `POST /snapshots {"seconds": 15}`: save the last 15 seconds of race data
//! and predictions as one `state_snapshots` row flagged `capture`.
//!
//! Answers 201 with the new row id and what it holds, 400 for a window
//! outside 1..=SNAPSHOT_RETAIN_S, 409 when there is no session or nothing
//! arrived in the window, and 500 when the database write fails.

use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};

use crate::app::AppState;
use crate::db_writer;
use crate::snapshots::{self, Counts};

#[derive(Debug, Deserialize)]
pub struct CaptureRequest {
    pub seconds: u64,
}

#[derive(Debug, Serialize)]
pub struct CaptureSaved {
    pub id: i64,
    pub seconds: u64,
    pub lap: i16,
    pub entries: usize,
    #[serde(flatten)]
    pub counts: Counts,
}

type Failure = (StatusCode, Json<serde_json::Value>);

fn fail(status: StatusCode, reason: &str) -> Failure {
    (status, Json(serde_json::json!({ "error": reason })))
}

pub async fn capture_handler(
    State(state): State<AppState>,
    Json(request): Json<CaptureRequest>,
) -> Result<(StatusCode, Json<CaptureSaved>), Failure> {
    let retain_s = state.snapshots.retain_s();
    if request.seconds == 0 || request.seconds > retain_s {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            &format!("seconds must be between 1 and {retain_s}"),
        ));
    }

    let (session_id, lap) = {
        let live = state.live.read().await;
        (live.session_id, live.leader_laps())
    };
    let Some(session_id) = session_id else {
        return Err(fail(StatusCode::CONFLICT, "no session has started"));
    };

    let requested_at_ms = snapshots::now_ms();
    let entries = state.snapshots.window(request.seconds);
    if entries.is_empty() {
        return Err(fail(
            StatusCode::CONFLICT,
            &format!("nothing arrived in the last {} s", request.seconds),
        ));
    }

    let lap = i16::try_from(lap).unwrap_or(i16::MAX);
    let document = snapshots::capture_document(request.seconds, requested_at_ms, &entries);
    let id = db_writer::write_capture(&state.pool, session_id, lap, document)
        .await
        .map_err(|error| {
            eprintln!("Failed to save snapshot capture: {error}");
            fail(StatusCode::INTERNAL_SERVER_ERROR, "database_error")
        })?;

    let saved = CaptureSaved {
        id,
        seconds: request.seconds,
        lap,
        entries: entries.len(),
        counts: snapshots::counts(&entries),
    };
    println!(
        "Saved snapshot {id}: last {} s, {} entries, lap {lap}",
        saved.seconds, saved.entries
    );
    Ok((StatusCode::CREATED, Json(saved)))
}
