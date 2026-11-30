use maud::{Markup, PreEscaped};

use crate::templates::{header, panels, predictions};
use crate::view::{DashboardView, PlacePrediction};

// Generate updated HTML for the probability table
pub fn probability_update(
    ours: &[PlacePrediction],
    field: &[PlacePrediction],
    note: Option<&str>,
) -> Markup {
    // Reuse the existing probability table template
    let panel = predictions::place_predictions(ours, field, note).into_string();

    // Tell htmx to replace the current predictions panel
    let updated_panel = panel.replacen("<section", "<section hx-swap-oob=\"true\"", 1);

    PreEscaped(updated_panel)
}

// Cars' new places on the track map. Only the hidden car feed is
// swapped, not the map: the page script glides the existing dots to the
// new places, which a fresh map would make jump.
pub fn car_feed_update(view: &DashboardView) -> Markup {
    PreEscaped(out_of_band(panels::car_feed(view)))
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
            header::session(view),
            header::weather(view),
            header::flag_state(view),
            header::roster(view),
            panels::timing_tower(view),
            panels::sector_times(view),
        ]
        .into_iter()
        .map(out_of_band)
        .collect(),
    )
}

// Both strategy recommendation panels, rebuilt from the latest comparison
pub fn recs_update(view: &DashboardView) -> Markup {
    PreEscaped(
        [
            panels::offensive_recs(&view.offensive),
            panels::defensive_recs(&view.defensive),
        ]
        .into_iter()
        .map(out_of_band)
        .collect(),
    )
}

// Combine every live panel into one WebSocket HTML message
pub fn dashboard_update(view: &DashboardView) -> Markup {
    let predictions = probability_update(
        &view.predictions,
        &view.field,
        view.predictions_note.as_deref(),
    );
    let track_map = car_feed_update(view);
    let race_info = race_info_update(view);
    let recs = recs_update(view);

    // Send all panels together so htmx updates them at once
    PreEscaped(format!(
        "{}{}{}{}",
        predictions.into_string(),
        track_map.into_string(),
        race_info.into_string(),
        recs.into_string()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Check the predictions panel has the correct htmx target
    #[test]
    fn probability_fragment_targets_predictions() {
        let view = DashboardView::sample();

        let html = probability_update(&view.predictions, &view.field, None).into_string();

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
            label: "HUL".into(),
            own: true,
            probability_pct: 72.0,
        }];

        let html = probability_update(&predictions, &[], None).into_string();

        assert!(html.contains("72%"));
        assert!(html.contains("HUL <span class=\"num\">27</span>"));
        assert!(html.contains("P1"));
        assert!(html.contains("hx-swap-oob=\"true\""));
    }

    // The car feed replaces only itself, never the whole map
    #[test]
    fn car_feed_targets_the_feed_not_the_map() {
        let view = DashboardView::sample();

        let html = car_feed_update(&view).into_string();

        assert!(html.starts_with("<div hx-swap-oob=\"true\" id=\"car-feed\""));
        assert!(!html.contains("<svg") && !html.contains("track-map"));
        assert!(html.contains("&quot;label&quot;:&quot;P1&quot;"));
    }

    // Moving a car changes the feed
    #[test]
    fn car_feed_carries_new_positions() {
        let mut view = DashboardView::sample();
        let original = car_feed_update(&view).into_string();

        view.cars_on_track[0].x += 500.0;

        assert_ne!(original, car_feed_update(&view).into_string());
    }

    // Check that one message contains every live panel
    #[test]
    fn dashboard_update_contains_every_live_panel() {
        let view = DashboardView::sample();

        let html = dashboard_update(&view).into_string();

        for id in [
            "predictions",
            "car-feed",
            "lap",
            "session",
            "weather",
            "flag-state",
            "focus-roster",
            "timing-tower",
            "sector-times",
        ] {
            assert!(html.contains(&format!("id=\"{id}\"")), "missing {id}");
        }
        assert_eq!(html.matches("hx-swap-oob=\"true\"").count(), 11);
    }

    // Check the header stats carry the new lap, not the page-load one
    #[test]
    fn race_info_update_uses_new_values() {
        let mut view = DashboardView::sample();
        view.lap = 13;
        view.total_laps = 71;

        let html = race_info_update(&view).into_string();

        assert!(html.contains("13 / 71"));
        assert!(html.contains("<span hx-swap-oob=\"true\" class=\"map-lap\" id=\"lap\""));
        assert!(html.contains("<aside hx-swap-oob=\"true\""));
    }
}
