mod db_writer;
mod race_state;
mod simulation;

use crate::race_state::state::{RaceMessage, RaceState};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::Response;
use axum::{Router, routing::get};

use serde::Serialize;

#[derive(Serialize)]
struct RaceResponse {
    v: u32,

    #[serde(rename = "type")]
    message_type: String,

    seq: u64,

    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

impl RaceResponse {
    fn ack(seq: u64) -> Self {
        Self {
            v: 1,
            message_type: "ack".to_string(),
            seq,
            reason: None,
        }
    }

    fn nack(seq: u64, reason: &str) -> Self {
        Self {
            v: 1,
            message_type: "nack".to_string(),
            seq,
            reason: Some(reason.to_string()),
        }
    }
}

// Serialize and send a response.
// Returns false if serialization or sending fails.
async fn send_response(socket: &mut WebSocket, response: RaceResponse) -> bool {
    let json = match serde_json::to_string(&response) {
        Ok(json) => json,
        Err(err) => {
            eprintln!("Failed to serialize response: {}", err);
            return false;
        }
    };

    match socket.send(Message::Text(json.into())).await {
        Ok(()) => true,
        Err(err) => {
            eprintln!("Failed to send response: {}", err);
            false
        }
    }
}

#[tokio::main]
async fn main() {
    let listener = tokio::net::TcpListener::bind("0.0.0.0:3369").await.unwrap();

    let app = Router::new()
        .route("/health", get(service_health_check))
        .route("/ingest", get(ingest_handler));

    axum::serve(listener, app).await.unwrap();
}

async fn service_health_check() -> &'static str {
    "OK"
}

// HTTP-to-WebSocket handshake.
async fn ingest_handler(ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(handle_socket)
}

async fn handle_socket(mut socket: WebSocket) {
    while let Some(msg) = socket.recv().await {
        match msg {
            Ok(Message::Text(text)) => {
                let message = match serde_json::from_str::<RaceMessage>(text.as_str()) {
                    Ok(message) => message,
                    Err(err) => {
                        eprintln!("Failed to parse RaceMessage: {}", err);

                        // Sequence 0 means the original sequence is unknown.
                        if !send_response(&mut socket, RaceResponse::nack(0, "malformed")).await {
                            break;
                        }

                        continue;
                    }
                };

                let seq = message.seq;

                // Reject unsupported protocol versions and close the connection.
                if message.v != 1 {
                    let _ =
                        send_response(&mut socket, RaceResponse::nack(seq, "unsupported_version"))
                            .await;

                    break;
                }

                println!(
                    "Received message: seq={}, type={}",
                    seq, message.message_type
                );

                match message.message_type.as_str() {
                    "timing_update" => match serde_json::from_value::<RaceState>(message.payload) {
                        Ok(race_state) => {
                            println!(
                                "Timing update: driver_number={}, position={}",
                                race_state.driver_number,
                                race_state.position.unwrap_or(0)
                            );
                        }
                        Err(err) => {
                            eprintln!("Failed to parse RaceState payload: {}", err);

                            if !send_response(&mut socket, RaceResponse::nack(seq, "malformed"))
                                .await
                            {
                                break;
                            }

                            continue;
                        }
                    },

                    "session_start" | "heartbeat" => {
                        // Supported message types that need no additional
                        // payload processing here.
                    }

                    _ => {
                        eprintln!("Unknown message type: {}", message.message_type);

                        if !send_response(
                            &mut socket,
                            RaceResponse::nack(seq, "unknown_message_type"),
                        )
                        .await
                        {
                            break;
                        }

                        continue;
                    }
                }

                // ACK a valid, supported message.
                if !send_response(&mut socket, RaceResponse::ack(seq)).await {
                    break;
                }
            }

            Ok(Message::Close(_)) => {
                println!("WebSocket connection closed");
                break;
            }

            Ok(_) => {
                // Ignore other message types.
            }

            Err(err) => {
                eprintln!("WebSocket error: {}", err);
                break;
            }
        }
    }
}
