use maud::{Markup, html};

use super::ids;
use crate::view::PlacePrediction;

pub fn place_predictions(predictions: &[PlacePrediction]) -> Markup {
    html! {
        section.panel.predictions id=(ids::PREDICTIONS) {
            div.panel-head {
                h2.label { "Place predictions" }
                span.live { span.dot {} "Live" }
            }
            @if predictions.is_empty() {
                p.placeholder { "Waiting for simulation…" }
            } @else {
                ol.prediction-list {
                    @for p in predictions {
                        li {
                            span.pos { "P" (p.position) }
                            span.car { "Car " (p.car_number) }
                            span.prob { (format!("{:.0}%", p.probability_pct)) }
                        }
                    }
                }
            }
        }
    }
}
