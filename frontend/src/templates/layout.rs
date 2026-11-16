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

/// Glides the track map's car dots between live updates.
///
/// Each update replaces the hidden `#car-feed` element with the cars' new
/// places (JSON, SVG units). This script keeps one dot per car number and
/// moves each from where it is now to its new place over about the time
/// since the last update, so the dots move smoothly instead of jumping.
/// Cars missing from an update (retired, off track) are removed; new ones
/// appear where they first are. A move longer than a third of the map
/// (e.g. a car switching from an estimated to a live place) jumps.
const CAR_MAP_JS: &str = r#"
(function () {
    const SVG = "http://www.w3.org/2000/svg";
    const cars = new Map(); // car number -> dot state
    let lastFeed = null;
    let lastUpdate = 0;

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

    function apply(list) {
        const group = document.getElementById("cars");
        if (!group) return;
        const now = performance.now();
        const duration = Math.min(Math.max(now - lastUpdate, 100), 1000);
        lastUpdate = now;
        const jump = Number(group.dataset.span) / 3;
        const seen = new Set();

        for (const car of list) {
            seen.add(car.number);
            let dot = cars.get(car.number);
            if (!dot) {
                const el = group.querySelector(`[data-car="${car.number}"]`)
                    || addDot(group, car.number);
                dot = { el, x: car.x, y: car.y };
                cars.set(car.number, dot);
            }
            const far = Math.hypot(car.x - dot.x, car.y - dot.y) > jump;
            dot.fromX = far ? car.x : dot.x;
            dot.fromY = far ? car.y : dot.y;
            dot.toX = car.x;
            dot.toY = car.y;
            dot.start = now;
            dot.duration = duration;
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

    function frame(now) {
        for (const dot of cars.values()) {
            const t = Math.min((now - dot.start) / dot.duration, 1);
            dot.x = dot.fromX + (dot.toX - dot.fromX) * t;
            dot.y = dot.fromY + (dot.toY - dot.fromY) * t;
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
                        (panels::gaps(view))
                        div.centre {
                            (panels::track_map(view))
                            (panels::sector_times())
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
