use maud::{Markup, html};

use super::ids;
use crate::view::{CarRole, DashboardView, Gap, Recommendation, TimeMark};

/// Left column: our gaps to the cars either side, then every car in
/// running order (retired cars last), with our car and its rivals coloured
/// as on the map.
pub fn timing_tower(view: &DashboardView) -> Markup {
    html! {
        aside.panel.tower id=(ids::TOWER) {
            div.tower-gaps {
                (gap_entry("ahead", view.gap_ahead.as_ref()))
                (gap_entry("behind", view.gap_behind.as_ref()))
            }
            div.label { "Timing tower" }
            @if view.tower.is_empty() {
                p.placeholder { "Waiting for timing…" }
            } @else {
                table.tower-table {
                    thead {
                        tr {
                            th { "P" }
                            th { "Car" }
                            th.num { "Gap" }
                            th.num { "Int" }
                            th.tyre { "Tyre" }
                            th.num { "Laps" }
                        }
                    }
                    tbody {
                        @for row in &view.tower {
                            tr class=(format!("tower-row {}", role_class(row.role)))
                                data-status=[row.status] {
                                td.pos { (row.position.map_or("—".to_owned(), |p| p.to_string())) }
                                td.code { (row.label) }
                                @match row.status {
                                    Some(status) => {
                                        td.num.status colspan="2" { (status) }
                                    }
                                    None => {
                                        td.num { (row.gap) }
                                        td.num { (row.interval) }
                                    }
                                }
                                // Our car's fitted tyre wear on hover.
                                td.tyre title=[row.tyre_note.as_deref()] { (tyre_badge(row.compound.as_deref())) }
                                td.num.laps {
                                    (row.tyre_laps.map_or("—".to_owned(), |n| n.to_string()))
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The compound's initial in its Pirelli colour (red soft, yellow medium,
/// white hard, green inter, blue wet), like the broadcast tower.
fn tyre_badge(compound: Option<&str>) -> Markup {
    let Some(compound) = compound else {
        return html! { "—" };
    };
    let class = match compound {
        "SOFT" => "soft",
        "MEDIUM" => "medium",
        "HARD" => "hard",
        "INTERMEDIATE" => "inter",
        "WET" => "wet",
        _ => "unknown",
    };
    let initial = compound.chars().next().unwrap_or('?');
    html! {
        span class=(format!("tyre-badge {class}")) title=(compound) { (initial) }
    }
}

fn gap_entry(direction: &str, gap: Option<&Gap>) -> Markup {
    html! {
        div.gap {
            @match gap {
                Some(gap) => {
                    div.label { "P" (gap.position) " " (direction) }
                    div.gap-value.(direction) { (format!("{:+.3}s", gap.seconds)) }
                }
                None => {
                    div.label { (direction) }
                    div.gap-value { "—" }
                }
            }
        }
    }
}

/// How far behind live the map plays cars back, in ms: long enough that
/// the next position sample has always arrived, so cars move smoothly
/// instead of waiting for data. MAP_DELAY_MS overrides the default 1000.
fn map_delay_ms() -> u64 {
    static DELAY: std::sync::LazyLock<u64> = std::sync::LazyLock::new(|| {
        std::env::var("MAP_DELAY_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1_000)
    });
    *DELAY
}

/// The circuit name the page and the live feed compare (empty: no map).
fn circuit(view: &DashboardView) -> &str {
    view.track.map_or("", |t| t.circuit.as_str())
}

pub fn track_map(view: &DashboardView) -> Markup {
    let Some(track) = view.track else {
        return html! {
            section.panel.track-map id=(ids::TRACK_MAP) data-circuit="" {
                div.panel-head {
                    h2.label { "Track map & on-track positions" }
                    span.label { (super::header::lap(view)) }
                }
                p.label { "No track map for this circuit yet: it draws itself once a car has run a full lap." }
                (car_feed(view))
            }
        };
    };
    let vb = track.view_box(0.06);
    // Marker sizes scale with the circuit so every track looks alike.
    let car_r = vb.span() * 0.016;
    let car_font = vb.span() * 0.038;
    let [sf_x, sf_y] = track.points[0];
    html! {
        section.panel.track-map id=(ids::TRACK_MAP) data-circuit=(track.circuit) {
            div.panel-head {
                h2.label { "Track map & on-track positions" }
                span.label {
                    (track.circuit) " · " (super::header::lap(view))
                    // Filled in by the page script once live positions arrive.
                    span #map-delay {}
                }
            }
            svg viewBox=(vb.attr()) preserveAspectRatio="xMidYMid meet" role="img"
                aria-label=(format!("{} track map with car positions", track.circuit)) {
                path.track d=(track.svg_path()) {}
                circle.start-finish cx=(sf_x) cy=(sf_y) r=(car_r * 0.6) {
                    title { "Start / finish" }
                }
                // The page script (layout.rs CAR_MAP_JS) keeps these dots
                // and glides them to each update's places; data-* sizes
                // the dots it adds so they match these.
                g #cars data-r=(car_r) data-font=(car_font) data-span=(vb.span())
                    data-delay=(map_delay_ms()) {
                    @for car in &view.cars_on_track {
                        g class=(format!("car {}", role_class(car.role)))
                            data-car=(car.number)
                            transform=(format!("translate({:.0} {:.0})", car.x, car.y)) {
                            circle r=(car_r) {}
                            text x=(car_r * 1.4) y=(-car_r * 1.4) font-size=(car_font) {
                                (car.label)
                            }
                        }
                    }
                }
            }
            (car_feed(view))
        }
    }
}

/// The cars' places for the page script, as JSON in a hidden element.
/// Every live update replaces it; the track map itself is never resent.
/// `data-circuit` names the circuit the update is for: when it differs
/// from the one drawn, the page script reloads to draw the new one.
pub fn car_feed(view: &DashboardView) -> Markup {
    let cars = serde_json::to_string(&view.cars_on_track).unwrap_or_else(|_| "[]".into());
    html! {
        div #(ids::CAR_FEED) hidden data-cars=(cars) data-circuit=(circuit(view)) {}
    }
}

fn role_class(role: CarRole) -> &'static str {
    match role {
        CarRole::Own => "car-own",
        CarRole::Ahead => "car-ahead",
        CarRole::Behind => "car-behind",
        CarRole::Other => "car-other",
    }
}

/// Our car's latest sector and lap times beside its personal bests,
/// green for a personal best and purple for the session's fastest.
pub fn sector_times(view: &DashboardView) -> Markup {
    html! {
        section.panel.sector-times id=(ids::SECTOR_TIMES) {
            div.panel-head {
                h2.label { "Track stats — sector times" }
                @if let Some(s) = &view.sectors {
                    span.label { (s.car) }
                }
            }
            @match &view.sectors {
                None => p.placeholder { "Waiting for our car's sectors…" },
                Some(s) => {
                    table.sector-table {
                        thead {
                            tr {
                                th {}
                                @for c in &s.cells { th.num { (c.name) } }
                            }
                        }
                        tbody {
                            tr class=[s.neutralised.map(|_| "neutral")] {
                                th {
                                    "Last"
                                    @if let Some(flag) = s.neutralised {
                                        " " span.flag-tag title="Set under a neutralised track: not race pace" { (flag) }
                                    }
                                }
                                @for c in &s.cells {
                                    td.num.(mark_class(c.last_mark)) { (time(c.last)) }
                                }
                            }
                            tr {
                                th { "Best" }
                                @for c in &s.cells {
                                    td.num.(mark_class(c.best_mark)) { (time(c.best)) }
                                }
                            }
                        }
                    }
                    @if let Some(note) = s.note {
                        p.sector-note { (note) }
                    }
                }
            }
        }
    }
}

fn mark_class(mark: TimeMark) -> &'static str {
    match mark {
        TimeMark::None => "",
        TimeMark::Green => "pb",
        TimeMark::Purple => "sb",
    }
}

/// "28.431", or "1:16.550" for a minute or more; a dash when unknown.
fn time(ms: Option<i64>) -> String {
    match ms {
        None => "—".into(),
        Some(ms) if ms >= 60_000 => {
            format!("{}:{:06.3}", ms / 60_000, (ms % 60_000) as f64 / 1000.0)
        }
        Some(ms) => format!("{:.3}", ms as f64 / 1000.0),
    }
}

pub fn offensive_recs(rec: &Recommendation) -> Markup {
    recommendation(
        ids::RECS_OFFENSIVE,
        "Offensive predictive recs",
        "offensive",
        rec,
    )
}

pub fn defensive_recs(rec: &Recommendation) -> Markup {
    recommendation(
        ids::RECS_DEFENSIVE,
        "Defensive predictive recs",
        "defensive",
        rec,
    )
}

fn recommendation(id: &str, title: &str, kind: &str, rec: &Recommendation) -> Markup {
    html! {
        section.panel.recs.(kind) id=(id) {
            h2.label { span.dot {} (title) }
            p.rec-text { (rec.text) }
            p.rec-meta {
                "Model confidence: "
                @match rec.confidence_pct {
                    Some(pct) => { (pct) "%" }
                    None => { "—" }
                }
            }
        }
    }
}
