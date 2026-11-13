use maud::{Markup, html};

use crate::view::DashboardView;

/// Path the buttons post to (frontend, which forwards to the backend).
pub const CAPTURE_PATH: &str = "/snapshot";

/// Footer row of snapshot buttons. Each one saves the last N seconds of
/// race data and predictions; the reply re-renders this footer with that
/// button pressed and a line saying what was saved.
pub fn snapshot_bar(view: &DashboardView) -> Markup {
    snapshot_bar_with(&view.snapshot_windows, view.selected_snapshot, None)
}

/// What the last capture did, shown under the buttons.
pub struct CaptureStatus<'a> {
    pub text: &'a str,
    pub failed: bool,
}

pub fn snapshot_bar_with(
    windows: &[u32],
    selected: Option<u32>,
    status: Option<CaptureStatus<'_>>,
) -> Markup {
    html! {
        footer.snapshot-bar {
            div.label { "Capture snapshot" }
            @for &seconds in windows {
                button.snapshot type="button" name="seconds" value=(seconds)
                    hx-post=(CAPTURE_PATH) hx-target="closest footer" hx-swap="outerHTML"
                    aria-pressed=(Some(seconds) == selected)
                    title={ "Save the last " (seconds) " seconds" } {
                    (seconds) "s"
                }
            }
            @if let Some(status) = status {
                div.status.failed[status.failed] role="status" { (status.text) }
            }
        }
    }
}
