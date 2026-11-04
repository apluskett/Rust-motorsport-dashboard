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
