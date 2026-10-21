mod race_state;
mod simulation;
mod db_writer;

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
                println!("Received: {}",text);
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