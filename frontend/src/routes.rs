use axum::{
    Router,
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
async fn dashboard() -> Markup {
    let ws_url = if debug_mode() { TEST_WS } else { LIVE_WS };
    templates::dashboard_page(&bridge::waiting_view(ws_url))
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
    router
        .with_state(live)
        .merge(snapshots)
        .nest_service("/static", ServeDir::new(static_dir()))
}

/// Where the served assets live.
///
/// `CARGO_MANIFEST_DIR` is resolved when the crate is compiled, so a
/// binary built in a container would look for the build machine's path at
/// run time and serve nothing. `STATIC_DIR` lets the image say where the
/// files ended up; the compile-time path stays as the default so running
/// from a checkout still works with no environment set.
fn static_dir() -> String {
    std::env::var("STATIC_DIR")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/static").to_string())
}
