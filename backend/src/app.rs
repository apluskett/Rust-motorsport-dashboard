//! State shared by every handler and background task.

use std::sync::Arc;

use axum::extract::FromRef;
use sqlx::PgPool;
use tokio::sync::{RwLock, broadcast, watch};

use crate::race_state::live::LiveRace;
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
    /// Every prediction, as the JSON sent to browsers.
    pub predictions: broadcast::Sender<Arc<str>>,
    /// The newest prediction, so a browser that connects mid-race gets one
    /// straight away instead of waiting for the next run.
    pub latest_prediction: Arc<RwLock<Option<Arc<str>>>>,
    /// The last minute of race data and predictions, for snapshot capture.
    pub snapshots: Snapshots,
}

impl AppState {
    pub fn new(pool: PgPool) -> (Self, watch::Receiver<u64>) {
        let (sim_trigger, sim_rx) = watch::channel(0);
        let (predictions, _) = broadcast::channel(PREDICTION_BUFFER);
        let state = Self {
            pool,
            live: Arc::new(RwLock::new(LiveRace::default())),
            sim_trigger: Arc::new(sim_trigger),
            predictions,
            latest_prediction: Arc::new(RwLock::new(None)),
            snapshots: Snapshots::from_env(),
        };
        (state, sim_rx)
    }
}

/// Lets handlers that only need the database keep taking `State<PgPool>`.
impl FromRef<AppState> for PgPool {
    fn from_ref(state: &AppState) -> Self {
        state.pool.clone()
    }
}
