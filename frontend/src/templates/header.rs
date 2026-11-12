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
                (lap(view))
            }
            div.stat {
                div.label { "Tyres (our car)" }
                (tyres(view))
            }
            div.stat {
                div.label { "Session" }
                (session(view))
            }
            // Settings has no behaviour yet (credentials/login is later).
            button.icon-button type="button" aria-label="Settings" { "⚙" }
        }
    }
}

// The three stats below are separate so live updates can resend each one
// by id (see live_updates.rs), with the same markup as the page load.

/// "12 / 71"; a dash before the race length is known.
pub fn lap(view: &DashboardView) -> Markup {
    html! {
        div.stat-value id=(ids::LAP) {
            @if view.total_laps == 0 { "—" } @else { (view.lap) " / " (view.total_laps) }
        }
    }
}

pub fn tyres(view: &DashboardView) -> Markup {
    html! {
        div.stat-value id=(ids::TYRE_DEG) { (view.tyres.as_deref().unwrap_or("—")) }
    }
}

pub fn session(view: &DashboardView) -> Markup {
    html! {
        div.stat-value.upper id=(ids::SESSION) { (view.session) }
    }
}
