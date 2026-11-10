use axum::{Router, routing::get};
use maud::Markup;
use tower_http::services::ServeDir;

use crate::templates;
use crate::view::DashboardView;

// Render the dashboard with the appropriate WebSocket connection
async fn dashboard() -> Markup {
    let mut view = DashboardView::sample();

    // Only enable the simulated feed in debug mode
    let debug = std::env::var("DASHBOARD_DEBUG").is_ok_and(|value| value == "1");

    if debug {
        view.ws_url = Some("/ws-test".to_string());
    } else {
        // Use the real feed if configured; otherwise stay static
        view.ws_url = std::env::var("DASHBOARD_WS_URL").ok();
    }

    templates::dashboard_page(&view)
}

// Configure dashboard routes and static assets
pub fn router() -> Router {
    let debug = std::env::var("DASHBOARD_DEBUG").is_ok_and(|value| value == "1");

    let mut app = Router::new().route("/", get(dashboard)).nest_service(
        "/static",
        ServeDir::new(concat!(env!("CARGO_MANIFEST_DIR"), "/static")),
    );

    // Never expose the simulated feed unless debug mode is enabled
    if debug {
        app = app.route("/ws-test", get(crate::ws_test::ws_test_handler));
    }

    app
}
