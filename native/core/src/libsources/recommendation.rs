use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::Weak;
use std::time::Duration;

use anyhow::Result;
use futures::StreamExt;
use tokio::io::AsyncWriteExt;
use tokio::time::sleep;

use crate::app_context::AppContext;
use crate::audio::tags::{AudioTag, derive_sort_name, parse_artists};
use crate::db::library::{AlbumWriteMeta, TrackTagMeta};
use crate::db::{database::DatabasePool, library, library_source};
use crate::dclient::nadekodon::resolve_audio_format;
use crate::discovery::listenbrainz;
use crate::metadata::musicbrainz;
use crate::signals::library::{LibrarySourceInfo, TrackInfo};
use crate::signals::metadata::RecordingInfo;
use crate::tools::duplicates;
use crate::tools::rename::dest_from_root;
use crate::utils::logger;
use nadeko_core::config::AppConfig;
use nadeko_core::master_key::KeyBytes;

const MAX_TRACKS: usize = 25;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ApiType {
    Recommendations,
    CreatedFor,
}

#[derive(Debug, Clone, Copy)]
pub struct RecommendationSource {
    pub rec_src: &'static str,
    pub rec_type: &'static str,
    pub display_name: &'static str,
    pub source_type: &'static str,
    pub api_type: ApiType,
    pub api_rec_type: &'static str,
    pub refresh_interval: Duration,
}

pub static ALL_RECOMMENDATION_SOURCES: &[RecommendationSource] = &[
    RecommendationSource {
        rec_src: "listenbrainz",
        rec_type: "weekly-explo",
        display_name: "Weekly Exploration",
        source_type: "recommendation:listenbrainz_weekly-explo",
        api_type: ApiType::CreatedFor,
        api_rec_type: "weekly-exploration",
        refresh_interval: Duration::from_secs(7 * 24 * 60 * 60),
    },
    RecommendationSource {
        rec_src: "listenbrainz",
        rec_type: "year",
        display_name: "Year in Music",
        source_type: "recommendation:listenbrainz_year",
        api_type: ApiType::CreatedFor,
        api_rec_type: "year",
        refresh_interval: Duration::from_secs(30 * 24 * 60 * 60),
    },
    RecommendationSource {
        rec_src: "listenbrainz",
        rec_type: "weekly",
        display_name: "Weekly",
        source_type: "recommendation:listenbrainz_weekly",
        api_type: ApiType::CreatedFor,
        api_rec_type: "weekly",
        refresh_interval: Duration::from_secs(7 * 24 * 60 * 60),
    },
    RecommendationSource {
        rec_src: "listenbrainz",
        rec_type: "daily",
        display_name: "Daily",
        source_type: "recommendation:listenbrainz_daily",
        api_type: ApiType::CreatedFor,
        api_rec_type: "daily",
        refresh_interval: Duration::from_secs(24 * 60 * 60),
    },
    RecommendationSource {
        rec_src: "listenbrainz",
        rec_type: "top",
        display_name: "Top Recommendations",
        source_type: "recommendation:listenbrainz_top",
        api_type: ApiType::Recommendations,
        api_rec_type: "top",
        refresh_interval: Duration::from_secs(7 * 24 * 60 * 60),
    },
    RecommendationSource {
        rec_src: "listenbrainz",
        rec_type: "raw",
        display_name: "Raw Recommendations",
        source_type: "recommendation:listenbrainz_raw",
        api_type: ApiType::Recommendations,
        api_rec_type: "raw",
        refresh_interval: Duration::from_secs(7 * 24 * 60 * 60),
    },
    RecommendationSource {
        rec_src: "listenbrainz",
        rec_type: "similar",
        display_name: "Similar Artists",
        source_type: "recommendation:listenbrainz_similar",
        api_type: ApiType::Recommendations,
        api_rec_type: "similar",
        refresh_interval: Duration::from_secs(7 * 24 * 60 * 60),
    },
];

impl RecommendationSource {
    pub fn from_key(key: &str) -> Option<&'static Self> {
        let rec_type = key.strip_prefix("recommendation:")?;
        ALL_RECOMMENDATION_SOURCES.iter().find(|s| {
            let full = format!("{}_{}", s.rec_src, s.rec_type);
            rec_type == full
        })
    }

    pub fn from_api_rec_type(api_rec_type: &str) -> Option<&'static Self> {
        ALL_RECOMMENDATION_SOURCES
            .iter()
            .find(|s| s.api_rec_type == api_rec_type)
    }

    pub fn display_name_with_user(&self, username: &str) -> String {
        format!("{} ({})", self.display_name, username)
    }

    pub fn source_url(&self) -> String {
        format!("{}://{}", self.rec_src, self.api_rec_type)
    }

    /// For CreatedFor sources: the filter type to pass to fetch_createdfor.
    /// Year maps to "discoveries", others use api_rec_type directly.
    pub fn created_for_filter(&self) -> &'static str {
        debug_assert_eq!(self.api_type, ApiType::CreatedFor);
        if self.rec_type == "year" {
            "discoveries"
        } else {
            self.api_rec_type
        }
    }
}

// ── SourceParser integration ──────────────────────────────────────────────

/// Resolve a playable stream URL for a recommendation track via nadekodon (yt-dlp).
pub async fn resolve_stream_url(
    pool: &DatabasePool,
    file_path: &str,
    client: &reqwest::Client,
    cfg: Option<&AppConfig>,
) -> Result<(String, Vec<(String, String)>)> {
    let track = library::lookup_track_by_file_path(pool, file_path)
        .await?
        .ok_or_else(|| anyhow::anyhow!("track not found for {}", file_path))?;

    let cfg = cfg.ok_or_else(|| anyhow::anyhow!("config not available"))?;
    match crate::dclient::nadekodon::resolve_audio_url(
        cfg,
        client,
        &track.artists_string,
        &track.title,
    )
    .await
    {
        Ok(Some(url)) => Ok((url, vec![])),
        Ok(None) => Err(anyhow::anyhow!("no audio source found")),
        Err(e) => Err(e),
    }
}

/// Delete a recommendation track from the library.
pub async fn delete(
    pool: &DatabasePool,
    track_id: Option<&str>,
    source_id: Option<&str>,
    file_path: &str,
) -> Result<()> {
    match (track_id, source_id) {
        (Some(track_id), Some(source_id)) => {
            library::delete_track_by_id_in_source(pool, track_id, source_id).await
        }
        (Some(track_id), None) => library::delete_track_by_id(pool, track_id).await,
        _ => library::delete_track_by_file_path(pool, file_path).await,
    }
}

pub(crate) fn resolve_download_path(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        anyhow::bail!("destination path must be absolute: {}", path.display());
    }

    let components: Vec<Component<'_>> = path.components().collect();
    let mut end = components.len();
    let mut suffix: Vec<OsString> = Vec::new();
    let canonical_base = loop {
        if end == 0 {
            anyhow::bail!("failed to resolve destination path: {}", path.display());
        }
        let prefix: PathBuf = components[..end].iter().collect();
        match std::fs::canonicalize(&prefix) {
            Ok(resolved) => break resolved,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        match &components[end - 1] {
            Component::Normal(name) => suffix.push(name.to_os_string()),
            Component::CurDir => {}
            Component::ParentDir => {
                anyhow::bail!("destination path must not contain '..': {}", path.display());
            }
            _ => anyhow::bail!("failed to resolve destination path: {}", path.display()),
        }
        end -= 1;
    };

    let mut resolved = canonical_base;
    for name in suffix.into_iter().rev() {
        resolved.push(&name);
        match std::fs::symlink_metadata(&resolved) {
            Ok(meta) if meta.file_type().is_symlink() => {
                anyhow::bail!(
                    "destination path must not contain symlink components: {}",
                    resolved.display()
                );
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(resolved)
}

pub(crate) fn match_download_source<'a>(
    sources: &'a [LibrarySourceInfo],
    dest: &Path,
    user_id: &str,
    role: &str,
) -> Vec<(&'a LibrarySourceInfo, PathBuf)> {
    let mut best_specificity: Option<usize> = None;
    let mut top_matches: Vec<(&LibrarySourceInfo, PathBuf)> = Vec::new();
    for source in sources {
        for url in &source.urls {
            if source.source_type == "tawai" && url.starts_with("tawai://") {
                continue;
            }
            let Ok(root) = resolve_download_path(Path::new(url)) else {
                continue;
            };
            if dest != root && !dest.starts_with(&root) {
                continue;
            }
            let specificity = root.components().count();
            match best_specificity {
                Some(current) if specificity < current => continue,
                Some(current) if specificity == current => {
                    if !top_matches
                        .iter()
                        .any(|(matched, _)| matched.id == source.id)
                    {
                        top_matches.push((source, root));
                    }
                }
                _ => {
                    best_specificity = Some(specificity);
                    top_matches.clear();
                    top_matches.push((source, root));
                }
            }
        }
    }

    let mut seen: HashSet<&str> = HashSet::new();
    top_matches
        .into_iter()
        .filter(|(source, _)| {
            library_source::can_access_source(&source.owner_id, user_id, role, &source.access_rule)
                && source.rules.is_editable(&source.source_type)
        })
        .filter(|(source, _)| seen.insert(source.id.as_str()))
        .collect()
}

fn path_in_source(source: &LibrarySourceInfo, path: &Path) -> bool {
    source.urls.iter().any(|url| {
        if source.source_type == "tawai" && url.starts_with("tawai://") {
            return false;
        }
        let Ok(root) = resolve_download_path(Path::new(url)) else {
            return false;
        };
        path == root || path.starts_with(&root)
    })
}

async fn replace_from_copy(staged: &Path, dest: &Path) -> Result<()> {
    let parent = dest
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let temp_path = tempfile::Builder::new()
        .prefix(".tawai-recommendation-copy-")
        .tempfile_in(parent)?
        .into_temp_path();
    tokio::fs::copy(staged, &temp_path).await?;
    tokio::fs::rename(&temp_path, dest).await?;
    Ok(())
}

async fn move_staged_file(staged: &Path, dest: &Path) -> Result<()> {
    match tokio::fs::rename(staged, dest).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
            replace_from_copy(staged, dest).await?;
            if let Err(e) = tokio::fs::remove_file(staged).await {
                return Err(e.into());
            }
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

async fn validate_download_destination(
    pool: &DatabasePool,
    current: &LibrarySourceInfo,
    resolved_final: &Path,
    user_id: &str,
    role: &str,
    master_key: &KeyBytes,
) -> Result<()> {
    let sources = library_source::list_all_sources(pool, master_key).await?;
    let matches = match_download_source(&sources, resolved_final, user_id, role);
    let Some((matched, _)) = matches.first() else {
        anyhow::bail!(
            "download destination is not in an accessible editable library source: {}",
            resolved_final.display()
        );
    };
    if !matches
        .iter()
        .any(|(candidate, _)| candidate.id == current.id)
    {
        anyhow::bail!(
            "download destination source changed from '{}' to '{}': {}",
            current.name,
            matched.name,
            resolved_final.display()
        );
    }
    Ok(())
}

async fn commit_staged_download(
    pool: &DatabasePool,
    source: &LibrarySourceInfo,
    user_id: &str,
    role: &str,
    master_key: &KeyBytes,
    staged_path: &Path,
    final_path: &Path,
) -> Result<(library_source::SourceMutationGuard, PathBuf)> {
    let guard = library_source::authorize_source_mutation(
        pool,
        source,
        user_id,
        master_key,
        library_source::SourceAccessMode::Write,
    )
    .await?
    .into_guard();
    let current = guard.source();
    if !current.rules.is_editable(&current.source_type) {
        anyhow::bail!(
            "download destination source '{}' is not editable",
            current.name
        );
    }

    let resolved_final = resolve_download_path(final_path)?;
    if !path_in_source(current, &resolved_final) {
        anyhow::bail!(
            "download destination escapes library source '{}': {}",
            current.name,
            resolved_final.display()
        );
    }
    validate_download_destination(pool, current, &resolved_final, user_id, role, master_key)
        .await?;
    if let Some(parent) = resolved_final.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let resolved_final = resolve_download_path(&resolved_final)?;
    if !path_in_source(current, &resolved_final) {
        anyhow::bail!(
            "download destination escapes library source '{}': {}",
            current.name,
            resolved_final.display()
        );
    }
    validate_download_destination(pool, current, &resolved_final, user_id, role, master_key)
        .await?;
    let _occupied_guard = library_source::ensure_occupied_destination_writable(
        pool,
        &resolved_final,
        user_id,
        role,
        master_key,
    )
    .await?;

    move_staged_file(staged_path, &resolved_final).await?;
    Ok((guard, resolved_final))
}

/// Download a recommendation track: resolve the single direct audio URL via
/// nadekodon's yt-dlp query (no nadekodon download manager — the stream is one
/// audio URL, no muxing needed), fetch it directly, write it to the final path
/// built from the configured naming pattern plus the real extension, embed the
/// track's tags, and register a completed download row. Returns the download ID.
/// When the track has no library row (discovery previews), `extra` supplies
/// `{"title", "artist", "mbid", "album"}` as the metadata fallback.
///
/// `context` is the live app context handle: the destination scheme is read
/// from the app config at the moment of the download (never from a snapshot
/// taken by the caller), and the post-download rescan uses the same seam.
pub async fn download(
    pool: &DatabasePool,
    file_path: &str,
    dest_path: &str,
    client: &reqwest::Client,
    cfg: &AppConfig,
    user_id: &str,
    extra: Option<&str>,
    master_key: &KeyBytes,
    context: Weak<AppContext>,
) -> Result<String> {
    if user_id.trim().is_empty() {
        anyhow::bail!("authenticated user id is required");
    }
    let account = crate::db::account::get_user_by_id(pool, user_id, master_key).await?;

    let track = match library::lookup_track_by_file_path(pool, file_path).await? {
        Some(track) => track,
        None => parse_extra_track(file_path, extra)
            .ok_or_else(|| anyhow::anyhow!("track not found for {}", file_path))?,
    };

    // The destination must be an editable library source root — we cannot place
    // downloaded files onto jellyfin or recommendation sources.
    let dest = resolve_download_path(Path::new(dest_path))?;
    let sources = library_source::list_all_sources(pool, master_key).await?;
    let Some((local_source, resolved_root)) =
        match_download_source(&sources, &dest, &account.id, &account.role)
            .into_iter()
            .next()
    else {
        anyhow::bail!("destination must be an editable library source: {dest_path}");
    };

    let format = resolve_audio_format(cfg, client, &track.artists_string, &track.title)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no audio stream found for {}", file_path))?;

    let tag = audio_tag_for_track(&track);
    // The naming scheme comes from the live config seam, re-read here at the
    // point of use — not from the caller's config snapshot.
    let pattern = crate::tools::rename::config_naming_pattern(&context).await;
    let fallback_stem = format!("{} - {}", track.artists_string, track.title);
    let ext = if format.ext.is_empty() {
        "mp3"
    } else {
        &format.ext
    };
    let final_path = resolve_download_path(&dest_from_root(
        dest_path,
        &pattern,
        &tag,
        ext,
        &fallback_stem,
    ))?;
    if final_path != resolved_root && !final_path.starts_with(&resolved_root) {
        anyhow::bail!(
            "download destination escapes library source '{}': {}",
            local_source.name,
            final_path.display()
        );
    }

    let staging_dir = tempfile::Builder::new()
        .prefix("tawai-recommendation-download-")
        .tempdir()?;
    let staged_path = staging_dir.path().join(
        final_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("download"),
    );

    let resp = client.get(&format.url).send().await?;
    if !resp.status().is_success() {
        anyhow::bail!(
            "audio stream fetch failed: {} for {}",
            resp.status(),
            format.url
        );
    }

    let mut file = tokio::fs::File::create(&staged_path).await?;
    let mut stream = resp.bytes_stream();
    let mut total: u64 = 0;
    let stream_result: Result<()> = async {
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            total += chunk.len() as u64;
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        Ok(())
    }
    .await;
    if let Err(e) = stream_result {
        let _ = std::fs::remove_file(&staged_path);
        return Err(e);
    }
    if total == 0 {
        let _ = std::fs::remove_file(&staged_path);
        anyhow::bail!("downloaded file is empty: {}", staged_path.display());
    }

    if let Err(e) = crate::audio::tags::write_audio_tags(
        &staged_path,
        &tag,
        crate::audio::tags::TagWritePolicy::patch(),
    ) {
        logger::warn(&format!(
            "failed to write tags to {}: {}",
            staged_path.display(),
            e
        ));
    }

    let (guard, final_path) = commit_staged_download(
        pool,
        local_source,
        &account.id,
        &account.role,
        master_key,
        &staged_path,
        &final_path,
    )
    .await?;
    let current_source = guard.source().clone();
    drop(guard);

    let final_str = final_path.to_string_lossy().to_string();
    let fname = final_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&final_str)
        .to_string();

    // For tawai destinations the file must land in the actual remote library
    // dir too — push the finished local backup up to the remote server. A
    // backup-only download is not acceptable, so remove the local file if the
    // remote import fails.
    if current_source.source_type == "tawai" {
        let conn = crate::libsources::tawai::pick_remote(&current_source.urls, client)
            .await
            .ok_or_else(|| anyhow::anyhow!("no reachable tawai server for destination"))?;
        let bytes = tokio::fs::read(&final_path).await?;
        if let Err(e) =
            crate::libsources::tawai::upload_to_remote(client, &conn, bytes, &fname).await
        {
            let _ = std::fs::remove_file(&final_path);
            anyhow::bail!("failed to add download to remote tawai library: {e}");
        }
    }

    let download_id = crate::db::download::insert_download(
        pool,
        user_id,
        "nadekodon",
        "",
        &format.url,
        &final_str,
        &fname,
    )
    .await?;
    crate::db::download::update_download_state(
        pool,
        &download_id,
        "completed",
        "",
        total as i64,
        total as i64,
    )
    .await?;

    // Refresh the local library source so the new file shows up immediately.
    let scan_result = crate::audio::scan::run_scan(
        pool,
        client.clone(),
        std::slice::from_ref(&current_source),
        false,
        None,
        master_key,
        None,
        context,
    )
    .await;
    if let Some(err) = scan_result.error {
        logger::warn(&format!(
            "failed to scan library source '{}' after download: {}",
            current_source.name, err
        ));
    }

    Ok(download_id)
}

/// Build a synthetic `TrackInfo` for tracks without a library row (e.g.
/// discovery previews), from the `extra` JSON payload sent by the client:
/// `{"title", "artist", "mbid", "album"}`.
fn parse_extra_track(file_path: &str, extra: Option<&str>) -> Option<TrackInfo> {
    let extra = extra?;
    let v: serde_json::Value = serde_json::from_str(extra).ok()?;
    let title = v["title"].as_str()?.to_string();
    let artist = v["artist"].as_str().unwrap_or("Unknown Artist").to_string();
    let mbid = v["mbid"].as_str().map(String::from);
    let album = v["album"].as_str().map(String::from).unwrap_or_default();
    Some(TrackInfo {
        id: mbid.clone().unwrap_or_else(|| file_path.to_string()),
        title,
        album_id: String::new(),
        album_title: album,
        artists: vec![],
        artists_string: artist,
        track_num: None,
        disc_num: None,
        duration_secs: None,
        file_path: file_path.to_string(),
        file_size: None,
        bitrate: None,
        mbid_recording: mbid.clone(),
        artist_mbid: None,
        release_mbid: None,
        lyrics: None,
        release_date: None,
        track_gain: None,
        track_peak: None,
        source: String::new(),
        source_type: String::new(),
        genres: vec![],
        file_hash: None,
        added_at: String::new(),
        sample_rate: None,
        acoust_id_fingerprint: None,
        acoust_id: None,
        mbid_track: None,
        isrc: None,
        comment: None,
        copyright: None,
        encoder: None,
        script: None,
    })
}

/// Build an audio tag from the recommendation track's metadata so the
/// downloaded file carries the same tags as the source track.
fn audio_tag_for_track(t: &TrackInfo) -> AudioTag {
    let mut tag = AudioTag {
        title: t.title.clone(),
        artist: t.artists_string.clone(),
        artists: t.artists.iter().map(|a| a.name.clone()).collect(),
        album: t.album_title.clone(),
        album_artist: t.artists_string.clone(),
        album_artists: t.artists.iter().map(|a| a.name.clone()).collect(),
        genres: t.genres.clone(),
        release_date: t.release_date.clone(),
        track_number: t.track_num.unwrap_or(0),
        disc_number: t.disc_num.unwrap_or(0),
        mbid_recording: t.mbid_recording.clone(),
        mbid_artist: t.artist_mbid.clone(),
        mbid_release: t.release_mbid.clone(),
        lyrics: t.lyrics.clone(),
        track_gain: t.track_gain,
        track_peak: t.track_peak,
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

/// Sync a single recommendation source: fetch fresh MBIDs from ListenBrainz,
/// diff against existing tracks, and insert new ones.
pub async fn sync(
    pool: &DatabasePool,
    source: &RecommendationSource,
    source_id: &str,
    client: &reqwest::Client,
    token: &str,
    user_name: &str,
) -> Result<(u32, u32)> {
    let recs = fetch_recording_mbids(client, token, user_name, source)
        .await
        .map_err(|e| anyhow::anyhow!(e))?;

    let fresh_mbids: HashSet<&str> = recs.iter().map(|r| r.id.as_str()).collect();

    let existing_tracks = library::list_tracks_by_source(pool, source_id).await?;
    let existing_mbids: HashSet<&str> = existing_tracks
        .iter()
        .filter_map(|t| t.mbid_recording.as_deref())
        .collect();

    if existing_mbids == fresh_mbids {
        library_source::touch_source_sync_at(pool, source_id)
            .await
            .ok();
        return Ok((0, 0));
    }

    let removed_count = existing_mbids.len() as u32;

    if let Err(e) = library::delete_tracks_by_source_id(pool, source_id).await {
        logger::error(&format!("failed to delete old rec tracks: {}", e));
    }

    let mut to_insert: Vec<&RecordingInfo> = Vec::new();
    let mut existing_ids: Vec<String> = Vec::new();
    for rec in &recs {
        let artist_name = if rec.artist.is_empty() {
            "Unknown Artist"
        } else {
            &rec.artist
        };
        match duplicates::find_track_by_recording(pool, Some(&rec.id), &rec.title, artist_name)
            .await
        {
            Ok(Some(track_id)) => existing_ids.push(track_id),
            _ => to_insert.push(rec),
        }
    }

    let mut added = 0u32;
    for rec in &to_insert {
        let Some(enriched) = fetch_recording_mb_data(client, &rec.id).await else {
            continue;
        };
        if let Some(_) = dedup_or_insert_track(pool, rec, &enriched, source_id).await {
            added += 1;
        }
        sleep(Duration::from_millis(1100)).await;
    }

    added += existing_ids.len() as u32;

    library_source::touch_source_sync_at(pool, source_id)
        .await
        .ok();

    Ok((added, removed_count))
}

// ── Internal helpers ──────────────────────────────────────────────────────

async fn fetch_recording_mbids(
    client: &reqwest::Client,
    token: &str,
    user_name: &str,
    source: &RecommendationSource,
) -> Result<Vec<RecordingInfo>, String> {
    match source.api_type {
        ApiType::Recommendations => listenbrainz::fetch_recommendations(
            client,
            token,
            user_name,
            source.api_rec_type,
            Some(MAX_TRACKS as i32),
            None,
        )
        .await
        .map_err(|e| e.to_string()),
        ApiType::CreatedFor => {
            listenbrainz::fetch_createdfor(client, token, user_name, source.created_for_filter(), 0)
                .await
                .map(|cr| cr.recordings)
                .map_err(|e| e.to_string())
        }
    }
}

async fn fetch_recording_mb_data(client: &reqwest::Client, mbid: &str) -> Option<RecordingInfo> {
    for attempt in 0..3 {
        if attempt > 0 {
            sleep(Duration::from_millis(500)).await;
        }
        match musicbrainz::fetch_recording(client, mbid).await {
            Ok(e) => return Some(e),
            Err(e) => {
                logger::debug(&format!(
                    "attempt {} failed for {}: {}",
                    attempt + 1,
                    mbid,
                    e
                ));
            }
        }
    }
    None
}

async fn dedup_or_insert_track(
    pool: &DatabasePool,
    rec: &RecordingInfo,
    enriched: &RecordingInfo,
    source_id: &str,
) -> Option<String> {
    let mbid = &rec.id;
    let file_path = format!("recommendation://{}/{}", source_id, mbid);

    let artist_mbid = enriched.artist_id.clone();
    let artist_name = if enriched.artist.is_empty() {
        "Unknown Artist"
    } else {
        &enriched.artist
    };
    let artist_id = match library::insert_artist(pool, artist_name, artist_name, artist_mbid).await
    {
        Ok(id) => id,
        Err(e) => {
            logger::error(&format!("failed to insert artist: {}", e));
            return None;
        }
    };

    let release = enriched.releases.first();
    let album_title = release.map(|r| r.title.as_str()).unwrap_or("Unknown Album");
    let album_mbid = release.map(|r| r.id.clone());
    let release_date = release.and_then(|r| r.date.clone());
    let disambiguation = release.and_then(|r| r.disambiguation.clone());
    let total_discs = release.and_then(|r| r.total_discs).unwrap_or(0);

    let album_meta = AlbumWriteMeta {
        date: release_date,
        release_mbid: album_mbid,
        disambiguation,
        total_discs,
        ..Default::default()
    };
    let album_id =
        match library::insert_album(pool, album_title, &artist_id, None, &album_meta).await {
            Ok(id) => id,
            Err(e) => {
                logger::error(&format!("failed to insert album: {}", e));
                return None;
            }
        };

    library::insert_album_artists(pool, &album_id, &[artist_id.clone()])
        .await
        .ok();

    let cover: Option<Vec<u8>> = match &enriched.cover {
        Some(url) => match reqwest::get(url).await {
            Ok(resp) if resp.status().is_success() => resp.bytes().await.ok().map(|b| b.to_vec()),
            _ => None,
        },
        None => None,
    };
    let track_title = &enriched.title;
    let duration = enriched.duration_secs.unwrap_or(0.0);

    let track_id = match library::insert_track(
        pool,
        None,
        track_title,
        &album_id,
        &artist_id,
        1,
        1,
        duration,
        &file_path,
        None,
        source_id,
        None,
        None,
        None,
        cover.as_deref(),
        None,
        None,
        None,
        &TrackTagMeta {
            mbid_recording: Some(mbid.clone()),
            ..Default::default()
        },
    )
    .await
    {
        Ok(id) => id,
        Err(e) => {
            logger::error(&format!("failed to insert track: {}", e));
            return None;
        }
    };

    library::insert_track_artists(pool, &track_id, &[artist_id])
        .await
        .ok();

    Some(track_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::database::DatabaseManager;
    use crate::db::library_source::{
        UpdateSourceOutcome, add_source, get_source_by_id, update_source,
    };
    use crate::libsources::rule::{SourceRules, SourceRulesPatch};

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
    async fn replace_from_copy_preserves_destination_on_copy_failure() {
        let dir = tempfile::tempdir().expect("temp dir");
        let dest = dir.path().join("track.mp3");
        std::fs::write(&dest, b"existing").expect("write destination");
        let missing = dir.path().join("missing.mp3");

        replace_from_copy(&missing, &dest)
            .await
            .expect_err("missing staged file must fail");

        assert_eq!(std::fs::read(&dest).expect("read destination"), b"existing");
        let entries = std::fs::read_dir(dir.path())
            .expect("read dir")
            .collect::<std::result::Result<Vec<_>, _>>()
            .expect("collect entries");
        assert_eq!(entries.len(), 1);
    }

    #[tokio::test]
    async fn replace_from_copy_replaces_destination_only_after_copy() {
        let dir = tempfile::tempdir().expect("temp dir");
        let staged = dir.path().join("staged.mp3");
        let dest = dir.path().join("track.mp3");
        std::fs::write(&staged, b"replacement").expect("write staged");
        std::fs::write(&dest, b"existing").expect("write destination");

        replace_from_copy(&staged, &dest)
            .await
            .expect("replace destination");

        assert_eq!(
            std::fs::read(&dest).expect("read destination"),
            b"replacement"
        );
        assert!(staged.exists());
        let entries = std::fs::read_dir(dir.path())
            .expect("read dir")
            .collect::<std::result::Result<Vec<_>, _>>()
            .expect("collect entries");
        assert_eq!(entries.len(), 2);
    }

    fn source(
        name: &str,
        root: &Path,
        owner_id: &str,
        access_rule: &str,
        read_only: bool,
    ) -> LibrarySourceInfo {
        LibrarySourceInfo {
            id: name.to_string(),
            source_type: "local".to_string(),
            urls: vec![root.to_string_lossy().to_string()],
            name: name.to_string(),
            last_sync_at: None,
            owner_id: owner_id.to_string(),
            access_rule: access_rule.to_string(),
            rules: SourceRules {
                read_only,
                ..SourceRules::defaults_for("local")
            },
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn resolves_nonexistent_destination_from_existing_ancestor() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("music");
        std::fs::create_dir_all(&root).expect("root");
        let dest = root.join("new").join("nested");
        let resolved = resolve_download_path(&dest).expect("resolve");
        assert_eq!(
            resolved,
            std::fs::canonicalize(&root)
                .expect("canonical root")
                .join("new/nested")
        );
    }

    #[test]
    fn rejects_parent_component_in_nonexistent_tail() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dest = temp.path().join("missing").join("..").join("escape");
        assert!(resolve_download_path(&dest).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_component_in_nonexistent_tail() {
        let temp = tempfile::tempdir().expect("tempdir");
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(temp.path().join("missing-target"), &link).expect("symlink");
        assert!(resolve_download_path(&link.join("child")).is_err());
    }

    #[test]
    fn matches_nonexistent_destination_against_resolved_source_root() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("music");
        std::fs::create_dir_all(&root).expect("root");
        let sources = vec![source("library", &root, "owner-1", "all", false)];
        let dest = resolve_download_path(&root.join("new")).expect("resolve dest");
        let matches = match_download_source(&sources, &dest, "user-2", "user");
        assert_eq!(matches.len(), 1);
        let (matched, resolved_root) = &matches[0];
        assert_eq!(matched.name, "library");
        assert_eq!(
            resolved_root,
            &std::fs::canonicalize(&root).expect("canonical")
        );
    }

    #[test]
    fn equal_specificity_sources_are_all_returned() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("music");
        std::fs::create_dir_all(&root).expect("root");
        let sources = vec![
            source("first", &root, "owner-1", "all", false),
            source("second", &root, "owner-2", "all", false),
        ];
        let dest = resolve_download_path(&root.join("new")).expect("resolve dest");
        let matches = match_download_source(&sources, &dest, "user-2", "user");
        assert_eq!(matches.len(), 2);
        let ids: Vec<&str> = matches
            .iter()
            .map(|(source, _)| source.id.as_str())
            .collect();
        assert!(ids.contains(&"first"));
        assert!(ids.contains(&"second"));
    }

    #[test]
    fn inaccessible_nested_source_does_not_fall_through_to_parent() {
        let temp = tempfile::tempdir().expect("tempdir");
        let parent = temp.path().join("music");
        let child = parent.join("private");
        std::fs::create_dir_all(&child).expect("child");
        let sources = vec![
            source("parent", &parent, "owner-1", "all", false),
            source("child", &child, "owner-1", "owner", false),
        ];
        let dest = resolve_download_path(&child.join("new")).expect("resolve dest");
        assert!(match_download_source(&sources, &dest, "user-2", "user").is_empty());
    }

    #[test]
    fn read_only_matched_source_does_not_fall_through_to_parent() {
        let temp = tempfile::tempdir().expect("tempdir");
        let parent = temp.path().join("music");
        let child = parent.join("readonly");
        std::fs::create_dir_all(&child).expect("child");
        let sources = vec![
            source("parent", &parent, "owner-1", "all", false),
            source("child", &child, "owner-1", "all", true),
        ];
        let dest = resolve_download_path(&child.join("new")).expect("resolve dest");
        assert!(match_download_source(&sources, &dest, "user-2", "user").is_empty());
    }

    async fn commit_test_source(
        pool: &DatabasePool,
        master_key: &KeyBytes,
        root: &Path,
    ) -> LibrarySourceInfo {
        let id = add_source(
            pool,
            "owner-1",
            &[root.to_string_lossy().to_string()],
            "Library",
            "local",
            "all",
            &SourceRules::defaults_for("local"),
            master_key,
        )
        .await
        .expect("add source");
        get_source_by_id(pool, &id, master_key)
            .await
            .expect("lookup source")
            .expect("source")
    }

    #[tokio::test]
    async fn commit_staged_download_moves_file_under_guard() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let root_dir = tempfile::tempdir().expect("root dir");
        let root = root_dir.path().join("music");
        std::fs::create_dir_all(&root).expect("root");
        let source = commit_test_source(&pool, &mk, &root).await;

        let staging_dir = tempfile::tempdir().expect("staging dir");
        let staged = staging_dir.path().join("track.mp3");
        std::fs::write(&staged, b"audio").expect("write staged");
        let final_path = root.join("new").join("track.mp3");

        let (guard, committed) =
            commit_staged_download(&pool, &source, "owner-1", "user", &mk, &staged, &final_path)
                .await
                .expect("commit");
        assert_eq!(
            committed,
            std::fs::canonicalize(&root)
                .expect("canonical root")
                .join("new/track.mp3")
        );
        assert_eq!(std::fs::read(&committed).expect("read final"), b"audio");
        assert!(!staged.exists());
        assert_eq!(guard.source().id, source.id);
    }

    #[tokio::test]
    async fn commit_staged_download_rejects_source_made_read_only() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let root_dir = tempfile::tempdir().expect("root dir");
        let root = root_dir.path().join("music");
        std::fs::create_dir_all(&root).expect("root");
        let source = commit_test_source(&pool, &mk, &root).await;
        let outcome = update_source(
            &pool,
            &source.id,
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
        .expect("update source");
        assert_eq!(outcome, UpdateSourceOutcome::Updated);

        let staging_dir = tempfile::tempdir().expect("staging dir");
        let staged = staging_dir.path().join("track.mp3");
        std::fs::write(&staged, b"audio").expect("write staged");
        let final_path = root.join("new").join("track.mp3");
        let err = match commit_staged_download(
            &pool,
            &source,
            "owner-1",
            "user",
            &mk,
            &staged,
            &final_path,
        )
        .await
        {
            Ok(_) => panic!("read-only source must reject commit"),
            Err(err) => err,
        };
        assert!(format!("{err:#}").contains("read-only"));
        assert!(!final_path.exists());
        assert!(staged.exists());
    }

    #[tokio::test]
    async fn commit_staged_download_revalidates_access() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let root_dir = tempfile::tempdir().expect("root dir");
        let root = root_dir.path().join("music");
        std::fs::create_dir_all(&root).expect("root");
        let source = commit_test_source(&pool, &mk, &root).await;
        let outcome = update_source(
            &pool,
            &source.id,
            &source.owner_id,
            &source.created_at,
            None,
            Some("owner"),
            &SourceRulesPatch::default(),
        )
        .await
        .expect("update source");
        assert_eq!(outcome, UpdateSourceOutcome::Updated);

        let staging_dir = tempfile::tempdir().expect("staging dir");
        let staged = staging_dir.path().join("track.mp3");
        std::fs::write(&staged, b"audio").expect("write staged");
        let final_path = root.join("new").join("track.mp3");
        let err = match commit_staged_download(
            &pool,
            &source,
            "owner-2",
            "user",
            &mk,
            &staged,
            &final_path,
        )
        .await
        {
            Ok(_) => panic!("revoked access must reject commit"),
            Err(err) => err,
        };
        assert!(format!("{err:#}").contains("does not have access"));
        assert!(!final_path.exists());
    }

    #[tokio::test]
    async fn commit_staged_download_rejects_nested_source_added_before_commit() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let root_dir = tempfile::tempdir().expect("root dir");
        let root = root_dir.path().join("music");
        std::fs::create_dir_all(&root).expect("root");
        let source = commit_test_source(&pool, &mk, &root).await;
        let nested_root = root.join("nested");
        std::fs::create_dir_all(&nested_root).expect("nested root");
        add_source(
            &pool,
            "owner-2",
            &[nested_root.to_string_lossy().to_string()],
            "Nested",
            "local",
            "all",
            &SourceRules::defaults_for("local"),
            &mk,
        )
        .await
        .expect("add nested source");

        let staging_dir = tempfile::tempdir().expect("staging dir");
        let staged = staging_dir.path().join("track.mp3");
        std::fs::write(&staged, b"audio").expect("write staged");
        let final_path = nested_root.join("track.mp3");
        let err = match commit_staged_download(
            &pool,
            &source,
            "owner-1",
            "user",
            &mk,
            &staged,
            &final_path,
        )
        .await
        {
            Ok(_) => panic!("nested source must reject commit"),
            Err(err) => err,
        };
        assert!(format!("{err:#}").contains("source changed"));
        assert!(!final_path.exists());
        assert!(staged.exists());
    }

    #[tokio::test]
    async fn commit_staged_download_rejects_inaccessible_nested_source() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let root_dir = tempfile::tempdir().expect("root dir");
        let root = root_dir.path().join("music");
        std::fs::create_dir_all(&root).expect("root");
        let source = commit_test_source(&pool, &mk, &root).await;
        let nested_root = root.join("private");
        std::fs::create_dir_all(&nested_root).expect("nested root");
        add_source(
            &pool,
            "owner-2",
            &[nested_root.to_string_lossy().to_string()],
            "Private",
            "local",
            "owner",
            &SourceRules::defaults_for("local"),
            &mk,
        )
        .await
        .expect("add nested source");

        let staging_dir = tempfile::tempdir().expect("staging dir");
        let staged = staging_dir.path().join("track.mp3");
        std::fs::write(&staged, b"audio").expect("write staged");
        let final_path = nested_root.join("track.mp3");
        let err = match commit_staged_download(
            &pool,
            &source,
            "owner-1",
            "user",
            &mk,
            &staged,
            &final_path,
        )
        .await
        {
            Ok(_) => panic!("inaccessible nested source must reject commit"),
            Err(err) => err,
        };
        assert!(format!("{err:#}").contains("accessible editable library source"));
        assert!(!final_path.exists());
        assert!(staged.exists());
    }

    #[tokio::test]
    async fn commit_staged_download_rejects_inaccessible_nested_source_without_creating_dirs() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let root_dir = tempfile::tempdir().expect("root dir");
        let root = root_dir.path().join("music");
        std::fs::create_dir_all(&root).expect("root");
        let source = commit_test_source(&pool, &mk, &root).await;
        let nested_root = root.join("private");
        add_source(
            &pool,
            "owner-2",
            &[nested_root.to_string_lossy().to_string()],
            "Private",
            "local",
            "owner",
            &SourceRules::defaults_for("local"),
            &mk,
        )
        .await
        .expect("add nested source");

        let staging_dir = tempfile::tempdir().expect("staging dir");
        let staged = staging_dir.path().join("track.mp3");
        std::fs::write(&staged, b"audio").expect("write staged");
        let final_path = nested_root.join("deep").join("track.mp3");
        let err = match commit_staged_download(
            &pool,
            &source,
            "owner-1",
            "user",
            &mk,
            &staged,
            &final_path,
        )
        .await
        {
            Ok(_) => panic!("inaccessible nested source must reject commit"),
            Err(err) => err,
        };
        assert!(format!("{err:#}").contains("accessible editable library source"));
        assert!(!nested_root.exists());
        assert!(!final_path.exists());
        assert!(staged.exists());
    }

    #[tokio::test]
    async fn commit_staged_download_rejects_replacing_file_catalogued_in_inaccessible_source() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let root_dir = tempfile::tempdir().expect("root dir");
        let root = root_dir.path().join("music");
        std::fs::create_dir_all(&root).expect("root");
        let owner_source_id = add_source(
            &pool,
            "owner-2",
            &[root.to_string_lossy().to_string()],
            "Owner",
            "local",
            "owner",
            &SourceRules::defaults_for("local"),
            &mk,
        )
        .await
        .expect("add owner source");
        let source = commit_test_source(&pool, &mk, &root).await;

        let final_path = root.join("new").join("track.mp3");
        std::fs::create_dir_all(final_path.parent().expect("parent")).expect("parent dir");
        let original = b"original audio";
        std::fs::write(&final_path, original).expect("write original");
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
                std::fs::canonicalize(&final_path)
                    .expect("canonical destination")
                    .to_string_lossy()
                    .to_string(),
            )
            .bind(&owner_source_id)
            .execute(p)
            .await
            .expect("insert track");
        }

        let staging_dir = tempfile::tempdir().expect("staging dir");
        let staged = staging_dir.path().join("track.mp3");
        std::fs::write(&staged, b"replacement").expect("write staged");
        let err = match commit_staged_download(
            &pool,
            &source,
            "owner-1",
            "user",
            &mk,
            &staged,
            &final_path,
        )
        .await
        {
            Ok(_) => panic!("replacement in inaccessible catalogued source must reject commit"),
            Err(err) => err,
        };
        assert!(format!("{err:#}").contains("without write access"));
        assert_eq!(std::fs::read(&final_path).expect("read original"), original);
        assert!(staged.exists());
    }

    #[tokio::test]
    async fn commit_staged_download_accepts_equal_specificity_source() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let root_dir = tempfile::tempdir().expect("root dir");
        let root = root_dir.path().join("music");
        std::fs::create_dir_all(&root).expect("root");
        add_source(
            &pool,
            "owner-2",
            &[root.to_string_lossy().to_string()],
            "Duplicate",
            "local",
            "all",
            &SourceRules::defaults_for("local"),
            &mk,
        )
        .await
        .expect("add duplicate source");
        let source = commit_test_source(&pool, &mk, &root).await;

        let staging_dir = tempfile::tempdir().expect("staging dir");
        let staged = staging_dir.path().join("track.mp3");
        std::fs::write(&staged, b"audio").expect("write staged");
        let final_path = root.join("new").join("track.mp3");

        let (guard, committed) =
            commit_staged_download(&pool, &source, "owner-1", "user", &mk, &staged, &final_path)
                .await
                .expect("commit");
        assert_eq!(
            committed,
            std::fs::canonicalize(&root)
                .expect("canonical root")
                .join("new/track.mp3")
        );
        assert_eq!(std::fs::read(&committed).expect("read final"), b"audio");
        assert_eq!(guard.source().id, source.id);
    }
}
