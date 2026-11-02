use maud::{Markup, html};

use crate::view::DashboardView;

/// Footer row of snapshot-window buttons. Static for now: the capture
/// endpoint and ring buffer are Sprint 6, which adds the hx-post.
pub fn snapshot_bar(view: &DashboardView) -> Markup {
    html! {
        footer.snapshot-bar {
            div.label { "Capture snapshot" }
            @for &seconds in &view.snapshot_windows {
                button.snapshot type="button" value=(seconds)
                    aria-pressed=(seconds == view.selected_snapshot) {
                    (seconds) "s"
                }
            }
        }
    }
}
