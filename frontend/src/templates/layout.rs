use maud::{DOCTYPE, Markup, PreEscaped, html};

use super::{header, panels, predictions, snapshot};
use crate::view::DashboardView;

// Pinned versions. Bump deliberately, not by accident.
const HTMX_JS: &str = "https://unpkg.com/htmx.org@2.0.4/dist/htmx.min.js";
const HTMX_WS_JS: &str = "https://unpkg.com/htmx-ext-ws@2.0.3/ws.js";

// Inlined so the page renders before static file serving exists. Once the
// `/static` route lands, swap this for a <link rel="stylesheet">.
const STYLE: &str = include_str!("../../static/dashboard.css");

// Sprint 6: Track WebSocket updates and catch up after reconnecting.
const WS_RESUME_JS: &str = r#"
(function () {
    // Last dashboard update successfully received by this page.
    let lastSeq = 0;
    let replayRequested = false;

    // Read the sequence metadata attached by the Rust server.
    function sequence(message) {
        const match = message.match(
            /^<!-- sprint6 seq=(\d+) reset=([01]) -->/
        );

        if (!match) return null;

        return {
            seq: Number(match[1]),
            reset: match[2] === "1"
        };
    }

    // Only handle the real dashboard socket, not the debug feed.
    function isLiveSocket(event) {
        return event.detail.elt?.getAttribute("ws-" + "connect") === "/ws";
    }

    // Send our last known sequence when the WebSocket opens.
    document.addEventListener("htmx:wsOpen", function (event) {
        if (!isLiveSocket(event)) return;

        replayRequested = false;

        event.detail.socketWrapper.send(
            JSON.stringify({
                type: "resume",
                last_seq: lastSeq
            })
        );
    });

    // Reject duplicate and out-of-order dashboard updates.
    document.addEventListener("htmx:wsBeforeMessage", function (event) {
        if (!isLiveSocket(event)) return;

        const update = sequence(event.detail.message);

        if (!update) {
            event.preventDefault();
            return;
        }

        // The server sent its latest complete dashboard state.
        if (update.reset) {
            replayRequested = false;
            return;
        }

        // Already processed this update.
        if (update.seq <= lastSeq) {
            event.preventDefault();
            return;
        }

        // An update is missing, so request replay.
        if (update.seq > lastSeq + 1) {
            event.preventDefault();

            if (!replayRequested) {
                replayRequested = true;

                event.detail.socketWrapper.send(
                    JSON.stringify({
                        type: "resume",
                        last_seq: lastSeq
                    })
                );
            }

            return;
        }

        replayRequested = false;
    });

    // Remember an update after htmx processes the HTML.
    document.addEventListener("htmx:wsAfterMessage", function (event) {
        if (!isLiveSocket(event)) return;

        const update = sequence(event.detail.message);

        if (update) {
            lastSeq = update.seq;
            replayRequested = false;
        }
    });
})();
"#;

/// Moves the track map's car dots smoothly between live updates.
///
/// Each update replaces the hidden `#car-feed` element with the cars'
/// places (JSON, SVG units). This script keeps one dot per car number.
///
/// Cars with a live position come with a short trail of timestamped
/// samples. Those are played back on F1's own timeline, `data-delay` ms
/// (MAP_DELAY_MS, default 1000) behind the newest sample, interpolating
/// between real samples; by then the next sample has always arrived, so a
/// car never stops to wait for data. The playback clock follows the data's
/// pace, so a 10x replay plays at 10x.
///
/// Cars placed by gap (no position feed) glide to each new place over
/// about the time since the last update. Cars missing from an update
/// (retired, off track) are removed; new ones appear where they first are.
const CAR_MAP_JS: &str = r#"
(function () {
    const SVG = "http://www.w3.org/2000/svg";
    const cars = new Map(); // car number -> dot state
    let lastFeed = null;
    let lastUpdate = 0;

    // Playback clock, in F1 epoch ms.
    let playhead = null;
    let rate = 1; // F1 ms per wall ms (replay speed)
    let newest = null; // newest sample time received
    let newestWall = 0; // when it arrived
    let lastFrame = null;

    function addDot(group, number) {
        const r = Number(group.dataset.r);
        const dot = document.createElementNS(SVG, "g");
        dot.dataset.car = number;
        const circle = document.createElementNS(SVG, "circle");
        circle.setAttribute("r", r);
        const label = document.createElementNS(SVG, "text");
        label.setAttribute("x", r * 1.4);
        label.setAttribute("y", -r * 1.4);
        label.setAttribute("font-size", group.dataset.font);
        dot.append(circle, label);
        group.appendChild(dot);
        return dot;
    }

    function delayMs(group) {
        return Number(group.dataset.delay) || 1000;
    }

    function apply(list) {
        const group = document.getElementById("cars");
        if (!group) return;
        const now = performance.now();
        const glide = Math.min(Math.max(now - lastUpdate, 100), 1000);
        lastUpdate = now;
        const jump = Number(group.dataset.span) / 3;
        const seen = new Set();

        // Advance the clock's view of the data.
        let latest = null;
        for (const car of list) {
            const trail = car.trail || [];
            if (trail.length) {
                const t = trail[trail.length - 1][0];
                if (latest === null || t > latest) latest = t;
            }
        }
        if (latest !== null) {
            if (newest !== null && latest > newest && now > newestWall) {
                const observed = (latest - newest) / (now - newestWall);
                rate = Math.min(Math.max(rate * 0.7 + observed * 0.3, 0.2), 60);
            }
            if (newest === null || latest > newest) {
                newest = latest;
                newestWall = now;
            }
            const behind = delayMs(group) * rate;
            if (playhead === null || playhead < newest - 4 * behind) {
                playhead = newest - behind; // start, or catch up after a gap
            }
        }

        for (const car of list) {
            seen.add(car.number);
            let dot = cars.get(car.number);
            if (!dot) {
                const el = group.querySelector(`[data-car="${car.number}"]`)
                    || addDot(group, car.number);
                dot = { el, x: car.x, y: car.y, samples: [] };
                cars.set(car.number, dot);
            }
            const trail = car.trail || [];
            if (trail.length) {
                const last = dot.samples.length
                    ? dot.samples[dot.samples.length - 1][0] : -Infinity;
                for (const s of trail) if (s[0] > last) dot.samples.push(s);
                // Keep what playback may still need.
                const keepFrom = (playhead ?? newest) - 2000 * rate;
                while (dot.samples.length > 2 && dot.samples[1][0] < keepFrom) {
                    dot.samples.shift();
                }
            } else {
                // Placed by gap: glide to the new place.
                dot.samples = [];
                const far = Math.hypot(car.x - dot.x, car.y - dot.y) > jump;
                dot.fromX = far ? car.x : dot.x;
                dot.fromY = far ? car.y : dot.y;
                dot.toX = car.x;
                dot.toY = car.y;
                dot.start = now;
                dot.duration = glide;
            }
            dot.el.setAttribute("class", "car car-" + car.role);
            dot.el.querySelector("text").textContent = car.label;
        }

        for (const [number, dot] of cars) {
            if (!seen.has(number)) {
                dot.el.remove();
                cars.delete(number);
            }
        }
        // Dots drawn with the page that this update doesn't include.
        group.querySelectorAll("g.car").forEach((el) => {
            if (!seen.has(Number(el.dataset.car))) el.remove();
        });
    }

    // A car's place at time t, between the samples either side of it.
    function at(samples, t) {
        if (t <= samples[0][0]) return [samples[0][1], samples[0][2]];
        for (let i = 1; i < samples.length; i++) {
            const [t1, x1, y1] = samples[i];
            if (t <= t1) {
                const [t0, x0, y0] = samples[i - 1];
                const k = t1 > t0 ? (t - t0) / (t1 - t0) : 1;
                return [x0 + (x1 - x0) * k, y0 + (y1 - y0) * k];
            }
        }
        const last = samples[samples.length - 1];
        return [last[1], last[2]];
    }

    function frame(now) {
        if (playhead !== null && lastFrame !== null) {
            playhead += (now - lastFrame) * rate;
            // Never run ahead of the data: wait for it instead.
            if (playhead > newest) playhead = newest;
        }
        lastFrame = now;

        for (const dot of cars.values()) {
            if (dot.samples.length && playhead !== null) {
                [dot.x, dot.y] = at(dot.samples, playhead);
            } else if (dot.duration) {
                const t = Math.min((now - dot.start) / dot.duration, 1);
                dot.x = dot.fromX + (dot.toX - dot.fromX) * t;
                dot.y = dot.fromY + (dot.toY - dot.fromY) * t;
            }
            dot.el.setAttribute(
                "transform",
                `translate(${dot.x.toFixed(0)} ${dot.y.toFixed(0)})`
            );
        }
        requestAnimationFrame(frame);
    }

    // Each live update swaps in a new #car-feed element.
    function read() {
        const feed = document.getElementById("car-feed");
        if (!feed || feed === lastFeed) return;
        lastFeed = feed;
        try {
            apply(JSON.parse(feed.dataset.cars || "[]"));
        } catch (error) {
            console.warn("Car feed unreadable", error);
        }
    }

    document.addEventListener("DOMContentLoaded", () => {
        read();
        new MutationObserver(read).observe(document.body, {
            childList: true,
            subtree: true
        });
        requestAnimationFrame(frame);
    });
})();
"#;

/// The full dashboard page.
pub fn dashboard_page(view: &DashboardView) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (view.team_name) " — Strategy Dashboard" }
                style { (PreEscaped(STYLE)) }
                script src=(HTMX_JS) {}
                script src=(HTMX_WS_JS) {}
                // Sprint 6: Enable WebSocket reconnection and backlog replay.
                script { (PreEscaped(WS_RESUME_JS)) }
                script { (PreEscaped(CAR_MAP_JS)) }
            }
            // With no ws_url the page is static and makes no connection.
            body hx-ext="ws" ws-connect=[view.ws_url.as_deref()] {
                div.dashboard {
                    (header::header(view))
                    main.body {
                        (panels::timing_tower(view))
                        div.centre {
                            (panels::track_map(view))
                            (panels::sector_times(view))
                            (panels::offensive_recs(&view.offensive))
                            (panels::defensive_recs(&view.defensive))
                        }
                        (predictions::place_predictions(&view.predictions, view.predictions_note.as_deref()))
                    }
                    (snapshot::snapshot_bar(view))
                }
            }
        }
    }
}
