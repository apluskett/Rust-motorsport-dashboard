
use axum::{Router, routing::get};
use maud::Markup;
use tower_http::services::ServeDir;

use crate::templates;
use crate::view::DashboardView;

// Render Alex's existing Maud dashboard
async fn dashboard() -> Markup {
    templates::dashboard_page(&DashboardView::sample())
}

// Configure dashboard routes and static assets
pub fn router() -> Router {
    Router::new()
        .route("/", get(dashboard))
        .nest_service(
            "/static",
            ServeDir::new(concat!(env!("CARGO_MANIFEST_DIR"), "/static")),
        )
}
