use maud::{Markup, html};

use super::ids;
use crate::view::DashboardView;

pub fn header(view: &DashboardView) -> Markup {
    html! {
        header.top-bar {
            // The page script (SETTINGS_JS in layout.rs) fills the menu from
            // #focus-roster on each update, and sends the choice.
            div.focus-picker {
                label.label for="focus-select" { "Driver" }
                select #focus-select {
                    option value="" { "Choose a driver" }
                }
                (roster(view))
            }
            div.stat {
                div.label { "Session" }
                (session(view))
            }
            (weather(view))
            (flag_state(view))
            div.settings {
                button.icon-button #settings-toggle type="button"
                    aria-label="Settings" aria-expanded="false" aria-controls="settings-panel" { "⚙" }
                (settings_panel(view))
            }
        }
    }
}

// Each piece below has its own id so live updates can resend it (see
// live_updates.rs), with the same markup as the page load.

/// "Lap 12 / 71", beside the circuit's name on the track map; a dash
/// before the race length is known.
pub fn lap(view: &DashboardView) -> Markup {
    html! {
        span.map-lap id=(ids::LAP) {
            @if view.total_laps == 0 { "Lap —" } @else { "Lap " (view.lap) " / " (view.total_laps) }
        }
    }
}

pub fn session(view: &DashboardView) -> Markup {
    html! {
        div.stat-value.upper id=(ids::SESSION) { (view.session) }
    }
}

/// Every car in running order and the page's car, for the driver menu's
/// script. Hidden: the menu itself is never resent, so an open menu isn't
/// closed by the next update.
pub fn roster(view: &DashboardView) -> Markup {
    let roster = serde_json::to_string(&view.roster).unwrap_or_else(|_| "[]".into());
    html! {
        div #(ids::FOCUS_ROSTER) hidden data-roster=(roster)
            data-focus=(view.focus.map_or_else(String::new, |n| n.to_string())) {}
    }
}

/// Air and track temperature first, then the rest of F1's weather feed.
pub fn weather(view: &DashboardView) -> Markup {
    let w = view.weather.clone().unwrap_or_default();
    let readings = [
        ("Air", w.air),
        ("Track", w.track),
        ("Humidity", w.humidity),
        ("Pressure", w.pressure),
        ("Wind", w.wind),
        ("Rain", w.rain),
    ];
    html! {
        div.weather id=(ids::WEATHER) {
            @for (name, value) in readings {
                div.reading {
                    div.label { (name) }
                    div.value { (value.as_deref().unwrap_or("—")) }
                }
            }
        }
    }
}

/// The flag our car is seeing. The whole top bar takes its colour (CSS
/// `.top-bar:has(#flag-state[data-flag=...])`); green shows nothing.
pub fn flag_state(view: &DashboardView) -> Markup {
    html! {
        div.flag-state id=(ids::FLAG_STATE) role="status"
            data-flag=(view.flag.as_ref().map_or("green", |f| f.class)) {
            @if let Some(flag) = &view.flag { (flag.label) }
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

            // From frontend/Cargo.toml, so it can't drift from the build.
            p.hint.version { "Version " (env!("CARGO_PKG_VERSION")) }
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
