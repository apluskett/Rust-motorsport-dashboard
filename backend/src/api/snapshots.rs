//! `POST /snapshots {"seconds": 15}`: save the last 15 seconds of race data
//! and predictions to the snapshot data lake (`datalake.rs`), then index it
//! in Postgres (`captures`).
//!
//! Answers 201 with what was saved and where, 400 for a window outside
//! 1..=SNAPSHOT_RETAIN_S, 409 when there is no session or nothing arrived
//! in the window, and 500 only when the lake write fails. A database
//! outage doesn't fail a capture: the file is the record, and the reply
//! says it isn't indexed (`id: null`, `indexed: false`).
//!
//! `GET /snapshots` lists every capture in the lake, newest first, and
//! `GET /snapshots/file?path=...` returns one: the export path, which
//! reads files and never the race database.

use axum::{
    Json,
    extract::{Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};

use crate::app::AppState;
use crate::datalake::CaptureMeta;
use crate::db_writer;
use crate::snapshots::{self, Counts};

#[derive(Debug, Deserialize)]
pub struct CaptureRequest {
    pub seconds: u64,
}

#[derive(Debug, Serialize)]
pub struct CaptureSaved {
    /// The `captures` row; `None` when the database couldn't index it.
    pub id: Option<i64>,
    pub indexed: bool,
    /// Where the capture is, relative to the lake root.
    pub lake_path: String,
    pub bytes: u64,
    pub seconds: u64,
    /// Laps the leader had completed (what `captures.lap_number` stores).
    pub lap: i16,
    /// The race distance, so the dashboard can show the lap being run as
    /// its header does; `None` without a lap count.
    pub total_laps: Option<u32>,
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

    let (session_id, lap, total_laps, meta) = {
        let live = state.live.read().await;
        let meta = live.session.clone();
        (
            live.session_id,
            live.leader_laps(),
            meta.as_ref().and_then(|s| s.total_laps),
            meta,
        )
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
    let counts = snapshots::counts(&entries);
    let document = snapshots::capture_document(request.seconds, requested_at_ms, &entries);

    // The lake first: it's the record, and it doesn't need the database.
    let lake = state.datalake.clone();
    let seconds = request.seconds;
    let filed = tokio::task::spawn_blocking(move || {
        let meta = meta.as_ref();
        lake.file(
            &CaptureMeta {
                season: meta.map(|m| m.season),
                event_name: meta.map(|m| m.event_name.as_str()),
                session_type: meta.map(|m| m.session_type.as_str()),
                lap,
                window_s: seconds,
                requested_at_ms,
            },
            &document,
        )
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|r| r.map_err(|e| e.to_string()))
    .map_err(|error| {
        eprintln!("Failed to file snapshot in the data lake: {error}");
        fail(StatusCode::INTERNAL_SERVER_ERROR, "data_lake_error")
    })?;

    let summary = serde_json::json!({
        "seconds": request.seconds,
        "entries": entries.len(),
        "bytes": filed.bytes,
        "counts": counts,
    });
    let window = i16::try_from(request.seconds).unwrap_or(i16::MAX);
    let id =
        match db_writer::index_capture(&state.pool, session_id, window, lap, &filed.path, summary)
            .await
        {
            Ok(id) => Some(id),
            Err(error) => {
                eprintln!("Snapshot {} filed but not indexed: {error}", filed.path);
                None
            }
        };

    let saved = CaptureSaved {
        id,
        indexed: id.is_some(),
        lake_path: filed.path,
        bytes: filed.bytes,
        seconds: request.seconds,
        lap,
        total_laps,
        entries: entries.len(),
        counts,
    };
    println!(
        "Saved snapshot {:?} to the data lake: {} ({} entries, lap {lap})",
        saved.id, saved.lake_path, saved.entries
    );
    Ok((StatusCode::CREATED, Json(saved)))
}

/// Every capture in the lake, newest first.
pub async fn list_handler(State(state): State<AppState>) -> Response {
    let lake = state.datalake.clone();
    match tokio::task::spawn_blocking(move || lake.list()).await {
        Ok(Ok(paths)) => Json(serde_json::json!({ "captures": paths })).into_response(),
        _ => fail(StatusCode::INTERNAL_SERVER_ERROR, "data_lake_error").into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub struct FileQuery {
    path: String,
}

/// One capture, by its lake path. Only paths `list` would return: no
/// `..`, no absolute paths, nothing outside the lake.
pub async fn file_handler(
    State(state): State<AppState>,
    Query(query): Query<FileQuery>,
) -> Response {
    let safe = !query.path.is_empty()
        && !query.path.starts_with('/')
        && query.path.ends_with(".json")
        && query
            .path
            .split('/')
            .all(|part| !part.is_empty() && part != ".." && part != "." && !part.starts_with('.'));
    if !safe {
        return fail(StatusCode::BAD_REQUEST, "not a capture path").into_response();
    }
    let full = state.datalake.root().join(&query.path);
    match tokio::fs::read(&full).await {
        Ok(body) => ([(header::CONTENT_TYPE, "application/json")], body).into_response(),
        Err(_) => fail(StatusCode::NOT_FOUND, "no such capture").into_response(),
    }
}
