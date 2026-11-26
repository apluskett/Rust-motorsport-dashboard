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
            div.settings {
                button.icon-button #settings-toggle type="button"
                    aria-label="Settings" aria-expanded="false" aria-controls="settings-panel" { "⚙" }
                (settings_panel(view))
            }
        }
    }
}

/// The settings menu. Everything here runs in the browser (see SETTINGS_JS
/// in layout.rs): the theme is remembered in localStorage, and the data
/// source is the page's address (`/` live, `/?replay=N` historic), so a
/// historic page can't be mistaken for live after a reload.
fn settings_panel(view: &DashboardView) -> Markup {
    let historic = view.historic.is_some();
    html! {
        div.settings-panel #settings-panel role="dialog" aria-label="Settings" hidden {
            h2.label { "Settings" }

            fieldset {
                legend.label { "Theme" }
                @for (value, text) in [("system", "System"), ("dark", "Dark"), ("light", "Light")] {
                    label.choice {
                        input type="radio" name="theme" value=(value);
                        (text)
                    }
                }
            }

            fieldset {
                legend.label { "Data" }
                label.choice {
                    input type="radio" name="mode" value="live" checked[!historic];
                    "Live"
                }
                label.choice {
                    input type="radio" name="mode" value="historic" checked[historic];
                    "Historic (your file)"
                }
                div #historic-load hidden[!historic] {
                    p.hint {
                        "Bring your own race data: an F1 capture ("
                        code { "captures/*.jsonl" }
                        ") or contract messages ("
                        code { "replay.py export" }
                        "). It plays for you only; live predictions carry on."
                    }
                    input #historic-file type="file" accept=".jsonl,.ndjson,.json,.txt";
                    div.row {
                        label.hint for="historic-speed" { "Speed" }
                        select #historic-speed {
                            @for speed in [1, 5, 10, 30, 60] {
                                option value=(speed) selected[speed == 10] { (speed) "×" }
                            }
                        }
                        button.snapshot #historic-start type="button" { "Replay file" }
                    }
                    p.hint #historic-status aria-live="polite" {}
                }
            }
        }
    }
}

/// Across the top of a historic page, so nobody watches a replay thinking
/// it's live.
pub fn historic_banner(view: &DashboardView) -> Markup {
    html! {
        @if let Some(label) = &view.historic {
            div.historic-banner role="status" {
                strong { "Historic replay — not live" }
                span { (label) }
                a href="/" { "Back to live" }
            }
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
