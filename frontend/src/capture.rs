//! Snapshot buttons -> backend.
//!
//! A button posts `seconds=15` here (htmx). This forwards it to the
//! backend's `POST /snapshots`, which saves the last 15 seconds of race
//! data and predictions to the database flagged `capture`, then answers
//! with the footer re-rendered: that button pressed and a line saying what
//! was saved, or why not. The browser never talks to the backend directly.

use std::time::Duration;

use axum::{Form, extract::State};
use maud::Markup;
use serde::Deserialize;

use crate::templates::snapshot::{CaptureStatus, snapshot_bar_with};
use crate::view::SNAPSHOT_WINDOWS;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct Capture {
    client: reqwest::Client,
    /// The backend's `/snapshots` URL.
    url: String,
}

impl Capture {
    pub fn from_env() -> Self {
        Self::new(&backend_http_base())
    }

    pub fn new(base: &str) -> Self {
        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .expect("HTTP client builds with no TLS or proxy settings");
        Self {
            client,
            url: format!("{}/snapshots", base.trim_end_matches('/')),
        }
    }

    /// One line for the footer: what was saved, or why nothing was.
    async fn save(&self, seconds: u32) -> Result<String, String> {
        let response = self
            .client
            .post(&self.url)
            .json(&serde_json::json!({ "seconds": seconds }))
            .send()
            .await
            .map_err(|error| {
                eprintln!("Snapshot request to {} failed: {error}", self.url);
                "backend unreachable".to_owned()
            })?;
        if response.status().is_success() {
            let saved: Saved = response
                .json()
                .await
                .map_err(|_| "unreadable reply from backend".to_owned())?;
            Ok(saved.summary())
        } else {
            let status = response.status();
            let reason = response
                .json::<BackendError>()
                .await
                .map(|e| e.error)
                .unwrap_or_else(|_| status.to_string());
            Err(reason)
        }
    }
}

/// The backend's HTTP base URL: BACKEND_HTTP_URL, else worked out from
/// BACKEND_WS_URL, else localhost.
pub fn backend_http_base() -> String {
    std::env::var("BACKEND_HTTP_URL")
        .ok()
        .or_else(|| {
            std::env::var("BACKEND_WS_URL")
                .ok()
                .map(|ws| http_base(&ws))
        })
        .unwrap_or_else(|| "http://localhost:3000".to_owned())
}

/// `ws://backend:3000/ws` -> `http://backend:3000`.
fn http_base(ws_url: &str) -> String {
    let url = if let Some(rest) = ws_url.strip_prefix("wss://") {
        format!("https://{rest}")
    } else if let Some(rest) = ws_url.strip_prefix("ws://") {
        format!("http://{rest}")
    } else {
        ws_url.to_owned()
    };
    url.trim_end_matches('/').trim_end_matches("/ws").to_owned()
}

/// The backend's 201 reply (backend/src/api/snapshots.rs).
#[derive(Debug, Deserialize)]
struct Saved {
    /// `None` when the backend filed the capture in its data lake but
    /// couldn't index it in the database (it was down).
    id: Option<i64>,
    seconds: u64,
    /// Laps the leader had completed.
    lap: i16,
    /// Absent from older backends.
    #[serde(default)]
    total_laps: Option<u32>,
    timing_updates: usize,
    predictions: usize,
}

impl Saved {
    /// The lap as the header shows it: the one being run in a race (capped
    /// at the distance), laps completed otherwise. Same rule as bridge.rs.
    fn shown_lap(&self) -> i64 {
        let done = i64::from(self.lap);
        match self.total_laps {
            Some(total) => (done + 1).min(i64::from(total)),
            None => done,
        }
    }

    fn summary(&self) -> String {
        let plural = |n: usize| if n == 1 { "" } else { "s" };
        let saved = match self.id {
            Some(id) => format!("Saved snapshot #{id}"),
            None => "Saved snapshot (database down: filed, not indexed yet)".to_owned(),
        };
        format!(
            "{saved}: last {} s at lap {} ({} timing update{}, {} prediction{})",
            self.seconds,
            self.shown_lap(),
            self.timing_updates,
            plural(self.timing_updates),
            self.predictions,
            plural(self.predictions),
        )
    }
}

#[derive(Debug, Deserialize)]
struct BackendError {
    error: String,
}

#[derive(Debug, Deserialize)]
pub struct CaptureForm {
    seconds: u32,
}

pub async fn capture(State(capture): State<Capture>, Form(form): Form<CaptureForm>) -> Markup {
    let result = capture.save(form.seconds).await;
    let (text, failed) = match &result {
        Ok(summary) => (summary.clone(), false),
        Err(reason) => (format!("Not saved: {reason}"), true),
    };
    snapshot_bar_with(
        &SNAPSHOT_WINDOWS,
        Some(form.seconds),
        Some(CaptureStatus {
            text: &text,
            failed,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_base_comes_from_the_ws_url() {
        assert_eq!(http_base("ws://backend:3000/ws"), "http://backend:3000");
        assert_eq!(http_base("wss://example.org/ws/"), "https://example.org");
        assert_eq!(http_base("ws://localhost:3000"), "http://localhost:3000");
    }

    #[test]
    fn capture_url_has_one_slash() {
        assert_eq!(
            Capture::new("http://backend:3000/").url,
            "http://backend:3000/snapshots"
        );
    }

    #[test]
    fn summary_says_what_was_saved() {
        let saved: Saved = serde_json::from_str(
            r#"{"id": 7, "seconds": 15, "lap": 34, "entries": 21,
                "timing_updates": 20, "track_status": 0, "predictions": 1}"#,
        )
        .unwrap();
        assert_eq!(
            saved.summary(),
            "Saved snapshot #7: last 15 s at lap 34 (20 timing updates, 1 prediction)"
        );
    }

    #[test]
    fn an_unindexed_capture_still_says_it_was_saved() {
        let saved: Saved = serde_json::from_str(
            r#"{"id": null, "indexed": false, "seconds": 15, "lap": 3,
                "timing_updates": 2, "predictions": 1}"#,
        )
        .unwrap();
        assert!(saved.summary().starts_with("Saved snapshot (database down"));
    }

    #[test]
    fn summary_lap_matches_the_header() {
        let saved = |lap: i16, total: &str| {
            serde_json::from_str::<Saved>(&format!(
                r#"{{"id": 1, "seconds": 5, "lap": {lap}, "total_laps": {total},
                    "timing_updates": 1, "predictions": 0}}"#
            ))
            .unwrap()
            .shown_lap()
        };
        // 33 completed: the header says lap 34.
        assert_eq!(saved(33, "71"), 34);
        assert_eq!(saved(71, "71"), 71);
        assert_eq!(saved(0, "71"), 1);
        assert_eq!(saved(5, "null"), 5);
    }

    #[tokio::test]
    async fn unreachable_backend_shows_a_failure_not_a_crash() {
        // Nothing listens on port 9 (discard) locally.
        let client = Capture::new("http://127.0.0.1:9");
        let html = capture(State(client), Form(CaptureForm { seconds: 15 }))
            .await
            .into_string();
        assert!(html.contains("Not saved: backend unreachable"));
        assert!(html.contains("class=\"status failed\""));
        assert!(html.contains("value=\"15\" hx-post"));
    }
}
