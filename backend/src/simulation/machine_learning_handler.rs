use ort::session::Session;

pub struct Model {
    pub model_data: Vec<u8>,
}

pub fn load_onnx_model(model_path: &str) -> Result<Session, ort::Error> {
    // Create the ONNX Runtime environment
    let env = ort::init().build()?;

    // Create a session and load the model
    let session = Session::builder(&env)?
        .commit_from_file(model_path)?;

    // Return the loaded session
    Ok(session)
}