"""replay.py export: capture lines -> contract messages in a file."""

import io
import json

from replay import export_messages


def _line(recv, topic, payload):
    return {"recv": recv, "kind": "feed", "msg": [topic, payload, recv]}


def _capture():
    return [
        # Flag change before there is a session: held, not dropped.
        _line("2026-11-22T04:00:00+00:00", "TrackStatus", {"Status": "1"}),
        _line(
            "2026-11-22T04:00:01+00:00",
            "SessionInfo",
            {
                "Key": 1,
                "Name": "Race",
                "Type": "Race",
                "Meeting": {"Name": "Las Vegas Grand Prix"},
                "Path": "2026/2026-11-22_Las_Vegas_Grand_Prix/2026-11-22_Race/",
            },
        ),
        _line(
            "2026-11-22T04:00:02+00:00",
            "DriverList",
            {"1": {"RacingNumber": "1", "Tla": "VER"}},
        ),
        _line("2026-11-22T04:00:03+00:00", "LapCount", {"TotalLaps": 50}),
        _line(
            "2026-11-22T04:02:00+00:00",
            "TimingData",
            {"Lines": {"1": {"Position": "1", "NumberOfLaps": 1}}},
        ),
    ]


def test_export_writes_envelopes_in_backend_order():
    out = io.StringIO()
    sink = export_messages(_capture(), out)
    messages = [json.loads(line) for line in out.getvalue().splitlines()]
    kinds = [m["type"] for m in messages]

    assert kinds[0] == "session_start"
    assert "track_status" in kinds
    assert kinds.index("track_status") > 0
    assert kinds[-1] == "timing_update"
    assert [m["seq"] for m in messages] == list(range(1, len(messages) + 1))
    assert all(m["v"] == 1 for m in messages)
    # sent_at is the capture's time, not now: the file keeps the timeline.
    assert messages[-1]["sent_at"].startswith("2026-11-22T04:02:00")
    assert sink.stats["timing_update"] == 1


def test_export_can_leave_out_positions():
    out = io.StringIO()
    sink = export_messages(_capture(), out, positions=False)
    sink.submit_positions({"samples": [{"recorded_at": "x", "cars": []}]})
    assert sink.stats["car_positions"] == 0
