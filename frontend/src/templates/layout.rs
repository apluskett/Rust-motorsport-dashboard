use maud::{DOCTYPE, Markup, PreEscaped, html};

use super::{header, panels, predictions, snapshot};
use crate::view::DashboardView;

// Pinned versions. Bump deliberately, not by accident.
const HTMX_JS: &str = "https://unpkg.com/htmx.org@2.0.4/dist/htmx.min.js";
const HTMX_WS_JS: &str = "https://unpkg.com/htmx-ext-ws@2.0.3/ws.js";

// Inlined so the page renders before static file serving exists. Once the
// `/static` route lands, swap this for a <link rel="stylesheet">.
const STYLE: &str = include_str!("../../static/dashboard.css");

/// The full dashboard page.
pub fn dashboard_page(view: &DashboardView) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (view.team_name) " — Strategy Dashboard" }
                style { (PreEscaped(STYLE)) }
                script src=(HTMX_JS) {}
                script src=(HTMX_WS_JS) {}
            }
            // With no ws_url the page is static and makes no connection.
            body hx-ext="ws" ws-connect=[view.ws_url.as_deref()] {
                div.dashboard {
                    (header::header(view))
                    main.body {
                        (panels::gaps(view))
                        div.centre {
                            (panels::track_map(view))
                            (panels::sector_times())
                            (panels::offensive_recs(&view.offensive))
                            (panels::defensive_recs(&view.defensive))
                        }
                        (predictions::place_predictions(&view.predictions))
                    }
                    (snapshot::snapshot_bar(view))
                }
            }
        }
    }
}
