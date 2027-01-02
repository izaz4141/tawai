use anyhow::Result;
use sqlx::{Row, SqlitePool};

use super::library::{AlbumWriteMeta, PlaybackTrackSnapshot, TrackTagMeta};
use crate::audio::tags::{AudioTag, derive_sort_name};
use crate::libsources::rule::SourceRules;
use crate::signals::library::{AlbumInfo, ArtistInfo, PlaylistInfo, TrackInfo};
use nadeko_core::helper::sha256_hex;

pub async fn lookup_track(pool: &SqlitePool, track_id: &str) -> Result<Option<TrackInfo>> {
    let row = sqlx::query(
        r#"SELECT t.id, t.title, t.album_id, COALESCE(a.title, 'Unknown Album') AS album_title,
                  ar.name AS artists_string,
                  t.track_num, t.disc_num, t.duration_secs, t.file_path, t.file_size,
t.bitrate, t.mbid_recording, t.mbid_track, t.isrc, t.comment, t.copyright, t.encoder, t.script, t.lyrics, t.track_gain, t.track_peak,
                   a.date AS release_date,
                   ar.mbid AS artist_mbid, a.release_mbid AS release_mbid,
                   ls.name AS source, ls.source_type AS source_type, t.cover,
                   (SELECT GROUP_CONCAT(g.name, '||') FROM track_genres tg JOIN genres g ON tg.genre_id = g.id WHERE tg.track_id = t.id) AS genres
            FROM tracks t
            JOIN albums a ON t.album_id = a.id
            JOIN artists ar ON t.artist_id = ar.id
            JOIN library_sources ls ON t.source_id = ls.id
            WHERE t.id = ?"#,
    )
    .bind(track_id)
    .fetch_optional(pool)
    .await?;

    if let Some(row) = row {
        let mut info = map_track_row(row);
        info.artists = get_track_artists(pool, &info.id).await?;
        Ok(Some(info))
    } else {
        Ok(None)
    }
}

pub async fn lookup_track_with_rules(
    pool: &SqlitePool,
    track_id: &str,
) -> Result<Option<(TrackInfo, SourceRules)>> {
    let row = sqlx::query(
        r#"SELECT t.id, t.title, t.album_id, COALESCE(a.title, 'Unknown Album') AS album_title,
                  ar.name AS artists_string,
                  t.track_num, t.disc_num, t.duration_secs, t.file_path, t.file_size,
t.bitrate, t.mbid_recording, t.mbid_track, t.isrc, t.comment, t.copyright, t.encoder, t.script, t.lyrics, t.track_gain, t.track_peak,
                   a.date AS release_date,
                   ar.mbid AS artist_mbid, a.release_mbid AS release_mbid,
                   ls.name AS source, ls.source_type AS source_type, ls.rules AS source_rules, t.cover,
                   (SELECT GROUP_CONCAT(g.name, '||') FROM track_genres tg JOIN genres g ON tg.genre_id = g.id WHERE tg.track_id = t.id) AS genres
            FROM tracks t
            JOIN albums a ON t.album_id = a.id
            JOIN artists ar ON t.artist_id = ar.id
            JOIN library_sources ls ON t.source_id = ls.id
            WHERE t.id = ?"#,
    )
    .bind(track_id)
    .fetch_optional(pool)
    .await?;

    if let Some(row) = row {
        let source_type: String = row.get("source_type");
        let rules_json: String = row.get("source_rules");
        let mut info = map_track_row(row);
        info.artists = get_track_artists(pool, &info.id).await?;
        Ok(Some((
            info,
            SourceRules::parse_for(&source_type, &rules_json),
        )))
    } else {
        Ok(None)
    }
}

pub async fn lookup_track_with_rules_and_record_playback(
    pool: &SqlitePool,
    user_id: &str,
    track_id: &str,
    source: &str,
) -> Result<Option<PlaybackTrackSnapshot>> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let row = sqlx::query(
        r#"SELECT t.id, t.title, t.album_id, COALESCE(a.title, 'Unknown Album') AS album_title,
                  ar.name AS artists_string,
                  t.track_num, t.disc_num, t.duration_secs, t.file_path, t.file_size,
t.bitrate, t.mbid_recording, t.mbid_track, t.isrc, t.comment, t.copyright, t.encoder, t.script, t.lyrics, t.track_gain, t.track_peak,
                   a.date AS release_date,
                   ar.mbid AS artist_mbid, a.release_mbid AS release_mbid,
                   ls.name AS source, ls.source_type AS source_type, ls.rules AS source_rules, t.cover,
                   (SELECT GROUP_CONCAT(g.name, '||') FROM track_genres tg JOIN genres g ON tg.genre_id = g.id WHERE tg.track_id = t.id) AS genres
            FROM tracks t
            JOIN albums a ON t.album_id = a.id
            JOIN artists ar ON t.artist_id = ar.id
            JOIN library_sources ls ON t.source_id = ls.id
            WHERE t.id = ?"#,
    )
    .bind(track_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await?;
        return Ok(None);
    };
    let source_type: String = row.get("source_type");
    let rules_json: String = row.get("source_rules");
    let mut info = map_track_row(row);
    let artist_rows = sqlx::query(
        r#"SELECT ar.id, ar.name, ar.sort_name, ar.mbid, ar.thumbnail_url,
                  0 AS album_count,
                  0 AS track_count
           FROM track_artists ta
           JOIN artists ar ON ta.artist_id = ar.id
           WHERE ta.track_id = ?
           ORDER BY ta.artist_id"#,
    )
    .bind(&info.id)
    .fetch_all(&mut *tx)
    .await?;
    info.artists = artist_rows.into_iter().map(map_artist_row).collect();
    let rules = SourceRules::parse_for(&source_type, &rules_json);
    let history_id = if rules.record_history {
        let id = uuid::Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO playback_history (id, user_id, track_id, source) VALUES (?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(user_id)
        .bind(track_id)
        .bind(source)
        .execute(&mut *tx)
        .await?;
        Some(id)
    } else {
        None
    };
    tx.commit().await?;
    Ok(Some(PlaybackTrackSnapshot {
        track: info,
        rules,
        source_type,
        history_id,
    }))
}

pub async fn lookup_track_by_file_path(
    pool: &SqlitePool,
    file_path: &str,
) -> Result<Option<TrackInfo>> {
    let row = sqlx::query(
        r#"SELECT t.id, t.title, t.album_id, COALESCE(a.title, 'Unknown Album') AS album_title,
                  ar.name AS artists_string,
                  t.track_num, t.disc_num, t.duration_secs, t.file_path, t.file_size,
t.bitrate, t.mbid_recording, t.mbid_track, t.isrc, t.comment, t.copyright, t.encoder, t.script, t.lyrics, t.track_gain, t.track_peak,
                   a.date AS release_date,
                   ar.mbid AS artist_mbid, a.release_mbid AS release_mbid,
                   ls.name AS source, ls.source_type AS source_type, t.cover,
                   (SELECT GROUP_CONCAT(g.name, '||') FROM track_genres tg JOIN genres g ON tg.genre_id = g.id WHERE tg.track_id = t.id) AS genres
            FROM tracks t
            JOIN albums a ON t.album_id = a.id
            JOIN artists ar ON t.artist_id = ar.id
            JOIN library_sources ls ON t.source_id = ls.id
            WHERE t.file_path = ?"#,
    )
    .bind(file_path)
    .fetch_optional(pool)
    .await?;

    if let Some(row) = row {
        let mut info = map_track_row(row);
        info.artists = get_track_artists(pool, &info.id).await?;
        Ok(Some(info))
    } else {
        Ok(None)
    }
}

pub async fn list_tracks(pool: &SqlitePool, album_id: Option<&str>) -> Result<Vec<TrackInfo>> {
    let rows = if let Some(aid) = album_id {
        sqlx::query(
            r#"SELECT t.id, t.title, t.album_id, COALESCE(a.title, 'Unknown Album') AS album_title,
                      ar.name AS artists_string,
                      t.track_num, t.disc_num, t.duration_secs, t.file_path, t.file_size,
                       t.bitrate, t.mbid_recording, t.mbid_track, t.isrc, t.comment, t.copyright, t.encoder, t.script, t.lyrics, t.track_gain, t.track_peak,
                       a.date AS release_date,
                       ar.mbid AS artist_mbid, a.release_mbid AS release_mbid,
                      ls.name AS source, ls.source_type AS source_type, t.cover,
                      (SELECT GROUP_CONCAT(g.name, '||') FROM track_genres tg JOIN genres g ON tg.genre_id = g.id WHERE tg.track_id = t.id) AS genres
                FROM tracks t
                JOIN albums a ON t.album_id = a.id
                JOIN artists ar ON t.artist_id = ar.id
                JOIN library_sources ls ON t.source_id = ls.id
                WHERE t.album_id = ?
                ORDER BY t.disc_num, t.track_num"#,
        )
        .bind(aid)
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query(
            r#"SELECT t.id, t.title, t.album_id, COALESCE(a.title, 'Unknown Album') AS album_title,
                      ar.name AS artists_string,
                      t.track_num, t.disc_num, t.duration_secs, t.file_path, t.file_size,
                       t.bitrate, t.mbid_recording, t.mbid_track, t.isrc, t.comment, t.copyright, t.encoder, t.script, t.lyrics, t.track_gain, t.track_peak,
                       a.date AS release_date,
                       ar.mbid AS artist_mbid, a.release_mbid AS release_mbid,
                      ls.name AS source, ls.source_type AS source_type, t.cover,
                      (SELECT GROUP_CONCAT(g.name, '||') FROM track_genres tg JOIN genres g ON tg.genre_id = g.id WHERE tg.track_id = t.id) AS genres
                FROM tracks t
                JOIN albums a ON t.album_id = a.id
                JOIN artists ar ON t.artist_id = ar.id
                JOIN library_sources ls ON t.source_id = ls.id
                ORDER BY ar.name, a.title, t.disc_num, t.track_num"#,
        )
        .fetch_all(pool)
        .await?
    };
    let mut tracks: Vec<TrackInfo> = rows.into_iter().map(|row| map_track_row(row)).collect();
    batch_populate_track_artists(pool, &mut tracks).await?;
    Ok(tracks)
}

pub async fn list_albums(
    pool: &SqlitePool,
    artist_id: Option<&str>,
    album_id: Option<&str>,
) -> Result<Vec<AlbumInfo>> {
    let mut sql = String::from(
        r#"SELECT al.id, al.title, ar.name AS artists_string,
                  al.date, al.cover,
                  al.release_mbid, al.release_group_mbid, al.release_artist_mbid,
                  al.release_country, al.release_type, al.record_label, al.media,
                  al.original_date, al.total_tracks,
                  al.disambiguation, al.total_discs,
                  (SELECT COUNT(*) FROM tracks t WHERE t.album_id = al.id) AS track_count
           FROM albums al
           JOIN artists ar ON al.artist_id = ar.id"#,
    );
    if artist_id.is_some() {
        sql.push_str(" WHERE al.id IN (SELECT album_id FROM album_artists WHERE artist_id = ?)");
    }
    if album_id.is_some() {
        if artist_id.is_some() {
            sql.push_str(" AND al.id = ?");
        } else {
            sql.push_str(" WHERE al.id = ?");
        }
    }
    sql.push_str(" ORDER BY al.date DESC, al.title");

    let mut query = sqlx::query(&sql);
    if let Some(aid) = artist_id {
        query = query.bind(aid);
    }
    if let Some(alb) = album_id {
        query = query.bind(alb);
    }
    let rows = query.fetch_all(pool).await?;
    let mut albums: Vec<AlbumInfo> = rows.into_iter().map(|row| map_album_row(row)).collect();
    batch_populate_album_artists(pool, &mut albums).await?;
    Ok(albums)
}

pub async fn list_artists(pool: &SqlitePool) -> Result<Vec<ArtistInfo>> {
    let rows = sqlx::query(
        r#"SELECT ar.id, ar.name, ar.sort_name, ar.mbid, ar.thumbnail_url,
                  (SELECT COUNT(*) FROM album_artists aa WHERE aa.artist_id = ar.id) AS album_count,
                  (SELECT COUNT(*) FROM track_artists ta WHERE ta.artist_id = ar.id) AS track_count
           FROM artists ar
           ORDER BY COALESCE(ar.sort_name, ar.name)"#,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|row| map_artist_row(row)).collect())
}

pub async fn list_playlists(pool: &SqlitePool) -> Result<Vec<PlaylistInfo>> {
    let rows = sqlx::query(
        r#"SELECT c.id, c.name, c.description, c.is_smart, c.created_at,
                  (SELECT COUNT(*) FROM collection_tracks ct WHERE ct.collection_id = c.id) AS track_count
           FROM collections c
           ORDER BY c.name"#,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|row| map_playlist_row(row)).collect())
}

pub async fn create_playlist(pool: &SqlitePool, user_id: &str, name: &str) -> Result<String> {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO collections (id, user_id, name) VALUES (?, ?, ?)")
        .bind(&id)
        .bind(user_id)
        .bind(name)
        .execute(pool)
        .await?;
    Ok(id)
}

pub async fn delete_playlist(pool: &SqlitePool, playlist_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM collections WHERE id = ?")
        .bind(playlist_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn insert_artist(
    pool: &SqlitePool,
    name: &str,
    sort_name: &str,
    mbid: Option<String>,
) -> Result<String> {
    let existing: Option<String> = sqlx::query_scalar("SELECT id FROM artists WHERE name = ?")
        .bind(name)
        .fetch_optional(pool)
        .await?;

    if let Some(id) = existing {
        sqlx::query("UPDATE artists SET sort_name = ?, mbid = COALESCE(?, mbid), updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?")
            .bind(sort_name)
            .bind(mbid.as_deref())
            .bind(&id)
            .execute(pool)
            .await?;
        return Ok(id);
    }

    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO artists (id, name, sort_name, mbid) VALUES (?, ?, ?, ?)")
        .bind(&id)
        .bind(name)
        .bind(sort_name)
        .bind(mbid.as_deref())
        .execute(pool)
        .await?;
    Ok(id)
}

pub async fn insert_album(
    pool: &SqlitePool,
    title: &str,
    artist_id: &str,
    cover: Option<&[u8]>,
    meta: &AlbumWriteMeta,
) -> Result<String> {
    let existing: Option<String> =
        sqlx::query_scalar("SELECT id FROM albums WHERE title = ? AND artist_id = ?")
            .bind(title)
            .bind(artist_id)
            .fetch_optional(pool)
            .await?;

    if let Some(id) = existing {
        sqlx::query(
            "UPDATE albums SET date = ?, release_mbid = COALESCE(?, release_mbid), release_group_mbid = COALESCE(?, release_group_mbid), release_artist_mbid = COALESCE(?, release_artist_mbid), release_country = COALESCE(?, release_country), release_type = COALESCE(?, release_type), record_label = COALESCE(?, record_label), media = COALESCE(?, media), original_date = COALESCE(?, original_date), disambiguation = COALESCE(?, disambiguation), total_tracks = MAX(?, total_tracks), total_discs = MAX(?, COALESCE(total_discs, 0)), updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
        )
        .bind(meta.date.clone())
        .bind(meta.release_mbid.as_deref())
        .bind(meta.release_group_mbid.as_deref())
        .bind(meta.release_artist_mbid.as_deref())
        .bind(meta.release_country.as_deref())
        .bind(meta.release_type.as_deref())
        .bind(meta.record_label.as_deref())
        .bind(meta.media.as_deref())
        .bind(meta.original_date.as_deref())
        .bind(meta.disambiguation.clone())
        .bind(meta.total_tracks)
        .bind(meta.total_discs)
        .bind(&id)
        .execute(pool)
        .await?;
        return Ok(id);
    }

    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO albums (id, title, artist_id, date, release_mbid, release_group_mbid, release_artist_mbid, release_country, release_type, record_label, media, original_date, disambiguation, total_tracks, total_discs, cover) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(title)
    .bind(artist_id)
    .bind(meta.date.clone())
    .bind(meta.release_mbid.as_deref())
    .bind(meta.release_group_mbid.as_deref())
    .bind(meta.release_artist_mbid.as_deref())
    .bind(meta.release_country.as_deref())
    .bind(meta.release_type.as_deref())
    .bind(meta.record_label.as_deref())
    .bind(meta.media.as_deref())
    .bind(meta.original_date.as_deref())
    .bind(meta.disambiguation.clone())
    .bind(meta.total_tracks)
    .bind(meta.total_discs)
    .bind(cover)
    .execute(pool)
    .await?;
    Ok(id)
}

pub async fn insert_genre(pool: &SqlitePool, name: &str) -> Result<String> {
    let existing: Option<String> = sqlx::query_scalar("SELECT id FROM genres WHERE name = ?")
        .bind(name)
        .fetch_optional(pool)
        .await?;

    if let Some(id) = existing {
        return Ok(id);
    }

    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO genres (id, name) VALUES (?, ?)")
        .bind(&id)
        .bind(name)
        .execute(pool)
        .await?;
    Ok(id)
}

pub async fn insert_track_genre(pool: &SqlitePool, track_id: &str, genre_id: &str) -> Result<()> {
    sqlx::query("INSERT OR IGNORE INTO track_genres (track_id, genre_id) VALUES (?, ?)")
        .bind(track_id)
        .bind(genre_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn update_album_cover(pool: &SqlitePool, album_id: &str, cover: &[u8]) -> Result<()> {
    sqlx::query("UPDATE albums SET cover = ?, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?")
        .bind(cover)
        .bind(album_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Insert a track row.
///
/// `id` is the track's canonical identity when the source can supply one (the
/// remote track id for tawai backups); it is generated locally when `None`.
pub async fn insert_track(
    pool: &SqlitePool,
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
) -> Result<String> {
    let track_id = id
        .map(str::to_string)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    sqlx::query(
        r#"INSERT INTO tracks (id, title, album_id, artist_id, disc_num, track_num,
            duration_secs, file_path, file_hash, source_id, file_size, bitrate, sample_rate, mbid_recording, mbid_track, isrc, comment, copyright, encoder, script, cover, lyrics, track_gain, track_peak)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"#,
    )
    .bind(&track_id)
    .bind(title)
    .bind(album_id)
    .bind(artist_id)
    .bind(disc_num)
    .bind(track_num)
    .bind(duration_secs)
    .bind(file_path)
    .bind(file_hash)
    .bind(source_id)
    .bind(file_size)
    .bind(bitrate)
    .bind(sample_rate)
    .bind(tags.mbid_recording.as_deref())
    .bind(tags.mbid_track.as_deref())
    .bind(tags.isrc.as_deref())
    .bind(tags.comment.as_deref())
    .bind(tags.copyright.as_deref())
    .bind(tags.encoder.as_deref())
    .bind(tags.script.as_deref())
    .bind(cover)
    .bind(lyrics)
    .bind(track_gain)
    .bind(track_peak)
    .execute(pool)
    .await?;
    Ok(track_id)
}

// ---------------------------------------------------------------------------
// Track-artist junction
// ---------------------------------------------------------------------------

pub async fn insert_track_artists(
    pool: &SqlitePool,
    track_id: &str,
    artist_ids: &[String],
) -> Result<()> {
    for aid in artist_ids {
        sqlx::query("INSERT OR IGNORE INTO track_artists (track_id, artist_id) VALUES (?, ?)")
            .bind(track_id)
            .bind(aid)
            .execute(pool)
            .await?;
    }
    Ok(())
}

pub async fn delete_track_artists(pool: &SqlitePool, track_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM track_artists WHERE track_id = ?")
        .bind(track_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn get_track_artists(pool: &SqlitePool, track_id: &str) -> Result<Vec<ArtistInfo>> {
    let rows = sqlx::query(
        r#"SELECT ar.id, ar.name, ar.sort_name, ar.mbid, ar.thumbnail_url,
                  0 AS album_count,
                  0 AS track_count
           FROM track_artists ta
           JOIN artists ar ON ta.artist_id = ar.id
           WHERE ta.track_id = ?
           ORDER BY ta.artist_id"#,
    )
    .bind(track_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(map_artist_row).collect())
}

// ---------------------------------------------------------------------------
// Album-artist junction
// ---------------------------------------------------------------------------

pub async fn insert_album_artists(
    pool: &SqlitePool,
    album_id: &str,
    artist_ids: &[String],
) -> Result<()> {
    for aid in artist_ids {
        sqlx::query("INSERT OR IGNORE INTO album_artists (album_id, artist_id) VALUES (?, ?)")
            .bind(album_id)
            .bind(aid)
            .execute(pool)
            .await?;
    }
    Ok(())
}

pub async fn delete_album_artists(pool: &SqlitePool, album_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM album_artists WHERE album_id = ?")
        .bind(album_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn get_album_artists(pool: &SqlitePool, album_id: &str) -> Result<Vec<ArtistInfo>> {
    let rows = sqlx::query(
        r#"SELECT ar.id, ar.name, ar.sort_name, ar.mbid, ar.thumbnail_url,
                  0 AS album_count,
                  0 AS track_count
           FROM album_artists aa
           JOIN artists ar ON aa.artist_id = ar.id
           WHERE aa.album_id = ?
           ORDER BY aa.artist_id"#,
    )
    .bind(album_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(map_artist_row).collect())
}

// ---------------------------------------------------------------------------
// Batch populate track/album artists (avoids N+1 queries)
// ---------------------------------------------------------------------------

pub async fn batch_populate_track_artists(
    pool: &SqlitePool,
    tracks: &mut [TrackInfo],
) -> Result<()> {
    let ids: Vec<&str> = tracks.iter().map(|t| t.id.as_str()).collect();
    if ids.is_empty() {
        return Ok(());
    }
    let placeholders: Vec<String> = (1..=ids.len()).map(|i| format!("?{}", i)).collect();
    let sql = format!(
        r#"SELECT ta.track_id, ar.id, ar.name, ar.sort_name, ar.mbid, ar.thumbnail_url,
                  0 AS album_count, 0 AS track_count
            FROM track_artists ta
            JOIN artists ar ON ta.artist_id = ar.id
            WHERE ta.track_id IN ({})
            ORDER BY ta.track_id, ta.artist_id"#,
        placeholders.join(",")
    );
    let mut query = sqlx::query(&sql);
    for id in &ids {
        query = query.bind(id);
    }
    let rows = query.fetch_all(pool).await?;

    let mut map: std::collections::HashMap<String, Vec<ArtistInfo>> =
        std::collections::HashMap::new();
    for row in rows {
        let track_id: String = row.get("track_id");
        let artist = map_artist_row(row);
        map.entry(track_id).or_default().push(artist);
    }
    for track in tracks.iter_mut() {
        if let Some(artists) = map.remove(&track.id) {
            track.artists = artists;
        }
    }
    Ok(())
}

pub async fn batch_populate_album_artists(
    pool: &SqlitePool,
    albums: &mut [AlbumInfo],
) -> Result<()> {
    let ids: Vec<&str> = albums.iter().map(|a| a.id.as_str()).collect();
    if ids.is_empty() {
        return Ok(());
    }
    let placeholders: Vec<String> = (1..=ids.len()).map(|i| format!("?{}", i)).collect();
    let sql = format!(
        r#"SELECT aa.album_id, ar.id, ar.name, ar.sort_name, ar.mbid, ar.thumbnail_url,
                  0 AS album_count, 0 AS track_count
            FROM album_artists aa
            JOIN artists ar ON aa.artist_id = ar.id
            WHERE aa.album_id IN ({})
            ORDER BY aa.album_id, aa.artist_id"#,
        placeholders.join(",")
    );
    let mut query = sqlx::query(&sql);
    for id in &ids {
        query = query.bind(id);
    }
    let rows = query.fetch_all(pool).await?;

    let mut map: std::collections::HashMap<String, Vec<ArtistInfo>> =
        std::collections::HashMap::new();
    for row in rows {
        let album_id: String = row.get("album_id");
        let artist = map_artist_row(row);
        map.entry(album_id).or_default().push(artist);
    }
    for album in albums.iter_mut() {
        if let Some(artists) = map.remove(&album.id) {
            album.artists = artists;
        }
    }
    Ok(())
}

pub async fn track_exists_by_path(pool: &SqlitePool, file_path: &str) -> Result<bool> {
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE file_path = ?")
        .bind(file_path)
        .fetch_one(pool)
        .await?;
    Ok(count > 0)
}

pub async fn track_exists_by_fingerprint(
    pool: &SqlitePool,
    fingerprint: &str,
) -> Result<Option<String>> {
    let track_id: Option<String> =
        sqlx::query_scalar("SELECT track_id FROM fingerprints WHERE fingerprint_hash = ?")
            .bind(sha256_hex(fingerprint))
            .fetch_optional(pool)
            .await?;
    Ok(track_id)
}

/// Fingerprints of rows sitting at `paths`, mapped to the **track id** that
/// owns each fingerprint. The id (not the path) is what callers delete by: a
/// path can be shared by more than one row.
pub async fn fingerprint_ids_of(
    pool: &SqlitePool,
    paths: &std::collections::HashSet<String>,
) -> Result<std::collections::HashMap<String, String>> {
    if paths.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let placeholders = paths.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
    let query = format!(
        "SELECT f.fingerprint, t.id FROM fingerprints f \
         INNER JOIN tracks t ON t.id = f.track_id \
         WHERE t.file_path IN ({})",
        placeholders
    );
    let mut q = sqlx::query_as::<_, (String, String)>(&query);
    for p in paths {
        q = q.bind(p);
    }
    let rows: Vec<(String, String)> = q.fetch_all(pool).await?;
    Ok(rows.into_iter().collect())
}

pub async fn insert_fingerprint(
    pool: &SqlitePool,
    track_id: &str,
    fingerprint: &str,
    acoust_id: Option<&str>,
) -> Result<()> {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO fingerprints (id, track_id, fingerprint, fingerprint_hash, acoust_id) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(track_id)
    .bind(fingerprint)
    .bind(sha256_hex(fingerprint))
    .bind(acoust_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn all_track_file_paths(pool: &SqlitePool) -> Result<Vec<String>> {
    let rows: Vec<String> = sqlx::query_scalar("SELECT file_path FROM tracks")
        .fetch_all(pool)
        .await?;
    Ok(rows)
}

/// Every track row keyed by its owning source: `(source_id, track_id, file_path)`.
///
/// Scan detection is scoped per source, so a single pass over the table is
/// grouped in memory instead of running one query per source.
pub async fn all_track_source_keys(pool: &SqlitePool) -> Result<Vec<(String, String, String)>> {
    let rows: Vec<(String, String, String)> =
        sqlx::query_as("SELECT source_id, id, file_path FROM tracks")
            .fetch_all(pool)
            .await?;
    Ok(rows)
}

pub async fn track_source_keys_by_paths(
    pool: &SqlitePool,
    file_paths: &[String],
) -> Result<Vec<(String, String, String)>> {
    if file_paths.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = vec!["?"; file_paths.len()].join(",");
    let sql =
        format!("SELECT source_id, id, file_path FROM tracks WHERE file_path IN ({placeholders})");
    let mut query = sqlx::query_as(&sql);
    for path in file_paths {
        query = query.bind(path);
    }
    let rows = query.fetch_all(pool).await?;
    Ok(rows)
}

pub async fn track_id_by_file_path(pool: &SqlitePool, file_path: &str) -> Result<Option<String>> {
    let id: Option<String> = sqlx::query_scalar("SELECT id FROM tracks WHERE file_path = ?")
        .bind(file_path)
        .fetch_optional(pool)
        .await?;
    Ok(id)
}

pub async fn delete_tracks_by_source_id(pool: &SqlitePool, source_id: &str) -> Result<()> {
    let album_ids: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT album_id FROM tracks WHERE source_id = ? AND album_id IS NOT NULL",
    )
    .bind(source_id)
    .fetch_all(pool)
    .await?;

    let artist_ids: Vec<String> = {
        let mut ids: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT artist_id FROM tracks WHERE source_id = ? AND artist_id IS NOT NULL",
        )
        .bind(source_id)
        .fetch_all(pool)
        .await?;
        ids.extend(sqlx::query_scalar::<_, String>(
            "SELECT DISTINCT artist_id FROM album_artists WHERE album_id IN (SELECT album_id FROM tracks WHERE source_id = ?)",
        )
        .bind(source_id)
        .fetch_all(pool)
        .await?);
        ids.extend(sqlx::query_scalar::<_, String>(
            "SELECT DISTINCT artist_id FROM track_artists WHERE track_id IN (SELECT id FROM tracks WHERE source_id = ?)",
        )
        .bind(source_id)
        .fetch_all(pool)
        .await?);
        ids.sort();
        ids.dedup();
        ids
    };

    // All mutations below run in a single transaction. Deleting tracks cascades
    // via FK to track_genres, track_artists, fingerprints, playback_history and
    // collection_tracks, so thousands of per-track auto-commit writes become a
    // handful of statements with one commit.
    let mut tx = pool.begin().await?;

    sqlx::query("DELETE FROM tracks WHERE source_id = ?")
        .bind(source_id)
        .execute(&mut *tx)
        .await?;

    if !album_ids.is_empty() {
        let placeholders = album_ids.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
        let sql = format!(
            "DELETE FROM albums WHERE id IN ({}) AND NOT EXISTS (SELECT 1 FROM tracks WHERE album_id = albums.id)",
            placeholders
        );
        let mut query = sqlx::query(&sql);
        for id in &album_ids {
            query = query.bind(id);
        }
        query.execute(&mut *tx).await?;
    }

    if !artist_ids.is_empty() {
        let placeholders = artist_ids
            .iter()
            .map(|_| "?")
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            r#"DELETE FROM artists WHERE id IN ({})
               AND NOT EXISTS (SELECT 1 FROM albums WHERE artist_id = artists.id)
               AND NOT EXISTS (SELECT 1 FROM track_artists WHERE artist_id = artists.id)
               AND NOT EXISTS (SELECT 1 FROM album_artists WHERE artist_id = artists.id)"#,
            placeholders
        );
        let mut query = sqlx::query(&sql);
        for id in &artist_ids {
            query = query.bind(id);
        }
        query.execute(&mut *tx).await?;
    }

    sqlx::query("DELETE FROM genres WHERE id NOT IN (SELECT DISTINCT genre_id FROM track_genres)")
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(())
}

pub async fn delete_track_by_file_path(pool: &SqlitePool, file_path: &str) -> Result<()> {
    sqlx::query("DELETE FROM tracks WHERE file_path = ?")
        .bind(file_path)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete_track_by_id(pool: &SqlitePool, track_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM tracks WHERE id = ?")
        .bind(track_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete_track_by_id_in_source(
    pool: &SqlitePool,
    track_id: &str,
    source_id: &str,
) -> Result<()> {
    sqlx::query("DELETE FROM tracks WHERE id = ? AND source_id = ?")
        .bind(track_id)
        .bind(source_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete_all_library(pool: &SqlitePool) -> Result<()> {
    let mut tx = pool.begin().await?;

    sqlx::query("DELETE FROM tracks").execute(&mut *tx).await?;
    sqlx::query("DELETE FROM albums").execute(&mut *tx).await?;
    sqlx::query("DELETE FROM artists").execute(&mut *tx).await?;
    sqlx::query("DELETE FROM genres").execute(&mut *tx).await?;

    tx.commit().await?;
    Ok(())
}

fn map_track_row(row: sqlx::sqlite::SqliteRow) -> TrackInfo {
    TrackInfo {
        id: row.get("id"),
        title: row.get("title"),
        album_id: row.get("album_id"),
        album_title: row.get("album_title"),
        artists: Vec::new(),
        artists_string: row.get("artists_string"),
        track_num: row.get("track_num"),
        disc_num: row.get("disc_num"),
        duration_secs: row.get("duration_secs"),
        file_path: row.get("file_path"),
        file_size: row.get("file_size"),
        bitrate: row.get("bitrate"),
        mbid_recording: row.get("mbid_recording"),
        artist_mbid: row.get("artist_mbid"),
        release_mbid: row.get("release_mbid"),
        lyrics: row.get("lyrics"),
        release_date: row.get("release_date"),
        source: row.get("source"),
        track_gain: row.get("track_gain"),
        track_peak: row.get("track_peak"),
        source_type: row.get("source_type"),
        file_hash: row.try_get("file_hash").ok().flatten(),
        added_at: row.try_get("added_at").ok().flatten().unwrap_or_default(),
        sample_rate: row.try_get("sample_rate").ok().flatten(),
        acoust_id_fingerprint: row.try_get("fingerprint").ok().flatten(),
        acoust_id: row.try_get("acoust_id").ok().flatten(),
        mbid_track: row.try_get("mbid_track").ok().flatten(),
        isrc: row.try_get("isrc").ok().flatten(),
        comment: row.try_get("comment").ok().flatten(),
        copyright: row.try_get("copyright").ok().flatten(),
        encoder: row.try_get("encoder").ok().flatten(),
        script: row.try_get("script").ok().flatten(),
        genres: row
            .get::<Option<String>, _>("genres")
            .unwrap_or_default()
            .split("||")
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .collect(),
    }
}

fn map_album_row(row: sqlx::sqlite::SqliteRow) -> AlbumInfo {
    let title: String = row.get("title");
    AlbumInfo {
        id: row.get("id"),
        sort_name: Some(derive_sort_name(&title)),
        title,
        artists: Vec::new(),
        artists_string: row.get("artists_string"),
        release_date: row.get("date"),
        track_count: row.get("track_count"),
        disambiguation: row.try_get("disambiguation").ok().flatten(),
        release_mbid: row.try_get("release_mbid").ok().flatten(),
        release_group_mbid: row.try_get("release_group_mbid").ok().flatten(),
        release_artist_mbid: row.try_get("release_artist_mbid").ok().flatten(),
        release_country: row.try_get("release_country").ok().flatten(),
        release_type: row.try_get("release_type").ok().flatten(),
        record_label: row.try_get("record_label").ok().flatten(),
        media: row.try_get("media").ok().flatten(),
        original_date: row.try_get("original_date").ok().flatten(),
        total_tracks: row.try_get("total_tracks").unwrap_or(0),
        total_discs: row.try_get("total_discs").unwrap_or(0),
    }
}

fn map_artist_row(row: sqlx::sqlite::SqliteRow) -> ArtistInfo {
    ArtistInfo {
        id: row.get("id"),
        name: row.get("name"),
        sort_name: row.get("sort_name"),
        mbid: row.get("mbid"),
        thumbnail_url: row.get("thumbnail_url"),
        album_count: row.get("album_count"),
        track_count: row.get("track_count"),
    }
}

fn map_playlist_row(row: sqlx::sqlite::SqliteRow) -> PlaylistInfo {
    PlaylistInfo {
        id: row.get("id"),
        name: row.get("name"),
        description: row.get("description"),
        is_smart: row.get::<bool, _>("is_smart"),
        track_count: row.get("track_count"),
        created_at: row.get("created_at"),
    }
}

pub async fn get_album_cover(pool: &SqlitePool, album_id: &str) -> Result<Option<Vec<u8>>> {
    let result: Option<Option<Vec<u8>>> =
        sqlx::query_scalar::<_, Option<Vec<u8>>>("SELECT cover FROM albums WHERE id = ?")
            .bind(album_id)
            .fetch_optional(pool)
            .await?;
    Ok(result.flatten().filter(|b| !b.is_empty()))
}

pub async fn get_track_cover(pool: &SqlitePool, track_id: &str) -> Result<Option<Vec<u8>>> {
    let result: Option<Option<Vec<u8>>> = sqlx::query_scalar::<_, Option<Vec<u8>>>(
        "SELECT COALESCE(t.cover, a.cover) FROM tracks t LEFT JOIN albums a ON t.album_id = a.id WHERE t.id = ?",
    )
    .bind(track_id)
    .fetch_optional(pool)
    .await?;
    Ok(result.flatten().filter(|b| !b.is_empty()))
}

// ---------------------------------------------------------------------------
// Playlist tracks
// ---------------------------------------------------------------------------

pub async fn get_playlist_tracks(pool: &SqlitePool, playlist_id: &str) -> Result<Vec<TrackInfo>> {
    let rows = sqlx::query(
        r#"SELECT t.id, t.title, t.album_id, COALESCE(a.title, 'Unknown Album') AS album_title,
                  ar.name AS artists_string,
                  t.track_num, t.disc_num, t.duration_secs, t.file_path, t.file_size,
t.bitrate, t.mbid_recording, t.mbid_track, t.isrc, t.comment, t.copyright, t.encoder, t.script, t.lyrics, t.track_gain, t.track_peak,
                   a.date AS release_date,
                   ar.mbid AS artist_mbid, a.release_mbid AS release_mbid,
                   ls.name AS source, ls.source_type AS source_type, t.cover,
                   (SELECT GROUP_CONCAT(g.name, '||') FROM track_genres tg JOIN genres g ON tg.genre_id = g.id WHERE tg.track_id = t.id) AS genres
            FROM collection_tracks ct
           JOIN tracks t ON ct.track_id = t.id
           JOIN albums a ON t.album_id = a.id
           JOIN artists ar ON t.artist_id = ar.id
           JOIN library_sources ls ON t.source_id = ls.id
           WHERE ct.collection_id = ?
           ORDER BY ct.position"#,
    )
    .bind(playlist_id)
    .fetch_all(pool)
    .await?;
    let mut tracks: Vec<TrackInfo> = rows.into_iter().map(map_track_row).collect();
    batch_populate_track_artists(pool, &mut tracks).await?;
    Ok(tracks)
}

pub async fn add_track_to_playlist(
    pool: &SqlitePool,
    playlist_id: &str,
    track_id: &str,
) -> Result<()> {
    let max_pos: Option<i32> =
        sqlx::query_scalar("SELECT MAX(position) FROM collection_tracks WHERE collection_id = ?")
            .bind(playlist_id)
            .fetch_optional(pool)
            .await?;
    let next_pos = max_pos.unwrap_or(-1) + 1;

    sqlx::query(
        "INSERT OR IGNORE INTO collection_tracks (collection_id, track_id, position) VALUES (?, ?, ?)",
    )
    .bind(playlist_id)
    .bind(track_id)
    .bind(next_pos)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn remove_track_from_playlist(
    pool: &SqlitePool,
    playlist_id: &str,
    track_id: &str,
) -> Result<()> {
    sqlx::query("DELETE FROM collection_tracks WHERE collection_id = ? AND track_id = ?")
        .bind(playlist_id)
        .bind(track_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn reorder_playlist_tracks(
    pool: &SqlitePool,
    playlist_id: &str,
    track_ids: &[String],
) -> Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM collection_tracks WHERE collection_id = ?")
        .bind(playlist_id)
        .execute(&mut *tx)
        .await?;
    for (i, tid) in track_ids.iter().enumerate() {
        sqlx::query(
            "INSERT INTO collection_tracks (collection_id, track_id, position) VALUES (?, ?, ?)",
        )
        .bind(playlist_id)
        .bind(tid)
        .bind(i as i32)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Identify / Tag Editor
// ---------------------------------------------------------------------------

pub async fn list_tracks_by_source(pool: &SqlitePool, source_id: &str) -> Result<Vec<TrackInfo>> {
    let rows = sqlx::query(
        r#"SELECT t.id, t.title, t.album_id, COALESCE(a.title, 'Unknown Album') AS album_title,
                  ar.name AS artists_string,
                  t.track_num, t.disc_num, t.duration_secs, t.file_path, t.file_size,
t.bitrate, t.mbid_recording, t.mbid_track, t.isrc, t.comment, t.copyright, t.encoder, t.script, t.lyrics, t.track_gain, t.track_peak,
                   a.date AS release_date,
                   ar.mbid AS artist_mbid, a.release_mbid AS release_mbid,
                   ls.name AS source, ls.source_type AS source_type, t.cover,
                   t.file_hash, t.added_at, t.sample_rate,
                   (SELECT f.fingerprint FROM fingerprints f WHERE f.track_id = t.id) AS fingerprint,
                   (SELECT f.acoust_id FROM fingerprints f WHERE f.track_id = t.id) AS acoust_id,
                   (SELECT GROUP_CONCAT(g.name, '||') FROM track_genres tg JOIN genres g ON tg.genre_id = g.id WHERE tg.track_id = t.id) AS genres
            FROM tracks t
            JOIN albums a ON t.album_id = a.id
            JOIN artists ar ON t.artist_id = ar.id
            JOIN library_sources ls ON t.source_id = ls.id
            WHERE t.source_id = ?
           ORDER BY ar.name, a.title, t.disc_num, t.track_num"#,
    )
    .bind(source_id)
    .fetch_all(pool)
    .await?;
    let mut tracks: Vec<TrackInfo> = rows.into_iter().map(map_track_row).collect();
    batch_populate_track_artists(pool, &mut tracks).await?;
    Ok(tracks)
}

pub async fn get_album_mbid(pool: &SqlitePool, album_id: &str) -> Result<Option<String>> {
    let result: Option<String> = sqlx::query_scalar("SELECT release_mbid FROM albums WHERE id = ?")
        .bind(album_id)
        .fetch_optional(pool)
        .await?;
    Ok(result.filter(|s| !s.is_empty()))
}

pub async fn list_unidentified_tracks(
    pool: &SqlitePool,
    source_id: Option<&str>,
) -> Result<Vec<TrackInfo>> {
    let sql = match source_id {
        Some(_) => {
            r#"SELECT t.id, t.title, t.album_id, COALESCE(a.title, 'Unknown Album') AS album_title,
                  ar.name AS artists_string,
                  t.track_num, t.disc_num, t.duration_secs, t.file_path, t.file_size,
t.bitrate, t.mbid_recording, t.mbid_track, t.isrc, t.comment, t.copyright, t.encoder, t.script, t.lyrics, t.track_gain, t.track_peak,
                   a.date AS release_date,
                   ar.mbid AS artist_mbid, a.release_mbid AS release_mbid,
                   ls.name AS source, ls.source_type AS source_type, t.cover,
                   (SELECT GROUP_CONCAT(g.name, '||') FROM track_genres tg JOIN genres g ON tg.genre_id = g.id WHERE tg.track_id = t.id) AS genres
            FROM tracks t
            JOIN albums a ON t.album_id = a.id
            JOIN artists ar ON t.artist_id = ar.id
            JOIN library_sources ls ON t.source_id = ls.id
            WHERE (t.mbid_recording IS NULL OR a.release_mbid IS NULL) AND t.source_id = ?
           ORDER BY ar.name, a.title, t.disc_num, t.track_num"#
        }
        None => {
            r#"SELECT t.id, t.title, t.album_id, COALESCE(a.title, 'Unknown Album') AS album_title,
                  ar.name AS artists_string,
                  t.track_num, t.disc_num, t.duration_secs, t.file_path, t.file_size,
t.bitrate, t.mbid_recording, t.mbid_track, t.isrc, t.comment, t.copyright, t.encoder, t.script, t.lyrics, t.track_gain, t.track_peak,
                   a.date AS release_date,
                   ar.mbid AS artist_mbid, a.release_mbid AS release_mbid,
                   ls.name AS source, ls.source_type AS source_type, t.cover,
                   (SELECT GROUP_CONCAT(g.name, '||') FROM track_genres tg JOIN genres g ON tg.genre_id = g.id WHERE tg.track_id = t.id) AS genres
            FROM tracks t
            JOIN albums a ON t.album_id = a.id
            JOIN artists ar ON t.artist_id = ar.id
            JOIN library_sources ls ON t.source_id = ls.id
            WHERE (t.mbid_recording IS NULL OR a.release_mbid IS NULL)
            ORDER BY ar.name, a.title, t.disc_num, t.track_num"#
        }
    };
    let mut query = sqlx::query(sql);
    if let Some(sid) = source_id {
        query = query.bind(sid);
    }
    let rows = query.fetch_all(pool).await?;
    let mut tracks: Vec<TrackInfo> = rows.into_iter().map(map_track_row).collect();
    batch_populate_track_artists(pool, &mut tracks).await?;
    Ok(tracks)
}

pub async fn lookup_fingerprint_by_id(
    pool: &SqlitePool,
    track_id: &str,
) -> Result<Option<(String, f64)>> {
    let row: Option<(String, f64)> = sqlx::query_as(
        "SELECT f.fingerprint, t.duration_secs AS duration FROM fingerprints f \
         JOIN tracks t ON t.id = f.track_id WHERE f.track_id = ?",
    )
    .bind(track_id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn update_track(
    pool: &SqlitePool,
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
) -> Result<()> {
    let mut tx = pool.begin().await?;

    // Upsert each track artist (name, mbid, sort name).
    let mut artist_ids: Vec<String> = Vec::new();
    for (name, mbid, sort) in artists {
        let id =
            upsert_artist_with_sort_in_tx(&mut *tx, name, sort.as_deref(), mbid.as_deref()).await?;
        artist_ids.push(id);
    }

    // Upsert each album artist.
    let mut album_artist_ids: Vec<String> = Vec::new();
    for (name, mbid, sort) in album_artists {
        let id =
            upsert_artist_with_sort_in_tx(&mut *tx, name, sort.as_deref(), mbid.as_deref()).await?;
        album_artist_ids.push(id);
    }
    let album_artist_id = album_artist_ids
        .first()
        .ok_or_else(|| anyhow::anyhow!("update_track needs at least one album artist"))?;

    // Upsert album. Every extended column is write-if-set (COALESCE), and the
    // totals only ever grow (MAX), matching the scan/import convention.
    let album_id: String = {
        let existing: Option<String> =
            sqlx::query_scalar("SELECT id FROM albums WHERE title = ? AND artist_id = ?")
                .bind(album_title)
                .bind(album_artist_id)
                .fetch_optional(&mut *tx)
                .await?;

        if let Some(id) = existing {
            sqlx::query(
                "UPDATE albums SET date = COALESCE(?, date), release_mbid = COALESCE(?, release_mbid), release_group_mbid = COALESCE(?, release_group_mbid), release_artist_mbid = COALESCE(?, release_artist_mbid), release_country = COALESCE(?, release_country), release_type = COALESCE(?, release_type), record_label = COALESCE(?, record_label), media = COALESCE(?, media), original_date = COALESCE(?, original_date), disambiguation = COALESCE(?, disambiguation), total_tracks = MAX(?, COALESCE(total_tracks, 0)), total_discs = MAX(?, COALESCE(total_discs, 0)), updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
            )
            .bind(album_meta.date.clone())
            .bind(album_meta.release_mbid.as_deref())
            .bind(album_meta.release_group_mbid.as_deref())
            .bind(album_meta.release_artist_mbid.as_deref())
            .bind(album_meta.release_country.as_deref())
            .bind(album_meta.release_type.as_deref())
            .bind(album_meta.record_label.as_deref())
            .bind(album_meta.media.as_deref())
            .bind(album_meta.original_date.as_deref())
            .bind(album_meta.disambiguation.as_deref())
            .bind(album_meta.total_tracks)
            .bind(album_meta.total_discs)
            .bind(&id)
            .execute(&mut *tx)
            .await?;
            id
        } else {
            let id = uuid::Uuid::new_v4().to_string();
            sqlx::query(
                "INSERT INTO albums (id, title, artist_id, date, release_mbid, release_group_mbid, release_artist_mbid, release_country, release_type, record_label, media, original_date, disambiguation, total_tracks, total_discs) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&id)
            .bind(album_title)
            .bind(album_artist_id)
            .bind(album_meta.date.clone())
            .bind(album_meta.release_mbid.as_deref())
            .bind(album_meta.release_group_mbid.as_deref())
            .bind(album_meta.release_artist_mbid.as_deref())
            .bind(album_meta.release_country.as_deref())
            .bind(album_meta.release_type.as_deref())
            .bind(album_meta.record_label.as_deref())
            .bind(album_meta.media.as_deref())
            .bind(album_meta.original_date.as_deref())
            .bind(album_meta.disambiguation.as_deref())
            .bind(album_meta.total_tracks)
            .bind(album_meta.total_discs)
            .execute(&mut *tx)
            .await?;
            id
        }
    };

    // Update track. Every extended column is write-if-set (COALESCE).
    let file_path_update = new_file_path.map(|p| p.to_string());
    sqlx::query(
        r#"UPDATE tracks SET title = ?, album_id = ?, artist_id = ?,
           disc_num = COALESCE(?, disc_num),
           track_num = COALESCE(?, track_num),
           mbid_recording = COALESCE(?, mbid_recording),
           mbid_track = COALESCE(?, mbid_track),
           isrc = COALESCE(?, isrc),
           comment = COALESCE(?, comment),
           copyright = COALESCE(?, copyright),
           script = COALESCE(?, script),
           lyrics = COALESCE(?, lyrics),
           cover = COALESCE(?, cover),
           file_path = COALESCE(?, file_path),
           updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
           WHERE id = ?"#,
    )
    .bind(title)
    .bind(&album_id)
    .bind(artist_ids.first().map(String::as_str))
    .bind(disc_num)
    .bind(track_num)
    .bind(track_meta.mbid_recording.as_deref())
    .bind(track_meta.mbid_track.as_deref())
    .bind(track_meta.isrc.as_deref())
    .bind(track_meta.comment.as_deref())
    .bind(track_meta.copyright.as_deref())
    .bind(track_meta.script.as_deref())
    .bind(lyrics)
    .bind(cover)
    .bind(file_path_update.as_deref())
    .bind(track_id)
    .execute(&mut *tx)
    .await?;

    // Rebuild track-artist links
    sqlx::query("DELETE FROM track_artists WHERE track_id = ?")
        .bind(track_id)
        .execute(&mut *tx)
        .await?;
    for aid in &artist_ids {
        sqlx::query("INSERT OR IGNORE INTO track_artists (track_id, artist_id) VALUES (?, ?)")
            .bind(track_id)
            .bind(aid)
            .execute(&mut *tx)
            .await?;
    }

    // Rebuild album-artist links
    sqlx::query("DELETE FROM album_artists WHERE album_id = ?")
        .bind(&album_id)
        .execute(&mut *tx)
        .await?;
    for aid in &album_artist_ids {
        sqlx::query("INSERT OR IGNORE INTO album_artists (album_id, artist_id) VALUES (?, ?)")
            .bind(&album_id)
            .bind(aid)
            .execute(&mut *tx)
            .await?;
    }

    // Rebuild genre links only when the caller supplied a genre list.
    if let Some(genres) = genres {
        sqlx::query("DELETE FROM track_genres WHERE track_id = ?")
            .bind(track_id)
            .execute(&mut *tx)
            .await?;
        for name in genres {
            if name.trim().is_empty() {
                continue;
            }
            let genre_id = upsert_genre_in_tx(&mut *tx, name).await?;
            sqlx::query("INSERT OR IGNORE INTO track_genres (track_id, genre_id) VALUES (?, ?)")
                .bind(track_id)
                .bind(&genre_id)
                .execute(&mut *tx)
                .await?;
        }
    }

    tx.commit().await?;
    Ok(())
}

/// Update a track's on-disk path. Kept lightweight on purpose: the batch rename
/// flow only needs to persist the new location, not rewrite metadata.
pub async fn set_track_file_path(
    pool: &SqlitePool,
    track_id: &str,
    new_file_path: &str,
) -> Result<()> {
    sqlx::query(
        "UPDATE tracks SET file_path = ?, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
    )
    .bind(new_file_path)
    .bind(track_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn update_file_hash_by_track_path(
    pool: &SqlitePool,
    track_id: &str,
    file_path: &str,
    file_hash: &str,
) -> Result<bool> {
    let rows = sqlx::query(
        "UPDATE tracks SET file_hash = ?, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ? AND file_path = ?",
    )
    .bind(file_hash)
    .bind(track_id)
    .bind(file_path)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(rows > 0)
}

/// Apply a full tag-editor edit to an existing library track row.
///
/// Unlike [`update_track`] (partial and `COALESCE`-based, used by the identify
/// flow) this mirrors what the tag editor wrote to disk: editable fields are
/// set to the edited value directly, so a cleared tag clears in the library
/// too. The album, artists, artist links, and genre links are updated in the
/// same transaction.
pub async fn update_track_tags_from_audio_tag(
    pool: &SqlitePool,
    track_id: &str,
    expected_file_path: &str,
    tag: &AudioTag,
    clear_cover: bool,
) -> Result<bool> {
    let mut tx = pool.begin().await?;

    // Track artists: the primary/combined entry carries the recording artist
    // MBID and the edited sort name; the rest derive their sort name. Falls
    // back to the single `artist` field when the list is empty.
    let artists: Vec<&str> = if tag.artists.is_empty() {
        vec![tag.artist.as_str()]
    } else {
        tag.artists.iter().map(String::as_str).collect()
    };
    let mut artist_ids: Vec<String> = Vec::new();
    for (i, name) in artists.iter().enumerate() {
        let mbid = (i == 0 || artists.len() == 1)
            .then(|| tag.mbid_artist.as_deref())
            .flatten();
        let sort = (i == 0 && !tag.artist_sort.is_empty()).then(|| tag.artist_sort.as_str());
        artist_ids.push(upsert_artist_with_sort_in_tx(&mut *tx, name, sort, mbid).await?);
    }

    // Album artists: same primary-MBID rule as the scan insert flow.
    let album_artists: Vec<&str> = if tag.album_artists.is_empty() {
        vec![tag.album_artist.as_str()]
    } else {
        tag.album_artists.iter().map(String::as_str).collect()
    };
    let mut album_artist_ids: Vec<String> = Vec::new();
    for (i, name) in album_artists.iter().enumerate() {
        let mbid = (i == 0 || album_artists.len() == 1)
            .then(|| tag.mbid_release_artist.as_deref())
            .flatten();
        let sort =
            (i == 0 && !tag.album_artist_sort.is_empty()).then(|| tag.album_artist_sort.as_str());
        album_artist_ids.push(upsert_artist_with_sort_in_tx(&mut *tx, name, sort, mbid).await?);
    }

    let album_id = upsert_album_from_tag_in_tx(&mut *tx, tag, &album_artist_ids[0]).await?;

    // Set the editable track columns directly. Numeric fields use a `0`
    // sentinel for "absent", so keep the existing value in that case.
    let updated = sqlx::query(
        r#"UPDATE tracks SET title = ?, album_id = ?, artist_id = ?,
           disc_num = COALESCE(?, disc_num),
           track_num = COALESCE(?, track_num),
           mbid_recording = ?,
           mbid_track = ?,
           isrc = ?,
           comment = ?,
           copyright = ?,
           script = ?,
           lyrics = ?,
           cover = CASE WHEN ? THEN ? ELSE COALESCE(?, tracks.cover) END,
           updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
           WHERE id = ? AND file_path = ?"#,
    )
    .bind(&tag.title)
    .bind(&album_id)
    .bind(artist_ids.first().map(String::as_str))
    .bind((tag.disc_number > 0).then_some(tag.disc_number))
    .bind((tag.track_number > 0).then_some(tag.track_number))
    .bind(tag.mbid_recording.as_deref())
    .bind(tag.mbid_track.as_deref())
    .bind(tag.isrc.as_deref())
    .bind(tag.comment.as_deref())
    .bind(tag.copyright.as_deref())
    .bind(tag.script.as_deref())
    .bind(tag.lyrics.as_deref())
    .bind(clear_cover)
    .bind(tag.cover.as_deref())
    .bind(tag.cover.as_deref())
    .bind(track_id)
    .bind(expected_file_path)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if updated == 0 {
        tx.rollback().await?;
        return Ok(false);
    }

    // Rebuild track-artist links
    sqlx::query("DELETE FROM track_artists WHERE track_id = ?")
        .bind(track_id)
        .execute(&mut *tx)
        .await?;
    for aid in &artist_ids {
        sqlx::query("INSERT OR IGNORE INTO track_artists (track_id, artist_id) VALUES (?, ?)")
            .bind(track_id)
            .bind(aid)
            .execute(&mut *tx)
            .await?;
    }

    // Rebuild album-artist links
    sqlx::query("DELETE FROM album_artists WHERE album_id = ?")
        .bind(&album_id)
        .execute(&mut *tx)
        .await?;
    for aid in &album_artist_ids {
        sqlx::query("INSERT OR IGNORE INTO album_artists (album_id, artist_id) VALUES (?, ?)")
            .bind(&album_id)
            .bind(aid)
            .execute(&mut *tx)
            .await?;
    }

    // Rebuild genre links
    sqlx::query("DELETE FROM track_genres WHERE track_id = ?")
        .bind(track_id)
        .execute(&mut *tx)
        .await?;
    for name in &tag.genres {
        if name.trim().is_empty() {
            continue;
        }
        let genre_id = upsert_genre_in_tx(&mut *tx, name).await?;
        sqlx::query("INSERT OR IGNORE INTO track_genres (track_id, genre_id) VALUES (?, ?)")
            .bind(track_id)
            .bind(&genre_id)
            .execute(&mut *tx)
            .await?;
    }

    tx.commit().await?;
    Ok(true)
}

/// Update the library row for `file_path` with an edited tag set. Returns
/// `Ok(false)` when the file is not part of the library (the caller should
/// treat that as a silent no-op).
pub async fn sync_track_tags_by_file_path(
    pool: &SqlitePool,
    file_path: &str,
    tag: &AudioTag,
    clear_cover: bool,
) -> Result<bool> {
    let track_id: Option<String> =
        sqlx::query_scalar("SELECT id FROM tracks WHERE file_path = ? LIMIT 1")
            .bind(file_path)
            .fetch_optional(pool)
            .await?;
    match track_id {
        Some(id) => update_track_tags_from_audio_tag(pool, &id, file_path, tag, clear_cover).await,
        None => Ok(false),
    }
}

async fn upsert_album_from_tag_in_tx(
    conn: &mut sqlx::SqliteConnection,
    tag: &AudioTag,
    album_artist_id: &str,
) -> Result<String> {
    // Multi-value release types are stored semicolon-separated (see scan.rs).
    let release_type = (!tag.release_type.is_empty()).then(|| tag.release_type.join(";"));

    let existing: Option<String> =
        sqlx::query_scalar("SELECT id FROM albums WHERE title = ? AND artist_id = ?")
            .bind(&tag.album)
            .bind(album_artist_id)
            .fetch_optional(&mut *conn)
            .await?;

    if let Some(id) = existing {
        sqlx::query(
            "UPDATE albums SET date = ?, release_mbid = ?, release_group_mbid = ?, release_artist_mbid = ?, release_country = ?, release_type = ?, record_label = ?, media = ?, original_date = ?, total_tracks = ?, total_discs = ?, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
        )
        .bind(tag.release_date.as_deref())
        .bind(tag.mbid_release.as_deref())
        .bind(tag.mbid_release_group.as_deref())
        .bind(tag.mbid_release_artist.as_deref())
        .bind(tag.release_country.as_deref())
        .bind(release_type.as_deref())
        .bind(tag.record_label.as_deref())
        .bind(tag.media.as_deref())
        .bind(tag.original_date.as_deref())
        .bind(tag.total_tracks)
        .bind(tag.total_discs)
        .bind(&id)
        .execute(&mut *conn)
        .await?;
        Ok(id)
    } else {
        let id = uuid::Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO albums (id, title, artist_id, date, release_mbid, release_group_mbid, release_artist_mbid, release_country, release_type, record_label, media, original_date, total_tracks, total_discs) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&tag.album)
        .bind(album_artist_id)
        .bind(tag.release_date.as_deref())
        .bind(tag.mbid_release.as_deref())
        .bind(tag.mbid_release_group.as_deref())
        .bind(tag.mbid_release_artist.as_deref())
        .bind(tag.release_country.as_deref())
        .bind(release_type.as_deref())
        .bind(tag.record_label.as_deref())
        .bind(tag.media.as_deref())
        .bind(tag.original_date.as_deref())
        .bind(tag.total_tracks)
        .bind(tag.total_discs)
        .execute(&mut *conn)
        .await?;
        Ok(id)
    }
}

async fn upsert_artist_with_sort_in_tx(
    conn: &mut sqlx::SqliteConnection,
    name: &str,
    sort_name: Option<&str>,
    mbid: Option<&str>,
) -> Result<String> {
    let existing: Option<String> = sqlx::query_scalar("SELECT id FROM artists WHERE name = ?")
        .bind(name)
        .fetch_optional(&mut *conn)
        .await?;

    if let Some(id) = existing {
        sqlx::query("UPDATE artists SET mbid = COALESCE(?, mbid), sort_name = COALESCE(?, sort_name), updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?")
            .bind(mbid)
            .bind(sort_name)
            .bind(&id)
            .execute(&mut *conn)
            .await?;
        Ok(id)
    } else {
        let id = uuid::Uuid::new_v4().to_string();
        let sort_name = sort_name
            .map(str::to_string)
            .unwrap_or_else(|| derive_sort_name(name));
        sqlx::query("INSERT INTO artists (id, name, sort_name, mbid) VALUES (?, ?, ?, ?)")
            .bind(&id)
            .bind(name)
            .bind(&sort_name)
            .bind(mbid)
            .execute(&mut *conn)
            .await?;
        Ok(id)
    }
}

async fn upsert_genre_in_tx(conn: &mut sqlx::SqliteConnection, name: &str) -> Result<String> {
    let existing: Option<String> = sqlx::query_scalar("SELECT id FROM genres WHERE name = ?")
        .bind(name)
        .fetch_optional(&mut *conn)
        .await?;
    if let Some(id) = existing {
        return Ok(id);
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO genres (id, name) VALUES (?, ?)")
        .bind(&id)
        .bind(name)
        .execute(&mut *conn)
        .await?;
    Ok(id)
}

pub async fn find_or_create_collection(
    pool: &SqlitePool,
    name: &str,
    description: &str,
    user_id: &str,
) -> Result<String> {
    let existing: Option<String> = sqlx::query_scalar("SELECT id FROM collections WHERE name = ?")
        .bind(name)
        .fetch_optional(pool)
        .await?;

    if let Some(id) = existing {
        return Ok(id);
    }

    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO collections (id, name, description, user_id) VALUES (?, ?, ?, ?)")
        .bind(&id)
        .bind(name)
        .bind(description)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::database::{DatabaseManager, DatabasePool};

    async fn sqlite_test_pool() -> (tempfile::TempDir, SqlitePool) {
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("test.db");
        let pool = DatabaseManager::init_db(&format!("sqlite://{}", db_path.display()))
            .await
            .expect("init db");
        let DatabasePool::Sqlite(pool) = pool else {
            panic!("expected sqlite pool");
        };
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, api_key, api_key_hash) VALUES ('owner-1', 'owner-1', 'x', 'x1', 'x1')",
        )
        .execute(&pool)
        .await
        .expect("insert user");
        sqlx::query(
            "INSERT INTO library_sources (id, source_type, urls, name, owner_id, access_rule, rules) VALUES ('src-1', 'local', '[\"/music\"]', 'Local', 'owner-1', 'all', '{\"read_only\":true}')",
        )
        .execute(&pool)
        .await
        .expect("insert source");
        sqlx::query("INSERT INTO artists (id, name) VALUES ('ar-1', 'Artist')")
            .execute(&pool)
            .await
            .expect("insert artist");
        sqlx::query("INSERT INTO albums (id, title, artist_id) VALUES ('al-1', 'Album', 'ar-1')")
            .execute(&pool)
            .await
            .expect("insert album");
        (dir, pool)
    }

    async fn insert_test_track(pool: &SqlitePool, id: &str, file_path: &str, title: &str) {
        sqlx::query(
            "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES (?, ?, 'al-1', 'ar-1', ?, 'src-1')",
        )
        .bind(id)
        .bind(title)
        .bind(file_path)
        .execute(pool)
        .await
        .expect("insert track");
        sqlx::query("INSERT INTO track_artists (track_id, artist_id) VALUES (?, 'ar-1')")
            .bind(id)
            .execute(pool)
            .await
            .expect("insert track artist");
    }

    fn edited_tag() -> AudioTag {
        AudioTag {
            title: "Edited".into(),
            artist: "New Artist".into(),
            artists: vec!["New Artist".into()],
            album: "New Album".into(),
            album_artist: "New Artist".into(),
            album_artists: vec!["New Artist".into()],
            disc_number: 1,
            track_number: 2,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn update_track_tags_requires_matching_id_and_expected_path() {
        let (_dir, pool) = sqlite_test_pool().await;
        insert_test_track(&pool, "track-1", "/music/replaced.flac", "Old").await;

        let changed = update_track_tags_from_audio_tag(
            &pool,
            "track-1",
            "/music/old.flac",
            &edited_tag(),
            false,
        )
        .await
        .expect("mismatched update");
        assert!(!changed);
        let title: String = sqlx::query_scalar("SELECT title FROM tracks WHERE id = 'track-1'")
            .fetch_one(&pool)
            .await
            .expect("title");
        assert_eq!(title, "Old");
        let artists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM artists")
            .fetch_one(&pool)
            .await
            .expect("artist count");
        assert_eq!(artists, 1);

        let changed = update_track_tags_from_audio_tag(
            &pool,
            "track-1",
            "/music/replaced.flac",
            &edited_tag(),
            false,
        )
        .await
        .expect("matching update");
        assert!(changed);
        let title: String = sqlx::query_scalar("SELECT title FROM tracks WHERE id = 'track-1'")
            .fetch_one(&pool)
            .await
            .expect("title");
        assert_eq!(title, "Edited");
        let artists = get_track_artists(&pool, "track-1")
            .await
            .expect("track artists");
        assert_eq!(artists.len(), 1);
        assert_eq!(artists[0].name, "New Artist");
    }

    #[tokio::test]
    async fn lookup_track_with_rules_returns_track_and_rules_snapshot() {
        let (_dir, pool) = sqlite_test_pool().await;
        insert_test_track(&pool, "track-1", "/music/tone.flac", "Track").await;

        let (track, rules) = lookup_track_with_rules(&pool, "track-1")
            .await
            .expect("lookup")
            .expect("track");
        assert_eq!(track.title, "Track");
        assert_eq!(track.artists.len(), 1);
        assert_eq!(track.artists[0].name, "Artist");
        assert!(rules.read_only);
        assert!(
            lookup_track_with_rules(&pool, "missing")
                .await
                .expect("missing lookup")
                .is_none()
        );
    }

    #[tokio::test]
    async fn playback_policy_binds_to_current_track_instance() {
        let (_dir, pool) = sqlite_test_pool().await;
        insert_test_track(&pool, "track-1", "/music/tone.flac", "Track").await;

        let PlaybackTrackSnapshot {
            rules, history_id, ..
        } = lookup_track_with_rules_and_record_playback(&pool, "owner-1", "track-1", "local")
            .await
            .expect("record")
            .expect("track");
        assert!(rules.record_history);
        assert!(history_id.is_some());

        sqlx::query(
            "UPDATE library_sources SET rules = '{\"read_only\":true,\"record_history\":false}' WHERE id = 'src-1'",
        )
        .execute(&pool)
        .await
        .expect("disable history");
        delete_track_by_id(&pool, "track-1")
            .await
            .expect("delete old track");
        insert_test_track(&pool, "track-1", "/music/tone.flac", "Track").await;

        let PlaybackTrackSnapshot {
            rules, history_id, ..
        } = lookup_track_with_rules_and_record_playback(&pool, "owner-1", "track-1", "local")
            .await
            .expect("record")
            .expect("track");
        assert!(!rules.record_history);
        assert!(history_id.is_none());
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM playback_history")
            .fetch_one(&pool)
            .await
            .expect("history count");
        assert_eq!(count, 0);

        sqlx::query(
            "UPDATE library_sources SET rules = '{\"read_only\":true,\"record_history\":true}' WHERE id = 'src-1'",
        )
        .execute(&pool)
        .await
        .expect("enable history");
        delete_track_by_id(&pool, "track-1")
            .await
            .expect("delete opted-out track");
        insert_test_track(&pool, "track-1", "/music/tone.flac", "Track").await;

        let PlaybackTrackSnapshot {
            rules, history_id, ..
        } = lookup_track_with_rules_and_record_playback(&pool, "owner-1", "track-1", "local")
            .await
            .expect("record")
            .expect("track");
        assert!(rules.record_history);
        assert!(history_id.is_some());
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM playback_history")
            .fetch_one(&pool)
            .await
            .expect("history count");
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn playback_report_preserves_history_label_and_allows_local_jellyfin_name() {
        let (_dir, pool) = sqlite_test_pool().await;
        insert_test_track(&pool, "track-1", "/music/tone.flac", "Track").await;
        sqlx::query("UPDATE library_sources SET name = 'jellyfin' WHERE id = 'src-1'")
            .execute(&pool)
            .await
            .expect("rename source");

        let PlaybackTrackSnapshot {
            rules,
            source_type,
            history_id,
            ..
        } = lookup_track_with_rules_and_record_playback(&pool, "owner-1", "track-1", "jellyfin")
            .await
            .expect("record")
            .expect("track");
        assert_eq!(source_type, "local");
        let history_source: String =
            sqlx::query_scalar("SELECT source FROM playback_history WHERE id = ?")
                .bind(history_id.expect("history id"))
                .fetch_one(&pool)
                .await
                .expect("history source");
        assert_eq!(history_source, "jellyfin");
        assert!(crate::libsources::rule::report_allows_scrobble(
            &rules,
            &source_type
        ));

        sqlx::query(
            "UPDATE library_sources SET source_type = 'jellyfin', name = 'Custom', rules = '{\"read_only\":true,\"scrobble\":true}' WHERE id = 'src-1'",
        )
        .execute(&pool)
        .await
        .expect("switch catalog source to jellyfin");
        let PlaybackTrackSnapshot {
            rules,
            source_type,
            history_id,
            ..
        } = lookup_track_with_rules_and_record_playback(&pool, "owner-1", "track-1", "Custom")
            .await
            .expect("record")
            .expect("track");
        assert_eq!(source_type, "jellyfin");
        assert!(history_id.is_some());
        assert!(!crate::libsources::rule::report_allows_scrobble(
            &rules,
            &source_type
        ));
    }

    #[tokio::test]
    async fn delete_track_rejects_mismatched_expected_source() {
        let (_dir, pool) = sqlite_test_pool().await;
        insert_test_track(&pool, "track-1", "/music/tone.flac", "Track").await;
        let slot = nadeko_core::master_key::MasterKeySlot::new();
        slot.install(
            nadeko_core::master_key::MasterKey::from_hex(&"11".repeat(32)).expect("master key"),
        )
        .expect("install key");
        let mk = slot.bytes().expect("key bytes");
        let db_pool = DatabasePool::Sqlite(pool.clone());
        let client = reqwest::Client::new();
        let err = crate::db::library::delete_track(
            &db_pool,
            &client,
            "owner-1",
            "track-1",
            Some("other-source"),
            true,
            &mk,
            std::sync::Weak::new(),
        )
        .await
        .expect_err("mismatched source must fail");
        assert_eq!(err.kind(), nadeko_core::error::ErrorKind::Conflict);
        assert_eq!(err.code(), crate::error::CODE_SOURCE_MISMATCH);
        assert!(err.to_string().contains("not found in source"));
        let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE id = 'track-1'")
            .fetch_one(&pool)
            .await
            .expect("track count");
        assert_eq!(exists, 1);
    }

    #[tokio::test]
    async fn delete_track_reports_read_only_source_as_read_only() {
        let (_dir, pool) = sqlite_test_pool().await;
        insert_test_track(&pool, "track-1", "/music/tone.flac", "Track").await;
        sqlx::query("UPDATE library_sources SET name = 'not found source' WHERE id = 'src-1'")
            .execute(&pool)
            .await
            .expect("rename source");
        let slot = nadeko_core::master_key::MasterKeySlot::new();
        slot.install(
            nadeko_core::master_key::MasterKey::from_hex(&"11".repeat(32)).expect("master key"),
        )
        .expect("install key");
        let mk = slot.bytes().expect("key bytes");
        let db_pool = DatabasePool::Sqlite(pool.clone());
        let client = reqwest::Client::new();
        let err = crate::db::library::delete_track(
            &db_pool,
            &client,
            "owner-1",
            "track-1",
            None,
            true,
            &mk,
            std::sync::Weak::new(),
        )
        .await
        .expect_err("read-only source must fail");
        assert_eq!(err.kind(), nadeko_core::error::ErrorKind::Forbidden);
        assert_eq!(err.code(), crate::error::CODE_READ_ONLY);
        let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE id = 'track-1'")
            .fetch_one(&pool)
            .await
            .expect("track count");
        assert_eq!(exists, 1);
    }

    #[tokio::test]
    async fn delete_track_in_source_preserves_replacement_at_same_path() {
        let (_dir, pool) = sqlite_test_pool().await;
        insert_test_track(&pool, "track-1", "/music/tone.flac", "Track").await;
        sqlx::query(
            "INSERT INTO library_sources (id, source_type, urls, name, owner_id, access_rule, rules) VALUES ('src-2', 'local', '[\"/music\"]', 'Replacement', 'owner-1', 'all', '{}')",
        )
        .execute(&pool)
        .await
        .expect("insert replacement source");
        sqlx::query(
            "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES ('track-2', 'Replacement', 'al-1', 'ar-1', '/music/tone.flac', 'src-2')",
        )
        .execute(&pool)
        .await
        .expect("insert replacement track");
        let db_pool = DatabasePool::Sqlite(pool.clone());
        crate::db::library::delete_track_by_id_in_source(&db_pool, "track-1", "src-1")
            .await
            .expect("delete original track");
        let original: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE id = 'track-1'")
            .fetch_one(&pool)
            .await
            .expect("original count");
        let replacement: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE id = 'track-2'")
                .fetch_one(&pool)
                .await
                .expect("replacement count");
        assert_eq!(original, 0);
        assert_eq!(replacement, 1);
    }

    #[tokio::test]
    async fn delete_track_uses_path_updated_while_waiting_for_lock() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0x27u8; 32]);
        let file_dir = tempfile::tempdir().expect("file dir");
        let old_file = file_dir.path().join("old.wav");
        let new_file = file_dir.path().join("renamed.wav");
        std::fs::write(&old_file, b"audio").expect("write old file");
        let source_id = crate::db::library_source::add_source(
            &DatabasePool::Sqlite(pool.clone()),
            "owner-1",
            &[file_dir.path().to_string_lossy().to_string()],
            "Local",
            "local",
            "all",
            &crate::libsources::rule::SourceRules::defaults_for("local"),
            &mk,
        )
        .await
        .expect("add local source");
        sqlx::query(
            "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES ('track-local', 'Track', 'al-1', 'ar-1', ?, ?)",
        )
        .bind(old_file.to_string_lossy().as_ref())
        .bind(&source_id)
        .execute(&pool)
        .await
        .expect("insert local track");

        let lock = crate::db::library_source::lock_source_mutation(&source_id).await;
        let delete_pool = DatabasePool::Sqlite(pool.clone());
        let delete_source_id = source_id.clone();
        let delete_task = tokio::spawn(async move {
            let delete_mk = crate::utils::master_key::key_for_test([0x27u8; 32]);
            crate::db::library::delete_track(
                &delete_pool,
                &reqwest::Client::new(),
                "owner-1",
                "track-local",
                Some(&delete_source_id),
                true,
                &delete_mk,
                std::sync::Weak::new(),
            )
            .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        std::fs::rename(&old_file, &new_file).expect("move file");
        sqlx::query("UPDATE tracks SET file_path = ? WHERE id = 'track-local'")
            .bind(new_file.to_string_lossy().as_ref())
            .execute(&pool)
            .await
            .expect("update track path");
        drop(lock);

        let result = tokio::time::timeout(std::time::Duration::from_secs(3), delete_task)
            .await
            .expect("delete timed out")
            .expect("delete task panicked");
        result.expect("delete must target the updated path");
        assert!(!old_file.exists());
        assert!(!new_file.exists());
        let exists: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE id = 'track-local'")
                .fetch_one(&pool)
                .await
                .expect("track count");
        assert_eq!(exists, 0);
    }

    #[tokio::test]
    async fn delete_track_fails_when_track_disappears_while_waiting_for_lock() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0x28u8; 32]);
        let file_dir = tempfile::tempdir().expect("file dir");
        let file = file_dir.path().join("track.wav");
        std::fs::write(&file, b"audio").expect("write file");
        let source_id = crate::db::library_source::add_source(
            &DatabasePool::Sqlite(pool.clone()),
            "owner-1",
            &[file_dir.path().to_string_lossy().to_string()],
            "Local",
            "local",
            "all",
            &crate::libsources::rule::SourceRules::defaults_for("local"),
            &mk,
        )
        .await
        .expect("add local source");
        sqlx::query(
            "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES ('track-local', 'Track', 'al-1', 'ar-1', ?, ?)",
        )
        .bind(file.to_string_lossy().as_ref())
        .bind(&source_id)
        .execute(&pool)
        .await
        .expect("insert local track");

        let lock = crate::db::library_source::lock_source_mutation(&source_id).await;
        let delete_pool = DatabasePool::Sqlite(pool.clone());
        let delete_source_id = source_id.clone();
        let delete_task = tokio::spawn(async move {
            let delete_mk = crate::utils::master_key::key_for_test([0x28u8; 32]);
            crate::db::library::delete_track(
                &delete_pool,
                &reqwest::Client::new(),
                "owner-1",
                "track-local",
                Some(&delete_source_id),
                true,
                &delete_mk,
                std::sync::Weak::new(),
            )
            .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        sqlx::query("DELETE FROM tracks WHERE id = 'track-local'")
            .execute(&pool)
            .await
            .expect("remove track");
        drop(lock);

        let result = tokio::time::timeout(std::time::Duration::from_secs(3), delete_task)
            .await
            .expect("delete timed out")
            .expect("delete task panicked");
        let err = result.expect_err("delete must not report success for a vanished track");
        assert_eq!(err.kind(), nadeko_core::error::ErrorKind::NotFound);
        assert_eq!(err.code(), crate::error::CODE_TRACK_NOT_FOUND);
        assert!(file.exists());
    }

    #[tokio::test]
    async fn delete_track_local_source_removes_file_without_propagation() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0x25u8; 32]);
        let file_dir = tempfile::tempdir().expect("file dir");
        let file = file_dir.path().join("remove.wav");
        std::fs::write(&file, b"remove").expect("write file");
        sqlx::query(
            "INSERT INTO library_sources (id, source_type, urls, name, owner_id, access_rule, rules) VALUES ('src-local', 'local', '[\"/music\"]', 'Local', 'owner-1', 'all', '{\"propagate_deletes\":false}')",
        )
        .execute(&pool)
        .await
        .expect("insert local source");
        sqlx::query(
            "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES ('track-local', 'Track', 'al-1', 'ar-1', ?, 'src-local')",
        )
        .bind(file.to_string_lossy().as_ref())
        .execute(&pool)
        .await
        .expect("insert local track");

        crate::db::library::delete_track(
            &DatabasePool::Sqlite(pool.clone()),
            &reqwest::Client::new(),
            "owner-1",
            "track-local",
            Some("src-local"),
            false,
            &mk,
            std::sync::Weak::new(),
        )
        .await
        .expect("delete local track");

        assert!(!file.exists());
        let exists: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE id = 'track-local'")
                .fetch_one(&pool)
                .await
                .expect("track count");
        assert_eq!(exists, 0);
    }

    #[tokio::test]
    async fn delete_track_local_receiver_removes_file_even_with_propagation_enabled() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0x27u8; 32]);
        let file_dir = tempfile::tempdir().expect("file dir");
        let file = file_dir.path().join("receiver.wav");
        std::fs::write(&file, b"receiver").expect("write file");
        sqlx::query(
            "INSERT INTO library_sources (id, source_type, urls, name, owner_id, access_rule, rules) VALUES ('src-local', 'local', '[\"/music\"]', 'Local', 'owner-1', 'all', '{}')",
        )
        .execute(&pool)
        .await
        .expect("insert local source");
        sqlx::query(
            "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES ('track-local', 'Track', 'al-1', 'ar-1', ?, 'src-local')",
        )
        .bind(file.to_string_lossy().as_ref())
        .execute(&pool)
        .await
        .expect("insert local track");

        crate::db::library::delete_track(
            &DatabasePool::Sqlite(pool.clone()),
            &reqwest::Client::new(),
            "owner-1",
            "track-local",
            Some("src-local"),
            false,
            &mk,
            std::sync::Weak::new(),
        )
        .await
        .expect("delete local track");

        assert!(!file.exists());
        let exists: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE id = 'track-local'")
                .fetch_one(&pool)
                .await
                .expect("track count");
        assert_eq!(exists, 0);
    }

    #[tokio::test]
    async fn delete_track_local_unlink_failure_keeps_row_for_retry() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0x28u8; 32]);
        let file_dir = tempfile::tempdir().expect("file dir");
        let file = file_dir.path().join("blocked.wav");
        std::fs::create_dir(&file).expect("create blocking directory");
        sqlx::query(
            "INSERT INTO library_sources (id, source_type, urls, name, owner_id, access_rule, rules) VALUES ('src-local', 'local', '[\"/music\"]', 'Local', 'owner-1', 'all', '{}')",
        )
        .execute(&pool)
        .await
        .expect("insert local source");
        sqlx::query(
            "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES ('track-local', 'Track', 'al-1', 'ar-1', ?, 'src-local')",
        )
        .bind(file.to_string_lossy().as_ref())
        .execute(&pool)
        .await
        .expect("insert local track");

        let db_pool = DatabasePool::Sqlite(pool.clone());
        let client = reqwest::Client::new();
        crate::db::library::delete_track(
            &db_pool,
            &client,
            "owner-1",
            "track-local",
            Some("src-local"),
            false,
            &mk,
            std::sync::Weak::new(),
        )
        .await
        .expect_err("unlink failure must not report success");
        let exists: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE id = 'track-local'")
                .fetch_one(&pool)
                .await
                .expect("track count");
        assert_eq!(exists, 1);

        std::fs::remove_dir(&file).expect("remove blocking directory");
        std::fs::write(&file, b"retry").expect("write file for retry");
        crate::db::library::delete_track(
            &db_pool,
            &client,
            "owner-1",
            "track-local",
            Some("src-local"),
            false,
            &mk,
            std::sync::Weak::new(),
        )
        .await
        .expect("retry deletes local track");
        assert!(!file.exists());
        let exists: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE id = 'track-local'")
                .fetch_one(&pool)
                .await
                .expect("track count");
        assert_eq!(exists, 0);
    }

    #[tokio::test]
    async fn delete_track_media_removed_row_failure_reports_partial_deletion() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0x29u8; 32]);
        let file_dir = tempfile::tempdir().expect("file dir");
        let file = file_dir.path().join("orphan.wav");
        std::fs::write(&file, b"orphan").expect("write file");
        sqlx::query(
            "INSERT INTO library_sources (id, source_type, urls, name, owner_id, access_rule, rules) VALUES ('src-local', 'local', '[\"/music\"]', 'Local', 'owner-1', 'all', '{}')",
        )
        .execute(&pool)
        .await
        .expect("insert local source");
        sqlx::query(
            "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES ('track-local', 'Track', 'al-1', 'ar-1', ?, 'src-local')",
        )
        .bind(file.to_string_lossy().as_ref())
        .execute(&pool)
        .await
        .expect("insert local track");
        sqlx::query(
            "CREATE TRIGGER fail_track_delete BEFORE DELETE ON tracks BEGIN SELECT RAISE(ABORT, 'forced track delete failure'); END",
        )
        .execute(&pool)
        .await
        .expect("create failing trigger");

        let db_pool = DatabasePool::Sqlite(pool.clone());
        let client = reqwest::Client::new();
        let err = crate::db::library::delete_track(
            &db_pool,
            &client,
            "owner-1",
            "track-local",
            Some("src-local"),
            false,
            &mk,
            std::sync::Weak::new(),
        )
        .await
        .expect_err("row cleanup failure must not report success");
        assert_eq!(err.kind(), nadeko_core::error::ErrorKind::Internal);
        assert_eq!(err.code(), crate::error::CODE_PARTIAL_DELETION);
        assert!(!file.exists());
        let exists: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE id = 'track-local'")
                .fetch_one(&pool)
                .await
                .expect("track count");
        assert_eq!(exists, 1);

        sqlx::query("DROP TRIGGER fail_track_delete")
            .execute(&pool)
            .await
            .expect("drop failing trigger");
        crate::db::library::delete_track(
            &db_pool,
            &client,
            "owner-1",
            "track-local",
            Some("src-local"),
            false,
            &mk,
            std::sync::Weak::new(),
        )
        .await
        .expect("retry deletes stale row");
        let exists: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE id = 'track-local'")
                .fetch_one(&pool)
                .await
                .expect("track count");
        assert_eq!(exists, 0);
    }

    #[tokio::test]
    async fn delete_track_local_source_with_propagation_removes_file() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0x26u8; 32]);
        let file_dir = tempfile::tempdir().expect("file dir");
        let file = file_dir.path().join("remove.wav");
        std::fs::write(&file, b"remove").expect("write file");
        sqlx::query(
            "INSERT INTO library_sources (id, source_type, urls, name, owner_id, access_rule, rules) VALUES ('src-local', 'local', '[\"/music\"]', 'Local', 'owner-1', 'all', '{\"propagate_deletes\":true}')",
        )
        .execute(&pool)
        .await
        .expect("insert local source");
        sqlx::query(
            "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES ('track-local', 'Track', 'al-1', 'ar-1', ?, 'src-local')",
        )
        .bind(file.to_string_lossy().as_ref())
        .execute(&pool)
        .await
        .expect("insert local track");

        crate::db::library::delete_track(
            &DatabasePool::Sqlite(pool.clone()),
            &reqwest::Client::new(),
            "owner-1",
            "track-local",
            Some("src-local"),
            true,
            &mk,
            std::sync::Weak::new(),
        )
        .await
        .expect("delete local track");

        assert!(!file.exists());
        let exists: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE id = 'track-local'")
                .fetch_one(&pool)
                .await
                .expect("track count");
        assert_eq!(exists, 0);
    }

    #[tokio::test]
    async fn delete_track_uses_propagate_deletes_toggled_while_waiting_for_lock() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0x22u8; 32]);
        let file_dir = tempfile::tempdir().expect("file dir");
        let file = file_dir.path().join("backup.wav");
        std::fs::write(&file, b"backup").expect("write backup");
        let source_id = crate::db::library_source::add_source(
            &DatabasePool::Sqlite(pool.clone()),
            "owner-1",
            &["tawai://127.0.0.1:1@secret?source_id=shared&scheme=http".to_string()],
            "Tawai",
            "tawai",
            "all",
            &crate::libsources::rule::SourceRules::defaults_for("tawai"),
            &mk,
        )
        .await
        .expect("add tawai source");
        sqlx::query(
            "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES ('track-tawai', 'Track', 'al-1', 'ar-1', ?, ?)",
        )
        .bind(file.to_string_lossy().as_ref())
        .bind(&source_id)
        .execute(&pool)
        .await
        .expect("insert tawai track");

        let lock = crate::db::library_source::lock_source_mutation(&source_id).await;
        let delete_pool = DatabasePool::Sqlite(pool.clone());
        let delete_source_id = source_id.clone();
        let delete_task = tokio::spawn(async move {
            let delete_mk = crate::utils::master_key::key_for_test([0x22u8; 32]);
            crate::db::library::delete_track(
                &delete_pool,
                &reqwest::Client::new(),
                "owner-1",
                "track-tawai",
                Some(&delete_source_id),
                true,
                &delete_mk,
                std::sync::Weak::new(),
            )
            .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        sqlx::query("UPDATE library_sources SET rules = ? WHERE id = ?")
            .bind(r#"{"propagate_deletes":false}"#)
            .bind(&source_id)
            .execute(&pool)
            .await
            .expect("disable propagation");
        drop(lock);

        let result = tokio::time::timeout(std::time::Duration::from_secs(3), delete_task)
            .await
            .expect("delete timed out")
            .expect("delete task panicked");
        result.expect("delete with propagation disabled must not contact peer");
        assert!(!file.exists());
        let exists: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE id = 'track-tawai'")
                .fetch_one(&pool)
                .await
                .expect("track count");
        assert_eq!(exists, 0);
    }

    #[tokio::test]
    async fn delete_track_terminal_request_does_not_propagate() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0x24u8; 32]);
        let file_dir = tempfile::tempdir().expect("file dir");
        let file = file_dir.path().join("backup.wav");
        std::fs::write(&file, b"backup").expect("write backup");
        let source_id = crate::db::library_source::add_source(
            &DatabasePool::Sqlite(pool.clone()),
            "owner-1",
            &["tawai://127.0.0.1:1@secret?source_id=shared&scheme=http".to_string()],
            "Tawai",
            "tawai",
            "all",
            &crate::libsources::rule::SourceRules::defaults_for("tawai"),
            &mk,
        )
        .await
        .expect("add tawai source");
        sqlx::query(
            "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES ('track-terminal', 'Track', 'al-1', 'ar-1', ?, ?)",
        )
        .bind(file.to_string_lossy().as_ref())
        .bind(&source_id)
        .execute(&pool)
        .await
        .expect("insert tawai track");

        crate::db::library::delete_track(
            &DatabasePool::Sqlite(pool.clone()),
            &reqwest::Client::new(),
            "owner-1",
            "track-terminal",
            Some(&source_id),
            false,
            &mk,
            std::sync::Weak::new(),
        )
        .await
        .expect("terminal delete must not contact peer");

        assert!(!file.exists());
        let exists: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE id = 'track-terminal'")
                .fetch_one(&pool)
                .await
                .expect("track count");
        assert_eq!(exists, 0);
    }

    #[tokio::test]
    async fn delete_track_rechecks_access_after_waiting_for_lock() {
        let (_dir, pool) = sqlite_test_pool().await;
        let file_dir = tempfile::tempdir().expect("file dir");
        let file = file_dir.path().join("track.wav");
        std::fs::write(&file, b"track").expect("write track");
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, api_key, api_key_hash) VALUES ('user-2', 'user-2', 'x', 'x2', 'x2')",
        )
        .execute(&pool)
        .await
        .expect("insert user-2");
        sqlx::query(
            "INSERT INTO library_sources (id, source_type, urls, name, owner_id, access_rule, rules) VALUES ('src-shared', 'local', '[\"/music\"]', 'Shared', 'owner-1', 'all', '{}')",
        )
        .execute(&pool)
        .await
        .expect("insert shared source");
        sqlx::query(
            "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES ('track-shared', 'Track', 'al-1', 'ar-1', ?, 'src-shared')",
        )
        .bind(file.to_string_lossy().as_ref())
        .execute(&pool)
        .await
        .expect("insert shared track");

        let lock = crate::db::library_source::lock_source_mutation("src-shared").await;
        let delete_pool = DatabasePool::Sqlite(pool.clone());
        let delete_task = tokio::spawn(async move {
            let delete_mk = crate::utils::master_key::key_for_test([0x33u8; 32]);
            crate::db::library::delete_track(
                &delete_pool,
                &reqwest::Client::new(),
                "user-2",
                "track-shared",
                Some("src-shared"),
                true,
                &delete_mk,
                std::sync::Weak::new(),
            )
            .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        sqlx::query("UPDATE library_sources SET access_rule = 'owner' WHERE id = 'src-shared'")
            .execute(&pool)
            .await
            .expect("revoke access");
        drop(lock);

        let result = tokio::time::timeout(std::time::Duration::from_secs(3), delete_task)
            .await
            .expect("delete timed out")
            .expect("delete task panicked");
        let err = result.expect_err("revoked access must fail delete");
        assert_eq!(err.kind(), nadeko_core::error::ErrorKind::Forbidden);
        assert_eq!(
            err.code(),
            nadeko_core::error::ErrorKind::Forbidden.default_code()
        );
        assert!(file.exists());
        let exists: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE id = 'track-shared'")
                .fetch_one(&pool)
                .await
                .expect("track count");
        assert_eq!(exists, 1);
    }

    #[tokio::test]
    async fn delete_track_rejects_stale_expected_instance() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0x29u8; 32]);
        let file_dir = tempfile::tempdir().expect("file dir");
        let file = file_dir.path().join("restored.wav");
        std::fs::write(&file, b"restored").expect("write restored file");
        sqlx::query(
            "INSERT INTO library_sources (id, source_type, urls, name, owner_id, access_rule, rules) VALUES ('src-local', 'local', '[\"/music\"]', 'Local', 'owner-1', 'all', '{\"propagate_deletes\":true}')",
        )
        .execute(&pool)
        .await
        .expect("insert local source");
        sqlx::query(
            "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES ('track-local', 'Restored', 'al-1', 'ar-1', ?, 'src-local')",
        )
        .bind(file.to_string_lossy().as_ref())
        .execute(&pool)
        .await
        .expect("insert restored track");

        let expected = crate::db::library::ExpectedTrackInstance {
            file_path: file.to_string_lossy().to_string(),
            file_hash: None,
            added_at: "stale-added-at".to_string(),
        };
        let err = crate::db::library::delete_track_expecting_instance(
            &DatabasePool::Sqlite(pool.clone()),
            &reqwest::Client::new(),
            "owner-1",
            "track-local",
            Some("src-local"),
            Some(&expected),
            true,
            &mk,
            std::sync::Weak::new(),
        )
        .await
        .expect_err("stale expected instance must be rejected");
        assert_eq!(err.kind(), nadeko_core::error::ErrorKind::Conflict);
        assert_eq!(err.code(), crate::error::CODE_SOURCE_MISMATCH);
        assert!(file.exists());
        let exists: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE id = 'track-local'")
                .fetch_one(&pool)
                .await
                .expect("track count");
        assert_eq!(exists, 1);
    }

    #[tokio::test]
    async fn delete_track_no_remote_holders_does_not_report_remote_deletion() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let (_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0x2Au8; 32]);
        let file_dir = tempfile::tempdir().expect("file dir");
        let file = file_dir.path().join("blocked.wav");
        std::fs::create_dir(&file).expect("create blocking directory");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind peer");
        let port = listener.local_addr().expect("peer addr").port();
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 1024];
                    loop {
                        let Ok(n) = stream.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    let body = r#"{"id":"","tracks":[]}"#;
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        let source_id = crate::db::library_source::add_source(
            &DatabasePool::Sqlite(pool.clone()),
            "owner-1",
            &[format!(
                "tawai://127.0.0.1:{port}@secret?source_id=shared&scheme=http"
            )],
            "Tawai",
            "tawai",
            "all",
            &crate::libsources::rule::SourceRules::defaults_for("tawai"),
            &mk,
        )
        .await
        .expect("add tawai source");
        sqlx::query(
            "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES ('track-peer', 'Track', 'al-1', 'ar-1', ?, ?)",
        )
        .bind(file.to_string_lossy().as_ref())
        .bind(&source_id)
        .execute(&pool)
        .await
        .expect("insert tawai track");

        let err = crate::db::library::delete_track(
            &DatabasePool::Sqlite(pool.clone()),
            &reqwest::Client::new(),
            "owner-1",
            "track-peer",
            Some(&source_id),
            true,
            &mk,
            std::sync::Weak::new(),
        )
        .await
        .expect_err("local unlink failure must fail");
        assert_ne!(err.code(), crate::error::CODE_PARTIAL_DELETION);
        assert!(!err.to_string().contains("remote deletion succeeded"));
        let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE id = 'track-peer'")
            .fetch_one(&pool)
            .await
            .expect("track count");
        assert_eq!(exists, 1);
        server.abort();
    }

    async fn spawn_tawai_delete_peer(
        track_id: &'static str,
        delete_status: std::sync::Arc<std::sync::atomic::AtomicU16>,
    ) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind peer");
        let port = listener.local_addr().expect("peer addr").port();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let task_requests = requests.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let requests = task_requests.clone();
                let delete_status = delete_status.clone();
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
                    requests.lock().unwrap().push(format!("{method} {target}"));
                    let (status, reason, body) = if method == "GET"
                        && target.starts_with("/api/tawai/library/tracks/by-source/")
                    {
                        (
                            200,
                            "OK",
                            serde_json::json!({"id": "", "tracks": [{"id": track_id}]}).to_string(),
                        )
                    } else if method == "DELETE" && target.starts_with("/api/tawai/library/tracks/")
                    {
                        let status = delete_status.load(std::sync::atomic::Ordering::SeqCst);
                        let reason = if status == 200 {
                            "OK"
                        } else {
                            "Internal Server Error"
                        };
                        (
                            status,
                            reason,
                            if status == 200 {
                                String::new()
                            } else {
                                r#"{"error":"peer unavailable"}"#.to_string()
                            },
                        )
                    } else {
                        (404, "Not Found", "{}".to_string())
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
        (
            format!("tawai://127.0.0.1:{port}@secret?source_id=shared&scheme=http"),
            requests,
        )
    }

    #[tokio::test]
    async fn delete_track_reports_partial_deletion_when_later_tawai_peer_fails() {
        let (_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0x37u8; 32]);
        let file_dir = tempfile::tempdir().expect("file dir");
        let file = file_dir.path().join("backup.wav");
        std::fs::write(&file, b"backup").expect("write backup");

        let first_status = std::sync::Arc::new(std::sync::atomic::AtomicU16::new(200));
        let second_status = std::sync::Arc::new(std::sync::atomic::AtomicU16::new(500));
        let (first_url, first_requests) = spawn_tawai_delete_peer("track-peer", first_status).await;
        let (second_url, _) = spawn_tawai_delete_peer("track-peer", second_status.clone()).await;

        let source_id = crate::db::library_source::add_source(
            &DatabasePool::Sqlite(pool.clone()),
            "owner-1",
            &[first_url, second_url],
            "Tawai",
            "tawai",
            "all",
            &crate::libsources::rule::SourceRules::defaults_for("tawai"),
            &mk,
        )
        .await
        .expect("add tawai source");
        sqlx::query(
            "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES ('track-peer', 'Track', 'al-1', 'ar-1', ?, ?)",
        )
        .bind(file.to_string_lossy().as_ref())
        .bind(&source_id)
        .execute(&pool)
        .await
        .expect("insert tawai track");

        let delete_pool = DatabasePool::Sqlite(pool.clone());
        let err = crate::db::library::delete_track(
            &delete_pool,
            &reqwest::Client::new(),
            "owner-1",
            "track-peer",
            Some(&source_id),
            true,
            &mk,
            std::sync::Weak::new(),
        )
        .await
        .expect_err("later peer failure must report partial deletion");
        assert_eq!(err.kind(), nadeko_core::error::ErrorKind::Internal);
        assert_eq!(err.code(), crate::error::CODE_PARTIAL_DELETION);
        let message = err.to_string();
        assert!(message.contains("Partial deletion"));
        assert!(message.contains("peer unavailable"));
        assert!(!message.contains("local cleanup failed"));
        assert!(
            first_requests
                .lock()
                .unwrap()
                .iter()
                .any(|r| r.starts_with("DELETE "))
        );
        assert!(file.exists());
        let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE id = 'track-peer'")
            .fetch_one(&pool)
            .await
            .expect("track count");
        assert_eq!(exists, 1);

        second_status.store(200, std::sync::atomic::Ordering::SeqCst);
        crate::db::library::delete_track(
            &delete_pool,
            &reqwest::Client::new(),
            "owner-1",
            "track-peer",
            Some(&source_id),
            true,
            &mk,
            std::sync::Weak::new(),
        )
        .await
        .expect("retry after peer recovery must complete");
        assert!(!file.exists());
        let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE id = 'track-peer'")
            .fetch_one(&pool)
            .await
            .expect("track count");
        assert_eq!(exists, 0);
    }

    #[tokio::test]
    async fn delete_track_releases_guard_during_peer_delete_and_revalidates() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let (_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0x35u8; 32]);
        let file_dir = tempfile::tempdir().expect("file dir");
        let file = file_dir.path().join("backup.wav");
        std::fs::write(&file, b"backup").expect("write backup");

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind peer");
        let port = listener.local_addr().expect("peer addr").port();
        let (delete_started_tx, delete_started_rx) = tokio::sync::oneshot::channel();
        let (release_delete_tx, release_delete_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let mut delete_started_tx = Some(delete_started_tx);
            let mut release_delete_rx = Some(release_delete_rx);
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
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
                let (status, reason, body) = if method == "GET"
                    && target.starts_with("/api/tawai/library/tracks/by-source/")
                {
                    (
                        200,
                        "OK",
                        r#"{"id":"","tracks":[{"id":"track-peer"}]}"#.to_string(),
                    )
                } else if method == "DELETE" && target.starts_with("/api/tawai/library/tracks/") {
                    if let Some(tx) = delete_started_tx.take() {
                        let _ = tx.send(());
                    }
                    if let Some(rx) = release_delete_rx.take() {
                        let _ = rx.await;
                    }
                    (200, "OK", String::new())
                } else {
                    (404, "Not Found", "{}".to_string())
                };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });

        let source_id = crate::db::library_source::add_source(
            &DatabasePool::Sqlite(pool.clone()),
            "owner-1",
            &[format!(
                "tawai://127.0.0.1:{port}@secret?source_id=shared&scheme=http"
            )],
            "Tawai",
            "tawai",
            "all",
            &crate::libsources::rule::SourceRules::defaults_for("tawai"),
            &mk,
        )
        .await
        .expect("add tawai source");
        sqlx::query(
            "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES ('track-peer', 'Track', 'al-1', 'ar-1', ?, ?)",
        )
        .bind(file.to_string_lossy().as_ref())
        .bind(&source_id)
        .execute(&pool)
        .await
        .expect("insert tawai track");

        let delete_pool = DatabasePool::Sqlite(pool.clone());
        let delete_source_id = source_id.clone();
        let delete_task = tokio::spawn(async move {
            let delete_mk = crate::utils::master_key::key_for_test([0x35u8; 32]);
            crate::db::library::delete_track(
                &delete_pool,
                &reqwest::Client::new(),
                "owner-1",
                "track-peer",
                Some(&delete_source_id),
                true,
                &delete_mk,
                std::sync::Weak::new(),
            )
            .await
        });

        tokio::time::timeout(std::time::Duration::from_secs(3), delete_started_rx)
            .await
            .expect("peer DELETE started")
            .expect("peer DELETE signal");

        let guard = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            crate::db::library_source::lock_source_mutation(&source_id),
        )
        .await
        .expect("source guard must be released during peer DELETE");
        sqlx::query("UPDATE library_sources SET rules = ? WHERE id = ?")
            .bind(r#"{"read_only":true}"#)
            .bind(&source_id)
            .execute(&pool)
            .await
            .expect("mark source read-only");
        drop(guard);
        let _ = release_delete_tx.send(());

        let result = tokio::time::timeout(std::time::Duration::from_secs(3), delete_task)
            .await
            .expect("delete timed out")
            .expect("delete task panicked");
        let err = result.expect_err("read-only transition must reject local delete");
        assert_eq!(err.kind(), nadeko_core::error::ErrorKind::Internal);
        assert_eq!(err.code(), crate::error::CODE_PARTIAL_DELETION);
        assert!(err.to_string().contains("Partial deletion"));
        assert!(err.to_string().contains("read-only"));
        assert!(file.exists());
        let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE id = 'track-peer'")
            .fetch_one(&pool)
            .await
            .expect("track count");
        assert_eq!(exists, 1);
        server.abort();
    }

    #[tokio::test]
    async fn delete_track_preserves_replacement_created_during_peer_delete() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let (_dir, pool) = sqlite_test_pool().await;
        let mk = crate::utils::master_key::key_for_test([0x36u8; 32]);
        let file_dir = tempfile::tempdir().expect("file dir");
        let old_file = file_dir.path().join("backup.wav");
        let new_file = file_dir.path().join("restored.wav");

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind peer");
        let port = listener.local_addr().expect("peer addr").port();
        let (delete_started_tx, delete_started_rx) = tokio::sync::oneshot::channel();
        let (release_delete_tx, release_delete_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let mut delete_started_tx = Some(delete_started_tx);
            let mut release_delete_rx = Some(release_delete_rx);
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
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
                let (status, reason, body) = if method == "GET"
                    && target.starts_with("/api/tawai/library/tracks/by-source/")
                {
                    (
                        200,
                        "OK",
                        r#"{"id":"","tracks":[{"id":"track-peer"}]}"#.to_string(),
                    )
                } else if method == "DELETE" && target.starts_with("/api/tawai/library/tracks/") {
                    if let Some(tx) = delete_started_tx.take() {
                        let _ = tx.send(());
                    }
                    if let Some(rx) = release_delete_rx.take() {
                        let _ = rx.await;
                    }
                    (200, "OK", String::new())
                } else {
                    (404, "Not Found", "{}".to_string())
                };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });

        let source_id = crate::db::library_source::add_source(
            &DatabasePool::Sqlite(pool.clone()),
            "owner-1",
            &[format!(
                "tawai://127.0.0.1:{port}@secret?source_id=shared&scheme=http"
            )],
            "Tawai",
            "tawai",
            "all",
            &crate::libsources::rule::SourceRules::defaults_for("tawai"),
            &mk,
        )
        .await
        .expect("add tawai source");
        sqlx::query(
            "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES ('track-peer', 'Track', 'al-1', 'ar-1', ?, ?)",
        )
        .bind(old_file.to_string_lossy().as_ref())
        .bind(&source_id)
        .execute(&pool)
        .await
        .expect("insert tawai track");

        let delete_pool = DatabasePool::Sqlite(pool.clone());
        let delete_source_id = source_id.clone();
        let delete_task = tokio::spawn(async move {
            let delete_mk = crate::utils::master_key::key_for_test([0x36u8; 32]);
            crate::db::library::delete_track(
                &delete_pool,
                &reqwest::Client::new(),
                "owner-1",
                "track-peer",
                Some(&delete_source_id),
                true,
                &delete_mk,
                std::sync::Weak::new(),
            )
            .await
        });

        tokio::time::timeout(std::time::Duration::from_secs(3), delete_started_rx)
            .await
            .expect("peer DELETE started")
            .expect("peer DELETE signal");

        let guard = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            crate::db::library_source::lock_source_mutation(&source_id),
        )
        .await
        .expect("source guard must be released during peer DELETE");
        std::fs::write(&new_file, b"restored").expect("write restored backup");
        let new_file_path = new_file.to_string_lossy().to_string();
        sqlx::query("DELETE FROM tracks WHERE id = 'track-peer'")
            .execute(&pool)
            .await
            .expect("remove stale track row");
        sqlx::query(
            "INSERT INTO tracks (id, title, album_id, artist_id, file_path, source_id) VALUES ('track-peer', 'Restored', 'al-1', 'ar-1', ?, ?)",
        )
        .bind(&new_file_path)
        .bind(&source_id)
        .execute(&pool)
        .await
        .expect("insert replacement track row");
        drop(guard);
        let _ = release_delete_tx.send(());

        let result = tokio::time::timeout(std::time::Duration::from_secs(3), delete_task)
            .await
            .expect("delete timed out")
            .expect("delete task panicked");
        let err = result.expect_err("replacement during peer delete must be preserved");
        assert_eq!(err.kind(), nadeko_core::error::ErrorKind::Internal);
        assert_eq!(err.code(), crate::error::CODE_PARTIAL_DELETION);
        assert!(err.to_string().contains("replaced"));
        assert!(new_file.exists());
        let stored_path: Option<String> =
            sqlx::query_scalar("SELECT file_path FROM tracks WHERE id = 'track-peer'")
                .fetch_optional(&pool)
                .await
                .expect("replacement track path");
        assert_eq!(stored_path.as_deref(), Some(new_file_path.as_str()));
        server.abort();
    }
}
