//! Runs the Monte Carlo engine on the live race and publishes the result,
//! and streams the live board to browsers between runs.
//!
//! Two loops, each woken by its own signal:
//! - the **board loop** (on any change the dashboard shows, car positions
//!   included; at most once per `board_interval`, 250 ms by
//!   default) sends browsers a `board` record straight away: the timing
//!   board, flag and focus car, with the newest simulation's predictions
//!   attached, or why there are none yet (e.g. paused under a safety car).
//!   Board records go to `/ws` only, not the file or database;
//! - the **simulation loop** (only when the race itself changes; at most
//!   once per `min_interval`) does the
//!   heavy work. Each run:
//! 1. copies what it needs out of the live race (the lock is held only for
//!    the copy, never for the simulation),
//! 2. builds the grid (`grid.rs`) and simulates on a blocking thread, since
//!    rayon would otherwise tie up the async runtime,
//! 3. publishes one `PredictionRecord`: a JSON line appended to the
//!    predictions file, a broadcast to every browser on `/ws`, and a row in
//!    `prediction_runs` + `position_predictions`.
//!
//! A run that can't happen (no lap times yet, or every lap so far run
//! behind a safety car) is logged, and the board loop shows why.
//! A failure in any one output never stops the others or the next run.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use sqlx::PgPool;
use tokio::sync::{RwLock, watch};

use super::grid::{GridDriver, build_grid};
use super::monte_carlo::{DriverOutcome, SimConfig, simulate};
use super::tyre_fit::{self, FitLap, TyreFit};
use crate::app::AppState;
use crate::race_state::live::LiveRace;
use crate::race_state::plausibility;
use crate::race_state::state::{FlagState, RaceControl, SessionStatus, Weather};
use crate::strategy::{self, StrategyOption};

/// Fixed tyre numbers for every track.
const MODEL_PRIORS: &str = "tyre-model-v1";
/// Tyre wear, compound gaps, dirty air and overtaking fitted to the race
/// (`tyre_fit.rs`).
const MODEL_FITTED: &str = "tyre-model-v2-fit";
/// Cars the strategy comparison runs for in one run: FOCUS_DRIVER plus the
/// cars dashboard viewers are watching, first come first served. Each is
/// four more simulations (about 100 ms at 10 000 iterations).
pub const MAX_STRATEGY_CARS: usize = 4;

#[derive(Debug, Clone)]
pub struct RunnerSettings {
    pub iterations: u32,
    /// Least time between simulation runs.
    pub min_interval: Duration,
    /// Least time between live board updates to browsers.
    pub board_interval: Duration,
    /// JSON lines file. `None` turns the file off.
    pub output_path: Option<PathBuf>,
    /// "Our car": the one the dashboard is built around.
    pub focus_driver: Option<u32>,
    /// Fit tyre wear and the rest to the race (`tyre_fit.rs`); off runs on
    /// the fixed priors, as before.
    pub fit_tyres: bool,
}

impl RunnerSettings {
    /// SIM_ITERATIONS (default 10000), SIM_MIN_INTERVAL_MS (2000),
    /// BOARD_MIN_INTERVAL_MS (250),
    /// PREDICTIONS_FILE (predictions.jsonl; empty turns it off),
    /// FOCUS_DRIVER (a car number; unset = none),
    /// TYRE_FIT (on by default; "off" or "0" uses the fixed priors).
    pub fn from_env() -> Self {
        let var = |name: &str| std::env::var(name).ok();
        let output_path = match var("PREDICTIONS_FILE") {
            Some(path) if path.is_empty() => None,
            Some(path) => Some(PathBuf::from(path)),
            None => Some(PathBuf::from("predictions.jsonl")),
        };
        Self {
            iterations: var("SIM_ITERATIONS")
                .and_then(|v| v.parse().ok())
                .filter(|&n| n > 0)
                .unwrap_or(10_000),
            min_interval: Duration::from_millis(
                var("SIM_MIN_INTERVAL_MS")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(2_000),
            ),
            board_interval: Duration::from_millis(
                var("BOARD_MIN_INTERVAL_MS")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(250),
            ),
            output_path,
            focus_driver: var("FOCUS_DRIVER").and_then(|v| v.parse().ok()),
            fit_tyres: !matches!(var("TYRE_FIT").as_deref(), Some("off" | "0" | "false")),
        }
    }
}

/// One car's row on the timing board, as the dashboard shows it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BoardRow {
    pub driver_number: u32,
    pub code: Option<String>,
    pub position: Option<u32>,
    pub lap_number: Option<u32>,
    /// When the car last crossed the line (epoch ms, F1's clock).
    pub lap_started_ms: Option<i64>,
    pub gap_to_leader_ms: Option<i64>,
    /// To the car directly ahead; `None` for the leader or an unknown gap.
    pub interval_ms: Option<i64>,
    pub compound: Option<String>,
    pub tyre_age_laps: Option<u32>,
    pub pit_stops: u32,
    pub in_pit: bool,
    pub last_lap_time_ms: Option<i64>,
    pub last_sector: Option<u32>,
    pub last_sector_time_ms: Option<i64>,
    /// Out of the race (Retired or Stopped): off the map, out of the run.
    pub retired: bool,
    /// Place on track in F1's coordinates (decimetres), from the newest
    /// `car_positions`; `None` before any arrive.
    pub x: Option<i64>,
    pub y: Option<i64>,
    /// F1's own off-track flag (e.g. parked in the garage).
    pub on_track: Option<bool>,
    /// Recent places as [epoch ms, x, y], oldest first, for the map's
    /// smooth playback. Empty without a position feed.
    pub trail: Vec<[i64; 3]>,
    /// Latest S1/S2/S3 times, and the session's fastest of each.
    pub sectors_ms: [Option<i64>; 3],
    pub best_sectors_ms: [Option<i64>; 3],
    pub best_lap_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Neighbour {
    pub driver_number: u32,
    /// Positive: how far that car is from ours, either direction.
    pub gap_ms: Option<i64>,
}

/// The dashboard's view: our car, the cars either side, our odds.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Focus {
    pub driver_number: u32,
    pub position: Option<u32>,
    pub ahead: Option<Neighbour>,
    pub behind: Option<Neighbour>,
    pub outcome: Option<DriverOutcome>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PredictionRecord {
    /// `prediction` for a simulation run, `board` when there isn't one.
    #[serde(rename = "type")]
    pub kind: &'static str,
    /// On a `board` record: why there are no predictions, for the dashboard.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paused: Option<String>,
    pub generated_at_ms: u64,
    /// "Now" on the race's own clock (epoch ms, the newest F1 timestamp
    /// seen): the same speed as the race in a replay, unlike
    /// `generated_at_ms`.
    pub clock_ms: Option<i64>,
    /// The live race version this run used.
    pub state_version: u64,
    pub session_id: Option<i64>,
    pub event_name: Option<String>,
    pub session_type: Option<String>,
    /// Laps the leader has completed.
    pub lap: u32,
    pub total_laps: Option<u32>,
    /// Whole-track flag state when the run started. Under a safety car the
    /// engine still simulates racing laps; pace comes from green laps only.
    pub track_status: FlagState,
    pub laps_remaining: u32,
    pub iterations: u32,
    pub model_version: &'static str,
    /// Time spent simulating, for the 2-second delivery objective.
    pub sim_ms: f64,
    pub board: Vec<BoardRow>,
    /// Fallbacks the grid builder took (see grid.rs).
    pub assumptions: Vec<String>,
    /// Cars left out of the simulation (no position).
    pub excluded: Vec<u32>,
    /// Sorted by expected finishing position.
    pub predictions: Vec<DriverOutcome>,
    pub focus: Option<Focus>,
    /// What each candidate strategy is worth for the focus driver. Empty
    /// when there is no focus driver, or when the comparison failed.
    #[serde(default)]
    pub strategy: Vec<StrategyOption>,
    /// The same, for every car someone is watching (focus driver included),
    /// by car number.
    #[serde(default)]
    pub strategies: std::collections::BTreeMap<u32, Vec<StrategyOption>>,
    /// Newest weather at the track.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weather: Option<Weather>,
    /// The flag race control is showing each car now (blue, black and
    /// white, ...), only for cars that have one.
    #[serde(default)]
    pub driver_flags: Vec<RaceControl>,
    /// The chequered flag is out.
    #[serde(default)]
    pub chequered: bool,
    /// A race before lights out: gaps and odds mean nothing yet.
    #[serde(default)]
    pub before_start: bool,
    /// The tyre numbers this run used, and what they're based on. `None`
    /// with TYRE_FIT off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tyre_fit: Option<TyreFit>,
    /// On a `board` record during a red flag: the predictions shown are
    /// the last ones from before it, and say so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frozen: Option<String>,
}

/// Everything a run needs, copied out from under the lock.
#[derive(Debug, Clone)]
pub struct RunInputs {
    pub version: u64,
    pub session_id: Option<i64>,
    pub event_name: Option<String>,
    pub session_type: Option<String>,
    pub total_laps: Option<u32>,
    pub leader_laps: u32,
    pub track_status: FlagState,
    /// F1's session status, if ingestion sends it.
    pub session_status: Option<SessionStatus>,
    /// The session has been started (lights out) at some point.
    pub lights_out: bool,
    pub drivers: Vec<GridDriver>,
    pub board: Vec<BoardRow>,
    /// Every car's completed laps, for the tyre fit.
    pub laps: Vec<FitLap>,
    pub weather: Option<Weather>,
    pub driver_flags: Vec<RaceControl>,
    pub chequered: bool,
    /// The race's own clock (`LiveRace::clock_ms`).
    pub clock_ms: Option<i64>,
    /// Cars dashboard viewers are watching, for the strategy comparison
    /// (set by the caller; empty from `from_live`).
    pub watched: Vec<u32>,
}

impl RunInputs {
    pub fn from_live(live: &LiveRace) -> Self {
        let mut board: Vec<BoardRow> = live
            .drivers
            .iter()
            .map(|(&n, d)| {
                let spot = live.positions.get(&n);
                BoardRow {
                    driver_number: n,
                    code: live.code(n).map(str::to_owned),
                    position: d.position,
                    lap_number: d.lap_number,
                    lap_started_ms: d.lap_started_ms,
                    gap_to_leader_ms: d.gap_to_leader_ms,
                    interval_ms: None,
                    compound: d.compound.clone(),
                    tyre_age_laps: d.tyre_age_laps,
                    pit_stops: d.pit_stops,
                    in_pit: d.pit_in,
                    last_lap_time_ms: d.last_lap_time_ms,
                    last_sector: d.last_sector,
                    last_sector_time_ms: d.last_sector_time_ms,
                    retired: d.retired,
                    x: spot.map(|p| p.x),
                    y: spot.map(|p| p.y),
                    on_track: spot.map(|p| p.on_track),
                    trail: live
                        .trails
                        .get(&n)
                        .map(|t| t.iter().map(|&(at, x, y)| [at, x, y]).collect())
                        .unwrap_or_default(),
                    sectors_ms: d.sectors_ms,
                    best_sectors_ms: d.best_sectors_ms,
                    best_lap_ms: d.best_lap_ms,
                }
            })
            .collect();
        // Running order, cars with no position last.
        board.sort_by_key(|r| (r.position.is_none(), r.position, r.driver_number));
        for i in 1..board.len() {
            if let (Some(gap), Some(ahead)) =
                (board[i].gap_to_leader_ms, board[i - 1].gap_to_leader_ms)
            {
                board[i].interval_ms = Some(gap - ahead);
            }
        }

        let drivers = live
            .drivers
            .iter()
            .map(|(&n, d)| GridDriver {
                driver_number: n,
                // A retired car keeps its classified place in timing; with
                // no position the grid leaves it out of the simulation.
                position: if d.retired { None } else { d.position },
                lap_number: d.lap_number,
                gap_to_leader_ms: d.gap_to_leader_ms,
                compound: d.compound.clone(),
                tyre_age_laps: d.tyre_age_laps,
                recent_laps_ms: d.recent_laps_ms.iter().copied().collect(),
                pit_stops: d.pit_stops,
                // Filled in from the tyre fit, per run.
                wear_delta_s_per_lap: 0.0,
            })
            .collect();
        let laps = live
            .drivers
            .iter()
            .flat_map(|(&n, d)| {
                d.lap_history.iter().map(move |r| FitLap {
                    driver_number: n,
                    lap: r.lap,
                    lap_ms: r.lap_ms,
                    compound: r.compound.clone(),
                    tyre_age_laps: r.tyre_age_laps,
                    position: r.position,
                    gap_to_leader_ms: r.gap_to_leader_ms,
                    pit: r.pit,
                    neutralised: r.neutralised,
                })
            })
            .collect();

        let meta = live.session.as_ref();
        Self {
            version: live.version,
            session_id: live.session_id,
            event_name: meta.map(|m| m.event_name.clone()),
            session_type: meta.map(|m| m.session_type.clone()),
            total_laps: meta.and_then(|m| m.total_laps),
            leader_laps: live.leader_laps(),
            track_status: live.flag(),
            session_status: meta.and_then(|m| m.status),
            lights_out: live.lights_out,
            drivers,
            board,
            laps,
            weather: live.weather.clone(),
            driver_flags: live
                .drivers
                .keys()
                .filter_map(|&n| live.driver_flag(n).cloned())
                .collect(),
            chequered: live.chequered(),
            clock_ms: live.clock_ms,
            watched: Vec::new(),
        }
    }
}

/// Why the start-dependent numbers (predictions, strategy, tyre wear, gaps)
/// aren't being updated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// A race that hasn't had lights out yet: grid order and formation
    /// laps say nothing about the race, so nothing is shown.
    BeforeStart,
    /// A red flag: cars are stopped. The last predictions stay on screen,
    /// marked as frozen, until the restart.
    RedFlag,
}

pub const WAITING_FOR_START: &str = "waiting for lights out";

/// Whether to hold. Before the start needs the session status (without it
/// runs go ahead as before); a red flag is either F1's `Aborted` status or
/// TrackStatus 5.
pub fn hold(inputs: &RunInputs) -> Option<Hold> {
    let race = inputs.session_type.as_deref() == Some("R");
    if race && inputs.session_status.is_some() && !inputs.lights_out {
        Some(Hold::BeforeStart)
    } else if inputs.session_status == Some(SessionStatus::Aborted)
        || inputs.track_status == FlagState::Red
    {
        Some(Hold::RedFlag)
    } else {
        None
    }
}

/// Our car and its neighbours; `outcome` only when there are predictions.
pub fn focus_view(
    board: &[BoardRow],
    outcomes: Option<&[DriverOutcome]>,
    driver: u32,
) -> Option<Focus> {
    let at = board.iter().position(|r| r.driver_number == driver)?;
    let ours = &board[at];
    let neighbour = |other: &BoardRow| Neighbour {
        driver_number: other.driver_number,
        gap_ms: ours
            .gap_to_leader_ms
            .zip(other.gap_to_leader_ms)
            .map(|(a, b)| (a - b).abs()),
    };
    let running = |r: &&BoardRow| r.position.is_some();
    Some(Focus {
        driver_number: driver,
        position: ours.position,
        ahead: at
            .checked_sub(1)
            .and_then(|i| board.get(i))
            .filter(running)
            .map(neighbour),
        behind: board.get(at + 1).filter(running).map(neighbour),
        outcome: outcomes.and_then(|o| o.iter().find(|o| o.driver_number == driver).cloned()),
    })
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// What the dashboard says instead of predictions when a run can't happen.
pub fn pause_message(track_status: FlagState, reason: &str) -> String {
    let flag = match track_status {
        FlagState::SafetyCar => Some("the safety car"),
        FlagState::Vsc | FlagState::VscEnding => Some("the virtual safety car"),
        FlagState::Red => Some("a red flag"),
        _ => None,
    };
    match flag {
        Some(flag) => format!(
            "Paused under {flag}: laps behind it aren't race pace. \
             Predictions resume after green-flag laps."
        ),
        None => format!("Predictions paused: {reason}."),
    }
}

/// The newest simulation outcome, shared by the two loops.
#[derive(Debug, Clone, Default)]
pub enum LatestRun {
    /// No run has finished yet this session.
    #[default]
    Waiting,
    /// The last run couldn't happen, and why.
    Skipped(String),
    /// The last run's record.
    Ran(Arc<PredictionRecord>),
}

/// The live board right now, with the newest predictions attached, or why
/// there are none. Sent to browsers on every change, between runs.
pub fn board_record(
    inputs: RunInputs,
    settings: &RunnerSettings,
    latest: &LatestRun,
) -> PredictionRecord {
    // Predictions from an earlier session never go on this one's board.
    let ran = match latest {
        LatestRun::Ran(run) if run.session_id == inputs.session_id => Some(run.as_ref()),
        _ => None,
    };
    let held = hold(&inputs);
    // Before the start nothing from an earlier run applies either.
    let ran = ran.filter(|_| held != Some(Hold::BeforeStart));
    let paused = match (held, latest) {
        (Some(Hold::BeforeStart), _) => Some(pause_message(inputs.track_status, WAITING_FOR_START)),
        (_, LatestRun::Skipped(reason)) => Some(pause_message(inputs.track_status, reason)),
        _ => None,
    };
    let frozen = match (held, ran) {
        (Some(Hold::RedFlag), Some(run)) => Some(format!(
            "Red flag: frozen at lap {} until the restart.",
            run.lap
        )),
        _ => None,
    };
    let mut focus = settings
        .focus_driver
        .and_then(|n| focus_view(&inputs.board, ran.map(|r| r.predictions.as_slice()), n));
    if held == Some(Hold::BeforeStart)
        && let Some(focus) = &mut focus
    {
        // Gaps on the grid aren't gaps in the race.
        for n in [&mut focus.ahead, &mut focus.behind].into_iter().flatten() {
            n.gap_ms = None;
        }
    }
    PredictionRecord {
        kind: "board",
        paused,
        generated_at_ms: now_ms(),
        clock_ms: inputs.clock_ms,
        state_version: inputs.version,
        session_id: inputs.session_id,
        event_name: inputs.event_name,
        session_type: inputs.session_type,
        lap: inputs.leader_laps,
        total_laps: inputs.total_laps,
        track_status: inputs.track_status,
        laps_remaining: inputs
            .total_laps
            .map_or(0, |t| t.saturating_sub(inputs.leader_laps)),
        iterations: ran.map_or(0, |r| r.iterations),
        model_version: ran.map_or(MODEL_PRIORS, |r| r.model_version),
        sim_ms: ran.map_or(0.0, |r| r.sim_ms),
        board: inputs.board,
        assumptions: ran.map_or_else(Vec::new, |r| r.assumptions.clone()),
        excluded: ran.map_or_else(Vec::new, |r| r.excluded.clone()),
        predictions: ran.map_or_else(Vec::new, |r| r.predictions.clone()),
        focus,
        strategy: ran.map_or_else(Vec::new, |r| r.strategy.clone()),
        strategies: ran.map_or_else(Default::default, |r| r.strategies.clone()),
        weather: inputs.weather,
        driver_flags: inputs.driver_flags,
        chequered: inputs.chequered,
        before_start: held == Some(Hold::BeforeStart),
        tyre_fit: ran.and_then(|r| r.tyre_fit.clone()),
        frozen,
    }
}

/// One run, start to finish. Pure apart from the simulation's CPU time:
/// takes copied inputs, returns the record or why there isn't one.
pub fn run_once(
    mut inputs: RunInputs,
    settings: &RunnerSettings,
) -> Result<PredictionRecord, String> {
    // A contradictory field simulates fine and returns uniform
    // probabilities, which look like a real prediction and are not one.
    // Skipping the run leaves the live board up with a reason, which is
    // what the runner does with any Err from here.
    if let Some(fault) = plausibility::field_fault(inputs.drivers.iter().map(|d| d.position)) {
        return Err(fault.to_string());
    }

    let fit = settings
        .fit_tyres
        .then(|| tyre_fit::fit(&inputs.laps, &SimConfig::default()));
    let base = fit
        .as_ref()
        .map_or_else(SimConfig::default, |f| f.apply(&SimConfig::default()));
    if let Some(fit) = &fit {
        for d in &mut inputs.drivers {
            d.wear_delta_s_per_lap = fit.driver_wear(d.driver_number);
        }
    }
    let plan = build_grid(
        &inputs.drivers,
        inputs.total_laps,
        inputs.leader_laps,
        &base.tyres,
    )
    .map_err(|e| e.to_string())?;
    let config = SimConfig {
        laps_remaining: plan.laps_remaining,
        iterations: settings.iterations,
        // Same state in, same prediction out.
        seed: inputs.version,
        ..base
    };
    let started = Instant::now();
    let result = simulate(&plan.grid, &config).map_err(|e| e.to_string())?;
    let sim_ms = started.elapsed().as_secs_f64() * 1000.0;

    let focus = settings
        .focus_driver
        .and_then(|n| focus_view(&inputs.board, Some(&result.drivers), n));

    // Same grid, same config, our car's strategy varied. Costs one more
    // simulation per candidate, which at ~25ms a run is well inside the
    // delivery budget.
    let mut cars: Vec<u32> = settings.focus_driver.into_iter().collect();
    for &n in &inputs.watched {
        if !cars.contains(&n) && cars.len() < MAX_STRATEGY_CARS {
            cars.push(n);
        }
    }
    let strategies: std::collections::BTreeMap<u32, Vec<StrategyOption>> = cars
        .iter()
        .filter(|&&n| plan.grid.iter().any(|d| d.driver_number == n))
        .map(|&driver| {
            let stops_made = inputs
                .drivers
                .iter()
                .find(|d| d.driver_number == driver)
                .map_or(0, |d| d.pit_stops);
            let options = strategy::compare(&plan.grid, &config, driver, stops_made)
                .unwrap_or_else(|error| {
                    eprintln!("Strategy comparison for #{driver} skipped: {error}");
                    Vec::new()
                });
            (driver, options)
        })
        .collect();
    let strategy = settings
        .focus_driver
        .and_then(|n| strategies.get(&n).cloned())
        .unwrap_or_default();

    Ok(PredictionRecord {
        kind: "prediction",
        paused: None,
        generated_at_ms: now_ms(),
        clock_ms: inputs.clock_ms,
        state_version: inputs.version,
        session_id: inputs.session_id,
        event_name: inputs.event_name,
        session_type: inputs.session_type,
        lap: inputs.leader_laps,
        total_laps: inputs.total_laps,
        track_status: inputs.track_status,
        laps_remaining: plan.laps_remaining,
        iterations: result.iterations,
        model_version: if fit.is_some() {
            MODEL_FITTED
        } else {
            MODEL_PRIORS
        },
        sim_ms,
        board: inputs.board,
        assumptions: plan.notes,
        excluded: plan.excluded,
        predictions: result.drivers,
        focus,
        strategy,
        strategies,
        weather: inputs.weather,
        driver_flags: inputs.driver_flags,
        chequered: inputs.chequered,
        before_start: false,
        tyre_fit: fit,
        frozen: None,
    })
}

pub async fn run(state: AppState, settings: RunnerSettings, trigger: watch::Receiver<u64>) {
    println!(
        "Simulation runner: {} iterations, at most every {:?}; board every {:?}; file {:?}, focus {:?}",
        settings.iterations,
        settings.min_interval,
        settings.board_interval,
        settings.output_path,
        settings.focus_driver
    );
    let settings = Arc::new(settings);
    let latest = Arc::new(RwLock::new(LatestRun::default()));
    let board_trigger = state.board_trigger.subscribe();
    tokio::spawn(board_loop(
        state.clone(),
        Arc::clone(&settings),
        Arc::clone(&latest),
        board_trigger,
    ));
    simulation_loop(state, settings, latest, trigger).await;
}

/// Streams the live board to browsers as soon as anything on it changes:
/// timing, flags, the session, or car positions.
async fn board_loop(
    state: AppState,
    settings: Arc<RunnerSettings>,
    latest: Arc<RwLock<LatestRun>>,
    mut trigger: watch::Receiver<u64>,
) {
    while trigger.changed().await.is_ok() {
        let _ = trigger.borrow_and_update();
        let inputs = RunInputs::from_live(&*state.live.read().await);
        let record = board_record(inputs, &settings, &*latest.read().await);
        publish(&state, &settings, record).await;
        tokio::time::sleep(settings.board_interval).await;
    }
}

async fn simulation_loop(
    state: AppState,
    settings: Arc<RunnerSettings>,
    latest: Arc<RwLock<LatestRun>>,
    mut trigger: watch::Receiver<u64>,
) {
    let mut last_skip: Option<String> = None;

    while trigger.changed().await.is_ok() {
        let _ = trigger.borrow_and_update();
        let mut inputs = RunInputs::from_live(&*state.live.read().await);
        inputs.watched = state.watched.drivers();

        match hold(&inputs) {
            // The board loop says why; drop any run from before the start.
            Some(Hold::BeforeStart) => {
                *latest.write().await = LatestRun::Skipped(WAITING_FOR_START.into());
                tokio::time::sleep(settings.min_interval).await;
                continue;
            }
            // Keep the last run on screen, frozen; don't replace it with
            // one built from stopped cars.
            Some(Hold::RedFlag) => {
                tokio::time::sleep(settings.min_interval).await;
                continue;
            }
            None => {}
        }

        let job_settings = Arc::clone(&settings);
        let outcome = tokio::task::spawn_blocking(move || run_once(inputs, &job_settings)).await;
        match outcome {
            Ok(Ok(record)) => {
                last_skip = None;
                *latest.write().await = LatestRun::Ran(Arc::new(record.clone()));
                publish(&state, &settings, record).await;
            }
            Ok(Err(reason)) => {
                // Log each new reason once, not on every update.
                if last_skip.as_deref() != Some(reason.as_str()) {
                    println!("Simulation skipped: {reason}");
                    last_skip = Some(reason.clone());
                }
                // The board loop shows browsers why on its next update.
                *latest.write().await = LatestRun::Skipped(reason);
            }
            Err(join_error) => eprintln!("Simulation task failed: {join_error}"),
        }

        tokio::time::sleep(settings.min_interval).await;
    }
}

async fn publish(state: &AppState, settings: &RunnerSettings, record: PredictionRecord) {
    let json: Arc<str> = match serde_json::to_string(&record) {
        Ok(json) => json.into(),
        Err(error) => {
            eprintln!("Failed to serialize prediction: {error}");
            return;
        }
    };

    *state.latest_prediction.write().await = Some(Arc::clone(&json));
    // An error here only means no browser is connected.
    let _ = state.predictions.send(Arc::clone(&json));

    // A board record has no predictions: browsers only, no file or database.
    if record.kind != "prediction" {
        return;
    }

    println!(
        "Prediction: lap {}/{} ({} left), {} cars, {:.0} ms, leader #{}",
        record.lap,
        record.total_laps.map_or("?".into(), |n| n.to_string()),
        record.laps_remaining,
        record.predictions.len(),
        record.sim_ms,
        record
            .predictions
            .first()
            .map_or("?".into(), |d| d.driver_number.to_string()),
    );

    if let Some(path) = settings.output_path.clone() {
        let line = Arc::clone(&json);
        let written = tokio::task::spawn_blocking(move || append_line(&path, &line)).await;
        if let Ok(Err(error)) | Err(error) = written.map_err(std::io::Error::other) {
            eprintln!("Failed to write prediction file: {error}");
        }
    }

    if let Some(session_id) = record.session_id {
        let pool = state.pool.clone();
        tokio::spawn(async move {
            if let Err(error) = persist(&pool, session_id, &record).await {
                eprintln!("Failed to persist prediction run: {error}");
            }
        });
    }
}

fn append_line(path: &std::path::Path, line: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(file, "{line}")
}

async fn persist(
    pool: &PgPool,
    session_id: i64,
    record: &PredictionRecord,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let run_id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO prediction_runs (session_id, lap_number, iterations, duration_ms, model_version)
        VALUES ($1, $2, $3, $4, $5)
        RETURNING id
        "#,
    )
    .bind(session_id)
    .bind(i16::try_from(record.lap).ok())
    .bind(i32::try_from(record.iterations).unwrap_or(i32::MAX))
    .bind(record.sim_ms.round() as i32)
    .bind(record.model_version)
    .fetch_one(&mut *tx)
    .await?;

    // Only positions a driver can actually finish in; zeros are implied.
    let mut numbers: Vec<i16> = Vec::new();
    let mut positions: Vec<i16> = Vec::new();
    let mut probabilities: Vec<f32> = Vec::new();
    for outcome in &record.predictions {
        let Ok(number) = i16::try_from(outcome.driver_number) else {
            continue;
        };
        for (i, &p) in outcome.position_probs.iter().enumerate() {
            if p > 0.0 && i < 40 {
                numbers.push(number);
                positions.push(i as i16 + 1);
                probabilities.push(p as f32);
            }
        }
    }
    sqlx::query(
        r#"
        INSERT INTO position_predictions (run_id, driver_id, position, probability)
        SELECT $1, d.id, p.position, LEAST(p.probability, 1.0)
        FROM UNNEST($2::smallint[], $3::smallint[], $4::real[])
            AS p(driver_number, position, probability)
        JOIN drivers d ON d.session_id = $5 AND d.driver_number = p.driver_number
        "#,
    )
    .bind(run_id)
    .bind(&numbers)
    .bind(&positions)
    .bind(&probabilities)
    .bind(session_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::race_state::state::{RaceState, SessionDriver, SessionStart};

    fn live_race() -> LiveRace {
        let mut live = LiveRace::default();
        live.apply_session(
            7,
            &SessionStart {
                season: 2025,
                event_name: "São Paulo Grand Prix".into(),
                session_type: "R".into(),
                circuit: None,
                started_at: None,
                total_laps: Some(71),
                status: None,
                source: "test".into(),
                drivers: [4, 44, 81]
                    .into_iter()
                    .map(|n| SessionDriver {
                        driver_number: n,
                        code: Some(format!("C{n}")),
                        full_name: None,
                        team: None,
                    })
                    .collect(),
            },
        );
        for (n, pos, gap, lap) in [
            (4, 1, 0, 71_000),
            (44, 2, 1_800, 71_300),
            (81, 3, 4_200, 71_200),
        ] {
            live.apply_timing(&RaceState {
                driver_number: n,
                recorded_at: "2025-11-09T17:30:00.000Z".into(),
                lap_number: Some(30),
                position: Some(pos),
                sector: Some(3),
                sector_time_ms: Some(18_000),
                lap_time_ms: Some(lap),
                gap_to_leader_ms: Some(gap),
                compound: Some("MEDIUM".into()),
                tyre_age_laps: Some(12),
                pit_in: false,
                pit_out: false,
                retired: false,
            })
            .unwrap();
        }
        live
    }

    fn settings(focus: Option<u32>) -> RunnerSettings {
        RunnerSettings {
            iterations: 500,
            min_interval: Duration::ZERO,
            board_interval: Duration::ZERO,
            output_path: None,
            focus_driver: focus,
            fit_tyres: true,
        }
    }

    #[test]
    fn a_run_produces_a_full_record() {
        let record = run_once(RunInputs::from_live(&live_race()), &settings(Some(44))).unwrap();
        assert_eq!(record.lap, 30);
        assert_eq!(record.laps_remaining, 41);
        assert_eq!(record.predictions.len(), 3);
        for d in &record.predictions {
            let total: f64 = d.position_probs.iter().sum();
            assert!((total - 1.0).abs() < 1e-9);
        }
        assert_eq!(record.board[1].interval_ms, Some(1_800));
        assert_eq!(record.board[2].interval_ms, Some(2_400));

        let focus = record.focus.clone().unwrap();
        assert_eq!(focus.position, Some(2));
        assert_eq!(
            focus.ahead,
            Some(Neighbour {
                driver_number: 4,
                gap_ms: Some(1_800)
            })
        );
        assert_eq!(
            focus.behind,
            Some(Neighbour {
                driver_number: 81,
                gap_ms: Some(2_400)
            })
        );
        assert!(focus.outcome.is_some());

        let json = serde_json::to_value(&record).unwrap();
        assert_eq!(json["type"], "prediction");
        assert_eq!(json["board"][0]["code"], "C4");
    }

    #[test]
    fn same_state_gives_the_same_prediction() {
        let a = run_once(RunInputs::from_live(&live_race()), &settings(None)).unwrap();
        let b = run_once(RunInputs::from_live(&live_race()), &settings(None)).unwrap();
        assert_eq!(a.predictions, b.predictions);
    }

    #[test]
    fn no_total_laps_means_no_run() {
        let mut live = live_race();
        live.session.as_mut().unwrap().total_laps = None;
        let err = run_once(RunInputs::from_live(&live), &settings(None)).unwrap_err();
        assert!(err.contains("total laps"), "{err}");
    }

    #[test]
    fn skipped_run_keeps_the_live_board_and_says_why() {
        let mut inputs = RunInputs::from_live(&live_race());
        inputs.track_status = FlagState::SafetyCar;
        let latest = LatestRun::Skipped("no clean lap times yet".into());
        let record = board_record(inputs, &settings(Some(44)), &latest);

        assert_eq!(record.kind, "board");
        assert!(record.predictions.is_empty());
        assert_eq!(record.board.len(), 3);
        assert_eq!(record.lap, 30);
        assert_eq!(record.laps_remaining, 41);
        let paused = record.paused.clone().unwrap();
        assert!(paused.contains("safety car"), "{paused}");

        // Our car and its neighbours, but no outcome without a run.
        let focus = record.focus.clone().unwrap();
        assert_eq!(focus.position, Some(2));
        assert_eq!(focus.ahead.unwrap().driver_number, 4);
        assert!(focus.outcome.is_none());

        let json = serde_json::to_value(&record).unwrap();
        assert_eq!(json["type"], "board");
        assert_eq!(json["track_status"], "safety_car");
    }

    #[test]
    fn board_carries_the_newest_predictions_between_runs() {
        let ran = run_once(RunInputs::from_live(&live_race()), &settings(Some(44))).unwrap();
        let latest = LatestRun::Ran(Arc::new(ran.clone()));

        // The race moves on (new version) before the next run.
        let mut inputs = RunInputs::from_live(&live_race());
        inputs.version += 5;
        let record = board_record(inputs, &settings(Some(44)), &latest);

        assert_eq!(record.kind, "board");
        assert!(record.paused.is_none());
        assert_eq!(record.predictions, ran.predictions);
        assert_eq!(record.state_version, ran.state_version + 5);
        assert_eq!(record.focus.unwrap().outcome, ran.focus.unwrap().outcome);
    }

    #[test]
    fn board_never_shows_another_sessions_predictions() {
        let ran = run_once(RunInputs::from_live(&live_race()), &settings(Some(44))).unwrap();
        let latest = LatestRun::Ran(Arc::new(ran));
        let mut inputs = RunInputs::from_live(&live_race());
        inputs.session_id = Some(8);
        let record = board_record(inputs, &settings(Some(44)), &latest);
        assert!(record.predictions.is_empty());
        assert!(record.focus.unwrap().outcome.is_none());
    }

    #[test]
    fn board_before_any_run_waits_quietly() {
        let record = board_record(
            RunInputs::from_live(&live_race()),
            &settings(None),
            &LatestRun::Waiting,
        );
        assert!(record.predictions.is_empty() && record.paused.is_none());
        assert_eq!(record.board.len(), 3);
    }

    #[test]
    fn pause_message_names_the_flag_or_falls_back_to_the_reason() {
        assert!(pause_message(FlagState::Vsc, "x").contains("virtual safety car"));
        assert!(pause_message(FlagState::Red, "x").contains("red flag"));
        assert_eq!(
            pause_message(FlagState::Green, "no clean lap times yet"),
            "Predictions paused: no clean lap times yet."
        );
    }

    #[test]
    fn prediction_records_carry_no_pause_field() {
        let record = run_once(RunInputs::from_live(&live_race()), &settings(None)).unwrap();
        let json = serde_json::to_value(&record).unwrap();
        assert!(json.get("paused").is_none());
    }

    #[test]
    fn unknown_focus_driver_is_just_absent() {
        let record = run_once(RunInputs::from_live(&live_race()), &settings(Some(99))).unwrap();
        assert!(record.focus.is_none());
    }

    #[test]
    fn prediction_file_gets_one_line_per_run() {
        let dir = std::env::temp_dir().join(format!("msd-runner-test-{}", std::process::id()));
        let path = dir.join("predictions.jsonl");
        let _ = std::fs::remove_file(&path);
        append_line(&path, r#"{"a":1}"#).unwrap();
        append_line(&path, r#"{"a":2}"#).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "{\"a\":1}\n{\"a\":2}\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nothing_is_held_without_a_session_status() {
        let inputs = RunInputs::from_live(&live_race());
        assert_eq!(hold(&inputs), None);
    }

    #[test]
    fn start_dependent_numbers_wait_for_lights_out() {
        let mut inputs = RunInputs::from_live(&live_race());
        inputs.session_status = Some(SessionStatus::Inactive);
        assert_eq!(hold(&inputs), Some(Hold::BeforeStart));

        // A finished run from the formation lap is not shown.
        let run = run_once(inputs.clone(), &settings(Some(44))).unwrap();
        let board = board_record(
            inputs.clone(),
            &settings(Some(44)),
            &LatestRun::Ran(Arc::new(run)),
        );
        assert!(board.predictions.is_empty());
        assert!(board.strategy.is_empty());
        assert!(board.tyre_fit.is_none());
        assert!(board.paused.unwrap().contains(WAITING_FOR_START));
        let focus = board.focus.unwrap();
        assert!(focus.outcome.is_none());
        assert!(
            focus
                .ahead
                .iter()
                .chain(&focus.behind)
                .all(|n| n.gap_ms.is_none())
        );

        // Lights out: everything goes ahead.
        inputs.session_status = Some(SessionStatus::Started);
        inputs.lights_out = true;
        assert_eq!(hold(&inputs), None);
    }

    #[test]
    fn a_red_flag_freezes_the_last_predictions() {
        let mut inputs = RunInputs::from_live(&live_race());
        let run = Arc::new(run_once(inputs.clone(), &settings(None)).unwrap());

        // Aborted, after the race started: a red flag, not a new start.
        inputs.session_status = Some(SessionStatus::Aborted);
        inputs.lights_out = true;
        assert_eq!(hold(&inputs), Some(Hold::RedFlag));
        let board = board_record(
            inputs.clone(),
            &settings(None),
            &LatestRun::Ran(Arc::clone(&run)),
        );
        assert_eq!(board.predictions, run.predictions);
        assert!(board.frozen.unwrap().contains("lap 30"));

        // TrackStatus 5 alone does the same.
        inputs.session_status = None;
        inputs.track_status = FlagState::Red;
        assert_eq!(hold(&inputs), Some(Hold::RedFlag));
    }

    #[test]
    fn lights_out_survives_a_red_flag_and_clears_on_a_new_session() {
        let mut live = live_race();
        let start = |status| SessionStart {
            season: 2025,
            event_name: "São Paulo Grand Prix".into(),
            session_type: "R".into(),
            circuit: None,
            started_at: None,
            total_laps: Some(71),
            status: Some(status),
            source: "test".into(),
            drivers: vec![],
        };
        live.apply_session(7, &start(SessionStatus::Started));
        live.apply_session(7, &start(SessionStatus::Aborted));
        assert!(live.lights_out);
        live.apply_session(8, &start(SessionStatus::Inactive));
        assert!(!live.lights_out);
    }

    #[test]
    fn strategies_are_compared_for_watched_cars_too() {
        let mut inputs = RunInputs::from_live(&live_race());
        inputs.watched = vec![81, 4, 999];
        let record = run_once(inputs, &settings(Some(44))).unwrap();
        // Focus driver first, then watched cars in the grid; 999 isn't.
        assert_eq!(
            record.strategies.keys().copied().collect::<Vec<_>>(),
            vec![4, 44, 81]
        );
        assert!(record.strategies.values().all(|o| !o.is_empty()));
        assert_eq!(record.strategy.len(), record.strategies[&44].len());
    }

    #[test]
    fn a_board_carries_the_flags_and_weather() {
        use crate::race_state::state::{Flag, FlagScope};
        let mut live = live_race();
        live.apply_race_control(&RaceControl {
            recorded_at: "2025-11-09T17:30:00.000Z".into(),
            flag: Flag::Blue,
            scope: FlagScope::Driver,
            sector: None,
            driver_number: Some(81),
            lap: Some(30),
            message: "WAVED BLUE FLAG FOR CAR 81".into(),
        })
        .unwrap();
        live.apply_weather(&Weather {
            recorded_at: "2025-11-09T17:30:00.000Z".into(),
            air_temp_c: Some(24.0),
            track_temp_c: Some(41.5),
            humidity_pct: Some(60.0),
            pressure_hpa: Some(930.0),
            rainfall: Some(false),
            wind_speed_ms: Some(2.0),
            wind_direction_deg: Some(180),
        })
        .unwrap();
        let board = board_record(
            RunInputs::from_live(&live),
            &settings(None),
            &LatestRun::Waiting,
        );
        assert_eq!(board.driver_flags.len(), 1);
        assert_eq!(board.driver_flags[0].driver_number, Some(81));
        assert_eq!(board.weather.unwrap().track_temp_c, Some(41.5));
        assert!(!board.chequered);
    }
}
