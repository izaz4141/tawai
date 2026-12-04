use crate::db::database::DatabasePool;
use crate::signals::playback::PlaybackRecord;
use crate::utils::master_key::KeyBytes;

#[tracing::instrument(
    name = "db.history.record_playback",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "record_playback"),
    err
)]
pub async fn record_playback(
    pool: &DatabasePool,
    user_id: &str,
    track_id: &str,
    source: &str,
) -> anyhow::Result<String> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::history_sq::record_playback(p, user_id, track_id, source).await
        }
        DatabasePool::Postgres(p) => {
            super::history_pg::record_playback(p, user_id, track_id, source).await
        }
    }
}

#[tracing::instrument(
    name = "db.history.get_recent_history",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "get_recent_history"),
    err
)]
pub async fn get_recent_history(
    pool: &DatabasePool,
    user_id: &str,
    limit: i32,
) -> anyhow::Result<Vec<PlaybackRecord>> {
    match pool {
        DatabasePool::Sqlite(p) => super::history_sq::get_recent_history(p, user_id, limit).await,
        DatabasePool::Postgres(p) => super::history_pg::get_recent_history(p, user_id, limit).await,
    }
}

#[tracing::instrument(
    name = "db.history.mark_scrobbled",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "mark_scrobbled"),
    err
)]
pub async fn mark_scrobbled(pool: &DatabasePool, history_id: &str) -> anyhow::Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => super::history_sq::mark_scrobbled(p, history_id).await,
        DatabasePool::Postgres(p) => super::history_pg::mark_scrobbled(p, history_id).await,
    }
}

#[tracing::instrument(
    name = "db.history.get_listenbrainz_token",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "get_listenbrainz_token")
)]
pub async fn get_listenbrainz_token(
    pool: &DatabasePool,
    user_id: &str,
    master_key: &KeyBytes,
) -> Option<String> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::history_sq::get_listenbrainz_token(p, user_id, master_key).await
        }
        DatabasePool::Postgres(p) => {
            super::history_pg::get_listenbrainz_token(p, user_id, master_key).await
        }
    }
}
