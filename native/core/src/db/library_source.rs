use anyhow::Result;

use crate::db::database::DatabasePool;
use crate::libsources::rule::SourceRules;
use crate::signals::library::LibrarySourceInfo;
use nadeko_core::master_key::KeyBytes;

#[derive(Debug)]
pub enum AddSourceError {
    Duplicate { source_id: String },
    Db(anyhow::Error),
}

impl std::fmt::Display for AddSourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Duplicate { source_id } => {
                write!(f, "duplicate source (already exists: {source_id})")
            }
            Self::Db(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for AddSourceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Duplicate { .. } => None,
            Self::Db(e) => Some(e.as_ref()),
        }
    }
}

impl From<anyhow::Error> for AddSourceError {
    fn from(e: anyhow::Error) -> Self {
        Self::Db(e)
    }
}

impl From<sqlx::Error> for AddSourceError {
    fn from(e: sqlx::Error) -> Self {
        Self::Db(e.into())
    }
}

pub fn can_access_source(owner_id: &str, user_id: &str, role: &str, access_rule: &str) -> bool {
    if role == "admin" {
        return true;
    }
    if owner_id == user_id {
        return true;
    }
    match access_rule {
        "" | "all" => true,
        "owner" => false,
        r if r.starts_with("role:") => role == &r[5..],
        json => serde_json::from_str::<Vec<String>>(json)
            .ok()
            .map(|ids| ids.iter().any(|id| id == user_id))
            .unwrap_or(false),
    }
}

/// A tawai source's identity is the remote source id from its `tawai://` URL,
/// so peers and backups agree on one id across the network. Other source types
/// (and URLs without `?source_id=`) get a locally generated UUID.
fn federated_source_id(source_type: &str, urls: &[String]) -> Option<String> {
    if source_type != "tawai" {
        return None;
    }
    urls.iter().find_map(|u| {
        crate::libsources::tawai::parse_tawai_url(u)
            .ok()
            .and_then(|conn| conn.source_id)
    })
}

#[tracing::instrument(
    name = "db.library_source.add_source",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "add_source"),
    err
)]
pub async fn add_source(
    pool: &DatabasePool,
    user_id: &str,
    urls: &[String],
    name: &str,
    source_type: &str,
    access_rule: &str,
    rules: &SourceRules,
    master_key: &KeyBytes,
) -> std::result::Result<String, AddSourceError> {
    let id = federated_source_id(source_type, urls);
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_source_sq::add_source(
                p,
                user_id,
                urls,
                name,
                source_type,
                access_rule,
                rules,
                master_key,
                id.as_deref(),
            )
            .await
        }
        DatabasePool::Postgres(p) => {
            super::library_source_pg::add_source(
                p,
                user_id,
                urls,
                name,
                source_type,
                access_rule,
                rules,
                master_key,
                id.as_deref(),
            )
            .await
        }
    }
}

#[tracing::instrument(
    name = "db.library_source.remove_source",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "remove_source"),
    err
)]
pub async fn remove_source(pool: &DatabasePool, source_id: &str) -> Result<bool> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_source_sq::remove_source(p, source_id).await,
        DatabasePool::Postgres(p) => super::library_source_pg::remove_source(p, source_id).await,
    }
}

#[tracing::instrument(
    name = "db.library_source.list_editable_sources",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "list_editable_sources"),
    err
)]
pub async fn list_editable_sources(
    pool: &DatabasePool,
    user_id: &str,
    role: &str,
    master_key: &KeyBytes,
) -> Result<Vec<LibrarySourceInfo>> {
    let accessible = list_accessible_sources(pool, user_id, role, master_key).await?;
    Ok(accessible
        .into_iter()
        .filter(|s| s.rules.is_editable(&s.source_type))
        .collect())
}

#[tracing::instrument(
    name = "db.library_source.list_accessible_sources",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "list_accessible_sources"),
    err
)]
pub async fn list_accessible_sources(
    pool: &DatabasePool,
    user_id: &str,
    role: &str,
    master_key: &KeyBytes,
) -> Result<Vec<LibrarySourceInfo>> {
    let all = list_all_sources(pool, master_key).await?;
    Ok(all
        .into_iter()
        .filter(|s| can_access_source(&s.owner_id, user_id, role, &s.access_rule))
        .collect())
}

#[tracing::instrument(
    name = "db.library_source.list_all_sources",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "list_all_sources"),
    err
)]
pub async fn list_all_sources(
    pool: &DatabasePool,
    master_key: &KeyBytes,
) -> Result<Vec<LibrarySourceInfo>> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_source_sq::list_all_sources(p, master_key).await,
        DatabasePool::Postgres(p) => {
            super::library_source_pg::list_all_sources(p, master_key).await
        }
    }
}

#[tracing::instrument(
    name = "db.library_source.get_source_by_track_id",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "get_source_by_track_id"),
    err
)]
pub async fn get_source_by_track_id(
    pool: &DatabasePool,
    track_id: &str,
    master_key: &KeyBytes,
) -> Result<Option<(String, String)>> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_source_sq::get_source_by_track_id(p, track_id, master_key).await
        }
        DatabasePool::Postgres(p) => {
            super::library_source_pg::get_source_by_track_id(p, track_id, master_key).await
        }
    }
}

#[tracing::instrument(
    name = "db.library_source.get_source_by_id",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "get_source_by_id"),
    err
)]
pub async fn get_source_by_id(
    pool: &DatabasePool,
    source_id: &str,
    master_key: &KeyBytes,
) -> Result<Option<LibrarySourceInfo>> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_source_sq::get_source_by_id(p, source_id, master_key).await
        }
        DatabasePool::Postgres(p) => {
            super::library_source_pg::get_source_by_id(p, source_id, master_key).await
        }
    }
}

/// Look up the full library source row backing a track, including access
/// metadata (`owner_id`, `access_rule`).
#[tracing::instrument(
    name = "db.library_source.get_source_info_by_track_id",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "get_source_info_by_track_id"),
    err
)]
pub async fn get_source_info_by_track_id(
    pool: &DatabasePool,
    track_id: &str,
    master_key: &KeyBytes,
) -> Result<Option<LibrarySourceInfo>> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_source_sq::get_source_info_by_track_id(p, track_id, master_key).await
        }
        DatabasePool::Postgres(p) => {
            super::library_source_pg::get_source_info_by_track_id(p, track_id, master_key).await
        }
    }
}

#[tracing::instrument(
    name = "db.library_source.get_source_by_url_and_owner",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "get_source_by_url_and_owner"),
    err
)]
pub async fn get_source_by_url_and_owner(
    pool: &DatabasePool,
    source_type: &str,
    url: &str,
    owner_id: &str,
    master_key: &KeyBytes,
) -> Result<Option<LibrarySourceInfo>> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_source_sq::get_source_by_url_and_owner(
                p,
                source_type,
                url,
                owner_id,
                master_key,
            )
            .await
        }
        DatabasePool::Postgres(p) => {
            super::library_source_pg::get_source_by_url_and_owner(
                p,
                source_type,
                url,
                owner_id,
                master_key,
            )
            .await
        }
    }
}

#[tracing::instrument(
    name = "db.library_source.get_urls_for_scan",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "get_urls_for_scan"),
    err
)]
pub async fn get_urls_for_scan(pool: &DatabasePool, master_key: &KeyBytes) -> Result<Vec<String>> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_source_sq::get_urls_for_scan(p, master_key).await,
        DatabasePool::Postgres(p) => {
            super::library_source_pg::get_urls_for_scan(p, master_key).await
        }
    }
}

#[tracing::instrument(
    name = "db.library_source.upsert_source",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "upsert_source"),
    err
)]
pub async fn upsert_source(
    pool: &DatabasePool,
    source_type: &str,
    urls: &[String],
    name: &str,
    owner_id: &str,
) -> Result<String> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_source_sq::upsert_source(p, source_type, urls, name, owner_id).await
        }
        DatabasePool::Postgres(p) => {
            super::library_source_pg::upsert_source(p, source_type, urls, name, owner_id).await
        }
    }
}

#[tracing::instrument(
    name = "db.library_source.touch_source_sync_at",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "touch_source_sync_at"),
    err
)]
pub async fn touch_source_sync_at(pool: &DatabasePool, source_id: &str) -> Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_source_sq::touch_source_sync_at(p, source_id).await
        }
        DatabasePool::Postgres(p) => {
            super::library_source_pg::touch_source_sync_at(p, source_id).await
        }
    }
}

#[tracing::instrument(
    name = "db.library_source.get_rules_by_track_id",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "get_rules_by_track_id"),
    err
)]
pub async fn get_rules_by_track_id(
    pool: &DatabasePool,
    track_id: &str,
) -> Result<Option<SourceRules>> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_source_sq::get_rules_by_track_id(p, track_id).await
        }
        DatabasePool::Postgres(p) => {
            super::library_source_pg::get_rules_by_track_id(p, track_id).await
        }
    }
}

#[tracing::instrument(
    name = "db.library_source.update_source",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "update_source"),
    err
)]
pub async fn update_source(
    pool: &DatabasePool,
    source_id: &str,
    name: &str,
    access_rule: &str,
    rules: &SourceRules,
) -> Result<bool> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_source_sq::update_source(p, source_id, name, access_rule, rules).await
        }
        DatabasePool::Postgres(p) => {
            super::library_source_pg::update_source(p, source_id, name, access_rule, rules).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::can_access_source;

    #[test]
    fn access_rule_all_allows_everyone() {
        assert!(can_access_source("owner-1", "user-1", "user", "all"));
    }

    #[test]
    fn access_rule_admin_allows_admin_and_owner_only() {
        assert!(can_access_source("owner-1", "admin-1", "admin", "role:admin"));
        assert!(can_access_source("owner-1", "owner-1", "user", "role:admin"));
        assert!(!can_access_source("owner-1", "user-1", "user", "role:admin"));
    }

    #[test]
    fn access_rule_users_allows_listed_users_and_owner() {
        let rule = r#"["user-1","user-2"]"#;
        assert!(can_access_source("owner-1", "user-1", "user", rule));
        assert!(can_access_source("owner-1", "user-2", "user", rule));
        assert!(can_access_source("owner-1", "owner-1", "user", rule));
        assert!(!can_access_source("owner-1", "user-3", "user", rule));
    }
}
