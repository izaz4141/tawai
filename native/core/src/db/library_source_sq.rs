use anyhow::Result;
use sqlx::SqlitePool;
use uuid::Uuid;

use crate::db::library_source::{TrackDeleteTarget, UpdateSourceOutcome};
use crate::libsources::rule::{SourceRules, SourceRulesPatch};
use crate::signals::library::LibrarySourceInfo;
use nadeko_core::master_key::KeyBytes;

fn now() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

fn parse_urls(json: &str) -> Vec<String> {
    serde_json::from_str(json).unwrap_or_default()
}

fn encrypt_urls(urls: &[String], master_key: &KeyBytes) -> Vec<String> {
    urls.iter()
        .map(|u| crate::libsources::tawai::encrypt_url(u, master_key))
        .collect()
}

fn decrypt_urls(urls: Vec<String>, master_key: &KeyBytes) -> Vec<String> {
    urls.into_iter()
        .map(|u| crate::libsources::tawai::decrypt_url(&u, master_key))
        .collect()
}

pub async fn add_source(
    pool: &SqlitePool,
    user_id: &str,
    urls: &[String],
    name: &str,
    source_type: &str,
    access_rule: &str,
    rules: &SourceRules,
    master_key: &KeyBytes,
    explicit_id: Option<&str>,
) -> std::result::Result<String, crate::db::library_source::AddSourceError> {
    let urls = encrypt_urls(urls, master_key);
    let existing: Vec<(String, String)> = sqlx::query_as(
        "SELECT id, urls FROM library_sources WHERE owner_id = ? AND source_type = ?",
    )
    .bind(user_id)
    .bind(source_type)
    .fetch_all(pool)
    .await?;
    for (existing_id, existing_urls_json) in existing {
        let existing_urls = parse_urls(&existing_urls_json);
        if urls.iter().any(|u| existing_urls.contains(u)) {
            return Err(crate::db::library_source::AddSourceError::Duplicate {
                source_id: existing_id,
            });
        }
    }

    // A federated id is global: if any local user already added the same remote
    // source, the second add is a duplicate rather than a second backup.
    let id = match explicit_id {
        Some(explicit_id) => {
            let taken: Option<String> =
                sqlx::query_scalar("SELECT id FROM library_sources WHERE id = ?")
                    .bind(explicit_id)
                    .fetch_optional(pool)
                    .await?;
            if let Some(existing_id) = taken {
                return Err(crate::db::library_source::AddSourceError::Duplicate {
                    source_id: existing_id,
                });
            }
            explicit_id.to_string()
        }
        None => Uuid::new_v4().to_string(),
    };
    let now = now();
    let urls_json = serde_json::to_string(&urls).unwrap_or_else(|_| "[]".to_string());
    let rules_json = rules.to_json();
    sqlx::query(
        "INSERT INTO library_sources (id, source_type, urls, name, owner_id, access_rule, rules, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(source_type)
    .bind(&urls_json)
    .bind(name)
    .bind(user_id)
    .bind(access_rule)
    .bind(&rules_json)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;
    Ok(id)
}

pub async fn remove_source(pool: &SqlitePool, source_id: &str) -> Result<bool> {
    let source = sqlx::query_as::<_, (String, String, String, String, String, String, Option<String>, String, String)>(
        "SELECT id, source_type, urls, name, owner_id, access_rule, last_sync_at, created_at, updated_at FROM library_sources WHERE id = ?",
    )
    .bind(source_id)
    .fetch_optional(pool)
    .await?;

    let Some((_, source_type, _, name, owner_id, _, _, _, _)) = source else {
        return Ok(false);
    };

    super::library_sq::delete_tracks_by_source_id(pool, source_id).await?;

    if source_type.starts_with("recommendation:") {
        let collection_ids: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM collections WHERE name = ? AND user_id = ? AND is_smart = 0",
        )
        .bind(&name)
        .bind(&owner_id)
        .fetch_all(pool)
        .await?;
        for collection_id in &collection_ids {
            let remaining: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM collection_tracks WHERE collection_id = ?",
            )
            .bind(collection_id)
            .fetch_one(pool)
            .await?;
            if remaining == 0 {
                sqlx::query("DELETE FROM collections WHERE id = ?")
                    .bind(collection_id)
                    .execute(pool)
                    .await?;
            }
        }
    }

    let rows = sqlx::query("DELETE FROM library_sources WHERE id = ?")
        .bind(source_id)
        .execute(pool)
        .await?
        .rows_affected();
    Ok(rows > 0)
}

pub async fn list_all_sources(
    pool: &SqlitePool,
    master_key: &KeyBytes,
) -> Result<Vec<LibrarySourceInfo>> {
    let rows = sqlx::query_as::<_, (String, String, String, String, String, String, Option<String>, String, String, String)>(
        "SELECT id, source_type, urls, name, owner_id, access_rule, last_sync_at, created_at, updated_at, rules FROM library_sources ORDER BY created_at",
    )
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(
            |(
                id,
                source_type,
                urls_json,
                name,
                owner_id,
                access_rule,
                last_sync_at,
                created_at,
                updated_at,
                rules_json,
            )| {
                let rules = SourceRules::parse_for(&source_type, &rules_json);
                LibrarySourceInfo {
                    id,
                    source_type,
                    urls: decrypt_urls(parse_urls(&urls_json), master_key),
                    name,
                    last_sync_at,
                    owner_id,
                    access_rule,
                    rules,
                    created_at,
                    updated_at,
                }
            },
        )
        .collect())
}

pub async fn get_source_by_id(
    pool: &SqlitePool,
    source_id: &str,
    master_key: &KeyBytes,
) -> Result<Option<LibrarySourceInfo>> {
    let row = sqlx::query_as::<_, (String, String, String, String, String, String, Option<String>, String, String, String)>(
        "SELECT id, source_type, urls, name, owner_id, access_rule, last_sync_at, created_at, updated_at, rules FROM library_sources WHERE id = ?",
    )
    .bind(source_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(
        |(
            id,
            source_type,
            urls_json,
            name,
            owner_id,
            access_rule,
            last_sync_at,
            created_at,
            updated_at,
            rules_json,
        )| {
            let rules = SourceRules::parse_for(&source_type, &rules_json);
            LibrarySourceInfo {
                id,
                source_type,
                urls: decrypt_urls(parse_urls(&urls_json), master_key),
                name,
                last_sync_at,
                owner_id,
                access_rule,
                rules,
                created_at,
                updated_at,
            }
        },
    ))
}

pub async fn get_source_by_track_id(
    pool: &SqlitePool,
    track_id: &str,
    master_key: &KeyBytes,
) -> Result<Option<(String, String)>> {
    let row = sqlx::query_as::<_, (String, String)>(
        "SELECT ls.source_type, ls.urls FROM tracks t JOIN library_sources ls ON t.source_id = ls.id WHERE t.id = ?",
    )
    .bind(track_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(source_type, urls_json)| {
        let urls = decrypt_urls(parse_urls(&urls_json), master_key);
        (
            source_type,
            serde_json::to_string(&urls).unwrap_or(urls_json),
        )
    }))
}

pub async fn get_source_info_by_track_id(
    pool: &SqlitePool,
    track_id: &str,
    master_key: &KeyBytes,
) -> Result<Option<LibrarySourceInfo>> {
    let row = sqlx::query_as::<_, (String, String, String, String, String, String, Option<String>, String, String, String)>(
        "SELECT ls.id, ls.source_type, ls.urls, ls.name, ls.owner_id, ls.access_rule, ls.last_sync_at, ls.created_at, ls.updated_at, ls.rules FROM tracks t JOIN library_sources ls ON t.source_id = ls.id WHERE t.id = ?",
    )
    .bind(track_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(
        |(
            id,
            source_type,
            urls_json,
            name,
            owner_id,
            access_rule,
            last_sync_at,
            created_at,
            updated_at,
            rules_json,
        )| {
            let rules = SourceRules::parse_for(&source_type, &rules_json);
            LibrarySourceInfo {
                id,
                source_type,
                urls: decrypt_urls(parse_urls(&urls_json), master_key),
                name,
                last_sync_at,
                owner_id,
                access_rule,
                rules,
                created_at,
                updated_at,
            }
        },
    ))
}

pub async fn get_track_delete_target(
    pool: &SqlitePool,
    track_id: &str,
    master_key: &KeyBytes,
) -> Result<Option<TrackDeleteTarget>> {
    let row = sqlx::query_as::<_, (String, Option<String>, String, String, String, String, String, String, String, Option<String>, String, String, String)>(
        "SELECT t.file_path, t.file_hash, t.added_at, ls.id, ls.source_type, ls.urls, ls.name, ls.owner_id, ls.access_rule, ls.last_sync_at, ls.created_at, ls.updated_at, ls.rules FROM tracks t JOIN library_sources ls ON t.source_id = ls.id WHERE t.id = ?",
    )
    .bind(track_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(
        |(
            file_path,
            file_hash,
            added_at,
            id,
            source_type,
            urls_json,
            name,
            owner_id,
            access_rule,
            last_sync_at,
            created_at,
            updated_at,
            rules_json,
        )| {
            let rules = SourceRules::parse_for(&source_type, &rules_json);
            TrackDeleteTarget {
                file_path,
                file_hash,
                added_at,
                source: LibrarySourceInfo {
                    id,
                    source_type,
                    urls: decrypt_urls(parse_urls(&urls_json), master_key),
                    name,
                    last_sync_at,
                    owner_id,
                    access_rule,
                    rules,
                    created_at,
                    updated_at,
                },
            }
        },
    ))
}

pub async fn get_urls_for_scan(pool: &SqlitePool, master_key: &KeyBytes) -> Result<Vec<String>> {
    let rows = sqlx::query_scalar::<_, String>("SELECT urls FROM library_sources")
        .fetch_all(pool)
        .await?;
    Ok(rows
        .iter()
        .flat_map(|json| decrypt_urls(parse_urls(json), master_key))
        .collect())
}

pub async fn get_source_by_url_and_owner(
    pool: &SqlitePool,
    source_type: &str,
    url: &str,
    owner_id: &str,
    master_key: &KeyBytes,
) -> Result<Option<LibrarySourceInfo>> {
    let row = sqlx::query_as::<_, (String, String, String, String, String, String, Option<String>, String, String, String)>(
        "SELECT id, source_type, urls, name, owner_id, access_rule, last_sync_at, created_at, updated_at, rules FROM library_sources WHERE source_type = ? AND owner_id = ? AND EXISTS (SELECT 1 FROM json_each(library_sources.urls) WHERE json_each.value = ?)",
    )
    .bind(source_type)
    .bind(owner_id)
    .bind(url)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(
        |(
            id,
            source_type,
            urls_json,
            name,
            owner_id,
            access_rule,
            last_sync_at,
            created_at,
            updated_at,
            rules_json,
        )| {
            let rules = SourceRules::parse_for(&source_type, &rules_json);
            LibrarySourceInfo {
                id,
                source_type,
                urls: decrypt_urls(parse_urls(&urls_json), master_key),
                name,
                last_sync_at,
                owner_id,
                access_rule,
                rules,
                created_at,
                updated_at,
            }
        },
    ))
}

pub async fn upsert_source(
    pool: &SqlitePool,
    source_type: &str,
    urls: &[String],
    name: &str,
    owner_id: &str,
) -> Result<String> {
    let id = Uuid::new_v4().to_string();
    let now = now();
    let urls_json = serde_json::to_string(urls).unwrap_or_else(|_| "[]".to_string());
    let rules_json = SourceRules::defaults_for(source_type).to_json();
    let result: String = sqlx::query_scalar(
        "INSERT INTO library_sources (id, source_type, urls, name, owner_id, access_rule, rules, created_at, updated_at, last_sync_at)
         VALUES (?, ?, ?, ?, ?, 'all', ?, ?, ?, ?)
         ON CONFLICT (source_type, owner_id)
         WHERE source_type LIKE 'recommendation:%'
         DO UPDATE SET urls = excluded.urls, name = excluded.name, updated_at = excluded.updated_at, last_sync_at = excluded.last_sync_at
         RETURNING id",
    )
    .bind(&id)
    .bind(source_type)
    .bind(&urls_json)
    .bind(name)
    .bind(owner_id)
    .bind(&rules_json)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .fetch_one(pool)
    .await?;
    Ok(result)
}

pub async fn get_rules_by_track_id(
    pool: &SqlitePool,
    track_id: &str,
) -> Result<Option<SourceRules>> {
    let row = sqlx::query_as::<_, (String, String)>(
        "SELECT ls.source_type, ls.rules FROM tracks t JOIN library_sources ls ON t.source_id = ls.id WHERE t.id = ?",
    )
    .bind(track_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(source_type, rules_json)| SourceRules::parse_for(&source_type, &rules_json)))
}

pub async fn update_source(
    pool: &SqlitePool,
    source_id: &str,
    expected_owner_id: &str,
    expected_created_at: &str,
    name: Option<&str>,
    access_rule: Option<&str>,
    rules: &SourceRulesPatch,
) -> Result<UpdateSourceOutcome> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let row = sqlx::query_as::<_, (String, String, String, String, String, String)>(
        "SELECT source_type, name, owner_id, access_rule, created_at, rules FROM library_sources WHERE id = ?",
    )
    .bind(source_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((source_type, current_name, owner_id, current_access_rule, created_at, rules_json)) =
        row
    else {
        tx.rollback().await?;
        return Ok(UpdateSourceOutcome::NotFound);
    };
    if owner_id != expected_owner_id || created_at != expected_created_at {
        tx.rollback().await?;
        return Ok(UpdateSourceOutcome::Conflict);
    }
    let current_rules = SourceRules::parse_for(&source_type, &rules_json);
    let next_rules = rules.clone().apply(&current_rules);
    let next_name = name.unwrap_or(&current_name);
    let next_access_rule = access_rule.unwrap_or(&current_access_rule);
    let now = now();
    let rows = sqlx::query(
        "UPDATE library_sources SET name = ?, access_rule = ?, rules = ?, updated_at = ? WHERE id = ?",
    )
    .bind(next_name)
    .bind(next_access_rule)
    .bind(next_rules.to_json())
    .bind(&now)
    .bind(source_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok(if rows > 0 {
        UpdateSourceOutcome::Updated
    } else {
        UpdateSourceOutcome::NotFound
    })
}

pub async fn touch_source_sync_at(pool: &SqlitePool, source_id: &str) -> Result<()> {
    let now = now();
    sqlx::query("UPDATE library_sources SET updated_at = ?, last_sync_at = ? WHERE id = ?")
        .bind(&now)
        .bind(&now)
        .bind(source_id)
        .execute(pool)
        .await?;
    Ok(())
}
