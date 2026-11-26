"""Adversarial data streams: contract messages built to break the backend.

Every scenario is a clean synthetic race with one kind of fault injected
part-way through, then more clean racing. A system that survives it keeps
answering /health, keeps publishing predictions, and the predictions stay
sane (probabilities that sum to 1, no NaN, places inside the field).

A scenario's messages are ``Step``s: either a message (a dict, sent as JSON)
or ``raw`` text/bytes sent exactly as given (malformed envelopes). Each
step says whether it is ``faulty``: the harness counts how many faulty
steps the backend accepted (acked) versus rejected (nacked), so a fault
that sails through validation shows up even when nothing crashes.

Each scenario runs under its own event name ("Harness GP: <scenario>"), so
the backend treats it as a session of its own.
"""

from __future__ import annotations

import json
import random
from collections.abc import Callable, Iterator
from dataclasses import dataclass, field
from datetime import UTC, datetime, timedelta

DRIVERS = [1, 4, 5, 10, 12, 14, 16, 18, 22, 23, 27, 30, 31, 43, 44, 55, 63, 81, 87, 6]
TOTAL_LAPS = 30
BASE_LAP_MS = 90_000
START = datetime(2026, 12, 6, 13, 0, tzinfo=UTC)


@dataclass
class Step:
    message: dict | None = None
    raw: str | bytes | None = None
    faulty: bool = False
    note: str = ""


@dataclass
class Scenario:
    name: str
    description: str
    steps: list[Step] = field(default_factory=list)
    #: Expected to close the connection (e.g. an unknown contract version).
    closes: bool = False
    #: Leader laps completed when the clean tail ends: the harness waits
    #: for a prediction from this lap.
    final_lap: int = 0


def _stamp(t: datetime) -> str:
    return t.strftime("%Y-%m-%dT%H:%M:%S.") + f"{t.microsecond // 1000:03d}Z"


def envelope(kind: str, payload: dict, at: datetime) -> dict:
    return {"v": 1, "type": kind, "seq": 0, "sent_at": _stamp(at), "payload": payload}


def session_start(event: str, status: str = "started", drivers=DRIVERS) -> dict:
    return {
        "season": 2026,
        "event_name": event,
        "session_type": "R",
        "circuit": None,
        "started_at": None,
        "total_laps": TOTAL_LAPS,
        "status": status,
        "source": "fault-harness",
        "drivers": [
            {"driver_number": n, "code": f"D{n:02d}"[-3:], "full_name": None, "team": None}
            for n in drivers
        ],
    }


def timing(
    driver: int,
    at: datetime,
    *,
    lap: int | None,
    position: int | None,
    gap_ms: int | None,
    lap_ms: int | None = None,
    compound: str | None = "MEDIUM",
    age: int | None = 1,
    pit_in: bool = False,
    pit_out: bool = False,
    **extra,
) -> dict:
    payload = {
        "driver_number": driver,
        "recorded_at": _stamp(at),
        "lap_number": lap,
        "position": position,
        "sector": None,
        "sector_time_ms": None,
        "lap_time_ms": lap_ms,
        "gap_to_leader_ms": gap_ms,
        "compound": compound,
        "tyre_age_laps": age,
        "pit_in": pit_in,
        "pit_out": pit_out,
    }
    payload.update(extra)
    return payload


class Race:
    """A clean, deterministic race: every car completes every lap, pace a
    little different per car, linear wear, one stop around half distance."""

    def __init__(self, event: str, seed: int = 7):
        self.event = event
        self.rng = random.Random(seed)
        self.pace = {n: BASE_LAP_MS + i * 180 for i, n in enumerate(DRIVERS)}
        self.elapsed = dict.fromkeys(DRIVERS, 0)
        self.lap = 0
        self.clock = START

    def start(self) -> list[Step]:
        return [
            Step(envelope("session_start", session_start(self.event), self.clock)),
            Step(
                envelope(
                    "track_status",
                    {"recorded_at": _stamp(self.clock), "status": "green"},
                    self.clock,
                )
            ),
        ]

    def laps(self, n: int) -> list[Step]:
        steps = []
        for _ in range(n):
            if self.lap >= TOTAL_LAPS:
                break
            self.lap += 1
            stop_lap = TOTAL_LAPS // 2
            this_lap: dict[int, int] = {}
            for d in DRIVERS:
                age = self.lap if self.lap <= stop_lap else self.lap - stop_lap
                lap_ms = self.pace[d] + 60 * age + self.rng.randint(-250, 250)
                if self.lap == stop_lap:
                    lap_ms += 21_000  # the in-lap and stop
                this_lap[d] = lap_ms
                self.elapsed[d] += lap_ms
            order = sorted(DRIVERS, key=lambda d: self.elapsed[d])
            leader = self.elapsed[order[0]]
            self.clock = START + timedelta(milliseconds=leader)
            for place, d in enumerate(order, 1):
                age = self.lap if self.lap <= stop_lap else self.lap - stop_lap
                at = START + timedelta(milliseconds=self.elapsed[d])
                steps.append(
                    Step(
                        envelope(
                            "timing_update",
                            timing(
                                d,
                                at,
                                lap=self.lap,
                                position=place,
                                gap_ms=self.elapsed[d] - leader,
                                lap_ms=this_lap[d],
                                compound="MEDIUM" if self.lap <= stop_lap else "HARD",
                                age=age,
                                pit_in=self.lap == stop_lap,
                            ),
                            at,
                        )
                    )
                )
        return steps

    def now(self) -> datetime:
        return self.clock


def _faulty(message: dict, note: str) -> Step:
    return Step(message, faulty=True, note=note)


# --- Scenarios ----------------------------------------------------------------


def baseline(race: Race) -> list[Step]:
    return []


def all_drivers_tie(race: Race) -> list[Step]:
    """Every car claims P1, zero gap, the same lap time, for three laps."""
    steps = []
    for k in range(3):
        at = race.now() + timedelta(seconds=90 * (k + 1))
        for d in DRIVERS:
            steps.append(
                _faulty(
                    envelope(
                        "timing_update",
                        timing(
                            d, at, lap=race.lap + k + 1, position=1, gap_ms=0, lap_ms=90_000, age=5
                        ),
                        at,
                    ),
                    "every car P1",
                )
            )
    return steps


def impossible_position_jumps(race: Race) -> list[Step]:
    """The last car is P1 one sector later, then last again, repeatedly."""
    last = DRIVERS[-1]
    steps = []
    for k in range(20):
        at = race.now() + timedelta(seconds=10 * (k + 1))
        position = 1 if k % 2 == 0 else len(DRIVERS)
        steps.append(
            _faulty(
                envelope(
                    "timing_update",
                    timing(
                        last,
                        at,
                        lap=race.lap,
                        position=position,
                        gap_ms=0 if position == 1 else 60_000,
                    ),
                    at,
                ),
                f"P{len(DRIVERS)} <-> P1 in 10 s",
            )
        )
    return steps


def frozen_stream(race: Race) -> list[Step]:
    """One timing update, byte for byte, 500 times: a feed stuck in a loop."""
    at = race.now()
    message = envelope(
        "timing_update",
        timing(DRIVERS[0], at, lap=race.lap, position=1, gap_ms=0, lap_ms=90_000),
        at,
    )
    return [_faulty(message, "identical resend") for _ in range(500)]


def duplicated_positions(race: Race) -> list[Step]:
    """Half the field reports the same place as the car beside it."""
    steps = []
    at = race.now() + timedelta(seconds=5)
    for i, d in enumerate(DRIVERS):
        place = i // 2 + 1
        steps.append(
            _faulty(
                envelope(
                    "timing_update",
                    timing(d, at, lap=race.lap, position=place, gap_ms=i * 1000),
                    at,
                ),
                "two cars per position",
            )
        )
    return steps


def time_travel(race: Race) -> list[Step]:
    """Timestamps and lap counts going backwards."""
    steps = []
    for k in range(10):
        at = race.now() - timedelta(minutes=10 * (k + 1))
        steps.append(
            _faulty(
                envelope(
                    "timing_update",
                    timing(
                        DRIVERS[2],
                        at,
                        lap=max(race.lap - k - 1, 1),
                        position=3,
                        gap_ms=2000,
                        lap_ms=90_000,
                    ),
                    at,
                ),
                "recorded_at and lap_number going backwards",
            )
        )
    return steps


def absurd_values(race: Race) -> list[Step]:
    """Values that parse but can't be true."""
    at = race.now() + timedelta(seconds=1)
    d = DRIVERS[3]
    cases = [
        ("1 ms lap", {"lap_ms": 1}),
        ("lap of 30 years", {"lap_ms": 10**12}),
        ("negative gap", {"gap_ms": -5_000}),
        ("tyre a million laps old", {"age": 1_000_000}),
        ("lap 4 billion", {"lap": 4_000_000_000}),
        ("P40 in a 20-car field", {"position": 40}),
        ("gap of a year", {"gap_ms": 31_536_000_000}),
        ("unknown compound", {"compound": "ULTRASOFT"}),
    ]
    steps = []
    for note, change in cases:
        kwargs = {"lap": race.lap, "position": 4, "gap_ms": 3000, "lap_ms": 90_000}
        kwargs.update(change)
        steps.append(_faulty(envelope("timing_update", timing(d, at, **kwargs), at), note))
    return steps


def malformed_envelopes(race: Race) -> list[Step]:
    """Things that aren't valid messages at all."""
    at = race.now()
    good = envelope("timing_update", timing(DRIVERS[0], at, lap=race.lap, position=1, gap_ms=0), at)
    no_payload = {k: v for k, v in good.items() if k != "payload"}
    wrong_type = json.loads(json.dumps(good))
    wrong_type["payload"]["position"] = "first"
    extra = json.loads(json.dumps(good))
    extra["payload"]["turbo_boost"] = True
    nested = "[" * 10_000 + "]" * 10_000
    return [
        Step(raw="not json at all", faulty=True, note="not JSON"),
        Step(raw="", faulty=True, note="empty frame"),
        Step(raw="{}", faulty=True, note="empty object"),
        Step(raw=nested, faulty=True, note="10k-deep nesting"),
        Step(raw=json.dumps(no_payload), faulty=True, note="no payload"),
        Step(wrong_type, faulty=True, note="position as a string"),
        Step(extra, faulty=True, note="unknown payload field"),
        Step({**good, "type": "telemetry"}, faulty=True, note="unknown message type"),
        Step({**good, "seq": -1}, faulty=True, note="negative seq"),
        Step(raw=json.dumps(good)[:-10], faulty=True, note="truncated"),
        Step(raw=b"\x00\xff\xfe binary", faulty=True, note="binary frame"),
        Step(raw="x" * (4 * 1024 * 1024), faulty=True, note="4 MB of junk"),
    ]


def session_chaos(race: Race) -> list[Step]:
    """session_start flapping between events, and a roster that drops cars."""
    steps = []
    at = race.now()
    for k in range(20):
        event = race.event if k % 2 else race.event + " (other)"
        steps.append(
            _faulty(envelope("session_start", session_start(event), at), "session flapping")
        )
    # Back on the real event, with half the roster gone.
    steps.append(
        _faulty(
            envelope("session_start", session_start(race.event, drivers=DRIVERS[:10]), at),
            "roster drops 10 cars mid-race",
        )
    )
    steps.append(
        _faulty(
            envelope(
                "timing_update",
                timing(DRIVERS[15], at, lap=race.lap, position=16, gap_ms=30_000),
                at,
            ),
            "timing for a dropped car",
        )
    )
    # Restore the full roster so the clean tail can run.
    steps.append(Step(envelope("session_start", session_start(race.event), at)))
    return steps


def flag_storm(race: Race) -> list[Step]:
    """The flag changing 1000 times in a minute, ending on a red."""
    steps = []
    statuses = ["green", "yellow", "safety_car", "vsc", "vsc_ending", "red"]
    for k in range(1000):
        at = race.now() + timedelta(milliseconds=60 * k)
        status = statuses[k % len(statuses)]
        steps.append(
            _faulty(
                envelope("track_status", {"recorded_at": _stamp(at), "status": status}, at),
                "flag storm",
            )
        )
    steps.append(
        Step(
            envelope(
                "track_status",
                {"recorded_at": _stamp(race.now() + timedelta(minutes=2)), "status": "green"},
                race.now(),
            )
        )
    )
    return steps


def unknown_version(race: Race) -> list[Step]:
    """A message from a future contract: the backend nacks and closes."""
    at = race.now()
    message = envelope(
        "timing_update", timing(DRIVERS[0], at, lap=race.lap, position=1, gap_ms=0), at
    )
    return [_faulty({**message, "v": 2}, "contract v2")]


SCENARIOS: dict[str, tuple[str, Callable[[Race], list[Step]]]] = {
    "baseline": ("A clean race, no faults: the control.", baseline),
    "all_drivers_tie": ("Every car P1 with the same time, for three laps.", all_drivers_tie),
    "impossible_position_jumps": (
        "Last to first and back every 10 seconds.",
        impossible_position_jumps,
    ),
    "frozen_stream": ("The same timing update 500 times.", frozen_stream),
    "duplicated_positions": ("Two cars in every position.", duplicated_positions),
    "time_travel": ("Timestamps and lap counts going backwards.", time_travel),
    "absurd_values": ("Lap times of 1 ms and 30 years, P40 of 20, and more.", absurd_values),
    "malformed_envelopes": (
        "Not JSON, truncated, binary, 4 MB, 10k-deep nesting.",
        malformed_envelopes,
    ),
    "session_chaos": ("session_start flapping; the roster dropping cars mid-race.", session_chaos),
    "flag_storm": ("1000 flag changes in a minute.", flag_storm),
    "unknown_version": ("A contract v2 message (the backend should close).", unknown_version),
}


def build(name: str, clean_laps_before: int = 8, clean_laps_after: int = 6) -> Scenario:
    description, inject = SCENARIOS[name]
    race = Race(f"Harness GP: {name}")
    steps = race.start() + race.laps(clean_laps_before)
    steps += inject(race)
    closes = name == "unknown_version"
    if not closes:
        steps += race.laps(clean_laps_after)
    return Scenario(name, description, steps, closes=closes, final_lap=race.lap)


def every() -> Iterator[Scenario]:
    for name in SCENARIOS:
        yield build(name)
