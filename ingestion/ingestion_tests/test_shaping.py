"""Tests for shaping.py.

The frames below are hand-written in F1's live-timing format, modelled on how
FastF1's parser (fastf1/_api.py) reads TimingData, TimingAppData, DriverList
and SessionInfo. Swap in real archive frames once someone signs in to F1.

Every shaped message is checked against contracts/race_update.schema.json,
the same schema the backend is written against.
"""

import json
from datetime import UTC, datetime
from pathlib import Path

import pytest
from jsonschema import Draft202012Validator
from shaping import (
    FeedState,
    LapEvent,
    ShapeError,
    envelope,
    format_utc,
    heartbeat_payload,
    parse_duration_ms,
    parse_gap_ms,
    session_status,
    shape_car_positions,
    shape_session_start,
    shape_timing_update,
    shape_track_status,
)

SCHEMA_PATH = Path(__file__).parents[2] / "contracts" / "race_update.schema.json"
VALIDATOR = Draft202012Validator(json.loads(SCHEMA_PATH.read_text()))

TS = "2025-11-09T17:22:31.2016543Z"  # F1 sends up to 7 fractional digits


def assert_valid(message: dict) -> None:
    errors = sorted(VALIDATOR.iter_errors(message), key=str)
    assert not errors, "\n".join(e.message for e in errors)
    json.dumps(message)  # and it must encode as JSON


def session_snapshot() -> dict:
    """A Subscribe snapshot as it looks a few laps into a race."""
    return {
        "SessionInfo": {
            "Meeting": {
                "Name": "São Paulo Grand Prix",
                "Circuit": {"Key": 14, "ShortName": "Interlagos"},
            },
            "Type": "Race",
            "Name": "Race",
            "StartDate": "2025-11-09T14:00:00",
            "GmtOffset": "-03:00:00",
            "Path": "2025/2025-11-09_São_Paulo_Grand_Prix/2025-11-09_Race/",
            "_kf": True,
        },
        "DriverList": {
            "4": {
                "RacingNumber": "4",
                "Tla": "NOR",
                "FirstName": "Lando",
                "LastName": "Norris",
                "FullName": "Lando NORRIS",
                "TeamName": "McLaren",
            },
            "44": {
                "RacingNumber": "44",
                "Tla": "HAM",
                "FullName": "Lewis HAMILTON",
                "TeamName": "Ferrari",
            },
            "_kf": True,
        },
        "TimingData": {
            "Lines": {
                "4": {
                    "Position": "1",
                    "GapToLeader": "LAP 12",
                    "NumberOfLaps": 11,
                    "InPit": False,
                    "PitOut": False,
                    "Sectors": [
                        {"Value": "18.101", "Segments": [{"Status": 2049}]},
                        {"Value": "35.402"},
                        {"Value": "17.950"},
                    ],
                    "LastLapTime": {"Value": "1:11.453"},
                },
                "44": {
                    "Position": "4",
                    "GapToLeader": "+11.204",
                    "NumberOfLaps": 11,
                    "InPit": False,
                    "PitOut": False,
                    "Sectors": [{"Value": "18.300"}, {"Value": ""}, {"Value": ""}],
                    "LastLapTime": {"Value": "1:12.019"},
                },
            }
        },
        "LapCount": {"CurrentLap": 12, "TotalLaps": 71},
        "TimingAppData": {
            "Lines": {
                "4": {
                    "Stints": [{"Compound": "MEDIUM", "New": "true", "TotalLaps": 11}]
                },
                "44": {
                    "Stints": [{"Compound": "SOFT", "New": "true", "TotalLaps": 11}]
                },
            }
        },
    }


@pytest.fixture
def state() -> FeedState:
    s = FeedState()
    s.apply_snapshot(session_snapshot())
    return s


# --- Value parsers ---------------------------------------------------------


@pytest.mark.parametrize(
    ("text", "ms"),
    [
        ("1:12.345", 72_345),
        ("28.431", 28_431),
        ("28.4", 28_400),
        ("59", 59_000),
        ("1:02:03.4", 3_723_400),
        ("28.4319", 28_431),  # digits past the millisecond are dropped
        (" 28.431 ", 28_431),
    ],
)
def test_duration_strings_become_exact_milliseconds(text, ms):
    assert parse_duration_ms(text) == ms


@pytest.mark.parametrize("text", ["", "abc", "1L", "-1.2", None, 72.3])
def test_unparseable_durations_are_none(text):
    assert parse_duration_ms(text) is None


@pytest.mark.parametrize(
    ("text", "ms"),
    [
        ("+1.234", 1_234),
        ("+62.345", 62_345),
        ("+1:02.345", 62_345),
        ("LAP 23", 0),  # the leader
        ("1L", None),  # lapped: not a time gap
        ("2 L", None),
        ("", None),
        (None, None),
    ],
)
def test_gap_to_leader(text, ms):
    assert parse_gap_ms(text) == ms


def test_timestamps_become_rfc3339_utc_milliseconds():
    assert format_utc(TS) == "2025-11-09T17:22:31.201Z"
    assert format_utc("2025-11-09T14:22:31.5-03:00") == "2025-11-09T17:22:31.500Z"
    assert (
        format_utc("2025-11-09T17:22:31") == "2025-11-09T17:22:31.000Z"
    )  # naive = UTC
    assert (
        format_utc(datetime(2025, 11, 9, 17, 0, tzinfo=UTC))
        == "2025-11-09T17:00:00.000Z"
    )


def test_bad_timestamp_raises():
    with pytest.raises(ShapeError):
        format_utc("not a time")


# --- Merging ---------------------------------------------------------------


def test_deltas_merge_into_snapshot_state(state):
    state.apply(
        "TimingData", {"Lines": {"44": {"Sectors": {"1": {"Value": "35.877"}}}}}
    )
    sectors = state.topic("TimingData")["Lines"]["44"]["Sectors"]
    # The snapshot's list became {"0","1","2"}, so the delta merged into it.
    assert sectors["0"]["Value"] == "18.300"
    assert sectors["1"]["Value"] == "35.877"
    assert sectors["2"]["Value"] == ""


def test_kf_bookkeeping_key_is_dropped(state):
    assert "_kf" not in state.topic("SessionInfo")
    assert "_kf" not in state.topic("DriverList")


def test_snapshot_replaces_old_state():
    s = FeedState()
    s.apply("TimingData", {"Lines": {"99": {"Position": "20"}}})
    s.apply_snapshot(session_snapshot())
    assert "99" not in s.topic("TimingData")["Lines"]


def test_snapshot_reports_every_driver_without_events():
    changed = FeedState().apply_snapshot(session_snapshot())
    assert changed == {4: LapEvent(), 44: LapEvent()}


# --- What counts as a change -----------------------------------------------


def test_completed_sector_is_an_event(state):
    changed = state.apply(
        "TimingData", {"Lines": {"44": {"Sectors": {"1": {"Value": "35.877"}}}}}
    )
    assert changed == {44: LapEvent(sector=2, sector_time_ms=35_877)}


def test_completed_lap_is_an_event(state):
    frame = {
        "Lines": {
            "44": {
                "Sectors": {"2": {"Value": "18.004"}},
                "LastLapTime": {"Value": "1:12.181"},
                "NumberOfLaps": 12,
            }
        }
    }
    changed = state.apply("TimingData", frame)
    assert changed == {
        44: LapEvent(sector=3, sector_time_ms=18_004, lap_time_ms=72_181)
    }


def test_sector_reset_at_lap_start_is_not_an_event(state):
    changed = state.apply(
        "TimingData", {"Lines": {"44": {"Sectors": {"0": {"Value": ""}}}}}
    )
    assert changed == {}


def test_mini_sector_and_speed_trap_noise_is_ignored(state):
    frame = {
        "Lines": {
            "44": {
                "Sectors": {"1": {"Segments": {"3": {"Status": 2049}}}},
                "Speeds": {"I1": {"Value": "301"}},
                "BestLapTime": {"Value": "1:11.900"},
            }
        }
    }
    assert state.apply("TimingData", frame) == {}


def test_position_change_is_a_state_change(state):
    changed = state.apply("TimingData", {"Lines": {"44": {"Position": "3"}}})
    assert changed == {44: LapEvent()}


def test_tyre_change_is_a_state_change(state):
    frame = {
        "Lines": {
            "44": {"Stints": {"1": {"Compound": "HARD", "New": "true", "TotalLaps": 0}}}
        }
    }
    assert state.apply("TimingAppData", frame) == {44: LapEvent()}


def test_compressed_and_other_topics_are_merged_but_not_shaped(state):
    assert state.apply("CarData.z", "7ZbBbsIwDIa...") == {}
    assert state.apply("WeatherData", {"AirTemp": "24.1"}) == {}
    assert state.topic("WeatherData") == {"AirTemp": "24.1"}


def test_non_driver_keys_in_lines_are_skipped(state):
    assert state.apply("TimingData", {"Lines": {"_deleted": {"Position": "1"}}}) == {}


# --- timing_update ---------------------------------------------------------


def test_timing_update_from_snapshot_state(state):
    payload = shape_timing_update(state, 44, LapEvent(), TS)
    assert payload == {
        "driver_number": 44,
        "recorded_at": "2025-11-09T17:22:31.201Z",
        "lap_number": 11,
        "position": 4,
        "sector": None,
        "sector_time_ms": None,
        "lap_time_ms": None,
        "gap_to_leader_ms": 11_204,
        "compound": "SOFT",
        "tyre_age_laps": 11,
        "pit_in": False,
        "pit_out": False,
        "retired": False,
    }
    assert_valid(envelope("timing_update", 2, payload, TS))


def test_leader_has_zero_gap(state):
    payload = shape_timing_update(state, 4, LapEvent(), TS)
    assert payload["position"] == 1
    assert payload["gap_to_leader_ms"] == 0


def test_event_fields_come_from_the_frame_state_fields_from_the_merge(state):
    changed = state.apply(
        "TimingData",
        {
            "Lines": {
                "44": {"Sectors": {"1": {"Value": "35.877"}}, "GapToLeader": "+10.950"}
            }
        },
    )
    payload = shape_timing_update(state, 44, changed[44], TS)
    assert (payload["sector"], payload["sector_time_ms"]) == (2, 35_877)
    assert payload["lap_time_ms"] is None  # no lap completed in this frame
    assert payload["gap_to_leader_ms"] == 10_950
    assert payload["compound"] == "SOFT"  # carried over from the snapshot
    assert_valid(envelope("timing_update", 3, payload, TS))


def test_pit_stop_switches_tyres(state):
    state.apply("TimingData", {"Lines": {"44": {"InPit": True}}})
    payload = shape_timing_update(state, 44, LapEvent(), TS)
    assert payload["pit_in"] is True

    state.apply(
        "TimingAppData",
        {"Lines": {"44": {"Stints": {"1": {"Compound": "HARD", "TotalLaps": 0}}}}},
    )
    state.apply("TimingData", {"Lines": {"44": {"InPit": False, "PitOut": True}}})
    payload = shape_timing_update(state, 44, LapEvent(), TS)
    assert (payload["pit_in"], payload["pit_out"]) == (False, True)
    assert (payload["compound"], payload["tyre_age_laps"]) == ("HARD", 0)
    assert_valid(envelope("timing_update", 4, payload, TS))


def test_lapped_car_has_no_gap(state):
    state.apply("TimingData", {"Lines": {"44": {"GapToLeader": "1L"}}})
    assert shape_timing_update(state, 44, LapEvent(), TS)["gap_to_leader_ms"] is None


@pytest.mark.parametrize(
    ("raw", "shaped"),
    [
        ("TEST_UNKNOWN", "UNKNOWN"),
        ("hypersoft", "UNKNOWN"),
        ("medium", "MEDIUM"),
        ("", None),
    ],
)
def test_compounds_map_onto_the_contract_enum(state, raw, shaped):
    state.apply(
        "TimingAppData", {"Lines": {"44": {"Stints": {"0": {"Compound": raw}}}}}
    )
    payload = shape_timing_update(state, 44, LapEvent(), TS)
    assert payload["compound"] == shaped
    assert_valid(envelope("timing_update", 5, payload, TS))


def test_out_of_range_values_become_null_not_invalid_messages(state):
    state.apply(
        "TimingData",
        {
            "Lines": {
                "44": {"Position": "41", "NumberOfLaps": -1, "GapToLeader": "garbage"}
            }
        },
    )
    state.apply(
        "TimingAppData", {"Lines": {"44": {"Stints": {"0": {"TotalLaps": "x"}}}}}
    )
    payload = shape_timing_update(state, 44, LapEvent(), TS)
    assert payload["position"] is None
    assert payload["lap_number"] is None
    assert payload["gap_to_leader_ms"] is None
    assert payload["tyre_age_laps"] is None
    assert_valid(envelope("timing_update", 6, payload, TS))


def test_driver_with_no_data_yet_still_shapes():
    payload = shape_timing_update(FeedState(), 81, LapEvent(), TS)
    assert payload["position"] is None and payload["compound"] is None
    assert payload["pit_in"] is False
    assert_valid(envelope("timing_update", 1, payload, TS))


@pytest.mark.parametrize("number", [-1, 200, "x", True])
def test_impossible_driver_number_raises(state, number):
    with pytest.raises(ShapeError):
        shape_timing_update(state, number, LapEvent(), TS)


def test_whole_lap_replayed_frame_by_frame_stays_valid(state):
    frames = [
        (
            "TimingData",
            {
                "Lines": {
                    "44": {
                        "Sectors": {
                            "0": {"Value": ""},
                            "1": {"Value": ""},
                            "2": {"Value": ""},
                        }
                    }
                }
            },
        ),
        (
            "TimingData",
            {
                "Lines": {
                    "44": {"Sectors": {"0": {"Segments": {"0": {"Status": 2049}}}}}
                }
            },
        ),
        (
            "TimingData",
            {
                "Lines": {
                    "44": {
                        "Sectors": {"0": {"Value": "18.211"}},
                        "GapToLeader": "+11.010",
                    }
                }
            },
        ),
        ("TimingData", {"Lines": {"44": {"Position": "3", "GapToLeader": "+6.400"}}}),
        ("TimingData", {"Lines": {"44": {"Sectors": {"1": {"Value": "35.700"}}}}}),
        (
            "TimingData",
            {
                "Lines": {
                    "44": {
                        "Sectors": {"2": {"Value": "17.990"}},
                        "LastLapTime": {"Value": "1:11.901"},
                        "NumberOfLaps": 12,
                    }
                }
            },
        ),
        ("TimingAppData", {"Lines": {"44": {"Stints": {"0": {"TotalLaps": 12}}}}}),
    ]
    seq = 1
    shaped = []
    for topic, payload in frames:
        for number, event in state.apply(topic, payload).items():
            seq += 1
            message = envelope(
                "timing_update", seq, shape_timing_update(state, number, event, TS), TS
            )
            assert_valid(message)
            shaped.append(message["payload"])

    assert [p["sector"] for p in shaped] == [1, None, 2, 3, None]
    assert shaped[-2]["lap_time_ms"] == 71_901
    assert shaped[-2]["lap_number"] == 12
    assert shaped[-1]["tyre_age_laps"] == 12
    assert shaped[1]["position"] == 3


# --- session_start ---------------------------------------------------------


def test_session_start(state):
    payload = shape_session_start(state)
    assert payload == {
        "season": 2025,
        "event_name": "São Paulo Grand Prix",
        "session_type": "R",
        "circuit": "Interlagos",
        "started_at": "2025-11-09T17:00:00.000Z",  # 14:00 local at GMT-3
        "total_laps": 71,
        "status": None,
        "source": "f1_livetiming",
        "drivers": [
            {
                "driver_number": 4,
                "code": "NOR",
                "full_name": "Lando Norris",
                "team": "McLaren",
            },
            # No First/LastName: falls back to F1's FullName as sent.
            {
                "driver_number": 44,
                "code": "HAM",
                "full_name": "Lewis HAMILTON",
                "team": "Ferrari",
            },
        ],
    }
    assert_valid(envelope("session_start", 1, payload, TS))


@pytest.mark.parametrize(
    ("name", "expected"),
    [
        ("Practice 1", "FP1"),
        ("Practice 3", "FP3"),
        ("Qualifying", "Q"),
        ("Sprint Shootout", "SQ"),
        ("Sprint Qualifying", "SQ"),
    ],
)
def test_session_types(state, name, expected):
    state.apply("SessionInfo", {"Name": name})
    assert shape_session_start(state)["session_type"] == expected


def test_sprint_race_is_not_in_the_contract_yet(state):
    state.apply("SessionInfo", {"Name": "Sprint"})
    with pytest.raises(ShapeError, match="Sprint"):
        shape_session_start(state)


def test_session_start_needs_session_info_and_drivers():
    with pytest.raises(ShapeError):
        shape_session_start(FeedState())

    s = FeedState()
    snapshot = session_snapshot()
    del snapshot["DriverList"]
    s.apply_snapshot(snapshot)
    with pytest.raises(ShapeError, match="DriverList"):
        shape_session_start(s)


def test_bad_driver_entries_are_skipped(state):
    state.apply(
        "DriverList",
        {
            "300": {"RacingNumber": "300", "Tla": "BAD"},
            "1": {"RacingNumber": "1", "Tla": "TOOLONGCODE"},
        },
    )
    drivers = {d["driver_number"]: d for d in shape_session_start(state)["drivers"]}
    assert 300 not in drivers
    assert drivers[1]["code"] is None  # contract caps codes at 5 characters
    assert_valid(envelope("session_start", 1, shape_session_start(state), TS))


def test_season_falls_back_to_archive_path(state):
    state.apply("SessionInfo", {"StartDate": None})
    payload = shape_session_start(state)
    assert payload["season"] == 2025
    assert payload["started_at"] is None


# --- Envelope --------------------------------------------------------------


def test_heartbeat_envelope():
    assert_valid(envelope("heartbeat", 7, heartbeat_payload(), TS))


def test_envelope_defaults_sent_at_to_now():
    message = envelope("heartbeat", 1, heartbeat_payload())
    assert message["sent_at"].endswith("Z")
    assert_valid(message)


@pytest.mark.parametrize(
    ("kind", "seq"),
    [("ack", 1), ("heartbeat", 0), ("heartbeat", True), ("heartbeat", 1.0)],
)
def test_envelope_rejects_what_the_contract_rejects(kind, seq):
    with pytest.raises(ShapeError):
        envelope(kind, seq, {})


def test_total_laps_is_null_until_lap_count_arrives():
    s = FeedState()
    snapshot = session_snapshot()
    del snapshot["LapCount"]
    s.apply_snapshot(snapshot)
    assert shape_session_start(s)["total_laps"] is None
    s.apply("LapCount", {"TotalLaps": 71})
    payload = shape_session_start(s)
    assert payload["total_laps"] == 71
    assert_valid(envelope("session_start", 1, payload, TS))


# --- Track status ------------------------------------------------------------


@pytest.mark.parametrize(
    ("code", "status"),
    [
        ("1", "green"),
        ("2", "yellow"),
        ("4", "safety_car"),
        ("5", "red"),
        ("6", "vsc"),
        ("7", "vsc_ending"),
    ],
)
def test_track_status_codes(state, code, status):
    state.apply("TrackStatus", {"Status": code, "Message": "whatever"})
    payload = shape_track_status(state, TS)
    assert payload == {"recorded_at": "2025-11-09T17:22:31.201Z", "status": status}
    assert_valid(envelope("track_status", 7, payload))


@pytest.mark.parametrize("code", ["3", "99", None])
def test_unknown_track_status_code_raises(code):
    s = FeedState()
    if code is not None:
        s.apply("TrackStatus", {"Status": code})
    with pytest.raises(ShapeError):
        shape_track_status(s, TS)


# --- retired + car_positions -----------------------------------------------


@pytest.mark.parametrize("flag", ["Retired", "Stopped"])
def test_a_retired_or_stopped_car_is_marked_and_sent(state, flag):
    changed = state.apply("TimingData", {"Lines": {"44": {flag: True}}})
    assert 44 in changed  # the change alone is worth an update
    payload = shape_timing_update(state, 44, changed[44], TS)
    assert payload["retired"] is True
    assert_valid(envelope("timing_update", 3, payload, TS))


def compress(data) -> str:
    import base64
    import zlib

    c = zlib.compressobj(wbits=-15)
    raw = c.compress(json.dumps(data).encode()) + c.flush()
    return base64.b64encode(raw).decode()


POSITION_FRAME = {
    "Position": [
        {
            "Timestamp": "2025-11-09T17:20:00.900Z",
            "Entries": {"1": {"Status": "OnTrack", "X": 1, "Y": 1, "Z": 0}},
        },
        {
            "Timestamp": "2025-11-09T17:20:01.150Z",
            "Entries": {
                "4": {"Status": "OnTrack", "X": -3986, "Y": 2210, "Z": 79},
                "1": {"Status": "OnTrack", "X": -4512, "Y": 1873, "Z": 80},
                "5": {"Status": "OffTrack", "X": 2093, "Y": -655, "Z": 70},
                "_x": {"Status": "OnTrack", "X": 0, "Y": 0},
                "9": {"Status": "OnTrack", "X": None, "Y": 3},
            },
        },
    ]
}


def test_car_positions_send_every_sample_oldest_first():
    payload = shape_car_positions(compress(POSITION_FRAME))
    assert payload == {
        "samples": [
            {
                "recorded_at": "2025-11-09T17:20:00.900Z",
                "cars": [{"driver_number": 1, "x": 1, "y": 1, "on_track": True}],
            },
            {
                "recorded_at": "2025-11-09T17:20:01.150Z",
                "cars": [
                    {"driver_number": 1, "x": -4512, "y": 1873, "on_track": True},
                    {"driver_number": 4, "x": -3986, "y": 2210, "on_track": True},
                    {"driver_number": 5, "x": 2093, "y": -655, "on_track": False},
                ],
            },
        ]
    }
    assert_valid(envelope("car_positions", 4, payload, TS))


def test_unusable_samples_are_skipped_not_fatal():
    frame = {
        "Position": [{"Timestamp": "bad", "Entries": {}}, *POSITION_FRAME["Position"]]
    }
    assert len(shape_car_positions(compress(frame))["samples"]) == 2


@pytest.mark.parametrize(
    "bad",
    ["not base64 at all!", compress({"Position": []}), compress({"Other": 1})],
)
def test_unusable_position_frames_are_shape_errors(bad):
    with pytest.raises(ShapeError):
        shape_car_positions(bad)


# --- Session change (qualifying -> race on one connection) -----------------
#
# Modelled on captures/2026-11-01.jsonl: connected during qualifying, and F1
# moved the feed on to the race (SessionInfo Key 11400 -> 11404) with no new
# snapshot. Its resent stints used to merge under qualifying's, so the race
# kept showing qualifying's last SOFT set and lap count.


def _quali_then_race() -> FeedState:
    state = FeedState()
    state.apply_snapshot(
        {
            "SessionInfo": {"Key": 11400, "Name": "Qualifying", "Type": "Qualifying"},
            "TimingData": {"Lines": {"1": {"NumberOfLaps": 21, "Position": "1"}}},
            "TimingAppData": {
                "Lines": {
                    "1": {
                        "Stints": [
                            {"Compound": "SOFT", "TotalLaps": 2},
                            {"Compound": "SOFT", "TotalLaps": 6},
                            {"Compound": "SOFT", "TotalLaps": 1},
                        ]
                    }
                }
            },
            "LapCount": {"CurrentLap": 1},
        }
    )
    state.apply("SessionInfo", {"Key": 11404, "Name": "Race", "Type": "Race"})
    state.apply(
        "TimingAppData",
        {"Lines": {"1": {"Stints": [{"Compound": "MEDIUM", "TotalLaps": 0}]}}},
    )
    state.apply("TimingData", {"Lines": {"1": {"Position": "1", "InPit": False}}})
    return state


def test_a_new_session_drops_the_old_sessions_stints_and_laps():
    state = _quali_then_race()
    update = shape_timing_update(state, 1, LapEvent(), "2026-11-01T19:09:08Z")
    assert update["compound"] == "MEDIUM"
    assert update["tyre_age_laps"] == 0
    assert update["lap_number"] is None
    assert state.topic("LapCount") == {}
    assert state.session_key() == 11404


def test_the_same_session_resent_keeps_its_state():
    state = FeedState()
    state.apply("SessionInfo", {"Key": 11404, "Name": "Race"})
    state.apply("TimingData", {"Lines": {"1": {"NumberOfLaps": 30}}})
    state.apply("SessionInfo", {"Key": 11404, "SessionStatus": "Started"})
    assert state.topic("TimingData")["Lines"]["1"]["NumberOfLaps"] == 30
    assert state.topic("SessionInfo")["Name"] == "Race"


# --- Session status ----------------------------------------------------------


def _race_info(**extra):
    return {
        "Key": 11404,
        "Name": "Race",
        "Type": "Race",
        "StartDate": "2026-11-01T14:00:00",
        "GmtOffset": "-06:00:00",
        **extra,
    }


def test_status_comes_from_the_status_series_red_flag_included():
    state = FeedState()
    state.apply("SessionInfo", _race_info(SessionStatus="Inactive"))
    assert session_status(state) == "inactive"  # no SessionData seen yet
    # As in captures/2026-11-01.jsonl: Aborted and the restart arrive only
    # in SessionData, never in SessionInfo.
    state.apply(
        "SessionData",
        {"StatusSeries": [{"Utc": "2026-11-01T20:03:00Z", "SessionStatus": "Started"}]},
    )
    assert session_status(state) == "started"
    state.apply(
        "SessionData",
        {
            "StatusSeries": {
                "1": {"Utc": "2026-11-01T21:06:02Z", "SessionStatus": "Aborted"}
            }
        },
    )
    assert session_status(state) == "aborted"
    state.apply(
        "SessionData",
        {
            "StatusSeries": {
                "2": {"Utc": "2026-11-01T21:45:00Z", "SessionStatus": "Started"}
            }
        },
    )
    assert session_status(state) == "started"


def test_the_previous_sessions_statuses_are_ignored():
    state = FeedState()
    state.apply("SessionInfo", _race_info(SessionStatus="Inactive"))
    # Qualifying's history, resent with the race's first SessionData.
    state.apply(
        "SessionData",
        {
            "StatusSeries": [
                {"Utc": "2026-10-31T21:00:00Z", "SessionStatus": "Started"},
                {"Utc": "2026-10-31T22:05:00Z", "SessionStatus": "Finalised"},
            ]
        },
    )
    # Nothing from the race yet: it hasn't started.
    assert session_status(state) == "inactive"


def test_an_unknown_status_is_none():
    state = FeedState()
    state.apply("SessionInfo", _race_info(SessionStatus="Mystery"))
    assert session_status(state) is None


def test_a_stale_session_info_status_is_not_trusted_over_the_series():
    # captures/2026-11-01.jsonl, 19:08:59: the race's first SessionInfo says
    # Started, with only qualifying-weekend entries in the series. Lights
    # out is an hour later.
    state = FeedState()
    state.apply("SessionData", {"StatusSeries": []})  # a live feed carries it
    state.apply("SessionInfo", _race_info(SessionStatus="Started"))
    assert session_status(state) == "inactive"
    state.apply(
        "SessionData",
        {"StatusSeries": [{"Utc": "2026-10-31T17:32:52Z", "SessionStatus": "Started"}]},
    )
    assert session_status(state) == "inactive"
    state.apply(
        "SessionData",
        {
            "StatusSeries": {
                "4": {"Utc": "2026-11-01T19:09:00Z", "SessionStatus": "Inactive"}
            }
        },
    )
    assert session_status(state) == "inactive"


def test_without_a_series_session_info_is_used():
    # Archive downloads have no SessionData.
    state = FeedState()
    state.apply("SessionInfo", _race_info(SessionStatus="Started"))
    assert session_status(state) == "started"
