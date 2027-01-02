use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, LazyLock, Weak};

use anyhow::Result;
use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::db::database::DatabasePool;
use crate::error::{AppError, CODE_READ_ONLY, CODE_SOURCE_NOT_FOUND, CODE_SOURCE_REPLACED};
use crate::libsources::rule::{SourceRules, SourceRulesPatch};
use crate::signals::library::LibrarySourceInfo;
use nadeko_core::master_key::KeyBytes;

pub(super) type LibrarySourceRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    String,
    String,
    String,
);

pub(super) fn library_source_from_row(
    row: LibrarySourceRow,
    master_key: &KeyBytes,
) -> LibrarySourceInfo {
    let (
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
    ) = row;
    let rules = SourceRules::parse_for(&source_type, &rules_json);
    let urls: Vec<String> = serde_json::from_str(&urls_json).unwrap_or_default();
    LibrarySourceInfo {
        id,
        source_type,
        urls: urls
            .into_iter()
            .map(|u| crate::libsources::tawai::decrypt_url(&u, master_key))
            .collect(),
        name,
        last_sync_at,
        owner_id,
        access_rule,
        rules,
        created_at,
        updated_at,
    }
}

pub(super) type TrackDeleteRow = (
    String,
    Option<String>,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    String,
    String,
    String,
);

pub(super) fn track_delete_target_from_row(
    row: TrackDeleteRow,
    master_key: &KeyBytes,
) -> TrackDeleteTarget {
    let (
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
    ) = row;
    TrackDeleteTarget {
        instance: TrackDeleteInstance {
            file_path,
            file_hash,
            added_at,
        },
        source: library_source_from_row(
            (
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
            ),
            master_key,
        ),
    }
}

pub struct ResolvedTagWriteTarget {
    pub canonical_path: PathBuf,
    pub track_id: Option<String>,
    pub catalog_file_path: Option<String>,
    pub source: Option<LibrarySourceInfo>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct TrackDeleteInstance {
    pub file_path: String,
    pub file_hash: Option<String>,
    pub added_at: String,
}

impl TrackDeleteInstance {
    pub fn same_track_instance(&self, other: &Self) -> bool {
        self.file_path == other.file_path
            && self.file_hash == other.file_hash
            && self.added_at == other.added_at
    }
}

#[derive(Clone)]
pub struct TrackDeleteTarget {
    pub source: LibrarySourceInfo,
    pub instance: TrackDeleteInstance,
}

impl TrackDeleteTarget {
    pub fn same_track_instance(&self, other: &Self) -> bool {
        self.source.id == other.source.id && self.instance.same_track_instance(&other.instance)
    }
}

static SOURCE_MUTATION_LOCKS: LazyLock<std::sync::Mutex<HashMap<String, Weak<Mutex<()>>>>> =
    LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));
static SOURCE_PERMISSION_LOCK: LazyLock<Arc<Mutex<()>>> =
    LazyLock::new(|| Arc::new(Mutex::new(())));

fn source_mutation_lock(source_id: &str) -> Arc<Mutex<()>> {
    let mut locks = SOURCE_MUTATION_LOCKS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(lock) = locks.get(source_id).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(Mutex::new(()));
    locks.insert(source_id.to_string(), Arc::downgrade(&lock));
    lock
}

pub async fn lock_source_mutation(source_id: &str) -> OwnedMutexGuard<()> {
    source_mutation_lock(source_id).lock_owned().await
}

pub struct SourceMutationGuard {
    _guard: OwnedMutexGuard<()>,
    source: LibrarySourceInfo,
}

impl SourceMutationGuard {
    pub fn source(&self) -> &LibrarySourceInfo {
        &self.source
    }
}

/// Serialize a source mutation against `update_source`/`remove_source`, then
/// verify the source still exists with the expected identity. Unlike
/// [`guard_source_mutation`], this permits read-only sources so scans can
/// insert and reconcile catalog rows without editing source files.
pub async fn guard_source_identity(
    pool: &DatabasePool,
    expected: &LibrarySourceInfo,
    master_key: &KeyBytes,
) -> std::result::Result<SourceMutationGuard, AppError> {
    let guard = lock_source_mutation(&expected.id).await;
    let current = get_source_by_id(pool, &expected.id, master_key)
        .await?
        .ok_or_else(|| {
            AppError::not_found(format!("library source '{}' no longer exists", expected.id))
                .with_code(CODE_SOURCE_NOT_FOUND)
        })?;
    if current.source_type != expected.source_type
        || current.owner_id != expected.owner_id
        || current.created_at != expected.created_at
    {
        return Err(
            AppError::conflict(format!("library source '{}' was replaced", expected.id))
                .with_code(CODE_SOURCE_REPLACED),
        );
    }
    Ok(SourceMutationGuard {
        _guard: guard,
        source: current,
    })
}

/// Serialize a source mutation against `update_source`/`remove_source`, then
/// verify the source still exists with the expected identity and is writable.
pub async fn guard_source_mutation(
    pool: &DatabasePool,
    expected: &LibrarySourceInfo,
    master_key: &KeyBytes,
) -> std::result::Result<SourceMutationGuard, AppError> {
    let guard = guard_source_identity(pool, expected, master_key).await?;
    ensure_source_writable(&guard.source)?;
    Ok(guard)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceAccessMode {
    Read,
    Write,
}

pub struct AuthorizedSourceMutation {
    guard: SourceMutationGuard,
    role: String,
}

impl AuthorizedSourceMutation {
    pub fn source(&self) -> &LibrarySourceInfo {
        self.guard.source()
    }

    pub fn role(&self) -> &str {
        &self.role
    }

    pub fn into_guard(self) -> SourceMutationGuard {
        self.guard
    }
}

pub fn ensure_source_access(
    source: &LibrarySourceInfo,
    user_id: &str,
    role: &str,
) -> std::result::Result<(), AppError> {
    if can_access_source(&source.owner_id, user_id, role, &source.access_rule) {
        Ok(())
    } else {
        Err(AppError::forbidden(format!(
            "User {user_id} does not have access to library source '{}'",
            source.name
        )))
    }
}

pub fn ensure_source_writable(source: &LibrarySourceInfo) -> std::result::Result<(), AppError> {
    if source.rules.read_only {
        Err(
            AppError::forbidden(format!("Library source '{}' is read-only", source.name))
                .with_code(CODE_READ_ONLY),
        )
    } else {
        Ok(())
    }
}

/// Lock a source, re-fetch its current identity, authorize `user_id`, and
/// enforce editability for write mode.
pub async fn authorize_source_mutation(
    pool: &DatabasePool,
    expected: &LibrarySourceInfo,
    user_id: &str,
    master_key: &KeyBytes,
    mode: SourceAccessMode,
) -> std::result::Result<AuthorizedSourceMutation, AppError> {
    let guard = guard_source_identity(pool, expected, master_key).await?;
    let role = super::account::get_user_role(pool, user_id)
        .await?
        .ok_or_else(|| AppError::forbidden(format!("User {user_id} not found")))?;
    ensure_source_access(&guard.source, user_id, &role)?;
    if mode == SourceAccessMode::Write {
        ensure_source_writable(&guard.source)?;
    }
    Ok(AuthorizedSourceMutation { guard, role })
}

fn local_path_from_url(url: &str) -> Option<PathBuf> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.contains("://") {
        return None;
    }
    Some(PathBuf::from(trimmed))
}

fn source_local_roots(source: &LibrarySourceInfo) -> Vec<PathBuf> {
    match source.source_type.as_str() {
        "local" | "tawai" => source
            .urls
            .iter()
            .filter_map(|url| local_path_from_url(url))
            .collect(),
        _ => Vec::new(),
    }
}

fn normalize_path_for_containment(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut resolved = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(prefix) => resolved.push(prefix.as_os_str()),
            Component::RootDir => resolved.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(name) => {
                resolved.push(name);
                if let Ok(canonical) = std::fs::canonicalize(&resolved) {
                    resolved = canonical;
                }
            }
        }
    }
    resolved
}

fn catalog_path_matches(file_path: &str, targets: &[(PathBuf, PathBuf, Option<PathBuf>)]) -> bool {
    let stored = Path::new(file_path);
    let stored_normalized = normalize_path_for_containment(stored);
    let stored_canonical = std::fs::canonicalize(stored).ok();
    targets.iter().any(|(path, normalized, canonical)| {
        stored == path
            || stored_normalized == *normalized
            || stored_canonical
                .as_ref()
                .is_some_and(|stored| Some(stored) == canonical.as_ref())
    })
}

pub struct OccupiedDestinationGuard {
    _permission_guard: OwnedMutexGuard<()>,
}

pub async fn ensure_occupied_destination_writable(
    pool: &DatabasePool,
    destination: &Path,
    user_id: &str,
    role: &str,
    master_key: &KeyBytes,
) -> Result<OccupiedDestinationGuard> {
    ensure_catalogued_paths_writable(pool, &[destination], user_id, role, master_key).await
}

pub async fn ensure_catalogued_paths_writable(
    pool: &DatabasePool,
    paths: &[&Path],
    user_id: &str,
    role: &str,
    master_key: &KeyBytes,
) -> Result<OccupiedDestinationGuard> {
    let permission_guard = SOURCE_PERMISSION_LOCK.clone().lock_owned().await;
    let mut targets: Vec<(PathBuf, PathBuf, Option<PathBuf>)> = Vec::with_capacity(paths.len());
    for path in paths {
        match std::fs::symlink_metadata(path) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        targets.push((
            path.to_path_buf(),
            normalize_path_for_containment(path),
            std::fs::canonicalize(path).ok(),
        ));
    }
    let mut candidates: Vec<String> = Vec::with_capacity(targets.len() * 3);
    for (path, normalized, canonical) in &targets {
        for candidate in [Some(path), Some(normalized), canonical.as_ref()]
            .into_iter()
            .flatten()
        {
            let value = candidate.to_string_lossy().into_owned();
            if !candidates.contains(&value) {
                candidates.push(value);
            }
        }
    }
    let mut seen_track_ids: Vec<String> = Vec::new();
    let mut cataloguing_source_ids: Vec<String> = Vec::new();
    let exact_rows = super::library::track_source_keys_by_paths(pool, &candidates).await?;
    for (source_id, track_id, file_path) in exact_rows {
        seen_track_ids.push(track_id);
        if catalog_path_matches(&file_path, &targets)
            && !cataloguing_source_ids.contains(&source_id)
        {
            cataloguing_source_ids.push(source_id);
        }
    }
    for (source_id, track_id, file_path) in super::library::all_track_source_keys(pool).await? {
        if seen_track_ids.contains(&track_id) {
            continue;
        }
        if catalog_path_matches(&file_path, &targets)
            && !cataloguing_source_ids.contains(&source_id)
        {
            cataloguing_source_ids.push(source_id);
        }
    }
    for source_id in cataloguing_source_ids {
        let Some(source) = get_source_by_id(pool, &source_id, master_key).await? else {
            continue;
        };
        if !can_access_source(&source.owner_id, user_id, role, &source.access_rule)
            || source.rules.read_only
            || !source.rules.is_editable(&source.source_type)
        {
            let joined = paths
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ");
            anyhow::bail!(
                "cannot replace file catalogued in library source '{}' without write access: {}",
                source.name,
                joined
            );
        }
    }
    Ok(OccupiedDestinationGuard {
        _permission_guard: permission_guard,
    })
}

/// Reject a move whose destination falls under a different configured source
/// or outside every configured source root.
pub async fn ensure_move_destination_in_source(
    pool: &DatabasePool,
    source: &LibrarySourceInfo,
    destination: &Path,
    master_key: &KeyBytes,
) -> Result<()> {
    let destination = normalize_path_for_containment(destination);
    let sources = list_all_sources(pool, master_key).await?;
    let mut best_specificity: Option<usize> = None;
    let mut top_source_ids: Vec<String> = Vec::new();
    for candidate in &sources {
        for root in source_local_roots(candidate) {
            let root = normalize_path_for_containment(&root);
            if !destination.starts_with(&root) {
                continue;
            }
            let specificity = root.components().count();
            match best_specificity {
                Some(current) if specificity < current => continue,
                Some(current) if specificity == current => {
                    if !top_source_ids.contains(&candidate.id) {
                        top_source_ids.push(candidate.id.clone());
                    }
                }
                _ => {
                    best_specificity = Some(specificity);
                    top_source_ids.clear();
                    top_source_ids.push(candidate.id.clone());
                }
            }
        }
    }
    match best_specificity {
        None => anyhow::bail!(
            "move destination '{}' is outside every configured library source root",
            destination.display()
        ),
        Some(_) if top_source_ids.iter().any(|id| id == &source.id) => Ok(()),
        Some(_) if top_source_ids.len() == 1 => anyhow::bail!(
            "move destination '{}' resolves to library source '{}', not '{}'",
            destination.display(),
            top_source_ids[0],
            source.id
        ),
        Some(_) => anyhow::bail!(
            "move destination '{}' resolves to library sources [{}], not '{}'",
            destination.display(),
            top_source_ids.join(", "),
            source.id
        ),
    }
}

pub async fn resolve_tag_write_target(
    pool: &DatabasePool,
    requested_path: &Path,
    master_key: &KeyBytes,
) -> Result<ResolvedTagWriteTarget> {
    resolve_tag_write_target_inner(pool, requested_path, master_key, None).await
}

pub async fn resolve_tag_write_target_for(
    pool: &DatabasePool,
    requested_path: &Path,
    master_key: &KeyBytes,
    user_id: &str,
    role: &str,
) -> Result<ResolvedTagWriteTarget> {
    resolve_tag_write_target_inner(pool, requested_path, master_key, Some((user_id, role))).await
}

async fn resolve_tag_write_target_inner(
    pool: &DatabasePool,
    requested_path: &Path,
    master_key: &KeyBytes,
    viewer: Option<(&str, &str)>,
) -> Result<ResolvedTagWriteTarget> {
    let canonical_path = std::fs::canonicalize(requested_path).map_err(|e| {
        anyhow::anyhow!(
            "failed to resolve tag write path '{}': {e}",
            requested_path.display()
        )
    })?;
    let canonical_str = canonical_path.to_string_lossy().to_string();
    let requested_str = requested_path.to_string_lossy().to_string();

    let mut matched_track: Option<(String, String)> = None;
    for candidate in [requested_str.as_str(), canonical_str.as_str()] {
        if let Some(track_id) = super::library::track_id_by_file_path(pool, candidate).await? {
            matched_track = Some((track_id, candidate.to_string()));
            break;
        }
    }
    if matched_track.is_none() {
        let rows = super::library::all_track_source_keys(pool).await?;
        for (_source_id, track_id, file_path) in rows {
            if file_path == requested_str || file_path == canonical_str {
                matched_track = Some((track_id, file_path));
                break;
            }
            if std::fs::canonicalize(&file_path).ok().as_deref() == Some(canonical_path.as_path()) {
                matched_track = Some((track_id, file_path));
                break;
            }
        }
    }

    if let Some((track_id, catalog_file_path)) = matched_track {
        let source = get_source_info_by_track_id(pool, &track_id, master_key)
            .await?
            .ok_or_else(|| anyhow::anyhow!("library source not found for track {track_id}"))?;
        return Ok(ResolvedTagWriteTarget {
            canonical_path,
            track_id: Some(track_id),
            catalog_file_path: Some(catalog_file_path),
            source: Some(source),
        });
    }

    let mut matched_source: Option<LibrarySourceInfo> = None;
    let mut fallback_source: Option<LibrarySourceInfo> = None;
    for source in list_all_sources(pool, master_key).await? {
        let roots: Vec<PathBuf> = source_local_roots(&source)
            .into_iter()
            .filter_map(|root| std::fs::canonicalize(root).ok())
            .collect();
        if !roots.iter().any(|root| canonical_path.starts_with(root)) {
            continue;
        }
        if let Some((user_id, role)) = viewer
            && !can_access_source(&source.owner_id, user_id, role, &source.access_rule)
        {
            if fallback_source.is_none() {
                fallback_source = Some(source);
            }
            continue;
        }
        if source.rules.read_only {
            matched_source = Some(source);
            break;
        }
        if matched_source.is_none() {
            matched_source = Some(source);
        }
    }
    let matched_source = matched_source.or(fallback_source);

    Ok(ResolvedTagWriteTarget {
        canonical_path,
        track_id: None,
        catalog_file_path: None,
        source: matched_source,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateSourceOutcome {
    Updated,
    NotFound,
    Conflict,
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
) -> std::result::Result<String, AppError> {
    let id = federated_source_id(source_type, urls);
    let _guard = match id.as_deref() {
        Some(id) => Some(lock_source_mutation(id).await),
        None => None,
    };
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
    let _guard = lock_source_mutation(source_id).await;
    let _permission_guard = SOURCE_PERMISSION_LOCK.lock().await;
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
    name = "db.library_source.get_track_delete_target",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "get_track_delete_target"),
    err
)]
pub async fn get_track_delete_target(
    pool: &DatabasePool,
    track_id: &str,
    master_key: &KeyBytes,
) -> Result<Option<TrackDeleteTarget>> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_source_sq::get_track_delete_target(p, track_id, master_key).await
        }
        DatabasePool::Postgres(p) => {
            super::library_source_pg::get_track_delete_target(p, track_id, master_key).await
        }
    }
}

#[tracing::instrument(
    name = "db.library_source.get_track_delete_instance",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "get_track_delete_instance"),
    err
)]
pub async fn get_track_delete_instance(
    pool: &DatabasePool,
    track_id: &str,
    source_id: &str,
) -> Result<Option<TrackDeleteInstance>> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_source_sq::get_track_delete_instance(p, track_id, source_id).await
        }
        DatabasePool::Postgres(p) => {
            super::library_source_pg::get_track_delete_instance(p, track_id, source_id).await
        }
    }
}

pub async fn track_belongs_to_source(
    pool: &DatabasePool,
    track_id: &str,
    source_id: &str,
) -> Result<bool> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_source_sq::track_belongs_to_source(p, track_id, source_id).await
        }
        DatabasePool::Postgres(p) => {
            super::library_source_pg::track_belongs_to_source(p, track_id, source_id).await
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
    name = "db.library_source.update_source",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "update_source"),
    err
)]
pub async fn update_source(
    pool: &DatabasePool,
    source_id: &str,
    expected_owner_id: &str,
    expected_created_at: &str,
    name: Option<&str>,
    access_rule: Option<&str>,
    rules: &SourceRulesPatch,
) -> Result<UpdateSourceOutcome> {
    let _guard = lock_source_mutation(source_id).await;
    let _permission_guard = SOURCE_PERMISSION_LOCK.lock().await;
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_source_sq::update_source(
                p,
                source_id,
                expected_owner_id,
                expected_created_at,
                name,
                access_rule,
                rules,
            )
            .await
        }
        DatabasePool::Postgres(p) => {
            super::library_source_pg::update_source(
                p,
                source_id,
                expected_owner_id,
                expected_created_at,
                name,
                access_rule,
                rules,
            )
            .await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::database::{DatabaseManager, DatabasePool};

    async fn sqlite_test_pool() -> (tempfile::TempDir, DatabasePool) {
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("test.db");
        let pool = DatabaseManager::init_db(&format!("sqlite://{}", db_path.display()))
            .await
            .expect("init db");
        if let DatabasePool::Sqlite(p) = &pool {
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, api_key, api_key_hash) VALUES ('owner-1', 'owner-1', 'x', 'x1', 'x1'), ('owner-2', 'owner-2', 'x', 'x2', 'x2')",
            )
            .execute(p)
            .await
            .expect("insert users");
        }
        (dir, pool)
    }

    fn test_master_key() -> KeyBytes {
        let slot = nadeko_core::master_key::MasterKeySlot::new();
        slot.install(
            nadeko_core::master_key::MasterKey::from_hex(&"11".repeat(32)).expect("master key"),
        )
        .expect("install key");
        slot.bytes().expect("key bytes")
    }

    #[tokio::test]
    async fn update_source_requires_matching_instance_identity() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let url = "tawai://host:8080?source_id=shared&scheme=http".to_string();
        let id = add_source(
            &pool,
            "owner-1",
            &[url.clone()],
            "Original",
            "tawai",
            "all",
            &SourceRules::defaults_for("tawai"),
            &mk,
        )
        .await
        .expect("add source");
        assert_eq!(id, "shared");
        let source = get_source_by_id(&pool, &id, &mk)
            .await
            .expect("lookup")
            .expect("source");
        let patch = SourceRulesPatch::default();

        let outcome = update_source(
            &pool,
            &id,
            "owner-2",
            &source.created_at,
            Some("Hijacked"),
            None,
            &patch,
        )
        .await
        .expect("update");
        assert_eq!(outcome, UpdateSourceOutcome::Conflict);

        let outcome = update_source(
            &pool,
            &id,
            &source.owner_id,
            "2000-01-01T00:00:00.000Z",
            Some("Hijacked"),
            None,
            &patch,
        )
        .await
        .expect("update");
        assert_eq!(outcome, UpdateSourceOutcome::Conflict);
        assert_eq!(
            get_source_by_id(&pool, &id, &mk)
                .await
                .expect("lookup")
                .expect("source")
                .name,
            "Original"
        );

        remove_source(&pool, &id).await.expect("remove");
        add_source(
            &pool,
            "owner-1",
            &[url],
            "Replacement",
            "tawai",
            "all",
            &SourceRules::defaults_for("tawai"),
            &mk,
        )
        .await
        .expect("re-add");
        if let DatabasePool::Sqlite(p) = &pool {
            sqlx::query(
                "UPDATE library_sources SET created_at = '2099-01-01T00:00:00.000Z' WHERE id = 'shared'",
            )
            .execute(p)
            .await
            .expect("bump created_at");
        }
        let outcome = update_source(
            &pool,
            &id,
            &source.owner_id,
            &source.created_at,
            Some("Hijacked"),
            None,
            &patch,
        )
        .await
        .expect("update");
        assert_eq!(outcome, UpdateSourceOutcome::Conflict);
        assert_eq!(
            get_source_by_id(&pool, &id, &mk)
                .await
                .expect("lookup")
                .expect("source")
                .name,
            "Replacement"
        );
    }

    #[tokio::test]
    async fn update_source_merges_concurrent_partial_patches() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let id = add_source(
            &pool,
            "owner-1",
            &["/tmp/music".to_string()],
            "Original",
            "local",
            "all",
            &SourceRules::defaults_for("local"),
            &mk,
        )
        .await
        .expect("add source");
        let source = get_source_by_id(&pool, &id, &mk)
            .await
            .expect("lookup")
            .expect("source");
        let name_patch = SourceRulesPatch::default();
        let rules_patch = SourceRulesPatch {
            read_only: Some(true),
            ..Default::default()
        };

        let (first, second) = tokio::join!(
            update_source(
                &pool,
                &id,
                &source.owner_id,
                &source.created_at,
                Some("Renamed"),
                None,
                &name_patch,
            ),
            update_source(
                &pool,
                &id,
                &source.owner_id,
                &source.created_at,
                None,
                Some("role:admin"),
                &rules_patch,
            ),
        );
        assert_eq!(first.expect("first update"), UpdateSourceOutcome::Updated);
        assert_eq!(second.expect("second update"), UpdateSourceOutcome::Updated);

        let updated = get_source_by_id(&pool, &id, &mk)
            .await
            .expect("lookup")
            .expect("source");
        assert_eq!(updated.name, "Renamed");
        assert_eq!(updated.access_rule, "role:admin");
        assert!(updated.rules.read_only);
        assert!(updated.rules.scrobble);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn resolve_tag_write_target_checks_canonical_identity_and_read_only_root() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let root_dir = tempfile::tempdir().expect("root dir");
        let root = root_dir.path().join("music");
        std::fs::create_dir_all(&root).expect("music dir");
        let id = add_source(
            &pool,
            "owner-1",
            &[root.to_string_lossy().to_string()],
            "Read only",
            "local",
            "all",
            &SourceRules {
                read_only: true,
                ..SourceRules::defaults_for("local")
            },
            &mk,
        )
        .await
        .expect("add source");
        let real = root.join("track.flac");
        std::fs::write(&real, b"audio").expect("write track");
        if let DatabasePool::Sqlite(p) = &pool {
            sqlx::query("INSERT INTO artists (id, name) VALUES ('ar1', 'Artist')")
                .execute(p)
                .await
                .expect("artist");
            sqlx::query("INSERT INTO albums (id, title, artist_id) VALUES ('al1', 'Album', 'ar1')")
                .execute(p)
                .await
                .expect("album");
            sqlx::query(
                "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES ('track-1', 'Track', 'al1', 'ar1', ?, ?)",
            )
            .bind(real.to_string_lossy().as_ref())
            .bind(&id)
            .execute(p)
            .await
            .expect("track");
        }

        let alias_dir = tempfile::tempdir().expect("alias dir");
        let alias = alias_dir.path().join("alias.flac");
        std::os::unix::fs::symlink(&real, &alias).expect("symlink");
        let target = resolve_tag_write_target(&pool, &alias, &mk)
            .await
            .expect("resolve alias");
        assert_eq!(
            target.canonical_path,
            std::fs::canonicalize(&real).expect("canonical real")
        );
        assert_eq!(target.track_id.as_deref(), Some("track-1"));
        assert_eq!(
            target.catalog_file_path.as_deref(),
            Some(real.to_string_lossy().as_ref())
        );
        assert!(target.source.expect("source").rules.read_only);

        let outside_dir = tempfile::tempdir().expect("outside dir");
        let outside = outside_dir.path().join("standalone.flac");
        std::fs::write(&outside, b"audio").expect("write standalone");
        let target = resolve_tag_write_target(&pool, &outside, &mk)
            .await
            .expect("resolve standalone");
        assert!(target.track_id.is_none());
        assert!(target.source.is_none());
    }

    #[tokio::test]
    async fn resolve_tag_write_target_checks_every_local_root() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let root_dir = tempfile::tempdir().expect("root dir");
        let mounted = root_dir.path().join("mounted");
        std::fs::create_dir_all(&mounted).expect("mounted dir");
        let missing = root_dir.path().join("missing");
        let file = mounted.join("track.flac");
        std::fs::write(&file, b"audio").expect("write track");

        add_source(
            &pool,
            "owner-1",
            &[
                missing.to_string_lossy().to_string(),
                mounted.to_string_lossy().to_string(),
            ],
            "Read only",
            "local",
            "all",
            &SourceRules {
                read_only: true,
                ..SourceRules::defaults_for("local")
            },
            &mk,
        )
        .await
        .expect("add source");

        let target = resolve_tag_write_target(&pool, &file, &mk)
            .await
            .expect("resolve");
        let source = target.source.expect("source");
        assert!(source.rules.read_only);

        let outside_dir = tempfile::tempdir().expect("outside dir");
        let outside = outside_dir.path().join("standalone.flac");
        std::fs::write(&outside, b"audio").expect("write standalone");
        let target = resolve_tag_write_target(&pool, &outside, &mk)
            .await
            .expect("resolve outside");
        assert!(target.source.is_none());
    }

    #[tokio::test]
    async fn resolve_tag_write_target_checks_every_tawai_local_root() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let root_dir = tempfile::tempdir().expect("root dir");
        let first = root_dir.path().join("first");
        let second = root_dir.path().join("second");
        std::fs::create_dir_all(&first).expect("first dir");
        std::fs::create_dir_all(&second).expect("second dir");
        let file = second.join("track.flac");
        std::fs::write(&file, b"audio").expect("write track");

        add_source(
            &pool,
            "owner-1",
            &[
                "tawai://host:8080?source_id=shared&scheme=http".to_string(),
                first.to_string_lossy().to_string(),
                second.to_string_lossy().to_string(),
            ],
            "Tawai",
            "tawai",
            "all",
            &SourceRules {
                read_only: true,
                ..SourceRules::defaults_for("tawai")
            },
            &mk,
        )
        .await
        .expect("add source");

        let target = resolve_tag_write_target(&pool, &file, &mk)
            .await
            .expect("resolve");
        let source = target.source.expect("source");
        assert_eq!(source.source_type, "tawai");
        assert!(source.rules.read_only);
    }

    #[tokio::test]
    async fn resolve_tag_write_target_for_ignores_inaccessible_read_only_root() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let root_dir = tempfile::tempdir().expect("root dir");
        let root = root_dir.path().join("music");
        std::fs::create_dir_all(&root).expect("music dir");
        let file = root.join("track.flac");
        std::fs::write(&file, b"audio").expect("write track");

        add_source(
            &pool,
            "owner-1",
            &[root.to_string_lossy().to_string()],
            "Other user's read-only",
            "local",
            "role:admin",
            &SourceRules {
                read_only: true,
                ..SourceRules::defaults_for("local")
            },
            &mk,
        )
        .await
        .expect("add read-only source");
        add_source(
            &pool,
            "owner-2",
            &[root.to_string_lossy().to_string()],
            "My writable source",
            "local",
            "all",
            &SourceRules::defaults_for("local"),
            &mk,
        )
        .await
        .expect("add writable source");

        let target = resolve_tag_write_target_for(&pool, &file, &mk, "owner-2", "user")
            .await
            .expect("resolve");
        let source = target.source.expect("source");
        assert_eq!(source.owner_id, "owner-2");
        assert!(!source.rules.read_only);
    }

    #[tokio::test]
    async fn resolve_tag_write_target_for_keeps_inaccessible_policy_source() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let root_dir = tempfile::tempdir().expect("root dir");
        let root = root_dir.path().join("music");
        std::fs::create_dir_all(&root).expect("music dir");
        let file = root.join("track.flac");
        std::fs::write(&file, b"audio").expect("write track");

        add_source(
            &pool,
            "owner-1",
            &[root.to_string_lossy().to_string()],
            "Private read-only",
            "local",
            "role:admin",
            &SourceRules {
                read_only: true,
                ..SourceRules::defaults_for("local")
            },
            &mk,
        )
        .await
        .expect("add read-only source");

        let target = resolve_tag_write_target_for(&pool, &file, &mk, "owner-2", "user")
            .await
            .expect("resolve");
        let source = target.source.expect("matching source policy");
        assert_eq!(source.owner_id, "owner-1");
        assert!(source.rules.read_only);
        assert!(!can_access_source(
            &source.owner_id,
            "owner-2",
            "user",
            &source.access_rule
        ));
    }

    #[tokio::test]
    async fn ensure_move_destination_uses_most_specific_source_root() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let root_dir = tempfile::tempdir().expect("root dir");
        let outer = root_dir.path().join("music");
        let inner = outer.join("nested");
        std::fs::create_dir_all(&inner).expect("music dirs");
        let outside_dir = tempfile::tempdir().expect("outside dir");
        let outside = outside_dir.path().join("track.flac");

        let outer_id = add_source(
            &pool,
            "owner-1",
            &[outer.to_string_lossy().to_string()],
            "Outer",
            "local",
            "all",
            &SourceRules::defaults_for("local"),
            &mk,
        )
        .await
        .expect("add outer source");
        let inner_id = add_source(
            &pool,
            "owner-1",
            &[inner.to_string_lossy().to_string()],
            "Inner",
            "local",
            "all",
            &SourceRules::defaults_for("local"),
            &mk,
        )
        .await
        .expect("add inner source");
        let outer_source = get_source_by_id(&pool, &outer_id, &mk)
            .await
            .expect("lookup outer")
            .expect("outer source");
        let inner_source = get_source_by_id(&pool, &inner_id, &mk)
            .await
            .expect("lookup inner")
            .expect("inner source");

        ensure_move_destination_in_source(
            &pool,
            &outer_source,
            &outer.join("artist/track.flac"),
            &mk,
        )
        .await
        .expect("destination inside guarded outer root");
        ensure_move_destination_in_source(
            &pool,
            &inner_source,
            &inner.join("artist/track.flac"),
            &mk,
        )
        .await
        .expect("destination inside guarded inner root");

        ensure_move_destination_in_source(
            &pool,
            &outer_source,
            &inner.join("artist/track.flac"),
            &mk,
        )
        .await
        .expect_err("nested source owns destination");
        ensure_move_destination_in_source(
            &pool,
            &inner_source,
            &inner.join("../artist/track.flac"),
            &mk,
        )
        .await
        .expect_err("parent source owns escaped destination");
        ensure_move_destination_in_source(&pool, &outer_source, &outside, &mk)
            .await
            .expect_err("destination outside every source root");
    }

    #[tokio::test]
    async fn ensure_move_destination_accepts_equal_specificity_source() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let root_dir = tempfile::tempdir().expect("root dir");
        let root = root_dir.path().join("music");
        std::fs::create_dir_all(&root).expect("music dir");

        let first_id = add_source(
            &pool,
            "owner-1",
            &[root.to_string_lossy().to_string()],
            "First",
            "local",
            "all",
            &SourceRules::defaults_for("local"),
            &mk,
        )
        .await
        .expect("add first source");
        let second_id = add_source(
            &pool,
            "owner-2",
            &[root.to_string_lossy().to_string()],
            "Second",
            "local",
            "all",
            &SourceRules::defaults_for("local"),
            &mk,
        )
        .await
        .expect("add second source");
        let first_source = get_source_by_id(&pool, &first_id, &mk)
            .await
            .expect("lookup first")
            .expect("first source");
        let second_source = get_source_by_id(&pool, &second_id, &mk)
            .await
            .expect("lookup second")
            .expect("second source");

        ensure_move_destination_in_source(
            &pool,
            &first_source,
            &root.join("artist/track.flac"),
            &mk,
        )
        .await
        .expect("first equal-specificity source accepted");
        ensure_move_destination_in_source(
            &pool,
            &second_source,
            &root.join("artist/track.flac"),
            &mk,
        )
        .await
        .expect("second equal-specificity source accepted");
    }

    #[tokio::test]
    async fn occupied_destination_guard_blocks_source_permission_updates() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let root_dir = tempfile::tempdir().expect("root dir");
        let root = root_dir.path().join("music");
        std::fs::create_dir_all(&root).expect("music dir");
        let file = root.join("track.flac");
        std::fs::write(&file, b"original").expect("write file");
        let source_id = add_source(
            &pool,
            "owner-1",
            &[root.to_string_lossy().to_string()],
            "Library",
            "local",
            "all",
            &SourceRules::defaults_for("local"),
            &mk,
        )
        .await
        .expect("add source");
        let source = get_source_by_id(&pool, &source_id, &mk)
            .await
            .expect("lookup source")
            .expect("source");
        if let DatabasePool::Sqlite(p) = &pool {
            sqlx::query("INSERT INTO artists (id, name) VALUES ('ar1', 'Artist')")
                .execute(p)
                .await
                .expect("insert artist");
            sqlx::query("INSERT INTO albums (id, title, artist_id) VALUES ('al1', 'Album', 'ar1')")
                .execute(p)
                .await
                .expect("insert album");
            sqlx::query(
                "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES ('track-1', 'Track', 'al1', 'ar1', ?, ?)",
            )
            .bind(
                std::fs::canonicalize(&file)
                    .expect("canonical file")
                    .to_string_lossy()
                    .to_string(),
            )
            .bind(&source_id)
            .execute(p)
            .await
            .expect("insert track");
        }

        let guard = ensure_occupied_destination_writable(&pool, &file, "owner-1", "user", &mk)
            .await
            .expect("destination authorized");
        let patch = SourceRulesPatch {
            read_only: Some(true),
            ..Default::default()
        };
        let mut update = Box::pin(update_source(
            &pool,
            &source_id,
            &source.owner_id,
            &source.created_at,
            None,
            None,
            &patch,
        ));
        let blocked =
            tokio::time::timeout(std::time::Duration::from_millis(100), &mut update).await;
        assert!(
            blocked.is_err(),
            "update must wait for the permission guard"
        );
        drop(guard);
        let outcome = update.await.expect("update after guard release");
        assert_eq!(outcome, UpdateSourceOutcome::Updated);
    }

    #[tokio::test]
    async fn catalogued_paths_guard_blocks_read_only_original_path() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let root_dir = tempfile::tempdir().expect("root dir");
        let root = root_dir.path().join("music");
        std::fs::create_dir_all(&root).expect("music dir");
        let old_path = root.join("old.flac");
        let new_path = root.join("new.flac");
        std::fs::write(&old_path, b"original").expect("write file");
        let mut rules = SourceRules::defaults_for("local");
        rules.read_only = true;
        let source_id = add_source(
            &pool,
            "owner-1",
            &[root.to_string_lossy().to_string()],
            "Read-only",
            "local",
            "all",
            &rules,
            &mk,
        )
        .await
        .expect("add source");
        if let DatabasePool::Sqlite(p) = &pool {
            sqlx::query("INSERT INTO artists (id, name) VALUES ('ar1', 'Artist')")
                .execute(p)
                .await
                .expect("insert artist");
            sqlx::query("INSERT INTO albums (id, title, artist_id) VALUES ('al1', 'Album', 'ar1')")
                .execute(p)
                .await
                .expect("insert album");
            sqlx::query(
                "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES ('track-1', 'Track', 'al1', 'ar1', ?, ?)",
            )
            .bind(
                std::fs::canonicalize(&old_path)
                    .expect("canonical file")
                    .to_string_lossy()
                    .to_string(),
            )
            .bind(&source_id)
            .execute(p)
            .await
            .expect("insert track");
        }

        let err = match ensure_catalogued_paths_writable(
            &pool,
            &[&old_path, &new_path],
            "owner-1",
            "user",
            &mk,
        )
        .await
        {
            Ok(_) => panic!("read-only source cataloguing old path must block move"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("without write access"));
    }

    #[tokio::test]
    async fn catalogued_paths_guard_blocks_read_only_stored_alias() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let root_dir = tempfile::tempdir().expect("root dir");
        let root = root_dir.path().join("music");
        let nested = root.join("nested");
        std::fs::create_dir_all(&nested).expect("music dir");
        let requested = root.join("track.flac");
        std::fs::write(&requested, b"original").expect("write file");
        let stored_alias = nested.join("..").join("track.flac");
        let mut rules = SourceRules::defaults_for("local");
        rules.read_only = true;
        let source_id = add_source(
            &pool,
            "owner-1",
            &[root.to_string_lossy().to_string()],
            "Read-only alias",
            "local",
            "all",
            &rules,
            &mk,
        )
        .await
        .expect("add source");
        if let DatabasePool::Sqlite(p) = &pool {
            sqlx::query("INSERT INTO artists (id, name) VALUES ('ar1', 'Artist')")
                .execute(p)
                .await
                .expect("insert artist");
            sqlx::query("INSERT INTO albums (id, title, artist_id) VALUES ('al1', 'Album', 'ar1')")
                .execute(p)
                .await
                .expect("insert album");
            sqlx::query(
                "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES ('track-1', 'Track', 'al1', 'ar1', ?, ?)",
            )
            .bind(stored_alias.to_string_lossy().to_string())
            .bind(&source_id)
            .execute(p)
            .await
            .expect("insert track");
        }

        let err =
            match ensure_catalogued_paths_writable(&pool, &[&requested], "owner-1", "user", &mk)
                .await
            {
                Ok(_) => panic!("read-only source cataloguing stored alias must block replacement"),
                Err(err) => err,
            };
        assert!(err.to_string().contains("without write access"));
    }

    #[tokio::test]
    async fn track_source_keys_by_paths_returns_only_requested_paths() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let root_dir = tempfile::tempdir().expect("root dir");
        let root = root_dir.path().join("music");
        std::fs::create_dir_all(&root).expect("music dir");
        let matched = root.join("matched.flac").to_string_lossy().to_string();
        let other = root.join("other.flac").to_string_lossy().to_string();
        let source_id = add_source(
            &pool,
            "owner-1",
            &[root.to_string_lossy().to_string()],
            "Library",
            "local",
            "all",
            &SourceRules::defaults_for("local"),
            &mk,
        )
        .await
        .expect("add source");
        if let DatabasePool::Sqlite(p) = &pool {
            sqlx::query("INSERT INTO artists (id, name) VALUES ('ar1', 'Artist')")
                .execute(p)
                .await
                .expect("insert artist");
            sqlx::query("INSERT INTO albums (id, title, artist_id) VALUES ('al1', 'Album', 'ar1')")
                .execute(p)
                .await
                .expect("insert album");
            for (track_id, file_path) in [("track-1", &matched), ("track-2", &other)] {
                sqlx::query(
                    "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES (?, 'Track', 'al1', 'ar1', ?, ?)",
                )
                .bind(track_id)
                .bind(file_path)
                .bind(&source_id)
                .execute(p)
                .await
                .expect("insert track");
            }
        }

        let rows = super::super::library::track_source_keys_by_paths(&pool, &[matched.clone()])
            .await
            .expect("lookup paths");
        assert_eq!(
            rows,
            vec![(source_id, "track-1".to_string(), matched.clone())]
        );
        let empty = super::super::library::track_source_keys_by_paths(&pool, &[])
            .await
            .expect("lookup empty paths");
        assert!(empty.is_empty());
    }

    #[test]
    fn access_rule_all_allows_everyone() {
        assert!(can_access_source("owner-1", "user-1", "user", "all"));
    }

    #[test]
    fn access_rule_admin_allows_admin_and_owner_only() {
        assert!(can_access_source(
            "owner-1",
            "admin-1",
            "admin",
            "role:admin"
        ));
        assert!(can_access_source(
            "owner-1",
            "owner-1",
            "user",
            "role:admin"
        ));
        assert!(!can_access_source(
            "owner-1",
            "user-1",
            "user",
            "role:admin"
        ));
    }

    #[test]
    fn access_rule_users_allows_listed_users_and_owner() {
        let rule = r#"["user-1","user-2"]"#;
        assert!(can_access_source("owner-1", "user-1", "user", rule));
        assert!(can_access_source("owner-1", "user-2", "user", rule));
        assert!(can_access_source("owner-1", "owner-1", "user", rule));
        assert!(!can_access_source("owner-1", "user-3", "user", rule));
    }

    #[tokio::test]
    async fn guard_source_mutation_refuses_read_only_and_removed_sources() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let id = add_source(
            &pool,
            "owner-1",
            &["/tmp/music-guard-test".to_string()],
            "Guard test",
            "local",
            "all",
            &SourceRules::defaults_for("local"),
            &mk,
        )
        .await
        .expect("add source");
        let source = get_source_by_id(&pool, &id, &mk)
            .await
            .expect("lookup")
            .expect("source");

        let outcome = update_source(
            &pool,
            &id,
            &source.owner_id,
            &source.created_at,
            None,
            None,
            &SourceRulesPatch {
                read_only: Some(true),
                ..Default::default()
            },
        )
        .await
        .expect("update read_only");
        assert_eq!(outcome, UpdateSourceOutcome::Updated);
        let err = match guard_source_mutation(&pool, &source, &mk).await {
            Ok(_) => panic!("read-only source must be rejected"),
            Err(err) => err,
        };
        assert_eq!(err.kind(), nadeko_core::error::ErrorKind::Forbidden);
        assert_eq!(err.code(), crate::error::CODE_READ_ONLY);

        let current = get_source_by_id(&pool, &id, &mk)
            .await
            .expect("lookup")
            .expect("source");
        assert!(remove_source(&pool, &id).await.expect("remove"));
        let err = match guard_source_mutation(&pool, &current, &mk).await {
            Ok(_) => panic!("removed source must be rejected"),
            Err(err) => err,
        };
        assert_eq!(err.kind(), nadeko_core::error::ErrorKind::NotFound);
        assert_eq!(err.code(), crate::error::CODE_SOURCE_NOT_FOUND);
    }

    #[tokio::test]
    async fn guard_source_identity_allows_read_only_source() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let id = add_source(
            &pool,
            "owner-1",
            &["/tmp/music-read-only-scan-test".to_string()],
            "Read only scan",
            "local",
            "all",
            &SourceRules {
                read_only: true,
                ..SourceRules::defaults_for("local")
            },
            &mk,
        )
        .await
        .expect("add source");
        let source = get_source_by_id(&pool, &id, &mk)
            .await
            .expect("lookup")
            .expect("source");

        let guard = guard_source_identity(&pool, &source, &mk)
            .await
            .expect("read-only source identity guard");
        assert!(guard.source().rules.read_only);
    }

    #[tokio::test]
    async fn guard_source_mutation_rejects_replaced_source() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let url = "tawai://host:8080?source_id=shared&scheme=http".to_string();
        let id = add_source(
            &pool,
            "owner-1",
            std::slice::from_ref(&url),
            "Original",
            "tawai",
            "all",
            &SourceRules::defaults_for("tawai"),
            &mk,
        )
        .await
        .expect("add source");
        let stale = get_source_by_id(&pool, &id, &mk)
            .await
            .expect("lookup")
            .expect("source");
        assert!(remove_source(&pool, &id).await.expect("remove"));
        add_source(
            &pool,
            "owner-1",
            &[url],
            "Replacement",
            "tawai",
            "all",
            &SourceRules::defaults_for("tawai"),
            &mk,
        )
        .await
        .expect("re-add source");
        if let DatabasePool::Sqlite(p) = &pool {
            sqlx::query(
                "UPDATE library_sources SET created_at = '2099-01-01T00:00:00.000Z' WHERE id = 'shared'",
            )
            .execute(p)
            .await
            .expect("bump created_at");
        }
        let err = match guard_source_mutation(&pool, &stale, &mk).await {
            Ok(_) => panic!("replaced source must be rejected"),
            Err(err) => err,
        };
        assert_eq!(err.kind(), nadeko_core::error::ErrorKind::Conflict);
        assert_eq!(err.code(), crate::error::CODE_SOURCE_REPLACED);
    }

    #[tokio::test]
    async fn update_source_waits_for_mutation_guard() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let id = add_source(
            &pool,
            "owner-1",
            &["/tmp/music-serialization-test".to_string()],
            "Serialization",
            "local",
            "all",
            &SourceRules::defaults_for("local"),
            &mk,
        )
        .await
        .expect("add source");
        let source = get_source_by_id(&pool, &id, &mk)
            .await
            .expect("lookup")
            .expect("source");
        let guard = match guard_source_mutation(&pool, &source, &mk).await {
            Ok(guard) => guard,
            Err(e) => panic!("guard failed: {e}"),
        };
        let update_patch = SourceRulesPatch {
            read_only: Some(true),
            ..Default::default()
        };
        let update_fut = update_source(
            &pool,
            &id,
            &source.owner_id,
            &source.created_at,
            None,
            None,
            &update_patch,
        );
        tokio::pin!(update_fut);
        let blocked =
            tokio::time::timeout(std::time::Duration::from_millis(100), &mut update_fut).await;
        assert!(
            blocked.is_err(),
            "update_source must wait for mutation guard"
        );
        drop(guard);
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(2), update_fut)
            .await
            .expect("update should finish after guard release")
            .expect("update");
        assert_eq!(outcome, UpdateSourceOutcome::Updated);
        let current = get_source_by_id(&pool, &id, &mk)
            .await
            .expect("lookup")
            .expect("source");
        assert!(current.rules.read_only);
    }

    #[tokio::test]
    async fn authorize_source_mutation_rejects_inaccessible_user() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let id = add_source(
            &pool,
            "owner-1",
            &["/tmp/music-authorize-access-test".to_string()],
            "Private",
            "local",
            "owner",
            &SourceRules::defaults_for("local"),
            &mk,
        )
        .await
        .expect("add source");
        let source = get_source_by_id(&pool, &id, &mk)
            .await
            .expect("lookup")
            .expect("source");
        let err = match authorize_source_mutation(
            &pool,
            &source,
            "owner-2",
            &mk,
            SourceAccessMode::Write,
        )
        .await
        {
            Ok(_) => panic!("inaccessible user must be rejected"),
            Err(err) => err,
        };
        assert_eq!(err.kind(), nadeko_core::error::ErrorKind::Forbidden);
        assert_eq!(
            err.code(),
            nadeko_core::error::ErrorKind::Forbidden.default_code()
        );
    }

    #[tokio::test]
    async fn authorize_source_mutation_allows_read_but_rejects_write_on_read_only() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let id = add_source(
            &pool,
            "owner-1",
            &["/tmp/music-authorize-read-only-test".to_string()],
            "Read only",
            "local",
            "all",
            &SourceRules {
                read_only: true,
                ..SourceRules::defaults_for("local")
            },
            &mk,
        )
        .await
        .expect("add source");
        let source = get_source_by_id(&pool, &id, &mk)
            .await
            .expect("lookup")
            .expect("source");
        let read =
            authorize_source_mutation(&pool, &source, "owner-2", &mk, SourceAccessMode::Read).await;
        assert!(read.is_ok());
        drop(read);
        let err = match authorize_source_mutation(
            &pool,
            &source,
            "owner-2",
            &mk,
            SourceAccessMode::Write,
        )
        .await
        {
            Ok(_) => panic!("read-only source must reject writes"),
            Err(err) => err,
        };
        assert_eq!(err.kind(), nadeko_core::error::ErrorKind::Forbidden);
        assert_eq!(err.code(), crate::error::CODE_READ_ONLY);
    }

    #[tokio::test]
    async fn authorize_source_mutation_rejects_removed_and_replaced_source() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let url = "tawai://host:8080?source_id=shared-auth&scheme=http".to_string();
        let id = add_source(
            &pool,
            "owner-1",
            &[url.clone()],
            "Original",
            "tawai",
            "all",
            &SourceRules::defaults_for("tawai"),
            &mk,
        )
        .await
        .expect("add source");
        let stale = get_source_by_id(&pool, &id, &mk)
            .await
            .expect("lookup")
            .expect("source");
        assert!(remove_source(&pool, &id).await.expect("remove"));
        let err =
            match authorize_source_mutation(&pool, &stale, "owner-1", &mk, SourceAccessMode::Write)
                .await
            {
                Ok(_) => panic!("removed source must be rejected"),
                Err(err) => err,
            };
        assert_eq!(err.kind(), nadeko_core::error::ErrorKind::NotFound);
        assert_eq!(err.code(), crate::error::CODE_SOURCE_NOT_FOUND);

        add_source(
            &pool,
            "owner-1",
            &[url],
            "Replacement",
            "tawai",
            "all",
            &SourceRules::defaults_for("tawai"),
            &mk,
        )
        .await
        .expect("re-add source");
        if let DatabasePool::Sqlite(p) = &pool {
            sqlx::query(
                "UPDATE library_sources SET created_at = '2099-01-01T00:00:00.000Z' WHERE id = 'shared-auth'",
            )
            .execute(p)
            .await
            .expect("bump created_at");
        }
        let err =
            match authorize_source_mutation(&pool, &stale, "owner-1", &mk, SourceAccessMode::Write)
                .await
            {
                Ok(_) => panic!("replaced source must be rejected"),
                Err(err) => err,
            };
        assert_eq!(err.kind(), nadeko_core::error::ErrorKind::Conflict);
        assert_eq!(err.code(), crate::error::CODE_SOURCE_REPLACED);
    }
}
