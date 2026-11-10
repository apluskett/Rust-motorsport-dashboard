"""The two places we reach into signalrcore 1.0.2 internals.

Kept in one small module so the version pin and the guard tests in
test_signalr_hooks.py cover everything that could break on an upgrade.
"""

from collections.abc import Callable


def observe_all_incoming(connection, on_frame: Callable[[list], None]) -> None:
    """Call on_frame for every message the server sends, type-6 pings included.

    signalrcore hands each parsed batch of incoming messages to
    connection.on_message, and start() looks that attribute up on the instance
    (`on_message=self.on_message`), so replacing it before start() sees
    everything. The original handler still runs, so normal dispatch is unchanged.
    """
    original = connection.on_message

    def wrapped(messages):
        on_frame(messages)
        original(messages)

    connection.on_message = wrapped


def start_client_pings(connection) -> None:
    """Start signalrcore's client keep-alive ping thread.

    signalrcore only starts it when automatic reconnect is configured
    (websocket_transport.py, evaluate_handshake). We removed auto-reconnect, so
    without this the client never pings the server. Call from on_open, when
    connection.transport exists.
    """
    connection.transport.connection_checker.start()
