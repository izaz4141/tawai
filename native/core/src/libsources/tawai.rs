use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, Weak};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use futures::StreamExt;
use tokio::io::AsyncWriteExt;

use crate::app_context::AppContext;
use crate::audio::scan::{LogSender, stream_log};
use crate::audio::tags::{AudioTag, derive_sort_name, parse_artists};
use crate::db::database::DatabasePool;
use crate::db::{library, library_source};
use crate::libsources::{
    DeleteOptions, EnumeratedTrack, ParsedTrack, ScanDiff, ScannedTrack, SourceScanPolicy, local,
};
use crate::signals::discovery::{JellyfinLibraryInfo, ServerTestResult};
use crate::signals::library::{
    LibrarySourceInfo, ListLibrarySourcesResponse, ListTracksResponse, TrackInfo,
};
use crate::tools::rename::{config_naming_pattern, dest_from_root};
use crate::utils::logger;
use nadeko_core::config::AppConfig;
use nadeko_core::master_key::KeyBytes;

// ── Remote connection ─────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct RemoteConn {
    pub http_base: String,
    pub api_key: String,
    /// The `?source_id=<id>` from the URL, once known.
    pub source_id: Option<String>,
}

/// Parse `tawai://host:port@api_key?source_id=<id>&scheme=http|https` URL.
/// `source_id` is optional; `scheme` is required.
pub fn parse_tawai_url(url: &str) -> Result<RemoteConn> {
    let without = url
        .strip_prefix("tawai://")
        .context("tawai URL must start with tawai://")?;
    let (authority, query) = match without.find('?') {
        Some(i) => (&without[..i], &without[i + 1..]),
        None => (without, ""),
    };
    let (hostport, api_key) = authority
        .split_once('@')
        .map(|(hp, key)| (hp, key.to_string()))
        .unwrap_or((authority, String::new()));
    let mut source_id: Option<String> = None;
    let mut scheme: Option<String> = None;
    for pair in query.split('&') {
        let mut kv = pair.splitn(2, '=');
        match (kv.next(), kv.next()) {
            (Some("source_id"), Some(id)) if !id.is_empty() => source_id = Some(id.to_string()),
            (Some("scheme"), Some(s)) if !s.is_empty() => {
                let s = s.to_ascii_lowercase();
                if s == "http" || s == "https" {
                    scheme = Some(s);
                }
            }
            _ => {}
        }
    }
    let scheme = scheme.context("tawai URL must contain ?scheme=http|https")?;
    Ok(RemoteConn {
        http_base: format!("{}://{}", scheme, hostport),
        api_key,
        source_id,
    })
}

/// Encrypt the API-key segment of a `tawai://` URL for storage. Non-tawai
/// URLs, missing keys, and `NDK:` keys pass through unchanged.
pub fn encrypt_url(url: &str, master_key: &KeyBytes) -> String {
    let Some(rest) = url.strip_prefix("tawai://") else {
        return url.to_string();
    };
    let (authority, query) = match rest.split_once('?') {
        Some((a, q)) => (a, format!("?{q}")),
        None => (rest, String::new()),
    };
    let Some((hostport, key)) = authority.split_once('@') else {
        return url.to_string();
    };
    if key.is_empty() || key.starts_with("NDK:") {
        return url.to_string();
    }
    let encrypted = master_key.encrypt(key).unwrap_or_else(|_| key.to_string());
    format!("tawai://{hostport}@{encrypted}{query}")
}

/// Decrypt the API key of a URL persisted with `encrypt_url`. Non-tawai URLs,
/// plaintext keys, and undecryptable keys pass through unchanged.
pub fn decrypt_url(url: &str, master_key: &KeyBytes) -> String {
    if !url.starts_with("tawai://") || !url.contains("@NDK:") {
        return url.to_string();
    }
    let Some(rest) = url.strip_prefix("tawai://") else {
        return url.to_string();
    };
    let (authority, query) = match rest.split_once('?') {
        Some((a, q)) => (a, format!("?{q}")),
        None => (rest, String::new()),
    };
    let Some((hostport, key)) = authority.split_once('@') else {
        return url.to_string();
    };
    let decrypted = master_key.decrypt(key).unwrap_or_else(|_| key.to_string());
    format!("tawai://{hostport}@{decrypted}{query}")
}

/// Check if a remote tawai server is reachable (cached per base URL).
async fn is_remote_reachable(client: &reqwest::Client, conn: &RemoteConn) -> bool {
    let now = Instant::now();
    {
        let cache = REACH_CACHE.lock().unwrap();
        if let Some(entry) = cache.get(&conn.http_base) {
            if entry.checked_at.elapsed() < REACH_TTL {
                return entry.reachable;
            }
        }
    }
    let url = format!("{}/api/tawai/system/status", conn.http_base);
    let reachable = client
        .get(&url)
        .header("X-API-Key", &conn.api_key)
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .map(|r| r.status().is_success())
        .unwrap_or(false);
    {
        let mut cache = REACH_CACHE.lock().unwrap();
        cache.insert(
            conn.http_base.clone(),
            ReachEntry {
                reachable,
                checked_at: now,
            },
        );
    }
    reachable
}

/// Reachability probe used by `SourceUrlResolver` for `tawai://` scheme URLs.
pub async fn url_reachable(client: &reqwest::Client, url: &str) -> bool {
    match parse_tawai_url(url) {
        Ok(conn) => is_remote_reachable(client, &conn).await,
        Err(_) => false,
    }
}

/// Probe each `tawai://` URL with one sources-list request (reachability +
/// key check); return the first server's libraries and per-URL results.
pub async fn test_remote_urls(
    client: &reqwest::Client,
    urls: &[String],
) -> (Vec<JellyfinLibraryInfo>, Vec<ServerTestResult>) {
    let mut libraries = Vec::new();
    let mut results = Vec::with_capacity(urls.len());
    for url in urls {
        let conn = match parse_tawai_url(url) {
            Ok(conn) => conn,
            Err(e) => {
                results.push(ServerTestResult {
                    url: url.clone(),
                    reachable: false,
                    track_count: 0,
                    error: Some(format!("invalid tawai URL: {e}")),
                });
                continue;
            }
        };
        match fetch_remote_libraries(client, &conn).await {
            Ok(list) => {
                if libraries.is_empty() {
                    libraries = list;
                }
                results.push(ServerTestResult {
                    url: url.clone(),
                    reachable: true,
                    track_count: 0,
                    error: None,
                });
            }
            Err(e) => results.push(ServerTestResult {
                url: url.clone(),
                reachable: false,
                track_count: 0,
                error: Some(e.to_string()),
            }),
        }
    }
    (libraries, results)
}

/// List the library sources accessible to the API key on the remote server.
pub async fn fetch_remote_libraries(
    client: &reqwest::Client,
    conn: &RemoteConn,
) -> Result<Vec<JellyfinLibraryInfo>> {
    let url = format!("{}/api/tawai/library/sources", conn.http_base);
    let resp = client
        .get(&url)
        .header("X-API-Key", &conn.api_key)
        .send()
        .await?;
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        anyhow::bail!("tawai list sources failed with status {}: {}", status, text);
    }
    let status = resp.status();
    let bytes = resp.bytes().await?;
    let data: ListLibrarySourcesResponse =
        crate::libsources::decode_json("tawai library sources list", status, &bytes)?;
    Ok(data
        .sources
        .into_iter()
        .map(|s| JellyfinLibraryInfo {
            id: s.id,
            name: s.name,
        })
        .collect())
}

/// Pick the first reachable tawai:// URL from the list.
pub async fn pick_remote(urls: &[String], client: &reqwest::Client) -> Option<RemoteConn> {
    for url in urls {
        if !url.starts_with("tawai://") {
            continue;
        }
        if let Ok(conn) = parse_tawai_url(url) {
            if is_remote_reachable(client, &conn).await {
                return Some(conn);
            }
        }
    }
    None
}

/// The first non-tawai:// URL in the list is the local backup root.
pub(crate) fn local_root(urls: &[String]) -> Option<&str> {
    urls.iter()
        .find(|u| !u.starts_with("tawai://"))
        .map(|s| s.as_str())
}

/// Upload an audio file to a remote tawai source, which imports and rescans
/// it so it appears in the remote library.
pub async fn upload_to_remote(
    client: &reqwest::Client,
    conn: &RemoteConn,
    file_bytes: Vec<u8>,
    filename: &str,
) -> Result<()> {
    let source_id = conn
        .source_id
        .as_deref()
        .context("tawai upload requires source_id in the remote URL")?;
    let url = format!("{}/api/tawai/library/tracks/import", conn.http_base);
    let part = reqwest::multipart::Part::bytes(file_bytes)
        .file_name(filename.to_string())
        .mime_str("application/octet-stream")?;
    let form = reqwest::multipart::Form::new()
        .text("source_id", source_id.to_string())
        .text("name", filename.to_string())
        .part("file", part);
    let resp = client
        .post(&url)
        .header("X-API-Key", &conn.api_key)
        .multipart(form)
        .send()
        .await?;
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        anyhow::bail!("tawai import failed with status {status}: {text}");
    }
    Ok(())
}

/// Import an audio file into an editable local source: tag it, move it into
/// the source root, rescan, and return the final path.
///
/// `context` is the live app context handle: the destination scheme is read
/// from the app config at the moment of the import, so an imported file lands
/// exactly where the next scan enumerates it.
pub async fn import_into_source(
    pool: &DatabasePool,
    source: &LibrarySourceInfo,
    file_bytes: &[u8],
    filename: &str,
    user_id: &str,
    role: &str,
    client: &reqwest::Client,
    master_key: &KeyBytes,
    context: Weak<AppContext>,
) -> Result<String> {
    if !source.rules.is_editable(&source.source_type) {
        anyhow::bail!(
            "cannot import into non-editable source: {}",
            source.source_type
        );
    }
    if !library_source::can_access_source(&source.owner_id, user_id, role, &source.access_rule) {
        anyhow::bail!("no access to library source '{}'", source.name);
    }

    let staged_name = Path::new(filename)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or("import.mp3");
    let staging_dir = tempfile::Builder::new()
        .prefix("tawai-import-")
        .tempdir_in(std::env::temp_dir())?;
    let temp_path = staging_dir.path().join(staged_name);
    tokio::fs::write(&temp_path, file_bytes).await?;

    let (tag, _, _, _) = match crate::audio::tags::read_audio_tags(&temp_path) {
        Ok(tag) => tag,
        Err(e) => {
            let _ = tokio::fs::remove_file(&temp_path).await;
            return Err(e);
        }
    };
    // The naming scheme is the live global config pattern, re-read at the
    // point of use: the import must land under the same layout the scan
    // enumerates. `None` would mean "flat, keep the original stem".
    let pattern = Some(config_naming_pattern(&context).await);

    let guard = match library_source::guard_source_mutation(pool, source, master_key).await {
        Ok(guard) => guard,
        Err(e) => {
            let _ = tokio::fs::remove_file(&temp_path).await;
            return Err(e.into());
        }
    };
    let current_source = guard.source().clone();
    let mutation = async {
        let current_role = crate::db::account::get_user_role(pool, user_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("User {user_id} not found"))?;
        if !library_source::can_access_source(
            &current_source.owner_id,
            user_id,
            &current_role,
            &current_source.access_rule,
        ) {
            anyhow::bail!("no access to library source '{}'", current_source.name);
        }
        if !current_source
            .rules
            .is_editable(&current_source.source_type)
        {
            anyhow::bail!(
                "cannot import into non-editable source: {}",
                current_source.source_type
            );
        }
        let root = local_root(&current_source.urls)
            .context("import source has no local directory root")?;
        let final_path = crate::tools::rename::move_file_into_source(
            &temp_path,
            root,
            pattern.as_deref(),
            &tag,
        )?;
        if let Err(e) = crate::audio::tags::write_audio_tags(
            &final_path,
            &tag,
            crate::audio::tags::TagWritePolicy::patch(),
        ) {
            logger::warn(&format!(
                "failed to write tags to imported file {}: {}",
                final_path.display(),
                e
            ));
        }
        Ok(final_path)
    }
    .await;
    drop(guard);
    let final_path = match mutation {
        Ok(path) => path,
        Err(e) => {
            let _ = tokio::fs::remove_file(&temp_path).await;
            return Err(e);
        }
    };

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
            "failed to scan source '{}' after import: {}",
            current_source.name, err
        ));
    }

    Ok(final_path.to_string_lossy().to_string())
}

// ── Remote track list fetch + cache ───────────────────────────────────

pub async fn fetch_remote_tracks(
    client: &reqwest::Client,
    conn: &RemoteConn,
) -> Result<Vec<TrackInfo>> {
    let source_id = conn.source_id.as_deref().context("source_id required")?;
    let url = format!(
        "{}/api/tawai/library/tracks/by-source/{}",
        conn.http_base, source_id
    );
    let resp = client
        .get(&url)
        .header("X-API-Key", &conn.api_key)
        .send()
        .await?;
    let status = resp.status();
    if !status.is_success() {
        anyhow::bail!("tawai list tracks failed with status {status}");
    }
    let declared_len = resp.content_length();
    let encoded = resp
        .headers()
        .get(reqwest::header::CONTENT_ENCODING)
        .is_some();
    let bytes = resp.bytes().await?;
    if !encoded {
        if let Some(expected) = declared_len {
            if expected as usize != bytes.len() {
                anyhow::bail!(
                    "tawai list tracks response truncated: declared {expected} bytes but received {} bytes",
                    bytes.len()
                );
            }
        }
    }
    let body: ListTracksResponse = serde_json::from_slice(&bytes).map_err(|e| {
        // Embed the serde detail (which names the offending field, e.g.
        // "missing field 'track_num'") plus a body preview so the cause
        // reaches the scan pipeline's log channel without extra local logging.
        let preview = bytes
            .iter()
            .take(300)
            .map(|&b| {
                (b.is_ascii_graphic() || b == b' ')
                    .then_some(b as char)
                    .unwrap_or('.')
            })
            .collect::<String>();
        anyhow::anyhow!(
            "tawai: error decoding response body ({status}, {} bytes): {e}; body preview: {preview}",
            bytes.len()
        )
    })?;
    Ok(body.tracks)
}

// ── Process-local cache────────────────────────────────────────────────

struct CacheEntry {
    tracks: Vec<TrackInfo>,
    fetched_at: Instant,
}

struct FailEntry {
    error: String,
    failed_at: Instant,
}

struct ReachEntry {
    reachable: bool,
    checked_at: Instant,
}

static REMOTE_CACHE: LazyLock<Mutex<HashMap<String, CacheEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Caches failed track-list fetches per connection for `CACHE_TTL`, so a
/// failing server is probed once per TTL rather than per file.
static REMOTE_FAIL_CACHE: LazyLock<Mutex<HashMap<String, FailEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static REACH_CACHE: LazyLock<Mutex<HashMap<String, ReachEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static SOURCE_DELETE_EPOCHS: LazyLock<Mutex<HashMap<String, u64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn source_delete_epoch(source_id: &str) -> u64 {
    SOURCE_DELETE_EPOCHS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(source_id)
        .copied()
        .unwrap_or(0)
}

fn bump_source_delete_epoch(source_id: &str) {
    let mut epochs = SOURCE_DELETE_EPOCHS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    *epochs.entry(source_id.to_string()).or_insert(0) += 1;
}

const CACHE_TTL: Duration = Duration::from_secs(60);

const REACH_TTL: Duration = Duration::from_secs(60);

const PEER_DELETE_TIMEOUT: Duration = Duration::from_secs(5);

fn remote_track_cache_key(conn: &RemoteConn) -> Option<String> {
    let source_id = conn.source_id.as_deref()?;
    Some(format!("{}|{}", conn.http_base, source_id))
}

/// Invalidate cached remote track lists for this connection (both the
/// successful list cache and the cached-failure list cache).
pub fn invalidate_remote_track_caches(conn: &RemoteConn) {
    let Some(key) = remote_track_cache_key(conn) else {
        return;
    };
    {
        let mut cache = REMOTE_CACHE.lock().unwrap();
        cache.remove(&key);
    }
    {
        let mut fails = REMOTE_FAIL_CACHE.lock().unwrap();
        fails.remove(&key);
    }
}

/// Max redownload attempts per track; download errors and hash mismatches
/// share this budget.
const MAX_DOWNLOAD_ATTEMPTS: u32 = 5;
/// Stream chunk retries, resuming from the written offset each pass.
const MAX_STREAM_RETRIES: u32 = 5;
/// Max bytes per `Range` request, small enough to finish within a flaky
/// connection's useful lifetime.
const STREAM_CHUNK_SIZE: u64 = 8 * 1024 * 1024;

pub async fn cached_remote_tracks(
    client: &reqwest::Client,
    conn: &RemoteConn,
) -> Result<Vec<TrackInfo>> {
    let key = format!(
        "{}|{}",
        conn.http_base,
        conn.source_id.as_deref().unwrap_or("")
    );
    {
        let cache = REMOTE_CACHE.lock().unwrap();
        if let Some(entry) = cache.get(&key) {
            if entry.fetched_at.elapsed() < CACHE_TTL {
                return Ok(entry.tracks.clone());
            }
        }
    }
    {
        let fails = REMOTE_FAIL_CACHE.lock().unwrap();
        if let Some(entry) = fails.get(&key) {
            if entry.failed_at.elapsed() < CACHE_TTL {
                return Err(anyhow::anyhow!(
                    "tawai remote track list (cached failure): {}",
                    entry.error
                ));
            }
        }
    }
    match fetch_remote_tracks(client, conn).await {
        Ok(tracks) => {
            let mut cache = REMOTE_CACHE.lock().unwrap();
            cache.insert(
                key,
                CacheEntry {
                    tracks: tracks.clone(),
                    fetched_at: Instant::now(),
                },
            );
            Ok(tracks)
        }
        Err(e) => {
            let mut fails = REMOTE_FAIL_CACHE.lock().unwrap();
            fails.insert(
                key,
                FailEntry {
                    error: e.to_string(),
                    failed_at: Instant::now(),
                },
            );
            Err(e)
        }
    }
}

// ── AudioTag synthesis from remote metadata────────────────────────────

fn remote_track_to_tag(rt: &TrackInfo) -> AudioTag {
    let artist = if rt.artists_string.is_empty() {
        "Unknown Artist".to_string()
    } else {
        rt.artists_string.clone()
    };
    let mut tag = AudioTag {
        title: rt.title.clone(),
        artist: artist.clone(),
        artists: parse_artists(&artist),
        album: rt.album_title.clone(),
        album_artist: artist.clone(),
        album_artists: parse_artists(&artist),
        genres: rt.genres.clone(),
        release_date: rt.release_date.clone(),
        track_number: rt.track_num.unwrap_or(0),
        disc_number: rt.disc_num.unwrap_or(1),
        mbid_recording: rt.mbid_recording.clone(),
        mbid_track: rt.mbid_track.clone(),
        mbid_artist: rt.artist_mbid.clone(),
        mbid_release: rt.release_mbid.clone(),
        isrc: rt.isrc.clone(),
        comment: rt.comment.clone(),
        copyright: rt.copyright.clone(),
        encoder: rt.encoder.clone(),
        script: rt.script.clone(),
        lyrics: rt.lyrics.clone(),
        track_gain: rt.track_gain,
        track_peak: rt.track_peak,
        acoust_id_fingerprint: rt.acoust_id_fingerprint.clone(),
        acoust_id: rt.acoust_id.clone(),
        ..Default::default()
    };
    tag.artist_sort = derive_sort_name(&tag.artist);
    tag.album_artist_sort = derive_sort_name(&tag.album_artist);
    tag
}

/// Deterministic local backup path for a remote track.
fn dest_for(local_root: &str, naming_pattern: &str, rt: &TrackInfo) -> PathBuf {
    let tag = remote_track_to_tag(rt);
    let ext = ext_from_path(&rt.file_path);
    let fallback = format!("{} - {}", rt.artists_string, rt.title);
    dest_from_root(local_root, naming_pattern, &tag, ext, &fallback)
}

fn ext_from_path(path: &str) -> &str {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("mp3")
}

/// Build a `ParsedTrack` from remote metadata, skipping a full local rescan.
/// Only call after the file's SHA-256 matches the remote `file_hash`.
fn tawai_track_to_parsed(rt: &TrackInfo, dest: &Path, file_hash: &str) -> ParsedTrack {
    let mut tag = remote_track_to_tag(rt);
    // Best-effort: keep the embedded cover art so album art still populates,
    // without paying for fingerprinting or loudness measurement.
    if let Ok((local_tag, _, _, _)) = crate::audio::tags::read_audio_tags(dest) {
        if local_tag.cover.is_some() {
            tag.cover = local_tag.cover;
        }
    }
    let file_size = std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
    ParsedTrack {
        tag,
        file_path: dest.to_string_lossy().to_string(),
        file_hash: Some(file_hash.to_string()),
        duration_secs: rt.duration_secs.unwrap_or(0.0),
        sample_rate: rt.sample_rate.map(|s| s as u32),
        bitrate: rt.bitrate.map(|b| b as u32),
        file_size,
    }
}

// ── Download a single track from remote ───────────────────────────────

static STAGED_DOWNLOAD_COUNTER: AtomicU64 = AtomicU64::new(0);

struct StagedDownload {
    path: PathBuf,
    committed: bool,
}

impl StagedDownload {
    fn new(dest: &Path) -> Self {
        let sequence = STAGED_DOWNLOAD_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = dest.with_file_name(format!(
            ".tawai-{}-{}.tawai-part",
            std::process::id(),
            sequence
        ));
        let _ = std::fs::remove_file(&path);
        Self {
            path,
            committed: false,
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn mark_committed(&mut self) {
        self.committed = true;
    }
}

impl Drop for StagedDownload {
    fn drop(&mut self) {
        if !self.committed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

enum CommitStagedOutcome {
    Committed(Option<library_source::SourceMutationGuard>),
    ReadOnly,
}

impl std::fmt::Debug for CommitStagedOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Committed(guard) => f.debug_tuple("Committed").field(&guard.is_some()).finish(),
            Self::ReadOnly => f.write_str("ReadOnly"),
        }
    }
}

async fn commit_staged_download(
    policy: Option<&SourceScanPolicy<'_>>,
    staged: &mut StagedDownload,
    dest: &Path,
    expected_delete_epoch: Option<u64>,
) -> Result<CommitStagedOutcome> {
    if let Some(policy) = policy {
        match library_source::guard_source_mutation(policy.pool, policy.source, policy.master_key)
            .await
        {
            Ok(guard) => {
                if let Some(expected) = expected_delete_epoch
                    && source_delete_epoch(&policy.source.id) != expected
                {
                    anyhow::bail!(
                        "tawai source '{}' changed during download; discarding staged file",
                        policy.source.name
                    );
                }
                tokio::fs::rename(staged.path(), dest).await?;
                staged.mark_committed();
                Ok(CommitStagedOutcome::Committed(Some(guard)))
            }
            Err(e) if crate::error::is_read_only(&e) => Ok(CommitStagedOutcome::ReadOnly),
            Err(e) => Err(e.into()),
        }
    } else {
        tokio::fs::rename(staged.path(), dest).await?;
        staged.mark_committed();
        Ok(CommitStagedOutcome::Committed(None))
    }
}

async fn scan_local_backup(
    dest: &Path,
    read_only: bool,
    policy: Option<&SourceScanPolicy<'_>>,
) -> Result<ScannedTrack> {
    if read_only {
        return local::scan_file(dest, true).map(ScannedTrack::unguarded);
    }
    if let Some(policy) = policy {
        match library_source::guard_source_mutation(policy.pool, policy.source, policy.master_key)
            .await
        {
            Ok(guard) => {
                return local::scan_file(dest, false)
                    .map(|track| ScannedTrack::guarded(track, guard));
            }
            Err(e) if crate::error::is_read_only(&e) => {
                return local::scan_file(dest, true).map(ScannedTrack::unguarded);
            }
            Err(e) => return Err(e.into()),
        }
    }
    local::scan_file(dest, false).map(ScannedTrack::unguarded)
}

async fn scan_after_read_only_refusal(dest: &Path) -> Result<ScannedTrack> {
    if dest.is_file() {
        local::scan_file(dest, true).map(ScannedTrack::unguarded)
    } else {
        anyhow::bail!(
            "tawai read-only scan has no local backup at {}",
            dest.display()
        )
    }
}

/// Download `rt` into `dest` in byte-range chunks, retrying each chunk up to
/// `MAX_STREAM_RETRIES` and resuming the partial file. Restarts from byte 0
/// only on 416 or a mid-file 200 ignoring Range.
async fn download_track(
    client: &reqwest::Client,
    conn: &RemoteConn,
    rt: &TrackInfo,
    dest: &Path,
    log_tx: &Option<LogSender>,
) -> Result<()> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let stream_url = format!("{}/api/tawai/playback/stream/{}", conn.http_base, rt.id);
    let mut expected: Option<u64> = None;
    let mut last_err: Option<anyhow::Error> = None;
    loop {
        let offset = dest.metadata().map(|m| m.len()).unwrap_or(0);
        if let Some(len) = expected {
            if len > 0 && offset >= len {
                return Ok(());
            }
        }
        let mut attempts = 0u32;
        loop {
            if attempts >= MAX_STREAM_RETRIES {
                return Err(last_err.unwrap_or_else(|| {
                    anyhow::anyhow!("download failed for {} '{}'", rt.id, rt.title)
                }));
            }
            attempts += 1;
            match download_chunk(client, conn, rt, dest, &stream_url, offset).await {
                Ok(ChunkOutcome::Done) => return Ok(()),
                Ok(ChunkOutcome::Advanced(total)) => {
                    expected = total;
                    break;
                }
                Ok(ChunkOutcome::Restart) => {
                    expected = None;
                    break;
                }
                Err(e) => {
                    last_err = Some(e);
                    stream_log(
                        log_tx,
                        "WARN",
                        format!(
                            "tawai download pass {attempts}/{} failed for {} '{}' at offset {}, resuming",
                            MAX_STREAM_RETRIES, rt.id, rt.title, offset
                        ),
                    );
                }
            }
        }
    }
}

/// Outcome of a single `download_chunk` request.
enum ChunkOutcome {
    /// The whole file was written in this request (Range ignored from byte 0).
    Done,
    /// This chunk was written; the payload carries the remote total discovered
    /// from Content-Range/Content-Length (None if unknown).
    Advanced(Option<u64>),
    /// The server refused to resume (416, or a plain 200 against a mid-file
    /// range); the destination was purged and the caller restarts from byte 0.
    Restart,
}

/// Fetch one bounded byte-range chunk: `206` writes up to `STREAM_CHUNK_SIZE`
/// bytes; a byte-0 `200` writes the whole body; `416` or a mid-file `200`
/// purges `dest`.
async fn download_chunk(
    client: &reqwest::Client,
    conn: &RemoteConn,
    rt: &TrackInfo,
    dest: &Path,
    stream_url: &str,
    offset: u64,
) -> Result<ChunkOutcome> {
    let resp = client
        .get(stream_url)
        .header("X-API-Key", &conn.api_key)
        // Ask for raw bytes: the backup must be byte-identical for the stored
        // file_hash to match, and negotiated compression (gzip/br) can fail
        // mid-stream with a bare body-decode error that otherwise surfaces as
        // an opaque "error decoding response body".
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
        .header(
            reqwest::header::RANGE,
            format!(
                "bytes={}-{}",
                offset,
                offset.saturating_add(STREAM_CHUNK_SIZE - 1)
            ),
        )
        .send()
        .await?;
    let status = resp.status();

    // Remote total: prefer the total from Content-Range (`bytes a-b/total`),
    // else this response's Content-Length.
    let content_range = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let total_from_range = content_range
        .as_deref()
        .and_then(|cr| cr.rsplit('/').next())
        .and_then(|t| t.parse::<u64>().ok());
    let declared_len = resp.content_length();
    let expected_total: Option<u64> = total_from_range.or(declared_len);

    match status {
        s if s == reqwest::StatusCode::RANGE_NOT_SATISFIABLE => {
            let _ = std::fs::remove_file(dest);
            return Ok(ChunkOutcome::Restart);
        }
        // A plain 200 answering a Range request means the server ignored it:
        // from byte 0 we accept the whole body in one pass; past byte 0 the
        // on-disk copy cannot be continued, so restart from scratch.
        s if s == reqwest::StatusCode::OK && offset > 0 => {
            let _ = std::fs::remove_file(dest);
            return Ok(ChunkOutcome::Restart);
        }
        s if !s.is_success() => {
            anyhow::bail!(
                "tawai stream download failed for {} ({}): {}",
                rt.id,
                rt.title,
                s
            );
        }
        _ => {}
    }
    let full_body = status == reqwest::StatusCode::OK;

    let content_encoding = resp
        .headers()
        .get(reqwest::header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    // Bytes this request is expected to deliver.
    let want: Option<u64> = if full_body {
        expected_total
    } else {
        Some(match expected_total {
            Some(total) => (total - offset).min(STREAM_CHUNK_SIZE),
            None => STREAM_CHUNK_SIZE,
        })
    };

    let mut file = if offset > 0 && !full_body {
        tokio::fs::OpenOptions::new()
            .append(true)
            .open(dest)
            .await?
    } else {
        tokio::fs::File::create(dest).await?
    };
    let mut written: u64 = 0;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| {
            anyhow::anyhow!(
                "download stream failed for {} '{}' at offset {} after {} bytes (content-range: {}, content-encoding: {}, url: {}): {e}",
                rt.id,
                rt.title,
                offset,
                written,
                content_range.as_deref().unwrap_or("none"),
                if content_encoding.is_empty() {
                    "none".to_string()
                } else {
                    content_encoding.clone()
                },
                stream_url
            )
        })?;
        let take = match want {
            Some(w) => (w - written).min(chunk.len() as u64),
            None => chunk.len() as u64,
        };
        if take > 0 {
            file.write_all(&chunk[..take as usize]).await?;
            written += take;
        }
        if let Some(w) = want {
            if written >= w {
                // This request delivered everything expected; drop any excess.
                break;
            }
        }
    }
    file.flush().await?;

    if let Some(w) = want {
        if written < w {
            // The connection dropped before this chunk's bytes were delivered
            // (this is what hyper reports as "error decoding response body").
            // Leave the partial in place so the next pass resumes the chunk.
            anyhow::bail!(
                "download stream truncated for {} '{}': got {} of {} bytes for chunk at {} (content-range: {}, url: {})",
                rt.id,
                rt.title,
                written,
                w,
                offset,
                content_range.as_deref().unwrap_or("none"),
                stream_url
            );
        }
    }
    if full_body {
        return Ok(ChunkOutcome::Done);
    }
    Ok(ChunkOutcome::Advanced(expected_total))
}

/// Resolve the remote connection + track backing either a federated track id
/// or a local backup file path.
///
/// The link is the track row's federated id, not its path: an existing backup
/// keeps its identity when the naming pattern changes. When resolving by
/// `local_path`, the local DB row must exist (path -> federated id).
pub(crate) async fn resolve_remote_track(
    pool: Option<&DatabasePool>,
    client: &reqwest::Client,
    urls: &[String],
    track_id: Option<&str>,
    local_path: Option<&str>,
) -> Result<(RemoteConn, TrackInfo)> {
    let track_id = match (track_id, local_path) {
        (Some(id), None) => id.to_string(),
        (None, Some(path)) => {
            let pool = pool.context("pool required when resolving by local_path")?;
            library::track_id_by_file_path(pool, path)
                .await?
                .context("no track row for local backup path")?
        }
        (Some(_), Some(_)) => anyhow::bail!("specify either track_id or local_path, not both"),
        (None, None) => anyhow::bail!("either track_id or local_path required"),
    };

    let conn = pick_remote(urls, client)
        .await
        .context("remote tawai unreachable")?;
    let tracks = cached_remote_tracks(client, &conn)
        .await
        .context("tawai remote track list failed")?;
    let rt = tracks
        .into_iter()
        .find(|rt| rt.id == track_id)
        .context("remote track not found for tracked id")?;
    Ok((conn, rt))
}

/// Pure id-based scan diff for tawai. `own_rows` are this source's
/// `(track id, file path)` rows; `foreign_ids` are ids owned by other local
/// sources. Split out so the matching rules stay unit-testable.
fn detect_id_difference(
    entries: &[EnumeratedTrack],
    own_rows: &[(String, String)],
    foreign_ids: &HashSet<String>,
) -> ScanDiff {
    let mut own_by_id: HashMap<&str, &str> = own_rows
        .iter()
        .map(|(id, path)| (id.as_str(), path.as_str()))
        .collect();
    let mut diff = ScanDiff::default();

    for entry in entries {
        let Some(id) = entry.id.as_deref() else {
            continue;
        };
        match own_by_id.remove(id) {
            // Matched by id: keep the row and its current on-disk path, even if
            // the naming pattern would compute a different destination today.
            Some(stored_path) => {
                if !Path::new(stored_path).is_file() {
                    diff.to_scan.push(entry.path.clone());
                    diff.replace_ids.insert(id.to_string());
                }
            }
            None if foreign_ids.contains(id) => {
                diff.conflicts.push((id.to_string(), entry.path.clone()));
            }
            None => diff.to_scan.push(entry.path.clone()),
        }
    }

    // Anything left is a row this source owns whose remote track is gone.
    // Drop it by id, not by path: a path is not unique (two tracks can compute
    // the same destination, and another source may own the same file), so the
    // id is the only unambiguous key. It is deleted before the inserts, so a
    // fresh row that reuses a stale path is never caught by this cleanup.
    for (id, _) in own_by_id {
        diff.to_delete_ids.insert(id.to_string());
    }
    diff
}

// ── Parser struct──────────────────────────────────────────────────────

pub struct TawaiParser {
    pub client: reqwest::Client,
    /// Handle to the live app context. The naming pattern is read from the
    /// config at every use; the parser never holds the context strongly.
    pub context: Weak<AppContext>,
}

impl TawaiParser {
    pub fn new(client: reqwest::Client, context: Weak<AppContext>) -> Self {
        Self { client, context }
    }

    /// Enumerate the source's tracks: the deterministic local destination path
    /// plus the remote track id, falling back to a local backup walk (no ids)
    /// when the remote is unreachable.
    pub async fn enumerate_tracks(
        &self,
        _url: &str,
        urls: &[String],
    ) -> Result<Vec<EnumeratedTrack>> {
        if let Some(conn) = pick_remote(urls, &self.client).await {
            let root = local_root(urls).unwrap_or("/tmp");
            // Resolved fresh on every call: the pattern is live at every scan
            // phase by design.
            let pattern = config_naming_pattern(&self.context).await;
            let tracks = cached_remote_tracks(&self.client, &conn)
                .await
                .context("tawai remote track list failed for remote source")?;
            return Ok(tracks
                .iter()
                .map(|rt| {
                    EnumeratedTrack::with_id(
                        rt.id.clone(),
                        dest_for(root, &pattern, rt).to_string_lossy().to_string(),
                    )
                })
                .collect());
        }
        // Offline fallback: enumerate the local backup dir (path-only, no ids).
        if let Some(root) = local_root(urls) {
            return Ok(local::enumerate_paths(root)?
                .into_iter()
                .map(EnumeratedTrack::path_only)
                .collect());
        }
        Ok(vec![])
    }

    /// Scan delta for tawai backups.
    ///
    /// Online, the remote track id is the identity: a row whose id is still in
    /// the remote list is kept wherever it already sits on disk (no file moves
    /// on naming-pattern drift), a row whose backup vanished is re-provisioned
    /// under the same id, and ids owned by another local source are reported as
    /// conflicts. Stale rows are reported by id in both modes, so removing one
    /// can never touch another source's row that happens to share the path.
    ///
    /// Offline (no entry has an id), the enumeration walked the backup
    /// directory, so its paths are real on-disk paths rather than
    /// pattern-derived ones: the comparison stays path-based by necessity, but
    /// the deletions are still keyed by id.
    pub async fn detect_difference(
        &self,
        entries: &[EnumeratedTrack],
        own_rows: &[(String, String)],
        foreign_ids: &HashSet<String>,
    ) -> Result<ScanDiff> {
        if entries.iter().any(|entry| entry.id.is_some()) {
            return Ok(detect_id_difference(entries, own_rows, foreign_ids));
        }

        // Offline/unreachable: enumerate the local backup dir for presence checks,
        // but do not add untracked files. Delete tracked rows if their files are
        // missing from disk.
        let enumerated: HashSet<String> = entries.iter().map(|e| e.path.clone()).collect();
        let mut diff = ScanDiff::default();
        for (id, path) in own_rows {
            if !enumerated.contains(path.as_str()) || !Path::new(path).is_file() {
                diff.to_delete_ids.insert(id.clone());
            }
        }
        Ok(diff)
    }

    /// Bulk scan paths. Path-only helper: it resolves no remote track, so each
    /// path must already hold a local backup (the scan pipeline supplies ids
    /// through `scan_file` instead).
    pub async fn scan_paths(
        &self,
        _url: &str,
        urls: &[String],
        paths: &[String],
        read_only: bool,
    ) -> Result<Vec<ParsedTrack>> {
        let mut tracks = Vec::new();
        for p in paths {
            match self
                .scan_file(_url, urls, p, None, read_only, None, &None)
                .await
            {
                Ok(t) => tracks.push(t.track),
                Err(e) => logger::warn(&format!("tawai scan_paths skip {}: {}", p, e)),
            }
        }
        Ok(tracks)
    }

    /// Scan one file: import remote metadata when the local SHA-256 matches
    /// the remote `file_hash`, else (re)download and rescan. Falls back to a
    /// local scan when the remote is unreachable or the hash never matches.
    ///
    /// `track_id` is the federated id from the scan's enumeration and is the
    /// only way a remote track is resolved: the expected path is never
    /// re-derived from the naming pattern, so pattern drift cannot change which
    /// remote track a file maps to. `None` means an offline enumeration (or a
    /// path-only caller): there is no remote identity to resolve, so the
    /// existing backup is scanned locally.
    pub async fn scan_file(
        &self,
        _url: &str,
        urls: &[String],
        file_path: &str,
        track_id: Option<&str>,
        read_only: bool,
        policy: Option<&SourceScanPolicy<'_>>,
        log_tx: &Option<LogSender>,
    ) -> Result<ScannedTrack> {
        let dest = Path::new(file_path);
        let expected_delete_epoch = policy.map(|p| source_delete_epoch(&p.source.id));
        if read_only {
            if !dest.is_file() {
                anyhow::bail!("tawai read-only scan has no local backup at {file_path}");
            }
            return local::scan_file(dest, true).map(ScannedTrack::unguarded);
        }
        let resolved = match track_id {
            Some(id) => resolve_remote_track(None, &self.client, urls, Some(id), None).await,
            None if dest.is_file() => return scan_local_backup(dest, read_only, policy).await,
            None => anyhow::bail!("tawai scan_file: no track id and no backup at {file_path}"),
        };
        match resolved {
            Ok((conn, rt)) => {
                let Some(remote_hash) = rt.file_hash.as_deref() else {
                    // No remote hash to verify against: download a missing file
                    // once, then fully rescan it.
                    if !dest.is_file() {
                        let mut staged = StagedDownload::new(dest);
                        download_track(&self.client, &conn, &rt, staged.path(), log_tx).await?;
                        let guard = match commit_staged_download(
                            policy,
                            &mut staged,
                            dest,
                            expected_delete_epoch,
                        )
                        .await?
                        {
                            CommitStagedOutcome::Committed(guard) => guard,
                            CommitStagedOutcome::ReadOnly => {
                                return scan_after_read_only_refusal(dest).await;
                            }
                        };
                        let track = local::scan_file(dest, false)?;
                        return Ok(match guard {
                            Some(guard) => ScannedTrack::guarded(track, guard),
                            None => ScannedTrack::unguarded(track),
                        });
                    }
                    return scan_local_backup(dest, read_only, policy).await;
                };

                // This loop's budget covers hash-validation redownloads only:
                // stream failures are retried (and resumed) inside
                // `download_track`, so an error here means the download fully
                // failed and is surfaced immediately.
                let mut attempts = 0u32;
                let mut last_local_hash: Option<String> = None;
                loop {
                    if dest.is_file() {
                        if let Ok(local_hash) = local::hash_file(dest) {
                            last_local_hash = Some(local_hash.clone());
                            if local_hash.eq_ignore_ascii_case(remote_hash) {
                                return Ok(ScannedTrack::unguarded(tawai_track_to_parsed(
                                    &rt,
                                    dest,
                                    &local_hash,
                                )));
                            }
                        }
                    }
                    if attempts >= MAX_DOWNLOAD_ATTEMPTS {
                        break;
                    }
                    attempts += 1;
                    let mut staged = StagedDownload::new(dest);
                    download_track(&self.client, &conn, &rt, staged.path(), log_tx).await?;
                    let staged_hash = local::hash_file(staged.path())?;
                    last_local_hash = Some(staged_hash.clone());
                    if !staged_hash.eq_ignore_ascii_case(remote_hash) {
                        continue;
                    }
                    match commit_staged_download(policy, &mut staged, dest, expected_delete_epoch)
                        .await?
                    {
                        CommitStagedOutcome::Committed(guard) => {
                            let track = tawai_track_to_parsed(&rt, dest, &staged_hash);
                            return Ok(match guard {
                                Some(guard) => ScannedTrack::guarded(track, guard),
                                None => ScannedTrack::unguarded(track),
                            });
                        }
                        CommitStagedOutcome::ReadOnly => {
                            return scan_after_read_only_refusal(dest).await;
                        }
                    }
                }
                stream_log(
                    log_tx,
                    "WARN",
                    format!(
                        "tawai hash still mismatched after {} attempts, keeping local copy: {}\n  local : {}\n  remote: {}",
                        MAX_DOWNLOAD_ATTEMPTS,
                        dest.display(),
                        last_local_hash.as_deref().unwrap_or("unknown"),
                        remote_hash,
                    ),
                );
                scan_local_backup(dest, read_only, policy).await
            }
            // Remote unreachable: still scan an existing local backup (offline
            // mode); a missing file is a genuine error.
            Err(e) => {
                if dest.is_file() {
                    scan_local_backup(dest, read_only, policy).await
                } else {
                    Err(e)
                }
            }
        }
    }

    /// Resolve stream URL: local file if present, else remote stream.
    pub async fn resolve_stream_url(
        &self,
        pool: &DatabasePool,
        file_path: &str,
        _url: &str,
        urls: &[String],
        client: &reqwest::Client,
        _cfg: Option<&AppConfig>,
    ) -> Result<(String, Vec<(String, String)>)> {
        let dest = Path::new(file_path);
        if dest.is_file() {
            return Ok((file_path.to_string(), vec![]));
        }
        // Fallback: remote stream
        let (conn, rt) =
            resolve_remote_track(Some(pool), client, urls, None, Some(file_path)).await?;
        let stream_url = format!("{}/api/tawai/playback/stream/{}", conn.http_base, rt.id);
        Ok((stream_url, vec![("X-API-Key".into(), conn.api_key)]))
    }
}

fn configured_tawai_delete_peers(
    urls: &[String],
    expected_source_id: &str,
) -> Result<Vec<RemoteConn>> {
    let mut peers = Vec::new();
    let mut seen = HashSet::new();
    for (index, url) in urls.iter().enumerate() {
        if !url.starts_with("tawai://") {
            continue;
        }
        let conn = parse_tawai_url(url)
            .with_context(|| format!("invalid tawai peer URL at index {index}"))?;
        let source_id = conn
            .source_id
            .as_deref()
            .context("tawai peer URL is missing source_id")?;
        if source_id != expected_source_id {
            anyhow::bail!(
                "tawai peer URL belongs to source '{}' but delete targets source '{}'",
                source_id,
                expected_source_id
            );
        }
        if seen.insert((conn.http_base.clone(), source_id.to_string())) {
            peers.push(conn);
        }
    }
    if peers.is_empty() {
        anyhow::bail!("tawai delete requires at least one tawai:// peer");
    }
    Ok(peers)
}

async fn fetch_peer_track(
    client: &reqwest::Client,
    peer: &RemoteConn,
    track_id: &str,
) -> Result<Option<TrackInfo>> {
    let tracks = tokio::time::timeout(PEER_DELETE_TIMEOUT, fetch_remote_tracks(client, peer))
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "timed out listing tracks from tawai peer {}",
                peer.http_base
            )
        })?
        .with_context(|| format!("failed to list tracks from tawai peer {}", peer.http_base))?;
    Ok(tracks.into_iter().find(|track| track.id == track_id))
}

fn delete_error_code(body: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|body| {
            body.get("code")
                .and_then(|code| code.as_str())
                .map(str::to_string)
        })
}

#[derive(Debug)]
struct PeerDeleteFailure {
    outcome_unknown: bool,
    cause: anyhow::Error,
}

impl PeerDeleteFailure {
    fn known(cause: anyhow::Error) -> Self {
        Self {
            outcome_unknown: false,
            cause,
        }
    }

    fn unknown(cause: anyhow::Error) -> Self {
        Self {
            outcome_unknown: true,
            cause,
        }
    }
}

impl std::fmt::Display for PeerDeleteFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.cause)
    }
}

impl std::error::Error for PeerDeleteFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.cause.as_ref())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PeerDeleteOutcome {
    Deleted,
    AlreadyAbsent,
}

async fn delete_track_from_peer(
    client: &reqwest::Client,
    peer: &RemoteConn,
    track_id: &str,
    listed_track: &TrackInfo,
) -> Result<PeerDeleteOutcome> {
    let source_id = peer
        .source_id
        .as_deref()
        .context("tawai remote delete requires source_id in remote URL")?;
    let delete_url = format!("{}/api/tawai/library/tracks/{}", peer.http_base, track_id);
    let mut query = vec![
        ("source_id", source_id.to_string()),
        ("propagate", "false".to_string()),
    ];
    if !listed_track.added_at.is_empty() {
        query.push(("expected_added_at", listed_track.added_at.clone()));
        query.push(("expected_file_path", listed_track.file_path.clone()));
        query.push((
            "expected_file_hash",
            listed_track.file_hash.clone().unwrap_or_default(),
        ));
    }
    let request = client
        .delete(&delete_url)
        .query(&query)
        .header("X-API-Key", &peer.api_key);
    let exchange = tokio::time::timeout(PEER_DELETE_TIMEOUT, async {
        let resp = request.send().await?;
        let status = resp.status();
        let text = resp.text().await?;
        Ok::<_, reqwest::Error>((status, text))
    })
    .await;
    let (status, text) = match exchange {
        Ok(Ok(response)) => response,
        Ok(Err(e)) => {
            return Err(
                PeerDeleteFailure::unknown(anyhow::Error::from(e).context(format!(
                    "tawai remote delete request failed for {} on {}",
                    track_id, peer.http_base
                )))
                .into(),
            );
        }
        Err(_) => {
            return Err(PeerDeleteFailure::unknown(anyhow::anyhow!(
                "tawai remote delete request timed out for {} on {}",
                track_id,
                peer.http_base
            ))
            .into());
        }
    };
    if status.is_success() {
        return Ok(PeerDeleteOutcome::Deleted);
    }
    if status == reqwest::StatusCode::NOT_FOUND {
        if delete_error_code(&text).as_deref() == Some(crate::error::CODE_TRACK_NOT_FOUND) {
            let still_listed = fetch_peer_track(client, peer, track_id)
                .await
                .map_err(|e| anyhow::Error::new(PeerDeleteFailure::unknown(e)))?;
            if still_listed.is_some() {
                return Err(PeerDeleteFailure::known(anyhow::anyhow!(
                    "tawai peer {} reported track_not_found for {} but still lists it",
                    peer.http_base,
                    track_id
                ))
                .into());
            }
            return Ok(PeerDeleteOutcome::AlreadyAbsent);
        }
        return Err(PeerDeleteFailure::known(anyhow::anyhow!(
            "tawai remote delete for {} on {} returned an untyped 404: {}",
            track_id,
            peer.http_base,
            text
        ))
        .into());
    }
    if delete_error_code(&text).as_deref() == Some(crate::error::CODE_PARTIAL_DELETION) {
        return Err(PeerDeleteFailure::unknown(anyhow::anyhow!(
            "tawai remote delete for {} on {} reported partial deletion: {} {}",
            track_id,
            peer.http_base,
            status,
            text
        ))
        .into());
    }
    Err(PeerDeleteFailure::known(anyhow::anyhow!(
        "tawai remote delete failed for {} on {}: {} {}",
        track_id,
        peer.http_base,
        status,
        text
    ))
    .into())
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PropagateRemoteDeleteSummary {
    deleted_peers: usize,
    absent_peers: usize,
}

impl PropagateRemoteDeleteSummary {
    pub fn deleted_peers(&self) -> usize {
        self.deleted_peers
    }

    pub fn absent_peers(&self) -> usize {
        self.absent_peers
    }
}

#[derive(Debug)]
pub struct PropagateRemoteDeleteError {
    completed_deleted: usize,
    completed_absent: usize,
    outcome_unknown: bool,
    cause: anyhow::Error,
}

impl PropagateRemoteDeleteError {
    pub fn remote_deleted(&self) -> bool {
        self.completed_deleted > 0
    }

    pub fn completed_peers(&self) -> usize {
        self.completed_deleted + self.completed_absent
    }

    pub fn completed_deleted(&self) -> usize {
        self.completed_deleted
    }

    pub fn completed_absent(&self) -> usize {
        self.completed_absent
    }

    pub fn outcome_unknown(&self) -> bool {
        self.outcome_unknown
    }
}

impl std::fmt::Display for PropagateRemoteDeleteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.cause)
    }
}

impl std::error::Error for PropagateRemoteDeleteError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.cause.as_ref())
    }
}

impl TawaiParser {
    /// Propagate a track deletion to every configured peer that still lists it.
    pub async fn propagate_remote_delete(
        &self,
        track_id: Option<&str>,
        source_id: Option<&str>,
        urls: &[String],
    ) -> Result<PropagateRemoteDeleteSummary> {
        let track_id = track_id.context("tawai remote delete requires track id")?;
        let expected_source_id = source_id.context("tawai remote delete requires source id")?;
        let peers = configured_tawai_delete_peers(urls, expected_source_id)?;
        let mut holders = Vec::new();
        let mut preflight_absent = 0usize;
        for peer in &peers {
            match fetch_peer_track(&self.client, peer, track_id).await? {
                Some(track) => holders.push((peer, track)),
                None => preflight_absent += 1,
            }
        }
        let mut completed_deleted = 0usize;
        let mut completed_absent = 0usize;
        let mut failure = None;
        let mut outcome_unknown = false;
        for (peer, listed_track) in holders {
            match delete_track_from_peer(&self.client, peer, track_id, &listed_track).await {
                Ok(PeerDeleteOutcome::Deleted) => {
                    completed_deleted += 1;
                    invalidate_remote_track_caches(peer);
                }
                Ok(PeerDeleteOutcome::AlreadyAbsent) => {
                    completed_absent += 1;
                    invalidate_remote_track_caches(peer);
                }
                Err(e) => {
                    outcome_unknown = e
                        .downcast_ref::<PeerDeleteFailure>()
                        .is_some_and(|failure| failure.outcome_unknown);
                    failure = Some(e);
                    break;
                }
            }
        }
        for peer in &peers {
            invalidate_remote_track_caches(peer);
        }
        if let Some(cause) = failure {
            if completed_deleted > 0 || completed_absent > 0 || outcome_unknown {
                return Err(PropagateRemoteDeleteError {
                    completed_deleted,
                    completed_absent,
                    outcome_unknown,
                    cause,
                }
                .into());
            }
            return Err(cause);
        }
        Ok(PropagateRemoteDeleteSummary {
            deleted_peers: completed_deleted,
            absent_peers: preflight_absent + completed_absent,
        })
    }

    /// Delete the local backup and optionally forward the delete to peers.
    pub async fn delete(
        &self,
        _pool: &DatabasePool,
        track_id: Option<&str>,
        source_id: Option<&str>,
        file_path: &str,
        _url: &str,
        urls: &[String],
        options: DeleteOptions,
    ) -> Result<()> {
        if options.propagate_remote {
            self.propagate_remote_delete(track_id, source_id, urls)
                .await?;
        }

        if !options.delete_local_file {
            return Ok(());
        }

        let result = match std::fs::remove_file(file_path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        };
        if result.is_ok()
            && let Some(source_id) = source_id
        {
            bump_source_delete_epoch(source_id);
        }
        result
    }
}

/// Forward a local tag write to the remote source so the remote copy stays in
/// sync. The caller supplies the authorized Tawai source and catalog track id.
pub async fn mirror_tag_write(
    source: &LibrarySourceInfo,
    track_id: &str,
    tag: &AudioTag,
    clear_cover: bool,
    client: &reqwest::Client,
) -> Result<()> {
    if source.source_type != "tawai" {
        return Ok(());
    }
    let (conn, rt) = resolve_remote_track(None, client, &source.urls, Some(track_id), None).await?;
    let body = serde_json::json!({
        "path": rt.file_path,
        "title": tag.title,
        "artist": tag.artist,
        "artists": tag.artists,
        "album": tag.album,
        "album_artist": tag.album_artist,
        "album_artists": tag.album_artists,
        "genres": tag.genres,
        "track_number": tag.track_number,
        "disc_number": tag.disc_number,
        "total_tracks": tag.total_tracks,
        "total_discs": tag.total_discs,
        "release_date": tag.release_date,
        "original_date": tag.original_date,
        "media": tag.media,
        "script": tag.script,
        "record_label": tag.record_label,
        "release_country": tag.release_country,
        "release_type": tag.release_type,
        "isrc": tag.isrc,
        "mbid_recording": tag.mbid_recording,
        "mbid_track": tag.mbid_track,
        "mbid_artist": tag.mbid_artist,
        "mbid_release": tag.mbid_release,
        "mbid_release_artist": tag.mbid_release_artist,
        "mbid_release_group": tag.mbid_release_group,
        "artist_sort": tag.artist_sort,
        "album_artist_sort": tag.album_artist_sort,
        "comment": tag.comment,
        "copyright": tag.copyright,
        "lyrics": tag.lyrics,
        "cover": tag.cover,
        "clear_cover": clear_cover,
        "skip_mirror": true,
    });
    let url = format!("{}/api/tawai/library/identify/tags/write", conn.http_base);
    let resp = client
        .post(&url)
        .header("X-API-Key", &conn.api_key)
        .json(&body)
        .send()
        .await?;
    if !resp.status().is_success() {
        anyhow::bail!("tawai remote tag write failed: {}", resp.status());
    }
    invalidate_remote_track_caches(&conn);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::tools::rename::DEFAULT_PATTERN;

    #[test]
    fn parse_tawai_url_valid() {
        let conn = parse_tawai_url("tawai://myhost:8080?source_id=abc123&scheme=http")
            .expect("should parse");
        assert_eq!(conn.http_base, "http://myhost:8080");
        assert_eq!(conn.api_key, "");
        assert_eq!(conn.source_id.as_deref(), Some("abc123"));
    }

    #[test]
    fn parse_tawai_url_with_key() {
        let conn =
            parse_tawai_url("tawai://192.168.1.5:3000@secretkey?scheme=http&source_id=xyz&foo=bar")
                .expect("should parse");
        assert_eq!(conn.http_base, "http://192.168.1.5:3000");
        assert_eq!(conn.api_key, "secretkey");
        assert_eq!(conn.source_id.as_deref(), Some("xyz"));
    }

    #[test]
    fn parse_tawai_url_https() {
        let conn = parse_tawai_url("tawai://myhost:8443?source_id=abc123&scheme=https")
            .expect("should parse");
        assert_eq!(conn.http_base, "https://myhost:8443");
        assert_eq!(conn.api_key, "");
        assert_eq!(conn.source_id.as_deref(), Some("abc123"));
    }

    #[test]
    fn parse_tawai_url_scheme_case_insensitive() {
        let conn = parse_tawai_url("tawai://myhost:8443?source_id=abc123&scheme=HTTPS")
            .expect("should parse");
        assert_eq!(conn.http_base, "https://myhost:8443");
    }

    #[test]
    fn parse_tawai_url_missing_scheme() {
        assert!(parse_tawai_url("tawai://host:8080@key?source_id=x").is_err());
    }

    #[test]
    fn parse_tawai_url_bad_scheme() {
        assert!(parse_tawai_url("tawai://host:8080@key?source_id=x&scheme=ftp").is_err());
    }

    #[test]
    fn parse_tawai_url_missing_source_id() {
        let conn = parse_tawai_url("tawai://host:8080@key?scheme=http").expect("should parse");
        assert_eq!(conn.http_base, "http://host:8080");
        assert_eq!(conn.api_key, "key");
        assert_eq!(conn.source_id, None);
    }

    #[test]
    fn parse_tawai_url_source_id_optional() {
        let conn = parse_tawai_url("tawai://host:8080@key?scheme=https").expect("should parse");
        assert_eq!(conn.http_base, "https://host:8080");
        assert_eq!(conn.api_key, "key");
        assert_eq!(conn.source_id, None);

        let conn = parse_tawai_url("tawai://host:8080@key?source_id=abc&scheme=https")
            .expect("should parse");
        assert_eq!(conn.source_id.as_deref(), Some("abc"));
    }

    #[test]
    fn parse_tawai_url_rejects_url_scheme() {
        assert!(parse_tawai_url("http://host:8080@key?source_id=x").is_err());
    }

    #[test]
    fn encrypt_url_roundtrip() {
        let mk = crate::utils::master_key::key_for_test([0xABu8; 32]);
        let url = "tawai://192.168.1.5:3000@secretkey?scheme=http&source_id=xyz&foo=bar";
        let enc = encrypt_url(url, &mk);
        assert!(enc.starts_with("tawai://192.168.1.5:3000@NDK:"));
        assert!(enc.contains("?scheme=http&source_id=xyz&foo=bar"));
        assert_eq!(decrypt_url(&enc, &mk), url);
    }

    #[test]
    fn encrypt_url_skips_plaintext_and_non_tawai() {
        let mk = crate::utils::master_key::key_for_test([0xABu8; 32]);
        assert_eq!(encrypt_url("/music/path", &mk), "/music/path");
        assert_eq!(
            encrypt_url("tawai://host:8080?source_id=x&scheme=http", &mk),
            "tawai://host:8080?source_id=x&scheme=http"
        );
        let already = format!("tawai://host:8080@NDK:{}?scheme=http", "ab01");
        assert_eq!(encrypt_url(&already, &mk), already);
    }

    #[test]
    fn decrypt_url_passthrough_and_legacy() {
        let mk = crate::utils::master_key::key_for_test([0xABu8; 32]);
        assert_eq!(decrypt_url("/music/path", &mk), "/music/path");
        assert_eq!(
            decrypt_url("tawai://host:8080@plainkey?scheme=http", &mk),
            "tawai://host:8080@plainkey?scheme=http"
        );
    }

    #[test]
    fn dest_for_deterministic() {
        use crate::signals::library::ArtistInfo;
        let root = "/music";
        let pattern = DEFAULT_PATTERN.as_str();
        let rt = TrackInfo {
            id: "1".into(),
            title: "My Song".into(),
            album_id: "a1".into(),
            album_title: "The Album".into(),
            artists: vec![ArtistInfo {
                id: "ar1".into(),
                name: "Artist A".into(),
                sort_name: None,
                mbid: None,
                thumbnail_url: None,
                album_count: 0,
                track_count: 0,
            }],
            artists_string: "Artist A".into(),
            track_num: Some(3),
            disc_num: Some(1),
            duration_secs: Some(240.0),
            file_path: "/srv/music/track.mp3".into(),
            file_size: Some(10_000_000),
            bitrate: Some(320_000),
            mbid_recording: None,
            artist_mbid: None,
            release_mbid: None,
            lyrics: None,
            release_date: None,
            track_gain: None,
            track_peak: None,
            source: "tawai".into(),
            source_type: "tawai".into(),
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
        };
        let d1 = dest_for(root, pattern, &rt);
        let d2 = dest_for(root, pattern, &rt);
        assert_eq!(d1, d2);
        assert!(d1.to_string_lossy().contains("My Song"));
    }

    // ── Id-based scan diff ────────────────────────────────────────────

    fn fixture_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("tawai-scan-test-{}-{name}", std::process::id()))
    }

    fn touch(name: &str) -> PathBuf {
        let path = fixture_path(name);
        std::fs::write(&path, b"x").expect("write fixture");
        path
    }

    fn as_string(path: &Path) -> String {
        path.to_string_lossy().to_string()
    }

    #[test]
    fn id_diff_ignores_naming_pattern_drift() {
        // The row is matched by id; the desired path under today's pattern is
        // different, but the existing file is kept where it already sits.
        let stored = touch("drift-stored.mp3");
        let desired = fixture_path("drift-desired-name.mp3");
        let entries = vec![EnumeratedTrack::with_id("t1", as_string(&desired))];
        let own = vec![("t1".to_string(), as_string(&stored))];

        let diff = detect_id_difference(&entries, &own, &HashSet::new());

        assert!(diff.to_scan.is_empty());
        assert!(diff.to_delete.is_empty());
        assert!(diff.replace_ids.is_empty());
        assert!(diff.conflicts.is_empty());
        std::fs::remove_file(&stored).ok();
    }

    #[test]
    fn id_diff_reprovisions_missing_backup_under_same_id() {
        let missing = fixture_path("missing-backup.mp3");
        let desired = fixture_path("reprovisioned-name.mp3");
        let entries = vec![EnumeratedTrack::with_id("t1", as_string(&desired))];
        let own = vec![("t1".to_string(), as_string(&missing))];

        let diff = detect_id_difference(&entries, &own, &HashSet::new());

        assert_eq!(diff.to_scan, vec![as_string(&desired)]);
        assert!(diff.replace_ids.contains("t1"));
        assert!(diff.to_delete.is_empty());
    }

    #[test]
    fn id_diff_deletes_rows_whose_remote_track_vanished() {
        let stored = touch("vanished.mp3");
        let kept = touch("kept.mp3");
        let own = vec![
            ("gone".to_string(), as_string(&stored)),
            ("kept".to_string(), as_string(&kept)),
        ];
        let entries = vec![EnumeratedTrack::with_id("kept", as_string(&kept))];

        let diff = detect_id_difference(&entries, &own, &HashSet::new());

        assert!(diff.to_delete_ids.contains("gone"));
        assert_eq!(diff.to_delete_ids.len(), 1);
        assert!(diff.to_delete.is_empty());
        assert!(diff.to_scan.is_empty());
        std::fs::remove_file(&stored).ok();
        std::fs::remove_file(&kept).ok();
    }

    #[test]
    fn id_diff_reports_ids_owned_by_another_source() {
        let foreign: HashSet<String> = ["t1".to_string()].into_iter().collect();
        let entries = vec![EnumeratedTrack::with_id("t1", "/music/x.mp3")];

        let diff = detect_id_difference(&entries, &[], &foreign);

        assert_eq!(
            diff.conflicts,
            vec![("t1".to_string(), "/music/x.mp3".to_string())]
        );
        assert!(diff.to_scan.is_empty());
        assert!(diff.to_delete.is_empty());
    }

    #[test]
    fn id_diff_scans_new_ids() {
        let entries = vec![
            EnumeratedTrack::with_id("new-1", "/music/a.mp3"),
            EnumeratedTrack::with_id("new-2", "/music/b.mp3"),
        ];

        let diff = detect_id_difference(&entries, &[], &HashSet::new());

        assert_eq!(diff.to_scan, vec!["/music/a.mp3", "/music/b.mp3"]);
    }

    #[test]
    fn id_diff_deletes_stale_row_reusing_the_same_path_by_id() {
        // A stale row (e.g. a pre-federated UUID row) sits at the exact path a
        // newly enumerated remote id now wants. The new id is scanned; the old
        // row is dropped by id, never by the shared path, so the fresh row
        // cannot be caught by the cleanup.
        let path = touch("path-reuse.mp3");
        let entries = vec![EnumeratedTrack::with_id("remote-id", as_string(&path))];
        let own = vec![("legacy-id".to_string(), as_string(&path))];

        let diff = detect_id_difference(&entries, &own, &HashSet::new());

        assert_eq!(diff.to_scan, vec![as_string(&path)]);
        assert!(diff.to_delete_ids.contains("legacy-id"));
        assert!(diff.replace_ids.is_empty());
        assert!(diff.to_delete.is_empty());
        std::fs::remove_file(&path).ok();
    }

    #[tokio::test]
    async fn offline_diff_uses_only_the_sources_own_rows() {
        // No ids in the entries (offline enumeration): fall back to a path
        // diff over exactly the rows the scan handed us for this source.
        let kept = touch("offline-kept.mp3");
        let stale = touch("offline-stale.mp3");
        let parser = TawaiParser::new(reqwest::Client::new(), Weak::new());
        let entries = vec![EnumeratedTrack::path_only(as_string(&kept))];
        let own = vec![
            ("own".to_string(), as_string(&kept)),
            ("stale".to_string(), as_string(&stale)),
        ];

        let diff = parser
            .detect_difference(&entries, &own, &HashSet::new())
            .await
            .expect("diff");

        assert!(diff.to_scan.is_empty());
        assert!(diff.to_delete_ids.contains("stale"));
        assert_eq!(diff.to_delete_ids.len(), 1);
        assert!(diff.to_delete.is_empty());
        std::fs::remove_file(&kept).ok();
        std::fs::remove_file(&stale).ok();
    }

    #[tokio::test]
    async fn offline_diff_reprovisions_missing_backup_under_its_id() {
        let missing = fixture_path("offline-missing.mp3");
        std::fs::remove_file(&missing).ok();
        let parser = TawaiParser::new(reqwest::Client::new(), Weak::new());
        let entries = vec![EnumeratedTrack::path_only(as_string(&missing))];
        let own = vec![("t1".to_string(), as_string(&missing))];

        let diff = parser
            .detect_difference(&entries, &own, &HashSet::new())
            .await
            .expect("diff");

        assert!(diff.to_scan.is_empty());
        assert!(diff.replace_ids.is_empty());
        assert!(diff.to_delete_ids.contains("t1"));
    }

    fn wav_bytes(seconds: u32) -> Vec<u8> {
        let sample_rate = 44_100u32;
        let samples = sample_rate * seconds;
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
        for i in 0..samples {
            let phase = 2.0 * std::f32::consts::PI * 440.0 * i as f32 / sample_rate as f32;
            let sample = (phase.sin() * 8000.0) as i16;
            out.extend_from_slice(&sample.to_le_bytes());
        }
        out
    }

    #[tokio::test]
    async fn read_only_scan_missing_backup_errors_without_download() {
        let missing = fixture_path("read-only-missing.wav");
        std::fs::remove_file(&missing).ok();
        let parser = TawaiParser::new(reqwest::Client::new(), Weak::new());
        let err = parser
            .scan_file(
                "",
                &["tawai://127.0.0.1:1?scheme=http".to_string()],
                &as_string(&missing),
                Some("remote-id"),
                true,
                None,
                &None,
            )
            .await
            .expect_err("read-only scan must not download");
        assert!(
            err.to_string()
                .contains("read-only scan has no local backup")
        );
    }

    #[tokio::test]
    async fn read_only_scan_uses_existing_backup_unchanged() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("tone.wav");
        std::fs::write(&path, wav_bytes(8)).expect("write wav");
        let before = std::fs::read(&path).expect("read before");
        let parser = TawaiParser::new(reqwest::Client::new(), Weak::new());
        let parsed = parser
            .scan_file(
                "",
                &["tawai://127.0.0.1:1?scheme=http".to_string()],
                &as_string(&path),
                Some("remote-id"),
                true,
                None,
                &None,
            )
            .await
            .expect("read-only scan");
        let after = std::fs::read(&path).expect("read after");
        assert!(parsed.file_hash.is_some());
        assert_eq!(before, after);
    }

    async fn sqlite_test_pool() -> (tempfile::TempDir, DatabasePool) {
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("test.db");
        let pool = crate::db::database::DatabaseManager::init_db(&format!(
            "sqlite://{}",
            db_path.display()
        ))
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

    struct TestPeerState {
        tracks: std::sync::Mutex<Vec<String>>,
        track_added_at: String,
        list_status: u16,
        delete_status: u16,
        delete_body: String,
        remove_on_delete: bool,
        stall_delete_body: bool,
        requests: std::sync::Mutex<Vec<String>>,
    }

    impl TestPeerState {
        fn new(tracks: &[&str]) -> Self {
            Self {
                tracks: std::sync::Mutex::new(tracks.iter().map(|s| s.to_string()).collect()),
                track_added_at: String::new(),
                list_status: 200,
                delete_status: 200,
                delete_body: String::new(),
                remove_on_delete: true,
                stall_delete_body: false,
                requests: std::sync::Mutex::new(Vec::new()),
            }
        }
    }

    async fn spawn_peer(state: TestPeerState) -> (Arc<TestPeerState>, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test peer");
        let port = listener.local_addr().expect("local addr").port();
        let state = Arc::new(state);
        let task_state = state.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let state = task_state.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 1024];
                    let header_end = loop {
                        let n = match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => n,
                        };
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..header_end]);
                    let request_line = head.lines().next().unwrap_or("");
                    let mut parts = request_line.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let target = parts.next().unwrap_or("");
                    state
                        .requests
                        .lock()
                        .unwrap()
                        .push(format!("{method} {target}"));
                    let (status, body) = if method == "GET"
                        && target.starts_with("/api/tawai/library/tracks/by-source/")
                    {
                        if state.list_status != 200 {
                            (state.list_status, "{\"error\":\"list failed\"}".to_string())
                        } else {
                            let tracks: Vec<_> = state
                                .tracks
                                .lock()
                                .unwrap()
                                .iter()
                                .map(|id| {
                                    let mut track = serde_json::json!({"id": id});
                                    if !state.track_added_at.is_empty() {
                                        track["added_at"] = serde_json::json!(state.track_added_at);
                                        track["file_path"] = serde_json::json!("backup.wav");
                                        track["file_hash"] = serde_json::json!("hash-1");
                                    }
                                    track
                                })
                                .collect();
                            let body = serde_json::json!({"id": "", "tracks": tracks}).to_string();
                            (200, body)
                        }
                    } else if method == "DELETE" && target.starts_with("/api/tawai/library/tracks/")
                    {
                        let path = target.split('?').next().unwrap_or("");
                        let track_id = path.rsplit('/').next().unwrap_or("");
                        if state.remove_on_delete {
                            state
                                .tracks
                                .lock()
                                .unwrap()
                                .retain(|track| track != track_id);
                        }
                        if state.stall_delete_body {
                            let _ = stream
                                .write_all(
                                    b"HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: 100\r\nConnection: close\r\n\r\n",
                                )
                                .await;
                            tokio::time::sleep(Duration::from_secs(60)).await;
                            return;
                        }
                        (state.delete_status, state.delete_body.clone())
                    } else {
                        (404, "{\"error\":\"unexpected request\"}".to_string())
                    };
                    let reason = match status {
                        200 => "OK",
                        404 => "Not Found",
                        500 => "Internal Server Error",
                        _ => "Error",
                    };
                    let response = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        let url = format!("tawai://127.0.0.1:{port}@test-key?source_id=shared&scheme=http");
        (state, url)
    }

    fn backup_fixture() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("backup dir");
        let path = dir.path().join("track.wav");
        std::fs::write(&path, b"backup").expect("write backup");
        (dir, path)
    }

    #[tokio::test]
    async fn delete_uses_fresh_lists_and_deletes_only_from_holders() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let (_backup_dir, backup) = backup_fixture();
        let (holder, holder_url) = spawn_peer(TestPeerState::new(&["track-1"])).await;
        let (other, other_url) = spawn_peer(TestPeerState::new(&[])).await;
        let parser = TawaiParser::new(reqwest::Client::new(), Weak::new());

        parser
            .delete(
                &pool,
                Some("track-1"),
                Some("shared"),
                &as_string(&backup),
                "",
                &[holder_url, other_url],
                DeleteOptions {
                    propagate_remote: true,
                    delete_local_file: true,
                },
            )
            .await
            .expect("delete");

        assert!(!backup.exists());
        let holder_requests = holder.requests.lock().unwrap().clone();
        assert!(
            holder_requests
                .iter()
                .any(|r| { r == "GET /api/tawai/library/tracks/by-source/shared" })
        );
        assert!(holder_requests.iter().any(|r| {
            r == "DELETE /api/tawai/library/tracks/track-1?source_id=shared&propagate=false"
        }));
        let other_requests = other.requests.lock().unwrap().clone();
        assert!(other_requests.iter().any(|r| r.starts_with("GET ")));
        assert!(!other_requests.iter().any(|r| r.starts_with("DELETE ")));
    }

    #[tokio::test]
    async fn delete_uses_every_holder_and_dedupes_configured_peers() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let (_backup_dir, backup) = backup_fixture();
        let (first, first_url) = spawn_peer(TestPeerState::new(&["track-1"])).await;
        let (second, second_url) = spawn_peer(TestPeerState::new(&["track-1"])).await;
        let parser = TawaiParser::new(reqwest::Client::new(), Weak::new());
        let urls = vec![first_url.clone(), first_url, second_url];

        parser
            .delete(
                &pool,
                Some("track-1"),
                Some("shared"),
                &as_string(&backup),
                "",
                &urls,
                DeleteOptions {
                    propagate_remote: true,
                    delete_local_file: true,
                },
            )
            .await
            .expect("delete");

        assert!(!backup.exists());
        for peer in [&first, &second] {
            let requests = peer.requests.lock().unwrap().clone();
            assert_eq!(requests.iter().filter(|r| r.starts_with("GET ")).count(), 1);
            assert_eq!(
                requests.iter().filter(|r| r.starts_with("DELETE ")).count(),
                1
            );
        }
    }

    #[tokio::test]
    async fn delete_completes_when_all_peers_fresh_lists_lack_track() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let (_backup_dir, backup) = backup_fixture();
        let (first, first_url) = spawn_peer(TestPeerState::new(&[])).await;
        let (second, second_url) = spawn_peer(TestPeerState::new(&[])).await;
        let parser = TawaiParser::new(reqwest::Client::new(), Weak::new());

        parser
            .delete(
                &pool,
                Some("track-1"),
                Some("shared"),
                &as_string(&backup),
                "",
                &[first_url, second_url],
                DeleteOptions {
                    propagate_remote: true,
                    delete_local_file: true,
                },
            )
            .await
            .expect("delete should complete when all peers lack the track");

        assert!(!backup.exists());
        for peer in [&first, &second] {
            let requests = peer.requests.lock().unwrap().clone();
            assert!(requests.iter().any(|r| r.starts_with("GET ")));
            assert!(!requests.iter().any(|r| r.starts_with("DELETE ")));
        }
    }

    #[tokio::test]
    async fn delete_confirms_structured_not_found_with_a_fresh_list() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let (_backup_dir, backup) = backup_fixture();
        let mut state = TestPeerState::new(&["track-1"]);
        state.delete_status = 404;
        state.delete_body = r#"{"error":"Track not found","code":"track_not_found"}"#.to_string();
        state.remove_on_delete = true;
        let (peer, url) = spawn_peer(state).await;
        let parser = TawaiParser::new(reqwest::Client::new(), Weak::new());

        parser
            .delete(
                &pool,
                Some("track-1"),
                Some("shared"),
                &as_string(&backup),
                "",
                &[url],
                DeleteOptions {
                    propagate_remote: true,
                    delete_local_file: true,
                },
            )
            .await
            .expect("structured not_found followed by absence should complete");

        assert!(!backup.exists());
        let requests = peer.requests.lock().unwrap().clone();
        assert_eq!(requests.iter().filter(|r| r.starts_with("GET ")).count(), 2);
        assert_eq!(
            requests.iter().filter(|r| r.starts_with("DELETE ")).count(),
            1
        );
    }

    #[tokio::test]
    async fn delete_rejects_structured_not_found_when_track_still_listed() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let (_backup_dir, backup) = backup_fixture();
        let mut state = TestPeerState::new(&["track-1"]);
        state.delete_status = 404;
        state.delete_body = r#"{"error":"Track not found","code":"track_not_found"}"#.to_string();
        state.remove_on_delete = false;
        let (peer, url) = spawn_peer(state).await;
        let parser = TawaiParser::new(reqwest::Client::new(), Weak::new());

        let err = parser
            .delete(
                &pool,
                Some("track-1"),
                Some("shared"),
                &as_string(&backup),
                "",
                &[url],
                DeleteOptions {
                    propagate_remote: true,
                    delete_local_file: true,
                },
            )
            .await
            .expect_err("still-listed track must fail delete");

        assert!(err.to_string().contains("still lists it"));
        assert!(backup.exists());
        let requests = peer.requests.lock().unwrap().clone();
        assert_eq!(requests.iter().filter(|r| r.starts_with("GET ")).count(), 2);
        assert_eq!(
            requests.iter().filter(|r| r.starts_with("DELETE ")).count(),
            1
        );
    }

    #[tokio::test]
    async fn delete_rejects_untyped_not_found() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let (_backup_dir, backup) = backup_fixture();
        let mut state = TestPeerState::new(&["track-1"]);
        state.delete_status = 404;
        state.delete_body = r#"{"error":"not found"}"#.to_string();
        state.remove_on_delete = false;
        let (_peer, url) = spawn_peer(state).await;
        let parser = TawaiParser::new(reqwest::Client::new(), Weak::new());

        let err = parser
            .delete(
                &pool,
                Some("track-1"),
                Some("shared"),
                &as_string(&backup),
                "",
                &[url],
                DeleteOptions {
                    propagate_remote: true,
                    delete_local_file: true,
                },
            )
            .await
            .expect_err("untyped 404 must be a protocol error");

        assert!(err.to_string().contains("untyped 404"));
        assert!(backup.exists());
    }

    #[tokio::test]
    async fn delete_marks_peer_partial_deletion_as_unknown() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let (_backup_dir, backup) = backup_fixture();
        let mut state = TestPeerState::new(&["track-1"]);
        state.delete_status = 500;
        state.delete_body =
            r#"{"error":"media removed but row cleanup failed","code":"partial_deletion"}"#
                .to_string();
        let (_peer, url) = spawn_peer(state).await;
        let parser = TawaiParser::new(reqwest::Client::new(), Weak::new());

        let err = parser
            .delete(
                &pool,
                Some("track-1"),
                Some("shared"),
                &as_string(&backup),
                "",
                &[url],
                DeleteOptions {
                    propagate_remote: true,
                    delete_local_file: true,
                },
            )
            .await
            .expect_err("partial peer deletion must fail");

        let progress = err
            .downcast_ref::<PropagateRemoteDeleteError>()
            .expect("partial deletion must preserve unknown outcome");
        assert!(progress.outcome_unknown());
        assert!(!progress.remote_deleted());
        assert!(err.to_string().contains("partial deletion"));
        assert!(backup.exists());
    }

    #[tokio::test]
    async fn delete_aborts_before_local_removal_when_any_peer_list_fails() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let (_backup_dir, backup) = backup_fixture();
        let (holder, holder_url) = spawn_peer(TestPeerState::new(&["track-1"])).await;
        let mut failing = TestPeerState::new(&[]);
        failing.list_status = 500;
        let (_failing, failing_url) = spawn_peer(failing).await;
        let parser = TawaiParser::new(reqwest::Client::new(), Weak::new());

        let err = parser
            .delete(
                &pool,
                Some("track-1"),
                Some("shared"),
                &as_string(&backup),
                "",
                &[holder_url, failing_url],
                DeleteOptions {
                    propagate_remote: true,
                    delete_local_file: true,
                },
            )
            .await
            .expect_err("peer list failure must abort delete");

        assert!(err.to_string().contains("failed to list tracks"));
        assert!(backup.exists());
        assert!(
            !holder
                .requests
                .lock()
                .unwrap()
                .iter()
                .any(|r| r.starts_with("DELETE "))
        );
    }

    #[tokio::test]
    async fn delete_preserves_progress_when_later_peer_delete_fails() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let (_backup_dir, backup) = backup_fixture();
        let (first, first_url) = spawn_peer(TestPeerState::new(&["track-1"])).await;
        let mut second_state = TestPeerState::new(&["track-1"]);
        second_state.delete_status = 500;
        second_state.delete_body = r#"{"error":"peer unavailable"}"#.to_string();
        let (second, second_url) = spawn_peer(second_state).await;
        let parser = TawaiParser::new(reqwest::Client::new(), Weak::new());

        let err = parser
            .delete(
                &pool,
                Some("track-1"),
                Some("shared"),
                &as_string(&backup),
                "",
                &[first_url, second_url],
                DeleteOptions {
                    propagate_remote: true,
                    delete_local_file: true,
                },
            )
            .await
            .expect_err("later peer failure must abort delete");

        let progress = err
            .downcast_ref::<PropagateRemoteDeleteError>()
            .expect("failed propagation must preserve progress");
        assert!(progress.remote_deleted());
        assert_eq!(progress.completed_peers(), 1);
        assert!(err.to_string().contains("peer unavailable"));
        assert!(backup.exists());
        assert_eq!(
            first
                .requests
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r.starts_with("DELETE "))
                .count(),
            1
        );
        assert_eq!(
            second
                .requests
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r.starts_with("DELETE "))
                .count(),
            1
        );
    }

    #[test]
    fn configured_delete_peers_redacts_api_key_from_parse_error() {
        let secret = "super-secret-api-key";
        let urls = vec![format!("tawai://host:8080@{secret}?source_id=shared")];
        let err = configured_tawai_delete_peers(&urls, "shared")
            .expect_err("missing scheme must fail peer parsing");
        let message = format!("{err:#}");
        assert!(message.contains("invalid tawai peer URL at index 0"));
        assert!(!message.contains(secret));
    }

    #[tokio::test]
    async fn delete_sends_expected_instance_from_fresh_list() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let (_backup_dir, backup) = backup_fixture();
        let mut state = TestPeerState::new(&["track-1"]);
        state.track_added_at = "2026-01-02T03:04:05.000Z".to_string();
        let (peer, url) = spawn_peer(state).await;
        let parser = TawaiParser::new(reqwest::Client::new(), Weak::new());

        parser
            .delete(
                &pool,
                Some("track-1"),
                Some("shared"),
                &as_string(&backup),
                "",
                &[url],
                DeleteOptions {
                    propagate_remote: true,
                    delete_local_file: true,
                },
            )
            .await
            .expect("delete");

        let requests = peer.requests.lock().unwrap().clone();
        let delete = requests
            .iter()
            .find(|r| r.starts_with("DELETE "))
            .expect("delete request");
        assert!(delete.contains("expected_added_at="));
        assert!(delete.contains("expected_file_path=backup.wav"));
        assert!(delete.contains("expected_file_hash=hash-1"));
    }

    #[tokio::test]
    async fn delete_times_out_when_peer_list_stalls() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let (_backup_dir, backup) = backup_fixture();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stalled peer");
        let port = listener.local_addr().expect("peer addr").port();
        let server = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.expect("accept peer");
            tokio::time::sleep(Duration::from_secs(60)).await;
        });
        let url = format!("tawai://127.0.0.1:{port}@test-key?source_id=shared&scheme=http");
        let parser = TawaiParser::new(reqwest::Client::new(), Weak::new());

        let err = tokio::time::timeout(
            Duration::from_secs(8),
            parser.delete(
                &pool,
                Some("track-1"),
                Some("shared"),
                &as_string(&backup),
                "",
                &[url],
                DeleteOptions {
                    propagate_remote: true,
                    delete_local_file: true,
                },
            ),
        )
        .await
        .expect("peer list deadline must expire before outer timeout")
        .expect_err("stalled list must fail");
        assert!(err.to_string().contains("timed out listing tracks"));
        assert!(backup.exists());
        server.abort();
    }

    #[tokio::test]
    async fn delete_timeout_preserves_completed_peer_count() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let (_backup_dir, backup) = backup_fixture();
        let (first, first_url) = spawn_peer(TestPeerState::new(&["track-1"])).await;
        let mut stalled_state = TestPeerState::new(&["track-1"]);
        stalled_state.stall_delete_body = true;
        let (stalled, stalled_url) = spawn_peer(stalled_state).await;
        let parser = TawaiParser::new(reqwest::Client::new(), Weak::new());

        let err = tokio::time::timeout(
            Duration::from_secs(8),
            parser.delete(
                &pool,
                Some("track-1"),
                Some("shared"),
                &as_string(&backup),
                "",
                &[first_url, stalled_url],
                DeleteOptions {
                    propagate_remote: true,
                    delete_local_file: true,
                },
            ),
        )
        .await
        .expect("delete deadline must expire before outer timeout")
        .expect_err("stalled delete must fail");

        let progress = err
            .downcast_ref::<PropagateRemoteDeleteError>()
            .expect("timeout after a completed peer must preserve progress");
        assert_eq!(progress.completed_peers(), 1);
        assert_eq!(progress.completed_deleted(), 1);
        assert!(progress.remote_deleted());
        assert!(progress.outcome_unknown());
        assert!(err.to_string().contains("timed out"));
        assert_eq!(
            first
                .requests
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r.starts_with("DELETE "))
                .count(),
            1
        );
        assert_eq!(
            stalled
                .requests
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r.starts_with("DELETE "))
                .count(),
            1
        );
        assert!(backup.exists());
    }

    #[tokio::test]
    async fn propagate_remote_delete_summary_distinguishes_absence() {
        let (peer, url) = spawn_peer(TestPeerState::new(&[])).await;
        let parser = TawaiParser::new(reqwest::Client::new(), Weak::new());

        let summary = parser
            .propagate_remote_delete(Some("track-1"), Some("shared"), &[url])
            .await
            .expect("no-holder propagation");

        assert_eq!(summary.deleted_peers(), 0);
        assert_eq!(summary.absent_peers(), 1);
        assert!(
            peer.requests
                .lock()
                .unwrap()
                .iter()
                .any(|r| r.starts_with("GET "))
        );
    }

    #[tokio::test]
    async fn delete_rejects_peer_source_id_mismatch() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let (_backup_dir, backup) = backup_fixture();
        let (peer, url) = spawn_peer(TestPeerState::new(&[])).await;
        let mismatch = url.replace("source_id=shared", "source_id=other");
        let parser = TawaiParser::new(reqwest::Client::new(), Weak::new());

        let err = parser
            .delete(
                &pool,
                Some("track-1"),
                Some("shared"),
                &as_string(&backup),
                "",
                &[mismatch],
                DeleteOptions {
                    propagate_remote: true,
                    delete_local_file: true,
                },
            )
            .await
            .expect_err("peer source mismatch must fail");

        assert!(err.to_string().contains("delete targets source 'shared'"));
        assert!(backup.exists());
        assert!(peer.requests.lock().unwrap().is_empty());
    }

    #[test]
    fn staged_download_uses_short_unique_name_in_destination_dir() {
        let dir = tempfile::tempdir().expect("dir");
        let long_name = format!("{}.mp3", "x".repeat(240));
        let dest = dir.path().join(long_name);
        let first = StagedDownload::new(&dest);
        let second = StagedDownload::new(&dest);

        assert_ne!(first.path(), second.path());
        for staged in [&first, &second] {
            assert_eq!(staged.path().parent(), Some(dir.path()));
            let name = staged
                .path()
                .file_name()
                .and_then(|n| n.to_str())
                .expect("staged file name");
            assert!(name.len() <= 64, "staging name too long: {name}");
            assert!(!name.contains(&"x".repeat(16)));
        }
    }

    #[tokio::test]
    async fn rejected_import_preserves_other_temp_file() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0x44u8; 32]);
        let root_dir = tempfile::tempdir().expect("root dir");
        let source = crate::db::library_source::get_source_by_id(
            &pool,
            &crate::db::library_source::add_source(
                &pool,
                "owner-1",
                &[root_dir.path().to_string_lossy().to_string()],
                "Local",
                "local",
                "all",
                &crate::libsources::rule::SourceRules::defaults_for("local"),
                &mk,
            )
            .await
            .expect("add source"),
            &mk,
        )
        .await
        .expect("lookup source")
        .expect("source");
        let filename = format!(
            "tawai-import-collision-{}-{}.mp3",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        );
        let other_upload = std::env::temp_dir().join(&filename);
        std::fs::write(&other_upload, b"in-flight upload").expect("write other upload");

        let result = super::import_into_source(
            &pool,
            &source,
            b"not audio",
            &filename,
            "owner-1",
            "owner",
            &reqwest::Client::new(),
            &mk,
            Weak::new(),
        )
        .await;

        assert!(result.is_err());
        assert_eq!(
            std::fs::read(&other_upload).expect("other upload must remain"),
            b"in-flight upload"
        );
        let _ = std::fs::remove_file(&other_upload);
    }

    #[tokio::test]
    async fn import_preserves_filename_for_missing_title_fallback() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0x45u8; 32]);
        let root_dir = tempfile::tempdir().expect("root dir");
        let source = crate::db::library_source::get_source_by_id(
            &pool,
            &crate::db::library_source::add_source(
                &pool,
                "owner-1",
                &[root_dir.path().to_string_lossy().to_string()],
                "Local",
                "local",
                "all",
                &crate::libsources::rule::SourceRules::defaults_for("local"),
                &mk,
            )
            .await
            .expect("add source"),
            &mk,
        )
        .await
        .expect("lookup source")
        .expect("source");
        let stem = format!("Imported Song Title {}", std::process::id());
        let filename = format!("{stem}.wav");

        let final_path = super::import_into_source(
            &pool,
            &source,
            &wav_bytes(1),
            &filename,
            "owner-1",
            "owner",
            &reqwest::Client::new(),
            &mk,
            Weak::new(),
        )
        .await
        .expect("import");

        assert!(final_path.contains(&stem), "final path was {final_path}");
        assert!(std::path::Path::new(&final_path).is_file());
    }

    #[tokio::test]
    async fn staged_download_commit_refuses_read_only_toggle() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0xABu8; 32]);
        let url = "tawai://127.0.0.1:1@key?source_id=shared&scheme=http".to_string();
        let id = crate::db::library_source::add_source(
            &pool,
            "owner-1",
            &[url],
            "Tawai",
            "tawai",
            "all",
            &crate::libsources::rule::SourceRules::defaults_for("tawai"),
            &mk,
        )
        .await
        .expect("add source");
        let source = crate::db::library_source::get_source_by_id(&pool, &id, &mk)
            .await
            .expect("lookup")
            .expect("source");
        let outcome = crate::db::library_source::update_source(
            &pool,
            &id,
            &source.owner_id,
            &source.created_at,
            None,
            None,
            &crate::libsources::rule::SourceRulesPatch {
                read_only: Some(true),
                ..Default::default()
            },
        )
        .await
        .expect("update source");
        assert_eq!(
            outcome,
            crate::db::library_source::UpdateSourceOutcome::Updated
        );

        let dir = tempfile::tempdir().expect("dir");
        let dest = dir.path().join("track.wav");
        std::fs::write(&dest, b"original-backup").expect("write backup");
        let mut staged = StagedDownload::new(&dest);
        std::fs::write(staged.path(), b"replacement-download").expect("write staged");
        let temp_path = staged.path().to_path_buf();
        let policy = SourceScanPolicy {
            pool: &pool,
            master_key: &mk,
            source: &source,
        };

        let outcome = commit_staged_download(Some(&policy), &mut staged, &dest, None)
            .await
            .expect("commit check");
        assert!(matches!(outcome, CommitStagedOutcome::ReadOnly));
        drop(staged);
        assert_eq!(std::fs::read(&dest).expect("read dest"), b"original-backup");
        assert!(!temp_path.exists(), "staged download must be removed");
    }

    #[tokio::test]
    async fn staged_download_commit_rejects_removed_source() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0xABu8; 32]);
        let url = "tawai://127.0.0.1:1@key?source_id=shared&scheme=http".to_string();
        let id = crate::db::library_source::add_source(
            &pool,
            "owner-1",
            &[url],
            "Tawai",
            "tawai",
            "all",
            &crate::libsources::rule::SourceRules::defaults_for("tawai"),
            &mk,
        )
        .await
        .expect("add source");
        let source = crate::db::library_source::get_source_by_id(&pool, &id, &mk)
            .await
            .expect("lookup")
            .expect("source");
        assert!(
            crate::db::library_source::remove_source(&pool, &id)
                .await
                .expect("remove source")
        );

        let dir = tempfile::tempdir().expect("dir");
        let dest = dir.path().join("track.wav");
        std::fs::write(&dest, b"original-backup").expect("write backup");
        let mut staged = StagedDownload::new(&dest);
        std::fs::write(staged.path(), b"replacement-download").expect("write staged");
        let temp_path = staged.path().to_path_buf();
        let policy = SourceScanPolicy {
            pool: &pool,
            master_key: &mk,
            source: &source,
        };

        let result = commit_staged_download(Some(&policy), &mut staged, &dest, None).await;
        let err = match result {
            Ok(_) => panic!("commit must reject a removed source"),
            Err(err) => err,
        };
        assert!(matches!(
            err.downcast_ref::<crate::error::AppError>(),
            Some(error) if error.kind() == nadeko_core::error::ErrorKind::NotFound
                && error.code() == crate::error::CODE_SOURCE_NOT_FOUND
        ));
        drop(staged);
        assert_eq!(std::fs::read(&dest).expect("read dest"), b"original-backup");
        assert!(!temp_path.exists(), "staged download must be removed");
    }

    #[tokio::test]
    async fn staged_download_commit_rejects_delete_epoch_advance() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0xACu8; 32]);
        let url = "tawai://127.0.0.1:1@key?source_id=shared&scheme=http".to_string();
        let id = crate::db::library_source::add_source(
            &pool,
            "owner-1",
            &[url],
            "Tawai",
            "tawai",
            "all",
            &crate::libsources::rule::SourceRules::defaults_for("tawai"),
            &mk,
        )
        .await
        .expect("add source");
        let source = crate::db::library_source::get_source_by_id(&pool, &id, &mk)
            .await
            .expect("lookup")
            .expect("source");
        let epoch = source_delete_epoch(&source.id);

        let dir = tempfile::tempdir().expect("dir");
        let dest = dir.path().join("track.wav");
        std::fs::write(&dest, b"original-backup").expect("write backup");
        let mut staged = StagedDownload::new(&dest);
        std::fs::write(staged.path(), b"staged-download").expect("write staged");
        let temp_path = staged.path().to_path_buf();
        bump_source_delete_epoch(&source.id);
        let policy = SourceScanPolicy {
            pool: &pool,
            master_key: &mk,
            source: &source,
        };

        let err = commit_staged_download(Some(&policy), &mut staged, &dest, Some(epoch))
            .await
            .expect_err("stale staged download must be rejected");
        assert!(err.to_string().contains("changed during download"));
        drop(staged);
        assert_eq!(std::fs::read(&dest).expect("read dest"), b"original-backup");
        assert!(!temp_path.exists(), "staged download must be removed");
    }

    #[tokio::test]
    async fn staged_download_commit_keeps_guard_held_for_catalog_insert() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0xADu8; 32]);
        let url = "tawai://127.0.0.1:1@key?source_id=shared&scheme=http".to_string();
        let id = crate::db::library_source::add_source(
            &pool,
            "owner-1",
            &[url],
            "Tawai",
            "tawai",
            "all",
            &crate::libsources::rule::SourceRules::defaults_for("tawai"),
            &mk,
        )
        .await
        .expect("add source");
        let source = crate::db::library_source::get_source_by_id(&pool, &id, &mk)
            .await
            .expect("lookup")
            .expect("source");

        let dir = tempfile::tempdir().expect("dir");
        let dest = dir.path().join("track.wav");
        let mut staged = StagedDownload::new(&dest);
        std::fs::write(staged.path(), b"replacement-download").expect("write staged");
        let policy = SourceScanPolicy {
            pool: &pool,
            master_key: &mk,
            source: &source,
        };

        let CommitStagedOutcome::Committed(Some(guard)) =
            commit_staged_download(Some(&policy), &mut staged, &dest, None)
                .await
                .expect("commit")
        else {
            panic!("commit must eventually return the mutation guard");
        };
        assert_eq!(
            std::fs::read(&dest).expect("read dest"),
            b"replacement-download"
        );
        let blocked = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            crate::db::library_source::lock_source_mutation(&source.id),
        )
        .await;
        assert!(
            blocked.is_err(),
            "guard must stay held after commit returns"
        );
        drop(guard);
        let acquired = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            crate::db::library_source::lock_source_mutation(&source.id),
        )
        .await;
        assert!(acquired.is_ok(), "guard must be released when dropped");
    }

    #[tokio::test]
    async fn local_backup_scan_returns_source_guard() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0xAEu8; 32]);
        let url = "tawai://127.0.0.1:1@key?source_id=shared&scheme=http".to_string();
        let id = crate::db::library_source::add_source(
            &pool,
            "owner-1",
            &[url],
            "Tawai",
            "tawai",
            "all",
            &crate::libsources::rule::SourceRules::defaults_for("tawai"),
            &mk,
        )
        .await
        .expect("add source");
        let source = crate::db::library_source::get_source_by_id(&pool, &id, &mk)
            .await
            .expect("lookup")
            .expect("source");
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("tone.wav");
        std::fs::write(&path, wav_bytes(1)).expect("write wav");
        let policy = SourceScanPolicy {
            pool: &pool,
            master_key: &mk,
            source: &source,
        };
        let parser = TawaiParser::new(reqwest::Client::new(), Weak::new());

        let scanned = parser
            .scan_file(
                "",
                &[],
                &as_string(&path),
                None,
                false,
                Some(&policy),
                &None,
            )
            .await
            .expect("local backup scan");
        assert!(
            scanned.source_guard.is_some(),
            "writable local scan must return its guard"
        );
        let blocked = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            crate::db::library_source::lock_source_mutation(&source.id),
        )
        .await;
        assert!(blocked.is_err(), "scan guard must stay held on return");
        drop(scanned);
        let acquired = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            crate::db::library_source::lock_source_mutation(&source.id),
        )
        .await;
        assert!(acquired.is_ok(), "scan guard must be released on drop");
    }

    #[tokio::test]
    async fn local_scan_refuses_fingerprint_write_after_read_only_toggle() {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0xABu8; 32]);
        let root_dir = tempfile::tempdir().expect("root dir");
        let id = crate::db::library_source::add_source(
            &pool,
            "owner-1",
            &[root_dir.path().to_string_lossy().to_string()],
            "Local",
            "local",
            "all",
            &crate::libsources::rule::SourceRules::defaults_for("local"),
            &mk,
        )
        .await
        .expect("add source");
        let source = crate::db::library_source::get_source_by_id(&pool, &id, &mk)
            .await
            .expect("lookup")
            .expect("source");
        let outcome = crate::db::library_source::update_source(
            &pool,
            &id,
            &source.owner_id,
            &source.created_at,
            None,
            None,
            &crate::libsources::rule::SourceRulesPatch {
                read_only: Some(true),
                ..Default::default()
            },
        )
        .await
        .expect("update source");
        assert_eq!(
            outcome,
            crate::db::library_source::UpdateSourceOutcome::Updated
        );

        let file = root_dir.path().join("tone.wav");
        std::fs::write(&file, wav_bytes(8)).expect("write wav");
        let before = std::fs::read(&file).expect("read before");
        let policy = SourceScanPolicy {
            pool: &pool,
            master_key: &mk,
            source: &source,
        };
        let parsed = crate::libsources::SourceParser::Local
            .scan_file(
                "",
                &[],
                &as_string(&file),
                None,
                false,
                Some(&policy),
                &None,
            )
            .await
            .expect("local scan");
        let after = std::fs::read(&file).expect("read after");
        assert!(parsed.tag.acoust_id_fingerprint.is_some());
        assert_eq!(before, after);
    }
}
