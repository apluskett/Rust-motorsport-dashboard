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
        .with_state(Web { live, historic })
        .merge(snapshots)
        .nest_service(
            "/static",
            ServeDir::new(concat!(env!("CARGO_MANIFEST_DIR"), "/static")),
        )
}

/// The whole frontend app on a local port, against a stub backend: what a
/// browser actually gets from each route.
#[cfg(test)]
mod tests {
    use axum::{Json, Router, http::StatusCode, routing::post};
    use serde_json::json;
    use tokio::net::TcpListener;

    use super::*;

    async fn spawn(app: Router) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    /// A backend that accepts any replay upload as #7, Las Vegas.
    async fn stub_backend() -> String {
        spawn(Router::new().route(
            "/replays",
            post(|body: String| async move {
                if body.contains("bad") {
                    return (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(json!({"error": "not a race file"})),
                    );
                }
                (
                    StatusCode::CREATED,
                    Json(json!({
                        "id": 7, "event_name": "Las Vegas Grand Prix", "session_type": "R",
                        "season": 2026, "messages": 10, "rejected": 0, "speed": 30,
                        "format": "capture"
                    })),
                )
            }),
        ))
        .await
    }

    async fn frontend(backend: &str) -> String {
        let capture = Capture::new(backend);
        spawn(router(Live::new(), capture, Historic::new(backend))).await
    }

    #[tokio::test]
    async fn the_live_page_connects_to_the_live_socket() {
        let base = frontend(&stub_backend().await).await;
        let html = reqwest::get(format!("{base}/"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(html.contains("ws-connect=\"/ws\""));
        assert!(!html.contains("class=\"historic-banner\""));
    }

    #[tokio::test]
    async fn an_upload_becomes_a_labelled_historic_page() {
        let base = frontend(&stub_backend().await).await;
        let client = reqwest::Client::new();
        let reply = client
            .post(format!("{base}/historic?speed=30"))
            .body("{\"recv\": 1}")
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 201);
        let info: serde_json::Value = reply.json().await.unwrap();
        assert_eq!(info["id"], 7);

        let html = reqwest::get(format!("{base}/?replay=7"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(html.contains("ws-connect=\"/ws?replay=7\""));
        assert!(html.contains("2026 Las Vegas Grand Prix, race · your file · 30×"));
        assert!(
            html.contains("data-circuit=\"Las Vegas\""),
            "the replay's map"
        );
    }

    #[tokio::test]
    async fn the_backends_refusal_reaches_the_page() {
        let base = frontend(&stub_backend().await).await;
        let reply = reqwest::Client::new()
            .post(format!("{base}/historic"))
            .body("bad")
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 422);
        let body: serde_json::Value = reply.json().await.unwrap();
        assert_eq!(body["error"], "not a race file");
    }

    #[tokio::test]
    async fn an_unknown_replay_still_says_historic() {
        // The frontend restarted and forgot replay 3: still not "live".
        let base = frontend(&stub_backend().await).await;
        let html = reqwest::get(format!("{base}/?replay=3"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(html.contains("Historic replay — not live"));
        assert!(html.contains("replay #3"));
    }

    #[tokio::test]
    async fn static_assets_are_served() {
        let base = frontend(&stub_backend().await).await;
        let reply = reqwest::get(format!("{base}/static/tracks/las-vegas.json"))
            .await
            .unwrap();
        assert_eq!(reply.status(), 200);
    }
}
