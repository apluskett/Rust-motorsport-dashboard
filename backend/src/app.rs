//! State shared by every handler and background task.

use std::sync::Arc;

use axum::extract::FromRef;
use sqlx::PgPool;
use tokio::sync::{RwLock, broadcast, watch};

use crate::datalake::DataLake;
use crate::race_state::live::LiveRace;
use crate::replays::Replays;
use crate::simulation::runner::RunnerSettings;
use crate::snapshots::Snapshots;

/// Predictions buffered per browser socket before a slow one starts
/// skipping old ones.
const PREDICTION_BUFFER: usize = 16;

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub live: Arc<RwLock<LiveRace>>,
    /// The ingest handler sends the live race's version here after every
    /// change; the simulation runner wakes on it.
    pub sim_trigger: Arc<watch::Sender<u64>>,
    /// Bumped on every change the dashboard shows: everything that bumps
    /// `sim_trigger`, plus car positions, which don't change the race. The
    /// runner's board loop wakes on it.
    pub board_trigger: Arc<watch::Sender<u64>>,
    /// Every prediction, as the JSON sent to browsers.
    pub predictions: broadcast::Sender<Arc<str>>,
    /// The newest prediction, so a browser that connects mid-race gets one
    /// straight away instead of waiting for the next run.
    pub latest_prediction: Arc<RwLock<Option<Arc<str>>>>,
    /// The last minute of race data and predictions, for snapshot capture.
    pub snapshots: Snapshots,
    /// Where captures are filed (DATA_LAKE_DIR), apart from Postgres.
    pub datalake: DataLake,
    /// Historic-mode replays of uploaded race files (`replays.rs`).
    pub replays: Replays,
    /// Ingestion's capture-shaping endpoint, for raw captures uploaded to
    /// historic mode (SHAPER_URL).
    pub shaper_url: String,
    /// The live runner's settings, which replays start from.
    pub replay_settings: RunnerSettings,
    /// Cars each `/ws` client says its viewers are watching (the frontend
    /// sends `{"type": "watch", "drivers": [...]}`), by connection.
    pub watched: Watched,
}

/// Who is watching which cars, so the runner compares strategies for them.
#[derive(Clone, Default)]
pub struct Watched(Arc<std::sync::Mutex<std::collections::BTreeMap<u64, Vec<u32>>>>);

impl Watched {
    pub fn set(&self, connection: u64, drivers: Vec<u32>) {
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if drivers.is_empty() {
            all.remove(&connection);
        } else {
            all.insert(connection, drivers);
        }
    }

    /// Every watched car, each once, in the order first asked for.
    pub fn drivers(&self) -> Vec<u32> {
        let all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for &n in all.values().flatten() {
            if !out.contains(&n) {
                out.push(n);
            }
        }
        out
    }
}

impl AppState {
    pub fn new(pool: PgPool) -> (Self, watch::Receiver<u64>) {
        let (sim_trigger, sim_rx) = watch::channel(0);
        let (predictions, _) = broadcast::channel(PREDICTION_BUFFER);
        let state = Self {
            pool,
            live: Arc::new(RwLock::new(LiveRace::default())),
            sim_trigger: Arc::new(sim_trigger),
            board_trigger: Arc::new(watch::channel(0).0),
            predictions,
            latest_prediction: Arc::new(RwLock::new(None)),
            snapshots: Snapshots::from_env(),
            datalake: DataLake::from_env(),
            replays: Replays::default(),
            shaper_url: std::env::var("SHAPER_URL")
                .unwrap_or_else(|_| "http://localhost:8765/shape".to_string()),
            replay_settings: RunnerSettings::from_env(),
            watched: Watched::default(),
        };
        (state, sim_rx)
    }
}

impl AppState {
    /// The race changed: wake the simulator and the dashboard.
    pub fn race_changed(&self, version: u64) {
        self.sim_trigger.send_replace(version);
        self.board_changed();
    }

    /// Something only the dashboard shows changed (e.g. car positions).
    pub fn board_changed(&self) {
        self.board_trigger.send_modify(|n| *n = n.wrapping_add(1));
    }
}

/// Lets handlers that only need the database keep taking `State<PgPool>`.
impl FromRef<AppState> for PgPool {
    fn from_ref(state: &AppState) -> Self {
        state.pool.clone()
    }
}
