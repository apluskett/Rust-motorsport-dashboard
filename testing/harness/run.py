"""Run the adversarial data streams against a backend and report.

    uv run python harness/run.py --backend http://localhost:3000 \\
        --i-know-this-writes-harness-sessions [--only all_drivers_tie,...]

**Use a throwaway stack.** Every scenario is ingested for real, so it is
written to that backend's Postgres as a "Harness GP: <scenario>" session.
Don't point it at a database whose data you keep.

For each scenario (see streams.py) the harness:

1. watches the backend's browser socket (/ws) for this scenario's records;
2. sends every message on /ingest, reading the ack or nack for each;
3. waits for predictions from the clean laps after the fault;
4. checks /health, and that the newest prediction is sane.

and gives one verdict:

- ``CRASH``    the backend stopped answering /health, or /ingest went away
               when it shouldn't have;
- ``INSANE``   predictions came out impossible (probabilities not summing
               to 1, places outside the field, NaN);
- ``STALLED``  no prediction from the clean laps after the fault;
- ``ACCEPTED`` it survived, but acked some faulty messages: a validation
               gap (the messages are listed);
- ``HANDLED``  it survived and rejected (nacked) every faulty message.

The exit code is 0 only if no scenario is CRASH, INSANE or STALLED:
ACCEPTED is a finding for the validation layer, not a failure of the
system's survival.
"""

from __future__ import annotations

import argparse
import contextlib
import json
import math
import sys
import threading
import time
import urllib.request
from collections import Counter
from dataclasses import dataclass, field
from pathlib import Path

from websockets.exceptions import ConnectionClosed
from websockets.sync.client import connect

sys.path.insert(0, str(Path(__file__).parent))
import streams

REPLY_TIMEOUT_S = 5.0
PREDICTION_WAIT_S = 15.0


@dataclass
class Result:
    name: str
    description: str
    verdict: str = "HANDLED"
    acks: Counter = field(default_factory=Counter)  # (faulty?, ack|nack)
    accepted_faults: Counter = field(default_factory=Counter)  # note -> count
    nack_reasons: Counter = field(default_factory=Counter)
    connection_closed: bool = False
    predictions_after: int = 0
    problems: list[str] = field(default_factory=list)
    seconds: float = 0.0


class Watcher(threading.Thread):
    """Collects prediction records for one event from the browser socket."""

    def __init__(self, ws_url: str, event: str):
        super().__init__(daemon=True)
        self.ws_url, self.event = ws_url, event
        self.records: list[dict] = []
        self.ready = threading.Event()
        self.stop = threading.Event()
        self.error: str | None = None

    def run(self) -> None:
        try:
            with connect(self.ws_url, open_timeout=10, max_size=None) as ws:
                self.ready.set()
                while not self.stop.is_set():
                    try:
                        raw = ws.recv(timeout=0.5)
                    except TimeoutError:
                        continue
                    try:
                        record = json.loads(raw)
                    except (json.JSONDecodeError, ValueError) as e:
                        self.error = f"unparseable record: {e}"
                        continue
                    if record.get("event_name") == self.event:
                        self.records.append(record)
        except Exception as e:  # noqa: BLE001
            self.error = f"browser socket: {e}"
            self.ready.set()


def healthy(base: str) -> bool:
    try:
        with urllib.request.urlopen(f"{base}/health", timeout=3) as r:
            return r.status == 200
    except Exception:  # noqa: BLE001
        return False


def sane(record: dict) -> list[str]:
    """What's impossible about a prediction record; [] if nothing."""
    problems = []
    predictions = record.get("predictions") or []
    n = len(predictions)
    for p in predictions:
        probs = p.get("position_probs") or []
        total = sum(probs)
        if not math.isclose(total, 1.0, abs_tol=1e-6):
            problems.append(f"#{p.get('driver_number')}: place probabilities sum to {total}")
        if any((not isinstance(x, (int, float))) or x < 0 or x > 1 for x in probs):
            problems.append(f"#{p.get('driver_number')}: a probability outside [0, 1]")
        expected = p.get("expected_position")
        if not isinstance(expected, (int, float)) or not 1 <= expected <= max(n, 1):
            problems.append(f"#{p.get('driver_number')}: expected place {expected} of {n}")
    numbers = [p.get("driver_number") for p in predictions]
    if len(set(numbers)) != len(numbers):
        problems.append("a car predicted twice")
    return problems


def run_scenario(scenario: streams.Scenario, base: str) -> Result:
    result = Result(scenario.name, scenario.description)
    started = time.monotonic()
    ws_base = base.replace("http://", "ws://").replace("https://", "wss://")
    event = f"Harness GP: {scenario.name}"
    watcher = Watcher(f"{ws_base}/ws", event)
    watcher.start()
    watcher.ready.wait(10)

    fault_seen_at = None
    stack = contextlib.ExitStack()

    def open_ingest():
        return stack.enter_context(connect(f"{ws_base}/ingest", open_timeout=10, max_size=None))

    ingest = open_ingest()
    seq = 0
    with stack:
        for step in scenario.steps:
            if step.faulty and fault_seen_at is None:
                fault_seen_at = len(watcher.records)
            seq += 1
            if step.message is not None:
                # seq 0 is envelope()'s placeholder; any other value is the
                # fault under test (e.g. a negative seq) and is sent as is.
                message = (
                    step.message if step.message.get("seq") != 0 else {**step.message, "seq": seq}
                )
                payload = json.dumps(message)
            else:
                payload = step.raw
            try:
                ingest.send(payload)
                reply = json.loads(ingest.recv(timeout=REPLY_TIMEOUT_S))
                kind = reply.get("type", "?")
            except TimeoutError:
                kind = "no reply"
            except ConnectionClosed:
                result.connection_closed = True
                kind = "closed"
            except (json.JSONDecodeError, ValueError):
                kind = "bad reply"
            result.acks[(step.faulty, kind)] += 1
            if kind == "nack":
                result.nack_reasons[reply.get("reason", "?")] += 1
            if step.faulty and kind == "ack":
                result.accepted_faults[step.note] += 1
            if result.connection_closed:
                if scenario.closes:
                    break
                # Not expected: reconnect and carry on, but it counts.
                result.problems.append(f"/ingest closed at step {seq} ({step.note or 'clean'})")
                if not healthy(base):
                    break
                ingest = open_ingest()
                result.connection_closed = False
                seq = 0

    # Predictions from the clean laps after the fault.
    if not scenario.closes:
        deadline = time.monotonic() + PREDICTION_WAIT_S
        while time.monotonic() < deadline:
            after = [
                r
                for r in watcher.records[(fault_seen_at or 0) :]
                if r.get("type") == "prediction" and r.get("predictions")
            ]
            if after and after[-1].get("lap", 0) >= scenario.final_lap:
                break
            time.sleep(0.25)
    watcher.stop.set()
    watcher.join(2)
    predictions = [
        r for r in watcher.records[(fault_seen_at or 0) :] if r.get("type") == "prediction"
    ]
    result.predictions_after = len(predictions)

    if not healthy(base):
        result.verdict = "CRASH"
        result.problems.append("/health stopped answering")
    elif result.problems and any("closed" in p for p in result.problems):
        result.verdict = "CRASH"
    elif not scenario.closes and not predictions:
        result.verdict = "STALLED"
        result.problems.append("no prediction after the fault")
    else:
        insane = [p for r in predictions for p in sane(r)]
        if insane:
            result.verdict = "INSANE"
            result.problems.extend(sorted(set(insane))[:10])
        elif result.accepted_faults:
            result.verdict = "ACCEPTED"
    if watcher.error:
        result.problems.append(watcher.error)
    result.seconds = time.monotonic() - started
    return result


def report(results: list[Result]) -> str:
    lines = ["Fault-injection harness", ""]
    for r in results:
        faulty = sum(v for (f, _), v in r.acks.items() if f)
        accepted = sum(r.accepted_faults.values())
        lines.append(
            f"{r.verdict:<9} {r.name:<27} faulty {faulty:>4}, accepted {accepted:>4}; "
            f"{r.predictions_after} predictions after the fault ({r.seconds:.0f} s)"
        )
        for note, count in r.accepted_faults.most_common():
            lines.append(f"            accepted: {note} x{count}")
        for problem in r.problems:
            lines.append(f"            problem:  {problem}")
        if r.nack_reasons:
            reasons = ", ".join(f"{k} x{v}" for k, v in r.nack_reasons.most_common())
            lines.append(f"            nacked:   {reasons}")
    counts = Counter(r.verdict for r in results)
    lines += ["", "  ".join(f"{k}: {v}" for k, v in sorted(counts.items()))]
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--backend", default="http://localhost:3000")
    parser.add_argument("--only", help="comma-separated scenario names")
    parser.add_argument("--json", help="also write the results here")
    parser.add_argument(
        "--i-know-this-writes-harness-sessions",
        dest="confirmed",
        action="store_true",
        help="required: every scenario is stored in that backend's database",
    )
    args = parser.parse_args(argv)
    if not args.confirmed:
        parser.error(
            "this ingests fake races into the backend's database; run it against a "
            "throwaway stack and pass --i-know-this-writes-harness-sessions"
        )
    base = args.backend.rstrip("/")
    if not healthy(base):
        print(f"{base}/health isn't answering; start the backend first", file=sys.stderr)
        return 2

    names = args.only.split(",") if args.only else list(streams.SCENARIOS)
    results = []
    for name in names:
        scenario = streams.build(name)
        print(f"... {name} ({len(scenario.steps)} messages)", flush=True)
        results.append(run_scenario(scenario, base))
        if results[-1].verdict == "CRASH":
            print("backend crashed; stopping", file=sys.stderr)
            break
    text = report(results)
    print("\n" + text)
    if args.json:
        Path(args.json).write_text(
            json.dumps(
                [
                    {
                        "name": r.name,
                        "verdict": r.verdict,
                        "accepted_faults": dict(r.accepted_faults),
                        "nack_reasons": dict(r.nack_reasons),
                        "predictions_after": r.predictions_after,
                        "problems": r.problems,
                    }
                    for r in results
                ],
                indent=2,
            )
        )
    failed = any(r.verdict in ("CRASH", "INSANE", "STALLED") for r in results)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
