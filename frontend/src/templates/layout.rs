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
