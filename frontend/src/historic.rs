//! Historic mode: the settings menu's "bring your own data" upload.
//!
//! ```text
//! browser  POST /historic?speed=10  (the file)  -> this -> backend POST /replays
//!          <- {"id": 3, ...} | {"error": "..."}
//! browser  GET /?replay=3     page with a HISTORIC banner, socket /ws?replay=3
//! browser  /ws?replay=3       -> bridge::serve_replay -> backend /replays/3/ws
//! ```
//!
//! The browser never talks to the backend directly, same as snapshots.
//! What each upload turned out to be (event, session, speed) is kept here
//! so the page can say what is being replayed and draw the right map.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::{
    Json,
    body::Bytes,
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};

use crate::track::{self, TrackOutline};

/// Shaping a full race capture takes ingestion a few seconds.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(180);
/// Largest file the page may send (the backend has the same limit).
pub const MAX_UPLOAD_BYTES: usize = 128 * 1024 * 1024;

/// The backend's reply to `POST /replays` (backend/src/replays.rs).
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ReplayInfo {
    pub id: u64,
    pub event_name: Option<String>,
    pub session_type: Option<String>,
    pub season: Option<u32>,
    pub messages: usize,
    pub rejected: usize,
    pub speed: u32,
    pub format: String,
}

impl ReplayInfo {
    /// For the banner: "2026 Las Vegas Grand Prix, race · your file · 10×".
    pub fn label(&self) -> String {
        let session = match self.session_type.as_deref() {
            Some("R") => "race",
            Some("Q") => "qualifying",
            Some("SQ") => "sprint qualifying",
            Some("FP1") => "practice 1",
            Some("FP2") => "practice 2",
            Some("FP3") => "practice 3",
            _ => "session",
        };
        let event = match (self.season, self.event_name.as_deref()) {
            (Some(y), Some(e)) => format!("{y} {e}"),
            (None, Some(e)) => e.to_owned(),
            _ => "Uploaded race".to_owned(),
        };
        format!("{event}, {session} · your file · {}×", self.speed)
    }
}

#[derive(Clone)]
pub struct Historic {
    client: reqwest::Client,
    /// The backend's base HTTP URL, e.g. `http://backend:3000`.
    http_base: String,
    /// The backend's base WebSocket URL, e.g. `ws://backend:3000`.
    ws_base: String,
    replays: Arc<RwLock<HashMap<u64, ReplayInfo>>>,
}

impl Historic {
    pub fn new(http_base: &str) -> Self {
        let http_base = http_base.trim_end_matches('/').to_owned();
        let ws_base = if let Some(rest) = http_base.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = http_base.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            http_base.clone()
        };
        Self {
            client: reqwest::Client::builder()
                .timeout(UPLOAD_TIMEOUT)
                .build()
                .expect("HTTP client builds with no TLS or proxy settings"),
            http_base,
            ws_base,
            replays: Arc::default(),
        }
    }

    pub fn info(&self, id: u64) -> Option<ReplayInfo> {
        self.replays
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .cloned()
    }

    /// The map for a replay's circuit, when we know it.
    pub fn track(&self, id: u64) -> Option<&'static TrackOutline> {
        self.info(id)?
            .event_name
            .as_deref()
            .and_then(track::for_event)
    }

    /// The backend socket a viewer of replay `id` reads from.
    pub fn ws_url(&self, id: u64) -> String {
        format!("{}/replays/{id}/ws", self.ws_base)
    }
}

#[derive(Debug, Deserialize)]
pub struct UploadQuery {
    #[serde(default)]
    speed: Option<u32>,
}

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(serde_json::json!({ "error": message.into() }))).into_response()
}

pub async fn upload(
    State(historic): State<Historic>,
    Query(query): Query<UploadQuery>,
    body: Bytes,
) -> Response {
    if body.is_empty() {
        return error(StatusCode::BAD_REQUEST, "the file is empty");
    }
    let url = format!(
        "{}/replays?speed={}",
        historic.http_base,
        query.speed.unwrap_or(10)
    );
    let reply = match historic.client.post(&url).body(body).send().await {
        Ok(reply) => reply,
        Err(e) => {
            eprintln!("Historic upload to {url} failed: {e}");
            return error(StatusCode::BAD_GATEWAY, "backend unreachable");
        }
    };
    let status = StatusCode::from_u16(reply.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let text = reply.text().await.unwrap_or_default();
    if !status.is_success() {
        let message = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v["error"].as_str().map(str::to_owned))
            .unwrap_or_else(|| status.to_string());
        return error(status, message);
    }
    match serde_json::from_str::<ReplayInfo>(&text) {
        Ok(info) => {
            historic
                .replays
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(info.id, info.clone());
            (StatusCode::CREATED, Json(info)).into_response()
        }
        Err(_) => error(StatusCode::BAD_GATEWAY, "unreadable reply from backend"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(session: &str) -> ReplayInfo {
        ReplayInfo {
            id: 3,
            event_name: Some("Las Vegas Grand Prix".into()),
            session_type: Some(session.into()),
            season: Some(2026),
            messages: 100,
            rejected: 0,
            speed: 10,
            format: "capture".into(),
        }
    }

    #[test]
    fn label_says_what_is_replaying() {
        assert_eq!(
            info("R").label(),
            "2026 Las Vegas Grand Prix, race · your file · 10×"
        );
        assert!(info("Q").label().contains("qualifying"));
    }

    #[test]
    fn urls_follow_the_backend_base() {
        let h = Historic::new("http://backend:3000/");
        assert_eq!(h.ws_url(3), "ws://backend:3000/replays/3/ws");
        assert_eq!(
            Historic::new("https://x.org").ws_url(1),
            "wss://x.org/replays/1/ws"
        );
    }

    #[test]
    fn a_known_replay_gets_its_map() {
        let h = Historic::new("http://backend:3000");
        assert!(h.track(3).is_none());
        h.replays.write().unwrap().insert(3, info("R"));
        assert_eq!(h.track(3).map(|t| t.circuit.as_str()), Some("Las Vegas"));
    }

    #[tokio::test]
    async fn unreachable_backend_is_an_error_reply() {
        let h = Historic::new("http://127.0.0.1:9");
        let reply = upload(
            State(h),
            Query(UploadQuery { speed: Some(10) }),
            Bytes::from_static(b"{}"),
        )
        .await;
        assert_eq!(reply.status(), StatusCode::BAD_GATEWAY);
    }
}
