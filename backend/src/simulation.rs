#[cfg(test)]
mod adversarial;
#[cfg(test)]
mod backtest;
pub mod grid;
mod machine_learning_handler;
pub mod monte_carlo;
pub mod runner;
pub mod tyre_fit;

use machine_learning_handler::Model;

pub fn load_model(model_location: String) -> Result<Model, String> {
    return Ok(Model {
        model_data: Vec::new(),
    });
}

pub fn store_model(incoming_model: Model) {
    let model_to_be_stored = incoming_model;
}
// ONNX integration tests for Sprint 3
#[cfg(test)]
mod tests {
    use super::machine_learning_handler::load_onnx_model;
    use ort::value::Tensor;

    // Path to the temporary ONNX test model
    const MODEL_PATH: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../models/F1/f1_prediction.onnx"
    );

    #[test]
    fn test_load_onnx_model() {
        let _session = load_onnx_model(MODEL_PATH).expect("Failed to load ONNX model");

        println!("ONNX model loaded successfully!");
    }

    #[test]
    fn test_onnx_inference() {
        let mut session = load_onnx_model(MODEL_PATH).expect("Failed to load ONNX model");

        // Sample input: lap time, tyre age, race position
        let input = Tensor::from_array(([1_usize, 3], vec![90000.0_f32, 10.0, 3.0]))
            .expect("Failed to create input tensor");

        // Run inference
        let outputs = session
            .run(ort::inputs!["race_data" => input])
            .expect("ONNX inference failed");

        // Extract the prediction
        let (_, prediction) = outputs["predicted_lap_time"]
            .try_extract_tensor::<f32>()
            .expect("Failed to read prediction");

        println!("Rust ONNX prediction: {} ms", prediction[0]);

        // Verify the expected output from our temporary weights
        assert!((prediction[0] - 90800.0).abs() < 0.01);
    }
}
