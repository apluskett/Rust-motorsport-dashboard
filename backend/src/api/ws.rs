//! Browser-facing WebSocket: pushes every prediction to every client.
//!
//! On connect a client gets a `hello`, then the latest prediction (so a
//! dashboard opened mid-race isn't blank until the next run), then each new
//! one as it is made. Messages are the JSON `PredictionRecord`s from
//! `simulation/runner.rs`. Anything the client sends is ignored.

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

async fn handle_browser_socket(mut socket: WebSocket, state: AppState) {
    println!("Browser client connected");

    // Subscribe before reading the latest, so nothing made in between is missed.
    let mut predictions = state.predictions.subscribe();
    let latest = state.latest_prediction.read().await.clone();

    if !send_text(&mut socket, HELLO).await {
        return; // Client disconnected during the handshake.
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
                Some(Ok(_)) => {} // Ignore text, binary, ping and pong.
            },
        }
    }

    println!("Browser client disconnected");
}
