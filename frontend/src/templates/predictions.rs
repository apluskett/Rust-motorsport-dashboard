use maud::{Markup, html};

use super::ids;
use crate::view::PlacePrediction;

/// `note` explains an empty panel (e.g. paused under a safety car); without
/// one, an empty panel is still waiting for its first simulation.
pub fn place_predictions(predictions: &[PlacePrediction], note: Option<&str>) -> Markup {
    html! {
        section.panel.predictions id=(ids::PREDICTIONS) {
            div.panel-head {
                h2.label { "Place predictions" }
                span.live { span.dot {} "Live" }
            }
            @if predictions.is_empty() {
                p.placeholder { (note.unwrap_or("Waiting for simulation…")) }
            } @else {
                ol.prediction-list {
                    @for p in predictions {
                        li {
                            span.pos { "P" (p.position) }
                            span.car { (p.label) " " span.num { (p.car_number) } }
                            span.prob { (format!("{:.0}%", p.probability_pct)) }
                        }
                    }
                }
            }
        }
    }
}
