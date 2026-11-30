use sqlx::PgPool;

pub async fn write_race_state(
    pool: &PgPool,
    session_id: i64,
    lap_number: i16,
    state: serde_json::Value,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"
        INSERT INTO state_snapshots (session_id, lap_number, state)
        VALUES ($1, $2, $3)
        "#,
        session_id,
        lap_number,
        state
    )
    .execute(pool)
    .await?;

    Ok(())
}

/// Index one capture already filed in the data lake (`datalake.rs`), and
/// return its row id. `summary` says what the file holds; the capture
/// itself is only in the lake.
pub async fn index_capture(
    pool: &PgPool,
    session_id: i64,
    window_seconds: i16,
    lap_number: i16,
    lake_path: &str,
    summary: serde_json::Value,
) -> Result<i64, sqlx::Error> {
    // Not query!(): new queries would need `cargo sqlx prepare` against a
    // live database before the offline Docker build could check them.
    sqlx::query_scalar(
        r#"
        INSERT INTO captures (session_id, window_seconds, lap_number, lake_path, payload)
        VALUES ($1, $2, $3, $4, $5)
        RETURNING id
        "#,
    )
    .bind(session_id)
    .bind(window_seconds)
    .bind(lap_number)
    .bind(lake_path)
    .bind(summary)
    .fetch_one(pool)
    .await
}
