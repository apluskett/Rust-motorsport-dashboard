use maud::{Markup, html};

use super::ids;
use crate::view::DashboardView;

pub fn header(view: &DashboardView) -> Markup {
    let initial = view.team_name.chars().next().unwrap_or('?');
    html! {
        header.top-bar {
            div.brand {
                div.brand-badge { (initial) }
                div {
                    div.brand-name { (view.team_name) }
                    div.label { "Strategy dashboard" }
                }
            }
            div.stat {
                div.label { "Lap" }
                div.stat-value id=(ids::LAP) { (view.lap) " / " (view.total_laps) }
            }
            div.stat {
                div.label { "Track stats — tyre deg (FL)" }
                div.stat-value id=(ids::TYRE_DEG) { (view.tyre_deg_pct) "%" }
            }
            div.stat {
                div.label { "Session" }
                div.stat-value.upper id=(ids::SESSION) { (view.session) }
            }
            // Settings has no behaviour yet (credentials/login is later).
            button.icon-button type="button" aria-label="Settings" { "⚙" }
        }
    }
}
