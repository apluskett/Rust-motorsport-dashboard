"""Checks race_update.schema.json against known-good and known-bad messages.

Run from the repo root:

    uv run --with jsonschema python contracts/validate_contract.py

Exits non-zero if the schema accepts something it should reject, or rejects
something it should accept. The point is that the contract stays enforceable
rather than aspirational — if someone loosens the schema, this fails.

See Project-Manual/DATA_CONTRACT.md for what each rule is for.
"""

import copy
import json
import sys
from pathlib import Path

from jsonschema import Draft202012Validator

HERE = Path(__file__).parent
SCHEMA = json.loads((HERE / "race_update.schema.json").read_text())
EXAMPLES = HERE / "examples"


def load(name):
    return json.loads((EXAMPLES / f"{name}.json").read_text())


def without(message, field):
    out = copy.deepcopy(message)
    del out["payload"][field]
    return out


def with_payload(message, **overrides):
    out = copy.deepcopy(message)
    out["payload"].update(overrides)
    return out


def with_envelope(message, **overrides):
    out = copy.deepcopy(message)
    out.update(overrides)
    return out


def main():
    Draft202012Validator.check_schema(SCHEMA)
    validator = Draft202012Validator(SCHEMA)

    session_start = load("session_start")
    timing_update = load("timing_update")
    heartbeat = load("heartbeat")
    track_status = load("track_status")
    car_positions = load("car_positions")
    race_control = load("race_control")
    weather = load("weather")
    track_outline = load("track_outline")

    # (description, message, should_be_accepted)
    cases = [
        ("valid session_start", session_start, True),
        ("valid timing_update", timing_update, True),
        ("valid heartbeat", heartbeat, True),
        ("valid track_status", track_status, True),
        ("track_status not in the enum", with_payload(track_status, status="sc"), False),
        ("track_status without recorded_at", without(track_status, "recorded_at"), False),
        ("valid car_positions", car_positions, True),
        ("car_positions with no samples", with_payload(car_positions, samples=[]), False),
        (
            "position sample with no cars",
            with_payload(car_positions, samples=[{"recorded_at": "2025-11-09T17:20:01.150Z", "cars": []}]),
            False,
        ),
        (
            "car position as a float",
            with_payload(
                car_positions,
                samples=[
                    {
                        "recorded_at": "2025-11-09T17:20:01.150Z",
                        "cars": [{"driver_number": 1, "x": 1.5, "y": 2, "on_track": True}],
                    }
                ],
            ),
            False,
        ),
        (
            "car position without on_track",
            with_payload(
                car_positions,
                samples=[
                    {
                        "recorded_at": "2025-11-09T17:20:01.150Z",
                        "cars": [{"driver_number": 1, "x": 1, "y": 2}],
                    }
                ],
            ),
            False,
        ),
        ("timing_update marked retired", with_payload(timing_update, retired=True), True),
        ("retired as a string", with_payload(timing_update, retired="yes"), False),
        (
            "nullable fields explicitly null",
            with_payload(timing_update, lap_time_ms=None, compound=None),
            True,
        ),
        (
            "session_start with null optional fields",
            with_payload(session_start, circuit=None, started_at=None),
            True,
        ),
        # Nullable means present-and-null, not absent. A missing field is a
        # bug in the sender and has to be distinguishable from a real absence.
        ("nullable field omitted entirely", without(timing_update, "lap_time_ms"), False),
        # Durations are integer milliseconds. A float here would be rounded
        # somewhere on its way to an INTEGER column.
        ("sector_time_ms as a float", with_payload(timing_update, sector_time_ms=28.431), False),
        ("sector_time_ms of zero", with_payload(timing_update, sector_time_ms=0), False),
        ("sector outside 1-3", with_payload(timing_update, sector=9), False),
        ("position outside 1-40", with_payload(timing_update, position=0), False),
        ("compound not in the enum", with_payload(timing_update, compound="ULTRASOFT"), False),
        # Unknown fields are rejected so a typo'd key fails loudly instead of
        # being silently dropped on the floor.
        ("unexpected extra field", with_payload(timing_update, extra_field=1), False),
        ("unknown contract version", with_envelope(timing_update, v=2), False),
        ("unknown message type", with_envelope(timing_update, type="telemetry"), False),
        ("negative seq", with_envelope(timing_update, seq=-1), False),
        ("seq of zero", with_envelope(timing_update, seq=0), False),
        ("invalid session_type", with_payload(session_start, session_type="FP4"), False),
        ("empty driver roster", with_payload(session_start, drivers=[]), False),
        ("session_start with a status", with_payload(session_start, status="started"), True),
        ("session_start with a null status", with_payload(session_start, status=None), True),
        ("status in F1's own casing", with_payload(session_start, status="Started"), False),
        ("valid race_control", race_control, True),
        ("track-wide flag, no car or sector", with_payload(race_control, scope="track", driver_number=None, lap=None), True),
        ("flag not in the enum", with_payload(race_control, flag="purple"), False),
        ("race_control without its message", without(race_control, "message"), False),
        ("valid weather", weather, True),
        ("weather with unknown readings", with_payload(weather, air_temp_c=None, rainfall=None), True),
        ("humidity over 100%", with_payload(weather, humidity_pct=140), False),
        ("rainfall as a string", with_payload(weather, rainfall="0"), False),
        ("valid track_outline", track_outline, True),
        (
            "track_outline with unknown circuit",
            with_payload(track_outline, circuit=None, circuit_key=None),
            True,
        ),
        (
            "track_outline too short to be a lap",
            with_payload(track_outline, points=track_outline["payload"]["points"][:5]),
            False,
        ),
        (
            "track_outline point with three coordinates",
            with_payload(track_outline, points=[[1, 2, 3]] * 30),
            False,
        ),
        (
            "track_outline points as floats",
            with_payload(track_outline, points=[[1.5, 2.0]] * 30),
            False,
        ),
        ("track_outline without a source", without(track_outline, "source"), False),
        ("track_outline without a lap time", without(track_outline, "lap_ms"), True),
        ("track_outline lap time of 2 s", with_payload(track_outline, lap_ms=2000), False),
    ]

    failures = 0
    for description, message, should_accept in cases:
        errors = sorted(validator.iter_errors(message), key=lambda e: list(e.path))
        accepted = not errors

        if accepted == should_accept:
            print(f"  ok    {description}")
            continue

        failures += 1
        if should_accept:
            print(f"  FAIL  {description} — rejected but should be valid")
            for error in errors:
                print(f"          {list(error.path)}: {error.message}")
        else:
            print(f"  FAIL  {description} — accepted but should be rejected")

    print()
    if failures:
        print(f"{failures} of {len(cases)} checks failed")
        return 1

    print(f"all {len(cases)} checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
