use axum::{
    extract::ws::{Message, WebSocket, WebSocketUpgrade},
    response::Response,
};
use tokio::time::{Duration, sleep};

// Accept a WebSocket connection for Sprint 5 testing
pub async fn ws_test_handler(ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(send_test_updates)
}

// Send changing probability values and car positions
async fn send_test_updates(mut socket: WebSocket) {
    let mut view = crate::view::DashboardView::sample();
    let mut step = 0u32;
    // How far round the lap each sample car is, spread like the sample.
    let mut progress: Vec<f64> = (0..view.cars_on_track.len())
        .map(|i| 0.71 - i as f64 * 0.06)
        .collect();

    loop {
        // Simulate changing finishing probabilities for Car 27
        let change = (step % 6) as f64;

        view.predictions[0].probability_pct = 40.0 + change; // P3
        view.predictions[1].probability_pct = 30.0 - change; // P4
        view.predictions[2].probability_pct = 20.0 - change; // P5
        view.predictions[3].probability_pct = 10.0 + change; // P6
        // Move each car forward around the circuit
        let track = view.track.expect("the sample view has a track");
        for (car, progress) in view.cars_on_track.iter_mut().zip(&mut progress) {
            *progress = (*progress + 0.02) % 1.0;
            [car.x, car.y] = track.point_at(*progress);
        }

        // Generate both updated HTML panels
        let html = crate::live_updates::dashboard_update(&view).into_string();

        // Send the updated panels over the WebSocket
        if socket.send(Message::Text(html.into())).await.is_err() {
            break;
        }

        step += 1;

        // Send another update every two seconds
        sleep(Duration::from_secs(2)).await;
    }
}
