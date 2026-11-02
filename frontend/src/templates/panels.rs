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

// Track map geometry, in SVG user units. A straight line stands in for
// the circuit until we have real track outlines.
const MAP_WIDTH: f64 = 400.0;
const MAP_HEIGHT: f64 = 200.0;
const MAP_MARGIN: f64 = 40.0;

pub fn track_map(view: &DashboardView) -> Markup {
    let y = MAP_HEIGHT / 2.0;
    let x_at =
        |progress: f64| MAP_MARGIN + progress.clamp(0.0, 1.0) * (MAP_WIDTH - 2.0 * MAP_MARGIN);
    html! {
        section.panel.track-map id=(ids::TRACK_MAP) {
            h2.label { "Track map & on-track positions" }
            svg viewBox=(format!("0 0 {MAP_WIDTH} {MAP_HEIGHT}")) role="img"
                aria-label="Car positions around the lap" {
                line.track x1=(x_at(0.0)) y1=(y) x2=(x_at(1.0)) y2=(y) {}
                @for car in &view.cars_on_track {
                    circle.(role_class(car.role)) cx=(x_at(car.progress)) cy=(y) r="5" {
                        title { (car.label) }
                    }
                }
            }
        }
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
            p.rec-meta { "Model confidence: " (rec.confidence_pct) "%" }
        }
    }
}
