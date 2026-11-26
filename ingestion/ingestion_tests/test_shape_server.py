"""shape_server: raw capture in over HTTP, contract messages out."""

import json
import urllib.error
import urllib.request

import pytest
import shape_server
from test_export import _capture


@pytest.fixture
def server():
    s = shape_server.start(0, host="127.0.0.1")
    yield f"http://127.0.0.1:{s.server_address[1]}/shape"
    s.shutdown()


def _post(url, body: bytes):
    req = urllib.request.Request(url, data=body, method="POST")
    try:
        with urllib.request.urlopen(req, timeout=10) as r:
            return r.status, r.read().decode()
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode()


def test_a_capture_comes_back_as_contract_messages(server):
    body = "\n".join(json.dumps(line) for line in _capture()).encode()
    status, text = _post(server, body)
    assert status == 200
    kinds = [json.loads(line)["type"] for line in text.splitlines()]
    assert kinds[0] == "session_start"
    assert "timing_update" in kinds


def test_garbage_is_refused_not_fatal(server):
    status, text = _post(server, b"this is not a capture\n{}\n")
    assert status == 422
    assert "no session" in text
    # Still serving.
    status, _ = _post(server, b"\n".join(json.dumps(x).encode() for x in _capture()))
    assert status == 200


def test_wrong_path(server):
    status, _ = _post(server.replace("/shape", "/other"), b"x")
    assert status == 404
