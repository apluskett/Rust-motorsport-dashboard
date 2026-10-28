
import onnx
from onnx import TensorProto, helper
from pathlib import Path

# Define the model's three inputs:
# Lap time (ms), tyre age (laps), and race position
input_info = helper.make_tensor_value_info(
    "race_data",
    TensorProto.FLOAT,
    [1, 3]
)

# Define one output: a demonstration lap-time estimate
output_info = helper.make_tensor_value_info(
    "predicted_lap_time",
    TensorProto.FLOAT,
    [1, 1]
)

# Fixed example weights for testing
# These are NOT trained using real F1 data
weights = helper.make_tensor(
    name="weights",
    data_type=TensorProto.FLOAT,
    dims=[3, 1],
    vals=[1.0, 50.0, 100.0]
)

# Add a constant bias of zero
bias = helper.make_tensor(
    name="bias",
    data_type=TensorProto.FLOAT,
    dims=[1],
    vals=[0.0]
)

# Multiply the inputs by their weights
multiply_node = helper.make_node(
    "MatMul",
    inputs=["race_data", "weights"],
    outputs=["weighted_result"]
)

# Add the bias to produce the final output
add_node = helper.make_node(
    "Add",
    inputs=["weighted_result", "bias"],
    outputs=["predicted_lap_time"]
)

# Connect the inputs, operations, and output
graph = helper.make_graph(
    nodes=[multiply_node, add_node],
    name="F1IntegrationTest",
    inputs=[input_info],
    outputs=[output_info],
    initializer=[weights, bias]
)

# Create an ONNX model with compatible format versions
model = helper.make_model(
    graph,
    opset_imports=[helper.make_opsetid("", 17)],
    ir_version=9
)

# Verify the model structure
onnx.checker.check_model(model)

# Save the ONNX file beside this Python script
model_path = Path(__file__).parent / "f1_prediction.onnx"
onnx.save(model, str(model_path))

print(f"ONNX model saved successfully: {model_path}")
