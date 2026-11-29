#![forbid(unsafe_code)]

mod api;
mod app;
mod datalake;
mod db_writer;
#[cfg(test)]
mod integration_tests;
mod race_state;
mod replays;
mod simulation;
mod snapshots;
mod strategy;

use crate::app::AppState;
use crate::race_state::live::LiveError;
use crate::race_state::plausibility::{self, Implausible, Verdict};
use crate::race_state::state::{CarPositions, RaceMessage, RaceState, SessionStart, TrackStatus};
use crate::snapshots::EntryKind;

use axum::{
    Router,
    extract::{
        DefaultBodyLimit, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    response::Response,
    routing::{get, post},
};
use serde::Serialize;
use sqlx::{PgPool, postgres::PgPoolOptions};

#[derive(Serialize)]
struct RaceResponse {
    v: u32,

    #[serde(rename = "type")]
    message_type: String,

    seq: u64,

    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

impl RaceResponse {
    fn ack(seq: u64) -> Self {
        Self {
            v: 1,
            message_type: "ack".to_string(),
            seq,
            reason: None,
        }
    }

    fn nack(seq: u64, reason: &str) -> Self {
        Self {
            v: 1,
            message_type: "nack".to_string(),
            seq,
            reason: Some(reason.to_string()),
        }
    }
}

async fn send_response(socket: &mut WebSocket, response: RaceResponse) -> bool {
    let json = match serde_json::to_string(&response) {
        Ok(json) => json,
        Err(error) => {
            eprintln!("Failed to serialize response: {error}");
            return false;
        }
    };

    match socket.send(Message::Text(json.into())).await {
        Ok(()) => true,
        Err(error) => {
            eprintln!("Failed to send WebSocket response: {error}");
            false
        }
    }
}

async fn health_handler() -> &'static str {
    "OK"
}

async fn ingest_handler(ws: WebSocketUpgrade, State(state): State<AppState>) -> Response {
    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

/// What became of one timing update inside the live-race lock.
enum Outcome {
    /// Stored and the simulator was told.
    Applied,
    /// The same sample again. A replay or a reconnect resending its
    /// buffer, so there is nothing to store and nothing to complain about.
    Duplicate,
    /// Well formed, but it could not have happened.
    Implausible(Implausible),
    /// The live race itself refused it.
    Live(LiveError),
}

async fn handle_socket(mut socket: WebSocket, state: AppState) {
    let pool: PgPool = state.pool.clone();
    let mut session_id: Option<i64> = None;

    println!("WebSocket client connected");

    while let Some(result) = socket.recv().await {
        match result {
            Ok(Message::Text(text)) => {
                let message: RaceMessage = match serde_json::from_str(text.as_str()) {
                    Ok(message) => message,
                    Err(error) => {
                        eprintln!("Malformed message envelope: {error}");

                        // Sequence 0 means the original sequence
                        // could not be recovered from the message.
                        if !send_response(&mut socket, RaceResponse::nack(0, "malformed")).await {
                            break;
                        }

                        continue;
                    }
                };

                let seq = message.seq;

                if message.v != 1 {
                    eprintln!("Unsupported protocol version {} for seq {}", message.v, seq);

                    let _ =
                        send_response(&mut socket, RaceResponse::nack(seq, "unsupported_version"))
                            .await;

                    break;
                }

                println!("Received message seq={} type={}", seq, message.message_type);

                match message.message_type.as_str() {
                    "timing_update" => {
                        // A timing update requires a session to have started first.
                        let current_session_id = match session_id {
                            Some(id) => id,
                            None => {
                                if !send_response(
                                    &mut socket,
                                    RaceResponse::nack(seq, "session_not_started"),
                                )
                                .await
                                {
                                    break;
                                }
                                continue;
                            }
                        };

                        // Preserve the original JSON for the database writer.
                        let payload_json = message.payload.clone();

                        let race_state: RaceState = match serde_json::from_value(message.payload) {
                            Ok(state) => state,
                            Err(error) => {
                                eprintln!("Malformed timing_update payload for seq {seq}: {error}");

                                if !send_response(&mut socket, RaceResponse::nack(seq, "malformed"))
                                    .await
                                {
                                    break;
                                }
                                continue;
                            }
                        };

                        // Validate through the public handler intended for this purpose.
                        let race_state =
                            match crate::race_state::handler::handle_race_state(race_state).await {
                                Ok(state) => state,
                                Err(error) => {
                                    eprintln!(
                                        "Timing update validation failed for seq {seq}: {error}"
                                    );

                                    if !send_response(
                                        &mut socket,
                                        RaceResponse::nack(seq, "failed_validation"),
                                    )
                                    .await
                                    {
                                        break;
                                    }
                                    continue;
                                }
                            };

                        // Update the live race before persisting, so a database
                        // outage doesn't stop predictions.
                        // Judged and applied under one lock: checking first and
                        // applying after would let two connections both pass a
                        // check against the same stored sample.
                        let outcome = {
                            let mut live = state.live.write().await;

                            let settled = live.order_settled(&race_state.recorded_at);
                            let verdict = live
                                .drivers
                                .get(&race_state.driver_number)
                                .map_or(Ok(Verdict::Fresh), |previous| {
                                    plausibility::check(previous, &race_state, settled)
                                });

                            match verdict {
                                Err(reason) => Outcome::Implausible(reason),
                                Ok(Verdict::Duplicate) => Outcome::Duplicate,
                                Ok(Verdict::Fresh) => match live.apply_timing(&race_state) {
                                    Ok(()) => {
                                        state.race_changed(live.version);
                                        Outcome::Applied
                                    }
                                    Err(error) => Outcome::Live(error),
                                },
                            }
                        };

                        match outcome {
                            Outcome::Applied => {}

                            Outcome::Duplicate => {
                                // Ack so a careful sender stops retrying, then
                                // skip the write: the stored sample is already
                                // this one.
                                if !send_response(&mut socket, RaceResponse::ack(seq)).await {
                                    break;
                                }
                                continue;
                            }

                            Outcome::Implausible(reason) => {
                                eprintln!(
                                    "Implausible timing update seq {seq} for driver {}: {reason}",
                                    race_state.driver_number
                                );

                                if !send_response(
                                    &mut socket,
                                    RaceResponse::nack(seq, "implausible"),
                                )
                                .await
                                {
                                    break;
                                }
                                continue;
                            }

                            Outcome::Live(error) => {
                                let reason = match &error {
                                    LiveError::UnknownDriver(number) => {
                                        eprintln!(
                                            "Unknown driver {number} in timing_update seq {seq}"
                                        );
                                        "unknown_driver_number"
                                    }
                                    LiveError::BadTimestamp(at) => {
                                        eprintln!(
                                            "Unreadable recorded_at {at:?} in timing_update seq {seq}"
                                        );
                                        "malformed"
                                    }
                                };

                                if !send_response(&mut socket, RaceResponse::nack(seq, reason))
                                    .await
                                {
                                    break;
                                }
                                continue;
                            }
                        }

                        // Buffer for snapshot capture even if the database is down.
                        state
                            .snapshots
                            .record(EntryKind::TimingUpdate, payload_json.clone());

                        let lap: i16 = race_state
                            .lap_number
                            .and_then(|n| i16::try_from(n).ok())
                            .unwrap_or(0);

                        // Persist the validated timing update.
                        if let Err(error) = db_writer::write_race_state(
                            &pool,
                            current_session_id,
                            lap,
                            payload_json,
                        )
                        .await
                        {
                            eprintln!("Failed to persist timing update for seq {seq}: {error}");

                            if !send_response(
                                &mut socket,
                                RaceResponse::nack(seq, "database_error"),
                            )
                            .await
                            {
                                break;
                            }
                            continue;
                        }

                        println!(
                            "Persisted timing update: session_id={}, driver_number={}, position={}",
                            current_session_id,
                            race_state.driver_number,
                            race_state.position.unwrap_or(0)
                        );
                    }

                    "session_start" => {
                        let start: SessionStart = match serde_json::from_value(message.payload) {
                            Ok(start) => start,
                            Err(error) => {
                                eprintln!("Malformed session_start payload for seq {seq}: {error}");
                                if !send_response(&mut socket, RaceResponse::nack(seq, "malformed"))
                                    .await
                                {
                                    break;
                                }
                                continue;
                            }
                        };

                        let season: i16 = match i16::try_from(start.season) {
                            Ok(value) => value,
                            Err(_) => {
                                eprintln!("Season {} does not fit SMALLINT", start.season);
                                if !send_response(&mut socket, RaceResponse::nack(seq, "malformed"))
                                    .await
                                {
                                    break;
                                }
                                continue;
                            }
                        };

                        let mut tx = match pool.begin().await {
                            Ok(tx) => tx,
                            Err(error) => {
                                eprintln!("Failed to begin transaction: {error}");
                                if !send_response(
                                    &mut socket,
                                    RaceResponse::nack(seq, "database_error"),
                                )
                                .await
                                {
                                    break;
                                }
                                continue;
                            }
                        };

                        // FIX: ::timestamptz cast, and ON CONFLICT so a reconnect
                        // re-uses the session instead of hitting the unique constraint.
                        let new_session_id: i64 = match sqlx::query_scalar(
                            r#"
        INSERT INTO sessions
            (season, event_name, session_type, circuit, started_at, source)
        VALUES ($1, $2, $3, $4, $5::timestamptz, $6)
        ON CONFLICT (season, event_name, session_type)
            DO UPDATE SET source = EXCLUDED.source
        RETURNING id
        "#,
                        )
                        .bind(season)
                        .bind(&start.event_name)
                        .bind(&start.session_type)
                        .bind(&start.circuit)
                        .bind(&start.started_at)
                        .bind(&start.source)
                        .fetch_one(&mut *tx)
                        .await
                        {
                            Ok(id) => id,
                            Err(error) => {
                                eprintln!("Failed to insert session: {error}");
                                if !send_response(
                                    &mut socket,
                                    RaceResponse::nack(seq, "database_error"),
                                )
                                .await
                                {
                                    break;
                                }
                                continue;
                            }
                        };

                        let mut driver_insert_failed = false;

                        for driver in &start.drivers {
                            let driver_number: i16 = match i16::try_from(driver.driver_number) {
                                Ok(value) => value,
                                Err(_) => {
                                    eprintln!(
                                        "Driver number {} does not fit SMALLINT",
                                        driver.driver_number
                                    );
                                    driver_insert_failed = true;
                                    break;
                                }
                            };

                            // FIX: ON CONFLICT here too, same reconnect reason.
                            if let Err(error) = sqlx::query(
                                r#"
            INSERT INTO drivers (session_id, driver_number, code, full_name, team)
            VALUES ($1, $2, $3, $4, $5)
            ON CONFLICT (session_id, driver_number)
                DO UPDATE SET code = EXCLUDED.code,
                              full_name = EXCLUDED.full_name,
                              team = EXCLUDED.team
            "#,
                            )
                            .bind(new_session_id)
                            .bind(driver_number)
                            .bind(&driver.code)
                            .bind(&driver.full_name)
                            .bind(&driver.team)
                            .execute(&mut *tx)
                            .await
                            {
                                eprintln!("Failed to insert driver: {error}");
                                driver_insert_failed = true;
                                break;
                            }
                        }

                        if driver_insert_failed {
                            let _ = tx.rollback().await;
                            if !send_response(
                                &mut socket,
                                RaceResponse::nack(seq, "database_error"),
                            )
                            .await
                            {
                                break;
                            }
                            continue;
                        }

                        if let Err(error) = tx.commit().await {
                            eprintln!("Failed to commit session: {error}");
                            if !send_response(
                                &mut socket,
                                RaceResponse::nack(seq, "database_error"),
                            )
                            .await
                            {
                                break;
                            }
                            continue;
                        }

                        session_id = Some(new_session_id);
                        {
                            let mut live = state.live.write().await;
                            live.apply_session(new_session_id, &start);
                            state.race_changed(live.version);
                        }
                        println!(
                            "Started session {} with {} drivers",
                            new_session_id,
                            start.drivers.len()
                        );
                    }

                    "track_status" => {
                        // Flag state belongs to a session, like timing data.
                        if session_id.is_none() {
                            if !send_response(
                                &mut socket,
                                RaceResponse::nack(seq, "session_not_started"),
                            )
                            .await
                            {
                                break;
                            }
                            continue;
                        }

                        let status_json = message.payload.clone();
                        let status = match serde_json::from_value::<TrackStatus>(message.payload) {
                            Ok(status) => status,
                            Err(error) => {
                                eprintln!("Malformed track_status payload for seq {seq}: {error}");
                                if !send_response(&mut socket, RaceResponse::nack(seq, "malformed"))
                                    .await
                                {
                                    break;
                                }
                                continue;
                            }
                        };

                        let applied = {
                            let mut live = state.live.write().await;
                            let result = live.apply_track_status(&status);
                            if result.is_ok() {
                                state.race_changed(live.version);
                            }
                            result
                        };
                        if let Err(error) = applied {
                            eprintln!("Track status rejected for seq {seq}: {error:?}");
                            if !send_response(
                                &mut socket,
                                RaceResponse::nack(seq, "failed_validation"),
                            )
                            .await
                            {
                                break;
                            }
                            continue;
                        }
                        state.snapshots.record(EntryKind::TrackStatus, status_json);
                        println!(
                            "Track status: {:?} at {}",
                            status.status, status.recorded_at
                        );
                    }

                    "car_positions" => {
                        // Positions only mean something once there are cars.
                        if session_id.is_none() {
                            if !send_response(
                                &mut socket,
                                RaceResponse::nack(seq, "session_not_started"),
                            )
                            .await
                            {
                                break;
                            }
                            continue;
                        }
                        let positions =
                            match serde_json::from_value::<CarPositions>(message.payload) {
                                Ok(positions) => positions,
                                Err(error) => {
                                    eprintln!(
                                        "Malformed car_positions payload for seq {seq}: {error}"
                                    );
                                    if !send_response(
                                        &mut socket,
                                        RaceResponse::nack(seq, "malformed"),
                                    )
                                    .await
                                    {
                                        break;
                                    }
                                    continue;
                                }
                            };
                        // Not persisted or snapshotted: several a second, and
                        // they only move dots on the map.
                        state.live.write().await.apply_positions(&positions);
                        state.board_changed();
                    }

                    "race_control" | "weather" => {
                        // Flags and weather belong to a session, and only
                        // change what the dashboard shows: no new
                        // simulation run, just a board update.
                        let applied = if session_id.is_none() {
                            Err("session_not_started")
                        } else {
                            let mut live = state.live.write().await;
                            apply_side_message(&mut live, &message.message_type, message.payload)
                        };
                        match applied {
                            Ok(()) => state.board_changed(),
                            Err(reason) => {
                                eprintln!(
                                    "{} rejected for seq {seq}: {reason}",
                                    message.message_type
                                );
                                if !send_response(&mut socket, RaceResponse::nack(seq, reason))
                                    .await
                                {
                                    break;
                                }
                                continue;
                            }
                        }
                    }

                    "track_outline" => {
                        // The circuit's shape: kept with the race (a page
                        // opened later gets it on connect) and sent to every
                        // dashboard now. Not persisted or snapshotted.
                        let applied = if session_id.is_none() {
                            Err("session_not_started")
                        } else {
                            apply_track_outline(&state, message.payload).await
                        };
                        if let Err(reason) = applied {
                            eprintln!("track_outline rejected for seq {seq}: {reason}");
                            if !send_response(&mut socket, RaceResponse::nack(seq, reason)).await {
                                break;
                            }
                            continue;
                        }
                    }

                    "heartbeat" => {}

                    unknown_type => {
                        eprintln!("Unknown message type '{}' for seq {}", unknown_type, seq);

                        if !send_response(
                            &mut socket,
                            RaceResponse::nack(seq, "unknown_message_type"),
                        )
                        .await
                        {
                            break;
                        }

                        continue;
                    }
                }

                // ACK supported messages that pass validation.
                if !send_response(&mut socket, RaceResponse::ack(seq)).await {
                    break;
                }
            }

            Ok(Message::Close(_)) => {
                println!("WebSocket client disconnected");
                break;
            }

            Ok(_) => {
                // Ignore binary, ping, and pong frames here.
            }

            Err(error) => {
                eprintln!("WebSocket receive error: {error}");
                break;
            }
        }
    }

    println!("WebSocket connection closed");
}

/// A `race_control` or `weather` payload, parsed, validated and applied
/// to the live race; the nack reason if not.
fn apply_side_message(
    live: &mut race_state::live::LiveRace,
    kind: &str,
    payload: serde_json::Value,
) -> Result<(), &'static str> {
    use race_state::state::{RaceControl, Weather};
    use race_state::validation::{validate_race_control, validate_weather};
    let result = match kind {
        "race_control" => {
            let flag: RaceControl = serde_json::from_value(payload).map_err(|_| "malformed")?;
            validate_race_control(&flag).map_err(|_| "failed_validation")?;
            live.apply_race_control(&flag)
        }
        _ => {
            let weather: Weather = serde_json::from_value(payload).map_err(|_| "malformed")?;
            validate_weather(&weather).map_err(|_| "failed_validation")?;
            live.apply_weather(&weather)
        }
    };
    result.map_err(|_| "failed_validation")
}

/// A `track_outline` payload, parsed, validated, stored on the live race
/// and broadcast to dashboards; the nack reason if not.
async fn apply_track_outline(
    state: &AppState,
    payload: serde_json::Value,
) -> Result<(), &'static str> {
    use race_state::state::TrackOutline;
    use race_state::validation::validate_track_outline;
    let outline: TrackOutline = serde_json::from_value(payload).map_err(|_| "malformed")?;
    validate_track_outline(&outline).map_err(|_| "failed_validation")?;
    let frame = outline.frame();
    println!(
        "Track outline for {} {}: {} points ({})",
        outline.season,
        outline.event_name,
        outline.points.len(),
        outline.source
    );
    state
        .live
        .write()
        .await
        .apply_track_outline(outline)
        .map_err(|_| "failed_validation")?;
    // An error here only means no dashboard is connected.
    let _ = state.predictions.send(frame.into());
    Ok(())
}

/// Every route the backend serves. Separate from `main` so the integration
/// tests (`integration_tests.rs`) serve exactly the same app.
fn app(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health_handler))
        .route("/ingest", get(ingest_handler))
        .route("/ws", get(api::ws::ws_handler))
        .route(
            "/snapshots",
            post(api::snapshots::capture_handler).get(api::snapshots::list_handler),
        )
        .route("/snapshots/file", get(api::snapshots::file_handler))
        .route(
            "/replays",
            post(api::replays::start_handler)
                .layer(DefaultBodyLimit::max(api::replays::MAX_UPLOAD_BYTES)),
        )
        .route("/replays/{id}/ws", get(api::replays::ws_handler))
        .with_state(state)
}

#[tokio::main]
async fn main() {
    // Load variables from backend/.env if the file exists.
    // Environment variables already provided by the shell are retained.
    dotenvy::dotenv().ok();

    let database_url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");

    // Connect before building or serving the application.
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&database_url)
        .await
        .expect("Failed to connect to PostgreSQL");

    println!("Connected to PostgreSQL");

    // Bring the schema up to date before anything reads or writes it. sqlx
    // records each applied file in `_sqlx_migrations`, so an up-to-date
    // database runs nothing and a new `000N_*.sql` runs just that file.
    // A failed (or edited, already-applied) migration stops the backend
    // here on purpose: the healthcheck then fails and nothing downstream
    // starts on a half-migrated schema. The files are compiled into the
    // binary (see build.rs), so the image needs no migrations folder.
    sqlx::migrate!("../migrations")
        .run(&pool)
        .await
        .expect("Failed to apply database migrations");

    println!("Database schema up to date");

    let (state, sim_rx) = AppState::new(pool);
    // Subscribed before the runner starts, so no prediction is missed.
    tokio::spawn(snapshots::record_predictions(
        state.snapshots.clone(),
        state.predictions.subscribe(),
    ));
    tokio::spawn(simulation::runner::run(
        state.clone(),
        simulation::runner::RunnerSettings::from_env(),
        sim_rx,
    ));

    let app = app(state);

    let bind_addr = std::env::var("BIND_ADDR").unwrap_or_else(|_| "0.0.0.0:3000".to_string());

    let listener = tokio::net::TcpListener::bind(&bind_addr)
        .await
        .unwrap_or_else(|e| panic!("Failed to bind to {bind_addr}: {e}"));

    println!("Server listening on {bind_addr}");

    axum::serve(listener, app)
        .await
        .expect("Axum server failed");
}
