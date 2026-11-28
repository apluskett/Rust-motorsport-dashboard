//! Malformed and adversarial prediction models through the real loader
//! and engine: the model half of the Epoch 3 fault-injection harness
//! (`testing/`; the data-stream half runs against a live backend).
//!
//! Not run by `cargo test` (it needs the generated models):
//!
//! ```text
//! cd testing && uv run python harness/models.py      # writes out/models/
//! cd backend && ADVERSARIAL_MODELS=../testing/out/models \
//!     cargo test adversarial_models -- --ignored --nocapture
//! ```
//!
//! Each model is loaded with `load_onnx_model`, asked for one lap time,
//! and, if that works, used as the engine's `LapTimeModel` for a short
//! race. Anything that panics fails the test: surviving a bad model is the
//! point. Everything else is reported, including a model whose answers are
//! nonsense. The engine falls back to its tyre model for those laps
//! (`guarded_lap_time_s` in `monte_carlo.rs`), so the race it runs should
//! still come out sane.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Mutex;

use ort::session::Session;
use ort::value::Tensor;

use super::machine_learning_handler::load_onnx_model;
use super::monte_carlo::{
    CarLap, Compound, DriverState, LapTimeModel, SimConfig, SimResult, simulate_with_model,
};

/// Plausible F1 lap times, seconds: outside this a model is talking nonsense.
const PLAUSIBLE_LAP_S: std::ops::RangeInclusive<f64> = 30.0..=300.0;

/// One inference: (lap time ms, tyre age, position) -> predicted lap ms.
fn infer(session: &mut Session, lap_ms: f32, age: f32, position: f32) -> Result<f32, String> {
    let input = Tensor::from_array(([1_usize, 3], vec![lap_ms, age, position]))
        .map_err(|e| e.to_string())?;
    let outputs = session
        .run(ort::inputs!["race_data" => input])
        .map_err(|e| e.to_string())?;
    let output = outputs
        .get("predicted_lap_time")
        .ok_or("no predicted_lap_time output")?;
    let (shape, values) = output
        .try_extract_tensor::<f32>()
        .map_err(|e| e.to_string())?;
    if values.len() != 1 {
        return Err(format!("output shape {shape:?}, expected [1, 1]"));
    }
    Ok(values[0])
}

/// An ONNX model as the engine's lap-time model. The session needs `&mut`
/// to run, and the engine runs iterations in parallel, hence the lock.
struct OnnxLapModel(Mutex<Session>);

impl LapTimeModel for OnnxLapModel {
    fn lap_time_s(&self, car: &CarLap) -> f64 {
        let mut session = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let lap_ms = (car.base_lap_s + car.tyre.cost_s(car.tyre_age_laps)) * 1000.0;
        // Position isn't in CarLap; the driver number stands in, which is
        // all an adversarial model needs to vary by car.
        infer(
            &mut session,
            lap_ms as f32,
            car.tyre_age_laps as f32,
            car.driver_number as f32,
        )
        .map_or(f64::NAN, |ms| f64::from(ms) / 1000.0)
    }
}

fn grid() -> Vec<DriverState> {
    (1..=10)
        .map(|n| DriverState {
            driver_number: n,
            gap_to_leader_s: f64::from(n - 1) * 1.5,
            base_lap_s: 90.0 + f64::from(n) * 0.1,
            base_lap_sd_s: 0.3,
            compound: Compound::Medium,
            tyre_age_laps: 5,
            pit_stops_remaining: 0,
            wear_delta_s_per_lap: 0.0,
        })
        .collect()
}

/// What's impossible about a result; empty if nothing.
fn insane(result: &SimResult, cars: usize) -> Vec<String> {
    let mut problems = Vec::new();
    for d in &result.drivers {
        let total: f64 = d.position_probs.iter().sum();
        if (total - 1.0).abs() > 1e-9 {
            problems.push(format!(
                "#{}: probabilities sum to {total}",
                d.driver_number
            ));
        }
        if !(1.0..=cars as f64).contains(&d.expected_position) {
            problems.push(format!(
                "#{}: expected place {}",
                d.driver_number, d.expected_position
            ));
        }
    }
    problems
}

/// One model, start to finish: a verdict line. `Err` only for a panic.
fn try_model(path: &Path) -> Result<String, String> {
    let shown = path.display().to_string();
    let loaded =
        catch_unwind(|| load_onnx_model(&shown)).map_err(|_| "PANIC while loading".to_string())?;
    let mut session = match loaded {
        Ok(session) => session,
        Err(e) => return Ok(format!("REJECTED at load: {e}")),
    };
    let probe = catch_unwind(AssertUnwindSafe(|| {
        infer(&mut session, 90_000.0, 10.0, 3.0)
    }))
    .map_err(|_| "PANIC while running".to_string())?;
    let lap_ms = match probe {
        Ok(ms) => ms,
        Err(e) => return Ok(format!("REJECTED at inference: {e}")),
    };
    let lap_s = f64::from(lap_ms) / 1000.0;
    let plausible = lap_s.is_finite() && PLAUSIBLE_LAP_S.contains(&lap_s);

    let config = SimConfig {
        laps_remaining: 8,
        iterations: 40,
        ..SimConfig::default()
    };
    let model = OnnxLapModel(Mutex::new(session));
    let raced = catch_unwind(AssertUnwindSafe(|| {
        simulate_with_model(&grid(), &config, &model)
    }))
    .map_err(|_| "PANIC in the engine".to_string())?;
    let engine = match raced {
        Err(e) => format!("engine refused: {e}"),
        Ok(result) => {
            let problems = insane(&result, grid().len());
            if problems.is_empty() {
                "engine output sane".to_string()
            } else {
                format!("engine output INSANE: {}", problems.join("; "))
            }
        }
    };
    Ok(if plausible {
        format!("RAN, lap {lap_s:.1} s; {engine}")
    } else {
        format!("GARBAGE, lap {lap_s} s: engine fell back to the tyre model; {engine}")
    })
}

#[test]
#[ignore = "needs ADVERSARIAL_MODELS; see the module docs"]
fn adversarial_models() {
    let dir = std::env::var("ADVERSARIAL_MODELS").expect("set ADVERSARIAL_MODELS");
    let manifest: Vec<serde_json::Value> = serde_json::from_str(
        &std::fs::read_to_string(Path::new(&dir).join("manifest.json"))
            .expect("manifest.json (run harness/models.py)"),
    )
    .expect("manifest is JSON");

    let mut panics = Vec::new();
    println!("\nAdversarial models\n");
    for entry in &manifest {
        let file = entry["file"].as_str().unwrap_or("?");
        let kind = entry["kind"].as_str().unwrap_or("?");
        let what = entry["what"].as_str().unwrap_or("");
        let verdict = try_model(&Path::new(&dir).join(file)).unwrap_or_else(|panic| {
            panics.push(file.to_string());
            panic
        });
        println!("{kind:<11} {file:<24} {what}\n            -> {verdict}");
    }
    assert!(
        panics.is_empty(),
        "models that panicked instead of failing cleanly: {panics:?}"
    );
}
