use axum::{
    Router,
    extract::{DefaultBodyLimit, FromRef, Query, State, ws::WebSocketUpgrade},
    response::Response,
    routing::{get, post},
};
use maud::Markup;
use serde::Deserialize;
use tower_http::services::ServeDir;

use crate::bridge::{self, Live};
use crate::capture::{self, Capture};
use crate::historic::{self, Historic};
use crate::templates;

/// Everything the page and its socket need: the shared live feed, and the
/// viewers' historic replays.
#[derive(Clone)]
pub struct Web {
    pub live: Live,
    pub historic: Historic,
}

impl FromRef<Web> for Live {
    fn from_ref(web: &Web) -> Self {
        web.live.clone()
    }
}

impl FromRef<Web> for Historic {
    fn from_ref(web: &Web) -> Self {
        web.historic.clone()
    }
}

/// `?replay=N`: a historic replay instead of the live feed.
#[derive(Debug, Default, Deserialize)]
pub struct ReplayQuery {
    replay: Option<u64>,
}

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
async fn dashboard(State(web): State<Web>, Query(query): Query<ReplayQuery>) -> Markup {
    if let Some(id) = query.replay {
        let mut view =
            bridge::waiting_view(&format!("{LIVE_WS}?replay={id}"), web.historic.track(id));
        view.historic = Some(
            web.historic
                .info(id)
                .map_or_else(|| format!("replay #{id}"), |info| info.label()),
        );
        return templates::dashboard_page(&view);
    }
    // The simulated feed (DASHBOARD_DEBUG) always runs on the sample track.
    let (ws_url, track) = if debug_mode() {
        (TEST_WS, Some(crate::track::interlagos()))
    } else {
        (LIVE_WS, web.live.track())
    };
    templates::dashboard_page(&bridge::waiting_view(ws_url, track))
}

// The page's socket: the shared live feed, or this viewer's replay.
async fn dashboard_ws(
    ws: WebSocketUpgrade,
    State(web): State<Web>,
    Query(query): Query<ReplayQuery>,
) -> Response {
    match query.replay {
        Some(id) => {
            let url = web.historic.ws_url(id);
            ws.on_upgrade(move |socket| bridge::serve_replay(socket, url))
        }
        None => bridge::browser_ws(ws, State(web.live)).await,
    }
}

// Configure dashboard routes and static assets
pub fn router(live: Live, capture: Capture, historic: Historic) -> Router {
    let mut router = Router::new()
        .route("/", get(dashboard))
        .route(LIVE_WS, get(dashboard_ws))
        .route(
            "/historic",
            post(historic::upload).layer(DefaultBodyLimit::max(historic::MAX_UPLOAD_BYTES)),
        );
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
        .with_state(Web { live, historic })
        .merge(snapshots)
        .nest_service(
            "/static",
            ServeDir::new(concat!(env!("CARGO_MANIFEST_DIR"), "/static")),
        )
}
