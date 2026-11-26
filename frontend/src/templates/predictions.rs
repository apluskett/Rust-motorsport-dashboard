use maud::{Markup, html};

use super::ids;
use crate::view::PlacePrediction;

/// Our car's most likely finishing positions on top, then every running car
/// in predicted finishing order. `note` explains an empty panel (e.g. paused
/// under a safety car); without one, an empty panel is still waiting for its
/// first simulation. A note with predictions says why they aren't
/// changing (frozen under a red flag).
pub fn place_predictions(
    ours: &[PlacePrediction],
    field: &[PlacePrediction],
    note: Option<&str>,
) -> Markup {
    html! {
        section.panel.predictions id=(ids::PREDICTIONS) {
            div.panel-head {
                h2.label { "Place predictions" }
                span.live { span.dot {} "Live" }
            }
            @if ours.is_empty() && field.is_empty() {
                p.placeholder { (note.unwrap_or("Waiting for simulation…")) }
            } @else if let Some(note) = note {
                p.frozen-note { (note) }
            }
            @if let Some(first) = ours.first() {
                h3.label.prediction-heading { (first.label) " — most likely finish" }
                ol.prediction-list.ours {
                    @for p in ours { (row(p)) }
                }
            }
            @if !field.is_empty() {
                h3.label.prediction-heading { "Predicted finishing order" }
                ol.prediction-list.field {
                    @for p in field { (row(p)) }
                }
            }
        }
    }
}

/// "P3  VER 1  24%": a position, the car, and its chance of finishing there.
fn row(p: &PlacePrediction) -> Markup {
    html! {
        li class=[p.own.then_some("own")] {
            span.pos { "P" (p.position) }
            span.car { (p.label) " " span.num { (p.car_number) } }
            span.prob { (format!("{:.0}%", p.probability_pct)) }
        }
    }
}
