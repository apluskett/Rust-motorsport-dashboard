mod db_writer;
mod race_state;
mod simulation;

use crate::race_state::state::{RaceMessage, RaceState};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::Response;

use axum::{
    Router,
    routing::{get /*post*/},
};

#[tokio::main]
async fn main() {
    // sets the app and listener to listen on port 3369
    let listener = tokio::net::TcpListener::bind("0.0.0.0:3369").await.unwrap();
    let app = Router::new()
        .route("/health", get(service_health_check))
        .route("/ingest", get(ingest_handler));

    // starts the server
    axum::serve(listener, app).await.unwrap();
}

async fn service_health_check() -> &'static str {
    "OK"
}

// HTTP-to-WebSocket handshake - ZE
async fn ingest_handler(ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(handle_socket)
}

async fn handle_socket(mut socket: WebSocket) {
    while let Some(msg) = socket.recv().await {
        match msg {
            Ok(Message::Text(text)) => {
                // Parse the incoming JSON into a RaceMessage envelope.
                match serde_json::from_str::<RaceMessage>(text.as_str()) {
                    Ok(message) => {
                        println!(
                            "Received message: seq={}, type={}",
                            message.seq, message.message_type
                        );

                        // Process timing updates.
                        if message.message_type == "timing_update" {
                            match serde_json::from_value::<RaceState>(message.payload) {
                                Ok(race_state) => {
                                    println!(
                                        "Timing update: driver_number={}, position={}",
                                        race_state.driver_number,
                                        race_state.position.unwrap_or(0)
                                    );
                                }
                                Err(err) => {
                                    eprintln!("Failed to parse RaceState payload: {}", err);
                                    // Skip this invalid payload and keep connection alive.
                                }
                            }
                        }
                    }
                    Err(err) => {
                        eprintln!("Failed to parse RaceMessage: {}", err);
                        // Skip this malformed message and keep the connection alive.
                    }
                }
            }
            Ok(Message::Close(_)) => {
                println!("WebSocket connection closed");
                break;
            }
            Ok(_) => {
                // Ignore other message types (binary, ping, pong, etc.)
            }
            Err(err) => {
                eprintln!("WebSocket error: {}", err);
                break;
            }
        }
    }
}
