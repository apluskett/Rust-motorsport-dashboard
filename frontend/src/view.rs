//! Data the dashboard templates render.
//!
//! The templates never compute anything — they only display a
//! `DashboardView`. Sprint 4 fills it with `DashboardView::sample()`
//! (hard-coded numbers matching the mockup); Sprint 5 builds it from the
//! backend's race state and Monte Carlo output instead.

/// Everything one render of the dashboard needs.
pub struct DashboardView {
    pub team_name: String,
    pub lap: u32,
    pub total_laps: u32,
    /// Front-left tyre degradation, 0–100.
    pub tyre_deg_pct: u8,
    pub session: String,
    pub gap_ahead: Option<Gap>,
    pub gap_behind: Option<Gap>,
    pub cars_on_track: Vec<TrackCar>,
    pub offensive: Recommendation,
    pub defensive: Recommendation,
    pub predictions: Vec<PlacePrediction>,
    /// Snapshot windows offered in the footer, in seconds.
    pub snapshot_windows: Vec<u32>,
    pub selected_snapshot: u32,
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
pub struct TrackCar {
    pub label: String,
    /// Fraction of the lap completed, 0.0–1.0.
    pub progress: f64,
    pub role: CarRole,
}

#[derive(Clone, Copy)]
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
    /// Model confidence, 0–100.
    pub confidence_pct: u8,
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
            tyre_deg_pct: 62,
            session: "Race".into(),
            gap_ahead: Some(Gap {
                position: 4,
                seconds: 1.842,
            }),
            gap_behind: Some(Gap {
                position: 6,
                seconds: -2.115,
            }),
            cars_on_track: vec![
                TrackCar {
                    label: "P4".into(),
                    progress: 0.13,
                    role: CarRole::Ahead,
                },
                TrackCar {
                    label: "P5".into(),
                    progress: 0.35,
                    role: CarRole::Own,
                },
                TrackCar {
                    label: "P6".into(),
                    progress: 0.59,
                    role: CarRole::Behind,
                },
                TrackCar {
                    label: "P7".into(),
                    progress: 0.82,
                    role: CarRole::Other,
                },
            ],
            offensive: Recommendation {
                text: "Undercut window open — car ahead (P4) pace dropping 0.3s/lap. \
                       Pit within 2 laps for high overtake probability."
                    .into(),
                confidence_pct: 78,
            },
            defensive: Recommendation {
                text: "P6 within undercut range in 3 laps. Extend stint by 1–2 laps to cover, \
                       tyre deg permitting."
                    .into(),
                confidence_pct: 64,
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
            snapshot_windows: vec![5, 10, 15, 30, 45, 60],
            selected_snapshot: 15,
            ws_url: None,
        }
    }
}
