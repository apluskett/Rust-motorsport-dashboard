
use maud::{Markup, PreEscaped};

use crate::templates::{panels, predictions};
use crate::view::{DashboardView, PlacePrediction};

// Generate updated HTML for the probability table
pub fn probability_update(data: &[PlacePrediction]) -> Markup {
    // Reuse the existing probability table template
    let panel = predictions::place_predictions(data).into_string();

    // Tell htmx to replace the current predictions panel
    let updated_panel = panel.replacen(
        "<section",
        "<section hx-swap-oob=\"true\"",
        1,
    );

    PreEscaped(updated_panel)
}

// Generate updated HTML for the track map
pub fn track_map_update(view: &DashboardView) -> Markup {
    // Reuse the existing track map template
    let panel = panels::track_map(view).into_string();

    // Tell htmx to replace the current track map panel
    let updated_panel = panel.replacen(
        "<section",
        "<section hx-swap-oob=\"true\"",
        1,
    );

    PreEscaped(updated_panel)
}

// Combine both updated panels into one WebSocket HTML message
pub fn dashboard_update(view: &DashboardView) -> Markup {
    let predictions = probability_update(&view.predictions);
    let track_map = track_map_update(view);

    // Send both panels together so htmx can update them
    PreEscaped(format!(
        "{}{}",
        predictions.into_string(),
        track_map.into_string()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Check the predictions panel has the correct htmx target
    #[test]
    fn probability_fragment_targets_predictions() {
        let view = DashboardView::sample();

        let html = probability_update(&view.predictions).into_string();

        assert!(html.contains("id=\"predictions\""));
        assert!(html.contains("hx-swap-oob=\"true\""));
        assert!(html.contains("41%"));
    }

    // Check that new probability values are displayed
    #[test]
    fn probability_update_uses_new_values() {
        let predictions = vec![
            PlacePrediction {
                position: 1,
                car_number: 27,
                probability_pct: 72.0,
            },
        ];

        let html = probability_update(&predictions).into_string();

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

    // Check that one message contains both panels
    #[test]
    fn dashboard_update_contains_both_panels() {
        let view = DashboardView::sample();

        let html = dashboard_update(&view).into_string();

        assert!(html.contains("id=\"predictions\""));
        assert!(html.contains("id=\"track-map\""));
        assert_eq!(html.matches("hx-swap-oob=\"true\"").count(), 2);
    }
}
