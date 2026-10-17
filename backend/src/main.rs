mod race_state;
mod simulation;
mod db_writer;

use axum::{
    Router,
    routing::{get /*post*/},
};

#[tokio::main]
async fn main() {
    // sets the app and listener to listen on port 3369
    let listener = tokio::net::TcpListener::bind("0.0.0.0:3369").await.unwrap();
    let app = Router::new().route("/health", get(service_health_check));

    // starts the server
    axum::serve(listener, app).await.unwrap();
}

async fn service_health_check() -> &'static str {
    "OK"
}
