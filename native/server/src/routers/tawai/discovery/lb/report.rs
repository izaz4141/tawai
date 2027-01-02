use axum::{
    Json,
    extract::{Extension, State},
    response::IntoResponse,
};
use tawai_core::db::{history, library};
use tawai_core::libsources::rule::report_allows_scrobble;
use tawai_core::signals::playback::{ReportPlaybackRequest, ReportPlaybackResponse};

use crate::utils::server::SharedState;

#[utoipa::path(
    post,
    path = "/api/tawai/discovery/lb/report",
    tags = ["tawai.discovery"],
    security(("ApiKeyAuth" = [])),
    request_body = ReportPlaybackRequest,
    responses(
        (status = 200, description = "Playback recorded", body = ReportPlaybackResponse),
        (status = 401, description = "Unauthorized"),
        (status = 500, description = "Server error")
    )
)]
pub async fn handle_report_playback(
    State(state): State<SharedState>,
    Extension(user_id): Extension<String>,
    Json(payload): Json<ReportPlaybackRequest>,
) -> impl IntoResponse {
    let current = match state.current_user(&user_id).await {
        Ok(current) => current,
        Err(e) => {
            return (
                nadeko_server::error::status_code(e.kind()),
                Json(ReportPlaybackResponse {
                    id: payload.id.clone(),
                    success: false,
                }),
            )
                .into_response();
        }
    };
    let db = &current.db;
    let mk = &current.mk;
    let user = &current.user;

    let snapshot = match library::lookup_track_with_rules_and_record_playback(
        db.pool(),
        &user.id,
        &payload.track_id,
        &payload.source,
    )
    .await
    {
        Ok(Some(snapshot)) => snapshot,
        Ok(None) => {
            tawai_core::utils::logger::error(&format!(
                "load playback track failed: track {} not found",
                payload.track_id
            ));
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                Json(ReportPlaybackResponse {
                    id: payload.id,
                    success: false,
                }),
            )
                .into_response();
        }
        Err(e) => {
            tawai_core::utils::logger::error(&format!("load playback track failed: {}", e));
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                Json(ReportPlaybackResponse {
                    id: payload.id,
                    success: false,
                }),
            )
                .into_response();
        }
    };

    if report_allows_scrobble(&snapshot.rules, &snapshot.source_type) {
        let token = history::get_listenbrainz_token(db.pool(), &user.id, mk).await;
        if let Some(lb_token) = token {
            tawai_core::utils::playback::spawn_scrobble(
                state.context.client().clone(),
                db.pool(),
                lb_token,
                snapshot.track,
                snapshot.history_id,
            );
        }
    }

    Json(ReportPlaybackResponse {
        id: payload.id,
        success: true,
    })
    .into_response()
}
