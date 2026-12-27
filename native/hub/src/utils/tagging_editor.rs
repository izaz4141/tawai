use std::path::Path;
use std::sync::Arc;

use rinf::{DartSignal, RustSignal};

use crate::signals::{
    identify::{
        ApplyIdentificationRequest, ApplyIdentificationResponse, ListUnidentifiedTracksRequest,
        ListUnidentifiedTracksResponse,
    },
    library::{
        GetAlbumMbidRequest, GetAlbumMbidResponse, ListDownloadFolderTracksRequest,
        ListDownloadFolderTracksResponse, ListTracksBySourceRequest, ListTracksBySourceResponse,
        TrackInfo,
    },
    metadata::{
        ReadFileTagsBytesRequest, ReadFileTagsRequest, ReadFileTagsResponse,
        WriteFileTagsBytesRequest, WriteFileTagsBytesResponse, WriteFileTagsRequest,
        WriteFileTagsResponse,
    },
};
use crate::utils::logger;
use crate::utils::master_key_or_log;

use tawai_core::app_context::AppContext;
use tawai_core::audio;
use tawai_core::db::library;

pub async fn handle_list_download_folder_tracks(context: Arc<AppContext>) {
    let receiver = ListDownloadFolderTracksRequest::get_dart_signal_receiver();
    while let Some(signal_pack) = receiver.recv().await {
        let msg = signal_pack.message;
        let path = Path::new(&msg.path);
        let tracks: Vec<TrackInfo> = tawai_core::utils::identify::list_download_folder_tracks(path)
            .unwrap_or_default()
            .into_iter()
            .map(Into::into)
            .collect();
        ListDownloadFolderTracksResponse { id: msg.id, tracks }.send_signal_to_dart();
    }
}

pub async fn handle_list_unidentified_tracks(context: Arc<AppContext>) {
    let receiver = ListUnidentifiedTracksRequest::get_dart_signal_receiver();
    while let Some(signal_pack) = receiver.recv().await {
        let msg = signal_pack.message;
        let db = context.db().await;
        match library::list_unidentified_tracks(db.pool(), msg.source_id.as_deref()).await {
            Ok(tracks) => {
                ListUnidentifiedTracksResponse {
                    id: msg.id,
                    tracks: tracks.into_iter().map(Into::into).collect(),
                }
                .send_signal_to_dart();
            }
            Err(e) => {
                logger::error(&format!("list_unidentified_tracks failed: {}", e));
                ListUnidentifiedTracksResponse {
                    id: msg.id,
                    tracks: vec![],
                }
                .send_signal_to_dart();
            }
        }
    }
}

pub async fn handle_apply_identification(context: Arc<AppContext>) {
    let receiver = ApplyIdentificationRequest::get_dart_signal_receiver();
    while let Some(signal_pack) = receiver.recv().await {
        let msg = signal_pack.message;
        let db = context.db().await;
        let mk = match master_key_or_log(&context) {
            Some(key) => key,
            None => continue,
        };
        let cfg = context.cfg().await;
        let pattern = tawai_core::tools::rename::naming_pattern_from_config(cfg.as_ref());

        let user = match tawai_core::db::account::get_user_by_id(db.pool(), &msg.user_id, &mk).await
        {
            Ok(u) => u,
            Err(_) => {
                logger::error(&format!(
                    "apply_identification: user not found: {}",
                    msg.user_id
                ));
                ApplyIdentificationResponse {
                    id: msg.id,
                    track_id: msg.track_id.clone(),
                    success: false,
                    error: Some("User not found".to_string()),
                    new_file_path: None,
                }
                .send_signal_to_dart();
                continue;
            }
        };

        let params = tawai_core::utils::identify::ApplyIdentificationParams {
            track_id: msg.track_id.clone(),
            file_path: msg.file_path.clone(),
            target_source_id: msg.target_source_id.clone(),
            title: msg.title,
            artist: msg.artist,
            artist_mbid: msg.artist_mbid,
            album_artist: msg.album_artist,
            album_artist_mbid: msg.album_artist_mbid,
            artists: msg.artists,
            album_artists: msg.album_artists,
            artist_sort: msg.artist_sort,
            album_artist_sort: msg.album_artist_sort,
            album: msg.album,
            album_mbid: msg.album_mbid,
            album_disambiguation: msg.album_disambiguation,
            release_date: msg.release_date,
            original_date: msg.original_date,
            release_group_mbid: msg.release_group_mbid,
            release_country: msg.release_country,
            release_type: msg.release_type,
            record_label: msg.record_label,
            media: msg.media,
            track_num: msg.track_num,
            disc_num: msg.disc_num,
            total_tracks: msg.total_tracks,
            total_discs: msg.total_discs,
            mbid_recording: msg.mbid_recording,
            mbid_track: msg.mbid_track,
            isrc: msg.isrc,
            comment: msg.comment,
            copyright: msg.copyright,
            script: msg.script,
            lyrics: msg.lyrics,
            genres: msg.genres,
            cover_bytes: msg.cover_bytes,
        };

        match tawai_core::utils::identify::apply_identification(
            db.pool(),
            &user.id,
            &user.role,
            &params,
            &mk,
            &pattern,
            context.client(),
            Arc::downgrade(&context),
        )
        .await
        {
            Ok(outcome) => {
                ApplyIdentificationResponse {
                    id: msg.id,
                    track_id: msg.track_id,
                    success: true,
                    error: None,
                    new_file_path: outcome.new_file_path,
                }
                .send_signal_to_dart();
            }
            Err(e) => {
                logger::error(&format!("apply_identification failed: {e}"));
                ApplyIdentificationResponse {
                    id: msg.id,
                    track_id: msg.track_id,
                    success: false,
                    error: Some(e.to_string()),
                    new_file_path: None,
                }
                .send_signal_to_dart();
            }
        }
    }
}

pub async fn handle_list_tracks_by_source(context: Arc<AppContext>) {
    let receiver = ListTracksBySourceRequest::get_dart_signal_receiver();
    while let Some(signal_pack) = receiver.recv().await {
        let msg = signal_pack.message;
        let db = context.db().await;
        match library::list_tracks_by_source(db.pool(), &msg.source_id).await {
            Ok(tracks) => {
                ListTracksBySourceResponse {
                    id: msg.id,
                    tracks: tracks.into_iter().map(Into::into).collect(),
                }
                .send_signal_to_dart();
            }
            Err(e) => {
                logger::error(&format!("list_tracks_by_source failed: {e}"));
                ListTracksBySourceResponse {
                    id: msg.id,
                    tracks: vec![],
                }
                .send_signal_to_dart();
            }
        }
    }
}

pub async fn handle_get_album_mbid(context: Arc<AppContext>) {
    let receiver = GetAlbumMbidRequest::get_dart_signal_receiver();
    while let Some(signal_pack) = receiver.recv().await {
        let msg = signal_pack.message;
        let db = context.db().await;
        match library::get_album_mbid(db.pool(), &msg.album_id).await {
            Ok(mbid) => {
                GetAlbumMbidResponse { id: msg.id, mbid }.send_signal_to_dart();
            }
            Err(e) => {
                logger::error(&format!("get_album_mbid failed: {e}"));
                GetAlbumMbidResponse {
                    id: msg.id,
                    mbid: None,
                }
                .send_signal_to_dart();
            }
        }
    }
}

pub async fn handle_read_file_tags(_context: Arc<AppContext>) {
    let receiver = ReadFileTagsRequest::get_dart_signal_receiver();
    while let Some(signal_pack) = receiver.recv().await {
        let msg = signal_pack.message;
        let path = std::path::PathBuf::from(&msg.path);

        match audio::tags::read_audio_tags(&path) {
            Ok((tag, duration_secs, _sample_rate, _bitrate)) => {
                ReadFileTagsResponse::from(
                    tawai_core::signals::metadata::ReadFileTagsResponse::from_audio_tag(
                        msg.id,
                        &tag,
                        duration_secs,
                    ),
                )
                .send_signal_to_dart();
            }
            Err(e) => {
                logger::error(&format!("read_audio_tags failed: {e}"));
                ReadFileTagsResponse {
                    id: msg.id,
                    error: Some(e.to_string()),
                    ..Default::default()
                }
                .send_signal_to_dart();
            }
        }
    }
}

pub async fn handle_write_file_tags(context: Arc<AppContext>) {
    let receiver = WriteFileTagsRequest::get_dart_signal_receiver();
    while let Some(signal_pack) = receiver.recv().await {
        let msg = signal_pack.message;
        let requested_path = std::path::PathBuf::from(&msg.path);

        let mk = match master_key_or_log(&context) {
            Some(key) => key,
            None => {
                WriteFileTagsResponse {
                    id: msg.id,
                    success: false,
                    error: Some("Master key unavailable".to_string()),
                }
                .send_signal_to_dart();
                continue;
            }
        };
        let db = context.db().await;
        let target = match tawai_core::db::library_source::resolve_tag_write_target(
            db.pool(),
            &requested_path,
            &mk,
        )
        .await
        {
            Ok(target) => target,
            Err(e) => {
                logger::error(&format!(
                    "failed to resolve tag write target for {}: {e}",
                    msg.path
                ));
                WriteFileTagsResponse {
                    id: msg.id,
                    success: false,
                    error: Some(e.to_string()),
                }
                .send_signal_to_dart();
                continue;
            }
        };
        let _source_guard = if let Some(source) = target.source.as_ref() {
            match tawai_core::db::library_source::guard_source_mutation(db.pool(), source, &mk)
                .await
            {
                Ok(guard) => Some(guard),
                Err(e) => {
                    WriteFileTagsResponse {
                        id: msg.id,
                        success: false,
                        error: Some(e.to_string()),
                    }
                    .send_signal_to_dart();
                    continue;
                }
            }
        } else {
            None
        };
        let path = target.canonical_path.clone();

        let tag = audio::tags::AudioTag {
            title: msg.title,
            artist: msg.artist,
            artists: msg.artists,
            album: msg.album,
            album_artist: msg.album_artist,
            album_artists: msg.album_artists,
            genres: msg.genres,
            track_number: msg.track_number,
            disc_number: msg.disc_number,
            total_tracks: msg.total_tracks,
            total_discs: msg.total_discs,
            release_date: msg.release_date,
            original_date: msg.original_date,
            media: msg.media,
            script: msg.script,
            record_label: msg.record_label,
            release_country: msg.release_country,
            release_type: msg.release_type,
            isrc: msg.isrc,
            mbid_recording: msg.mbid_recording,
            mbid_track: msg.mbid_track,
            mbid_artist: msg.mbid_artist,
            mbid_release: msg.mbid_release,
            mbid_release_artist: msg.mbid_release_artist,
            mbid_release_group: msg.mbid_release_group,
            artist_sort: msg.artist_sort,
            album_artist_sort: msg.album_artist_sort,
            comment: msg.comment,
            copyright: msg.copyright,
            lyrics: msg.lyrics,
            cover: msg.cover,
            ..Default::default()
        };

        match audio::tags::write_audio_tags(
            &path,
            &tag,
            audio::tags::TagWritePolicy::replace(msg.clear_cover),
        ) {
            Ok(()) => {
                // The write already succeeded; a DB sync failure must not fail
                // the save. This mirrors the file on disk into the library row
                // so the library does not wait for a rescan.
                if msg.sync_database {
                    let db = context.db().await;
                    let sync_path = target.catalog_file_path.as_deref().unwrap_or(&msg.path);
                    let track_id = target.track_id.as_deref();
                    let sync_ok = if let Some(track_id) = track_id {
                        match library::update_track_tags_from_audio_tag(
                            db.pool(),
                            track_id,
                            sync_path,
                            &tag,
                            msg.clear_cover,
                        )
                        .await
                        {
                            Ok(true) => true,
                            Ok(false) => {
                                logger::warn(&format!(
                                    "skipped library row sync after tag write for {}: track row changed",
                                    sync_path
                                ));
                                false
                            }
                            Err(e) => {
                                logger::warn(&format!(
                                    "failed to sync library row after tag write for {}: {e}",
                                    sync_path
                                ));
                                false
                            }
                        }
                    } else {
                        true
                    };
                    if sync_ok
                        && let Some(track_id) = track_id
                        && let Ok(hash) = tawai_core::libsources::local::hash_file(&path)
                    {
                        match library::update_file_hash_by_track_path(
                            db.pool(),
                            track_id,
                            sync_path,
                            &hash,
                        )
                        .await
                        {
                            Ok(true) => {}
                            Ok(false) => logger::warn(&format!(
                                "skipped file_hash update after tag write for {}: track row changed",
                                sync_path
                            )),
                            Err(e) => logger::warn(&format!(
                                "failed to update stored file_hash after tag write for {}: {e}",
                                sync_path
                            )),
                        }
                    }
                }
                WriteFileTagsResponse {
                    id: msg.id,
                    success: true,
                    error: None,
                }
                .send_signal_to_dart();
            }
            Err(e) => {
                logger::error(&format!("write_audio_tags failed: {e}"));
                WriteFileTagsResponse {
                    id: msg.id,
                    success: false,
                    error: Some(e.to_string()),
                }
                .send_signal_to_dart();
            }
        }
    }
}

pub async fn handle_read_file_tags_bytes(_context: Arc<AppContext>) {
    let receiver = ReadFileTagsBytesRequest::get_dart_signal_receiver();
    while let Some(signal_pack) = receiver.recv().await {
        let msg = signal_pack.message;

        match audio::tags::read_audio_tags_from_bytes(&msg.filename, &msg.bytes) {
            Ok((tag, duration_secs, _sample_rate, _bitrate)) => {
                ReadFileTagsResponse::from(
                    tawai_core::signals::metadata::ReadFileTagsResponse::from_audio_tag(
                        msg.id,
                        &tag,
                        duration_secs,
                    ),
                )
                .send_signal_to_dart();
            }
            Err(e) => {
                logger::error(&format!("read_audio_tags_from_bytes failed: {e}"));
                ReadFileTagsResponse {
                    id: msg.id,
                    error: Some(e.to_string()),
                    ..Default::default()
                }
                .send_signal_to_dart();
            }
        }
    }
}

pub async fn handle_write_file_tags_bytes(_context: Arc<AppContext>) {
    let receiver = WriteFileTagsBytesRequest::get_dart_signal_receiver();
    while let Some(signal_pack) = receiver.recv().await {
        let msg = signal_pack.message;

        let tag = audio::tags::AudioTag {
            title: msg.title,
            artist: msg.artist,
            artists: msg.artists,
            album: msg.album,
            album_artist: msg.album_artist,
            album_artists: msg.album_artists,
            genres: msg.genres,
            track_number: msg.track_number,
            disc_number: msg.disc_number,
            total_tracks: msg.total_tracks,
            total_discs: msg.total_discs,
            release_date: msg.release_date,
            original_date: msg.original_date,
            media: msg.media,
            script: msg.script,
            record_label: msg.record_label,
            release_country: msg.release_country,
            release_type: msg.release_type,
            isrc: msg.isrc,
            mbid_recording: msg.mbid_recording,
            mbid_track: msg.mbid_track,
            mbid_artist: msg.mbid_artist,
            mbid_release: msg.mbid_release,
            mbid_release_artist: msg.mbid_release_artist,
            mbid_release_group: msg.mbid_release_group,
            artist_sort: msg.artist_sort,
            album_artist_sort: msg.album_artist_sort,
            comment: msg.comment,
            copyright: msg.copyright,
            lyrics: msg.lyrics,
            cover: msg.cover,
            ..Default::default()
        };

        match audio::tags::write_audio_tags_to_bytes(
            &msg.filename,
            &msg.bytes,
            &tag,
            audio::tags::TagWritePolicy::replace(msg.clear_cover),
        ) {
            Ok(new_bytes) => {
                WriteFileTagsBytesResponse {
                    id: msg.id,
                    success: true,
                    bytes: new_bytes,
                    error: None,
                }
                .send_signal_to_dart();
            }
            Err(e) => {
                logger::error(&format!("write_audio_tags_to_bytes failed: {e}"));
                WriteFileTagsBytesResponse {
                    id: msg.id,
                    success: false,
                    bytes: vec![],
                    error: Some(e.to_string()),
                }
                .send_signal_to_dart();
            }
        }
    }
}
