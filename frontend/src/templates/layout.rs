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
// The car this viewer chose in the driver menu (SETTINGS_JS), or null.
function chosenCar() {
    try {
        const n = Number(localStorage.getItem("focus"));
        return Number.isInteger(n) && n > 0 ? n : null;
    } catch (e) { return null; }
}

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
                last_seq: lastSeq,
                focus: chosenCar()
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
                        last_seq: lastSeq,
                        focus: chosenCar()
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
/// samples. Those are played back on F1's own timeline a steady delay
/// behind live, interpolating between real samples. "Live" is estimated
/// from the least-delayed recent arrivals (data can arrive late, never
/// early) and the replay speed from several seconds of them; the playback
/// clock is steered gently toward the delay, so it neither drifts behind
/// nor runs into the newest data. A 10x replay plays at 10x.
///
/// The delay is `data-delay` ms (MAP_DELAY_MS, default 1000), or longer
/// when the data needs it: if samples have been arriving up to 1.4 s old
/// (they come in batches, a little late), a 1 s delay would leave cars
/// waiting for data, so the delay holds at the stalest arrival of the last
/// 20 s plus a margin. The map's header shows the delay in use.
///
/// Startup: updates that land together (the backlog a new page is sent
/// on load) count as one arrival, and cars wait in place until
/// the replay speed is known (two arrivals at least `READY_GAP_MS` apart).
/// Playback then starts from exactly where they're shown and eases back to
/// the delay by running slower for a moment, so nothing jumps. Corrections
/// only ever speed the clock up or slow it down, within limits; it never
/// runs backwards.
///
/// Cars placed from timing (no position feed) come with a trail too, made
/// up by the bridge along the track on the race clock, so they play back
/// the same way. Cars with no trail at all (placed by gap) glide to each
/// new place over about the time since the last update. Cars missing from an update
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
    let arrivals = []; // [wall ms, newest F1 ms] for the last few seconds
    let delay = 1000; // wall ms behind live, in use
    let needed = []; // [wall ms, how stale the data got before it] per arrival
    let lastFrame = null;
    const WINDOW_MS = 8000; // arrivals used for live and speed estimates
    const NEEDED_MS = 20000; // how long a stale arrival keeps the delay up
    const MARGIN_MS = 100;
    const STEER_MS = 1500; // how quickly the clock corrects toward its target
    const BURST_MS = 150; // arrivals closer than this are one arrival
    const READY_GAP_MS = 700; // spacing that tells us the replay speed
    let ready = false; // replay speed known; playback running
    let waitingAt = null; // F1 time of the places cars wait at before that

    function showDelay() {
        const label = document.getElementById("map-delay");
        if (label) label.textContent = `${(delay / 1000).toFixed(1)} s behind live`;
    }

    // Where live is now, in F1 ms: the least-delayed recent arrival,
    // carried forward at the replay speed.
    function liveEdge(now) {
        let edge = -Infinity;
        for (const [wall, t] of arrivals) edge = Math.max(edge, t + (now - wall) * rate);
        return edge;
    }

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
        const sinceLast = now - lastUpdate;
        const glide = Math.min(Math.max(sinceLast, 100), 1000);
        lastUpdate = now;
        const jump = Number(group.dataset.span) / 3;
        const seen = new Set();

        // Update the clock's view of the data.
        let latest = null;
        for (const car of list) {
            const trail = car.trail || [];
            if (trail.length) {
                const t = trail[trail.length - 1][0];
                if (latest === null || t > latest) latest = t;
            }
        }
        if (latest !== null && newest !== null && latest < newest - WINDOW_MS * rate) {
            // Data from well before what we've shown: a replay restarted.
            arrivals = [];
            needed = [];
            newest = null;
            playhead = null;
            ready = false;
            waitingAt = null;
        }
        if (latest !== null && (newest === null || latest > newest)) {
            const prev = arrivals[arrivals.length - 1];
            if (prev && now - prev[0] > WINDOW_MS) {
                // A long silence (paused feed): measure everything afresh.
                arrivals = [];
                needed = [];
                ready = false;
            }
            const last = arrivals[arrivals.length - 1];
            if (last && now - last[0] < BURST_MS) {
                // Part of a burst (e.g. the page-load backlog): same arrival.
                last[0] = now;
                last[1] = latest;
            } else {
                // Just before this arrival, the newest data was this stale:
                // the delay must cover it or cars would have waited.
                if (ready) needed.push([now, (liveEdge(now) - newest) / rate]);
                arrivals.push([now, latest]);
            }
            newest = latest;
            while (arrivals.length > 2 && now - arrivals[0][0] > WINDOW_MS) arrivals.shift();
            while (needed.length && now - needed[0][0] > NEEDED_MS) needed.shift();

            const [w0, t0] = arrivals[0];
            if (now - w0 >= READY_GAP_MS) {
                rate = Math.min(Math.max((latest - t0) / (now - w0), 0.2), 60);
                const stalest = needed.reduce((m, [, ms]) => Math.max(m, ms), 0);
                delay = Math.max(delayMs(group), stalest + MARGIN_MS);
                if (!ready) {
                    // Start playback once, now that the speed is known. The
                    // gap between these first arrivals is the best early
                    // guess of how stale data gets, so start with a delay
                    // that covers it rather than creeping up to it.
                    const gap = (now - w0) / Math.max(arrivals.length - 1, 1);
                    needed.push([now, gap]);
                    delay = Math.max(delay, gap + MARGIN_MS);
                    ready = true;
                    // From where cars are shown now (their newest place
                    // before this arrival); steering eases back to `delay`.
                    playhead = waitingAt ?? latest;
                }
                showDelay();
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
                if (!ready) {
                    // Not playing yet: wait in one place, the newest known
                    // when waiting began (after any page-load burst).
                    if (waitingAt === null || sinceLast < BURST_MS) {
                        waitingAt = trail[trail.length - 1][0];
                    }
                    [dot.x, dot.y] = at(trail, waitingAt);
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
        if (ready && lastFrame !== null) {
            const dt = Math.min(now - lastFrame, 250);
            // Steer toward exactly `delay` behind live by running between
            // half and one and a half times the replay speed; never
            // backwards. Only a clock far behind (e.g. after the tab was
            // hidden) jumps forward.
            const error = liveEdge(now) - delay * rate - playhead;
            if (error > 4 * delay * rate) {
                playhead += error;
            } else {
                const pace = 1 + Math.min(Math.max(error / (STEER_MS * rate), -0.5), 0.5);
                playhead += dt * rate * pace;
            }
            // Never run ahead of the data: wait for it instead.
            if (playhead > newest) playhead = newest;
        }
        lastFrame = now;

        for (const dot of cars.values()) {
            if (dot.samples.length && ready) {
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

    // The map is drawn once, with the page. When the live session is at a
    // different circuit (a new session started), reload: the server draws
    // the page with the circuit it is getting data for. At most once every
    // 10 s, so a mismatch the reload can't fix doesn't loop.
    function wrongCircuit(feed) {
        const map = document.getElementById("track-map");
        if (!map || (feed.dataset.circuit || "") === (map.dataset.circuit || "")) return false;
        let last = 0;
        try { last = Number(sessionStorage.getItem("map-reload")) || 0; } catch (e) {}
        if (Date.now() - last < 10000) return false;
        try { sessionStorage.setItem("map-reload", String(Date.now())); } catch (e) {}
        location.reload();
        return true;
    }

    // Each live update swaps in a new #car-feed element.
    function read() {
        const feed = document.getElementById("car-feed");
        if (!feed || feed === lastFeed) return;
        lastFeed = feed;
        if (wrongCircuit(feed)) return;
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

// Before first paint, so the page never flashes the wrong theme: the saved
// choice, else the system's.
const THEME_BOOT_JS: &str = r#"
(function () {
    let saved = "system";
    try { saved = localStorage.getItem("theme") || "system"; } catch (e) {}
    const light = saved === "light" ||
        (saved === "system" && matchMedia("(prefers-color-scheme: light)").matches);
    document.documentElement.dataset.theme = light ? "light" : "dark";
})();
"#;

// The settings menu (templates/header.rs): open/close, theme, and the
// live / historic switch with its file upload.
const SETTINGS_JS: &str = r#"
(function () {
    function savedTheme() {
        try { return localStorage.getItem("theme") || "system"; } catch (e) { return "system"; }
    }
    function applyTheme(choice) {
        const light = choice === "light" ||
            (choice === "system" && matchMedia("(prefers-color-scheme: light)").matches);
        document.documentElement.dataset.theme = light ? "light" : "dark";
    }
    matchMedia("(prefers-color-scheme: light)").addEventListener("change", () => {
        if (savedTheme() === "system") applyTheme("system");
    });

    document.addEventListener("DOMContentLoaded", () => {
        const toggle = document.getElementById("settings-toggle");
        const panel = document.getElementById("settings-panel");
        if (!toggle || !panel) return;

        function open(yes) {
            panel.hidden = !yes;
            toggle.setAttribute("aria-expanded", yes ? "true" : "false");
        }
        toggle.addEventListener("click", () => open(panel.hidden));
        document.addEventListener("keydown", (e) => { if (e.key === "Escape") open(false); });
        document.addEventListener("click", (e) => {
            if (!panel.hidden && !panel.contains(e.target) && e.target !== toggle) open(false);
        });

        const theme = savedTheme();
        panel.querySelectorAll('input[name="theme"]').forEach((input) => {
            input.checked = input.value === theme;
            input.addEventListener("change", () => {
                try { localStorage.setItem("theme", input.value); } catch (e) {}
                applyTheme(input.value);
            });
        });

        const load = document.getElementById("historic-load");
        const onHistoricPage = new URLSearchParams(location.search).has("replay");
        panel.querySelectorAll('input[name="mode"]').forEach((input) => {
            input.addEventListener("change", () => {
                if (input.value === "live") {
                    if (onHistoricPage) location.href = "/";
                    load.hidden = true;
                } else {
                    load.hidden = false;
                }
            });
        });

        // --- Driver menu: this viewer's car. -----------------------------
        // The options come from the hidden #focus-roster each update
        // brings; the menu itself is never resent, so it stays open while
        // updates arrive. The choice goes to the server on the page's
        // socket, which then renders this page around that car.
        const select = document.getElementById("focus-select");
        let socket = null;
        let shownRoster = "";
        document.body.addEventListener("htmx:wsOpen", (e) => {
            socket = e.detail.socketWrapper;
            // The live socket sends the car with its resume message; a
            // replay socket has no resume, so tell it here.
            if (e.detail.elt?.getAttribute("ws-" + "connect") !== "/ws") {
                socket.send(JSON.stringify({ type: "focus", driver: chosenCar() }));
            }
        });
        function syncMenu() {
            const roster = document.getElementById("focus-roster");
            if (!roster || !select) return;
            const json = roster.dataset.roster || "[]";
            if (json !== shownRoster && document.activeElement !== select) {
                shownRoster = json;
                let cars = [];
                try { cars = JSON.parse(json); } catch (e) {}
                const keep = select.options[0];
                select.replaceChildren(keep);
                for (const car of cars) {
                    const option = document.createElement("option");
                    option.value = String(car.number);
                    option.textContent = car.code + "  #" + car.number;
                    select.appendChild(option);
                }
            }
            const shown = roster.dataset.focus || "";
            if (document.activeElement !== select && select.value !== shown) select.value = shown;
        }
        new MutationObserver(syncMenu).observe(document.querySelector(".top-bar"), {
            childList: true, subtree: true, attributes: true
        });
        syncMenu();
        select.addEventListener("change", () => {
            const n = Number(select.value);
            try {
                if (n > 0) localStorage.setItem("focus", String(n));
                else localStorage.removeItem("focus");
            } catch (e) {}
            if (socket) socket.send(JSON.stringify({ type: "focus", driver: n > 0 ? n : null }));
            select.blur();
        });

        const status = document.getElementById("historic-status");
        document.getElementById("historic-start").addEventListener("click", async () => {
            const file = document.getElementById("historic-file").files[0];
            if (!file) { status.textContent = "Choose a file first."; return; }
            const speed = document.getElementById("historic-speed").value;
            status.textContent = "Uploading " + file.name + "…";
            try {
                const reply = await fetch("/historic?speed=" + encodeURIComponent(speed), {
                    method: "POST",
                    headers: { "Content-Type": "application/octet-stream" },
                    body: file
                });
                const data = await reply.json().catch(() => ({}));
                if (!reply.ok) {
                    status.textContent = "Not loaded: " + (data.error || reply.statusText);
                    return;
                }
                location.href = "/?replay=" + data.id;
            } catch (error) {
                status.textContent = "Not loaded: " + error;
            }
        });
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
                title {
                    @if view.historic.is_some() { "HISTORIC · " }
                    (view.team_name) " — Strategy Dashboard"
                }
                script { (PreEscaped(THEME_BOOT_JS)) }
                style { (PreEscaped(STYLE)) }
                script src=(HTMX_JS) {}
                script src=(HTMX_WS_JS) {}
                // Sprint 6: Enable WebSocket reconnection and backlog replay.
                script { (PreEscaped(WS_RESUME_JS)) }
                script { (PreEscaped(CAR_MAP_JS)) }
                script { (PreEscaped(SETTINGS_JS)) }
            }
            // With no ws_url the page is static and makes no connection.
            body hx-ext="ws" ws-connect=[view.ws_url.as_deref()] {
                div.dashboard.historic[view.historic.is_some()] {
                    (header::historic_banner(view))
                    (header::header(view))
                    main.body {
                        (panels::timing_tower(view))
                        div.centre {
                            (panels::track_map(view))
                            (panels::sector_times(view))
                            (panels::offensive_recs(&view.offensive))
                            (panels::defensive_recs(&view.defensive))
                        }
                        (predictions::place_predictions(&view.predictions, &view.field, view.predictions_note.as_deref()))
                    }
                    (snapshot::snapshot_bar(view))
                }
            }
        }
    }
}
