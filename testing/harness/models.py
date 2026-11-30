"""Malformed and adversarial prediction models, for the model loader.

The backend loads a frozen ONNX model (models/F1/f1_prediction.onnx,
built by models/F1/f1_model.py): input ``race_data`` float [1, 3] = (lap
time ms, tyre age laps, race position), output ``predicted_lap_time``
float [1, 1] in ms. This writes models with that interface (or nearly)
that are broken in one specific way each, plus a manifest saying how:

    uv run python harness/models.py [--out out/models]

then, in backend/:

    ADVERSARIAL_MODELS=../testing/out/models \\
        cargo test adversarial_models -- --ignored --nocapture

loads every one through the backend's own loader and runs it. Three
kinds:

- ``reject``: not a usable model at all (corrupt, empty, wrong names,
  wrong types). Loading or running it must fail with an error, not a
  panic.
- ``garbage``: a valid model whose answers can't be true (NaN, infinite,
  negative, a lap of 10^30 ms). Running it works; the engine must notice
  and fall back to its baseline lap-time model.
- ``adversarial``: plausible-looking but pathological (every car the same
  lap time; lap time swinging by tens of seconds with race position). The
  engine must survive them and keep predictions sane.
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path

import onnx
from onnx import TensorProto, helper

INPUT, OUTPUT = "race_data", "predicted_lap_time"


def linear(
    weights: tuple[float, float, float],
    bias: float,
    *,
    input_name: str = INPUT,
    output_name: str = OUTPUT,
    dtype: int = TensorProto.FLOAT,
    outputs: int = 1,
) -> onnx.ModelProto:
    """lap = race_data . weights + bias, like f1_model.py."""
    w = list(weights) * outputs
    graph = helper.make_graph(
        nodes=[
            helper.make_node("MatMul", [input_name, "w"], ["wx"]),
            helper.make_node("Add", ["wx", "b"], [output_name]),
        ],
        name="AdversarialModel",
        inputs=[helper.make_tensor_value_info(input_name, dtype, [1, 3])],
        outputs=[helper.make_tensor_value_info(output_name, dtype, [1, outputs])],
        initializer=[
            helper.make_tensor("w", dtype, [3, outputs], w),
            helper.make_tensor("b", dtype, [outputs], [bias] * outputs),
        ],
    )
    model = helper.make_model(graph, opset_imports=[helper.make_opsetid("", 13)])
    model.ir_version = 8
    return model


def build() -> list[tuple[str, str, str, bytes]]:
    """(file name, kind, what's wrong, bytes)."""
    baseline = linear((1.0, 50.0, 100.0), 0.0).SerializeToString()
    models = [
        ("baseline.onnx", "valid", "the real model's weights: a control", baseline),
        # --- garbage: runs, answers can't be true
        ("nan_output.onnx", "garbage", "every prediction is NaN", linear((0, 0, 0), float("nan"))),
        (
            "inf_output.onnx",
            "garbage",
            "every prediction is +infinity",
            linear((0, 0, 0), float("inf")),
        ),
        ("negative_laps.onnx", "garbage", "laps of -90 s", linear((0, 0, 0), -90_000.0)),
        ("huge_laps.onnx", "garbage", "laps of 10^30 ms", linear((0, 0, 0), 1e30)),
        ("zero_laps.onnx", "garbage", "laps of 0 ms", linear((0, 0, 0), 0.0)),
        # --- adversarial: plausible but pathological
        (
            "all_drivers_tie.onnx",
            "adversarial",
            "every car the same 90 s lap",
            linear((0, 0, 0), 90_000.0),
        ),
        (
            "position_jumps.onnx",
            "adversarial",
            "lap time swings 5 s per place: order flips every lap",
            linear((1.0, 0.0, -5_000.0), 0.0),
        ),
        (
            "tyres_get_faster.onnx",
            "adversarial",
            "older tyres 2 s a lap quicker per lap of age",
            linear((1.0, -2_000.0, 0.0), 0.0),
        ),
        # --- reject: not a usable model
        (
            "wrong_input_name.onnx",
            "reject",
            "input named 'x'",
            linear((1, 50, 100), 0, input_name="x"),
        ),
        (
            "wrong_output_name.onnx",
            "reject",
            "output named 'lap'",
            linear((1, 50, 100), 0, output_name="lap"),
        ),
        (
            "wrong_dtype.onnx",
            "reject",
            "float64 tensors",
            linear((1, 50, 100), 0, dtype=TensorProto.DOUBLE),
        ),
        ("two_outputs.onnx", "reject", "output shaped [1, 2]", linear((1, 50, 100), 0, outputs=2)),
        ("truncated.onnx", "reject", "the baseline cut in half", baseline[: len(baseline) // 2]),
        ("empty.onnx", "reject", "zero bytes", b""),
        ("not_onnx.onnx", "reject", "a text file renamed", b"definitely not a model\n" * 10),
    ]
    out = []
    for name, kind, what, model in models:
        data = model if isinstance(model, bytes) else model.SerializeToString()
        out.append((name, kind, what, data))
    return out


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--out", default=str(Path(__file__).parent.parent / "out" / "models"))
    args = parser.parse_args(argv)
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    manifest = []
    for name, kind, what, data in build():
        (out / name).write_bytes(data)
        manifest.append({"file": name, "kind": kind, "what": what})
    (out / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(f"Wrote {len(manifest)} models to {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
