use axum::{
    extract::ws::{Message, WebSocket, WebSocketUpgrade},
    response::Response,
};

use axum::extract::State;
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;

use crate::AppState;

pub async fn ws_handler(ws: WebSocketUpgrade, State(app): State<AppState>) -> Response {
    let predictions = app.predictions.subscribe();
    ws.on_upgrade(move |socket| handle_browser_socket(socket, predictions))
}

async fn handle_browser_socket(
    mut socket: WebSocket,
    mut predictions: broadcast::Receiver<String>,
) {
    println!("Browser client connected");

    // Send the greeting first.
    let greeting = Message::Text("hello from backend".into());

    if socket.send(greeting).await.is_err() {
        return; // Client disconnected during the handshake.
    }

    // Wait for messages from the browser or new race predictions.
    loop {
        tokio::select! {
            // Handle incoming browser messages.
            result = socket.recv() => {
                match result {
                    Some(Ok(Message::Text(text))) => {
                        println!("Browser says: {}", text.as_str());

                        let reply = Message::Text(format!("echo: {}", text).into());

                        if socket.send(reply).await.is_err() {
                            break;
                        }
                    }

                    Some(Ok(Message::Close(_))) | None => {
                        break; // Browser closed the connection.
                    }

                    Some(Ok(_)) => {
                        // Ignore ping, pong, and binary messages.
                    }

                    Some(Err(error)) => {
                        eprintln!("WebSocket error: {error}");
                        break;
                    }
                }
            }

            // Handle new race predictions.
            result = predictions.recv() => {
                match result {
                    Ok(json) => {
                        if socket.send(Message::Text(json.into())).await.is_err() {
                            break;
                        }
                    }

                    Err(RecvError::Closed) => {
                        break; // No more predictions are coming.
                    }

                    Err(RecvError::Lagged(missed)) => {
                        // This browser fell behind. Skip to the current
                        // prediction rather than holding the channel open
                        // for every other client.
                        eprintln!("Browser missed {missed} predictions");
                        continue;
                    }
                }
            }
        }
    }

    println!("Browser client disconnected");
}
