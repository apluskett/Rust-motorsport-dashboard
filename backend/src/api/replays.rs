//! Historic mode over HTTP: upload a race file, then watch it.
//!
//! ```text
//! POST /replays?speed=10   body: the file   -> 201 ReplayInfo | 4xx {"error"}
//! GET  /replays/{id}/ws    WebSocket: PredictionRecord JSON, as /ws sends
//! ```
//!
//! See `replays.rs` for what a replay is and why it's kept apart from the
//! live race.

use axum::{
    Json,
    extract::{
        Path, Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use tokio::sync::broadcast::error::RecvError;

use crate::app::AppState;
use crate::replays::ReplayError;

/// Largest upload accepted (a full race capture with car positions is
/// about 40 MB).
pub const MAX_UPLOAD_BYTES: usize = 128 * 1024 * 1024;

#[derive(Debug, Deserialize)]
struct WatchMessage {
    #[serde(rename = "type")]
    kind: String,
    drivers: Vec<u32>,
}

#[derive(Debug, Deserialize)]
pub struct StartQuery {
    #[serde(default)]
    speed: Option<u32>,
}

pub async fn start_handler(
    State(state): State<AppState>,
    Query(query): Query<StartQuery>,
    body: String,
) -> Response {
    let started = state
        .replays
        .start(
            body,
            query.speed.unwrap_or(10),
            &state.shaper_url,
            &state.replay_settings,
        )
        .await;
    match started {
        Ok(info) => (StatusCode::CREATED, Json(info)).into_response(),
        Err(error) => {
            let status = match error {
                ReplayError::Unreadable(_) => StatusCode::UNPROCESSABLE_ENTITY,
                ReplayError::ShaperUnavailable(_) => StatusCode::BAD_GATEWAY,
                ReplayError::TooMany => StatusCode::SERVICE_UNAVAILABLE,
            };
            eprintln!("Historic replay refused: {error}");
            (
                status,
                Json(serde_json::json!({ "error": error.to_string() })),
            )
                .into_response()
        }
    }
}

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Path(id): Path<u64>,
) -> Response {
    let Some(watching) = state.replays.watch(id).await else {
        return (StatusCode::NOT_FOUND, "no such replay (it may have ended)").into_response();
    };
    ws.on_upgrade(move |socket| serve(socket, watching))
}

async fn serve(
    mut socket: WebSocket,
    (first, mut records, viewer): (
        Vec<std::sync::Arc<str>>,
        tokio::sync::broadcast::Receiver<std::sync::Arc<str>>,
        crate::replays::Viewer,
    ),
) {
    for message in first {
        if socket
            .send(Message::Text(message.to_string().into()))
            .await
            .is_err()
        {
            return;
        }
    }
    loop {
        tokio::select! {
            record = records.recv() => match record {
                Ok(json) => {
                    if socket.send(Message::Text(json.to_string().into())).await.is_err() {
                        break;
                    }
                }
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(Message::Text(text))) => {
                    // The viewer's chosen car, as on /ws.
                    if let Ok(watch) = serde_json::from_str::<WatchMessage>(&text)
                        && watch.kind == "watch"
                    {
                        viewer.watch(watch.drivers);
                    }
                }
                Some(Ok(_)) => {}
            },
        }
    }
}
