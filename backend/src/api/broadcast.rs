//! Prediction broadcast loop.
//!
//! Wakes on a timer, takes a snapshot of the live grid out of `RaceStore`,
//! runs the Monte Carlo simulation over it, and publishes the result to
//! every connected browser through a broadcast channel.
//!
//! This is the "race state -> simulation -> clients" path from the
//! architecture diagram. It lives in `api/` rather than `simulation/`
//! because it is the WebSocket server driving the engine, not part of the
//! engine itself.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::sync::broadcast;

use crate::race_state::state::RaceState;
use crate::race_state::store::RaceStore;
use crate::simulation::monte_carlo::{Compound, DriverState, SimConfig, SimResult, simulate};

/// How often predictions are recomputed. The delivery objective is 2s from
/// race state change to the browser, so the recompute interval has to sit
/// inside that budget alongside the simulation itself.
const TICK: Duration = Duration::from_secs(2);

/// Frontend-facing message. Mirrors the ingest envelope in DATA_CONTRACT.md:
/// a version, a tagged type, and a payload. Timestamps are integer
/// milliseconds for the same reason the ingest contract uses them — no
/// float seconds anywhere on the wire.
#[derive(Serialize)]
struct PredictionMessage<'a> {
    v: u32,

    #[serde(rename = "type")]
    message_type: &'static str,

    sent_at_ms: u64,

    payload: &'a SimResult,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn parse_compound(name: Option<&str>) -> Compound {
    match name.map(str::to_ascii_uppercase).as_deref() {
        Some("SOFT") => Compound::Soft,
        Some("MEDIUM") => Compound::Medium,
        Some("HARD") => Compound::Hard,
        Some("INTERMEDIATE") => Compound::Intermediate,
        Some("WET") => Compound::Wet,
        _ => Compound::Medium,
    }
}

/// PLACEHOLDER — Alex owns this conversion in Sprint 5.
///
/// `RaceState` is what the timing feed gives us; `DriverState` is what the
/// simulation needs, and three of its fields have no direct source:
///
/// - `base_lap_s` is meant to be clean-air pace on a fresh soft. We hand it
///   the last lap time, which includes traffic, tyre wear and fuel load.
/// - `pit_stops_remaining` is not in the timing feed at all. Hardcoded to 1.
/// - `SimConfig::laps_remaining` likewise. Left at the default 20.
///
/// The pipeline below is correct regardless of what this function returns;
/// the numbers it produces are not race-accurate until Alex replaces it.
fn to_grid(states: &[RaceState]) -> Vec<DriverState> {
    states
        .iter()
        .map(|state| DriverState {
            driver_number: state.driver_number,
            gap_to_leader_s: state.gap_to_leader_ms.unwrap_or(0) as f64 / 1000.0,
            base_lap_s: state
                .lap_time_ms
                .map(|ms| ms as f64 / 1000.0)
                .unwrap_or(90.0),
            compound: parse_compound(state.compound.as_deref()),
            tyre_age_laps: state.tyre_age_laps.unwrap_or(0),
            pit_stops_remaining: 1,
        })
        .collect()
}

/// Starts the loop on its own task and returns immediately.
pub fn spawn(store: Arc<RaceStore>, predictions: broadcast::Sender<String>) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(TICK);

        loop {
            ticker.tick().await;

            let grid = to_grid(&store.snapshot());

            // Nothing has arrived from ingestion yet, or every driver was
            // rejected by validation. Either way there is nothing to predict.
            if grid.is_empty() {
                continue;
            }

            let config = SimConfig::default();
            let started = Instant::now();

            // simulate() runs 10,000 iterations across rayon's thread pool.
            // Calling it directly here would block a tokio worker thread for
            // the whole run, stalling every other connection the runtime is
            // driving — including ingestion. spawn_blocking moves it onto a
            // pool meant for exactly this.
            let result = match tokio::task::spawn_blocking(move || simulate(&grid, &config)).await {
                Ok(Ok(result)) => result,

                // The grid was malformed. Log and wait for the next tick
                // rather than killing the loop; the next timing update may
                // well fix it.
                Ok(Err(error)) => {
                    eprintln!("Simulation rejected the grid: {error}");
                    continue;
                }

                // The blocking task panicked. The loop survives it, which is
                // the whole point of isolating the simulation here.
                Err(error) => {
                    eprintln!("Simulation task failed: {error}");
                    continue;
                }
            };

            let duration_ms = started.elapsed().as_millis();

            let message = PredictionMessage {
                v: 1,
                message_type: "prediction_update",
                sent_at_ms: now_ms(),
                payload: &result,
            };

            let json = match serde_json::to_string(&message) {
                Ok(json) => json,
                Err(error) => {
                    eprintln!("Failed to serialize prediction: {error}");
                    continue;
                }
            };

            println!(
                "Prediction run: {} drivers, {} iterations, {duration_ms} ms",
                result.drivers.len(),
                result.iterations
            );

            // An error here only means no browser is currently connected,
            // which is normal and not worth logging.
            let _ = predictions.send(json);
        }
    });
}
