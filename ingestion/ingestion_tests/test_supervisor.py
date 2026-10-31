from supervisor import Activity, Backoff, RunResult, is_stale, supervise, watch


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
