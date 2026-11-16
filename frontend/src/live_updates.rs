use maud::{Markup, PreEscaped};

use crate::templates::{header, panels, predictions};
use crate::view::{DashboardView, PlacePrediction};

// Generate updated HTML for the probability table
pub fn probability_update(data: &[PlacePrediction], note: Option<&str>) -> Markup {
    // Reuse the existing probability table template
    let panel = predictions::place_predictions(data, note).into_string();

    // Tell htmx to replace the current predictions panel
    let updated_panel = panel.replacen("<section", "<section hx-swap-oob=\"true\"", 1);

    PreEscaped(updated_panel)
}

// Generate updated HTML for the track map
pub fn track_map_update(view: &DashboardView) -> Markup {
    // Reuse the existing track map template
    let panel = panels::track_map(view).into_string();

    // Tell htmx to replace the current track map panel
    let updated_panel = panel.replacen("<section", "<section hx-swap-oob=\"true\"", 1);

    PreEscaped(updated_panel)
}

// Mark a rendered panel for htmx to swap in by its id, whatever its tag
fn out_of_band(panel: Markup) -> String {
    let html = panel.into_string();
    // The first space or '>' ends the tag name: "<div class=..." -> "<div"
    match html.find([' ', '>']) {
        Some(end) => format!("{} hx-swap-oob=\"true\"{}", &html[..end], &html[end..]),
        None => html,
    }
}

// Generate updated HTML for the header stats and the gaps panel
pub fn race_info_update(view: &DashboardView) -> Markup {
    PreEscaped(
        [
            header::lap(view),
            header::tyres(view),
            header::session(view),
            panels::gaps(view),
        ]
        .into_iter()
        .map(out_of_band)
        .collect(),
    )
}

// Combine every live panel into one WebSocket HTML message
pub fn dashboard_update(view: &DashboardView) -> Markup {
    let predictions = probability_update(&view.predictions, view.predictions_note.as_deref());
    let track_map = track_map_update(view);
    let race_info = race_info_update(view);

    // Send all panels together so htmx updates them at once
    PreEscaped(format!(
        "{}{}{}",
        predictions.into_string(),
        track_map.into_string(),
        race_info.into_string()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Check the predictions panel has the correct htmx target
    #[test]
    fn probability_fragment_targets_predictions() {
        let view = DashboardView::sample();

        let html = probability_update(&view.predictions, None).into_string();

        assert!(html.contains("id=\"predictions\""));
        assert!(html.contains("hx-swap-oob=\"true\""));
        assert!(html.contains("41%"));
    }

    // Check that new probability values are displayed
    #[test]
    fn probability_update_uses_new_values() {
        let predictions = vec![PlacePrediction {
            position: 1,
            car_number: 27,
            probability_pct: 72.0,
        }];

        let html = probability_update(&predictions, None).into_string();

        assert!(html.contains("72%"));
        assert!(html.contains("P1"));
        assert!(html.contains("hx-swap-oob=\"true\""));
    }

    // Check the track map has the correct htmx target
    #[test]
    fn track_map_fragment_targets_track_map() {
        let view = DashboardView::sample();

        let html = track_map_update(&view).into_string();

        assert!(html.contains("id=\"track-map\""));
        assert!(html.contains("hx-swap-oob=\"true\""));
        assert!(html.contains("<svg"));
        assert!(html.contains("P1"));
    }

    // Check that changing a car's position changes the track map
    #[test]
    fn track_map_update_uses_new_positions() {
        let mut view = DashboardView::sample();

        // Render the original track map
        let original = track_map_update(&view).into_string();

        // Move the first car to a different position
        view.cars_on_track[0].progress = 0.25;

        // Render the updated track map
        let updated = track_map_update(&view).into_string();

        assert_ne!(original, updated);
        assert!(updated.contains("id=\"track-map\""));
        assert!(updated.contains("hx-swap-oob=\"true\""));
    }

    // Check that one message contains every live panel
    #[test]
    fn dashboard_update_contains_every_live_panel() {
        let view = DashboardView::sample();

        let html = dashboard_update(&view).into_string();

        for id in [
            "predictions",
            "track-map",
            "lap",
            "tyre-deg",
            "session",
            "gaps",
        ] {
            assert!(html.contains(&format!("id=\"{id}\"")), "missing {id}");
        }
        assert_eq!(html.matches("hx-swap-oob=\"true\"").count(), 6);
    }

    // Check the header stats carry the new lap, not the page-load one
    #[test]
    fn race_info_update_uses_new_values() {
        let mut view = DashboardView::sample();
        view.lap = 13;
        view.total_laps = 71;

        let html = race_info_update(&view).into_string();

        assert!(html.contains("13 / 71"));
        assert!(html.contains("<div hx-swap-oob=\"true\" class=\"stat-value\" id=\"lap\""));
        assert!(html.contains("<aside hx-swap-oob=\"true\""));
    }
}
