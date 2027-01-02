use axum::{Json, extract::State, response::IntoResponse};

use crate::utils::server::SharedState;
use tawai_core::signals::tools::{
    RomajizeLyricsRequest, RomajizeLyricsResponse, WriteTrackLyricsRequest,
    WriteTrackLyricsResponse,
};

#[utoipa::path(
    post,
    path = "/api/tawai/tools/romajize-lyrics",
    tag = "tawai.tools",
    responses(
        (status = 200, description = "Romajized lyrics result", body = RomajizeLyricsResponse)
    )
)]
pub async fn handle_romajize_lyrics(Json(body): Json<RomajizeLyricsRequest>) -> impl IntoResponse {
    let id = body.id.clone();
    match tawai_core::tools::lyrics::romajize_lyrics(body) {
        Ok(result) => Json(RomajizeLyricsResponse {
            id,
            romajized: result.romajized,
            synced: result.synced,
            error: result.error,
        }),
        Err(e) => Json(RomajizeLyricsResponse {
            id,
            romajized: String::new(),
            synced: false,
            error: Some(e.to_string()),
        }),
    }
}

#[utoipa::path(
    post,
    path = "/api/tawai/tools/write-lyrics",
    tag = "tawai.tools",
    responses(
        (status = 200, description = "Write lyrics result", body = WriteTrackLyricsResponse)
    )
)]
pub async fn handle_write_track_lyrics(
    State(state): State<SharedState>,
    Json(body): Json<WriteTrackLyricsRequest>,
) -> impl IntoResponse {
    let db = state.context.db().await;
    let mk = match state.master_key() {
        Ok(key) => key,
        Err(status) => return status.into_response(),
    };
    match tawai_core::tools::lyrics::write_track_lyrics(
        db.pool(),
        &body.track_id,
        &body.lyrics,
        &mk,
    )
    .await
    {
        Ok(result) => Json(WriteTrackLyricsResponse {
            id: body.id,
            success: result.success,
            error: result.error,
        })
        .into_response(),
        Err(e) => Json(WriteTrackLyricsResponse {
            id: body.id,
            success: false,
            error: Some(e.to_string()),
        })
        .into_response(),
    }
}
