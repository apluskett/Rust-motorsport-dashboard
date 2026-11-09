
use axum::{Router, routing::get};
use maud::Markup;
use tower_http::services::ServeDir;

use crate::templates;
use crate::view::DashboardView;


// Render the dashboard with automatic WebSocket updates
async fn dashboard() -> Markup {
    let mut view = DashboardView::sample();

    // Use the configured WebSocket URL when available.
    // Otherwise, connect to the Sprint 5 development feed.
    view.ws_url = Some(
        std::env::var("DASHBOARD_WS_URL")
            .unwrap_or_else(|_| "/ws-test".to_string())
    );

    templates::dashboard_page(&view)
}
// Configure dashboard routes and static assets
pub fn router() -> Router {
    Router::new()
        .route("/", get(dashboard))
        // Temporary WebSocket route for Sprint 5 testing
        .route("/ws-test", get(crate::ws_test::ws_test_handler))
        // Keep the existing static files route
        .nest_service(
            "/static",
            ServeDir::new(concat!(env!("CARGO_MANIFEST_DIR"), "/static")),
        )
}