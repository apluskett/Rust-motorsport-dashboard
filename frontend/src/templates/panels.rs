use maud::{Markup, html};

use super::ids;
use crate::view::{CarRole, DashboardView, Gap, Recommendation};

/// Narrow left column: gaps to the cars directly ahead and behind.
pub fn gaps(view: &DashboardView) -> Markup {
    html! {
        aside.panel.gaps id=(ids::GAPS) {
            div.label { "Gap to cars" }
            (gap_entry("ahead", view.gap_ahead.as_ref()))
            (gap_entry("behind", view.gap_behind.as_ref()))
        }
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

pub fn track_map(view: &DashboardView) -> Markup {
    let track = view.track;
    let vb = track.view_box(0.06);
    // Marker sizes scale with the circuit so every track looks alike.
    let car_r = vb.span() * 0.016;
    let corner_font = vb.span() * 0.03;
    let car_font = vb.span() * 0.038;
    let [sf_x, sf_y] = track.points[0];
    html! {
        section.panel.track-map id=(ids::TRACK_MAP) {
            div.panel-head {
                h2.label { "Track map & on-track positions" }
                span.label { (track.circuit) }
            }
            svg viewBox=(vb.attr()) preserveAspectRatio="xMidYMid meet" role="img"
                aria-label=(format!("{} track map with car positions", track.circuit)) {
                path.track d=(track.svg_path()) {}
                circle.start-finish cx=(sf_x) cy=(sf_y) r=(car_r * 0.6) {
                    title { "Start / finish" }
                }
                @for c in &track.corners {
                    text.corner x=(c.x) y=(c.y) font-size=(corner_font) {
                        (c.number) (c.letter)
                    }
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
pub fn car_feed(view: &DashboardView) -> Markup {
    let cars = serde_json::to_string(&view.cars_on_track).unwrap_or_else(|_| "[]".into());
    html! {
        div #(ids::CAR_FEED) hidden data-cars=(cars) {}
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

/// Placeholder until sector timing is in the race state.
pub fn sector_times() -> Markup {
    html! {
        section.panel.sector-times id=(ids::SECTOR_TIMES) {
            h2.label { "Track stats — sector times" }
            p.placeholder { "S1 / S2 / S3 (and similar)" }
        }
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
