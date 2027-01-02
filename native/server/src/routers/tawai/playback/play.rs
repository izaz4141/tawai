use std::sync::Arc;

use axum::{
    Json,
    extract::{Extension, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use tawai_core::audio::ffmpeg::{
    DASH_MAX_BITRATE_KBPS, DASH_MIN_BITRATE_KBPS, DEFAULT_DASH_BITRATE_KBPS,
};
use tawai_core::utils::playback::resolve_playable_track;
use tawai_core::{
    signals::playback::{PlayTrackRequest, PlayTrackResponse},
    utils::logger,
};

use crate::utils::server::SharedState;
use nadeko_server::auth::create_jwt_response;

use super::{TrackAccess, user_can_read_track};

/// Transcode bitrate requested by a DASH-capable client, or `None` when it
/// should receive the original file. Shared with the probe endpoint so the
/// metadata reported to the client cannot disagree with what `/play` actually
/// served.
pub(crate) fn transcode_bitrate(
    headers: &HeaderMap,
    accepts_dash: bool,
    bitrate: Option<&str>,
) -> Option<u32> {
    let is_dash_capable = accepts_dash || headers.contains_key("X-API-Key");
    let bitrate_kbps = bitrate
        .filter(|b| !b.is_empty() && *b != "lossless")
        .and_then(|b| b.parse::<u32>().ok())
        .filter(|b| (DASH_MIN_BITRATE_KBPS..=DASH_MAX_BITRATE_KBPS).contains(b));
    if is_dash_capable { bitrate_kbps } else { None }
}

#[utoipa::path(
    post,
    path = "/api/tawai/playback/play",
    tags = ["tawai.playback"],
    security(("ApiKeyAuth" = [])),
    responses(
        (status = 200, description = "Playable track response"),
        (status = 403, description = "Forbidden: user cannot access the track's source"),
        (status = 404, description = "Track not found")
    )
)]
pub async fn handle_play_track(
    State(state): State<SharedState>,
    Extension(user_id): Extension<String>,
    headers: HeaderMap,
    Json(req): Json<PlayTrackRequest>,
) -> impl IntoResponse {
    let db = state.context.db().await;
    let cfg = state.context.cfg().await;
    let mk = match state.master_key() {
        Ok(key) => key,
        Err(status) => return status.into_response(),
    };

    let mut result = resolve_playable_track(
        db.pool(),
        state.context.client(),
        req.track_id.as_deref(),
        req.track.as_ref().map(|t| t.title.as_str()),
        req.track.as_ref().map(|t| t.artists_string.as_str()),
        req.track.as_ref().map(|t| t.album_title.as_str()),
        req.track.as_ref().and_then(|t| t.mbid_recording.as_deref()),
        Some(&cfg),
        &mk,
        Arc::downgrade(&state.context),
    )
    .await;

    // Only mint playback tokens for tracks the requesting user may read, so
    // unauthorized access surfaces here (403) instead of a broken stream later.
    if let Some(tid) = &result.resolved_track_id {
        match user_can_read_track(db.pool(), &user_id, tid, &mk).await {
            TrackAccess::Allowed => {}
            TrackAccess::NoSource | TrackAccess::NoUser => {
                return (
                    StatusCode::NOT_FOUND,
                    Json(serde_json::json!({"error": "Track not found"})),
                )
                    .into_response();
            }
            TrackAccess::Denied => {
                return (
                    StatusCode::FORBIDDEN,
                    Json(serde_json::json!({"error": "User does not have access to this track"})),
                )
                    .into_response();
            }
        }
    }

    let bitrate_kbps = transcode_bitrate(&headers, req.accepts_dash, req.bitrate.as_deref());
    let transcode = bitrate_kbps.is_some();

    let file_path = if result.file_path.starts_with("http://")
        || result.file_path.starts_with("https://")
        || result.file_path.is_empty()
    {
        result.file_path
    } else if let Some(tid) = &result.resolved_track_id {
        match create_jwt_response(&state.auth, &user_id) {
            Ok(jwt_resp) => {
                if transcode {
                    format!(
                        "/api/tawai/playback/stream/{}/manifest.mpd?token={}&bitrate={}",
                        tid,
                        jwt_resp.access_token.expose(),
                        bitrate_kbps.unwrap_or(DEFAULT_DASH_BITRATE_KBPS)
                    )
                } else {
                    format!(
                        "/api/tawai/playback/stream/{}?token={}",
                        tid,
                        jwt_resp.access_token.expose()
                    )
                }
            }
            Err(e) => {
                logger::error(&format!("Error creating jwt_response: {e}"));
                result.error = Some("Error creating jwt_response".to_string());
                result.file_path
            }
        }
    } else {
        result.file_path
    };

    let status = match &result.error {
        None => StatusCode::OK,
        Some(e) if e == "Track not found" || e == "No audio source found" => StatusCode::NOT_FOUND,
        Some(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };

    (
        status,
        Json(PlayTrackResponse {
            id: req.id,
            file_path,
            error: result.error,
            headers: result.headers,
        }),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::transcode_bitrate;
    use axum::http::{HeaderMap, HeaderValue};

    #[test]
    fn accepts_dash_enables_transcoding_without_api_key() {
        let headers = HeaderMap::new();
        assert_eq!(transcode_bitrate(&headers, true, Some("192")), Some(192));
    }

    #[test]
    fn api_key_still_enables_transcoding_without_flag() {
        let mut headers = HeaderMap::new();
        headers.insert("X-API-Key", HeaderValue::from_static("key"));
        assert_eq!(transcode_bitrate(&headers, false, Some("192")), Some(192));
    }

    #[test]
    fn clients_without_dash_capability_stay_direct() {
        let headers = HeaderMap::new();
        assert_eq!(transcode_bitrate(&headers, false, Some("192")), None);
    }

    #[test]
    fn lossless_and_out_of_range_bitrates_are_rejected() {
        let headers = HeaderMap::new();
        for bitrate in [
            None,
            Some(""),
            Some("lossless"),
            Some("31"),
            Some("321"),
            Some("abc"),
        ] {
            assert_eq!(transcode_bitrate(&headers, true, bitrate), None);
        }
    }
}
