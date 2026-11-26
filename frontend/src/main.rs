//! Rust Front End: serves the strategy dashboard.
//!
//! Sprint 4 scope is the static layout only. The single `/` route below
//! exists so the page can be opened in a browser; the real routing and
//! static asset serving replace it.

#![forbid(unsafe_code)]

mod bridge;
mod capture;
mod historic;
mod live_updates;
mod replay;
mod routes;
mod templates;
mod track;
mod view;
mod ws_test;

use axum::{Router, routing::get};
use maud::Markup;

use crate::view::DashboardView;

async fn dashboard() -> Markup {
    templates::dashboard_page(&DashboardView::sample())
}

fn app() -> Router {
    Router::new().route("/", get(dashboard))
}

#[tokio::main]
async fn main() {
    let addr = std::env::var("BIND_ADDR").unwrap_or_else(|_| "0.0.0.0:3369".to_string());

    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .unwrap_or_else(|error| panic!("Failed to bind to {addr}: {error}"));

    println!("Frontend listening on http://{addr}");

    // Predictions from the backend, rendered to HTML for the browsers.
    let backend_url =
        std::env::var("BACKEND_WS_URL").unwrap_or_else(|_| "ws://localhost:3000/ws".to_string());
    let live = bridge::Live::new();
    bridge::spawn(backend_url, live.clone());

    let historic = historic::Historic::new(&capture::backend_http_base());
    axum::serve(
        listener,
        routes::router(live, capture::Capture::from_env(), historic),
    )
    .await
    .expect("Axum server failed");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::templates::ids;

    fn render_sample() -> String {
        templates::dashboard_page(&DashboardView::sample()).into_string()
    }

    #[test]
    fn page_has_every_live_panel_id() {
        let page = render_sample();
        for id in [
            ids::LAP,
            ids::TYRE_DEG,
            ids::SESSION,
            ids::TOWER,
            ids::TRACK_MAP,
            ids::SECTOR_TIMES,
            ids::RECS_OFFENSIVE,
            ids::RECS_DEFENSIVE,
            ids::PREDICTIONS,
        ] {
            assert!(
                page.contains(&format!("id=\"{id}\"")),
                "missing panel id {id}"
            );
        }
    }

    #[test]
    fn sample_data_reaches_the_page() {
        let page = render_sample();
        assert!(page.contains("34 / 58"));
        assert!(page.contains("+1.842s"));
        assert!(page.contains("-2.115s"));
        assert!(page.contains("41%"));
        assert!(page.contains("Undercut window open"));
    }

    #[test]
    fn static_page_does_not_open_a_websocket() {
        assert!(!render_sample().contains("ws-connect"));
    }

    #[test]
    fn ws_url_adds_ws_connect() {
        let view = DashboardView {
            ws_url: Some("/ws".into()),
            ..DashboardView::sample()
        };
        let page = templates::dashboard_page(&view).into_string();
        assert!(page.contains("ws-connect=\"/ws\""));
    }

    #[test]
    fn snapshot_buttons_post_their_window() {
        let page = render_sample();
        let footer = &page[page.find("<footer").expect("footer rendered")..];
        assert_eq!(footer.matches("hx-post=\"/snapshot\"").count(), 6);
        assert!(footer.contains("name=\"seconds\" value=\"30\""));
    }

    #[test]
    fn only_the_selected_snapshot_is_pressed() {
        let page = render_sample();
        // Skip the inlined CSS, which also mentions aria-pressed.
        let footer = &page[page.find("<footer").expect("footer rendered")..];
        assert_eq!(footer.matches("aria-pressed=\"true\"").count(), 1);
        let pressed = footer.find("aria-pressed=\"true\"").unwrap();
        let button_start = footer[..pressed].rfind("<button").unwrap();
        assert!(footer[button_start..pressed].contains("value=\"15\""));
    }

    #[test]
    fn text_is_html_escaped() {
        let view = DashboardView {
            team_name: "<script>".into(),
            ..DashboardView::sample()
        };
        let page = templates::dashboard_page(&view).into_string();
        assert!(page.contains("<title>&lt;script&gt; — Strategy"));
    }

    #[test]
    fn settings_menu_has_theme_and_data_source() {
        let html = render_sample();
        assert!(html.contains("id=\"settings-panel\""));
        assert!(html.contains("name=\"theme\" value=\"light\""));
        assert!(html.contains("name=\"mode\" value=\"live\" checked"));
        assert!(html.contains("id=\"historic-file\""));
        assert!(
            !html.contains("class=\"historic-banner\""),
            "live page has no banner"
        );
    }

    #[test]
    fn a_historic_page_says_so_everywhere() {
        let mut view = DashboardView::sample();
        view.historic = Some("2026 Las Vegas Grand Prix, race · your file · 10×".into());
        let html = templates::dashboard_page(&view).into_string();
        assert!(html.contains("class=\"historic-banner\""));
        assert!(html.contains("Historic replay — not live"));
        assert!(html.contains("Las Vegas Grand Prix, race"));
        assert!(html.contains("<title>HISTORIC · "));
        assert!(html.contains("class=\"dashboard historic\""));
        assert!(html.contains("name=\"mode\" value=\"historic\" checked"));
    }
}
