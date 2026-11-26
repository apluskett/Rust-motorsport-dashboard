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
    /// Our compound's fitted wear and what it rests on, e.g. "wear 0.056
    /// s/lap · 750 laps". `None` without a focus car or a tyre fit.
    pub tyre_wear: Option<String>,
    /// Every dry compound's fitted numbers, one per line (the stat's
    /// tooltip). Empty without a tyre fit.
    pub tyre_fit_detail: String,
    pub session: String,
    /// Every car in running order, for the driver menu.
    pub roster: Vec<RosterEntry>,
    /// The car this page is built around: the viewer's choice, else the
    /// backend's FOCUS_DRIVER; `None` for neither.
    pub focus: Option<u32>,
    /// Latest weather at the track; `None` before any.
    pub weather: Option<WeatherView>,
    /// The flag our car is seeing, which colours the top bar; `None` green.
    pub flag: Option<FlagView>,
    pub gap_ahead: Option<Gap>,
    pub gap_behind: Option<Gap>,
    /// Every car in running order, retired cars last.
    pub tower: Vec<TowerRow>,
    /// Our car's sector times. `None` without a focus car or timing.
    pub sectors: Option<SectorTimes>,
    /// Circuit drawn in the track map; `None` when we have no outline for
    /// it (or don't know the circuit yet), which shows no map.
    pub track: Option<&'static TrackOutline>,
    pub cars_on_track: Vec<TrackCar>,
    pub offensive: Recommendation,
    pub defensive: Recommendation,
    /// Our car's most likely finishing positions (empty without a focus car).
    pub predictions: Vec<PlacePrediction>,
    /// Every running car in predicted finishing order, each with its
    /// chance of finishing exactly there.
    pub field: Vec<PlacePrediction>,
    /// Why there are no predictions right now, shown in their place.
    pub predictions_note: Option<String>,
    /// Snapshot windows offered in the footer, in seconds.
    pub snapshot_windows: Vec<u32>,
    /// The window last captured, shown pressed. `None` until one is.
    pub selected_snapshot: Option<u32>,
    /// Backend WebSocket URL for live updates. `None` renders the page
    /// static, with no connection attempt (Sprint 4).
    pub ws_url: Option<String>,
    /// Watching an uploaded race instead of the live feed (settings →
    /// historic): what it is, for the banner. `None` is live.
    pub historic: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RosterEntry {
    pub number: u32,
    pub code: String,
}

/// Each reading ready to show; `None` is unknown.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WeatherView {
    pub air: Option<String>,
    pub track: Option<String>,
    pub humidity: Option<String>,
    pub pressure: Option<String>,
    pub wind: Option<String>,
    pub rain: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FlagView {
    /// CSS: `red`, `black`, `safety-car`, `vsc`, `black-orange`,
    /// `black-white`, `blue`, `yellow`, `chequered`.
    pub class: &'static str,
    /// What to say, e.g. race control's own message for a blue flag.
    pub label: String,
}

/// Time gap to the car directly ahead or behind.
pub struct Gap {
    pub position: u32,
    /// Seconds. Positive means the other car is ahead of us.
    pub seconds: f64,
}

/// One line of the timing tower.
pub struct TowerRow {
    /// `None` shows a dash (no classified place yet).
    pub position: Option<u32>,
    pub label: String,
    /// To the leader: "Leader", "+1.842", "+1 LAP", or "—".
    pub gap: String,
    /// To the car directly ahead, same style.
    pub interval: String,
    /// Tyre compound as timing sends it, e.g. "MEDIUM".
    pub compound: Option<String>,
    /// Laps on the current tyres.
    pub tyre_laps: Option<u32>,
    /// Our car and its rivals, coloured as on the map.
    pub role: CarRole,
    /// "PIT" in the pit lane, "OUT" once retired.
    pub status: Option<&'static str>,
    /// Hover text for the tyre: our car's fitted wear and what it rests
    /// on. `None` for other cars.
    pub tyre_note: Option<String>,
}

/// Our car's sectors and lap: latest time and personal best of each.
pub struct SectorTimes {
    pub car: String,
    /// S1, S2, S3, then the lap.
    pub cells: Vec<SectorCell>,
    /// The flag ("SC", "VSC", "RED") when the field is neutralised: the
    /// latest times aren't race pace, so they're shown muted and tagged.
    pub neutralised: Option<&'static str>,
    /// Why cells are empty, e.g. no S1 or lap time on the opening lap.
    pub note: Option<&'static str>,
}

pub struct SectorCell {
    pub name: &'static str,
    /// Milliseconds.
    pub last: Option<i64>,
    pub best: Option<i64>,
    /// Broadcast colours: `Purple` fastest of anyone this session,
    /// `Green` our own best.
    pub last_mark: TimeMark,
    pub best_mark: TimeMark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeMark {
    None,
    Green,
    Purple,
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
    /// Driver code, e.g. "VER"; the car number when the roster has none.
    pub label: String,
    /// Our car: highlighted in the finishing order.
    pub own: bool,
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
            tyre_wear: Some("wear 0.082 s/lap · 160 laps".into()),
            roster: Vec::new(),
            focus: None,
            weather: None,
            flag: None,
            tyre_fit_detail: String::new(),
            session: "Race".into(),
            gap_ahead: Some(Gap {
                position: 4,
                seconds: 1.842,
            }),
            gap_behind: Some(Gap {
                position: 6,
                seconds: -2.115,
            }),
            tower: [
                (1, "VER", "Leader", "—", "MEDIUM", 18, CarRole::Other),
                (2, "NOR", "+2.104", "+2.104", "MEDIUM", 16, CarRole::Other),
                (3, "LEC", "+5.880", "+3.776", "HARD", 4, CarRole::Ahead),
                (4, "HAM", "+7.722", "+1.842", "SOFT", 14, CarRole::Own),
                (5, "RUS", "+9.837", "+2.115", "MEDIUM", 15, CarRole::Behind),
            ]
            .into_iter()
            .map(|(p, label, gap, interval, compound, laps, role)| TowerRow {
                position: Some(p),
                label: label.into(),
                gap: gap.into(),
                interval: interval.into(),
                compound: Some(compound.into()),
                tyre_laps: Some(laps),
                role,
                status: None,
                tyre_note: None,
            })
            .collect(),
            sectors: Some(SectorTimes {
                car: "HAM".into(),
                cells: [
                    ("S1", 28_431, 28_102, TimeMark::None),
                    ("S2", 30_215, 30_215, TimeMark::Green),
                    ("S3", 17_904, 17_811, TimeMark::None),
                    ("Lap", 76_550, 76_210, TimeMark::None),
                ]
                .into_iter()
                .map(|(name, last, best, last_mark)| SectorCell {
                    name,
                    last: Some(last),
                    best: Some(best),
                    last_mark,
                    best_mark: TimeMark::None,
                })
                .collect(),
                neutralised: None,
                note: None,
            }),
            track: Some(track::interlagos()),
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
                    label: "HUL".into(),
                    own: true,
                    probability_pct: 41.0,
                },
                PlacePrediction {
                    position: 4,
                    car_number: 27,
                    label: "HUL".into(),
                    own: true,
                    probability_pct: 27.0,
                },
                PlacePrediction {
                    position: 5,
                    car_number: 27,
                    label: "HUL".into(),
                    own: true,
                    probability_pct: 18.0,
                },
                PlacePrediction {
                    position: 6,
                    car_number: 27,
                    label: "HUL".into(),
                    own: true,
                    probability_pct: 9.0,
                },
            ],
            field: [(1, "VER"), (2, "NOR"), (3, "HUL"), (4, "LEC"), (5, "HAM")]
                .into_iter()
                .map(|(position, label)| PlacePrediction {
                    position,
                    car_number: position,
                    label: label.into(),
                    own: label == "HUL",
                    probability_pct: 45.0 - position as f64 * 6.0,
                })
                .collect(),
            predictions_note: None,
            snapshot_windows: SNAPSHOT_WINDOWS.to_vec(),
            selected_snapshot: Some(15),
            ws_url: None,
            historic: None,
        }
    }
}
