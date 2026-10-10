mod machine_learning_handler;
mod monte_carlo;

use machine_learning_handler::Model;

pub fn load_model(model_location: String) -> Result<Model, String> {
    return Ok(Model {
        model_data: Vec::new(),
    });
}

pub fn store_model(incoming_model: Model) {
    let model_to_be_stored = incoming_model;
}

fn practice() -> Result<i32, String> {
    return Ok(1);
}
