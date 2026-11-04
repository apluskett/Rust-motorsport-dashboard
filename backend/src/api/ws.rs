use axum::{
    extract::ws::{Message, WebSocket, WebSocketUpgrade},
    response::Response,
};

pub async fn ws_handler(ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(handle_browser_socket)
}

async fn handle_browser_socket(mut socket: WebSocket) {
    println!("Browser client connected");

    // Send the greeting first.
    let greeting = Message::Text("hello from backend".into());

    if socket.send(greeting).await.is_err() {
        return; // Client disconnected during the handshake.
    }

    // Wait for messages from the browser.
    while let Some(result) = socket.recv().await {
        match result {
            Ok(Message::Text(text)) => {
                println!("Browser says: {}", text.as_str());

                let reply = Message::Text(format!("echo: {}", text).into());

                if socket.send(reply).await.is_err() {
                    break;
                }
            }

            Ok(Message::Close(_)) => {
                break; // Browser closed the connection.
            }

            Ok(_) => {
                // Ignore ping, pong, and binary messages.
            }

            Err(error) => {
                eprintln!("WebSocket error: {error}");
                break;
            }
        }
    }

    println!("Browser client disconnected");
}
