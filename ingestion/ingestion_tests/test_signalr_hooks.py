"""Guards for the signalrcore internals we depend on.

If any of these fail after a dependency change, don't just fix the test:
re-check signalr_hooks.py against the new library version first.
"""

import inspect
from importlib.metadata import version

from signalr_hooks import observe_all_incoming
from signalrcore.hub.base_hub_connection import BaseHubConnection
from signalrcore.hub_connection_builder import HubConnectionBuilder
from signalrcore.messages.ping_message import PingMessage
from signalrcore.transport.reconnection import ConnectionStateChecker
from signalrcore.transport.websockets.websocket_transport import WebsocketTransport


def test_signalrcore_is_the_pinned_version():
    assert version("signalrcore") == "1.0.2"


def test_start_reads_on_message_from_the_instance():
    # observe_all_incoming relies on start() passing self.on_message to the transport.
    assert "on_message=self.on_message" in inspect.getsource(BaseHubConnection.start)


def test_websocket_transport_still_has_a_connection_checker():
    # start_client_pings relies on transport.connection_checker.start().
    assert "self.connection_checker" in inspect.getsource(WebsocketTransport.__init__)
    assert callable(ConnectionStateChecker.start)


def test_observe_all_incoming_sees_server_pings():
    connection = HubConnectionBuilder().with_url("https://example.invalid/hub").build()
    seen = []
    observe_all_incoming(connection, seen.append)

    # Same call path signalrcore uses for a parsed incoming frame.
    connection.on_message([PingMessage()])

    assert len(seen) == 1
    assert isinstance(seen[0][0], PingMessage)
