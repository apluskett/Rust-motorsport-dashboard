import threading

import pytest
from supervisor import (
    Activity,
    Backoff,
    Deadman,
    RunResult,
    Stats,
    TimedOut,
    format_summary,
    is_stale,
    run_with_timeout,
    stop_with_timeout,
    supervise,
    watch,
)


class FakeClock:
    def __init__(self, t=0.0):
        self.t = t

    def __call__(self):
        return self.t

    def sleep(self, s):
        self.t += s


# --- Backoff ---------------------------------------------------------------


def test_backoff_grows_then_caps():
    b = Backoff(base=5, factor=2, cap=30)
    assert [b.next() for _ in range(5)] == [5, 10, 20, 30, 30]


def test_backoff_reset_starts_over():
    b = Backoff(base=5, factor=2, cap=30)
    b.next()
    b.next()
    b.reset()
    assert b.next() == 5


# --- is_stale --------------------------------------------------------------


def test_not_stale_at_exact_threshold():
    assert not is_stale(last_msg=100, now=160, threshold=60)


def test_stale_just_past_threshold():
    assert is_stale(last_msg=100, now=160.01, threshold=60)


# --- watch -----------------------------------------------------------------


def test_watch_reports_closed():
    clock = FakeClock()
    activity = Activity(clock)
    assert watch(lambda: True, activity, 60, clock, clock.sleep) == "closed"


def test_watch_reports_stale_when_no_messages():
    # The 2026-10-31 failure: the socket never reports closed, but no data arrives.
    clock = FakeClock()
    activity = Activity(clock)
    reason = watch(
        lambda: False, activity, stale_after=60, clock=clock, sleep=clock.sleep
    )
    assert reason == "stale"
    assert clock.t > 60


def test_watch_stays_up_while_messages_arrive():
    clock = FakeClock()
    activity = Activity(clock)

    def sleep(s):
        clock.sleep(s)
        if clock.t < 300:
            activity.touch()  # data keeps flowing for 5 minutes, then stops

    reason = watch(lambda: False, activity, stale_after=60, clock=clock, sleep=sleep)
    assert reason == "stale"
    assert clock.t > 300


# --- supervise -------------------------------------------------------------


def test_supervise_rebuilds_with_growing_backoff_when_runs_fail():
    sleeps = []
    supervise(
        lambda: RunResult("failed_to_start", received_data=False),
        backoff=Backoff(base=5, factor=2, cap=120),
        sleep=sleeps.append,
        max_runs=4,
    )
    assert sleeps == [5, 10, 20, 40]


def test_supervise_resets_backoff_after_healthy_run():
    results = iter(
        [
            RunResult("failed_to_start", False),
            RunResult("failed_to_start", False),
            RunResult("stale", True),  # was healthy, then died
            RunResult("failed_to_start", False),
        ]
    )
    sleeps = []
    supervise(lambda: next(results), Backoff(5, 2, 120), sleeps.append, max_runs=4)
    assert sleeps == [5, 10, 5, 10]


def test_supervise_resets_backoff_for_auth_upgrade():
    results = iter(
        [
            RunResult("failed_to_start", False),
            RunResult("failed_to_start", False),
            RunResult("auth_upgrade", False),  # deliberate rebuild, not a failure
        ]
    )
    sleeps = []
    supervise(lambda: next(results), Backoff(5, 2, 120), sleeps.append, max_runs=3)
    assert sleeps == [5, 10, 5]


def test_supervise_survives_run_once_raising():
    calls = {"n": 0}

    def flaky():
        calls["n"] += 1
        if calls["n"] == 1:
            raise RuntimeError("boom")
        return RunResult("closed", True)

    sleeps, beats = [], []
    supervise(
        flaky,
        Backoff(5, 2, 120),
        sleeps.append,
        max_runs=2,
        heartbeat=lambda: beats.append(1),
    )
    assert calls["n"] == 2
    assert sleeps == [5, 5]  # failed run backs off; healthy run resets
    assert len(beats) >= 2


# --- watch on_tick ---------------------------------------------------------


def test_watch_calls_on_tick_every_poll():
    clock = FakeClock()
    activity = Activity(clock)
    ticks = []
    watch(
        lambda: False,
        activity,
        stale_after=5,
        clock=clock,
        sleep=clock.sleep,
        on_tick=lambda: ticks.append(clock.t),
    )
    assert len(ticks) >= 5


# --- Deadman ---------------------------------------------------------------


def test_deadman_fires_when_main_loop_stalls():
    clock = FakeClock()
    exits = []
    d = Deadman(timeout=300, clock=clock, exit_fn=exits.append)
    clock.t = 299
    assert not d.check()
    clock.t = 301
    assert d.check()
    assert exits == [1]


def test_deadman_beat_keeps_it_quiet():
    clock = FakeClock()
    exits = []
    d = Deadman(timeout=300, clock=clock, exit_fn=exits.append)
    for _ in range(10):
        clock.t += 200
        d.beat()
        assert not d.check()
    assert exits == []


# --- run_with_timeout / stop_with_timeout ----------------------------------


def test_run_with_timeout_returns_value():
    assert run_with_timeout(lambda: 42, 1.0) == 42


def test_run_with_timeout_raises_on_hang():
    gate = threading.Event()
    with pytest.raises(TimedOut):
        run_with_timeout(gate.wait, 0.05, "hang")
    gate.set()


def test_run_with_timeout_propagates_errors():
    def bad():
        raise ValueError("nope")

    with pytest.raises(ValueError):
        run_with_timeout(bad, 1.0)


class _StopRaises:
    def stop(self):
        raise OSError("socket already gone")


class _StopHangs:
    def __init__(self):
        self.gate = threading.Event()

    def stop(self):
        self.gate.wait()


def test_stop_with_timeout_survives_stop_raising():
    assert stop_with_timeout(_StopRaises(), 1.0) is False


def test_stop_with_timeout_survives_stop_hanging():
    c = _StopHangs()
    assert stop_with_timeout(c, 0.05) is False
    c.gate.set()


# --- Stats -----------------------------------------------------------------


def test_stats_take_resets_and_summary_mentions_topics():
    s = Stats()
    s.frame()
    s.frame()
    s.topic("TimingData")
    frames, topics = s.take()
    assert frames == 2 and topics["TimingData"] == 1
    assert s.take() == (0, {})
    line = format_summary(frames, topics, idle_s=3.2, threads=7)
    assert "frames=2" in line and "TimingData=1" in line and "threads=7" in line
