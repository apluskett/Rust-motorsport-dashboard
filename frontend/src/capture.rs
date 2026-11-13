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
    /// BACKEND_HTTP_URL, else worked out from BACKEND_WS_URL, else localhost.
    pub fn from_env() -> Self {
        let base = std::env::var("BACKEND_HTTP_URL")
            .ok()
            .or_else(|| {
                std::env::var("BACKEND_WS_URL")
                    .ok()
                    .map(|ws| http_base(&ws))
            })
            .unwrap_or_else(|| "http://localhost:3369".to_owned());
        Self::new(&base)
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

/// `ws://backend:3369/ws` -> `http://backend:3369`.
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
    id: i64,
    seconds: u64,
    lap: i16,
    timing_updates: usize,
    predictions: usize,
}

impl Saved {
    fn summary(&self) -> String {
        let plural = |n: usize| if n == 1 { "" } else { "s" };
        format!(
            "Saved snapshot #{}: last {} s at lap {} ({} timing update{}, {} prediction{})",
            self.id,
            self.seconds,
            self.lap,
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
        assert_eq!(http_base("ws://backend:3369/ws"), "http://backend:3369");
        assert_eq!(http_base("wss://example.org/ws/"), "https://example.org");
        assert_eq!(http_base("ws://localhost:3369"), "http://localhost:3369");
    }

    #[test]
    fn capture_url_has_one_slash() {
        assert_eq!(
            Capture::new("http://backend:3369/").url,
            "http://backend:3369/snapshots"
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
