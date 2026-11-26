//! Integration tests: the real app, served on a local port, against a real
//! Postgres, driven the way ingestion and the frontend drive it.
//!
//! Each test gets its own fresh database (`#[sqlx::test]` creates one per
//! test from DATABASE_URL's server and applies `migrations/`), so they
//! can't see each other's rows. They need a Postgres to create databases
//! in, so they're ignored by plain `cargo test`:
//!
//! ```text
//! docker compose -f docker/docker-compose.yml up -d db     # or any Postgres
//! DATABASE_URL=postgres://msd:msd_dev_password@localhost:5432/motorsport \
//!     cargo test integration -- --ignored
//! ```

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

use crate::app::AppState;
use crate::simulation::runner::{self, RunnerSettings};

type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

const WAIT: Duration = Duration::from_secs(10);

/// The app on 127.0.0.1:<random>, with its simulation runner; returns the
/// address.
async fn serve(pool: PgPool) -> String {
    let (mut state, sim_rx) = AppState::new(pool);
    // A lake of its own per test (they run in parallel).
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    state.datalake = crate::datalake::DataLake::new(
        std::env::temp_dir().join(format!("msd-it-lake-{}-{n}", std::process::id())),
    );
    tokio::spawn(runner::run(
        state.clone(),
        RunnerSettings {
            iterations: 500,
            min_interval: Duration::from_millis(50),
            board_interval: Duration::from_millis(20),
            output_path: None,
            focus_driver: Some(4),
            fit_tyres: true,
        },
        sim_rx,
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move { axum::serve(listener, crate::app(state)).await.unwrap() });
    addr
}

async fn socket(addr: &str, path: &str) -> Socket {
    connect_async(format!("ws://{addr}{path}")).await.unwrap().0
}

/// Send one envelope and read the backend's reply.
async fn send(ws: &mut Socket, kind: &str, seq: u64, payload: Value) -> Value {
    let message = json!({
        "v": 1, "type": kind, "seq": seq,
        "sent_at": "2026-12-06T13:00:00.000Z", "payload": payload,
    });
    send_raw(ws, &message.to_string()).await
}

async fn send_raw(ws: &mut Socket, text: &str) -> Value {
    ws.send(Message::Text(text.into())).await.unwrap();
    loop {
        match tokio::time::timeout(WAIT, ws.next()).await.unwrap() {
            Some(Ok(Message::Text(reply))) => return serde_json::from_str(&reply).unwrap(),
            Some(Ok(_)) => continue,
            other => panic!("no reply: {other:?}"),
        }
    }
}

fn session(drivers: &[u32]) -> Value {
    json!({
        "season": 2026, "event_name": "Integration GP", "session_type": "R",
        "circuit": null, "started_at": null, "total_laps": 20, "status": "started",
        "source": "integration-test",
        "drivers": drivers.iter().map(|n| json!({
            "driver_number": n, "code": format!("D{n}"), "full_name": null, "team": null
        })).collect::<Vec<_>>(),
    })
}

fn timing(driver: u32, lap: u32, position: u32, gap_ms: i64) -> Value {
    json!({
        "driver_number": driver,
        "recorded_at": format!("2026-12-06T13:{:02}:{:02}.000Z", lap * 3 / 2 % 60, position * 2),
        "lap_number": lap, "position": position, "sector": null, "sector_time_ms": null,
        "lap_time_ms": 90_000 + i64::from(position) * 200, "gap_to_leader_ms": gap_ms,
        "compound": "MEDIUM", "tyre_age_laps": lap, "pit_in": false, "pit_out": false,
    })
}

/// A session and `laps` laps for `drivers`; every message acked.
async fn race(ws: &mut Socket, drivers: &[u32], laps: u32) -> u64 {
    let mut seq = 1;
    assert_eq!(
        send(ws, "session_start", seq, session(drivers)).await["type"],
        "ack"
    );
    for lap in 1..=laps {
        for (i, &d) in drivers.iter().enumerate() {
            seq += 1;
            let reply = send(
                ws,
                "timing_update",
                seq,
                timing(d, lap, i as u32 + 1, i as i64 * 1500),
            )
            .await;
            assert_eq!(reply["type"], "ack", "{reply}");
        }
    }
    seq
}

#[sqlx::test(migrations = "../migrations")]
#[ignore = "needs Postgres (DATABASE_URL); see the module docs"]
async fn integration_health(pool: PgPool) {
    let addr = serve(pool).await;
    let body = reqwest::get(format!("http://{addr}/health"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(body, "OK");
}

#[sqlx::test(migrations = "../migrations")]
#[ignore = "needs Postgres (DATABASE_URL); see the module docs"]
async fn integration_ingest_persists_what_it_acks(pool: PgPool) {
    let addr = serve(pool.clone()).await;
    let mut ws = socket(&addr, "/ingest").await;
    race(&mut ws, &[4, 44, 81], 3).await;

    let count = |sql: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(sql)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    assert_eq!(count("SELECT count(*) FROM sessions").await, 1);
    assert_eq!(count("SELECT count(*) FROM drivers").await, 3);
    // Timing updates are stored whole, as JSON (db_writer::write_race_state).
    assert_eq!(
        count("SELECT count(*) FROM state_snapshots WHERE trigger_reason = 'periodic'").await,
        9
    );

    // A reconnect resends session_start: same session, no duplicate.
    let mut again = socket(&addr, "/ingest").await;
    assert_eq!(
        send(&mut again, "session_start", 1, session(&[4, 44, 81])).await["type"],
        "ack"
    );
    assert_eq!(count("SELECT count(*) FROM sessions").await, 1);
}

#[sqlx::test(migrations = "../migrations")]
#[ignore = "needs Postgres (DATABASE_URL); see the module docs"]
async fn integration_ingest_nacks_bad_messages_and_stays_up(pool: PgPool) {
    let addr = serve(pool).await;
    let mut ws = socket(&addr, "/ingest").await;

    let reply = send(&mut ws, "timing_update", 1, timing(4, 1, 1, 0)).await;
    assert_eq!(
        (reply["type"].as_str(), reply["reason"].as_str()),
        (Some("nack"), Some("session_not_started"))
    );

    let reply = send_raw(&mut ws, "not json").await;
    assert_eq!(
        (reply["type"].as_str(), reply["seq"].as_u64()),
        (Some("nack"), Some(0))
    );

    assert_eq!(
        send(&mut ws, "session_start", 2, session(&[4])).await["type"],
        "ack"
    );
    let reply = send(&mut ws, "timing_update", 3, timing(4, 1, 99, 0)).await;
    assert_eq!(reply["reason"], "failed_validation");
    let reply = send(&mut ws, "timing_update", 4, timing(44, 1, 1, 0)).await;
    assert_eq!(reply["reason"], "unknown_driver_number");
    let reply = send(&mut ws, "telemetry", 5, json!({})).await;
    assert_eq!(reply["reason"], "unknown_message_type");

    // Still serving on the same connection.
    assert_eq!(
        send(&mut ws, "timing_update", 6, timing(4, 1, 1, 0)).await["type"],
        "ack"
    );

    // An unknown contract version is nacked and the socket closed.
    let v2 = json!({"v": 2, "type": "heartbeat", "seq": 7, "sent_at": "x", "payload": {}});
    assert_eq!(
        send_raw(&mut ws, &v2.to_string()).await["reason"],
        "unsupported_version"
    );
    let closed = tokio::time::timeout(WAIT, ws.next()).await.unwrap();
    assert!(
        matches!(closed, None | Some(Ok(Message::Close(_))) | Some(Err(_))),
        "{closed:?}"
    );

    // The backend is fine.
    let mut fresh = socket(&addr, "/ingest").await;
    assert_eq!(
        send(&mut fresh, "heartbeat", 1, json!({})).await["type"],
        "ack"
    );
}

#[sqlx::test(migrations = "../migrations")]
#[ignore = "needs Postgres (DATABASE_URL); see the module docs"]
async fn integration_browsers_get_predictions(pool: PgPool) {
    let addr = serve(pool.clone()).await;
    let mut browser = socket(&addr, "/ws").await;
    let hello = tokio::time::timeout(WAIT, browser.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(hello.to_text().unwrap().contains("hello"));

    let mut ws = socket(&addr, "/ingest").await;
    race(&mut ws, &[4, 44, 81], 4).await;

    let prediction = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let Some(Ok(Message::Text(text))) = browser.next().await else {
                panic!("browser socket closed");
            };
            let record: Value = serde_json::from_str(&text).unwrap();
            // A run can start before every car has reported (it predicts
            // with what has arrived); wait for one with the whole field.
            if record["type"] == "prediction"
                && record["predictions"]
                    .as_array()
                    .is_some_and(|p| p.len() == 3)
            {
                return record;
            }
        }
    })
    .await
    .expect("a prediction within 20 s");
    let predictions = prediction["predictions"].as_array().unwrap();
    for p in predictions {
        let total: f64 = p["position_probs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_f64().unwrap())
            .sum();
        assert!((total - 1.0).abs() < 1e-9);
    }
    assert_eq!(prediction["focus"]["driver_number"], 4);
    assert_eq!(prediction["model_version"], "tyre-model-v2-fit");

    // Persisted alongside: one prediction_runs row per run, at least.
    let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM prediction_runs")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(runs >= 1);
}

#[sqlx::test(migrations = "../migrations")]
#[ignore = "needs Postgres (DATABASE_URL); see the module docs"]
async fn integration_snapshots(pool: PgPool) {
    let addr = serve(pool.clone()).await;
    let client = reqwest::Client::new();
    let post = |seconds: u64| {
        client
            .post(format!("http://{addr}/snapshots"))
            .json(&json!({ "seconds": seconds }))
            .send()
    };
    assert_eq!(post(0).await.unwrap().status(), 400);
    assert_eq!(post(15).await.unwrap().status(), 409, "no session yet");

    let mut ws = socket(&addr, "/ingest").await;
    race(&mut ws, &[4, 44], 2).await;
    let reply = post(15).await.unwrap();
    assert_eq!(reply.status(), 201);
    let saved: Value = reply.json().await.unwrap();
    assert_eq!(saved["timing_updates"], 4);
    assert_eq!(saved["total_laps"], 20);

    assert_eq!(saved["indexed"], true);
    let path = saved["lake_path"].as_str().unwrap().to_owned();
    assert!(
        path.starts_with("season=2026/event=integration-gp/session=r/"),
        "{path}"
    );

    // Indexed in captures; the document itself is only in the lake, not
    // in the race tables.
    let (indexed, lap): (String, i16) =
        sqlx::query_as("SELECT lake_path, lap_number FROM captures")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((indexed.as_str(), lap), (path.as_str(), 2));
    let in_race_tables: i64 =
        sqlx::query_scalar("SELECT count(*) FROM state_snapshots WHERE trigger_reason = 'capture'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(in_race_tables, 0);

    // Listed and downloadable from the lake.
    let listed: Value = reqwest::get(format!("http://{addr}/snapshots"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        listed["captures"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == path.as_str())
    );
    let file: Value = reqwest::get(format!("http://{addr}/snapshots/file?path={path}"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        (file["kind"].as_str(), file["window_s"].as_u64()),
        (Some("capture"), Some(15))
    );
    for bad in ["../secret.json", "/etc/passwd", "season=2026/.hidden.json"] {
        let reply = reqwest::get(format!("http://{addr}/snapshots/file?path={bad}"))
            .await
            .unwrap();
        assert_eq!(reply.status(), 400, "{bad}");
    }
}

#[sqlx::test(migrations = "../migrations")]
#[ignore = "needs Postgres (DATABASE_URL); see the module docs"]
async fn integration_a_capture_survives_the_database_going_away(pool: PgPool) {
    let addr = serve(pool.clone()).await;
    let mut ws = socket(&addr, "/ingest").await;
    race(&mut ws, &[4, 44], 2).await;

    // Postgres gone (closed pool): the capture still saves, unindexed.
    pool.close().await;
    let reply = reqwest::Client::new()
        .post(format!("http://{addr}/snapshots"))
        .json(&json!({ "seconds": 15 }))
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 201);
    let saved: Value = reply.json().await.unwrap();
    assert_eq!(
        (saved["indexed"].as_bool(), saved["id"].is_null()),
        (Some(false), true)
    );
    assert!(saved["lake_path"].as_str().unwrap().ends_with(".json"));
}

#[sqlx::test(migrations = "../migrations")]
#[ignore = "needs Postgres (DATABASE_URL); see the module docs"]
async fn integration_historic_replay_is_private(pool: PgPool) {
    let addr = serve(pool.clone()).await;
    let lines: Vec<String> = std::iter::once(("session_start", session(&[4, 44])))
        .chain((1..=3).flat_map(|lap| {
            [(4, 1, 0), (44, 2, 1500)].map(|(d, p, g)| ("timing_update", timing(d, lap, p, g)))
        }))
        .enumerate()
        .map(|(i, (kind, payload))| {
            json!({"v": 1, "type": kind, "seq": i + 1,
                   "sent_at": "2026-12-06T13:00:00.000Z", "payload": payload})
            .to_string()
        })
        .collect();
    let client = reqwest::Client::new();
    let reply = client
        .post(format!("http://{addr}/replays?speed=60"))
        .body(lines.join("\n"))
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 201);
    let info: Value = reply.json().await.unwrap();
    assert_eq!(info["format"], "messages");

    let mut viewer = socket(&addr, &format!("/replays/{}/ws", info["id"])).await;
    let first = tokio::time::timeout(WAIT, viewer.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(first.to_text().unwrap().contains("Integration GP"));

    // Nothing reached the database: it isn't this weekend's data.
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM state_snapshots")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 0);

    let refused = client
        .post(format!("http://{addr}/replays"))
        .body("hello")
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 422);
}

#[sqlx::test(migrations = "../migrations")]
#[ignore = "needs Postgres (DATABASE_URL); see the module docs"]
async fn integration_startup_migrations_are_a_no_op_when_current(pool: PgPool) {
    // sqlx::test has applied migrations/; the backend's own startup call
    // must then find nothing to do, not fail.
    sqlx::migrate!("../migrations").run(&pool).await.unwrap();
    let applied: i64 = sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations")
        .fetch_one(&pool)
        .await
        .unwrap();
    let files = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../migrations"))
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|x| x == "sql")
        })
        .count();
    assert_eq!(applied as usize, files);
}
