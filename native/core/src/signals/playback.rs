use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::audio::probe::AudioProbe;
use nadeko_core::scrubber;

use super::library::TrackInfo;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PlaybackRecord {
    pub id: String,
    pub track_id: String,
    pub track_title: String,
    pub album_title: String,
    pub artist_name: String,
    pub played_at: String,
    pub source: String,
    pub scrobbled: bool,
    pub duration_secs: Option<f64>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct PlayTrackRequest {
    pub id: String,
    pub track_id: Option<String>,
    pub track: Option<TrackInfo>,
    /// Preferred transcode bitrate in kbps, or `"lossless"`/absent for the
    /// original file. Sent by clients so the server can decide between a
    /// range-served original and a DASH transcode.
    #[serde(default)]
    pub bitrate: Option<String>,
    /// Whether the client can play DASH streams.
    #[serde(default)]
    pub accepts_dash: bool,
}

#[derive(Clone, Serialize, ToSchema)]
pub struct PlayTrackResponse {
    pub id: String,
    pub file_path: String,
    pub error: Option<String>,
    pub headers: Option<Vec<(String, String)>>,
}

impl std::fmt::Debug for PlayTrackResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let file_path = scrubber::scrub(&self.file_path);
        let headers = self.headers.as_ref().map(|headers| {
            headers
                .iter()
                .map(|(name, _)| (name.as_str(), "[REDACTED]"))
                .collect::<Vec<_>>()
        });

        f.debug_struct("PlayTrackResponse")
            .field("id", &self.id)
            .field("file_path", &file_path)
            .field("error", &self.error)
            .field("headers", &headers)
            .finish()
    }
}

/// Ask the backend to probe the actual stream/file used for a track.
///
/// `bitrate` is the exact value used when the source was resolved, so a
/// transcode probe inspects the same representation the player received.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct ProbeStreamRequest {
    #[serde(default)]
    pub id: String,
    pub track_id: Option<String>,
    pub track: Option<TrackInfo>,
    #[serde(default)]
    pub bitrate: Option<String>,
    /// Whether the client can play DASH streams.
    #[serde(default)]
    pub accepts_dash: bool,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ProbeStreamResponse {
    pub id: String,
    /// `direct`, `transcode`, `local`, `preview`, or `external`.
    pub mode: Option<String>,
    pub info: Option<AudioProbe>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct PreviewTrackRequest {
    pub id: String,
    pub track: TrackInfo,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PreviewTrackResponse {
    pub id: String,
    pub url: Option<String>,
    pub source: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct ReportPlaybackRequest {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub user_id: String,
    pub track_id: String,
    #[serde(default)]
    pub played_at: String,
    #[serde(default)]
    pub source: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ReportPlaybackResponse {
    pub id: String,
    pub success: bool,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct GetHistoryRequest {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub user_id: String,
    pub limit: Option<i32>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct GetHistoryResponse {
    pub id: String,
    pub records: Vec<PlaybackRecord>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdateNowPlayingRequest {
    pub id: String,
    #[serde(default)]
    pub user_id: String,
    pub track_id: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct UpdateNowPlayingResponse {
    pub id: String,
    pub success: bool,
}

#[cfg(test)]
mod tests {
    use super::PlayTrackResponse;

    const JWT: &str = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiJsaXN0ZW5lciIsInNlZWQiOiJ0YXdhaSJ9.c2lnbmF0dXJl";

    #[test]
    fn debug_masks_playback_token_in_the_file_path() {
        for file_path in [
            format!("/api/tawai/playback/stream/track-1?token={JWT}"),
            format!("/api/tawai/playback/stream/track-1/manifest.mpd?token={JWT}&bitrate=192"),
        ] {
            let response = PlayTrackResponse {
                id: "req".to_string(),
                file_path: file_path.clone(),
                error: None,
                headers: None,
            };

            let debug = format!("{response:?}");

            assert!(!debug.contains(JWT), "debug leaked the token: {debug}");
            assert!(debug.contains("[REDACTED]"));
        }
    }

    #[test]
    fn serialization_keeps_the_playback_token() {
        let file_path = format!("/api/tawai/playback/stream/track-1?token={JWT}");
        let response = PlayTrackResponse {
            id: "req".to_string(),
            file_path: file_path.clone(),
            error: None,
            headers: None,
        };

        let json = serde_json::to_value(&response).expect("serialize");

        assert_eq!(json["file_path"], file_path);
    }

    #[test]
    fn debug_masks_playback_header_values() {
        let response = PlayTrackResponse {
            id: "req".to_string(),
            file_path: "/api/tawai/playback/stream/track-1".to_string(),
            error: None,
            headers: Some(vec![
                (
                    "Authorization".to_string(),
                    "Bearer header-s3cret".to_string(),
                ),
                ("X-API-Key".to_string(), "key-s3cret".to_string()),
            ]),
        };

        let debug = format!("{response:?}");

        assert!(!debug.contains("header-s3cret"));
        assert!(!debug.contains("key-s3cret"));
        assert!(debug.contains("Authorization"));
        assert!(debug.contains("[REDACTED]"));
    }

    #[test]
    fn serialization_keeps_the_playback_headers() {
        let headers = vec![
            (
                "Authorization".to_string(),
                "Bearer header-s3cret".to_string(),
            ),
            ("X-API-Key".to_string(), "key-s3cret".to_string()),
        ];
        let response = PlayTrackResponse {
            id: "req".to_string(),
            file_path: "/api/tawai/playback/stream/track-1".to_string(),
            error: None,
            headers: Some(headers.clone()),
        };

        let json = serde_json::to_value(&response).expect("serialize");

        assert_eq!(json["headers"], serde_json::json!(headers));
    }
}
