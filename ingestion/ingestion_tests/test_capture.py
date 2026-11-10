import json
from datetime import UTC, datetime

from capture import CaptureWriter


class Clock:
    def __init__(self, t):
        self.t = t

    def __call__(self):
        return self.t


def lines(path):
    return [json.loads(x) for x in path.read_text().splitlines()]


def test_feed_and_snapshot_are_written_as_json_lines(tmp_path):
    clock = Clock(datetime(2026, 11, 1, 20, 0, tzinfo=UTC))
    w = CaptureWriter(tmp_path, now=clock, disk_free=lambda p: 10**12)
    w.snapshot({"TrackStatus": {"Status": "1"}})
    w.feed(["TimingData", {"Lines": {"1": {"Position": "1"}}}, "2026-11-01T20:00:00Z"])
    w.feed(["CarData.z", "7ZbBbsIwDIa...", "2026-11-01T20:00:00.25Z"])
    w.close()

    out = lines(tmp_path / "2026-11-01.jsonl")
    assert [x["kind"] for x in out] == ["snapshot", "feed", "feed"]
    assert out[1]["msg"][0] == "TimingData"
    assert out[2]["msg"][1] == "7ZbBbsIwDIa..."  # .z stays compressed, as sent
    assert out[0]["recv"].startswith("2026-11-01T20:00:00")


def test_new_file_each_utc_day(tmp_path):
    clock = Clock(datetime(2026, 11, 1, 23, 59, tzinfo=UTC))
    w = CaptureWriter(tmp_path, now=clock, disk_free=lambda p: 10**12)
    w.feed(["Heartbeat", {}, "x"])
    clock.t = datetime(2026, 11, 2, 0, 1, tzinfo=UTC)
    w.feed(["Heartbeat", {}, "y"])
    w.close()
    assert len(lines(tmp_path / "2026-11-01.jsonl")) == 1
    assert len(lines(tmp_path / "2026-11-02.jsonl")) == 1


def test_low_disk_stops_capture_without_raising(tmp_path):
    w = CaptureWriter(tmp_path, min_free_bytes=100, disk_free=lambda p: 50)
    w.feed(["Heartbeat", {}, "x"])  # opens the file, sees low disk, disables
    w.feed(["Heartbeat", {}, "y"])
    w.close()
    assert w.enabled is False
    assert len((tmp_path).glob("*.jsonl").__next__().read_text().splitlines()) == 1


def test_unwritable_payload_is_swallowed(tmp_path):
    w = CaptureWriter(tmp_path, disk_free=lambda p: 10**12)

    class Weird:
        def __str__(self):
            raise RuntimeError("cannot serialise")

    w.feed(["X", Weird(), "z"])  # must not raise
    w.feed(["Heartbeat", {}, "ok"])
    w.close()
    assert w.enabled is True
