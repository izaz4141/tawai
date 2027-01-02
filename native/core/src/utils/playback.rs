use std::sync::Weak;

use crate::app_context::AppContext;
use crate::db::{database::DatabasePool, library, library_source};
use crate::dclient::nadekodon;
use crate::libsources::{SourceUrlResolver, get_parser};
use crate::signals::library::{LibrarySourceInfo, TrackInfo};
use crate::tools::duplicates;
use crate::utils::logger;
use nadeko_core::config::AppConfig;
use nadeko_core::master_key::KeyBytes;

pub struct PlayTrackResult {
    pub resolved_track_id: Option<String>,
    pub file_path: String,
    pub headers: Option<Vec<(String, String)>>,
    pub error: Option<String>,
}

pub fn spawn_scrobble(
    client: reqwest::Client,
    pool: &DatabasePool,
    lb_token: String,
    track: TrackInfo,
    history_id: Option<String>,
) {
    let pool = match pool {
        DatabasePool::Sqlite(p) => DatabasePool::Sqlite(p.clone()),
        DatabasePool::Postgres(p) => DatabasePool::Postgres(p.clone()),
    };
    tokio::spawn(async move {
        match crate::discovery::listenbrainz::scrobble(&client, &lb_token, &track).await {
            Ok(()) => {
                if let Some(hid) = history_id
                    && let Err(e) = crate::db::history::mark_scrobbled(&pool, &hid).await
                {
                    logger::error(&format!("mark scrobbled failed: {e}"));
                }
            }
            Err(e) => logger::error(&format!("scrobble failed: {e}")),
        }
    });
}

/// Resolve a track's playable source URL.
///
/// `context` is the live app context handle: sources that derive paths from
/// the global naming pattern (tawai) read it from the config at every use.
pub async fn resolve_track_source(
    file_path: &str,
    source: Option<&LibrarySourceInfo>,
    url: &str,
    client: &reqwest::Client,
    pool: Option<&DatabasePool>,
    cfg: Option<&AppConfig>,
    context: Weak<AppContext>,
) -> (String, Option<Vec<(String, String)>>) {
    let is_recommendation = file_path.starts_with("recommendation://");
    let source_type = source.map(|s| s.source_type.as_str()).unwrap_or("");
    // `tawai` tracks are local backup files, but resolve through the parser so
    // the stream falls back to the remote server when the backup is missing.
    if !file_path.starts_with("jellyfin://") && !is_recommendation && source_type != "tawai" {
        return (file_path.to_string(), None);
    }
    if is_recommendation && (pool.is_none() || cfg.is_none()) {
        return (String::new(), None);
    }
    let Some(pool) = pool else {
        return (file_path.to_string(), None);
    };
    let Some(source) = source else {
        return if is_recommendation {
            (String::new(), None)
        } else {
            (file_path.to_string(), None)
        };
    };
    let Some(parser) = get_parser(source.clone(), client.clone(), context) else {
        return if is_recommendation {
            (String::new(), None)
        } else {
            (file_path.to_string(), None)
        };
    };
    match parser
        .resolve_stream_url(pool, file_path, url, client, cfg)
        .await
    {
        Ok((url, headers)) => (url, Some(headers)),
        Err(e) => {
            logger::error(&format!("resolve stream URL failed: {}", e));
            if is_recommendation {
                (String::new(), None)
            } else {
                (file_path.to_string(), None)
            }
        }
    }
}

async fn resolve_and_fallback(
    pool: &DatabasePool,
    client: &reqwest::Client,
    track: &TrackInfo,
    cfg: Option<&AppConfig>,
    master_key: &KeyBytes,
    context: &Weak<AppContext>,
) -> PlayTrackResult {
    let source = library_source::get_source_info_by_track_id(pool, &track.id, master_key)
        .await
        .ok()
        .flatten();
    let urls = source
        .as_ref()
        .map(|s| s.urls.as_slice())
        .unwrap_or_default();
    let mut resolver = SourceUrlResolver::new();
    let url = match resolver
        .resolve(urls, Some(client), Some(&track.file_path))
        .await
    {
        Ok(u) => u,
        Err(_) => {
            return PlayTrackResult {
                resolved_track_id: Some(track.id.clone()),
                file_path: String::new(),
                headers: None,
                error: Some("No reachable source URL".to_string()),
            };
        }
    };
    let (path, headers) = resolve_track_source(
        &track.file_path,
        source.as_ref(),
        &url,
        client,
        Some(pool),
        cfg,
        context.clone(),
    )
    .await;

    if !path.is_empty() {
        return PlayTrackResult {
            resolved_track_id: Some(track.id.clone()),
            file_path: path,
            headers,
            error: None,
        };
    }

    // For recommendation tracks, the parser handles stream resolution via
    // nadekodon. If it returned empty, fall back to a direct nadekodon lookup.
    match cfg {
        Some(cfg) => {
            match nadekodon::resolve_audio_url(cfg, client, &track.artists_string, &track.title)
                .await
            {
                Ok(Some(url)) => PlayTrackResult {
                    resolved_track_id: Some(track.id.clone()),
                    file_path: url,
                    headers: None,
                    error: None,
                },
                _ => PlayTrackResult {
                    resolved_track_id: Some(track.id.clone()),
                    file_path: String::new(),
                    headers: None,
                    error: Some("No audio source found".to_string()),
                },
            }
        }
        None => PlayTrackResult {
            resolved_track_id: Some(track.id.clone()),
            file_path: String::new(),
            headers: None,
            error: Some("No audio source found".to_string()),
        },
    }
}

/// Resolve a playable track (by id, or by title/artist/album lookup) to a
/// streamable path.
///
/// `context` is the live app context handle: sources that derive paths from
/// the global naming pattern (tawai) read it from the config at every use.
pub async fn resolve_playable_track(
    pool: &DatabasePool,
    client: &reqwest::Client,
    track_id: Option<&str>,
    title: Option<&str>,
    artists_string: Option<&str>,
    album_title: Option<&str>,
    mbid_recording: Option<&str>,
    cfg: Option<&AppConfig>,
    master_key: &KeyBytes,
    context: Weak<AppContext>,
) -> PlayTrackResult {
    if let Some(tid) = track_id {
        match library::lookup_track(pool, tid).await {
            Ok(Some(t)) => {
                return resolve_and_fallback(pool, client, &t, cfg, master_key, &context).await;
            }
            Ok(None) => {}
            Err(e) => {
                return PlayTrackResult {
                    resolved_track_id: None,
                    file_path: String::new(),
                    headers: None,
                    error: Some(e.to_string()),
                };
            }
        }
    }

    let (Some(t), Some(a), Some(al)) = (title, artists_string, album_title) else {
        return PlayTrackResult {
            resolved_track_id: None,
            file_path: String::new(),
            headers: None,
            error: Some("Track not found".to_string()),
        };
    };

    match duplicates::find_matching_track(pool, t, a, Some(al), mbid_recording, 0.9).await {
        Ok(Some((matched_track, _))) => {
            return resolve_and_fallback(pool, client, &matched_track, cfg, master_key, &context)
                .await;
        }
        Ok(None) => {}
        Err(e) => {
            logger::error(&format!("find matching track failed: {}", e));
        }
    }

    match cfg {
        Some(cfg) => match nadekodon::resolve_audio_url(cfg, client, a, t).await {
            Ok(Some(url)) => PlayTrackResult {
                resolved_track_id: None,
                file_path: url,
                headers: None,
                error: None,
            },
            _ => PlayTrackResult {
                resolved_track_id: None,
                file_path: String::new(),
                headers: None,
                error: Some("No audio source found".to_string()),
            },
        },
        None => PlayTrackResult {
            resolved_track_id: None,
            file_path: String::new(),
            headers: None,
            error: Some("No audio source found".to_string()),
        },
    }
}
