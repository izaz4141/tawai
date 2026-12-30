use std::path::Path;
use std::time::Duration;

use nadeko_core::master_key::KeyBytes;

use crate::audio::tags::{AudioTag, TagWritePolicy};
use crate::db::database::DatabasePool;
use crate::db::{library, library_source};
use crate::error::AppError;
use crate::utils::logger;

const MIRROR_TAG_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

pub enum TagWriteAccess<'a> {
    User { user_id: &'a str, role: &'a str },
    Internal,
}

pub struct WriteFileTagsOptions<'a> {
    pub sync_database: bool,
    pub clear_cover: bool,
    pub skip_mirror: bool,
    pub access: TagWriteAccess<'a>,
}

pub async fn write_file_tags(
    pool: &DatabasePool,
    master_key: &KeyBytes,
    client: &reqwest::Client,
    requested_path: &Path,
    fallback_sync_path: &str,
    tag: &AudioTag,
    options: WriteFileTagsOptions<'_>,
) -> Result<(), AppError> {
    let mut target = match options.access {
        TagWriteAccess::User { user_id, role } => library_source::resolve_tag_write_target_for(
            pool,
            requested_path,
            master_key,
            user_id,
            role,
        )
        .await
        .map_err(|e| {
            logger::error(&format!(
                "failed to resolve tag write target for {}: {e}",
                requested_path.display()
            ));
            AppError::bad_request(e.to_string())
        })?,
        TagWriteAccess::Internal => {
            library_source::resolve_tag_write_target(pool, requested_path, master_key)
                .await
                .map_err(|e| {
                    logger::error(&format!(
                        "failed to resolve tag write target for {}: {e}",
                        requested_path.display()
                    ));
                    AppError::bad_request(e.to_string())
                })?
        }
    };

    let source_guard = if let Some(source) = target.source.as_ref() {
        match options.access {
            TagWriteAccess::User { user_id, .. } => {
                let authorized = library_source::authorize_source_mutation(
                    pool,
                    source,
                    user_id,
                    master_key,
                    library_source::SourceAccessMode::Write,
                )
                .await?;
                target.source = Some(authorized.source().clone());
                Some(authorized.into_guard())
            }
            TagWriteAccess::Internal => {
                Some(library_source::guard_source_mutation(pool, source, master_key).await?)
            }
        }
    } else {
        None
    };

    let path = target.canonical_path.clone();
    if let Err(e) = crate::audio::tags::write_audio_tags(
        &path,
        tag,
        TagWritePolicy::replace(options.clear_cover),
    ) {
        logger::error(&format!("write_audio_tags failed: {e}"));
        return Err(AppError::bad_request(e.to_string()));
    }

    let sync_path = target
        .catalog_file_path
        .as_deref()
        .unwrap_or(fallback_sync_path);
    let track_id = target.track_id.as_deref();
    let sync_ok = if options.sync_database {
        match track_id {
            Some(track_id) => match library::update_track_tags_from_audio_tag(
                pool,
                track_id,
                sync_path,
                tag,
                options.clear_cover,
            )
            .await
            {
                Ok(true) => true,
                Ok(false) => {
                    logger::warn(&format!(
                        "skipped library row sync after tag write for {sync_path}: track row changed"
                    ));
                    false
                }
                Err(e) => {
                    logger::warn(&format!(
                        "failed to sync library row after tag write for {sync_path}: {e}"
                    ));
                    false
                }
            },
            None => true,
        }
    } else {
        true
    };

    if sync_ok && let Some(track_id) = track_id {
        match crate::libsources::local::hash_file(&path) {
            Ok(hash) => {
                match library::update_file_hash_by_track_path(pool, track_id, sync_path, &hash)
                    .await
                {
                    Ok(true) => {}
                    Ok(false) => logger::warn(&format!(
                        "skipped file_hash update after tag write for {sync_path}: track row changed"
                    )),
                    Err(e) => logger::warn(&format!(
                        "failed to update stored file_hash after tag write for {}: {e}",
                        path.display()
                    )),
                }
            }
            Err(e) => logger::warn(&format!(
                "failed to compute file_hash after tag write for {}: {e}",
                path.display()
            )),
        }
    }

    drop(source_guard);
    if !options.skip_mirror
        && let (Some(source), Some(track_id)) = (target.source.as_ref(), target.track_id.as_deref())
    {
        match tokio::time::timeout(
            MIRROR_TAG_WRITE_TIMEOUT,
            crate::libsources::tawai::mirror_tag_write(
                source,
                track_id,
                tag,
                options.clear_cover,
                client,
            ),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(e)) => logger::warn(&format!("tawai tag mirror failed: {e}")),
            Err(_) => logger::warn("tawai tag mirror timed out"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::database::{DatabaseManager, DatabasePool};
    use crate::db::library_source;
    use crate::libsources::rule::SourceRules;
    use nadeko_core::master_key::{MasterKey, MasterKeySlot};

    #[derive(Clone, Copy)]
    enum Stall {
        Resolution,
        MirrorRequest,
    }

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

    async fn spawn_stalled_mirror_peer(stall: Stall) -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stalled peer");
        let port = listener.local_addr().expect("peer addr").port();
        let handle = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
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
                    let request = head.lines().next().unwrap_or("");
                    let stalled = request.starts_with("POST ")
                        || (matches!(stall, Stall::Resolution)
                            && request.starts_with("GET /api/tawai/library/tracks/by-source/"));
                    if stalled {
                        tokio::time::sleep(Duration::from_secs(60)).await;
                        return;
                    }
                    let body = if request.starts_with("GET /api/tawai/library/tracks/by-source/")
                    {
                        r#"{"id":"","tracks":[{"id":"track-1"}]}"#
                    } else {
                        "{}"
                    };
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        let url = format!("tawai://127.0.0.1:{port}@test-key?source_id=shared&scheme=http");
        (url, handle)
    }

    async fn write_with_stalled_peer(stall: Stall) -> Result<(), AppError> {
        let (_db_dir, pool) = sqlite_test_pool().await;
        let mk = test_master_key();
        let root_dir = tempfile::tempdir().expect("root dir");
        let root = root_dir.path().join("music");
        std::fs::create_dir_all(&root).expect("create root");
        let file = root.join("track.wav");
        std::fs::write(&file, wav_bytes()).expect("write wav");
        let canonical = std::fs::canonicalize(&file).expect("canonical file");
        let (peer_url, server) = spawn_stalled_mirror_peer(stall).await;

        let source_id = library_source::add_source(
            &pool,
            "owner-1",
            &[peer_url, root.to_string_lossy().to_string()],
            "Tawai",
            "tawai",
            "all",
            &SourceRules::defaults_for("tawai"),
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
            .bind(&canonical.to_string_lossy().to_string())
            .bind(&source_id)
            .execute(p)
            .await
            .expect("insert track");
        }

        let file_str = file.to_string_lossy().to_string();
        let tag = AudioTag {
            title: "Updated".to_string(),
            artist: "Artist".to_string(),
            album: "Album".to_string(),
            album_artist: "Artist".to_string(),
            ..Default::default()
        };
        let options = WriteFileTagsOptions {
            sync_database: true,
            clear_cover: false,
            skip_mirror: false,
            access: TagWriteAccess::Internal,
        };
        let result = tokio::time::timeout(
            Duration::from_secs(8),
            write_file_tags(
                &pool,
                &mk,
                &reqwest::Client::new(),
                &file,
                &file_str,
                &tag,
                options,
            ),
        )
        .await
        .expect("mirror deadline must expire before outer timeout");
        server.abort();
        result
    }

    #[tokio::test]
    async fn mirror_timeout_during_track_resolution_still_saves_locally() {
        write_with_stalled_peer(Stall::Resolution)
            .await
            .expect("local tag write must succeed after resolution timeout");
    }

    #[tokio::test]
    async fn mirror_timeout_during_request_still_saves_locally() {
        write_with_stalled_peer(Stall::MirrorRequest)
            .await
            .expect("local tag write must succeed after mirror timeout");
    }
}
