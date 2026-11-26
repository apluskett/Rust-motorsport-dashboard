//! Maud templates for the strategy dashboard.
//!
//! Each panel is its own function and renders a root element with a
//! stable `id` (see `ids`). That is deliberate: in Sprint 5 the backend
//! pushes the same fragment over the WebSocket with `hx-swap-oob`, and
//! htmx replaces the element with the matching id. So one function serves
//! both the full page load and the live update — no second copy of the
//! markup to keep in sync.

pub(crate) mod header;
mod layout;
pub(crate) mod panels;
pub(crate) mod predictions;
pub(crate) mod snapshot;

pub use layout::dashboard_page;

/// Element ids that live updates target. Change them here only.
pub mod ids {
    pub const LAP: &str = "lap";
    pub const SESSION: &str = "session";
    pub const WEATHER: &str = "weather";
    pub const FLAG_STATE: &str = "flag-state";
    /// Hidden: the cars for the header's driver menu.
    pub const FOCUS_ROSTER: &str = "focus-roster";
    pub const TOWER: &str = "timing-tower";
    pub const TRACK_MAP: &str = "track-map";
    /// Hidden element each live update replaces with the cars' new
    /// places; the page's script glides the dots there.
    pub const CAR_FEED: &str = "car-feed";
    pub const SECTOR_TIMES: &str = "sector-times";
    pub const RECS_OFFENSIVE: &str = "recs-offensive";
    pub const RECS_DEFENSIVE: &str = "recs-defensive";
    pub const PREDICTIONS: &str = "predictions";
}
