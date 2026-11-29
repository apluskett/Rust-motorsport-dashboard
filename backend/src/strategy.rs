//! Strategy comparison for the focus driver.
//!
//! The runner simulates the race as it stands. This runs the same grid
//! several more times, once per candidate strategy for our car, so the
//! dashboard can show what each choice is worth.
//!
//! Lives outside `simulation/` on purpose: it consumes that engine rather
//! than being part of it.
//!
//! ## What the engine can and cannot express
//!
//! `monte_carlo` pits a car automatically once its tyre passes `life_laps`,
//! if it has stops left. There is no "pit on lap N" input, so an undercut
//! cannot be modelled directly. Each candidate below is encoded by editing
//! our car's `DriverState` before the run:
//!
//! - **Stay out** — no stops remaining.
//! - **Pit now** — fresh compound, zero tyre age, `pit_loss_s` added to the
//!   gap to stand for the track position lost, and no stops left after it.
//! - **Pit when tyres are done** — left alone; the engine's own call.
//!
//! Adding an optional `pit_lap` to `DriverState` would let us compare real
//! undercut windows, which is what the offensive panel actually wants.

use serde::Serialize;

use crate::simulation::monte_carlo::{Compound, DriverState, SimConfig, simulate};

/// One strategy's simulated outcome. Field names match the
/// `strategy_options` columns so a row maps straight across.
#[derive(Debug, Clone, Serialize)]
pub struct StrategyOption {
    pub label: String,
    /// Always `None` until the engine accepts a pit lap; kept so the
    /// database column has somewhere to come from.
    pub pit_lap: Option<u32>,
    pub compound: Option<String>,
    pub expected_position: f64,
    pub win_probability: f64,
}

/// What a candidate does to our car before the race is simulated.
#[derive(Debug, Clone, Copy)]
enum Change {
    /// Run the current tyres to the end.
    StayOut,
    /// Stop immediately for the given compound.
    PitNow(Compound),
    /// Leave it to the engine's own pit logic.
    EngineChoice,
}

struct Candidate {
    label: &'static str,
    change: Change,
}

const CANDIDATES: [Candidate; 4] = [
    Candidate {
        label: "Stay out",
        change: Change::StayOut,
    },
    Candidate {
        label: "Pit now, hard",
        change: Change::PitNow(Compound::Hard),
    },
    Candidate {
        label: "Pit now, medium",
        change: Change::PitNow(Compound::Medium),
    },
    Candidate {
        label: "Pit when tyres are done",
        change: Change::EngineChoice,
    },
];

fn compound_name(compound: Compound) -> &'static str {
    match compound {
        Compound::Soft => "SOFT",
        Compound::Medium => "MEDIUM",
        Compound::Hard => "HARD",
        Compound::Intermediate => "INTERMEDIATE",
        Compound::Wet => "WET",
    }
}

/// Copies the grid with our car's strategy changed. Every other car is
/// left exactly as it was, so the only difference between runs is ours.
fn apply(grid: &[DriverState], focus: u32, change: Change, pit_loss_s: f64) -> Vec<DriverState> {
    let mut grid = grid.to_vec();

    if let Some(car) = grid.iter_mut().find(|car| car.driver_number == focus) {
        match change {
            Change::StayOut => {
                car.pit_stops_remaining = 0;
            }

            Change::PitNow(compound) => {
                car.compound = compound;
                car.tyre_age_laps = 0;
                // Stopping costs track position now, not later.
                car.gap_to_leader_s += pit_loss_s;
                car.pit_stops_remaining = 0;
            }

            Change::EngineChoice => {}
        }
    }

    grid
}

fn is_dry(compound: Compound) -> bool {
    matches!(compound, Compound::Soft | Compound::Medium | Compound::Hard)
}

/// Whether a candidate is worth simulating for this car.
///
/// - A car that hasn't stopped yet in a dry race must still use a second
///   dry compound, so staying out, or pitting for the compound it is
///   already on, would end in a disqualification.
/// - A car with no stops left would run exactly the same race whether it
///   "stays out" or leaves it to the engine, so the duplicate is dropped
///   rather than shown as a 0.0-place gain.
fn allowed(car: &DriverState, change: Change, stops_made: u32) -> bool {
    let owes_stop = stops_made == 0 && is_dry(car.compound);
    match change {
        Change::StayOut => !owes_stop && car.pit_stops_remaining > 0,
        Change::PitNow(compound) => !(owes_stop && compound == car.compound),
        Change::EngineChoice => true,
    }
}

/// Simulates every candidate strategy for `focus` and reports how each one
/// turns out. Sorted by expected finishing position, best first — the same
/// convention the runner uses for its predictions. `stops_made` is how
/// many times the car has already pitted this race.
pub fn compare(
    grid: &[DriverState],
    config: &SimConfig,
    focus: u32,
    stops_made: u32,
) -> Result<Vec<StrategyOption>, String> {
    let Some(car) = grid.iter().find(|car| car.driver_number == focus) else {
        return Err(format!("driver {focus} is not in the grid"));
    };

    let mut options = Vec::with_capacity(CANDIDATES.len());

    for candidate in CANDIDATES
        .iter()
        .filter(|c| allowed(car, c.change, stops_made))
    {
        let adjusted = apply(grid, focus, candidate.change, config.pit_loss_s);

        let result =
            simulate(&adjusted, config).map_err(|error| format!("{}: {error}", candidate.label))?;

        let outcome = result
            .drivers
            .iter()
            .find(|driver| driver.driver_number == focus)
            .ok_or_else(|| format!("{}: driver {focus} missing from result", candidate.label))?;

        options.push(StrategyOption {
            label: candidate.label.to_string(),
            pit_lap: None,
            compound: match candidate.change {
                Change::PitNow(compound) => Some(compound_name(compound).to_string()),
                _ => None,
            },
            expected_position: outcome.expected_position,
            win_probability: outcome.win_prob,
        });
    }

    // total_cmp, not partial_cmp: NaN-safe without a fallback arm, and
    // what the rest of the simulator uses.
    options.sort_by(|a, b| a.expected_position.total_cmp(&b.expected_position));

    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn car(driver_number: u32, gap_to_leader_s: f64, base_lap_s: f64) -> DriverState {
        DriverState {
            driver_number,
            gap_to_leader_s,
            base_lap_s,
            base_lap_sd_s: 0.0,
            compound: Compound::Medium,
            tyre_age_laps: 20,
            pit_stops_remaining: 1,
            wear_delta_s_per_lap: 0.0,
        }
    }

    fn grid() -> Vec<DriverState> {
        vec![car(1, 0.0, 90.0), car(44, 2.0, 90.1), car(16, 4.0, 90.2)]
    }

    fn config() -> SimConfig {
        SimConfig {
            iterations: 200,
            lap_noise_sd_s: 0.0,
            ..SimConfig::default()
        }
    }

    #[test]
    fn every_candidate_gets_an_option() {
        let options = compare(&grid(), &config(), 44, 1).expect("compare succeeds");
        assert_eq!(options.len(), CANDIDATES.len());
    }

    #[test]
    fn a_car_that_owes_its_stop_is_never_told_to_stay_out() {
        // On mediums, no stop made: staying out or pitting for mediums
        // again would break the two-compound rule.
        let options = compare(&grid(), &config(), 44, 0).expect("compare succeeds");
        let labels: Vec<_> = options.iter().map(|o| o.label.as_str()).collect();

        assert!(!labels.contains(&"Stay out"));
        assert!(!labels.contains(&"Pit now, medium"));
        assert!(labels.contains(&"Pit now, hard"));
    }

    #[test]
    fn no_duplicate_stay_out_when_no_stops_are_left() {
        let mut grid = grid();
        grid[1].pit_stops_remaining = 0;
        let options = compare(&grid, &config(), 44, 1).expect("compare succeeds");

        assert!(options.iter().all(|o| o.label != "Stay out"));
    }

    #[test]
    fn options_are_sorted_best_first() {
        let options = compare(&grid(), &config(), 44, 1).expect("compare succeeds");

        for pair in options.windows(2) {
            assert!(pair[0].expected_position <= pair[1].expected_position);
        }
    }

    #[test]
    fn a_driver_outside_the_grid_is_an_error() {
        assert!(compare(&grid(), &config(), 99, 1).is_err());
    }

    #[test]
    fn pitting_now_costs_track_position_immediately() {
        let adjusted = apply(&grid(), 44, Change::PitNow(Compound::Hard), 22.0);
        let car = adjusted
            .iter()
            .find(|car| car.driver_number == 44)
            .expect("focus car still present");

        assert_eq!(car.compound, Compound::Hard);
        assert_eq!(car.tyre_age_laps, 0);
        assert_eq!(car.gap_to_leader_s, 24.0);
    }

    #[test]
    fn only_the_focus_car_changes() {
        let before = grid();
        let after = apply(&before, 44, Change::PitNow(Compound::Hard), 22.0);

        for (old, new) in before.iter().zip(&after) {
            if old.driver_number == 44 {
                continue;
            }
            assert_eq!(old.gap_to_leader_s, new.gap_to_leader_s);
            assert_eq!(old.tyre_age_laps, new.tyre_age_laps);
        }
    }
}
