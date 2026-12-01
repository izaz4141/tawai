use anyhow::Result;

use crate::db::database::DatabasePool;
use crate::db::{refresh_token_pg, refresh_token_sq};

pub async fn create(
    pool: &DatabasePool,
    user_id: &str,
    token_hash: &str,
    expires_at: i64,
    now: i64,
) -> Result<()> {
    cleanup_expired(pool, now).await?;
    match pool {
        DatabasePool::Sqlite(p) => {
            refresh_token_sq::insert(p, user_id, token_hash, expires_at, now).await
        }
        DatabasePool::Postgres(p) => {
            refresh_token_pg::insert(p, user_id, token_hash, expires_at, now).await
        }
    }
}

pub async fn get_user(pool: &DatabasePool, token_hash: &str, now: i64) -> Result<Option<String>> {
    match pool {
        DatabasePool::Sqlite(p) => refresh_token_sq::get_user(p, token_hash, now).await,
        DatabasePool::Postgres(p) => refresh_token_pg::get_user(p, token_hash, now).await,
    }
}

pub async fn extend(
    pool: &DatabasePool,
    token_hash: &str,
    expires_at: i64,
    now: i64,
) -> Result<bool> {
    match pool {
        DatabasePool::Sqlite(p) => refresh_token_sq::extend(p, token_hash, expires_at, now).await,
        DatabasePool::Postgres(p) => refresh_token_pg::extend(p, token_hash, expires_at, now).await,
    }
}

pub async fn delete(pool: &DatabasePool, token_hash: &str) -> Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => refresh_token_sq::delete(p, token_hash).await,
        DatabasePool::Postgres(p) => refresh_token_pg::delete(p, token_hash).await,
    }
}

pub async fn delete_for_user(pool: &DatabasePool, user_id: &str) -> Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => refresh_token_sq::delete_for_user(p, user_id).await,
        DatabasePool::Postgres(p) => refresh_token_pg::delete_for_user(p, user_id).await,
    }
}

pub async fn cleanup_expired(pool: &DatabasePool, now: i64) -> Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => refresh_token_sq::cleanup_expired(p, now).await,
        DatabasePool::Postgres(p) => refresh_token_pg::cleanup_expired(p, now).await,
    }
}
