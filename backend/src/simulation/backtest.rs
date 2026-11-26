//! Backtest: play whole races through the live race and the runner, and
//! score the predictions against what actually happened.
//!
//! Not run by `cargo test` (it needs race files and takes a while):
//!
//! ```text
//! # Once per capture (ingestion/src/Ingestion):
//! python replay.py export <capture>.jsonl <race>.msgs.jsonl --no-positions
//! # Then, in backend/:
//! BACKTEST_FILES=a.msgs.jsonl,b.msgs.jsonl \
//!     cargo test --release backtest -- --ignored --nocapture
//! ```
//!
//! For every race session in each file, the race is played message by
//! message. Every `BACKTEST_EVERY` laps of the leader, a copy of the
//! runner's inputs is taken, and once the race is over each copy is run
//! twice: with the fixed priors (TYRE_FIT off) and with the tyre fit. Each
//! is scored against the final running order:
//!
//! - **log loss**: mean -ln P(the place the car actually finished), over
//!   every car and checkpoint. Lower is better; it punishes confident
//!   wrong calls hardest.
//! - **place error**: mean |expected place - actual place|.
//! - **pit-lap error**: for cars the grid builder expects to stop again
//!   (tyre age reaching `life_laps`), and that did stop again, how far the
//!   expected lap was from the real one. Plus how many expected stops
//!   never happened.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::time::Duration;

use super::grid::build_grid;
use super::monte_carlo::SimConfig;
use super::runner::{RunInputs, RunnerSettings, run_once};
use super::tyre_fit;
use crate::race_state::feed::{Applied, Feed};
use crate::race_state::live::LiveRace;

/// Least probability scored, so one impossible call can't make the mean
/// infinite.
const MIN_PROB: f64 = 1e-4;

#[derive(Debug, Default, Clone)]
struct Score {
    log_loss: f64,
    place_error: f64,
    cars: usize,
    winner_log_loss: f64,
    checkpoints: usize,
    pit_error: f64,
    pits_scored: usize,
    pits_missed: usize,
}

impl Score {
    fn add(&mut self, other: &Score) {
        self.log_loss += other.log_loss;
        self.place_error += other.place_error;
        self.cars += other.cars;
        self.winner_log_loss += other.winner_log_loss;
        self.checkpoints += other.checkpoints;
        self.pit_error += other.pit_error;
        self.pits_scored += other.pits_scored;
        self.pits_missed += other.pits_missed;
    }

    fn line(&self) -> String {
        let per = |x: f64, n: usize| if n == 0 { f64::NAN } else { x / n as f64 };
        format!(
            "log loss {:.3}  place error {:.2}  winner log loss {:.3}  pit-lap error {:.1} laps ({} stops, {} expected stops never made)",
            per(self.log_loss, self.cars),
            per(self.place_error, self.cars),
            per(self.winner_log_loss, self.checkpoints),
            per(self.pit_error, self.pits_scored),
            self.pits_scored,
            self.pits_missed,
        )
    }
}

/// One race: the inputs at each checkpoint, and the race at the flag.
struct Race {
    name: String,
    checkpoints: Vec<RunInputs>,
    finish: LiveRace,
}

fn play(path: &str, every: u32) -> Vec<Race> {
    let file = std::fs::File::open(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut feed = Feed::default();
    let mut races = Vec::new();
    let mut current: Option<Race> = None;
    let mut last_checkpoint = 0;
    let mut rejected = 0;

    let finish = |current: &mut Option<Race>, live: &LiveRace, races: &mut Vec<Race>| {
        if let Some(mut race) = current.take() {
            race.finish = live.clone();
            if !race.checkpoints.is_empty() {
                races.push(race);
            }
        }
    };

    for line in BufReader::new(file).lines() {
        let line = line.unwrap();
        // A new session clears the live race, so keep the old one first.
        let before = line.contains("session_start").then(|| feed.live.clone());
        match feed.apply_line(&line) {
            Ok(Applied::Session { new: true }) => {
                if let Some(before) = &before {
                    finish(&mut current, before, &mut races);
                }
                let meta = feed.live.session.clone().unwrap();
                if meta.session_type == "R" {
                    current = Some(Race {
                        name: format!("{} {}", meta.season, meta.event_name),
                        checkpoints: Vec::new(),
                        finish: LiveRace::default(),
                    });
                    last_checkpoint = 0;
                }
            }
            Ok(_) => {}
            Err(_) => rejected += 1,
        }
        if let Some(race) = &mut current {
            let lap = feed.live.leader_laps();
            let total = feed.live.session.as_ref().and_then(|s| s.total_laps);
            if let Some(total) = total
                && lap >= 3
                && lap < total
                && lap >= last_checkpoint + every
            {
                last_checkpoint = lap;
                race.checkpoints.push(RunInputs::from_live(&feed.live));
            }
        }
    }
    finish(&mut current, &feed.live, &mut races);
    if rejected > 0 {
        println!("{path}: {rejected} messages rejected (as the ingest handler would)");
    }
    races
}

/// Final running order: driver -> place (1-based), by position.
fn result(finish: &LiveRace) -> BTreeMap<u32, u32> {
    let mut order: Vec<(u32, u32)> = finish
        .drivers
        .iter()
        .filter_map(|(&n, d)| Some((d.position?, n)))
        .collect();
    order.sort_unstable();
    order
        .into_iter()
        .enumerate()
        .map(|(i, (_, n))| (n, i as u32 + 1))
        .collect()
}

fn score(race: &Race, settings: &RunnerSettings) -> Score {
    let actual = result(&race.finish);
    let mut s = Score::default();
    for inputs in &race.checkpoints {
        let Ok(record) = run_once(inputs.clone(), settings) else {
            continue;
        };
        // Places among the cars that were simulated.
        let mut simulated: Vec<(u32, u32)> = record
            .predictions
            .iter()
            .filter_map(|p| Some((*actual.get(&p.driver_number)?, p.driver_number)))
            .collect();
        simulated.sort_unstable();
        let place: BTreeMap<u32, usize> = simulated
            .iter()
            .enumerate()
            .map(|(i, &(_, n))| (n, i))
            .collect();
        for p in &record.predictions {
            let Some(&at) = place.get(&p.driver_number) else {
                continue;
            };
            let prob = p.position_probs.get(at).copied().unwrap_or(0.0);
            s.log_loss -= prob.max(MIN_PROB).ln();
            s.place_error += (p.expected_position - (at + 1) as f64).abs();
            s.cars += 1;
            if at == 0 {
                s.winner_log_loss -= p.win_prob.max(MIN_PROB).ln();
            }
        }
        s.checkpoints += 1;
        if std::env::var("BACKTEST_VERBOSE").is_ok() {
            let n = record.predictions.len().max(1) as f64;
            let ll: f64 = record
                .predictions
                .iter()
                .filter_map(|p| {
                    let at = *place.get(&p.driver_number)?;
                    Some(
                        -p.position_probs
                            .get(at)
                            .copied()
                            .unwrap_or(0.0)
                            .max(MIN_PROB)
                            .ln(),
                    )
                })
                .sum();
            println!("    lap {:>2}: log loss {:.3}", inputs.leader_laps, ll / n);
            if let Some(f) = &record.tyre_fit {
                let c: Vec<String> = f
                    .compounds
                    .iter()
                    .map(|c| {
                        format!(
                            "{:?} off {:+.2} wear {:.3} life {} n{}",
                            c.compound,
                            c.params.pace_offset_s,
                            c.params.degradation_s_per_lap,
                            c.params.life_laps,
                            c.laps
                        )
                    })
                    .collect();
                let dw: Vec<String> = f
                    .driver_wear_s_per_lap
                    .values()
                    .map(|w| format!("{w:+.3}"))
                    .collect();
                println!(
                    "      {} | fuel {:.3} dirty {:.2} margin {:.2} | dw {}",
                    c.join("; "),
                    f.fuel_s_per_lap,
                    f.dirty_air_penalty_s,
                    f.overtake_margin_s,
                    dw.join(" ")
                );
            }
        }

        // Expected next stops, from the same grid the run used.
        let fit = settings
            .fit_tyres
            .then(|| tyre_fit::fit(&inputs.laps, &SimConfig::default()));
        let tyres = fit
            .as_ref()
            .map_or_else(SimConfig::default, |f| f.apply(&SimConfig::default()))
            .tyres;
        let mut drivers = inputs.drivers.clone();
        if let Some(fit) = &fit {
            for d in &mut drivers {
                d.wear_delta_s_per_lap = fit.driver_wear(d.driver_number);
            }
        }
        let Ok(plan) = build_grid(&drivers, inputs.total_laps, inputs.leader_laps, &tyres) else {
            continue;
        };
        for car in plan.grid.iter().filter(|c| c.pit_stops_remaining > 0) {
            let Some(lap_now) = drivers
                .iter()
                .find(|d| d.driver_number == car.driver_number)
                .and_then(|d| d.lap_number)
            else {
                continue;
            };
            let life = tyres.get(car.compound).life_laps;
            let expected = lap_now + life.saturating_sub(car.tyre_age_laps) + 1;
            let next_stop = race.finish.drivers.get(&car.driver_number).and_then(|d| {
                d.lap_history
                    .iter()
                    .find(|r| r.lap > lap_now && r.pit)
                    .map(|r| r.lap)
            });
            match next_stop {
                Some(lap) => {
                    s.pit_error += f64::from(expected.abs_diff(lap));
                    s.pits_scored += 1;
                }
                None => s.pits_missed += 1,
            }
        }
    }
    s
}

#[test]
#[ignore = "needs BACKTEST_FILES; see the module docs"]
fn backtest() {
    let files = std::env::var("BACKTEST_FILES").expect("set BACKTEST_FILES");
    let every: u32 = std::env::var("BACKTEST_EVERY")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2);
    let iterations: u32 = std::env::var("BACKTEST_ITERATIONS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(4_000);
    let settings = |fit_tyres| RunnerSettings {
        iterations,
        min_interval: Duration::ZERO,
        board_interval: Duration::ZERO,
        output_path: None,
        focus_driver: None,
        fit_tyres,
    };

    let (mut all_priors, mut all_fit) = (Score::default(), Score::default());
    for path in files.split(',').filter(|p| !p.is_empty()) {
        for race in play(path, every) {
            let priors = score(&race, &settings(false));
            let fitted = score(&race, &settings(true));
            println!(
                "\n{} ({} checkpoints, {} cars at the flag)",
                race.name,
                race.checkpoints.len(),
                result(&race.finish).len()
            );
            println!("  priors: {}", priors.line());
            println!("  fitted: {}", fitted.line());
            if let Some(last) = race.checkpoints.last() {
                let fit = tyre_fit::fit(&last.laps, &SimConfig::default());
                for c in &fit.compounds {
                    println!(
                        "    {:?}: offset {:+.2} s, wear {:.3} ± {:.3} s/lap, life {} laps (cliff {:?}, {} stints), {} laps",
                        c.compound,
                        c.params.pace_offset_s,
                        c.params.degradation_s_per_lap,
                        c.wear_sd_s,
                        c.params.life_laps,
                        c.cliff_age,
                        c.stints,
                        c.laps
                    );
                }
                println!(
                    "    fuel {:.3} s/lap, dirty air {:.2} s, overtake margin {:.2} s ({} passes in {} close laps), noise {:.2} s, {} clean laps",
                    fit.fuel_s_per_lap,
                    fit.dirty_air_penalty_s,
                    fit.overtake_margin_s,
                    fit.passes,
                    fit.dirty_air_laps,
                    fit.noise_sd_s,
                    fit.clean_laps
                );
            }
            all_priors.add(&priors);
            all_fit.add(&fitted);
        }
    }
    println!("\nAll races");
    println!("  priors: {}", all_priors.line());
    println!("  fitted: {}", all_fit.line());
}
