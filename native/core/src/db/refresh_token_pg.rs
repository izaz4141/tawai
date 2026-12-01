use anyhow::Result;
use sqlx::PgPool;

pub async fn insert(
    pool: &PgPool,
    user_id: &str,
    token_hash: &str,
    expires_at: i64,
    created_at: i64,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO refresh_tokens (token_hash, user_id, expires_at, created_at) VALUES ($1, $2, $3, $4)",
    )
    .bind(token_hash)
    .bind(user_id)
    .bind(expires_at)
    .bind(created_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn get_user(pool: &PgPool, token_hash: &str, now: i64) -> Result<Option<String>> {
    let user_id: Option<String> = sqlx::query_scalar(
        "SELECT user_id FROM refresh_tokens WHERE token_hash = $1 AND expires_at > $2",
    )
    .bind(token_hash)
    .bind(now)
    .fetch_optional(pool)
    .await?;
    Ok(user_id)
}

pub async fn extend(pool: &PgPool, token_hash: &str, expires_at: i64, now: i64) -> Result<bool> {
    let result = sqlx::query(
        "UPDATE refresh_tokens SET expires_at = $1 WHERE token_hash = $2 AND expires_at > $3",
    )
    .bind(expires_at)
    .bind(token_hash)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn delete(pool: &PgPool, token_hash: &str) -> Result<()> {
    sqlx::query("DELETE FROM refresh_tokens WHERE token_hash = $1")
        .bind(token_hash)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete_for_user(pool: &PgPool, user_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM refresh_tokens WHERE user_id = $1")
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn cleanup_expired(pool: &PgPool, now: i64) -> Result<()> {
    sqlx::query("DELETE FROM refresh_tokens WHERE expires_at <= $1")
        .bind(now)
        .execute(pool)
        .await?;
    Ok(())
}
