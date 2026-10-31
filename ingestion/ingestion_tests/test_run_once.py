"""run_once wiring, using a fake connection shaped like signalrcore's HubConnection."""

import threading

import fastf1_client
import pytest


class FakeChecker:
    def __init__(self):
        self.started = False

    def start(self):
        self.started = True


class FakeTransport:
    def __init__(self):
        self.connection_checker = FakeChecker()


class FakeConnection:
    """start() behaviour is set per test via `script`."""

    def __init__(self, script):
        self.script = script
        self.sent = []
        self.stopped = False
        self.transport = None
        self.handlers = {}

    # signalrcore's own dispatch; observe_all_incoming wraps this attribute.
    def on_message(self, messages):
        pass

    def on_open(self, cb):
        self._open = cb

    def on_close(self, cb):
        self._close = cb

    def on_error(self, cb):
        self._error = cb

    def on(self, name, cb):
        self.handlers[name] = cb

    def send(self, method, args, cb=None):
        self.sent.append(method)

    def stop(self):
        self.stopped = True

    def start(self):
        return self.script(self)


@pytest.fixture(autouse=True)
def fast_timeouts(monkeypatch):
    monkeypatch.setattr(fastf1_client, "STALE_AFTER_S", 0.3)
    monkeypatch.setattr(fastf1_client, "START_TIMEOUT_S", 0.2)
    monkeypatch.setattr(fastf1_client, "STOP_TIMEOUT_S", 0.2)


def test_open_starts_pings_subscribes_and_close_ends_run():
    def script(c):
        c.transport = FakeTransport()
        c._open()
        c.on_message(["server ping"])  # goes through the wrapper, like a real frame
        c._close()
        return True

    conn = FakeConnection(script)
    result = fastf1_client.run_once(lambda: conn)

    assert result.reason == "closed"
    assert result.received_data is True
    assert conn.transport.connection_checker.started
    assert conn.sent == ["Subscribe"]
    assert conn.stopped


def test_silent_connection_is_rebuilt_as_stale():
    def script(c):
        c.transport = FakeTransport()
        c._open()
        return True  # then nothing: no data, no pings, no close

    conn = FakeConnection(script)
    beats = []
    result = fastf1_client.run_once(lambda: conn, heartbeat=lambda: beats.append(1))

    assert result.reason == "stale"
    assert result.received_data is False
    assert conn.stopped
    assert beats  # the deadman was kept fed while watching


def test_hanging_start_times_out():
    gate = threading.Event()

    def script(c):
        gate.wait()

    conn = FakeConnection(script)
    result = fastf1_client.run_once(lambda: conn)
    gate.set()

    assert result.reason == "failed_to_start"
    assert conn.stopped


def test_start_raising_is_a_failed_start():
    def script(c):
        raise ConnectionError("negotiate refused")

    result = fastf1_client.run_once(lambda: FakeConnection(script))
    assert result.reason == "failed_to_start"


def test_failing_connection_factory_is_a_failed_start():
    def factory():
        raise TimeoutError("negotiate read timed out")

    result = fastf1_client.run_once(factory)
    assert result.reason == "failed_to_start"


def test_connection_builds_without_a_token(monkeypatch):
    # The "connect without auth" fallback used to crash: signalrcore rejects
    # access_token_factory=None with "access_token_factory is not function".
    class FakeResponse:
        def raise_for_status(self):
            pass

    monkeypatch.setattr(fastf1_client, "_fetch_token", lambda: None)
    monkeypatch.setattr(
        fastf1_client.requests.Session, "post", lambda *a, **k: FakeResponse()
    )
    assert fastf1_client.get_f1_connection() is not None
