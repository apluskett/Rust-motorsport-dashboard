//! Data the dashboard templates render.
//!
//! The templates never compute anything — they only display a
//! `DashboardView`. Sprint 4 fills it with `DashboardView::sample()`
//! (hard-coded numbers matching the mockup); Sprint 5 builds it from the
//! backend's race state and Monte Carlo output instead.

use serde::Serialize;

use crate::track::{self, TrackOutline};

/// Snapshot buttons, in seconds. The backend keeps the last 60 s
/// (SNAPSHOT_RETAIN_S), so nothing here may be longer than that.
pub const SNAPSHOT_WINDOWS: [u32; 6] = [5, 10, 15, 30, 45, 60];

/// Everything one render of the dashboard needs.
pub struct DashboardView {
    pub team_name: String,
    pub lap: u32,
    pub total_laps: u32,
    /// Our car's tyres, e.g. "MEDIUM · 12 laps · 1 stop". `None` shows a
    /// dash. (Timing data has compound and age, not a wear percentage.)
    pub tyres: Option<String>,
    pub session: String,
    pub gap_ahead: Option<Gap>,
    pub gap_behind: Option<Gap>,
    /// Circuit drawn in the track map.
    pub track: &'static TrackOutline,
    pub cars_on_track: Vec<TrackCar>,
    pub offensive: Recommendation,
    pub defensive: Recommendation,
    pub predictions: Vec<PlacePrediction>,
    /// Why there are no predictions right now, shown in their place.
    pub predictions_note: Option<String>,
    /// Snapshot windows offered in the footer, in seconds.
    pub snapshot_windows: Vec<u32>,
    /// The window last captured, shown pressed. `None` until one is.
    pub selected_snapshot: Option<u32>,
    /// Backend WebSocket URL for live updates. `None` renders the page
    /// static, with no connection attempt (Sprint 4).
    pub ws_url: Option<String>,
}

/// Time gap to the car directly ahead or behind.
pub struct Gap {
    pub position: u32,
    /// Seconds. Positive means the other car is ahead of us.
    pub seconds: f64,
}

/// A car's dot on the track map.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TrackCar {
    /// Car number: how the browser keeps each dot across updates, so it
    /// can glide from one place to the next.
    pub number: u32,
    pub label: String,
    /// Where to draw it, on the track outline's axes (SVG units).
    pub x: f64,
    pub y: f64,
    pub role: CarRole,
    /// Recent live places as [epoch ms, x, y] on the same axes, oldest
    /// first. The page plays these back slightly behind live for smooth
    /// movement. Empty for a car placed by gap.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub trail: Vec<[f64; 3]>,
}

impl TrackCar {
    /// A car placed by how far round the lap it is (0.0–1.0 from the
    /// start/finish line): used when there's no live position for it.
    pub fn at_progress(
        track: &TrackOutline,
        number: u32,
        label: &str,
        progress: f64,
        role: CarRole,
    ) -> Self {
        let [x, y] = track.point_at(progress);
        Self {
            number,
            label: label.to_owned(),
            x,
            y,
            role,
            trail: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CarRole {
    /// Our car.
    Own,
    /// The car we are attacking.
    Ahead,
    /// The car attacking us.
    Behind,
    Other,
}

pub struct Recommendation {
    pub text: String,
    /// Model confidence, 0–100. `None` shows a dash.
    pub confidence_pct: Option<u8>,
}

impl Recommendation {
    /// Shown until the strategy recommendations are wired in, so the panel
    /// never shows a made-up call as if it were live.
    pub fn pending() -> Self {
        Self {
            text: "Strategy recommendations are not live yet.".into(),
            confidence_pct: None,
        }
    }
}

/// Probability that our car finishes in a given position.
pub struct PlacePrediction {
    pub position: u32,
    pub car_number: u32,
    /// 0–100.
    pub probability_pct: f64,
}

impl DashboardView {
    /// Placeholder data matching the alpha mockup.
    pub fn sample() -> Self {
        Self {
            team_name: "Cadillac F1".into(),
            lap: 34,
            total_laps: 58,
            tyres: Some("SOFT · 14 laps · 1 stop".into()),
            session: "Race".into(),
            gap_ahead: Some(Gap {
                position: 4,
                seconds: 1.842,
            }),
            gap_behind: Some(Gap {
                position: 6,
                seconds: -2.115,
            }),
            track: track::interlagos(),
            cars_on_track: [
                (1, "P1", 0.71, CarRole::Other),
                (2, "P2", 0.64, CarRole::Other),
                (3, "P3", 0.55, CarRole::Other),
                (4, "P4", 0.47, CarRole::Ahead),
                (5, "P5", 0.445, CarRole::Own),
                (6, "P6", 0.415, CarRole::Behind),
                (7, "P7", 0.33, CarRole::Other),
                (8, "P8", 0.26, CarRole::Other),
            ]
            .into_iter()
            .map(|(n, label, progress, role)| {
                TrackCar::at_progress(track::interlagos(), n, label, progress, role)
            })
            .collect(),
            offensive: Recommendation {
                text: "Undercut window open — car ahead (P4) pace dropping 0.3s/lap. \
                       Pit within 2 laps for high overtake probability."
                    .into(),
                confidence_pct: Some(78),
            },
            defensive: Recommendation {
                text: "P6 within undercut range in 3 laps. Extend stint by 1–2 laps to cover, \
                       tyre deg permitting."
                    .into(),
                confidence_pct: Some(64),
            },
            predictions: vec![
                PlacePrediction {
                    position: 3,
                    car_number: 27,
                    probability_pct: 41.0,
                },
                PlacePrediction {
                    position: 4,
                    car_number: 27,
                    probability_pct: 27.0,
                },
                PlacePrediction {
                    position: 5,
                    car_number: 27,
                    probability_pct: 18.0,
                },
                PlacePrediction {
                    position: 6,
                    car_number: 27,
                    probability_pct: 9.0,
                },
            ],
            predictions_note: None,
            snapshot_windows: SNAPSHOT_WINDOWS.to_vec(),
            selected_snapshot: Some(15),
            ws_url: None,
        }
    }
}
