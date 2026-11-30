//! Monte Carlo race simulator.
//!
//! Takes the current race order and runs the remaining laps many times with
//! random lap-time noise, then reports how often each driver finished in each
//! position.
//!
//! The model is deliberately simple (Sprint 3 thin slice):
//! - **Lap time** comes from a [`LapTimeModel`]. The default [`TyreModel`] is
//!   base pace + compound offset + linear degradation per lap of tyre age.
//!   An ONNX-backed model can implement the same trait later.
//! - **Tyres**: each compound's offset, wear and life come from
//!   [`SimConfig::tyres`]: the fixed priors ([`TyreParams::default`]) until
//!   `tyre_fit.rs` has measured them from the race.
//!   A driver with stops left pits once the tyre passes its life, losing
//!   `pit_loss_s` and switching compound.
//! - **Aero (dirty air)**: a car starting a lap within `dirty_air_window_s` of
//!   the car ahead loses `dirty_air_penalty_s`, and can only pass if it is
//!   at least `overtake_margin_s` quicker that lap.
//!
//! - **Pace uncertainty**: `base_lap_s` is an estimate. Each iteration draws
//!   every car's base pace once from Normal(`base_lap_s`, `base_lap_sd_s`),
//!   so a pace guessed from one or two laps spreads the outcomes instead of
//!   deciding the race. Per-lap noise alone averages out over a long stint.
//!
//! Iterations run in parallel with rayon. Each iteration has its own RNG
//! seeded from `seed` and the iteration index, so results are identical for
//! the same seed no matter how rayon splits the work.

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

// --- Inputs ------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Compound {
    Soft,
    Medium,
    Hard,
    Intermediate,
    Wet,
}

impl Compound {
    pub const ALL: [Compound; 5] = [
        Compound::Soft,
        Compound::Medium,
        Compound::Hard,
        Compound::Intermediate,
        Compound::Wet,
    ];

    /// The hand-picked numbers the engine started with, the same for every
    /// track. `tyre_fit.rs` starts from these and moves toward what the
    /// race shows as laps build up.
    pub fn prior(self) -> CompoundParams {
        let (pace_offset_s, degradation_s_per_lap, life_laps) = match self {
            Compound::Soft => (0.0, 0.08, 18),
            Compound::Medium => (0.4, 0.05, 28),
            Compound::Hard => (0.8, 0.03, 40),
            Compound::Intermediate => (4.0, 0.06, 30),
            Compound::Wet => (7.0, 0.04, 35),
        };
        CompoundParams {
            pace_offset_s,
            degradation_s_per_lap,
            life_laps,
        }
    }

    fn index(self) -> usize {
        self as usize
    }

    /// Compound fitted at a pit stop. Dry tyres alternate so the two-compound
    /// rule is met; wet-weather tyres stay as they are.
    pub fn next_stint(self) -> Compound {
        match self {
            Compound::Soft | Compound::Medium => Compound::Hard,
            Compound::Hard => Compound::Medium,
            other => other,
        }
    }
}

/// How one compound behaves.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CompoundParams {
    /// Seconds per lap slower than a fresh soft (dry-track baseline).
    pub pace_offset_s: f64,
    /// Seconds lost per lap of tyre age (linear).
    pub degradation_s_per_lap: f64,
    /// Laps after which a driver with stops left will pit.
    pub life_laps: u32,
}

impl CompoundParams {
    /// What this tyre costs over a fresh soft at `age` laps old.
    pub fn cost_s(&self, age: u32) -> f64 {
        self.pace_offset_s + self.degradation_s_per_lap * f64::from(age)
    }
}

/// Every compound's numbers, as the engine uses them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TyreParams {
    /// Indexed by `Compound as usize`.
    compounds: [CompoundParams; 5],
}

impl Default for TyreParams {
    /// The fixed priors.
    fn default() -> Self {
        Self {
            compounds: Compound::ALL.map(Compound::prior),
        }
    }
}

impl TyreParams {
    pub fn get(&self, compound: Compound) -> &CompoundParams {
        &self.compounds[compound.index()]
    }

    pub fn set(&mut self, compound: Compound, params: CompoundParams) {
        self.compounds[compound.index()] = params;
    }
}

/// One driver's state at the moment the simulation starts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriverState {
    pub driver_number: u32,
    /// Seconds behind the leader (leader is 0.0). Sets the starting order.
    pub gap_to_leader_s: f64,
    /// Lap time on a fresh soft tyre, in seconds.
    pub base_lap_s: f64,
    /// How unsure `base_lap_s` is (one standard deviation, seconds).
    /// 0 treats the estimate as exact.
    #[serde(default)]
    pub base_lap_sd_s: f64,
    pub compound: Compound,
    pub tyre_age_laps: u32,
    pub pit_stops_remaining: u32,
    /// This car's wear on top of the compound's, s/lap (from the tyre fit;
    /// 0 = the compound's own number).
    #[serde(default)]
    pub wear_delta_s_per_lap: f64,
}

impl DriverState {
    /// The numbers for this car on `compound`, its own wear included.
    pub fn tyre(&self, tyres: &TyreParams, compound: Compound) -> CompoundParams {
        let mut tyre = *tyres.get(compound);
        tyre.degradation_s_per_lap =
            (tyre.degradation_s_per_lap + self.wear_delta_s_per_lap).max(0.0);
        tyre
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimConfig {
    pub laps_remaining: u32,
    pub iterations: u32,
    pub seed: u64,
    /// Standard deviation of the random noise added to every lap, in seconds.
    pub lap_noise_sd_s: f64,
    pub pit_loss_s: f64,
    pub dirty_air_window_s: f64,
    pub dirty_air_penalty_s: f64,
    pub overtake_margin_s: f64,
    /// Compound offsets, wear and tyre life.
    #[serde(default)]
    pub tyres: TyreParams,
}

impl Default for SimConfig {
    fn default() -> Self {
        Self {
            laps_remaining: 20,
            iterations: 10_000,
            seed: 0,
            lap_noise_sd_s: 0.3,
            pit_loss_s: 22.0,
            dirty_air_window_s: 1.0,
            dirty_air_penalty_s: 0.3,
            overtake_margin_s: 0.5,
            tyres: TyreParams::default(),
        }
    }
}

/// What a lap-time model sees for one car on one lap. The built-in
/// `TyreModel` reads only the pace and tyre fields; the rest are there for
/// models that use them (an ONNX model; the adversarial tests read the
/// driver number), so they are allowed to go unread.
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub struct CarLap {
    pub driver_number: u32,
    pub base_lap_s: f64,
    pub compound: Compound,
    /// The numbers for `compound` this run is using.
    pub tyre: CompoundParams,
    pub tyre_age_laps: u32,
    /// 1-based lap of the remaining stint being simulated.
    pub lap: u32,
}

/// Predicts a car's clean-air lap time, before noise, dirty air and pit loss.
/// `Sync` because iterations run on several threads at once.
pub trait LapTimeModel: Sync {
    fn lap_time_s(&self, car: &CarLap) -> f64;
}

/// Base pace + compound offset + linear degradation.
pub struct TyreModel;

impl LapTimeModel for TyreModel {
    fn lap_time_s(&self, car: &CarLap) -> f64 {
        car.base_lap_s + car.tyre.cost_s(car.tyre_age_laps)
    }
}

/// How far a model's lap may stray from the tyre model's before the engine
/// stops trusting it: half to double. A real lap, even behind a safety car,
/// stays well inside that.
const MODEL_LAP_BAND: std::ops::RangeInclusive<f64> = 0.5..=2.0;

/// The model's lap time, or the tyre model's when the answer is nonsense:
/// not a finite number, or outside [`MODEL_LAP_BAND`] of the tyre model's
/// lap for the same car. A broken model (an ONNX file giving NaN, infinite,
/// zero or negative times) then races on the tyre model rather than
/// producing a nonsense race.
fn guarded_lap_time_s(model: &dyn LapTimeModel, car: &CarLap) -> f64 {
    let fallback = TyreModel.lap_time_s(car);
    let lap_s = model.lap_time_s(car);
    if lap_s.is_finite() && MODEL_LAP_BAND.contains(&(lap_s / fallback)) {
        lap_s
    } else {
        fallback
    }
}

// --- Outputs -----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DriverOutcome {
    pub driver_number: u32,
    pub win_prob: f64,
    pub podium_prob: f64,
    pub expected_position: f64,
    /// `position_probs[0]` is P1, `[1]` is P2, and so on.
    pub position_probs: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SimResult {
    pub iterations: u32,
    pub laps_simulated: u32,
    /// Sorted by expected finishing position, best first.
    pub drivers: Vec<DriverOutcome>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SimError {
    EmptyGrid,
    NoIterations,
    InvalidDriver {
        driver_number: u32,
        reason: &'static str,
    },
    InvalidConfig(&'static str),
}

impl std::fmt::Display for SimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SimError::EmptyGrid => write!(f, "no drivers to simulate"),
            SimError::NoIterations => write!(f, "iterations must be at least 1"),
            SimError::InvalidDriver {
                driver_number,
                reason,
            } => write!(f, "driver {driver_number}: {reason}"),
            SimError::InvalidConfig(reason) => write!(f, "invalid config: {reason}"),
        }
    }
}

impl std::error::Error for SimError {}

// --- Entry points ------------------------------------------------------------

/// Simulate with the default [`TyreModel`].
pub fn simulate(grid: &[DriverState], config: &SimConfig) -> Result<SimResult, SimError> {
    simulate_with_model(grid, config, &TyreModel)
}

pub fn simulate_with_model(
    grid: &[DriverState],
    config: &SimConfig,
    model: &dyn LapTimeModel,
) -> Result<SimResult, SimError> {
    validate(grid, config)?;
    let n = grid.len();

    // counts[driver * n + position] = how many iterations that driver finished there.
    let counts = (0..config.iterations)
        .into_par_iter()
        .fold(
            || vec![0u64; n * n],
            |mut acc, i| {
                let mut rng = Rng::for_iteration(config.seed, i);
                for (position, driver) in run_race(grid, config, model, &mut rng)
                    .into_iter()
                    .enumerate()
                {
                    acc[driver * n + position] += 1;
                }
                acc
            },
        )
        .reduce(
            || vec![0u64; n * n],
            |mut a, b| {
                a.iter_mut().zip(b).for_each(|(x, y)| *x += y);
                a
            },
        );

    let total = f64::from(config.iterations);
    let mut drivers: Vec<DriverOutcome> = grid
        .iter()
        .enumerate()
        .map(|(d, state)| {
            let row = &counts[d * n..(d + 1) * n];
            let position_probs: Vec<f64> = row.iter().map(|&c| c as f64 / total).collect();
            let expected_position = position_probs
                .iter()
                .enumerate()
                .map(|(p, prob)| (p + 1) as f64 * prob)
                .sum();
            DriverOutcome {
                driver_number: state.driver_number,
                win_prob: position_probs[0],
                podium_prob: position_probs.iter().take(3).sum(),
                expected_position,
                position_probs,
            }
        })
        .collect();
    drivers.sort_by(|a, b| a.expected_position.total_cmp(&b.expected_position));

    Ok(SimResult {
        iterations: config.iterations,
        laps_simulated: config.laps_remaining,
        drivers,
    })
}

fn validate(grid: &[DriverState], config: &SimConfig) -> Result<(), SimError> {
    if grid.is_empty() {
        return Err(SimError::EmptyGrid);
    }
    if config.iterations == 0 {
        return Err(SimError::NoIterations);
    }
    let non_negative = |x: f64| x.is_finite() && x >= 0.0;
    if !non_negative(config.lap_noise_sd_s)
        || !non_negative(config.pit_loss_s)
        || !non_negative(config.dirty_air_window_s)
        || !non_negative(config.dirty_air_penalty_s)
        || !non_negative(config.overtake_margin_s)
    {
        return Err(SimError::InvalidConfig(
            "time values must be finite and non-negative",
        ));
    }
    for d in grid {
        if !(d.base_lap_s.is_finite() && d.base_lap_s > 0.0) {
            return Err(SimError::InvalidDriver {
                driver_number: d.driver_number,
                reason: "base_lap_s must be a positive number",
            });
        }
        if !non_negative(d.base_lap_sd_s) {
            return Err(SimError::InvalidDriver {
                driver_number: d.driver_number,
                reason: "base_lap_sd_s must be finite and non-negative",
            });
        }
        if !non_negative(d.gap_to_leader_s) {
            return Err(SimError::InvalidDriver {
                driver_number: d.driver_number,
                reason: "gap_to_leader_s must be finite and non-negative",
            });
        }
    }
    Ok(())
}

// --- One race ----------------------------------------------------------------

struct Car {
    /// Index into the input grid.
    driver: usize,
    /// Race time so far, relative to the leader at the start.
    time_s: f64,
    /// This iteration's draw of the car's base pace.
    base_lap_s: f64,
    compound: Compound,
    tyre_age_laps: u32,
    stops_left: u32,
}

/// Runs the remaining laps once. Returns grid indices in finishing order.
fn run_race(
    grid: &[DriverState],
    config: &SimConfig,
    model: &dyn LapTimeModel,
    rng: &mut Rng,
) -> Vec<usize> {
    let mut cars: Vec<Car> = grid
        .iter()
        .enumerate()
        .map(|(i, d)| Car {
            driver: i,
            time_s: d.gap_to_leader_s,
            base_lap_s: (d.base_lap_s + rng.normal(d.base_lap_sd_s)).max(1.0),
            compound: d.compound,
            tyre_age_laps: d.tyre_age_laps,
            stops_left: d.pit_stops_remaining,
        })
        .collect();
    sort_by_time(&mut cars);

    for lap in 1..=config.laps_remaining {
        let start_times: Vec<f64> = cars.iter().map(|c| c.time_s).collect();

        // Walk the order front to back, so each car knows where the car
        // ahead ends this lap before deciding whether it can pass.
        for i in 0..cars.len() {
            let car = &mut cars[i];
            let state = &grid[car.driver];
            let mut lap_s = guarded_lap_time_s(
                model,
                &CarLap {
                    driver_number: state.driver_number,
                    base_lap_s: car.base_lap_s,
                    compound: car.compound,
                    tyre: state.tyre(&config.tyres, car.compound),
                    tyre_age_laps: car.tyre_age_laps,
                    lap,
                },
            ) + rng.normal(config.lap_noise_sd_s);

            if car.stops_left > 0 && car.tyre_age_laps >= config.tyres.get(car.compound).life_laps {
                lap_s += config.pit_loss_s;
                car.compound = car.compound.next_stint();
                car.tyre_age_laps = 0;
                car.stops_left -= 1;
            } else {
                car.tyre_age_laps += 1;
            }

            if i > 0 {
                let ahead_end = cars[i - 1].time_s;
                let car = &mut cars[i];
                if start_times[i] - start_times[i - 1] <= config.dirty_air_window_s {
                    lap_s += config.dirty_air_penalty_s;
                }
                let end = car.time_s + lap_s;
                // Quicker than the car ahead, but not by enough to get past:
                // stuck behind it.
                if end < ahead_end && ahead_end - end < config.overtake_margin_s {
                    car.time_s = ahead_end + 0.1;
                } else {
                    car.time_s = end;
                }
            } else {
                cars[i].time_s += lap_s;
            }
        }
        sort_by_time(&mut cars);
    }

    cars.into_iter().map(|c| c.driver).collect()
}

fn sort_by_time(cars: &mut [Car]) {
    // Stable sort: exact ties keep their current order.
    cars.sort_by(|a, b| a.time_s.total_cmp(&b.time_s));
}

// --- RNG ---------------------------------------------------------------------

/// SplitMix64. Tiny, fast, and its output never changes between crate
/// versions, which keeps seeded results reproducible.
struct Rng(u64);

impl Rng {
    fn for_iteration(seed: u64, iteration: u32) -> Self {
        let mut r = Rng(seed ^ u64::from(iteration).wrapping_mul(0xA076_1D64_78BD_642F));
        r.next_u64(); // mix the seed before first use
        r
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in (0, 1]. Never 0, so it is safe to take ln() of.
    fn unit(&mut self) -> f64 {
        ((self.next_u64() >> 11) + 1) as f64 / (1u64 << 53) as f64
    }

    /// Normal(0, sd) via Box-Muller.
    fn normal(&mut self, sd: f64) -> f64 {
        if sd == 0.0 {
            return 0.0;
        }
        let (u1, u2) = (self.unit(), self.unit());
        sd * (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }
}

// --- Tests -------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn driver(number: u32, gap: f64, base: f64) -> DriverState {
        DriverState {
            driver_number: number,
            gap_to_leader_s: gap,
            base_lap_s: base,
            base_lap_sd_s: 0.0,
            compound: Compound::Medium,
            tyre_age_laps: 5,
            pit_stops_remaining: 0,
            wear_delta_s_per_lap: 0.0,
        }
    }

    fn quiet() -> SimConfig {
        // No noise: every iteration is the same race.
        SimConfig {
            iterations: 10,
            lap_noise_sd_s: 0.0,
            ..SimConfig::default()
        }
    }

    fn outcome(result: &SimResult, number: u32) -> &DriverOutcome {
        result
            .drivers
            .iter()
            .find(|d| d.driver_number == number)
            .expect("driver in result")
    }

    fn finishing_order(result: &SimResult) -> Vec<u32> {
        result.drivers.iter().map(|d| d.driver_number).collect()
    }

    // --- Probabilities are well formed ---

    #[test]
    fn each_drivers_position_probabilities_sum_to_one() {
        let grid: Vec<_> = (0..6).map(|i| driver(i, i as f64 * 1.5, 90.0)).collect();
        let result = simulate(
            &grid,
            &SimConfig {
                iterations: 2_000,
                ..SimConfig::default()
            },
        )
        .unwrap();
        for d in &result.drivers {
            let total: f64 = d.position_probs.iter().sum();
            assert!(
                (total - 1.0).abs() < 1e-9,
                "driver {} sums to {total}",
                d.driver_number
            );
        }
    }

    #[test]
    fn each_position_is_filled_exactly_once_per_race() {
        let grid: Vec<_> = (0..6).map(|i| driver(i, i as f64 * 1.5, 90.0)).collect();
        let result = simulate(
            &grid,
            &SimConfig {
                iterations: 2_000,
                ..SimConfig::default()
            },
        )
        .unwrap();
        for p in 0..grid.len() {
            let total: f64 = result.drivers.iter().map(|d| d.position_probs[p]).sum();
            assert!((total - 1.0).abs() < 1e-9, "P{} sums to {total}", p + 1);
        }
        let wins: f64 = result.drivers.iter().map(|d| d.win_prob).sum();
        assert!((wins - 1.0).abs() < 1e-9);
    }

    // --- Reproducibility ---

    #[test]
    fn same_seed_gives_identical_results() {
        let grid: Vec<_> = (0..5).map(|i| driver(i, i as f64, 90.0)).collect();
        let config = SimConfig {
            iterations: 3_000,
            seed: 42,
            ..SimConfig::default()
        };
        assert_eq!(simulate(&grid, &config), simulate(&grid, &config));
    }

    #[test]
    fn different_seeds_give_different_results() {
        let grid: Vec<_> = (0..5).map(|i| driver(i, i as f64 * 0.5, 90.0)).collect();
        let a = simulate(
            &grid,
            &SimConfig {
                iterations: 3_000,
                seed: 1,
                ..SimConfig::default()
            },
        );
        let b = simulate(
            &grid,
            &SimConfig {
                iterations: 3_000,
                seed: 2,
                ..SimConfig::default()
            },
        );
        assert_ne!(a, b);
    }

    // --- Race logic ---

    #[test]
    fn zero_laps_left_keeps_the_current_order() {
        let grid = vec![
            driver(44, 3.0, 90.0),
            driver(1, 0.0, 95.0),
            driver(16, 1.0, 85.0),
        ];
        let config = SimConfig {
            laps_remaining: 0,
            ..SimConfig::default()
        };
        let result = simulate(&grid, &config).unwrap();
        assert_eq!(finishing_order(&result), vec![1, 16, 44]);
        assert_eq!(outcome(&result, 1).win_prob, 1.0);
    }

    #[test]
    fn much_faster_driver_wins_from_third() {
        let grid = vec![
            driver(1, 0.0, 90.0),
            driver(2, 2.0, 90.0),
            driver(3, 4.0, 88.0),
        ];
        let result = simulate(
            &grid,
            &SimConfig {
                iterations: 2_000,
                ..SimConfig::default()
            },
        )
        .unwrap();
        assert!(outcome(&result, 3).win_prob > 0.99);
    }

    #[test]
    fn unsure_pace_spreads_the_outcome() {
        // Same 1 s/lap edge for car 2 both times. Treated as exact, it wins
        // every race; known only to +/-1.5 s, it should not.
        let grid = |sd| {
            let mut g = vec![driver(1, 0.0, 91.0), driver(2, 2.0, 90.0)];
            g.iter_mut().for_each(|d| d.base_lap_sd_s = sd);
            g
        };
        let config = SimConfig {
            iterations: 4_000,
            ..SimConfig::default()
        };
        let sure = simulate(&grid(0.0), &config).unwrap();
        let unsure = simulate(&grid(1.5), &config).unwrap();
        assert!(outcome(&sure, 2).win_prob > 0.99);
        let p = outcome(&unsure, 2).win_prob;
        assert!(p > 0.55 && p < 0.9, "win prob {p}");
    }

    #[test]
    fn negative_pace_sd_is_rejected() {
        let mut grid = vec![driver(1, 0.0, 90.0)];
        grid[0].base_lap_sd_s = -0.1;
        assert!(matches!(
            simulate(&grid, &SimConfig::default()),
            Err(SimError::InvalidDriver { .. })
        ));
    }

    #[test]
    fn identical_cars_without_noise_hold_position() {
        let grid: Vec<_> = (0..4).map(|i| driver(i, i as f64 * 0.8, 90.0)).collect();
        let result = simulate(&grid, &quiet()).unwrap();
        assert_eq!(finishing_order(&result), vec![0, 1, 2, 3]);
    }

    #[test]
    fn dirty_air_penalty_cancels_a_small_pace_advantage() {
        // 0.2 s/lap quicker, but loses 0.3 s/lap in dirty air. No overtake
        // margin, so only the penalty can be holding it back.
        let grid = vec![driver(1, 0.0, 90.0), driver(2, 0.6, 89.8)];
        let config = SimConfig {
            overtake_margin_s: 0.0,
            ..quiet()
        };
        let result = simulate(&grid, &config).unwrap();
        assert_eq!(finishing_order(&result), vec![1, 2]);
    }

    #[test]
    fn faster_car_stays_behind_without_the_overtake_margin() {
        // 0.6 s/lap quicker, still 0.3 s/lap quicker after dirty air: it
        // catches the car ahead but is never 0.5 s quicker in one lap.
        let grid = vec![driver(1, 0.0, 90.0), driver(2, 0.6, 89.4)];
        let result = simulate(&grid, &quiet()).unwrap();
        assert_eq!(finishing_order(&result), vec![1, 2]);
    }

    #[test]
    fn same_car_gets_past_with_no_overtake_margin() {
        let grid = vec![driver(1, 0.0, 90.0), driver(2, 0.6, 89.4)];
        let config = SimConfig {
            overtake_margin_s: 0.0,
            ..quiet()
        };
        let result = simulate(&grid, &config).unwrap();
        assert_eq!(finishing_order(&result), vec![2, 1]);
    }

    #[test]
    fn same_pace_advantage_wins_without_dirty_air() {
        let grid = vec![driver(1, 0.0, 90.0), driver(2, 0.6, 89.8)];
        let config = SimConfig {
            dirty_air_penalty_s: 0.0,
            overtake_margin_s: 0.0,
            ..quiet()
        };
        let result = simulate(&grid, &config).unwrap();
        assert_eq!(finishing_order(&result), vec![2, 1]);
    }

    #[test]
    fn worn_tyres_force_a_stop_that_costs_the_lead() {
        // Driver 1 leads by 10 s but is past the medium's life with a stop to make.
        let mut leader = driver(1, 0.0, 90.0);
        leader.tyre_age_laps = Compound::Medium.prior().life_laps;
        leader.pit_stops_remaining = 1;
        let grid = vec![leader, driver(2, 10.0, 90.0)];
        let config = SimConfig {
            laps_remaining: 5,
            ..quiet()
        };
        let result = simulate(&grid, &config).unwrap();
        assert_eq!(finishing_order(&result), vec![2, 1]);
    }

    #[test]
    fn no_stops_left_means_no_pit_loss() {
        let mut leader = driver(1, 0.0, 90.0);
        leader.tyre_age_laps = Compound::Medium.prior().life_laps;
        let grid = vec![leader, driver(2, 10.0, 90.0)];
        let config = SimConfig {
            laps_remaining: 5,
            ..quiet()
        };
        let result = simulate(&grid, &config).unwrap();
        // Old tyres cost ~1.4 s/lap here: not enough to lose 10 s in 5 laps.
        assert_eq!(finishing_order(&result), vec![1, 2]);
    }

    #[test]
    fn soft_tyre_fades_and_the_hard_runner_catches_up() {
        // Fresh soft leads by 5 s over a fresh hard, same base pace, no stops.
        // The soft is 0.8 s/lap quicker at first but loses 0.05 s/lap more per
        // lap of age, so the hard comes back after ~38 laps.
        let mut soft = driver(1, 0.0, 90.0);
        soft.compound = Compound::Soft;
        soft.tyre_age_laps = 0;
        let mut hard = driver(2, 5.0, 90.0);
        hard.compound = Compound::Hard;
        hard.tyre_age_laps = 0;
        let grid = vec![soft, hard];

        let short = simulate(
            &grid,
            &SimConfig {
                laps_remaining: 10,
                ..quiet()
            },
        )
        .unwrap();
        assert_eq!(finishing_order(&short), vec![1, 2]);
        let long = simulate(
            &grid,
            &SimConfig {
                laps_remaining: 50,
                ..quiet()
            },
        )
        .unwrap();
        assert_eq!(finishing_order(&long), vec![2, 1]);
    }

    // --- Tyre model ---

    #[test]
    fn older_tyres_are_slower() {
        let lap = |age| {
            TyreModel.lap_time_s(&CarLap {
                driver_number: 1,
                base_lap_s: 90.0,
                compound: Compound::Soft,
                tyre: Compound::Soft.prior(),
                tyre_age_laps: age,
                lap: 1,
            })
        };
        assert!(lap(10) > lap(0));
    }

    #[test]
    fn harder_compound_starts_slower_but_degrades_less() {
        let (hard, soft) = (Compound::Hard.prior(), Compound::Soft.prior());
        assert!(hard.pace_offset_s > soft.pace_offset_s);
        assert!(hard.degradation_s_per_lap < soft.degradation_s_per_lap);
    }

    #[test]
    fn custom_lap_time_model_is_used() {
        // Driver 2's base pace says slower, but this model makes them 3 s/lap quicker.
        struct Favour2;
        impl LapTimeModel for Favour2 {
            fn lap_time_s(&self, car: &CarLap) -> f64 {
                if car.driver_number == 2 { 87.0 } else { 90.0 }
            }
        }
        let grid = vec![driver(1, 0.0, 90.0), driver(2, 5.0, 95.0)];
        let result = simulate_with_model(&grid, &quiet(), &Favour2).unwrap();
        assert_eq!(finishing_order(&result), vec![2, 1]);
    }

    #[test]
    fn nonsense_model_laps_fall_back_to_the_tyre_model() {
        // Driver 2 starts 5 s back on slower pace; a model that "makes them
        // quicker" with garbage must not change the result.
        struct Garbage(f64);
        impl LapTimeModel for Garbage {
            fn lap_time_s(&self, car: &CarLap) -> f64 {
                if car.driver_number == 2 { self.0 } else { 90.0 }
            }
        }
        let grid = vec![driver(1, 0.0, 90.0), driver(2, 5.0, 95.0)];
        let tyre_only = simulate(&grid, &quiet()).unwrap();
        for bad in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            0.0,
            -90.0,
            1.0,
            1e9,
        ] {
            let result = simulate_with_model(&grid, &quiet(), &Garbage(bad)).unwrap();
            assert_eq!(
                finishing_order(&result),
                finishing_order(&tyre_only),
                "lap {bad}"
            );
        }
    }

    #[test]
    fn plausible_model_laps_are_kept() {
        let car = CarLap {
            driver_number: 1,
            base_lap_s: 90.0,
            compound: Compound::Medium,
            tyre: Compound::Medium.prior(),
            tyre_age_laps: 5,
            lap: 1,
        };
        struct Fixed(f64);
        impl LapTimeModel for Fixed {
            fn lap_time_s(&self, _: &CarLap) -> f64 {
                self.0
            }
        }
        assert_eq!(guarded_lap_time_s(&Fixed(130.0), &car), 130.0);
        assert_eq!(
            guarded_lap_time_s(&Fixed(f64::NAN), &car),
            TyreModel.lap_time_s(&car)
        );
    }

    // --- Validation ---

    #[test]
    fn rejects_empty_grid_and_zero_iterations() {
        assert_eq!(
            simulate(&[], &SimConfig::default()),
            Err(SimError::EmptyGrid)
        );
        let grid = vec![driver(1, 0.0, 90.0)];
        let config = SimConfig {
            iterations: 0,
            ..SimConfig::default()
        };
        assert_eq!(simulate(&grid, &config), Err(SimError::NoIterations));
    }

    #[test]
    fn rejects_nonsense_driver_data() {
        let grid = vec![driver(7, 0.0, f64::NAN)];
        assert!(matches!(
            simulate(&grid, &SimConfig::default()),
            Err(SimError::InvalidDriver {
                driver_number: 7,
                ..
            })
        ));
        let grid = vec![driver(8, -1.0, 90.0)];
        assert!(matches!(
            simulate(&grid, &SimConfig::default()),
            Err(SimError::InvalidDriver {
                driver_number: 8,
                ..
            })
        ));
    }

    #[test]
    fn rejects_negative_noise() {
        let grid = vec![driver(1, 0.0, 90.0)];
        let config = SimConfig {
            lap_noise_sd_s: -0.1,
            ..SimConfig::default()
        };
        assert!(matches!(
            simulate(&grid, &config),
            Err(SimError::InvalidConfig(_))
        ));
    }

    // --- Manual behaviour check ---

    /// Not a pass/fail test: prints the odds for a realistic grid so a person
    /// can sanity-check the model. Run with:
    /// `SQLX_OFFLINE=true cargo test demo_race -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn demo_race() {
        // (number, gap s, base lap s, compound, tyre age, stops left)
        let rows = [
            (1, 0.0, 80.00, Compound::Medium, 22, 1),
            (4, 1.8, 79.90, Compound::Hard, 8, 0),
            (16, 4.5, 79.95, Compound::Medium, 20, 1),
            (44, 6.1, 80.05, Compound::Hard, 10, 0),
            (81, 9.0, 79.85, Compound::Soft, 12, 1),
            (63, 11.2, 80.20, Compound::Hard, 9, 0),
            (55, 14.0, 80.30, Compound::Medium, 15, 1),
            (14, 18.5, 80.60, Compound::Hard, 11, 0),
            (10, 20.0, 80.55, Compound::Medium, 25, 1),
            (22, 23.4, 80.70, Compound::Hard, 7, 0),
        ];
        let grid: Vec<DriverState> = rows
            .iter()
            .map(|&(n, gap, base, compound, age, stops)| DriverState {
                driver_number: n,
                gap_to_leader_s: gap,
                base_lap_s: base,
                base_lap_sd_s: 0.0,
                compound,
                tyre_age_laps: age,
                pit_stops_remaining: stops,
                wear_delta_s_per_lap: 0.0,
            })
            .collect();
        let config = SimConfig {
            laps_remaining: 30,
            iterations: 10_000,
            seed: 2026,
            ..SimConfig::default()
        };

        let start = std::time::Instant::now();
        let result = simulate(&grid, &config).unwrap();
        println!(
            "\n{} iterations x {} laps in {:?} (debug build)\n",
            result.iterations,
            result.laps_simulated,
            start.elapsed()
        );
        println!(
            "{:>4} {:>6} {:>7} {:>7} {:>7}",
            "car", "start", "win", "podium", "E[pos]"
        );
        for d in &result.drivers {
            let start_pos = rows.iter().position(|r| r.0 == d.driver_number).unwrap() + 1;
            println!(
                "{:>4} {:>6} {:>6.1}% {:>6.1}% {:>7.2}",
                d.driver_number,
                format!("P{start_pos}"),
                d.win_prob * 100.0,
                d.podium_prob * 100.0,
                d.expected_position
            );
        }
    }
}
