import json

import pytest
from backend_link import BackendLink
from pipeline import Pipeline
from replay import archive_lines, parse_stream, replay
from test_shaping import POSITION_FRAME, VALIDATOR, compress, session_snapshot

SESSION = {
    "season": 2025,
    "event_name": "Test GP",
    "session_type": "R",
    "source": "test",
    "drivers": [{"driver_number": 1}],
}


class FakeSocket:
    """Acks everything (or nacks / fails on cue) and records what was sent."""

    def __init__(self, link, script=None, fail_after=None, nack=()):
        self.link = link
        self.sent = []
        self.fail_after = fail_after
        self.nack = set(nack)
        self.script = script  # called after each send, e.g. to stop the link

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return False

    def send(self, text):
        if self.fail_after is not None and len(self.sent) >= self.fail_after:
            raise ConnectionError("socket dropped")
        message = json.loads(text)
        assert not list(VALIDATOR.iter_errors(message)), message
        self.sent.append(message)
        self._last = message

    def recv(self, timeout=None):
        m = self._last
        if self.script:
            self.script(self)
        if m["type"] in self.nack:
            return json.dumps(
                {"v": 1, "type": "nack", "seq": m["seq"], "reason": "failed_validation"}
            )
        return json.dumps({"v": 1, "type": "ack", "seq": m["seq"]})


def make_link(sockets, **kwargs):
    link = BackendLink("ws://test/ingest", sleep=lambda s: None, **kwargs)
    queue = list(sockets)

    def connect(url, **_):
        return queue.pop(0)(link)

    link._connect = connect
    return link


def stop_when_empty(sock):
    if sock.link.pending() <= 1 and sock.link._queue.empty():
        sock.link._stop.set()


def timing(n):
    return {
        "driver_number": n,
        "recorded_at": "2025-11-09T17:00:00.000Z",
        "lap_number": 1,
        "position": 1,
        "sector": None,
        "sector_time_ms": None,
        "lap_time_ms": None,
        "gap_to_leader_ms": 0,
        "compound": None,
        "tyre_age_laps": None,
        "pit_in": False,
        "pit_out": False,
    }


def test_session_start_goes_first_and_seq_starts_at_one():
    sock = None

    def factory(link):
        nonlocal sock
        sock = FakeSocket(link, script=stop_when_empty)
        return sock

    link = make_link([factory])
    link.set_session(SESSION)
    for n in (1, 4, 44):
        link.submit_timing(timing(n))
    link.run(max_connections=1)

    assert [m["type"] for m in sock.sent] == [
        "session_start",
        "timing_update",
        "timing_update",
        "timing_update",
    ]
    assert [m["seq"] for m in sock.sent] == [1, 2, 3, 4]
    assert link.stats["acked_timing_update"] == 3
    assert link.pending() == 0


def test_updates_before_any_session_are_dropped():
    link = make_link([])
    link.submit_timing(timing(1))
    assert link.pending() == 0
    assert link.stats["dropped_no_session"] == 1


def test_full_queue_drops_the_oldest():
    link = make_link([], max_queue=2)
    link.set_session(SESSION)
    for n in (1, 2, 3):
        link.submit_timing(timing(n))
    assert link.stats["dropped_queue_full"] == 1
    assert [link._queue.get_nowait()["driver_number"] for _ in range(2)] == [2, 3]


def test_reconnect_resends_session_and_the_update_that_was_in_flight():
    socks = []

    def dropping(link):
        socks.append(
            FakeSocket(link, fail_after=2)
        )  # session_start + 1 update, then dies
        return socks[-1]

    def healthy(link):
        socks.append(FakeSocket(link, script=stop_when_empty))
        return socks[-1]

    link = make_link([dropping, healthy])
    link.set_session(SESSION)
    for n in (1, 4, 44):
        link.submit_timing(timing(n))
    link.run(max_connections=2)

    first, second = socks
    assert [m["payload"].get("driver_number") for m in first.sent] == [None, 1]
    # New connection: seq restarts, session_start first, the lost update (4) is resent.
    assert [m["seq"] for m in second.sent] == [1, 2, 3]
    assert second.sent[0]["type"] == "session_start"
    assert [m["payload"]["driver_number"] for m in second.sent[1:]] == [4, 44]
    assert link.stats["reconnects"] == 1


def test_idle_link_sends_heartbeats():
    sock = None

    def factory(link):
        nonlocal sock

        def stop_after_two_heartbeats(s):
            if sum(m["type"] == "heartbeat" for m in s.sent) >= 2:
                link._stop.set()

        sock = FakeSocket(link, script=stop_after_two_heartbeats)
        return sock

    link = make_link([factory], heartbeat_s=0.01)
    link.set_session(SESSION)
    link.run(max_connections=1)
    assert [m["type"] for m in sock.sent] == ["session_start", "heartbeat", "heartbeat"]


def test_session_change_is_sent_on_the_open_connection():
    sock = None

    def factory(link):
        nonlocal sock

        def change_once(s):
            if len(s.sent) == 2:
                link.set_session({**SESSION, "event_name": "Next GP"})
            stop_when_empty(s)

        sock = FakeSocket(link, script=change_once)
        return sock

    link = make_link([factory])
    link.set_session(SESSION)
    link.submit_timing(timing(1))
    link.submit_timing(timing(2))
    link.run(max_connections=1)
    starts = [
        m["payload"]["event_name"] for m in sock.sent if m["type"] == "session_start"
    ]
    assert starts == ["Test GP", "Next GP"]


def test_nacks_are_counted_and_do_not_stop_the_link():
    sock = None

    def factory(link):
        nonlocal sock
        sock = FakeSocket(link, script=stop_when_empty, nack={"timing_update"})
        return sock

    link = make_link([factory])
    link.set_session(SESSION)
    link.submit_timing(timing(1))
    link.submit_timing(timing(2))
    link.run(max_connections=1)
    assert link.stats["nacked_timing_update"] == 2
    assert link.pending() == 0


def track(status, at="2025-11-09T17:04:58.190Z"):
    return {"recorded_at": at, "status": status}


def test_track_status_follows_session_start_and_is_never_dropped():
    sock = None

    def factory(link):
        nonlocal sock
        sock = FakeSocket(link, script=stop_when_empty)
        return sock

    link = make_link([factory], max_queue=1)
    link.set_session(SESSION)
    link.submit_track_status(track("safety_car"))
    for n in (1, 2, 3):  # overflows the timing queue
        link.submit_timing(timing(n))
    link.run(max_connections=1)
    assert [m["type"] for m in sock.sent] == [
        "session_start",
        "track_status",
        "timing_update",
    ]
    assert link.stats["acked_track_status"] == 1


def test_reconnect_resends_the_whole_track_status_history():
    socks = []

    def dropping(link):
        socks.append(FakeSocket(link, fail_after=3))
        return socks[-1]

    def healthy(link):
        socks.append(FakeSocket(link, script=stop_when_empty))
        return socks[-1]

    link = make_link([dropping, healthy])
    link.set_session(SESSION)
    link.submit_track_status(track("safety_car", "2025-11-09T17:04:58.190Z"))
    link.submit_track_status(track("green", "2025-11-09T17:11:42.000Z"))
    link.submit_timing(timing(1))
    link.run(max_connections=2)

    def statuses(sock):
        return [
            m["payload"]["status"] for m in sock.sent if m["type"] == "track_status"
        ]

    assert statuses(socks[0]) == ["safety_car", "green"]
    assert statuses(socks[1]) == ["safety_car", "green"]
    assert socks[1].sent[0]["type"] == "session_start"


def test_a_new_session_starts_a_new_track_status_history():
    link = make_link([])
    link.set_session(SESSION)
    link.submit_track_status(track("red"))
    link.set_session({**SESSION, "total_laps": 60})  # same session, updated
    assert len(link._track) == 1
    link.set_session({**SESSION, "event_name": "Next GP"})
    assert link._track == []


def test_track_status_before_the_first_session_waits_for_it():
    # F1 sends TrackStatus before DriverList, so before there is a session.
    sock = None

    def factory(link):
        nonlocal sock
        sock = FakeSocket(link, script=stop_when_empty)
        return sock

    link = make_link([factory])
    link.submit_track_status(track("safety_car"))
    link.set_session(SESSION)
    link.submit_timing(timing(1))
    link.run(max_connections=1)
    assert [m["type"] for m in sock.sent] == [
        "session_start",
        "track_status",
        "timing_update",
    ]
    assert link.stats["dropped_no_session"] == 0


# --- Pipeline and replay ---------------------------------------------------


class RecordingSink:
    def __init__(self):
        self.sessions = []
        self.updates = []
        self.track = []
        self.race_control = []
        self.weather = []

    def set_session(self, payload):
        self.sessions.append(payload)

    def submit_timing(self, payload):
        self.updates.append(payload)

    def submit_track_status(self, payload):
        self.track.append(payload)

    def submit_race_control(self, payload):
        self.race_control.append(payload)

    def set_weather(self, payload):
        self.weather.append(payload)


def test_a_reconnect_snapshot_is_stamped_on_f1s_clock():
    # Qatar 2026: F1 dropped the connection at 16:40:12. Stamped with the
    # wall clock (about 2 s ahead of F1's timestamps), the new snapshot
    # looked newer than the frames after it, and the backend nacked each
    # car's next update as going back in time.
    sink = RecordingSink()
    p = Pipeline(sink)
    p.snapshot(session_snapshot())
    p.frame(
        "TimingData",
        {"Lines": {"44": {"Sectors": {"1": {"Value": "35.877"}}}}},
        "2025-11-09T17:30:00Z",
    )
    before = len(sink.updates)

    again = session_snapshot()
    again["Heartbeat"] = {"Utc": "2025-11-09T17:29:50.1234567Z"}
    p.snapshot(again)

    # The newest F1 time seen beats the snapshot's older heartbeat.
    stamps = {u["recorded_at"] for u in sink.updates[before:]}
    assert stamps == {"2025-11-09T17:30:00.000Z"}


def test_a_first_snapshot_is_stamped_with_its_heartbeat():
    sink = RecordingSink()
    p = Pipeline(sink)
    snap = session_snapshot()
    snap["Heartbeat"] = {"Utc": "2025-11-09T17:00:00Z"}
    p.snapshot(snap)
    assert {u["recorded_at"] for u in sink.updates} == {"2025-11-09T17:00:00.000Z"}


def test_pipeline_sends_session_once_and_updates_per_change():
    sink = RecordingSink()
    p = Pipeline(sink)
    p.snapshot(session_snapshot())
    assert len(sink.sessions) == 1
    assert {u["driver_number"] for u in sink.updates} == {4, 44}

    # A running-order change in DriverList is not a new session.
    p.frame("DriverList", {"44": {"Line": 3}})
    p.frame(
        "TimingData",
        {"Lines": {"44": {"Sectors": {"1": {"Value": "35.877"}}}}},
        "2025-11-09T17:30:00Z",
    )
    assert len(sink.sessions) == 1
    assert sink.updates[-1]["sector"] == 2
    assert sink.updates[-1]["recorded_at"] == "2025-11-09T17:30:00.000Z"

    # Total laps changing (e.g. a shortened race) is.
    p.frame("LapCount", {"TotalLaps": 60})
    assert [s["total_laps"] for s in sink.sessions] == [71, 60]


def test_pipeline_waits_for_a_complete_session():
    sink = RecordingSink()
    p = Pipeline(sink)
    p.frame("SessionInfo", session_snapshot()["SessionInfo"])
    assert sink.sessions == []  # no DriverList yet
    p.frame("DriverList", session_snapshot()["DriverList"])
    assert len(sink.sessions) == 1


def test_parse_archive_stream():
    text = '00:00:01.250{"Lines": {"1": {"Position": "1"}}}\r\n00:01:00.000{"TotalLaps": 71}\r\nbad\r\n'
    frames = list(parse_stream(text))
    assert [(o.total_seconds(), p) for o, p in frames] == [
        (1.25, {"Lines": {"1": {"Position": "1"}}}),
        (60.0, {"TotalLaps": 71}),
    ]


def test_archive_lines_use_heartbeat_for_real_utc():
    streams = {
        "Heartbeat": '00:00:10.000{"Utc": "2025-11-09T16:00:10.000Z"}\r\n',
        "LapCount": '00:00:05.000{"CurrentLap": 1}\r\n',
        "TimingData": '00:00:02.500{"Lines": {}}\r\n',
    }
    lines = archive_lines(2025, streams)
    # Heartbeat is kept too, as in a live capture.
    assert [line["msg"][0] for line in lines] == ["TimingData", "LapCount", "Heartbeat"]
    assert lines[0]["recv"] == "2025-11-09T16:00:02.500000+00:00"
    assert lines[0]["msg"][2] == "2025-11-09T16:00:02.500Z"
    assert lines[1]["msg"][2] == "2025-11-09T16:00:05.000Z"


def test_compressed_topics_stay_compressed_and_replay_safely():
    streams = {
        "LapCount": '00:00:05.000{"CurrentLap": 1}\r\n',
        "Position.z": '00:00:03.000"7ZK9CsIwEIBfJdzcIXdJ2zRbB0EQHHR1KVowYH9o"\r\n',
    }
    lines = archive_lines(2025, streams, ["LapCount", "Position.z"])
    assert [line["msg"][0] for line in lines] == ["Position.z", "LapCount"]
    assert lines[0]["msg"][1] == "7ZK9CsIwEIBfJdzcIXdJ2zRbB0EQHHR1KVowYH9o"
    # The default is every topic, .z streams included.
    assert [line["msg"][0] for line in archive_lines(2025, streams)] == [
        "Position.z",
        "LapCount",
    ]
    # The pipeline passes over a .z frame without shaping or failing.
    sink = RecordingSink()
    pipeline = Pipeline(sink)
    pipeline.frame("Position.z", lines[0]["msg"][1])
    assert sink.updates == []


def _fake_archive(monkeypatch, missing):
    """download_archive against an archive that answers 403 for `missing`."""
    import replay as replay_module
    import requests

    def get(_session, path):
        topic = path.removesuffix(".jsonStream")
        if topic in missing:
            raise requests.HTTPError(f"403 Client Error: Forbidden for url: {path}")
        return f'00:00:01.000{{"{topic}": 1}}\r\n'

    monkeypatch.setattr(replay_module, "_authed_session", lambda: None)
    monkeypatch.setattr(replay_module, "find_session_path", lambda *_: "")
    monkeypatch.setattr(replay_module, "_get", get)
    return replay_module.download_archive


def test_archive_qualifying_downloads_without_a_lap_count(monkeypatch):
    # Qualifying and practice: the archive has no LapCount stream.
    download = _fake_archive(monkeypatch, {"LapCount", "Heartbeat"})
    topics = {line["msg"][0] for line in download(2026, "Test GP", "Qualifying")}
    assert "LapCount" not in topics
    assert {"SessionInfo", "DriverList", "TimingData"} <= topics


def test_archive_downloads_every_topic_by_default(monkeypatch):
    import replay as replay_module

    # The track map is drawn from Position.z; a file without it has no map.
    download = _fake_archive(monkeypatch, {"WeatherData"})
    topics = {line["msg"][0] for line in download(2026, "Test GP", "Race")}
    assert set(replay_module.ARCHIVE_TOPICS) - {"WeatherData"} == topics
    # Optional: a stream the archive lacks is skipped, not fatal.
    assert "WeatherData" not in topics


def test_archive_skips_optional_topics_on_request_only(monkeypatch):
    download = _fake_archive(monkeypatch, set())
    topics = {
        line["msg"][0] for line in download(2026, "Test GP", "Race", skip=["CarData.z"])
    }
    assert "CarData.z" not in topics and "Position.z" in topics
    with pytest.raises(SystemExit, match="required"):
        download(2026, "Test GP", "Race", skip=["TimingData"])


def test_archive_still_requires_the_other_topics(monkeypatch):
    import requests

    download = _fake_archive(monkeypatch, {"TimingData"})
    with pytest.raises(requests.HTTPError):
        download(2026, "Test GP", "Race")


def test_archive_lines_without_heartbeat_fall_back():
    lines = archive_lines(2025, {"LapCount": '00:00:05.000{"CurrentLap": 1}\r\n'})
    assert lines[0]["recv"] == "2025-01-01T00:00:05+00:00"
    assert lines[0]["msg"][2] is None


def test_replay_paces_from_the_chosen_lap():
    snap = session_snapshot()
    lines = [
        {
            "recv": "2025-01-01T00:00:00+00:00",
            "kind": "snapshot",
            "msg": {k: v for k, v in snap.items() if k != "LapCount"},
        },
        {
            "recv": "2025-01-01T00:10:00+00:00",
            "kind": "feed",
            "msg": ["LapCount", {"CurrentLap": 1, "TotalLaps": 71}, None],
        },
        {
            "recv": "2025-01-01T00:10:20+00:00",
            "kind": "feed",
            "msg": ["TimingData", {"Lines": {"4": {"Position": "2"}}}, None],
        },
        {
            "recv": "2025-01-01T00:10:30+00:00",
            "kind": "feed",
            "msg": ["CarData.z", "abc", None],
        },
        {"recv": "bad", "kind": "other", "msg": None},
    ]
    sink = RecordingSink()
    waits = []
    fed = replay(lines, Pipeline(sink), speed=10, from_lap=1, sleep=waits.append)
    assert fed == 4
    # The 10 minutes before lap 1 were not waited out; 20 s and 10 s at 10x were.
    assert waits == pytest.approx([2.0, 1.0])
    assert sink.sessions[-1]["total_laps"] == 71


def test_pipeline_sends_track_status_only_when_it_changes():
    sink = RecordingSink()
    p = Pipeline(sink)
    p.snapshot(
        {**session_snapshot(), "TrackStatus": {"Status": "1", "Message": "AllClear"}}
    )
    p.frame(
        "TrackStatus",
        {"Status": "4", "Message": "SCDeployed"},
        "2025-11-09T17:04:58.19Z",
    )
    p.frame(
        "TrackStatus", {"Message": "SCDeployed"}, "2025-11-09T17:05:00Z"
    )  # no change
    p.frame("TrackStatus", {"Status": "3"}, "2025-11-09T17:06:00Z")  # unknown: dropped
    p.frame(
        "TrackStatus", {"Status": "1", "Message": "AllClear"}, "2025-11-09T17:11:42Z"
    )
    assert [(t["status"], t["recorded_at"]) for t in sink.track[1:]] == [
        ("safety_car", "2025-11-09T17:04:58.190Z"),
        ("green", "2025-11-09T17:11:42.000Z"),
    ]
    assert sink.track[0]["status"] == "green"
    assert p.stats["shape_errors"] == 1


def positions(*xs):
    return {
        "samples": [
            {
                "recorded_at": f"2025-11-09T17:20:0{i}.000Z",
                "cars": [{"driver_number": 1, "x": x, "y": 0, "on_track": True}],
            }
            for i, x in enumerate(xs)
        ]
    }


def test_buffered_position_samples_go_out_together_in_order():
    sock = None

    def factory(link):
        nonlocal sock

        def stop_after_positions(s):
            if s._last["type"] == "car_positions":
                s.link._stop.set()

        sock = FakeSocket(link, script=stop_after_positions)
        return sock

    link = make_link([factory])
    link.set_session(SESSION)
    link.submit_positions(positions(1, 2))
    link.submit_positions(positions(3))
    link.run(max_connections=1)

    sent = [m for m in sock.sent if m["type"] == "car_positions"]
    assert len(sent) == 1
    assert [s["cars"][0]["x"] for s in sent[0]["payload"]["samples"]] == [1, 2, 3]
    assert sock.sent[0]["type"] == "session_start"


def test_a_slow_backend_keeps_only_the_newest_samples():
    from backend_link import MAX_POSITION_SAMPLES

    link = make_link([])
    link.set_session(SESSION)
    link.submit_positions(positions(*range(MAX_POSITION_SAMPLES + 5)))
    assert len(link._positions) == MAX_POSITION_SAMPLES
    assert link._positions[0]["cars"][0]["x"] == 5
    assert link.stats["position_samples_dropped"] == 5


def test_positions_before_a_session_are_dropped():
    link = make_link([])
    link.submit_positions(positions(1))
    assert link._positions == []


def test_pipeline_sends_positions_only_once_the_session_started():
    sink = RecordingSink()
    sink.positions = []
    sink.submit_positions = sink.positions.append
    p = Pipeline(sink)
    p.frame("Position.z", compress(POSITION_FRAME))
    assert sink.positions == []
    p.snapshot(session_snapshot())
    p.frame("Position.z", compress(POSITION_FRAME))
    assert [c["driver_number"] for c in sink.positions[0]["samples"][-1]["cars"]] == [
        1,
        4,
        5,
    ]
    p.frame("Position.z", "garbage")
    assert len(sink.positions) == 1 and p.stats["shape_errors"] == 1


def test_a_new_session_waits_for_the_old_sessions_updates():
    """Qualifying's queued timing goes out under qualifying, not the race
    (a --speed 0 replay moves from one to the other with updates queued)."""
    import time

    sockets = []

    class SlowSocket(FakeSocket):
        # A real backend takes a moment per ack: the queue is still full
        # when the session changes.
        def recv(self, timeout=None):
            time.sleep(0.02)
            return super().recv(timeout)

    def factory(link):
        sock = SlowSocket(link)
        sockets.append(sock)
        return sock

    link = make_link([factory])
    link.set_session({**SESSION, "session_type": "Q"})
    for n in range(5):
        link.submit_timing(timing(1))
    link.start()
    assert link.connected.wait(5)
    link.set_session(SESSION)  # the race
    for _ in range(500):
        sent = sockets[0].sent if sockets else []
        if link.pending() == 0 and sum(m["type"] == "session_start" for m in sent) == 2:
            break
        time.sleep(0.01)
    link.stop()

    kinds = [
        (m["type"], m["payload"].get("session_type"))
        for m in sockets[0].sent
        if m["type"] in ("session_start", "timing_update")
    ]
    assert kinds == [("session_start", "Q")] + [("timing_update", None)] * 5 + [
        ("session_start", "R")
    ]


def test_a_session_change_while_disconnected_does_not_wait():
    import time

    link = make_link([])
    link.set_session({**SESSION, "session_type": "Q"})
    link.submit_timing(timing(1))
    started = time.monotonic()
    link.set_session(SESSION)
    assert time.monotonic() - started < 1


def test_replay_calls_backpressure_after_every_frame():
    from replay import replay as run_replay

    calls = []

    class Sink:
        def set_session(self, p): ...
        def submit_timing(self, p): ...
        def submit_track_status(self, p): ...
        def submit_positions(self, p): ...
        def submit_race_control(self, p): ...
        def set_weather(self, p): ...

    lines = [
        {
            "recv": "2025-11-09T17:00:00+00:00",
            "kind": "feed",
            "msg": ["Heartbeat", {}, None],
        }
    ] * 3
    fed = run_replay(
        lines, Pipeline(Sink()), speed=0, backpressure=lambda: calls.append(1)
    )
    assert fed == 3 and len(calls) == 3


# --- Race control and weather -------------------------------------------------

BLUE = {
    "Utc": "2025-11-09T17:50:24",
    "Lap": 35,
    "Category": "Flag",
    "Flag": "BLUE",
    "Scope": "Driver",
    "RacingNumber": "44",
    "Message": "WAVED BLUE FLAG FOR CAR 44 (HAM) TIMED AT 14:50:23",
}


def test_pipeline_sends_flags_and_weather_changes():
    sink = RecordingSink()
    p = Pipeline(sink)
    p.snapshot(session_snapshot())
    p.frame("RaceControlMessages", {"Messages": {"3": BLUE}})
    p.frame(
        "RaceControlMessages",
        {
            "Messages": {
                "4": {"Utc": "2025-11-09T17:51:00", "Category": "Other", "Message": "x"}
            }
        },
    )
    assert [m["flag"] for m in sink.race_control] == ["blue"]
    assert sink.race_control[0]["driver_number"] == 44
    for m in sink.race_control:
        assert not list(
            VALIDATOR.iter_errors(
                {
                    "v": 1,
                    "type": "race_control",
                    "seq": 1,
                    "sent_at": "2025-11-09T17:50:24.000Z",
                    "payload": m,
                }
            )
        )

    reading = {
        "AirTemp": "11.6",
        "TrackTemp": "13.1",
        "Humidity": "37.9",
        "Pressure": "945.0",
        "Rainfall": "0",
        "WindDirection": "204",
        "WindSpeed": "1.4",
    }
    p.frame("WeatherData", reading, "2025-11-09T17:51:00.000Z")
    p.frame("WeatherData", reading, "2025-11-09T17:52:00.000Z")  # same: not resent
    assert len(sink.weather) == 1
    w = sink.weather[0]
    assert (
        w["air_temp_c"],
        w["track_temp_c"],
        w["rainfall"],
        w["wind_direction_deg"],
    ) == (11.6, 13.1, False, 204)
    assert not list(
        VALIDATOR.iter_errors(
            {
                "v": 1,
                "type": "weather",
                "seq": 1,
                "sent_at": "2025-11-09T17:51:00.000Z",
                "payload": w,
            }
        )
    )
    p.frame("WeatherData", {"TrackTemp": "14.0", "Rainfall": "1"})
    assert len(sink.weather) == 2 and sink.weather[1]["rainfall"] is True


def test_link_resends_flags_and_weather_on_every_connection():
    link = make_link([FakeSocket, FakeSocket])
    link.set_session(SESSION)
    link.submit_race_control(
        {
            "recorded_at": "2025-11-09T17:50:24.000Z",
            "flag": "blue",
            "scope": "driver",
            "sector": None,
            "driver_number": 1,
            "lap": 35,
            "message": "BLUE",
        }
    )
    link.set_weather(
        {
            "recorded_at": "2025-11-09T17:50:24.000Z",
            "air_temp_c": 20.0,
            "track_temp_c": 30.0,
            "humidity_pct": 50.0,
            "pressure_hpa": 1000.0,
            "rainfall": False,
            "wind_speed_ms": 1.0,
            "wind_direction_deg": 90,
        }
    )
    sockets = []

    def first(link_):
        sock = FakeSocket(link_, fail_after=3)  # session, flag, weather, then drop
        sockets.append(sock)
        return sock

    def second(link_):
        sock = FakeSocket(
            link_, script=lambda s: s.link._stop.set() if len(s.sent) >= 3 else None
        )
        sockets.append(sock)
        return sock

    link._connect = lambda url, **_: (first if not sockets else second)(link)
    link.run(max_connections=2)
    for sock in sockets:
        assert [m["type"] for m in sock.sent][:3] == [
            "session_start",
            "race_control",
            "weather",
        ]


def _outline(event="Test GP"):
    from pathlib import Path

    example = Path(__file__).parents[2] / "contracts/examples/track_outline.json"
    payload = json.loads(example.read_text())["payload"]
    return {**payload, "season": 2025, "event_name": event}


def test_link_sends_the_outline_after_every_session_start():
    link = make_link([FakeSocket, FakeSocket])
    link.set_session(SESSION)
    link.set_track_outline(_outline())
    sockets = []

    def connect(link_, stop_at):
        sock = FakeSocket(
            link_,
            script=lambda s: s.link._stop.set() if len(s.sent) >= stop_at else None,
        )
        sockets.append(sock)
        return sock

    link._connect = lambda url, **_: connect(link, 2)
    link.run(max_connections=1)
    # A new connection sends it again, after its own session_start.
    link._stop.clear()
    link.run(max_connections=1)
    for sock in sockets:
        assert [m["type"] for m in sock.sent][:2] == ["session_start", "track_outline"]

    # Another session of the same event keeps it; another event drops it.
    link.set_session({**SESSION, "session_type": "Q"})
    assert link._track_outline is not None
    link.set_session({**SESSION, "event_name": "Other GP"})
    assert link._track_outline is None
