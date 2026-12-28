use std::sync::Weak;

use crate::app_context::AppContext;
use crate::db::database::DatabasePool;
use crate::libsources::rule::SourceRules;
use crate::signals::library::{AlbumInfo, ArtistInfo, PlaylistInfo, TrackInfo};
use nadeko_core::master_key::KeyBytes;

/// Track-level tag metadata written alongside the positional insert columns.
/// `mbid_recording` lives here rather than as a positional argument so the
/// ever-growing tag set doesn't turn `insert_track` into an unreadable list.
#[derive(Debug, Clone, Default)]
pub struct TrackTagMeta {
    pub mbid_recording: Option<String>,
    pub mbid_track: Option<String>,
    pub isrc: Option<String>,
    pub comment: Option<String>,
    pub copyright: Option<String>,
    pub encoder: Option<String>,
    pub script: Option<String>,
}

/// Album-level metadata for `insert_album`. Absorbs the former positional
/// `date`/`mbid`/`disambiguation`/`total_discs` arguments plus the extended
/// release tag set.
#[derive(Debug, Clone, Default)]
pub struct AlbumWriteMeta {
    pub date: Option<String>,
    pub release_mbid: Option<String>,
    pub release_group_mbid: Option<String>,
    pub release_artist_mbid: Option<String>,
    pub release_country: Option<String>,
    /// Semicolon-separated multi-value.
    pub release_type: Option<String>,
    pub record_label: Option<String>,
    pub media: Option<String>,
    pub original_date: Option<String>,
    pub disambiguation: Option<String>,
    pub total_tracks: i32,
    pub total_discs: i32,
}

#[tracing::instrument(
    name = "db.library.lookup_track",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "lookup_track"),
    err
)]
pub async fn lookup_track(
    pool: &DatabasePool,
    track_id: &str,
) -> anyhow::Result<Option<TrackInfo>> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::lookup_track(p, track_id).await,
        DatabasePool::Postgres(p) => super::library_pg::lookup_track(p, track_id).await,
    }
}

#[tracing::instrument(
    name = "db.library.lookup_track_with_rules",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "lookup_track_with_rules"),
    err
)]
pub async fn lookup_track_with_rules(
    pool: &DatabasePool,
    track_id: &str,
) -> anyhow::Result<Option<(TrackInfo, SourceRules)>> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::lookup_track_with_rules(p, track_id).await,
        DatabasePool::Postgres(p) => super::library_pg::lookup_track_with_rules(p, track_id).await,
    }
}

#[tracing::instrument(
    name = "db.library.lookup_track_with_rules_and_record_playback",
    skip_all,
    fields(
        db.system = pool.kind(),
        db.operation.name = "lookup_track_with_rules_and_record_playback"
    ),
    err
)]
pub async fn lookup_track_with_rules_and_record_playback(
    pool: &DatabasePool,
    user_id: &str,
    track_id: &str,
    source: &str,
) -> anyhow::Result<Option<(TrackInfo, SourceRules, String, Option<String>)>> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_sq::lookup_track_with_rules_and_record_playback(
                p, user_id, track_id, source,
            )
            .await
        }
        DatabasePool::Postgres(p) => {
            super::library_pg::lookup_track_with_rules_and_record_playback(
                p, user_id, track_id, source,
            )
            .await
        }
    }
}

#[tracing::instrument(
    name = "db.library.lookup_track_by_file_path",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "lookup_track_by_file_path"),
    err
)]
pub async fn lookup_track_by_file_path(
    pool: &DatabasePool,
    file_path: &str,
) -> anyhow::Result<Option<TrackInfo>> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::lookup_track_by_file_path(p, file_path).await,
        DatabasePool::Postgres(p) => {
            super::library_pg::lookup_track_by_file_path(p, file_path).await
        }
    }
}

pub async fn insert_artist(
    pool: &DatabasePool,
    name: &str,
    sort_name: &str,
    mbid: Option<String>,
) -> anyhow::Result<String> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::insert_artist(p, name, sort_name, mbid).await,
        DatabasePool::Postgres(p) => {
            super::library_pg::insert_artist(p, name, sort_name, mbid).await
        }
    }
}

pub async fn insert_album(
    pool: &DatabasePool,
    title: &str,
    artist_id: &str,
    cover: Option<&[u8]>,
    meta: &AlbumWriteMeta,
) -> anyhow::Result<String> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_sq::insert_album(p, title, artist_id, cover, meta).await
        }
        DatabasePool::Postgres(p) => {
            super::library_pg::insert_album(p, title, artist_id, cover, meta).await
        }
    }
}

pub async fn insert_genre(pool: &DatabasePool, name: &str) -> anyhow::Result<String> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::insert_genre(p, name).await,
        DatabasePool::Postgres(p) => super::library_pg::insert_genre(p, name).await,
    }
}

pub async fn insert_track_genre(
    pool: &DatabasePool,
    track_id: &str,
    genre_id: &str,
) -> anyhow::Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_sq::insert_track_genre(p, track_id, genre_id).await
        }
        DatabasePool::Postgres(p) => {
            super::library_pg::insert_track_genre(p, track_id, genre_id).await
        }
    }
}

pub async fn update_album_cover(
    pool: &DatabasePool,
    album_id: &str,
    cover: &[u8],
) -> anyhow::Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::update_album_cover(p, album_id, cover).await,
        DatabasePool::Postgres(p) => {
            super::library_pg::update_album_cover(p, album_id, cover).await
        }
    }
}

pub async fn insert_track(
    pool: &DatabasePool,
    id: Option<&str>,
    title: &str,
    album_id: &str,
    artist_id: &str,
    disc_num: i32,
    track_num: i32,
    duration_secs: f64,
    file_path: &str,
    file_hash: Option<&str>,
    source_id: &str,
    file_size: Option<i64>,
    bitrate: Option<i32>,
    sample_rate: Option<i32>,
    cover: Option<&[u8]>,
    lyrics: Option<&str>,
    track_gain: Option<f64>,
    track_peak: Option<f64>,
    tags: &TrackTagMeta,
) -> anyhow::Result<String> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_sq::insert_track(
                p,
                id,
                title,
                album_id,
                artist_id,
                disc_num,
                track_num,
                duration_secs,
                file_path,
                file_hash,
                source_id,
                file_size,
                bitrate,
                sample_rate,
                cover,
                lyrics,
                track_gain,
                track_peak,
                tags,
            )
            .await
        }
        DatabasePool::Postgres(p) => {
            super::library_pg::insert_track(
                p,
                id,
                title,
                album_id,
                artist_id,
                disc_num,
                track_num,
                duration_secs,
                file_path,
                file_hash,
                source_id,
                file_size,
                bitrate,
                sample_rate,
                cover,
                lyrics,
                track_gain,
                track_peak,
                tags,
            )
            .await
        }
    }
}

pub async fn track_exists_by_path(pool: &DatabasePool, file_path: &str) -> anyhow::Result<bool> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::track_exists_by_path(p, file_path).await,
        DatabasePool::Postgres(p) => super::library_pg::track_exists_by_path(p, file_path).await,
    }
}

pub async fn track_exists_by_fingerprint(
    pool: &DatabasePool,
    fingerprint: &str,
) -> anyhow::Result<Option<String>> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_sq::track_exists_by_fingerprint(p, fingerprint).await
        }
        DatabasePool::Postgres(p) => {
            super::library_pg::track_exists_by_fingerprint(p, fingerprint).await
        }
    }
}

/// Map the fingerprints of rows sitting at `paths` to the track id that owns
/// each one, so stale rows can be dropped by id rather than by path.
#[tracing::instrument(
    name = "db.library.fingerprint_ids_of",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "fingerprint_ids_of"),
    err
)]
pub async fn fingerprint_ids_of(
    pool: &DatabasePool,
    paths: &std::collections::HashSet<String>,
) -> anyhow::Result<std::collections::HashMap<String, String>> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::fingerprint_ids_of(p, paths).await,
        DatabasePool::Postgres(p) => super::library_pg::fingerprint_ids_of(p, paths).await,
    }
}

pub async fn insert_fingerprint(
    pool: &DatabasePool,
    track_id: &str,
    fingerprint: &str,
    acoust_id: Option<&str>,
) -> anyhow::Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_sq::insert_fingerprint(p, track_id, fingerprint, acoust_id).await
        }
        DatabasePool::Postgres(p) => {
            super::library_pg::insert_fingerprint(p, track_id, fingerprint, acoust_id).await
        }
    }
}

#[tracing::instrument(
    name = "db.library.all_track_file_paths",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "all_track_file_paths"),
    err
)]
pub async fn all_track_file_paths(pool: &DatabasePool) -> anyhow::Result<Vec<String>> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::all_track_file_paths(p).await,
        DatabasePool::Postgres(p) => super::library_pg::all_track_file_paths(p).await,
    }
}

#[tracing::instrument(
    name = "db.library.all_track_source_keys",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "all_track_source_keys"),
    err
)]
pub async fn all_track_source_keys(
    pool: &DatabasePool,
) -> anyhow::Result<Vec<(String, String, String)>> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::all_track_source_keys(p).await,
        DatabasePool::Postgres(p) => super::library_pg::all_track_source_keys(p).await,
    }
}

#[tracing::instrument(
    name = "db.library.track_id_by_file_path",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "track_id_by_file_path"),
    err
)]
pub async fn track_id_by_file_path(
    pool: &DatabasePool,
    file_path: &str,
) -> anyhow::Result<Option<String>> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::track_id_by_file_path(p, file_path).await,
        DatabasePool::Postgres(p) => super::library_pg::track_id_by_file_path(p, file_path).await,
    }
}

pub async fn delete_track_by_id(pool: &DatabasePool, track_id: &str) -> anyhow::Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::delete_track_by_id(p, track_id).await,
        DatabasePool::Postgres(p) => super::library_pg::delete_track_by_id(p, track_id).await,
    }
}

pub async fn delete_track_by_id_in_source(
    pool: &DatabasePool,
    track_id: &str,
    source_id: &str,
) -> anyhow::Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_sq::delete_track_by_id_in_source(p, track_id, source_id).await
        }
        DatabasePool::Postgres(p) => {
            super::library_pg::delete_track_by_id_in_source(p, track_id, source_id).await
        }
    }
}

pub async fn delete_track_by_file_path(pool: &DatabasePool, file_path: &str) -> anyhow::Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::delete_track_by_file_path(p, file_path).await,
        DatabasePool::Postgres(p) => {
            super::library_pg::delete_track_by_file_path(p, file_path).await
        }
    }
}

#[tracing::instrument(
    name = "db.library.delete_all_library",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "delete_all_library"),
    err
)]
pub async fn delete_all_library(pool: &DatabasePool) -> anyhow::Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::delete_all_library(p).await,
        DatabasePool::Postgres(p) => super::library_pg::delete_all_library(p).await,
    }
}

#[tracing::instrument(
    name = "db.library.list_tracks",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "list_tracks"),
    err
)]
pub async fn list_tracks(
    pool: &DatabasePool,
    album_id: Option<&str>,
) -> anyhow::Result<Vec<TrackInfo>> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::list_tracks(p, album_id).await,
        DatabasePool::Postgres(p) => super::library_pg::list_tracks(p, album_id).await,
    }
}

#[tracing::instrument(
    name = "db.library.list_albums",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "list_albums"),
    err
)]
pub async fn list_albums(
    pool: &DatabasePool,
    artist_id: Option<&str>,
    album_id: Option<&str>,
) -> anyhow::Result<Vec<AlbumInfo>> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::list_albums(p, artist_id, album_id).await,
        DatabasePool::Postgres(p) => super::library_pg::list_albums(p, artist_id, album_id).await,
    }
}

#[tracing::instrument(
    name = "db.library.get_album_cover",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "get_album_cover"),
    err
)]
pub async fn get_album_cover(
    pool: &DatabasePool,
    album_id: &str,
) -> anyhow::Result<Option<Vec<u8>>> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::get_album_cover(p, album_id).await,
        DatabasePool::Postgres(p) => super::library_pg::get_album_cover(p, album_id).await,
    }
}

#[tracing::instrument(
    name = "db.library.get_track_cover",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "get_track_cover"),
    err
)]
pub async fn get_track_cover(
    pool: &DatabasePool,
    track_id: &str,
) -> anyhow::Result<Option<Vec<u8>>> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::get_track_cover(p, track_id).await,
        DatabasePool::Postgres(p) => super::library_pg::get_track_cover(p, track_id).await,
    }
}

#[tracing::instrument(
    name = "db.library.list_artists",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "list_artists"),
    err
)]
pub async fn list_artists(pool: &DatabasePool) -> anyhow::Result<Vec<ArtistInfo>> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::list_artists(p).await,
        DatabasePool::Postgres(p) => super::library_pg::list_artists(p).await,
    }
}

#[tracing::instrument(
    name = "db.library.list_playlists",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "list_playlists"),
    err
)]
pub async fn list_playlists(pool: &DatabasePool) -> anyhow::Result<Vec<PlaylistInfo>> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::list_playlists(p).await,
        DatabasePool::Postgres(p) => super::library_pg::list_playlists(p).await,
    }
}

#[tracing::instrument(
    name = "db.library.create_playlist",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "create_playlist"),
    err
)]
pub async fn create_playlist(
    pool: &DatabasePool,
    user_id: &str,
    name: &str,
) -> anyhow::Result<String> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::create_playlist(p, user_id, name).await,
        DatabasePool::Postgres(p) => super::library_pg::create_playlist(p, user_id, name).await,
    }
}

#[tracing::instrument(
    name = "db.library.delete_playlist",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "delete_playlist"),
    err
)]
pub async fn delete_playlist(pool: &DatabasePool, playlist_id: &str) -> anyhow::Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::delete_playlist(p, playlist_id).await,
        DatabasePool::Postgres(p) => super::library_pg::delete_playlist(p, playlist_id).await,
    }
}

#[tracing::instrument(
    name = "db.library.get_playlist_tracks",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "get_playlist_tracks"),
    err
)]
pub async fn get_playlist_tracks(
    pool: &DatabasePool,
    playlist_id: &str,
) -> anyhow::Result<Vec<TrackInfo>> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::get_playlist_tracks(p, playlist_id).await,
        DatabasePool::Postgres(p) => super::library_pg::get_playlist_tracks(p, playlist_id).await,
    }
}

#[tracing::instrument(
    name = "db.library.add_track_to_playlist",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "add_track_to_playlist"),
    err
)]
pub async fn add_track_to_playlist(
    pool: &DatabasePool,
    playlist_id: &str,
    track_id: &str,
) -> anyhow::Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_sq::add_track_to_playlist(p, playlist_id, track_id).await
        }
        DatabasePool::Postgres(p) => {
            super::library_pg::add_track_to_playlist(p, playlist_id, track_id).await
        }
    }
}

#[tracing::instrument(
    name = "db.library.remove_track_from_playlist",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "remove_track_from_playlist"),
    err
)]
pub async fn remove_track_from_playlist(
    pool: &DatabasePool,
    playlist_id: &str,
    track_id: &str,
) -> anyhow::Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_sq::remove_track_from_playlist(p, playlist_id, track_id).await
        }
        DatabasePool::Postgres(p) => {
            super::library_pg::remove_track_from_playlist(p, playlist_id, track_id).await
        }
    }
}

#[tracing::instrument(
    name = "db.library.list_tracks_by_source",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "list_tracks_by_source"),
    err
)]
pub async fn list_tracks_by_source(
    pool: &DatabasePool,
    source_id: &str,
) -> anyhow::Result<Vec<TrackInfo>> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::list_tracks_by_source(p, source_id).await,
        DatabasePool::Postgres(p) => super::library_pg::list_tracks_by_source(p, source_id).await,
    }
}

#[tracing::instrument(
    name = "db.library.get_album_mbid",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "get_album_mbid"),
    err
)]
pub async fn get_album_mbid(pool: &DatabasePool, album_id: &str) -> anyhow::Result<Option<String>> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::get_album_mbid(p, album_id).await,
        DatabasePool::Postgres(p) => super::library_pg::get_album_mbid(p, album_id).await,
    }
}

#[tracing::instrument(
    name = "db.library.list_unidentified_tracks",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "list_unidentified_tracks"),
    err
)]
pub async fn list_unidentified_tracks(
    pool: &DatabasePool,
    source_id: Option<&str>,
) -> anyhow::Result<Vec<TrackInfo>> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::list_unidentified_tracks(p, source_id).await,
        DatabasePool::Postgres(p) => {
            super::library_pg::list_unidentified_tracks(p, source_id).await
        }
    }
}

pub async fn lookup_fingerprint_by_id(
    pool: &DatabasePool,
    track_id: &str,
) -> anyhow::Result<Option<(String, f64)>> {
    match pool {
        DatabasePool::Sqlite(p) => super::library_sq::lookup_fingerprint_by_id(p, track_id).await,
        DatabasePool::Postgres(p) => super::library_pg::lookup_fingerprint_by_id(p, track_id).await,
    }
}

#[tracing::instrument(
    name = "db.library.update_track",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "update_track"),
    err
)]
pub async fn update_track(
    pool: &DatabasePool,
    track_id: &str,
    title: &str,
    artists: &[(String, Option<String>, Option<String>)],
    album_title: &str,
    album_artists: &[(String, Option<String>, Option<String>)],
    album_meta: &AlbumWriteMeta,
    track_meta: &TrackTagMeta,
    track_num: Option<i32>,
    disc_num: Option<i32>,
    lyrics: Option<&str>,
    cover: Option<&[u8]>,
    new_file_path: Option<&str>,
    genres: Option<&[String]>,
) -> anyhow::Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_sq::update_track(
                p,
                track_id,
                title,
                artists,
                album_title,
                album_artists,
                album_meta,
                track_meta,
                track_num,
                disc_num,
                lyrics,
                cover,
                new_file_path,
                genres,
            )
            .await
        }
        DatabasePool::Postgres(p) => {
            super::library_pg::update_track(
                p,
                track_id,
                title,
                artists,
                album_title,
                album_artists,
                album_meta,
                track_meta,
                track_num,
                disc_num,
                lyrics,
                cover,
                new_file_path,
                genres,
            )
            .await
        }
    }
}

/// Persist a track's new on-disk location after a rename/move. Only the
/// `file_path` column is touched.
pub async fn set_track_file_path(
    pool: &DatabasePool,
    track_id: &str,
    new_file_path: &str,
) -> anyhow::Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_sq::set_track_file_path(p, track_id, new_file_path).await
        }
        DatabasePool::Postgres(p) => {
            super::library_pg::set_track_file_path(p, track_id, new_file_path).await
        }
    }
}

/// Refresh a track's stored SHA-256 after its on-disk bytes changed (e.g. a
/// tag write reused the file without a rescan). Matches both id and path so a
/// replacement row cannot inherit the old write's hash.
pub async fn update_file_hash_by_track_path(
    pool: &DatabasePool,
    track_id: &str,
    file_path: &str,
    file_hash: &str,
) -> anyhow::Result<bool> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_sq::update_file_hash_by_track_path(p, track_id, file_path, file_hash)
                .await
        }
        DatabasePool::Postgres(p) => {
            super::library_pg::update_file_hash_by_track_path(p, track_id, file_path, file_hash)
                .await
        }
    }
}

/// Apply a full tag-editor edit to an existing library track row.
pub async fn update_track_tags_from_audio_tag(
    pool: &DatabasePool,
    track_id: &str,
    expected_file_path: &str,
    tag: &crate::audio::tags::AudioTag,
    clear_cover: bool,
) -> anyhow::Result<bool> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_sq::update_track_tags_from_audio_tag(
                p,
                track_id,
                expected_file_path,
                tag,
                clear_cover,
            )
            .await
        }
        DatabasePool::Postgres(p) => {
            super::library_pg::update_track_tags_from_audio_tag(
                p,
                track_id,
                expected_file_path,
                tag,
                clear_cover,
            )
            .await
        }
    }
}

/// Sync an edited tag set to the library row matching `file_path`. Returns
/// `Ok(false)` when no library row matches (the caller should skip silently).
#[tracing::instrument(
    name = "db.library.sync_track_tags_by_file_path",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "sync_track_tags_by_file_path"),
    err
)]
pub async fn sync_track_tags_by_file_path(
    pool: &DatabasePool,
    file_path: &str,
    tag: &crate::audio::tags::AudioTag,
    clear_cover: bool,
) -> anyhow::Result<bool> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_sq::sync_track_tags_by_file_path(p, file_path, tag, clear_cover).await
        }
        DatabasePool::Postgres(p) => {
            super::library_pg::sync_track_tags_by_file_path(p, file_path, tag, clear_cover).await
        }
    }
}

#[tracing::instrument(
    name = "db.library.delete_tracks_by_source_id",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "delete_tracks_by_source_id"),
    err
)]
pub async fn delete_tracks_by_source_id(
    pool: &DatabasePool,
    source_id: &str,
) -> anyhow::Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_sq::delete_tracks_by_source_id(p, source_id).await
        }
        DatabasePool::Postgres(p) => {
            super::library_pg::delete_tracks_by_source_id(p, source_id).await
        }
    }
}

#[derive(Debug)]
pub enum DeleteTrackError {
    NotFound(String),
    Forbidden(String),
    ReadOnly(String),
    SourceConflict(String),
    PartialDeletion(String),
    RemoteDeleteUnknown(String),
}

impl std::fmt::Display for DeleteTrackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(message)
            | Self::Forbidden(message)
            | Self::ReadOnly(message)
            | Self::SourceConflict(message)
            | Self::PartialDeletion(message)
            | Self::RemoteDeleteUnknown(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for DeleteTrackError {}

fn partial_deletion_error(
    track_id: &str,
    source: &crate::signals::library::LibrarySourceInfo,
    cause: impl std::fmt::Display,
) -> anyhow::Error {
    anyhow::Error::new(DeleteTrackError::PartialDeletion(format!(
        "Partial deletion for track '{track_id}' from source '{}': remote deletion succeeded but deletion did not complete: {cause}",
        source.name
    )))
}

fn partial_absent_deletion_error(
    track_id: &str,
    source: &crate::signals::library::LibrarySourceInfo,
    cause: impl std::fmt::Display,
) -> anyhow::Error {
    anyhow::Error::new(DeleteTrackError::PartialDeletion(format!(
        "Partial deletion for track '{track_id}' from source '{}': remote copies were confirmed absent but deletion did not complete: {cause}",
        source.name
    )))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedTrackInstance {
    pub file_path: String,
    pub file_hash: Option<String>,
    pub added_at: String,
}

impl ExpectedTrackInstance {
    fn matches(&self, target: &super::library_source::TrackDeleteTarget) -> bool {
        self.file_path == target.file_path
            && self.file_hash == target.file_hash
            && self.added_at == target.added_at
    }
}

fn validate_expected_instance(
    track_id: &str,
    expected: Option<&ExpectedTrackInstance>,
    target: &super::library_source::TrackDeleteTarget,
) -> anyhow::Result<()> {
    if let Some(expected) = expected
        && !expected.matches(target)
    {
        return Err(anyhow::Error::new(DeleteTrackError::SourceConflict(
            format!("Track {track_id} instance changed before deletion"),
        )));
    }
    Ok(())
}

/// Revalidate the caller, source rules, and track row while the source
/// mutation guard is held.
async fn validate_track_delete_state(
    pool: &DatabasePool,
    source: &crate::signals::library::LibrarySourceInfo,
    user_id: &str,
    track_id: &str,
    master_key: &KeyBytes,
) -> anyhow::Result<super::library_source::TrackDeleteTarget> {
    let role = super::account::get_user_role(pool, user_id)
        .await?
        .ok_or_else(|| {
            anyhow::Error::new(DeleteTrackError::Forbidden(format!(
                "User {user_id} not found"
            )))
        })?;
    if !super::library_source::can_access_source(
        &source.owner_id,
        user_id,
        &role,
        &source.access_rule,
    ) {
        return Err(anyhow::Error::new(DeleteTrackError::Forbidden(format!(
            "User {user_id} does not have access to track {track_id}"
        ))));
    }
    if source.rules.read_only {
        return Err(anyhow::Error::new(DeleteTrackError::ReadOnly(format!(
            "Library source '{}' is read-only",
            source.name
        ))));
    }
    super::library_source::get_track_delete_target(pool, track_id, master_key)
        .await?
        .filter(|target| target.source.id == source.id)
        .ok_or_else(|| {
            anyhow::Error::new(DeleteTrackError::NotFound(format!(
                "Track {track_id} not found or has no source"
            )))
        })
}

/// Deletes a single track after verifying the requesting user can access its
/// source. Physical deletion happens on the source itself , then the
/// library row (and its related rows) are removed.
///
/// `context` is the live app context handle: sources that derive paths from
/// the global naming pattern (tawai) read it from the config at every use.
#[tracing::instrument(
    name = "db.library.delete_track",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "delete_track"),
    err
)]
pub async fn delete_track(
    pool: &DatabasePool,
    client: &reqwest::Client,
    user_id: &str,
    track_id: &str,
    expected_source_id: Option<&str>,
    propagate: bool,
    master_key: &KeyBytes,
    context: Weak<AppContext>,
) -> anyhow::Result<()> {
    delete_track_expecting_instance(
        pool,
        client,
        user_id,
        track_id,
        expected_source_id,
        None,
        propagate,
        master_key,
        context,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn delete_track_expecting_instance(
    pool: &DatabasePool,
    client: &reqwest::Client,
    user_id: &str,
    track_id: &str,
    expected_source_id: Option<&str>,
    expected_instance: Option<&ExpectedTrackInstance>,
    propagate: bool,
    master_key: &KeyBytes,
    context: Weak<AppContext>,
) -> anyhow::Result<()> {
    let initial_target = super::library_source::get_track_delete_target(pool, track_id, master_key)
        .await?
        .ok_or_else(|| {
            anyhow::Error::new(DeleteTrackError::NotFound(format!(
                "Track {track_id} not found or has no source"
            )))
        })?;
    validate_expected_instance(track_id, expected_instance, &initial_target)?;
    let initial_source = initial_target.source;
    if let Some(expected_source_id) = expected_source_id
        && initial_source.id != expected_source_id
    {
        return Err(anyhow::Error::new(DeleteTrackError::SourceConflict(
            format!("Track {track_id} not found in source {expected_source_id}"),
        )));
    }

    let role = super::account::get_user_role(pool, user_id)
        .await?
        .ok_or_else(|| {
            anyhow::Error::new(DeleteTrackError::Forbidden(format!(
                "User {user_id} not found"
            )))
        })?;

    if !super::library_source::can_access_source(
        &initial_source.owner_id,
        user_id,
        &role,
        &initial_source.access_rule,
    ) {
        return Err(anyhow::Error::new(DeleteTrackError::Forbidden(format!(
            "User {user_id} does not have access to track {track_id}"
        ))));
    }

    if initial_source.rules.read_only {
        return Err(anyhow::Error::new(DeleteTrackError::ReadOnly(format!(
            "Library source '{}' is read-only",
            initial_source.name
        ))));
    }

    let parser =
        crate::libsources::get_parser(&initial_source.source_type, client.clone(), context);

    let mutation_guard =
        match super::library_source::guard_source_mutation(pool, &initial_source, master_key).await
        {
            Ok(guard) => guard,
            Err(super::library_source::SourceMutationError::ReadOnly(message)) => {
                return Err(anyhow::Error::new(DeleteTrackError::ReadOnly(message)));
            }
            Err(e) => return Err(e.into()),
        };
    let mut source = mutation_guard.source().clone();
    let mut target =
        validate_track_delete_state(pool, &source, user_id, track_id, master_key).await?;
    validate_expected_instance(track_id, expected_instance, &target)?;
    let forward_remote = propagate && source.rules.propagate_deletes;

    let mut mutation_guard = Some(mutation_guard);
    let mut remote_deleted = false;
    if forward_remote && matches!(source.source_type.as_str(), "tawai" | "jellyfin") {
        let peer_source = source.clone();
        let handed_off_target = target.clone();
        let peer_file_path = handed_off_target.file_path.clone();
        drop(mutation_guard.take());

        match peer_source.source_type.as_str() {
            "tawai" => {
                if let Some(crate::libsources::SourceParser::Tawai(tawai)) = parser.as_ref() {
                    match tawai
                        .propagate_remote_delete(
                            Some(track_id),
                            Some(&peer_source.id),
                            &peer_source.urls,
                        )
                        .await
                    {
                        Ok(summary) => {
                            remote_deleted = summary.deleted_peers() > 0;
                        }
                        Err(e) => {
                            let progress = e.downcast_ref::<
                                crate::libsources::tawai::PropagateRemoteDeleteError,
                            >();
                            if progress.is_some_and(|err| err.completed_deleted() > 0) {
                                return Err(partial_deletion_error(track_id, &peer_source, e));
                            }
                            if progress.is_some_and(|err| err.outcome_unknown()) {
                                return Err(anyhow::Error::new(
                                    DeleteTrackError::RemoteDeleteUnknown(format!(
                                        "Remote deletion outcome for track '{track_id}' from source '{}' is unknown; recheck peer state: {e}",
                                        peer_source.name
                                    )),
                                ));
                            }
                            if progress.is_some_and(|err| err.completed_absent() > 0) {
                                return Err(partial_absent_deletion_error(
                                    track_id,
                                    &peer_source,
                                    e,
                                ));
                            }
                            return Err(e);
                        }
                    }
                }
            }
            "jellyfin" => {
                let mut resolver = crate::libsources::SourceUrlResolver::new();
                let url = resolver
                    .resolve(&peer_source.urls, Some(client), Some(&peer_file_path))
                    .await
                    .map_err(|e| {
                        anyhow::anyhow!("failed to resolve source URL for remote delete: {e}")
                    })?;
                if let Some(parser) = parser.as_ref() {
                    parser
                        .delete(
                            pool,
                            &peer_file_path,
                            Some(track_id),
                            Some(&peer_source.id),
                            &url,
                            &peer_source.urls,
                            crate::libsources::DeleteOptions {
                                propagate_remote: true,
                                delete_local_file: false,
                            },
                        )
                        .await?;
                    remote_deleted = true;
                }
            }
            _ => {}
        }

        let guard = match super::library_source::guard_source_mutation(
            pool,
            &peer_source,
            master_key,
        )
        .await
        {
            Ok(guard) => guard,
            Err(super::library_source::SourceMutationError::ReadOnly(message)) => {
                if remote_deleted {
                    return Err(partial_deletion_error(track_id, &peer_source, message));
                }
                return Err(anyhow::Error::new(DeleteTrackError::ReadOnly(message)));
            }
            Err(e) => {
                if remote_deleted {
                    return Err(partial_deletion_error(track_id, &peer_source, e));
                }
                return Err(e.into());
            }
        };
        source = guard.source().clone();
        target =
            match validate_track_delete_state(pool, &source, user_id, track_id, master_key).await {
                Ok(target) => target,
                Err(e) => {
                    if remote_deleted {
                        return Err(partial_deletion_error(track_id, &source, e));
                    }
                    return Err(e);
                }
            };
        if let Err(e) = validate_expected_instance(track_id, expected_instance, &target) {
            if remote_deleted {
                return Err(partial_deletion_error(track_id, &source, e));
            }
            return Err(e);
        }
        if !handed_off_target.same_track_instance(&target) {
            let cause = format!(
                "track '{track_id}' was replaced while remote deletion was in progress; preserved replacement at '{}'",
                target.file_path
            );
            if remote_deleted {
                return Err(partial_deletion_error(track_id, &source, cause));
            }
            return Err(anyhow::Error::new(DeleteTrackError::SourceConflict(cause)));
        }
        mutation_guard = Some(guard);
    }

    let _mutation_guard = mutation_guard.expect("guard held for local mutation");

    let local_result: anyhow::Result<()> = async {
        let mut delete_step_completed = false;
        if let Some(parser) = parser {
            parser
                .delete(
                    pool,
                    &target.file_path,
                    Some(track_id),
                    Some(&source.id),
                    "",
                    &source.urls,
                    crate::libsources::DeleteOptions {
                        propagate_remote: false,
                        delete_local_file: true,
                    },
                )
                .await?;
            delete_step_completed = true;
        }

        if let Err(e) = delete_track_by_id_in_source(pool, track_id, &source.id).await {
            if delete_step_completed && !remote_deleted {
                return Err(anyhow::Error::new(DeleteTrackError::PartialDeletion(format!(
                    "Partial deletion for track '{track_id}' from source '{}': deletion step completed but catalog row cleanup failed: {e}",
                    source.name
                ))));
            }
            return Err(e);
        }
        Ok(())
    }
    .await;
    if let Err(e) = local_result {
        if remote_deleted {
            return Err(partial_deletion_error(track_id, &source, e));
        }
        return Err(e);
    }
    Ok(())
}

pub async fn insert_track_artists(
    pool: &DatabasePool,
    track_id: &str,
    artist_ids: &[String],
) -> anyhow::Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_sq::insert_track_artists(p, track_id, artist_ids).await
        }
        DatabasePool::Postgres(p) => {
            super::library_pg::insert_track_artists(p, track_id, artist_ids).await
        }
    }
}

pub async fn insert_album_artists(
    pool: &DatabasePool,
    album_id: &str,
    artist_ids: &[String],
) -> anyhow::Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_sq::insert_album_artists(p, album_id, artist_ids).await
        }
        DatabasePool::Postgres(p) => {
            super::library_pg::insert_album_artists(p, album_id, artist_ids).await
        }
    }
}

#[tracing::instrument(
    name = "db.library.reorder_playlist_tracks",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "reorder_playlist_tracks"),
    err
)]
pub async fn reorder_playlist_tracks(
    pool: &DatabasePool,
    playlist_id: &str,
    track_ids: &[String],
) -> anyhow::Result<()> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_sq::reorder_playlist_tracks(p, playlist_id, track_ids).await
        }
        DatabasePool::Postgres(p) => {
            super::library_pg::reorder_playlist_tracks(p, playlist_id, track_ids).await
        }
    }
}

#[tracing::instrument(
    name = "db.library.find_or_create_collection",
    skip_all,
    fields(db.system = pool.kind(), db.operation.name = "find_or_create_collection"),
    err
)]
pub async fn find_or_create_collection(
    pool: &DatabasePool,
    name: &str,
    description: &str,
    user_id: &str,
) -> anyhow::Result<String> {
    match pool {
        DatabasePool::Sqlite(p) => {
            super::library_sq::find_or_create_collection(p, name, description, user_id).await
        }
        DatabasePool::Postgres(p) => {
            super::library_pg::find_or_create_collection(p, name, description, user_id).await
        }
    }
}
