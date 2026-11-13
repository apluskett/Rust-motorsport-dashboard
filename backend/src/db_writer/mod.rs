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

/// Save one snapshot capture (see `snapshots.rs`) and return its row id.
/// `trigger_reason = 'capture'` is what marks it for the data lake export.
pub async fn write_capture(
    pool: &PgPool,
    session_id: i64,
    lap_number: i16,
    state: serde_json::Value,
) -> Result<i64, sqlx::Error> {
    // Not query!(): new queries would need `cargo sqlx prepare` against a
    // live database before the offline Docker build could check them.
    sqlx::query_scalar(
        r#"
        INSERT INTO state_snapshots (session_id, lap_number, trigger_reason, state)
        VALUES ($1, $2, 'capture', $3)
        RETURNING id
        "#,
    )
    .bind(session_id)
    .bind(lap_number)
    .bind(state)
    .fetch_one(pool)
    .await
}
