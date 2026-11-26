use std::sync::LazyLock;

use ort::environment::Environment;
use ort::session::Session;

pub struct Model {
    pub model_data: Vec<u8>,
}

/// ONNX Runtime allows one environment per process, ever: building a
/// second fails ("only one environment is allowed per process"), even after
/// the first is dropped. So it is built once, on first use, and kept. Each
/// load used to build its own, which made every load after the first fail
/// (found by the fault-injection harness, simulation/adversarial.rs).
static ENVIRONMENT: LazyLock<Result<Environment, String>> =
    LazyLock::new(|| ort::init().build().map_err(|e| e.to_string()));

pub fn load_onnx_model(model_path: &str) -> Result<Session, ort::Error> {
    let env = ENVIRONMENT
        .as_ref()
        .map_err(|e| ort::Error::new(format!("ONNX Runtime unavailable: {e}")))?;

    // Create a session and load the model
    let session = Session::builder(env)?.commit_from_file(model_path)?;

    // Return the loaded session
    Ok(session)
}
