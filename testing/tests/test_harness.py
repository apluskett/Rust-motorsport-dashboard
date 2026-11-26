"""The harness itself: scenarios are what they claim, and the clean race
is valid contract data (so a rejection means the fault, not the harness)."""

import json
from pathlib import Path

import pytest
import streams
from jsonschema import Draft202012Validator
from models import build as build_models
from run import sane

SCHEMA = json.loads(
    (Path(__file__).parents[2] / "contracts" / "race_update.schema.json").read_text()
)
VALIDATOR = Draft202012Validator(SCHEMA)


@pytest.mark.parametrize("name", list(streams.SCENARIOS))
def test_every_scenario_has_a_fault_and_clean_racing(name):
    scenario = streams.build(name)
    faulty = [s for s in scenario.steps if s.faulty]
    clean = [s for s in scenario.steps if not s.faulty]
    assert (len(faulty) > 0) == (name != "baseline")
    assert clean[0].message["type"] == "session_start"
    assert scenario.final_lap > 0


def test_the_clean_race_is_valid_contract_data():
    scenario = streams.build("baseline")
    for step in scenario.steps:
        message = {**step.message, "seq": 1}
        errors = list(VALIDATOR.iter_errors(message))
        assert not errors, (message["type"], errors[0].message)


def test_the_clean_race_is_a_race():
    steps = streams.build("baseline", clean_laps_before=30, clean_laps_after=0).steps
    timing = [s.message["payload"] for s in steps if s.message["type"] == "timing_update"]
    assert len(timing) == streams.TOTAL_LAPS * len(streams.DRIVERS)
    for lap in range(1, streams.TOTAL_LAPS + 1):
        places = sorted(p["position"] for p in timing if p["lap_number"] == lap)
        assert places == list(range(1, len(streams.DRIVERS) + 1))


def test_sanity_check_catches_impossible_predictions():
    good = {
        "predictions": [{"driver_number": 1, "position_probs": [1.0], "expected_position": 1.0}]
    }
    assert sane(good) == []
    bad = {"predictions": [{"driver_number": 1, "position_probs": [0.5], "expected_position": 3.0}]}
    assert len(sane(bad)) == 2


def test_models_cover_every_kind():
    kinds = {kind for _, kind, _, _ in build_models()}
    assert kinds == {"valid", "garbage", "adversarial", "reject"}
