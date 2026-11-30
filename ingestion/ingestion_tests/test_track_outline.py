"""track_outline.py: a clean lap out of archive streams, lookups, the cache,
and the outline reaching the sinks after session_start."""

import io
import json
import math
from datetime import UTC, datetime, timedelta

import pytest
import track_outline
from replay import export_messages
from track_outline import TrackOutlines, clean_laps, is_a_lap

T0 = datetime(2026, 10, 10, 13, 0, tzinfo=UTC)
LAP_S = 90.0


def _stamp(seconds: float) -> str:
    h, rest = divmod(seconds, 3600)
    m, s = divmod(rest, 60)
    return f"{int(h):02d}:{int(m):02d}:{s:06.3f}"


def _place(fraction: float) -> tuple[int, int]:
    """A 4.2 km loop (ellipse 10 000 x 3 500 dm), lap starts at angle 0."""
    a = fraction * math.tau
    return round(10_000 * math.cos(a)), round(3_500 * math.sin(a))


def _streams(laps: float = 4.3, pit_on_lap: int | None = None, gap_on_lap=None):
    """Archive streams for car 1 driving round from t=10 s. Lap counts tick
    over at each line crossing; offset 0 is T0 (the Heartbeat says so)."""
    heartbeat = f'{_stamp(0)}{{"Utc": "{T0.isoformat().replace("+00:00", "Z")}"}}\r\n'
    positions, timing = [], []
    start = 10.0
    t = start
    while t < start + laps * LAP_S:
        fraction = (t - start) / LAP_S
        lap = int(fraction)
        if gap_on_lap == lap and 0.3 < fraction - lap < 0.36:
            t += 0.25
            continue  # a hole of several seconds in the samples
        x, y = _place(fraction)
        at = (T0 + timedelta(seconds=t)).isoformat().replace("+00:00", "Z")
        frame = {
            "Position": [
                {
                    "Timestamp": at,
                    "Entries": {"1": {"Status": "OnTrack", "X": x, "Y": y, "Z": 0}},
                }
            ]
        }
        positions.append(f"{_stamp(t)}{json.dumps(frame)}")
        t += 0.25
    for lap in range(int(laps) + 1):
        at = start + lap * LAP_S
        line = {"NumberOfLaps": lap}
        timing.append(f"{_stamp(at)}{json.dumps({'Lines': {'1': line}})}")
        if pit_on_lap == lap:
            pit = {"Lines": {"1": {"InPit": True}}}
            timing.append(f"{_stamp(at + 40)}{json.dumps(pit)}")
    timing.sort()
    return "\r\n".join(positions), "\r\n".join(timing), heartbeat


def test_clean_laps_start_at_the_line_and_close():
    laps = clean_laps(*_streams())
    # Lap 0 -> 1 was joined at the first count; laps 1-2, 2-3, 3-4 are whole.
    assert len(laps) == 3
    lap = laps[0]
    assert lap.seconds == pytest.approx(LAP_S, abs=0.5)
    assert is_a_lap(lap.points)
    assert math.dist(lap.points[0], _place(0)) < 100


def test_a_lap_with_a_pit_visit_or_a_hole_is_left_out():
    assert len(clean_laps(*_streams(pit_on_lap=2))) == 2
    assert len(clean_laps(*_streams(gap_on_lap=2))) == 2


def test_no_heartbeat_means_no_outline():
    positions, timing, _ = _streams()
    with pytest.raises(track_outline.ShapeError):
        clean_laps(positions, timing, "")


class FakeArchive:
    """An archive with Singapore 2026: qualifying not published yet, the
    race has a lap."""

    def __init__(self):
        self.paths = []
        positions, timing, heartbeat = _streams()
        self.files = {
            "2026/Index.json": json.dumps(
                {
                    "Meetings": [
                        {
                            "Name": "Singapore Grand Prix",
                            "Circuit": {"Key": 61, "ShortName": "Singapore"},
                            "Sessions": [
                                {"Name": "Race", "Path": "2026/sg/race/"},
                                {"Name": "Qualifying", "Path": "2026/sg/quali/"},
                            ],
                        }
                    ]
                }
            ),
            "2026/sg/race/Position.z.jsonStream": positions,
            "2026/sg/race/TimingData.jsonStream": timing,
            "2026/sg/race/Heartbeat.jsonStream": heartbeat,
        }

    def __call__(self, path):
        self.paths.append(path)
        if path not in self.files:
            raise track_outline.requests.HTTPError(f"403 for {path}")
        return self.files[path]


def test_lookup_tries_qualifying_first_then_caches(tmp_path):
    archive = FakeArchive()
    outlines = TrackOutlines(tmp_path, fetch=archive)
    found = outlines.lookup(2026, "Singapore Grand Prix", circuit_key=61)
    assert found["circuit"] == "Singapore" and found["circuit_key"] == 61
    assert "Race" in found["source"]
    assert found["lap_ms"] == pytest.approx(LAP_S * 1000, abs=500)
    assert all(isinstance(c, int) for p in found["points"] for c in p)
    # Qualifying was asked for first (and isn't there yet).
    assert archive.paths[1].startswith("2026/sg/quali/")
    assert (tmp_path / "2026-circuit-61.json").exists()
    assert (tmp_path / "2026-singapore-grand-prix.json").exists()

    # A second lookup, or one by name only, reads the file: no downloads.
    again = TrackOutlines(tmp_path, fetch=lambda p: pytest.fail(f"fetched {p}"))
    assert again.lookup(2026, "Singapore Grand Prix", 61)["points"] == found["points"]
    assert again.lookup(2026, "Singapore Grand Prix")["points"] == found["points"]
    # Next season, before the archive has it, last year's map is used.
    assert again.lookup(2027, "Singapore Grand Prix", 61)["season"] == 2027


def test_failed_lookups_are_not_retried_and_never_raise(tmp_path):
    calls = []

    def broken(path):
        calls.append(path)
        raise SystemExit("F1 archive refused the token (401).")

    outlines = TrackOutlines(tmp_path, fetch=broken)
    assert outlines.lookup(2026, "Nowhere Grand Prix") is None
    assert outlines.lookup(2026, "Nowhere Grand Prix") is None
    assert len(calls) == 1


def test_off_switch(monkeypatch):
    monkeypatch.setenv("TRACK_OUTLINES", "off")
    assert track_outline.from_env() is None


def _capture():
    def line(recv, topic, payload):
        return {"recv": recv, "kind": "feed", "msg": [topic, payload, recv]}

    return [
        line(
            "2026-10-11T12:00:00+00:00",
            "SessionInfo",
            {
                "Name": "Race",
                "Type": "Race",
                "Meeting": {
                    "Name": "Singapore Grand Prix",
                    "Circuit": {"Key": 61, "ShortName": "Singapore"},
                },
                "Path": "2026/sg/race/",
            },
        ),
        line(
            "2026-10-11T12:00:01+00:00",
            "DriverList",
            {"1": {"RacingNumber": "1", "Tla": "VER"}},
        ),
    ]


def test_an_export_carries_the_outline_right_after_session_start(tmp_path):
    out = io.StringIO()
    outlines = TrackOutlines(tmp_path, fetch=FakeArchive())
    export_messages(_capture(), out, outlines=outlines)
    kinds = [json.loads(m)["type"] for m in out.getvalue().splitlines()]
    assert kinds[:2] == ["session_start", "track_outline"]


def test_an_export_without_outlines_has_none():
    out = io.StringIO()
    export_messages(_capture(), out)
    assert "track_outline" not in out.getvalue()


def test_no_token_and_no_credentials_means_no_download_and_no_prompt(
    tmp_path, monkeypatch
):
    monkeypatch.delenv("F1_USERNAME", raising=False)
    monkeypatch.setattr(track_outline, "_can_sign_in_quietly", lambda: False)
    import replay

    monkeypatch.setattr(
        replay, "_authed_session", lambda: pytest.fail("tried to sign in")
    )
    assert TrackOutlines(tmp_path).lookup(2026, "Singapore Grand Prix", 61) is None
