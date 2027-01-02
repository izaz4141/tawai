use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Weak;

use anyhow::Result;
use sqlx::Row;

use crate::app_context::AppContext;
use crate::audio::tags::{AudioTag, derive_sort_name, parse_artists};
use crate::db::database::DatabasePool;
use crate::libsources::SourceUrlResolver;
use crate::libsources::rule::SourceRules;
use crate::signals::library::LibrarySourceInfo;
use crate::signals::tools::{NamingViolation, RenamePreview};
use nadeko_core::config::{AppConfig, defaults, get_path};
use nadeko_core::master_key::KeyBytes;

/// The default library naming pattern, used everywhere a naming schema is
/// required but none is configured. May contain subdirectories (`/`).
///
/// Derived from the settings schema so the pattern is written down exactly
/// once, in `assets/docs/settings_schema.toml`.
pub(crate) static DEFAULT_PATTERN: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    crate::utils::config::init_defaults().expect("install config defaults");
    get_path(defaults(), "library.organization.naming_pattern")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string()
});

/// Resolve the global library naming pattern, falling back to
/// [`DEFAULT_PATTERN`] when the key is missing, not a string, empty, or
/// whitespace-only.
pub fn naming_pattern_from_config(cfg: &AppConfig) -> String {
    get_path(&cfg.value, "library.organization.naming_pattern")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .unwrap_or(DEFAULT_PATTERN.as_str())
        .to_string()
}

/// Resolve the global library naming pattern from the live app config.
///
/// This is the single config→pattern reader for every naming-pattern
/// consumer: the config is re-read at every use, so a pattern change takes
/// effect on the next operation without a scan-start snapshot. A context that
/// cannot be upgraded means the call site is not wired to the app yet, and
/// the default pattern is used.
pub async fn config_naming_pattern(context: &Weak<AppContext>) -> String {
    match context.upgrade() {
        Some(ctx) => {
            let cfg = ctx.cfg().await;
            naming_pattern_from_config(cfg.as_ref())
        }
        None => DEFAULT_PATTERN.clone(),
    }
}

/// Resolve the naming pattern a request should use.
///
/// A client-supplied pattern is an *explicit override*: a non-empty override
/// wins and is used as-is, otherwise the global pattern is used, falling back
/// to [`DEFAULT_PATTERN`] when that is empty too.
///
/// This is the one ladder every naming-pattern consumer shares, so a preview,
/// an apply and a stats figure can never disagree about the pattern in use.
pub fn resolve_naming_pattern(override_pattern: Option<&str>, global_pattern: &str) -> String {
    if let Some(pattern) = override_pattern.filter(|p| !p.trim().is_empty()) {
        return pattern.to_string();
    }
    if global_pattern.trim().is_empty() {
        DEFAULT_PATTERN.clone()
    } else {
        global_pattern.to_string()
    }
}

/// Resolve the naming pattern for a request, reading the global pattern from
/// the live app config.
///
/// `override_pattern` is the client's explicit override (may be `None`); when
/// it is absent the global pattern from the config seam is used.
///
/// The mutating callers — the batch-rename apply — pass `None`, so they
/// always rename with the global pattern and no client snapshot can drive a
/// mutation. The dry-run callers — the rename preview, the convention check
/// and the library stats — pass the client's override through, so a caller can
/// try out a pattern without it becoming a second source of truth for the
/// global one.
pub async fn resolve_naming_pattern_from_context(
    context: &Weak<AppContext>,
    override_pattern: Option<&str>,
) -> String {
    let global = config_naming_pattern(context).await;
    resolve_naming_pattern(override_pattern, &global)
}

/// Format a naming pattern with tag values.
///
/// Variables: `{title}`, `{artist}`, `{album_artist}`, `{album}`,
/// `{track_number}`, `{track_padded}`, `{disc_number}`, `{disc_padded}`,
/// `{disc_prefix}`, `{year}`, `{release_date}`, `{album_disambiguation}`,
/// `{total_discs}`, `{multi_artist}`.
///
/// Syntax:
/// - `{var}` — value (sanitized for paths)
/// - `{var?expr|suffix}` — if var truthy: if expr has `{...}`, evaluate expr
///   recursively then append suffix; else prepend expr, append suffix.
/// - `{var??fallback[|suffix]}` — use var if non-empty (+ suffix), else
///   recursively evaluate fallback.
/// - `{var>N?expr|suffix}` — numeric comparison instead of empty-check.
/// - `\|` for literal pipe. `/` for subdirectories.
pub fn format_naming_pattern(pattern: &str, tag: &AudioTag) -> String {
    let safe = |s: &str| -> String {
        s.chars()
            .map(|c| {
                if c == '/' || c == '\\' || c == ':' || c == '\0' {
                    '_'
                } else {
                    c
                }
            })
            .collect::<String>()
            .trim()
            .to_string()
    };

    let resolve = |var: &str| -> String { get_naming_var_value(var, tag) };
    let unescape = |s: &str| -> String { s.replace("\\|", "|").replace("\\\\", "\\") };

    let mut result = String::new();
    let chars: Vec<char> = pattern.chars().collect();
    let len = chars.len();
    let mut i = 0;

    while i < len {
        if chars[i] == '{' {
            let mut depth = 1u32;
            let mut j = i + 1;
            while j < len && depth > 0 {
                if chars[j] == '{' {
                    depth += 1;
                } else if chars[j] == '}' {
                    depth -= 1;
                }
                j += 1;
            }
            if depth == 0 {
                let inner: String = chars[i + 1..j - 1].iter().collect();
                result.push_str(&process_pattern_token(
                    &inner, tag, &resolve, &safe, &unescape,
                ));
                i = j;
                continue;
            }
        }
        result.push(chars[i]);
        i += 1;
    }

    result
}

fn process_pattern_token(
    inner: &str,
    tag: &AudioTag,
    resolve: &dyn Fn(&str) -> String,
    safe: &dyn Fn(&str) -> String,
    unescape: &dyn Fn(&str) -> String,
) -> String {
    // Fallback: {var??fallback[|suffix]}
    if let Some(qq_pos) = inner.find("??") {
        let var_name = &inner[..qq_pos];
        let rest = &inner[qq_pos + 2..];
        let (fallback_expr, suffix) = split_at_pipe_depth0(rest, unescape);

        let raw = resolve(var_name);
        if !raw.is_empty() {
            return format!("{}{}", safe(&raw), suffix);
        }
        return format_naming_pattern(fallback_expr, tag);
    }

    // Conditional: {var[>N]?expr|suffix}
    if let Some(q_pos) = inner.find('?') {
        let var_part = &inner[..q_pos];
        let cond = &inner[q_pos + 1..];

        let (var_name, compare_val) = if let Some(gt_pos) = var_part.find('>') {
            let name = &var_part[..gt_pos];
            let val: i32 = var_part[gt_pos + 1..].parse().unwrap_or(0);
            (name, Some(val))
        } else {
            (var_part, None)
        };

        let raw = resolve(var_name);
        let is_truthy = match compare_val {
            Some(cmp) => raw.parse::<i32>().unwrap_or(0) > cmp,
            None => !raw.is_empty(),
        };

        if is_truthy {
            let (expr, suffix) = split_at_pipe_depth0(cond, unescape);
            if expr.is_empty() {
                return format!("{}{}", safe(&raw), suffix);
            }
            if expr.contains('{') || expr.contains('}') {
                let formatted = format_naming_pattern(expr, tag);
                return format!("{}{}", formatted, suffix);
            }
            return format!("{}{}{}", expr, safe(&raw), suffix);
        }
        return String::new();
    }

    let raw = resolve(inner);
    if matches!(inner, "release_date" | "year") {
        raw
    } else {
        safe(&raw)
    }
}

/// Split `s` at the first `|` at brace-depth 0.
/// Returns (part_before_pipe, unescaped_part_after_pipe).
/// If no pipe found, returns (s, "").
fn split_at_pipe_depth0<'a>(s: &'a str, unescape: &dyn Fn(&str) -> String) -> (&'a str, String) {
    let mut depth = 0u32;
    for (pos, ch) in s.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' if depth > 0 => depth -= 1,
            '|' if depth == 0 => return (&s[..pos], unescape(&s[pos + 1..])),
            _ => {}
        }
    }
    (s, String::new())
}

fn get_naming_var_value(var: &str, tag: &AudioTag) -> String {
    match var {
        "title" => tag.title.clone(),
        "artist" => tag.artist.clone(),
        "album_artist" => tag.album_artist.clone(),
        "album" => tag.album.clone(),
        "release_date" => tag.release_date.clone().unwrap_or_default(),
        "year" => tag
            .release_date
            .as_ref()
            .and_then(|d| d.split('-').next().map(|y| y.to_string()))
            .unwrap_or_default(),
        "track_number" => tag.track_number.to_string(),
        "track_padded" => format!("{:02}", tag.track_number),
        "disc_number" => tag.disc_number.to_string(),
        "disc_padded" => format!("{:02}", tag.disc_number),
        "disc_prefix" => {
            if tag.disc_number > 1 {
                format!("{:02}-", tag.disc_number)
            } else {
                String::new()
            }
        }
        "album_disambiguation" => tag.album_disambiguation.clone().unwrap_or_default(),
        "total_discs" => tag.total_discs.to_string(),
        "multi_artist" => {
            if tag.artists.len() > 1 {
                "1".to_string()
            } else if !tag.artist.is_empty()
                && !tag.album_artist.is_empty()
                && tag.artist != tag.album_artist
            {
                "1".to_string()
            } else {
                String::new()
            }
        }
        _ => String::new(),
    }
}

/// Compute the destination file name for `pattern`, falling back to
/// `fallback_stem` when the formatted name is empty. Shared by preview and apply
/// so both produce identical paths.
pub(crate) fn dest_from_root(
    source_root: &str,
    pattern: &str,
    tag: &AudioTag,
    ext: &str,
    fallback_stem: &str,
) -> PathBuf {
    let formatted = format_naming_pattern(pattern, tag);
    let base = if formatted.trim().is_empty() {
        fallback_stem
    } else {
        formatted.as_str()
    };
    Path::new(source_root).join(format!("{}.{}", base, ext))
}

/// Compute the full destination path for a file rooted at the library source
/// directory. The naming pattern may contain subdirectories (`/`), so the
/// result is joined to the source root instead of the file's current parent,
/// which would otherwise duplicate the directory hierarchy.
pub(crate) fn expected_path_from_root(
    source_root: &str,
    pattern: &str,
    tag: &AudioTag,
    ext: &str,
) -> PathBuf {
    dest_from_root(source_root, pattern, tag, ext, "track")
}

/// Destination path for `old_path` rooted at `source_root`, without touching
/// the filesystem. `pattern: None` keeps the file's current stem name; when a
/// pattern is given its formatted result becomes the stem. The extension comes
/// from `old_path` (falling back to `mp3`) so the apply move and its preview
/// always agree.
pub(crate) fn destination_for(
    source_root: &str,
    pattern: Option<&str>,
    old_path: &Path,
    tag: &AudioTag,
) -> PathBuf {
    let ext = old_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("mp3");
    let stem = old_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("track");
    match pattern {
        Some(p) => dest_from_root(source_root, p, tag, ext, stem),
        None => Path::new(source_root).join(format!("{}.{}", stem, ext)),
    }
}

/// Move (and rename) an audio file into `source_root`, rooting the naming
/// pattern's subdirectories at that folder. Callers resolve the source root
/// first via `SourceUrlResolver`.
///
/// When `pattern` is `None` the file keeps its current stem name. When a
/// pattern is given, `format_naming_pattern` is applied and the result is
/// used as the file stem.
pub async fn move_file_into_source(
    pool: &DatabasePool,
    source: &LibrarySourceInfo,
    user_id: &str,
    role: &str,
    master_key: &KeyBytes,
    old_path: &Path,
    source_root: &str,
    pattern: Option<&str>,
    tag: &AudioTag,
) -> Result<PathBuf> {
    if !old_path.is_file() {
        anyhow::bail!("source file not found: {}", old_path.display());
    }
    if !Path::new(source_root).is_dir() {
        anyhow::bail!("source root is not a directory: {}", source_root);
    }
    let new_path = destination_for(source_root, pattern, old_path, tag);
    crate::db::library_source::ensure_move_destination_in_source(
        pool, source, &new_path, master_key,
    )
    .await?;
    if new_path == old_path {
        return Ok(new_path);
    }
    if let Some(parent) = new_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let _permission_guard = crate::db::library_source::ensure_catalogued_paths_writable(
        pool,
        &[old_path, &new_path],
        user_id,
        role,
        master_key,
    )
    .await?;
    std::fs::rename(old_path, &new_path)?;
    Ok(new_path)
}

/// Apply a batch rename.
///
/// The naming pattern is rooted at each track's library source directory using
/// the same database metadata as [`batch_rename_preview`], so preview and apply
/// agree. Only tracks with a matching database record are renamed; anything
/// else produces an `<error: ...>` entry.
///
/// `user_id` identifies the caller: only sources the user may access are
/// renamed, the others are reported as `<error: no access to source>`. The
/// file that is renamed is the one the database record points at, never a path
/// supplied by the caller, so a request cannot move a file outside the
/// caller's accessible sources. `file_paths` only pairs the requests with
/// their track ids.
pub async fn batch_rename_apply(
    pool: &DatabasePool,
    file_paths: &[String],
    track_ids: &[String],
    pattern: &str,
    user_id: &str,
    master_key: &KeyBytes,
) -> Result<Vec<RenamePreview>> {
    let role = rename_access_role(pool, user_id).await?;
    let ids: Vec<String> = track_ids
        .iter()
        .filter(|s| !s.is_empty())
        .cloned()
        .collect();
    let rows = match pool {
        DatabasePool::Sqlite(p) => fetch_rename_tracks_by_ids_sq(p, &ids).await?,
        DatabasePool::Postgres(p) => fetch_rename_tracks_by_ids_pg(p, &ids).await?,
    };
    let by_id: HashMap<String, RenameTrackDb> =
        rows.into_iter().map(|r| (r.track_id.clone(), r)).collect();

    let mut results = Vec::new();
    for i in 0..file_paths.len() {
        let track_id = track_ids.get(i).map(String::as_str).unwrap_or("");
        let result = match by_id.get(track_id) {
            Some(row) if !can_access_rename_row(row, user_id, &role) => {
                Err(anyhow::anyhow!("no access to source"))
            }
            Some(row) => apply_rename_row(pool, row, pattern, user_id, master_key).await,
            None => Err(anyhow::anyhow!("no database record for track")),
        };
        let file_path = by_id
            .get(track_id)
            .map(|row| row.file_path.clone())
            .unwrap_or_else(|| file_paths.get(i).cloned().unwrap_or_default());
        match result {
            Ok(new_path) => {
                results.push(RenamePreview {
                    file_path,
                    expected_path: new_path.to_string_lossy().to_string(),
                    track_id: track_id.to_string(),
                });
            }
            Err(e) => results.push(RenamePreview {
                file_path,
                expected_path: format!("<error: {}>", e),
                track_id: track_id.to_string(),
            }),
        }
    }

    Ok(results)
}

async fn apply_rename_row(
    pool: &DatabasePool,
    row: &RenameTrackDb,
    pattern: &str,
    user_id: &str,
    master_key: &KeyBytes,
) -> Result<PathBuf> {
    let source = crate::db::library_source::get_source_by_id(pool, &row.source_id, master_key)
        .await?
        .ok_or_else(|| anyhow::anyhow!("library source not found"))?;
    let authorized = crate::db::library_source::authorize_source_mutation(
        pool,
        &source,
        user_id,
        master_key,
        crate::db::library_source::SourceAccessMode::Write,
    )
    .await?;
    let role = authorized.role().to_string();
    let guard = authorized.into_guard();
    let fresh = guard.source();

    let current = fetch_rename_track_by_id(pool, &row.track_id)
        .await?
        .filter(|current| current.source_id == fresh.id)
        .ok_or_else(|| anyhow::anyhow!("no database record for track"))?;

    // The database record is authoritative for which file a track is, so a
    // request cannot move a file outside the caller's accessible sources.
    let path = Path::new(&current.file_path);
    let mut resolver = SourceUrlResolver::new();
    let root = resolver
        .resolve(&fresh.urls, None, Some(current.file_path.as_str()))
        .await?;
    let tag = build_audio_tag(&current);
    let new_path = move_file_into_source(
        pool,
        fresh,
        user_id,
        &role,
        master_key,
        path,
        &root,
        Some(pattern),
        &tag,
    )
    .await?;
    if let Err(e) = crate::db::library::set_track_file_path(
        pool,
        &current.track_id,
        &new_path.to_string_lossy(),
    )
    .await
    {
        crate::utils::logger::warn(&format!(
            "failed to persist new path for track {}: {e}",
            current.track_id
        ));
    }
    Ok(new_path)
}

/// Preview renaming using database metadata (fast, no file I/O).
///
/// Only sources `user_id` may access are listed, so the preview never
/// discloses the layout of a source the caller cannot see.
pub async fn batch_rename_preview(
    pool: &DatabasePool,
    source_id: Option<&str>,
    pattern: &str,
    user_id: &str,
) -> Result<Vec<RenamePreview>> {
    let role = rename_access_role(pool, user_id).await?;
    let rows = match pool {
        DatabasePool::Sqlite(p) => fetch_rename_tracks_sq(p, source_id).await?,
        DatabasePool::Postgres(p) => fetch_rename_tracks_pg(p, source_id).await?,
    };
    let rows = rows
        .into_iter()
        .filter(|row| can_access_rename_row(row, user_id, &role))
        .collect();
    Ok(build_previews(rows, pattern).await)
}

/// Check which files in the library don't follow the naming convention.
///
/// Only sources `user_id` may access are checked.
pub async fn check_naming_convention(
    pool: &DatabasePool,
    source_id: Option<&str>,
    pattern: &str,
    user_id: &str,
) -> Result<Vec<NamingViolation>> {
    let role = rename_access_role(pool, user_id).await?;
    let rows = match pool {
        DatabasePool::Sqlite(p) => fetch_rename_tracks_sq(p, source_id).await?,
        DatabasePool::Postgres(p) => fetch_rename_tracks_pg(p, source_id).await?,
    };
    let rows = rows
        .into_iter()
        .filter(|row| can_access_rename_row(row, user_id, &role))
        .collect();
    Ok(build_violations(rows, pattern).await)
}

/// Resolve the caller's role for the per-source access check.
///
/// An unknown user is an error rather than an empty result: without a role no
/// source can be authorized. Mirrors `delete_track`.
async fn rename_access_role(pool: &DatabasePool, user_id: &str) -> Result<String> {
    crate::db::account::get_user_role(pool, user_id)
        .await
        .map_err(|_| anyhow::anyhow!("user lookup failed"))?
        .ok_or_else(|| anyhow::anyhow!("user {user_id} not found"))
}

/// Whether the caller may act on the library source the row belongs to.
///
/// Uses the same predicate as the rest of the library surface (`delete_track`,
/// `list_sources`, `preview_naming`, playback).
fn can_access_rename_row(row: &RenameTrackDb, user_id: &str, role: &str) -> bool {
    crate::db::library_source::can_access_source(
        &row.source_owner_id,
        user_id,
        role,
        &row.source_access_rule,
    ) && !row.source_rules.read_only
}

/// Naming-relevant track data loaded from the database. Built once per row and
/// shared by preview, apply, and convention checks so all three use the same
/// `AudioTag`.
#[derive(Debug, Clone)]
pub(crate) struct RenameTrackDb {
    pub track_id: String,
    pub source_id: String,
    pub file_path: String,
    pub urls: Vec<String>,
    /// Owner of the library source the track belongs to, used for the
    /// per-source access check.
    pub source_owner_id: String,
    /// Access rule of the library source the track belongs to (`""`/`"all"`,
    /// `"owner"`, `"role:<role>"` or a JSON list of user ids).
    pub source_access_rule: String,
    pub source_rules: SourceRules,
    pub title: String,
    pub artist: String,
    pub album_artist: String,
    pub album: String,
    pub track_number: i32,
    pub disc_number: i32,
    pub release_date: Option<String>,
    pub album_disambiguation: Option<String>,
    pub total_discs: i32,
    pub track_artists: Vec<String>,
    pub album_artists: Vec<String>,
    pub genres: Vec<String>,
    pub mbid_recording: Option<String>,
    pub mbid_artist: Option<String>,
    pub mbid_release: Option<String>,
    pub lyrics: Option<String>,
    pub track_gain: Option<f64>,
    pub track_peak: Option<f64>,
}

/// Build an `AudioTag` from database metadata, mirroring how tags are read from
/// files (see `extract_audio_tags`) so rename preview and apply produce the
/// same names. `{album_artist}` resolves to the album's artist and
/// `{multi_artist}` reflects the track's full artist list.
pub(crate) fn build_audio_tag(row: &RenameTrackDb) -> AudioTag {
    let mut tag = AudioTag {
        title: row.title.clone(),
        artist: row.artist.clone(),
        artists: row.track_artists.clone(),
        album: row.album.clone(),
        album_artist: row.album_artist.clone(),
        album_artists: row.album_artists.clone(),
        genres: row.genres.clone(),
        release_date: row.release_date.clone(),
        track_number: row.track_number,
        disc_number: row.disc_number,
        mbid_recording: row.mbid_recording.clone(),
        mbid_artist: row.mbid_artist.clone(),
        mbid_release: row.mbid_release.clone(),
        lyrics: row.lyrics.clone(),
        album_disambiguation: row.album_disambiguation.clone(),
        total_discs: row.total_discs,
        track_gain: row.track_gain,
        track_peak: row.track_peak,
        ..Default::default()
    };
    if tag.artists.is_empty() {
        tag.artists = parse_artists(&tag.artist);
    }
    if tag.album_artists.is_empty() {
        tag.album_artists = parse_artists(&tag.album_artist);
    }
    if tag.artist_sort.is_empty() {
        tag.artist_sort = derive_sort_name(&tag.artist);
    }
    if tag.album_artist_sort.is_empty() {
        tag.album_artist_sort = derive_sort_name(&tag.album_artist);
    }
    tag
}

fn parse_urls(json: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(json).unwrap_or_default()
}

fn split_pipe_list(s: Option<String>) -> Vec<String> {
    s.map(|v| {
        v.split("||")
            .filter(|x| !x.is_empty())
            .map(|x| x.to_string())
            .collect()
    })
    .unwrap_or_default()
}

pub(crate) fn ext_of(path: &str) -> String {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("mp3")
        .to_string()
}

fn stem_of(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("track")
        .to_string()
}

async fn build_previews(rows: Vec<RenameTrackDb>, pattern: &str) -> Vec<RenamePreview> {
    let mut resolver = SourceUrlResolver::new();
    let mut previews = Vec::new();
    for row in rows {
        let ext = ext_of(&row.file_path);
        let fallback = stem_of(&row.file_path);
        let expected_path = match resolver
            .resolve(&row.urls, None, Some(&row.file_path))
            .await
        {
            Ok(root) => dest_from_root(&root, pattern, &build_audio_tag(&row), &ext, &fallback),
            Err(_) => PathBuf::from(format!(
                "<error: no reachable local source directory in: {:?}>",
                row.urls
            )),
        };
        previews.push(RenamePreview {
            file_path: row.file_path,
            expected_path: expected_path.to_string_lossy().to_string(),
            track_id: row.track_id,
        });
    }
    previews
}

async fn build_violations(rows: Vec<RenameTrackDb>, pattern: &str) -> Vec<NamingViolation> {
    let mut resolver = SourceUrlResolver::new();
    let mut violations = Vec::new();
    for row in rows {
        let tag = build_audio_tag(&row);
        let ext = ext_of(&row.file_path);
        let fallback = stem_of(&row.file_path);
        let expected_name = format_naming_pattern(pattern, &tag);
        let Ok(root) = resolver
            .resolve(&row.urls, None, Some(&row.file_path))
            .await
        else {
            continue;
        };
        let expected_path = dest_from_root(&root, pattern, &tag, &ext, &fallback);

        if expected_path.to_string_lossy() != row.file_path {
            let file_name = Path::new(&row.file_path)
                .strip_prefix(&root)
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|_| row.file_path.clone());
            violations.push(NamingViolation {
                file_path: row.file_path,
                file_name,
                expected_name: format!("{}.{}", expected_name, ext),
                track_id: row.track_id,
            });
        }
    }
    violations
}

const SQ_RENAME_TRACK_SELECT: &str = r#"SELECT t.id AS track_id, t.source_id, t.file_path, t.title,
    COALESCE(ar.name, '') AS artist_name,
    COALESCE(aa.name, '') AS album_artist,
    COALESCE(a.title, '') AS album_title,
    t.track_num, t.disc_num, a.date, a.disambiguation, a.total_discs,
    ls.urls AS source_urls,
    ls.source_type AS source_type,
    COALESCE(ls.owner_id, '') AS source_owner_id,
    COALESCE(ls.access_rule, '') AS source_access_rule,
    COALESCE(ls.rules, '{}') AS source_rules,
    COALESCE((SELECT GROUP_CONCAT(ta2.name, '||') FROM track_artists ta1 JOIN artists ta2 ON ta1.artist_id = ta2.id WHERE ta1.track_id = t.id), '') AS track_artists,
    COALESCE((SELECT GROUP_CONCAT(aa2.name, '||') FROM album_artists aa1 JOIN artists aa2 ON aa1.artist_id = aa2.id WHERE aa1.album_id = a.id), '') AS album_artists,
    COALESCE((SELECT GROUP_CONCAT(g.name, '||') FROM track_genres tg JOIN genres g ON tg.genre_id = g.id WHERE tg.track_id = t.id), '') AS genres,
    t.mbid_recording, ar.mbid AS mbid_artist, a.release_mbid AS mbid_release,
    t.lyrics, t.track_gain, t.track_peak
    FROM tracks t
    JOIN albums a ON t.album_id = a.id
    JOIN artists ar ON t.artist_id = ar.id
    LEFT JOIN artists aa ON a.artist_id = aa.id
    JOIN library_sources ls ON t.source_id = ls.id"#;

const PG_RENAME_TRACK_SELECT: &str = r#"SELECT t.id AS track_id, t.source_id, t.file_path, t.title,
    COALESCE(ar.name, '') AS artist_name,
    COALESCE(aa.name, '') AS album_artist,
    COALESCE(a.title, '') AS album_title,
    t.track_num, t.disc_num, a.date, a.disambiguation, a.total_discs,
    ls.urls::text AS source_urls,
    ls.source_type AS source_type,
    COALESCE(ls.owner_id, '') AS source_owner_id,
    COALESCE(ls.access_rule, '') AS source_access_rule,
    COALESCE(ls.rules, '{}') AS source_rules,
    COALESCE((SELECT string_agg(ta2.name, '||') FROM track_artists ta1 JOIN artists ta2 ON ta1.artist_id = ta2.id WHERE ta1.track_id = t.id), '') AS track_artists,
    COALESCE((SELECT string_agg(aa2.name, '||') FROM album_artists aa1 JOIN artists aa2 ON aa1.artist_id = aa2.id WHERE aa1.album_id = a.id), '') AS album_artists,
    COALESCE((SELECT string_agg(g.name, '||') FROM track_genres tg JOIN genres g ON tg.genre_id = g.id WHERE tg.track_id = t.id), '') AS genres,
    t.mbid_recording, ar.mbid AS mbid_artist, a.release_mbid AS mbid_release,
    t.lyrics, t.track_gain, t.track_peak
    FROM tracks t
    JOIN albums a ON t.album_id = a.id
    JOIN artists ar ON t.artist_id = ar.id
    LEFT JOIN artists aa ON a.artist_id = aa.id
    JOIN library_sources ls ON t.source_id = ls.id"#;

async fn fetch_rename_tracks_sq(
    pool: &sqlx::SqlitePool,
    source_id: Option<&str>,
) -> Result<Vec<RenameTrackDb>> {
    let rows = if let Some(sid) = source_id {
        sqlx::query(&format!(
            "{SQ_RENAME_TRACK_SELECT} WHERE t.source_id = ? AND ls.source_type = 'local' ORDER BY t.file_path"
        ))
        .bind(sid)
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query(&format!(
            "{SQ_RENAME_TRACK_SELECT} WHERE ls.source_type = 'local' ORDER BY t.file_path"
        ))
        .fetch_all(pool)
        .await?
    };
    Ok(rows.iter().map(rename_track_from_sq_row).collect())
}

async fn fetch_rename_tracks_pg(
    pool: &sqlx::PgPool,
    source_id: Option<&str>,
) -> Result<Vec<RenameTrackDb>> {
    let rows = if let Some(sid) = source_id {
        sqlx::query(&format!(
            "{PG_RENAME_TRACK_SELECT} WHERE t.source_id = $1 AND ls.source_type = 'local' ORDER BY t.file_path"
        ))
        .bind(sid)
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query(&format!(
            "{PG_RENAME_TRACK_SELECT} WHERE ls.source_type = 'local' ORDER BY t.file_path"
        ))
        .fetch_all(pool)
        .await?
    };
    Ok(rows.iter().map(rename_track_from_pg_row).collect())
}

async fn fetch_rename_track_by_id(
    pool: &DatabasePool,
    track_id: &str,
) -> Result<Option<RenameTrackDb>> {
    let ids = [track_id.to_string()];
    let rows = match pool {
        DatabasePool::Sqlite(p) => fetch_rename_tracks_by_ids_sq(p, &ids).await?,
        DatabasePool::Postgres(p) => fetch_rename_tracks_by_ids_pg(p, &ids).await?,
    };
    Ok(rows.into_iter().next())
}

async fn fetch_rename_tracks_by_ids_sq(
    pool: &sqlx::SqlitePool,
    track_ids: &[String],
) -> Result<Vec<RenameTrackDb>> {
    if track_ids.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders: Vec<String> = track_ids.iter().map(|_| "?".to_string()).collect();
    let sql = format!(
        "{SQ_RENAME_TRACK_SELECT} WHERE t.id IN ({}) AND ls.source_type = 'local'",
        placeholders.join(",")
    );
    let mut query = sqlx::query(&sql);
    for id in track_ids {
        query = query.bind(id);
    }
    let rows = query.fetch_all(pool).await?;
    Ok(rows.iter().map(rename_track_from_sq_row).collect())
}

async fn fetch_rename_tracks_by_ids_pg(
    pool: &sqlx::PgPool,
    track_ids: &[String],
) -> Result<Vec<RenameTrackDb>> {
    if track_ids.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders: Vec<String> = (1..=track_ids.len()).map(|i| format!("${i}")).collect();
    let sql = format!(
        "{PG_RENAME_TRACK_SELECT} WHERE t.id IN ({}) AND ls.source_type = 'local'",
        placeholders.join(",")
    );
    let mut query = sqlx::query(&sql);
    for id in track_ids {
        query = query.bind(id);
    }
    let rows = query.fetch_all(pool).await?;
    Ok(rows.iter().map(rename_track_from_pg_row).collect())
}

pub(crate) fn rename_track_from_sq_row(row: &sqlx::sqlite::SqliteRow) -> RenameTrackDb {
    RenameTrackDb {
        track_id: row.get("track_id"),
        source_id: row.get("source_id"),
        file_path: row.get("file_path"),
        urls: parse_urls(row.get("source_urls")),
        source_owner_id: row.get("source_owner_id"),
        source_access_rule: row.get("source_access_rule"),
        source_rules: SourceRules::parse_for(
            &row.get::<String, _>("source_type"),
            &row.get::<String, _>("source_rules"),
        ),
        title: row.get("title"),
        artist: row.get("artist_name"),
        album_artist: row.get("album_artist"),
        album: row.get("album_title"),
        track_number: row.get::<Option<i32>, _>("track_num").unwrap_or(0),
        disc_number: row.get::<Option<i32>, _>("disc_num").unwrap_or(1),
        release_date: row.get("date"),
        album_disambiguation: row.get("disambiguation"),
        total_discs: row.get::<Option<i32>, _>("total_discs").unwrap_or(0),
        track_artists: split_pipe_list(row.get("track_artists")),
        album_artists: split_pipe_list(row.get("album_artists")),
        genres: split_pipe_list(row.get("genres")),
        mbid_recording: row.get("mbid_recording"),
        mbid_artist: row.get("mbid_artist"),
        mbid_release: row.get("mbid_release"),
        lyrics: row.get("lyrics"),
        track_gain: row.get("track_gain"),
        track_peak: row.get("track_peak"),
    }
}

pub(crate) fn rename_track_from_pg_row(row: &sqlx::postgres::PgRow) -> RenameTrackDb {
    RenameTrackDb {
        track_id: row.get("track_id"),
        source_id: row.get("source_id"),
        file_path: row.get("file_path"),
        urls: parse_urls(row.get("source_urls")),
        source_owner_id: row.get("source_owner_id"),
        source_access_rule: row.get("source_access_rule"),
        source_rules: SourceRules::parse_for(
            &row.get::<String, _>("source_type"),
            &row.get::<String, _>("source_rules"),
        ),
        title: row.get("title"),
        artist: row.get("artist_name"),
        album_artist: row.get("album_artist"),
        album: row.get("album_title"),
        track_number: row.get::<Option<i32>, _>("track_num").unwrap_or(0),
        disc_number: row.get::<Option<i32>, _>("disc_num").unwrap_or(1),
        release_date: row.get("date"),
        album_disambiguation: row.get("disambiguation"),
        total_discs: row.get::<Option<i32>, _>("total_discs").unwrap_or(0),
        track_artists: split_pipe_list(row.get("track_artists")),
        album_artists: split_pipe_list(row.get("album_artists")),
        genres: split_pipe_list(row.get("genres")),
        mbid_recording: row.get("mbid_recording"),
        mbid_artist: row.get("mbid_artist"),
        mbid_release: row.get("mbid_release"),
        lyrics: row.get("lyrics"),
        track_gain: row.get("track_gain"),
        track_peak: row.get("track_peak"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(value: serde_json::Value) -> AppConfig {
        AppConfig {
            value,
            path: PathBuf::new(),
            mtime: 0,
            writable: true,
        }
    }

    fn config_with_pattern(pattern: &str) -> AppConfig {
        config(serde_json::json!({
            "library": { "organization": { "naming_pattern": pattern } }
        }))
    }

    #[test]
    fn naming_pattern_from_config_missing_key_falls_back() {
        let cfg = config(serde_json::json!({}));
        assert_eq!(naming_pattern_from_config(&cfg), DEFAULT_PATTERN.as_str());
    }

    #[test]
    fn naming_pattern_from_config_empty_falls_back() {
        let cfg = config_with_pattern("");
        assert_eq!(naming_pattern_from_config(&cfg), DEFAULT_PATTERN.as_str());
    }

    #[test]
    fn naming_pattern_from_config_whitespace_falls_back() {
        let cfg = config_with_pattern("  \t\n");
        assert_eq!(naming_pattern_from_config(&cfg), DEFAULT_PATTERN.as_str());
    }

    #[test]
    fn naming_pattern_from_config_valid_value_is_trimmed() {
        let cfg = config_with_pattern("  {artist}/{title}  ");
        assert_eq!(naming_pattern_from_config(&cfg), "{artist}/{title}");
    }

    #[tokio::test]
    async fn config_naming_pattern_without_context_falls_back_to_default() {
        // An un-upgradable context means the call site isn't wired to the app
        // yet; the default pattern is the only sane answer.
        assert_eq!(
            config_naming_pattern(&Weak::new()).await,
            DEFAULT_PATTERN.as_str()
        );
    }

    #[test]
    fn resolve_naming_pattern_prefers_the_override() {
        assert_eq!(
            resolve_naming_pattern(Some("{artist}/{title}"), "{album}/{title}"),
            "{artist}/{title}"
        );
    }

    #[test]
    fn resolve_naming_pattern_uses_the_global_pattern_without_an_override() {
        assert_eq!(
            resolve_naming_pattern(None, "{album}/{title}"),
            "{album}/{title}"
        );
    }

    #[test]
    fn resolve_naming_pattern_ignores_an_empty_override() {
        assert_eq!(
            resolve_naming_pattern(Some("   "), "{album}/{title}"),
            "{album}/{title}"
        );
    }

    #[test]
    fn resolve_naming_pattern_falls_back_to_the_default_pattern() {
        assert_eq!(resolve_naming_pattern(None, ""), DEFAULT_PATTERN.as_str());
        assert_eq!(
            resolve_naming_pattern(None, "   "),
            DEFAULT_PATTERN.as_str()
        );
        assert_eq!(
            resolve_naming_pattern(Some(""), ""),
            DEFAULT_PATTERN.as_str()
        );
    }

    fn tag(
        title: &str,
        artist: &str,
        album_artist: &str,
        album: &str,
        track: i32,
        disc: i32,
        total_discs: i32,
        artists: &[&str],
    ) -> AudioTag {
        AudioTag {
            title: title.to_string(),
            artist: artist.to_string(),
            artist_sort: String::new(),
            artists: artists.iter().map(|s| s.to_string()).collect(),
            album: album.to_string(),
            album_artist: album_artist.to_string(),
            album_artist_sort: String::new(),
            album_artists: vec![],
            genres: vec![],
            release_date: Some("2024-01-01".to_string()),
            track_number: track,
            disc_number: disc,
            mbid_recording: None,
            mbid_artist: None,
            mbid_release_artist: None,
            mbid_release: None,
            acoust_id: None,
            acoust_id_fingerprint: None,
            lyrics: None,
            cover: None,
            album_disambiguation: None,
            total_discs,
            track_gain: None,
            track_peak: None,
            ..Default::default()
        }
    }

    #[test]
    fn default_pattern_all_fields_set() {
        let t = tag(
            "Title",
            "Some Artist",
            "Album Artist",
            "Album",
            7,
            2,
            2,
            &["Some Artist"],
        );
        assert_eq!(
            format_naming_pattern(DEFAULT_PATTERN.as_str(), &t),
            "Album Artist/Album/02-07 Some Artist - Title"
        );
    }

    #[test]
    fn default_pattern_no_album_artist() {
        let t = tag(
            "Title",
            "Some Artist",
            "",
            "Album",
            7,
            2,
            2,
            &["Some Artist"],
        );
        assert_eq!(
            format_naming_pattern(DEFAULT_PATTERN.as_str(), &t),
            "Some Artist/02-Title"
        );
    }

    #[test]
    fn default_pattern_single_disc() {
        let t = tag(
            "Title",
            "Some Artist",
            "Album Artist",
            "Album",
            7,
            1,
            1,
            &["Some Artist"],
        );
        assert_eq!(
            format_naming_pattern(DEFAULT_PATTERN.as_str(), &t),
            "Album Artist/Album/07 Some Artist - Title"
        );
    }

    #[test]
    fn default_pattern_single_artist_album() {
        let t = tag(
            "Title",
            "Album Artist",
            "Album Artist",
            "Album",
            7,
            1,
            1,
            &["Album Artist"],
        );
        assert_eq!(
            format_naming_pattern(DEFAULT_PATTERN.as_str(), &t),
            "Album Artist/Album/07 Title"
        );
    }

    #[test]
    fn simple_variables() {
        let t = tag("Title", "Artist", "", "Album", 3, 1, 1, &["Artist"]);
        assert_eq!(format_naming_pattern("{album}/{title}", &t), "Album/Title");
    }

    #[test]
    fn sanitize_path_chars() {
        let t = tag("A:Title", "Art\\ist", "", "Album", 3, 1, 1, &[]);
        assert_eq!(
            format_naming_pattern("{artist} {title}", &t),
            "Art_ist A_Title"
        );
    }

    #[test]
    fn literal_pipe_in_suffix() {
        let t = tag("Title", "Artist", "", "Album", 3, 1, 1, &["Artist"]);
        assert_eq!(
            format_naming_pattern("{artist?{title}| \\| ok}", &t),
            "Title | ok"
        );
    }

    #[test]
    fn numeric_compare_false() {
        let t = tag("Title", "Artist", "", "Album", 3, 1, 1, &["Artist"]);
        assert_eq!(
            format_naming_pattern("{total_discs>1?{disc_padded}|-}{title}", &t),
            "Title"
        );
    }

    #[test]
    fn numeric_compare_true() {
        let t = tag("Title", "Artist", "", "Album", 3, 2, 2, &["Artist"]);
        assert_eq!(
            format_naming_pattern("{total_discs>1?{disc_padded}|-}{title}", &t),
            "02-Title"
        );
    }

    #[test]
    fn fallback_recursion() {
        let t = tag("Title", "Artist", "", "Album", 3, 1, 1, &["Artist"]);
        assert_eq!(
            format_naming_pattern("{album_artist??{artist}}/", &t),
            "Artist/"
        );
        let t2 = tag("Title", "Artist", "AA", "Album", 3, 1, 1, &["Artist"]);
        assert_eq!(
            format_naming_pattern("{album_artist??{artist}}/", &t2),
            "AA/"
        );
    }

    #[test]
    fn expected_path_rooted_at_source_no_duplication() {
        let t = tag(
            "Title",
            "Some Artist",
            "Album Artist",
            "Album",
            7,
            2,
            2,
            &["Some Artist"],
        );
        let path = expected_path_from_root("/music", DEFAULT_PATTERN.as_str(), &t, "flac");
        assert_eq!(
            path.to_string_lossy(),
            "/music/Album Artist/Album/02-07 Some Artist - Title.flac"
        );
        assert!(!path.to_string_lossy().contains("Album Artist/Album/Album"));
    }

    fn rename_track(artist: &str, album_artist: &str, track_artists: &[&str]) -> RenameTrackDb {
        RenameTrackDb {
            track_id: "t1".to_string(),
            source_id: "source-1".to_string(),
            file_path: "/music/raw.mp3".to_string(),
            urls: vec!["/music".to_string()],
            source_owner_id: "owner".to_string(),
            source_access_rule: "all".to_string(),
            source_rules: SourceRules::defaults_for("local"),
            title: "Title".to_string(),
            artist: artist.to_string(),
            album_artist: album_artist.to_string(),
            album: "Album".to_string(),
            track_number: 7,
            disc_number: 1,
            release_date: Some("2024-01-01".to_string()),
            album_disambiguation: None,
            total_discs: 1,
            track_artists: track_artists.iter().map(|s| s.to_string()).collect(),
            album_artists: vec![],
            genres: vec![],
            mbid_recording: None,
            mbid_artist: None,
            mbid_release: None,
            lyrics: None,
            track_gain: None,
            track_peak: None,
        }
    }

    #[test]
    fn build_audio_tag_uses_album_artist_and_track_artists() {
        let row = rename_track(
            "Main Artist",
            "Album Owner",
            &["Main Artist", "Feat Artist"],
        );
        let tag = build_audio_tag(&row);
        assert_eq!(tag.album_artist, "Album Owner");
        assert_eq!(tag.artist, "Main Artist");
        assert_eq!(tag.artists.len(), 2);
        assert_eq!(tag.album_artist_sort, derive_sort_name("Album Owner"));
        assert_eq!(tag.artist_sort, derive_sort_name("Main Artist"));

        let multi = format_naming_pattern("{multi_artist?{artist}| - }{title}", &tag);
        assert_eq!(multi, "Main Artist - Title");
    }

    #[test]
    fn build_audio_tag_falls_back_to_parse_artists() {
        let row = rename_track("Main Artist feat. Guest", "", &[]);
        let tag = build_audio_tag(&row);
        assert_eq!(tag.album_artist, "");
        assert_eq!(tag.artists.len(), 3);
        assert_eq!(
            format_naming_pattern("{album_artist??{artist}}/", &tag),
            "Main Artist feat. Guest/"
        );
    }

    #[test]
    fn dest_from_root_empty_name_uses_fallback_stem() {
        let row = rename_track("Artist", "", &["Artist"]);
        let tag = build_audio_tag(&row);
        let path = dest_from_root("/music", "{album_artist}", &tag, "flac", "raw");
        assert_eq!(path.to_string_lossy(), "/music/raw.flac");
    }
}
