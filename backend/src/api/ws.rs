//! Browser-facing WebSocket: pushes every prediction to every client.
//!
//! On connect a client gets a `hello`, then the circuit's `track_outline`
//! if ingestion has sent one, then the latest prediction (so a
//! dashboard opened mid-race isn't blank until the next run), then each new
//! one as it is made. Messages are the JSON `PredictionRecord`s from
//! `simulation/runner.rs`. The one thing a client may send is
//! `{"type": "watch", "drivers": [...]}`: the cars its viewers have chosen,
//! which the runner compares strategies for (`app::Watched`).

use axum::{
    extract::{
        State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    response::Response,
};
use tokio::sync::broadcast::error::RecvError;

use crate::app::AppState;

const HELLO: &str = r#"{"type":"hello","v":1}"#;

pub async fn ws_handler(ws: WebSocketUpgrade, State(state): State<AppState>) -> Response {
    ws.on_upgrade(move |socket| handle_browser_socket(socket, state))
}

async fn send_text(socket: &mut WebSocket, text: &str) -> bool {
    socket
        .send(Message::Text(text.to_owned().into()))
        .await
        .is_ok()
}

/// `{"type": "watch", "drivers": [4, 81]}` from a client: the cars its
/// viewers have chosen, replacing what it said before.
#[derive(serde::Deserialize)]
struct Watch {
    #[serde(rename = "type")]
    kind: String,
    drivers: Vec<u32>,
}

static NEXT_CONNECTION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

async fn handle_browser_socket(mut socket: WebSocket, state: AppState) {
    println!("Browser client connected");
    let connection = NEXT_CONNECTION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);

    // Subscribe before reading the latest, so nothing made in between is missed.
    let mut predictions = state.predictions.subscribe();
    let latest = state.latest_prediction.read().await.clone();
    let outline = state.live.read().await.track_outline.clone();

    if !send_text(&mut socket, HELLO).await {
        return; // Client disconnected during the handshake.
    }
    // The circuit's outline first, so the first record draws its map.
    if let Some(outline) = outline
        && !send_text(&mut socket, &outline.frame()).await
    {
        return;
    }
    if let Some(latest) = latest
        && !send_text(&mut socket, &latest).await
    {
        return;
    }

    loop {
        tokio::select! {
            prediction = predictions.recv() => match prediction {
                Ok(json) => {
                    if !send_text(&mut socket, &json).await {
                        break;
                    }
                }
                // A slow client skips predictions it was too slow for; the
                // next one supersedes them anyway.
                Err(RecvError::Lagged(skipped)) => {
                    eprintln!("Browser client lagging; skipped {skipped} predictions");
                }
                Err(RecvError::Closed) => break,
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | None => break,
                Some(Err(error)) => {
                    eprintln!("WebSocket error: {error}");
                    break;
                }
                Some(Ok(Message::Text(text))) => {
                    if let Ok(watch) = serde_json::from_str::<Watch>(&text)
                        && watch.kind == "watch"
                    {
                        let mut drivers = watch.drivers;
                        drivers.retain(|&n| n <= 199);
                        drivers.truncate(22);
                        state.watched.set(connection, drivers);
                    }
                }
                Some(Ok(_)) => {} // Ignore binary, ping and pong.
            },
        }
    }

    state.watched.set(connection, Vec::new());
    println!("Browser client disconnected");
}
