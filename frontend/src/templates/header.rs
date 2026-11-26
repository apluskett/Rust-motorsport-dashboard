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

/// Our tyres, and under them the wear fitted to this race (see the
/// backend's tyre_fit.rs) with how many laps it rests on: a number from 12
/// laps is a guess, one from 400 is solid. Hover for every compound.
pub fn tyres(view: &DashboardView) -> Markup {
    html! {
        div.stat-value id=(ids::TYRE_DEG) title=(view.tyre_fit_detail) {
            (view.tyres.as_deref().unwrap_or("—"))
            @if let Some(wear) = &view.tyre_wear {
                div.stat-sub { (wear) }
            }
        }
    }
}

pub fn session(view: &DashboardView) -> Markup {
    html! {
        div.stat-value.upper id=(ids::SESSION) { (view.session) }
    }
}
