use std::path::{Path, PathBuf};
use std::sync::Weak;
use std::time::Duration;

use anyhow::{Result, anyhow};
use serde::Serialize;

use crate::app_context::AppContext;
use crate::audio;
use crate::db::database::DatabasePool;
use crate::db::{library, library_source};
use crate::libsources;
use crate::libsources::recommendation::{match_download_source, resolve_download_path};
use crate::signals::library::{LibrarySourceInfo, TrackInfo};
use crate::tools::rename::{destination_for, format_naming_pattern, move_file_into_source};
use nadeko_core::master_key::KeyBytes;

const REMOTE_RESOLUTION_TIMEOUT: Duration = Duration::from_secs(5);

/// Parameters for applying a MusicBrainz identification result to a track or
/// a standalone (download-folder) audio file.
///
/// Field names mirror the HTTP `ApplyIdentificationRequest` body so a params
/// value can be serialized straight into a remote apply mirror.
#[derive(Debug, Clone, Serialize)]
pub struct ApplyIdentificationParams {
    pub track_id: String,
    /// When set (download-folder flow), the audio file to write tags to and
    /// move into the target library source.
    pub file_path: Option<String>,
    /// When set, the library source to move the (download-folder) file into.
    pub target_source_id: Option<String>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub artist_mbid: Option<String>,
    /// Album artist (release artist) name/mbid, kept separate from the track
    /// artist. Falls back to `artist`/`artist_mbid` when absent.
    pub album_artist: Option<String>,
    pub album_artist_mbid: Option<String>,
    /// Multi-value artist lists (`TrackArtists` / `AlbumArtists`).
    pub artists: Option<Vec<String>>,
    pub album_artists: Option<Vec<String>>,
    pub artist_sort: Option<String>,
    pub album_artist_sort: Option<String>,
    pub album: Option<String>,
    pub album_mbid: Option<String>,
    pub album_disambiguation: Option<String>,
    pub release_date: Option<String>,
    pub original_date: Option<String>,
    pub release_group_mbid: Option<String>,
    pub release_country: Option<String>,
    pub release_type: Option<Vec<String>>,
    pub record_label: Option<String>,
    pub media: Option<String>,
    pub track_num: Option<i32>,
    pub disc_num: Option<i32>,
    pub total_tracks: Option<i32>,
    pub total_discs: Option<i32>,
    pub mbid_recording: Option<String>,
    pub mbid_track: Option<String>,
    pub isrc: Option<String>,
    pub comment: Option<String>,
    pub copyright: Option<String>,
    pub script: Option<String>,
    pub lyrics: Option<String>,
    pub genres: Option<Vec<String>>,
    pub cover_bytes: Option<Vec<u8>>,
}

/// Result of applying an identification.
pub struct ApplyIdentificationOutcome {
    /// The file path after the rename/move.
    pub new_file_path: Option<String>,
    /// True when the apply targeted a standalone download-folder file. The
    /// caller should trigger an incremental scan of the target source to
    /// register it in the library.
    pub download_folder: bool,
}

/// Where `apply_identification` will move a file, without performing the move.
struct MovePlan {
    source_root: String,
    pattern: String,
    local_path: PathBuf,
}

/// Resolve a naming pattern for a preview or an apply.
///
/// A non-empty `pattern_override` is used as-is. Otherwise the global pattern
/// resolved by [`crate::tools::rename::naming_pattern_from_config`] is used,
/// falling back to [`DEFAULT_PATTERN`] when that is empty too.
///
/// Delegates to [`crate::tools::rename::resolve_naming_pattern`] so every
/// naming-pattern consumer shares one ladder.
fn resolve_preview_pattern(pattern_override: Option<&str>, global_pattern: &str) -> String {
    crate::tools::rename::resolve_naming_pattern(pattern_override, global_pattern)
}

/// Resolve the pattern and source root, probing the root before any write.
///
/// `pattern_override` wins when it is non-empty; otherwise the global pattern
/// resolved by [`crate::tools::rename::naming_pattern_from_config`] is used.
///
/// For `tawai` sources the editable copy is the local backup directory, so its
/// local root is preferred over URL probing: preview and apply must never
/// resolve a remote root for a backup path.
async fn resolve_move_plan(
    source: &LibrarySourceInfo,
    local_path: &Path,
    pattern_override: Option<&str>,
    global_pattern: &str,
) -> Result<MovePlan> {
    let pattern = resolve_preview_pattern(pattern_override, global_pattern);

    let source_root = match tawai_local_root(source) {
        Some(root) => root,
        None => {
            let mut resolver = crate::libsources::SourceUrlResolver::new();
            resolver.resolve(&source.urls, None, None).await?
        }
    };

    Ok(MovePlan {
        source_root,
        pattern,
        local_path: local_path.to_path_buf(),
    })
}

/// The local backup directory of a `tawai` source, when it exists on disk.
fn tawai_local_root(source: &LibrarySourceInfo) -> Option<String> {
    if source.source_type != "tawai" {
        return None;
    }
    crate::libsources::tawai::local_root(&source.urls)
        .filter(|root| Path::new(root).is_dir())
        .map(str::to_string)
}

/// Apply a MusicBrainz identification to a single audio file.
///
/// This is the single entry point for both flows:
/// - **Download folder** (`target_source_id` set): writes tags to the
///   standalone file at `file_path` and moves it into the target source
///   folder (rooted at the source url). No database row is created; the
///   caller triggers an incremental scan of the target source afterwards.
/// - **Library track** (`track_id` set): writes tags to the track's file,
///   moves it relative to its source root, and updates the library database
///   row.
///
/// The user must have access to the affected source, and the source must be
/// local (non-local sources cannot have their tags rewritten or files moved).
/// The destination is built from `global_pattern`, resolved by the caller with
/// [`crate::tools::rename::naming_pattern_from_config`].
pub async fn apply_identification(
    pool: &DatabasePool,
    user_id: &str,
    _role: &str,
    params: &ApplyIdentificationParams,
    master_key: &KeyBytes,
    global_pattern: &str,
    client: &reqwest::Client,
    _context: Weak<AppContext>,
) -> Result<ApplyIdentificationOutcome> {
    let (initial_source, download_file_path, download_folder) =
        if let Some(source_id) = params.target_source_id.as_deref() {
            let source = library_source::get_source_by_id(pool, source_id, master_key)
                .await?
                .ok_or_else(|| anyhow!("Target library source not found"))?;
            let file_path = params
                .file_path
                .as_deref()
                .ok_or_else(|| anyhow!("file_path is required for download-folder apply"))?;
            (source, Some(file_path.to_string()), true)
        } else {
            let source =
                library_source::get_source_info_by_track_id(pool, &params.track_id, master_key)
                    .await?
                    .ok_or_else(|| anyhow!("Track not found or has no library source"))?;
            (source, None, false)
        };

    let authorized = library_source::authorize_source_mutation(
        pool,
        &initial_source,
        user_id,
        master_key,
        library_source::SourceAccessMode::Write,
    )
    .await?;
    let role = authorized.role().to_string();
    let mutation_guard = authorized.into_guard();
    let source = mutation_guard.source();
    if !source.rules.is_editable(&source.source_type) {
        return Err(anyhow!(
            "Cannot apply identification to non-editable source: {}",
            source.source_type
        ));
    }

    // Tawai tracks live in a local backup of a remote tawai library. Resolve
    // the remote track backing this file *before* any local retag/rename: the
    // link is the track row's federated id, so it survives path and tag
    // changes. The mirror itself is best-effort — any failure below just drops
    // it.
    let remote_backing: Option<(crate::libsources::tawai::RemoteConn, TrackInfo)> =
        if source.source_type == "tawai" && !download_folder {
            match tokio::time::timeout(
                REMOTE_RESOLUTION_TIMEOUT,
                crate::libsources::tawai::resolve_remote_track(
                    None,
                    client,
                    &source.urls,
                    Some(&params.track_id),
                    None,
                ),
            )
            .await
            {
                Ok(Ok(pair)) => Some(pair),
                Ok(Err(e)) => {
                    crate::utils::logger::debug(&format!(
                        "tawai apply mirror skipped for '{}': {e}",
                        source.name
                    ));
                    None
                }
                Err(_) => {
                    crate::utils::logger::debug(&format!(
                        "tawai apply mirror skipped for '{}': remote resolution timed out",
                        source.name
                    ));
                    None
                }
            }
        } else {
            None
        };

    let (track, file_path) = if download_folder {
        let raw_file_path = download_file_path.expect("download-folder flow validates file_path");
        let resolved =
            library_source::resolve_tag_write_target(pool, Path::new(&raw_file_path), master_key)
                .await?;
        if resolved.track_id.is_some() || resolved.source.is_some() {
            return Err(anyhow!(
                "Cannot apply identification to a file in a library source"
            ));
        }
        (None, resolved.canonical_path.to_string_lossy().to_string())
    } else {
        let track = library::lookup_track(pool, &params.track_id)
            .await?
            .ok_or_else(|| anyhow!("Track not found"))?;
        if !library_source::track_belongs_to_source(pool, &params.track_id, &source.id).await? {
            return Err(anyhow!("Track moved to a different library source"));
        }
        let file_path = track.file_path.clone();
        (Some(track), file_path)
    };

    let move_plan = resolve_move_plan(source, Path::new(&file_path), None, global_pattern)
        .await
        .map_err(|e| anyhow!("No reachable source directory for '{}': {}", source.name, e))?;

    // Start from the file's current on-disk tags. Only the explicitly provided
    // params override them; every omitted field keeps its existing value.
    let mut tag = audio::tags::read_audio_tags(Path::new(&file_path))?.0;

    if let Some(v) = params.title.as_deref().filter(|v| !v.is_empty()) {
        tag.title = v.to_string();
    }
    if let Some(v) = params.artist.as_deref().filter(|v| !v.is_empty()) {
        tag.artist = v.to_string();
    }
    // Album artist falls back to the track artist when only the track artist
    // was supplied, which preserves the previous single-artist behaviour.
    if let Some(v) = params.album_artist.as_deref().filter(|v| !v.is_empty()) {
        tag.album_artist = v.to_string();
    } else if let Some(v) = params.artist.as_deref().filter(|v| !v.is_empty()) {
        tag.album_artist = v.to_string();
    }
    if let Some(v) = params.album.as_deref().filter(|v| !v.is_empty()) {
        tag.album = v.to_string();
    }
    if let Some(v) = params.artist_mbid.as_deref().filter(|v| !v.is_empty()) {
        tag.mbid_artist = Some(v.to_string());
    }
    if let Some(v) = params
        .album_artist_mbid
        .as_deref()
        .filter(|v| !v.is_empty())
    {
        tag.mbid_release_artist = Some(v.to_string());
    } else if params.album_artist_mbid.is_none() {
        // Keep the previous behaviour of mirroring the track artist MBID.
        if let Some(v) = params.artist_mbid.as_deref().filter(|v| !v.is_empty()) {
            tag.mbid_release_artist = Some(v.to_string());
        }
    }
    if let Some(v) = &params.album_mbid {
        if !v.is_empty() {
            tag.mbid_release = Some(v.clone());
        }
    }
    if let Some(v) = &params.album_disambiguation {
        if !v.is_empty() {
            tag.album_disambiguation = Some(v.clone());
        }
    }
    if let Some(v) = &params.release_date {
        if !v.is_empty() {
            tag.release_date = Some(v.clone());
        }
    }
    if let Some(v) = &params.original_date {
        if !v.is_empty() {
            tag.original_date = Some(v.clone());
        }
    }
    if let Some(v) = &params.release_group_mbid {
        if !v.is_empty() {
            tag.mbid_release_group = Some(v.clone());
        }
    }
    if let Some(v) = &params.release_country {
        if !v.is_empty() {
            tag.release_country = Some(v.clone());
        }
    }
    if let Some(v) = &params.release_type {
        if !v.is_empty() {
            tag.release_type = v.clone();
        }
    }
    if let Some(v) = &params.record_label {
        if !v.is_empty() {
            tag.record_label = Some(v.clone());
        }
    }
    if let Some(v) = &params.media {
        if !v.is_empty() {
            tag.media = Some(v.clone());
        }
    }
    if let Some(v) = &params.artist_sort {
        if !v.is_empty() {
            tag.artist_sort = v.clone();
        }
    }
    if let Some(v) = &params.album_artist_sort {
        if !v.is_empty() {
            tag.album_artist_sort = v.clone();
        }
    }
    if let Some(v) = params.track_num {
        if v > 0 {
            tag.track_number = v;
        }
    }
    if let Some(v) = params.disc_num {
        if v > 0 {
            tag.disc_number = v;
        }
    }
    if let Some(v) = params.total_tracks {
        if v > 0 {
            tag.total_tracks = v;
        }
    }
    if let Some(v) = params.total_discs {
        if v > 0 {
            tag.total_discs = v;
        }
    }
    if let Some(v) = &params.mbid_recording {
        if !v.is_empty() {
            tag.mbid_recording = Some(v.clone());
        }
    }
    if let Some(v) = &params.mbid_track {
        if !v.is_empty() {
            tag.mbid_track = Some(v.clone());
        }
    }
    if let Some(v) = &params.isrc {
        if !v.is_empty() {
            tag.isrc = Some(v.clone());
        }
    }
    if let Some(v) = &params.comment {
        if !v.is_empty() {
            tag.comment = Some(v.clone());
        }
    }
    if let Some(v) = &params.copyright {
        if !v.is_empty() {
            tag.copyright = Some(v.clone());
        }
    }
    if let Some(v) = &params.script {
        if !v.is_empty() {
            tag.script = Some(v.clone());
        }
    }
    if let Some(v) = &params.lyrics {
        if !v.is_empty() {
            tag.lyrics = Some(v.clone());
        }
    }
    let mut explicit_artists = false;
    if let Some(v) = &params.artists {
        if !v.is_empty() {
            tag.artists = v.clone();
            explicit_artists = true;
        } else {
            tag.artists.clear();
        }
    } else {
        tag.artists.clear();
    }
    let mut explicit_album_artists = false;
    if let Some(v) = &params.album_artists {
        if !v.is_empty() {
            tag.album_artists = v.clone();
            explicit_album_artists = true;
        } else {
            tag.album_artists.clear();
        }
    } else {
        tag.album_artists.clear();
    }
    if let Some(v) = &params.genres {
        if !v.is_empty() {
            tag.genres = v.clone();
        }
    }
    if let Some(v) = &params.cover_bytes {
        if !v.is_empty() {
            tag.cover = Some(v.clone());
        }
    }

    let destination = destination_for(
        &move_plan.source_root,
        Some(&move_plan.pattern),
        &move_plan.local_path,
        &tag,
    );
    let resolved_destination = resolve_download_path(&destination).map_err(|e| {
        anyhow!(
            "Invalid identification destination '{}': {e}",
            destination.display()
        )
    })?;
    let sources = library_source::list_all_sources(pool, master_key).await?;
    let matches = match_download_source(&sources, &resolved_destination, user_id, &role);
    let Some((matched_source, _)) = matches.first() else {
        return Err(anyhow!(
            "Identification destination is not in an accessible editable library source: {}",
            resolved_destination.display()
        ));
    };
    if !matches
        .iter()
        .any(|(candidate, _)| candidate.id == source.id)
    {
        return Err(anyhow!(
            "Identification destination source changed from '{}' to '{}': {}",
            source.name,
            matched_source.name,
            resolved_destination.display()
        ));
    }

    let file_path = PathBuf::from(&file_path);
    // The identify flow patches the on-disk tags but may carry explicit
    // artist/album-artist lists from the comparison sheet.
    audio::tags::write_audio_tags(
        &file_path,
        &tag,
        audio::tags::TagWritePolicy::patch_explicit_artists(),
    )?;

    if let Some(cover_bytes) = &params.cover_bytes {
        if let Some(track) = &track {
            if let Err(e) = library::update_album_cover(pool, &track.album_id, cover_bytes).await {
                crate::utils::logger::warn(&format!("update_album_cover failed (non-fatal): {e}"));
            }
        }
    }

    let new_file_path = Some(
        move_file_into_source(
            pool,
            source,
            user_id,
            &role,
            master_key,
            &move_plan.local_path,
            &move_plan.source_root,
            Some(&move_plan.pattern),
            &tag,
        )
        .await?
        .to_string_lossy()
        .to_string(),
    );

    if !download_folder {
        let track_row = track.as_ref().expect("library flow always has a track row");

        // Prefer what was written to disk (`tag`, already merged with the
        // provided params) and fall back to the existing DB row so a field the
        // file had nothing for is never blanked.
        let title = if tag.title.is_empty() {
            track_row.title.clone()
        } else {
            tag.title.clone()
        };
        let artist = if tag.artist.is_empty() {
            track_row.artists_string.clone()
        } else {
            tag.artist.clone()
        };
        let album = if tag.album.is_empty() {
            track_row.album_title.clone()
        } else {
            tag.album.clone()
        };
        let album_artist = if tag.album_artist.is_empty() {
            artist.clone()
        } else {
            tag.album_artist.clone()
        };

        // Artist / album-artist links, primary entry carrying the MBID and sort.
        let artist_names = if tag.artists.is_empty() {
            vec![artist.clone()]
        } else {
            tag.artists.clone()
        };
        let artists: Vec<(String, Option<String>, Option<String>)> = artist_names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let mbid = (i == 0 || artist_names.len() == 1)
                    .then(|| tag.mbid_artist.clone())
                    .flatten();
                let sort = (i == 0 && !tag.artist_sort.is_empty()).then(|| tag.artist_sort.clone());
                (name.clone(), mbid, sort)
            })
            .collect();

        let album_artist_names = if tag.album_artists.is_empty() {
            vec![album_artist.clone()]
        } else {
            tag.album_artists.clone()
        };
        let album_artists: Vec<(String, Option<String>, Option<String>)> = album_artist_names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let mbid = (i == 0 || album_artist_names.len() == 1)
                    .then(|| tag.mbid_release_artist.clone())
                    .flatten();
                let sort = (i == 0 && !tag.album_artist_sort.is_empty())
                    .then(|| tag.album_artist_sort.clone());
                (name.clone(), mbid, sort)
            })
            .collect();

        let album_meta = library::AlbumWriteMeta {
            date: tag.release_date.clone(),
            release_mbid: tag.mbid_release.clone(),
            release_group_mbid: tag.mbid_release_group.clone(),
            release_artist_mbid: tag.mbid_release_artist.clone(),
            release_country: tag.release_country.clone(),
            release_type: (!tag.release_type.is_empty()).then(|| tag.release_type.join(";")),
            record_label: tag.record_label.clone(),
            media: tag.media.clone(),
            original_date: tag.original_date.clone(),
            disambiguation: tag.album_disambiguation.clone(),
            total_tracks: tag.total_tracks,
            total_discs: tag.total_discs,
        };
        let track_meta = library::TrackTagMeta {
            mbid_recording: tag.mbid_recording.clone(),
            mbid_track: tag.mbid_track.clone(),
            isrc: tag.isrc.clone(),
            comment: tag.comment.clone(),
            copyright: tag.copyright.clone(),
            // Encoder is read-only; apply never writes it.
            encoder: None,
            script: tag.script.clone(),
        };

        let track_num = (tag.track_number > 0)
            .then_some(tag.track_number)
            .or(track_row.track_num);
        let disc_num = (tag.disc_number > 0)
            .then_some(tag.disc_number)
            .or(track_row.disc_num);
        let lyrics = tag.lyrics.clone().or_else(|| track_row.lyrics.clone());

        library::update_track(
            pool,
            &params.track_id,
            &title,
            &artists,
            &album,
            &album_artists,
            &album_meta,
            &track_meta,
            track_num,
            disc_num,
            lyrics.as_deref(),
            params.cover_bytes.as_deref(),
            new_file_path.as_deref(),
            params
                .genres
                .as_deref()
                .filter(|g| !g.is_empty())
                .map(|_| tag.genres.as_slice()),
        )
        .await?;
    }

    drop(mutation_guard);

    if let Some((conn, rt)) = &remote_backing {
        if mirror_apply_to_remote(client, conn, params, &rt.id).await {
            crate::libsources::tawai::invalidate_remote_track_caches(conn);
        }
    }

    Ok(ApplyIdentificationOutcome {
        new_file_path,
        download_folder,
    })
}

/// Best-effort mirror of an identification apply to the remote tawai server
/// backing a local backup track, analogous to delete's remote mirror. The
/// remote re-runs its own apply with its own configured pattern (no pattern
/// crosses the wire); a failure only logs a warning, never failing the
/// already-successful local apply.
async fn mirror_apply_to_remote(
    client: &reqwest::Client,
    conn: &crate::libsources::tawai::RemoteConn,
    params: &ApplyIdentificationParams,
    remote_track_id: &str,
) -> bool {
    let mut body = match serde_json::to_value(params) {
        Ok(body) => body,
        Err(e) => {
            crate::utils::logger::warn(&format!("tawai remote apply mirror failed: {e}"));
            return false;
        }
    };
    // `id` is required by the remote's request body (it only echoes it);
    // track flow addresses the remote library track by its own row id.
    body["id"] = serde_json::Value::String(String::new());
    body["track_id"] = serde_json::Value::String(remote_track_id.to_string());
    body["file_path"] = serde_json::Value::Null;
    body["target_source_id"] = serde_json::Value::Null;

    let url = format!("{}/api/tawai/library/identify/apply", conn.http_base);
    match client
        .post(&url)
        .header("X-API-Key", &conn.api_key)
        .json(&body)
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => true,
        Ok(resp) => {
            crate::utils::logger::warn(&format!(
                "tawai remote apply mirror failed: {}",
                resp.status()
            ));
            false
        }
        Err(e) => {
            crate::utils::logger::warn(&format!("tawai remote apply mirror failed: {e}"));
            false
        }
    }
}

/// Naming preview entry point shared by the hub and HTTP handlers.
///
/// Pattern resolution, for both cases: a non-empty `pattern_override` is used
/// as-is, otherwise the global naming pattern, falling back to
/// `DEFAULT_PATTERN` when that is missing/empty.
///
/// With no `file_path` (naming-format help dialog, download previews that join
/// their own root) this renders the resolved pattern relative to nothing,
/// without an extension. With a file it computes the destination
/// [`apply_identification`] would produce.
///
/// Resolution ladder for the file case, matching what Apply would do:
/// - Unresolved role (unknown user), a file without a source context
///   (download-folder row before a target source is picked), or a source the
///   caller cannot access: the current file path, since nothing would move.
/// - Unresolvable, non-editable, or unreachable source: the current path.
/// - Otherwise the full destination path.
pub async fn preview_naming(
    pool: &DatabasePool,
    master_key: &KeyBytes,
    user_id: &str,
    role: Option<&str>,
    track_id: Option<&str>,
    target_source_id: Option<&str>,
    file_path: Option<&str>,
    pattern_override: Option<&str>,
    global_pattern: &str,
    tag: &audio::tags::AudioTag,
) -> String {
    let Some(file_path) = file_path else {
        let pattern = resolve_preview_pattern(pattern_override, global_pattern);
        return format_naming_pattern(&pattern, tag);
    };
    // Without a resolved role the source can't be authorized; don't resolve or
    // disclose its root.
    let Some(role) = role else {
        return file_path.to_string();
    };

    let (source, local_path) = if let Some(source_id) = target_source_id {
        match library_source::get_source_by_id(pool, source_id, master_key).await {
            Ok(Some(source)) => (source, file_path.to_string()),
            _ => return file_path.to_string(),
        }
    } else if let Some(track_id) = track_id {
        let track = match library::lookup_track(pool, track_id).await {
            Ok(Some(track)) => track,
            _ => return file_path.to_string(),
        };
        match library_source::get_source_info_by_track_id(pool, track_id, master_key).await {
            Ok(Some(source)) => (source, track.file_path),
            _ => return track.file_path,
        }
    } else {
        // A standalone file with no target source chosen yet: nothing moves.
        return file_path.to_string();
    };

    if !library_source::can_access_source(&source.owner_id, user_id, role, &source.access_rule) {
        return file_path.to_string();
    }

    if !source.rules.is_editable(&source.source_type) {
        return local_path;
    }

    match resolve_move_plan(
        &source,
        Path::new(&local_path),
        pattern_override,
        global_pattern,
    )
    .await
    {
        Ok(plan) => destination_for(
            &plan.source_root,
            Some(&plan.pattern),
            &plan.local_path,
            tag,
        )
        .to_string_lossy()
        .to_string(),
        Err(_) => local_path,
    }
}

/// Build a `TrackInfo` from a scanned audio file. Used when listing download
/// folder contents, where tracks have no database row yet.
pub fn parsed_track_to_info(track: libsources::ParsedTrack) -> TrackInfo {
    let tag = &track.tag;
    let path = Path::new(&track.file_path);
    let parent_dir = path
        .parent()
        .and_then(|p| p.to_str())
        .unwrap_or("")
        .to_string();
    let folder_name = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("Unknown Album")
        .to_string();

    let mut title = tag.title.clone();
    let mut artist = tag.artist.clone();
    if title.is_empty() {
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            let (parsed_artist, parsed_title, _) = audio::tags::parse_filename_tags(stem);
            if title.is_empty() {
                title = parsed_title.unwrap_or_else(|| stem.to_string());
            }
            if artist.is_empty() {
                artist = parsed_artist.unwrap_or_default();
            }
        }
    }

    let album_title = if tag.album.is_empty() {
        folder_name
    } else {
        tag.album.clone()
    };
    let album_id = tag.mbid_release.clone().unwrap_or_else(|| parent_dir);

    TrackInfo {
        id: track.file_path.clone(),
        title,
        album_id,
        album_title,
        artists_string: artist.clone(),
        artists: vec![crate::signals::library::ArtistInfo {
            id: artist.clone(),
            name: artist.clone(),
            sort_name: None,
            mbid: tag.mbid_artist.clone(),
            thumbnail_url: None,
            album_count: 0,
            track_count: 0,
        }],
        track_num: (tag.track_number > 0).then_some(tag.track_number),
        disc_num: (tag.disc_number > 0).then_some(tag.disc_number),
        duration_secs: (track.duration_secs > 0.0).then_some(track.duration_secs),
        file_path: track.file_path.clone(),
        file_size: (track.file_size > 0).then_some(track.file_size as i64),
        bitrate: track.bitrate.map(|b| b as i32),
        mbid_recording: tag.mbid_recording.clone(),
        artist_mbid: tag.mbid_artist.clone(),
        release_mbid: tag.mbid_release.clone(),
        lyrics: tag.lyrics.clone(),
        release_date: tag.release_date.clone(),
        track_gain: tag.track_gain,
        track_peak: tag.track_peak,
        source: "Download folder".to_string(),
        source_type: "download_folder".to_string(),
        genres: tag.genres.clone(),
        file_hash: track.file_hash.clone(),
        added_at: String::new(),
        sample_rate: track.sample_rate.map(|s| s as i32),
        acoust_id_fingerprint: tag.acoust_id_fingerprint.clone(),
        acoust_id: tag.acoust_id.clone(),
        mbid_track: tag.mbid_track.clone(),
        isrc: tag.isrc.clone(),
        comment: tag.comment.clone(),
        copyright: tag.copyright.clone(),
        encoder: tag.encoder.clone(),
        script: tag.script.clone(),
    }
}

/// Recursively walk `dir`, read only the external tags of every audio file,
/// and return them as `TrackInfo` entries. No hashing or fingerprinting is
/// performed here — that happens during the incremental scan after apply.
/// Files that fail to read tags are skipped with a warning.
pub fn list_download_folder_tracks(dir: &Path) -> Result<Vec<TrackInfo>> {
    let mut tracks = Vec::new();
    for file_path in libsources::local::walk_directory(dir) {
        match audio::tags::read_audio_tags(&file_path) {
            Ok((tag, duration_secs, sample_rate, bitrate)) => {
                let file_size = std::fs::metadata(&file_path).map(|m| m.len()).unwrap_or(0);
                let parsed = libsources::ParsedTrack {
                    tag,
                    file_path: file_path.to_string_lossy().to_string(),
                    file_hash: None,
                    duration_secs,
                    sample_rate,
                    bitrate,
                    file_size,
                };
                tracks.push(parsed_track_to_info(parsed));
            }
            Err(e) => {
                crate::utils::logger::warn(&format!(
                    "Failed to read tags of download folder file {}: {}",
                    file_path.display(),
                    e
                ));
            }
        }
    }
    Ok(tracks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::database::DatabaseManager;
    use crate::db::library_source;
    use crate::libsources::rule::SourceRules;
    use crate::tools::rename::DEFAULT_PATTERN;
    use nadeko_core::master_key::{MasterKey, MasterKeySlot};

    async fn sqlite_test_pool() -> (tempfile::TempDir, DatabasePool) {
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("test.db");
        let pool = DatabaseManager::init_db(&format!("sqlite://{}", db_path.display()))
            .await
            .expect("init db");
        if let DatabasePool::Sqlite(p) = &pool {
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, api_key, api_key_hash) VALUES ('owner-1', 'owner-1', 'x', 'x1', 'x1')",
            )
            .execute(p)
            .await
            .expect("insert users");
        }
        (dir, pool)
    }

    fn test_master_key() -> KeyBytes {
        let slot = MasterKeySlot::new();
        slot.install(MasterKey::from_hex(&"11".repeat(32)).expect("master key"))
            .expect("install key");
        slot.bytes().expect("key bytes")
    }

    fn wav_bytes() -> Vec<u8> {
        let sample_rate = 8000u32;
        let samples = 800u32;
        let data_len = samples * 2;
        let mut out = Vec::with_capacity(44 + data_len as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        out.extend(std::iter::repeat_n(0u8, data_len as usize));
        out
    }

    fn download_params(file_path: &Path, target_source_id: &str) -> ApplyIdentificationParams {
        ApplyIdentificationParams {
            track_id: String::new(),
            file_path: Some(file_path.to_string_lossy().to_string()),
            target_source_id: Some(target_source_id.to_string()),
            title: Some("New Title".to_string()),
            artist: None,
            artist_mbid: None,
            album_artist: None,
            album_artist_mbid: None,
            artists: None,
            album_artists: None,
            artist_sort: None,
            album_artist_sort: None,
            album: None,
            album_mbid: None,
            album_disambiguation: None,
            release_date: None,
            original_date: None,
            release_group_mbid: None,
            release_country: None,
            release_type: None,
            record_label: None,
            media: None,
            track_num: None,
            disc_num: None,
            total_tracks: None,
            total_discs: None,
            mbid_recording: None,
            mbid_track: None,
            isrc: None,
            comment: None,
            copyright: None,
            script: None,
            lyrics: None,
            genres: None,
            cover_bytes: None,
        }
    }

    async fn add_local_source(
        pool: &DatabasePool,
        root: &Path,
        mk: &KeyBytes,
    ) -> LibrarySourceInfo {
        add_local_source_with_rules(pool, root, &SourceRules::defaults_for("local"), mk).await
    }

    async fn add_local_source_with_rules(
        pool: &DatabasePool,
        root: &Path,
        rules: &SourceRules,
        mk: &KeyBytes,
    ) -> LibrarySourceInfo {
        let id = library_source::add_source(
            pool,
            "owner-1",
            &[root.to_string_lossy().to_string()],
            "Music",
            "local",
            "all",
            rules,
            mk,
        )
        .await
        .expect("add source");
        library_source::get_source_by_id(pool, &id, mk)
            .await
            .expect("lookup")
            .expect("source")
    }

    async fn apply_download(
        pool: &DatabasePool,
        mk: &KeyBytes,
        file_path: &Path,
        target_source_id: &str,
    ) -> Result<ApplyIdentificationOutcome> {
        apply_identification(
            pool,
            "owner-1",
            "user",
            &download_params(file_path, target_source_id),
            mk,
            "fixed",
            &reqwest::Client::new(),
            Weak::new(),
        )
        .await
    }

    #[tokio::test]
    async fn download_apply_rejects_file_in_local_source_root() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let lib_dir = tempfile::tempdir().expect("library dir");
        let source_root = lib_dir.path().join("music");
        std::fs::create_dir_all(&source_root).expect("create source root");
        let file = source_root.join("track.wav");
        let original = wav_bytes();
        std::fs::write(&file, &original).expect("write wav");
        let dest_dir = tempfile::tempdir().expect("dest dir");
        let source = add_local_source(&pool, &source_root, &mk).await;
        let dest = add_local_source(&pool, &dest_dir.path().join("dest"), &mk).await;
        std::fs::create_dir_all(&dest_dir.path().join("dest")).expect("create dest root");

        let err = match apply_download(&pool, &mk, &file, &dest.id).await {
            Ok(_) => panic!("file in library source must be rejected"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("library source"));
        assert_eq!(std::fs::read(&file).expect("read wav"), original);
        assert!(!dest_dir.path().join("dest/fixed.wav").exists());
        let _ = source;
    }

    #[tokio::test]
    async fn download_apply_rejects_file_in_tawai_backup_root() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let backup_dir = tempfile::tempdir().expect("backup dir");
        let backup_root = backup_dir.path().join("backup");
        std::fs::create_dir_all(&backup_root).expect("create backup root");
        let file = backup_root.join("track.wav");
        std::fs::write(&file, wav_bytes()).expect("write wav");
        library_source::add_source(
            &pool,
            "owner-1",
            &[
                "tawai://host:8080?source_id=shared&scheme=http".to_string(),
                backup_root.to_string_lossy().to_string(),
            ],
            "Tawai",
            "tawai",
            "all",
            &SourceRules::defaults_for("tawai"),
            &mk,
        )
        .await
        .expect("add tawai source");
        let dest_dir = tempfile::tempdir().expect("dest dir");
        let dest_root = dest_dir.path().join("dest");
        std::fs::create_dir_all(&dest_root).expect("create dest root");
        let dest = add_local_source(&pool, &dest_root, &mk).await;

        let err = match apply_download(&pool, &mk, &file, &dest.id).await {
            Ok(_) => panic!("file in tawai backup must be rejected"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("library source"));
        assert!(file.exists());
        assert!(!dest_root.join("fixed.wav").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn download_apply_rejects_symlink_into_source_root() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let lib_dir = tempfile::tempdir().expect("library dir");
        let source_root = lib_dir.path().join("music");
        std::fs::create_dir_all(&source_root).expect("create source root");
        let real_file = source_root.join("track.wav");
        std::fs::write(&real_file, wav_bytes()).expect("write wav");
        add_local_source(&pool, &source_root, &mk).await;
        let alias_dir = tempfile::tempdir().expect("alias dir");
        let alias = alias_dir.path().join("alias.wav");
        std::os::unix::fs::symlink(&real_file, &alias).expect("symlink");
        let dest_dir = tempfile::tempdir().expect("dest dir");
        let dest_root = dest_dir.path().join("dest");
        std::fs::create_dir_all(&dest_root).expect("create dest root");
        let dest = add_local_source(&pool, &dest_root, &mk).await;

        let err = match apply_download(&pool, &mk, &alias, &dest.id).await {
            Ok(_) => panic!("symlink into library source must be rejected"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("library source"));
        assert!(real_file.exists());
        assert!(!dest_root.join("fixed.wav").exists());
    }

    #[tokio::test]
    async fn download_apply_rejects_tracked_file_outside_source_root() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let lib_dir = tempfile::tempdir().expect("library dir");
        let source_root = lib_dir.path().join("music");
        std::fs::create_dir_all(&source_root).expect("create source root");
        let other_dir = tempfile::tempdir().expect("other dir");
        let file = other_dir.path().join("track.wav");
        std::fs::write(&file, wav_bytes()).expect("write wav");
        let source = add_local_source(&pool, &source_root, &mk).await;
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
            .bind(std::fs::canonicalize(&file).unwrap().to_string_lossy().to_string())
            .bind(&source.id)
            .execute(p)
            .await
            .expect("insert track");
        }
        let dest_dir = tempfile::tempdir().expect("dest dir");
        let dest_root = dest_dir.path().join("dest");
        std::fs::create_dir_all(&dest_root).expect("create dest root");
        let dest = add_local_source(&pool, &dest_root, &mk).await;

        let err = match apply_download(&pool, &mk, &file, &dest.id).await {
            Ok(_) => panic!("tracked file must be rejected"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("library source"));
        assert!(file.exists());
        assert!(!dest_root.join("fixed.wav").exists());
    }

    #[tokio::test]
    async fn download_apply_accepts_standalone_file_via_canonical_path() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let downloads = tempfile::tempdir().expect("downloads dir");
        let file = downloads.path().join("track.wav");
        std::fs::write(&file, wav_bytes()).expect("write wav");
        let dest_dir = tempfile::tempdir().expect("dest dir");
        let dest_root = dest_dir.path().join("dest");
        std::fs::create_dir_all(&dest_root).expect("create dest root");
        let dest = add_local_source(&pool, &dest_root, &mk).await;

        let outcome = apply_download(&pool, &mk, &file, &dest.id)
            .await
            .expect("standalone apply should succeed");
        assert!(outcome.download_folder);
        assert_eq!(
            outcome.new_file_path.as_deref(),
            Some(dest_root.join("fixed.wav").to_string_lossy().as_ref())
        );
        assert!(!file.exists());
        assert!(dest_root.join("fixed.wav").exists());
    }

    #[tokio::test]
    async fn download_apply_rejects_destination_in_non_editable_nested_source() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let downloads = tempfile::tempdir().expect("downloads dir");
        let file = downloads.path().join("track.wav");
        let original = wav_bytes();
        std::fs::write(&file, &original).expect("write wav");
        let lib_dir = tempfile::tempdir().expect("library dir");
        let outer_root = lib_dir.path().join("outer");
        let nested_root = outer_root.join("nested");
        std::fs::create_dir_all(&nested_root).expect("create nested source root");
        let outer = add_local_source(&pool, &outer_root, &mk).await;
        let mut read_only = SourceRules::defaults_for("local");
        read_only.read_only = true;
        add_local_source_with_rules(&pool, &nested_root, &read_only, &mk).await;

        let err = match apply_identification(
            &pool,
            "owner-1",
            "user",
            &download_params(&file, &outer.id),
            &mk,
            "nested/fixed",
            &reqwest::Client::new(),
            Weak::new(),
        )
        .await
        {
            Ok(_) => panic!("destination in read-only nested source must be rejected"),
            Err(err) => err,
        };
        assert!(
            err.to_string()
                .contains("accessible editable library source")
        );
        assert_eq!(std::fs::read(&file).expect("read wav"), original);
        assert!(!nested_root.join("fixed.wav").exists());
    }

    #[tokio::test]
    async fn library_apply_rejects_destination_in_nested_source() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let lib_dir = tempfile::tempdir().expect("library dir");
        let outer_root = lib_dir.path().join("outer");
        let nested_root = outer_root.join("nested");
        std::fs::create_dir_all(&nested_root).expect("create nested source root");
        let file = outer_root.join("track.wav");
        let original = wav_bytes();
        std::fs::write(&file, &original).expect("write wav");
        let outer = add_local_source(&pool, &outer_root, &mk).await;
        add_local_source(&pool, &nested_root, &mk).await;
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
            .bind(std::fs::canonicalize(&file).unwrap().to_string_lossy().to_string())
            .bind(&outer.id)
            .execute(p)
            .await
            .expect("insert track");
        }
        let mut params = download_params(&file, &outer.id);
        params.track_id = "track-1".to_string();
        params.file_path = None;
        params.target_source_id = None;

        let err = match apply_identification(
            &pool,
            "owner-1",
            "user",
            &params,
            &mk,
            "nested/fixed",
            &reqwest::Client::new(),
            Weak::new(),
        )
        .await
        {
            Ok(_) => panic!("destination in another nested source must be rejected"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("destination source changed"));
        assert_eq!(std::fs::read(&file).expect("read wav"), original);
        assert!(!nested_root.join("fixed.wav").exists());
    }

    #[tokio::test]
    async fn download_apply_accepts_equal_specificity_source() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let downloads = tempfile::tempdir().expect("downloads dir");
        let file = downloads.path().join("track.wav");
        std::fs::write(&file, wav_bytes()).expect("write wav");
        let dest_dir = tempfile::tempdir().expect("dest dir");
        let dest_root = dest_dir.path().join("dest");
        std::fs::create_dir_all(&dest_root).expect("create dest root");
        if let DatabasePool::Sqlite(p) = &pool {
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, api_key, api_key_hash) VALUES ('owner-2', 'owner-2', 'x', 'x2', 'x2')",
            )
            .execute(p)
            .await
            .expect("insert second user");
        }
        library_source::add_source(
            &pool,
            "owner-2",
            &[dest_root.to_string_lossy().to_string()],
            "Duplicate",
            "local",
            "all",
            &SourceRules::defaults_for("local"),
            &mk,
        )
        .await
        .expect("add duplicate source");
        let dest = add_local_source(&pool, &dest_root, &mk).await;

        let outcome = apply_download(&pool, &mk, &file, &dest.id)
            .await
            .expect("equal-specificity guarded source should succeed");
        assert_eq!(
            outcome.new_file_path.as_deref(),
            Some(dest_root.join("fixed.wav").to_string_lossy().as_ref())
        );
    }

    #[tokio::test]
    async fn download_apply_rejects_replacing_file_catalogued_in_inaccessible_source() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let downloads = tempfile::tempdir().expect("downloads dir");
        let file = downloads.path().join("track.wav");
        std::fs::write(&file, wav_bytes()).expect("write wav");
        let dest_dir = tempfile::tempdir().expect("dest dir");
        let dest_root = dest_dir.path().join("dest");
        std::fs::create_dir_all(&dest_root).expect("create dest root");
        if let DatabasePool::Sqlite(p) = &pool {
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, api_key, api_key_hash) VALUES ('owner-2', 'owner-2', 'x', 'x2', 'x2')",
            )
            .execute(p)
            .await
            .expect("insert second user");
        }
        let owner_source_id = library_source::add_source(
            &pool,
            "owner-2",
            &[dest_root.to_string_lossy().to_string()],
            "Owner",
            "local",
            "owner",
            &SourceRules::defaults_for("local"),
            &mk,
        )
        .await
        .expect("add owner source");
        let owner_source = library_source::get_source_by_id(&pool, &owner_source_id, &mk)
            .await
            .expect("lookup owner source")
            .expect("owner source");
        let dest = add_local_source(&pool, &dest_root, &mk).await;

        let occupied = dest_root.join("fixed.wav");
        let original = wav_bytes();
        std::fs::write(&occupied, &original).expect("write occupied destination");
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
                std::fs::canonicalize(&occupied)
                    .expect("canonical destination")
                    .to_string_lossy()
                    .to_string(),
            )
            .bind(&owner_source.id)
            .execute(p)
            .await
            .expect("insert track");
        }

        let err = match apply_identification(
            &pool,
            "owner-1",
            "user",
            &download_params(&file, &dest.id),
            &mk,
            "fixed",
            &reqwest::Client::new(),
            Weak::new(),
        )
        .await
        {
            Ok(_) => panic!("replacement in inaccessible catalogued source must be rejected"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("without write access"));
        assert_eq!(std::fs::read(&occupied).expect("read original"), original);
        assert!(file.exists());
    }

    #[test]
    fn preview_pattern_prefers_non_empty_override() {
        assert_eq!(
            resolve_preview_pattern(Some("{artist}/{title}"), "{album}/{title}"),
            "{artist}/{title}"
        );
    }

    #[test]
    fn preview_pattern_uses_override_as_is() {
        assert_eq!(
            resolve_preview_pattern(Some(" {artist}/{title} "), "{album}/{title}"),
            " {artist}/{title} "
        );
    }

    #[test]
    fn preview_pattern_missing_override_uses_global() {
        assert_eq!(
            resolve_preview_pattern(None, "{album}/{title}"),
            "{album}/{title}"
        );
    }

    #[test]
    fn preview_pattern_empty_override_uses_global() {
        assert_eq!(
            resolve_preview_pattern(Some(""), "{album}/{title}"),
            "{album}/{title}"
        );
    }

    #[test]
    fn preview_pattern_whitespace_override_uses_global() {
        assert_eq!(
            resolve_preview_pattern(Some("  \t\n"), "{album}/{title}"),
            "{album}/{title}"
        );
    }

    #[test]
    fn preview_pattern_empty_global_falls_back_to_default() {
        assert_eq!(resolve_preview_pattern(None, ""), DEFAULT_PATTERN.as_str());
        assert_eq!(
            resolve_preview_pattern(Some("   "), ""),
            DEFAULT_PATTERN.as_str()
        );
    }
}
