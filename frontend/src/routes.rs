use axum::{
    Router,
    extract::State,
    routing::{get, post},
};
use maud::Markup;
use tower_http::services::ServeDir;

use crate::bridge::{self, Live};
use crate::capture::{self, Capture};
use crate::templates;

/// Browser-facing socket for live updates (real data via the bridge).
const LIVE_WS: &str = "/ws";
/// Simulated feed for checking the WebSocket path without a backend.
const TEST_WS: &str = "/ws-test";

/// `DASHBOARD_DEBUG=1` serves the simulated `/ws-test` feed and points the
/// page at it, to check the WebSocket path works with no backend running.
/// Otherwise the page shows real predictions from the backend, and never
/// made-up numbers.
fn debug_mode() -> bool {
    std::env::var("DASHBOARD_DEBUG").is_ok_and(|v| v == "1")
}

// Render the dashboard; live panels fill in as updates arrive
async fn dashboard(State(live): State<Live>) -> Markup {
    // The simulated feed (DASHBOARD_DEBUG) always runs on the sample track.
    let (ws_url, track) = if debug_mode() {
        (TEST_WS, Some(crate::track::interlagos()))
    } else {
        (LIVE_WS, live.track())
    };
    templates::dashboard_page(&bridge::waiting_view(ws_url, track))
}

// Configure dashboard routes and static assets
pub fn router(live: Live, capture: Capture) -> Router {
    let mut router = Router::new()
        .route("/", get(dashboard))
        .route(LIVE_WS, get(bridge::browser_ws));
    if debug_mode() {
        println!("DASHBOARD_DEBUG=1: serving the simulated feed at {TEST_WS}");
        router = router.route(TEST_WS, get(crate::ws_test::ws_test_handler));
    }
    let snapshots = Router::new()
        .route(
            crate::templates::snapshot::CAPTURE_PATH,
            post(capture::capture),
        )
        .with_state(capture);
    router.with_state(live).merge(snapshots).nest_service(
        "/static",
        ServeDir::new(concat!(env!("CARGO_MANIFEST_DIR"), "/static")),
    )
}
