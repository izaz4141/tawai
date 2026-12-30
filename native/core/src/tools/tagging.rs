use std::path::Path;

use nadeko_core::master_key::KeyBytes;

use crate::audio::tags::{AudioTag, TagWritePolicy};
use crate::db::database::DatabasePool;
use crate::db::{library, library_source};
use crate::error::AppError;
use crate::utils::logger;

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
        && let Err(e) = crate::libsources::tawai::mirror_tag_write(
            source,
            track_id,
            tag,
            options.clear_cover,
            client,
        )
        .await
    {
        logger::warn(&format!("tawai tag mirror failed: {e}"));
    }
    Ok(())
}
