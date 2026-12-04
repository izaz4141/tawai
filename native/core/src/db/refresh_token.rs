use anyhow::Result;

use crate::db::database::DatabasePool;
use crate::db::{refresh_token_pg, refresh_token_sq};

#[tracing::instrument(
    name = "db.refresh_token.create",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "create"),
    err
)]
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

#[tracing::instrument(
    name = "db.refresh_token.get_user",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "get_user"),
    err
)]
pub async fn get_user(pool: &DatabasePool, token_hash: &str, now: i64) -> Result<Option<String>> {
    match pool {
        DatabasePool::Sqlite(p) => refresh_token_sq::get_user(p, token_hash, now).await,
        DatabasePool::Postgres(p) => refresh_token_pg::get_user(p, token_hash, now).await,
    }
}

#[tracing::instrument(
    name = "db.refresh_token.extend",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "extend"),
    err
)]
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

#[tracing::instrument(
    name = "db.refresh_token.delete",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "delete"),
    err
)]
pub async fn delete(pool: &DatabasePool, token_hash: &str) -> Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => refresh_token_sq::delete(p, token_hash).await,
        DatabasePool::Postgres(p) => refresh_token_pg::delete(p, token_hash).await,
    }
}

#[tracing::instrument(
    name = "db.refresh_token.cleanup_expired",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "cleanup_expired"),
    err
)]
pub async fn cleanup_expired(pool: &DatabasePool, now: i64) -> Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => refresh_token_sq::cleanup_expired(p, now).await,
        DatabasePool::Postgres(p) => refresh_token_pg::cleanup_expired(p, now).await,
    }
}
