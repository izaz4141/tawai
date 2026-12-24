use axum::{
    Json,
    extract::{Extension, State},
    response::IntoResponse,
};
use tawai_core::db::{account, database::DatabasePool, history, library, library_source};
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
    let db = state.context.db().await;
    let mk = match state.master_key() {
        Ok(key) => key,
        Err(status) => return status.into_response(),
    };
    let user = match account::get_user_by_id(db.pool(), &user_id, &mk).await {
        Ok(u) => u,
        Err(_) => {
            return (
                axum::http::StatusCode::UNAUTHORIZED,
                Json(ReportPlaybackResponse {
                    id: payload.id,
                    success: false,
                }),
            )
                .into_response();
        }
    };

    let rules = match library_source::get_rules_by_track_id(db.pool(), &payload.track_id).await {
        Ok(Some(rules)) => rules,
        Ok(None) => tawai_core::libsources::rule::SourceRules::defaults_for(&payload.source),
        Err(e) => {
            tawai_core::utils::logger::error(&format!("load playback rules failed: {}", e));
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

    let history_id = if rules.record_history {
        match history::record_playback(db.pool(), &user.id, &payload.track_id, &payload.source)
            .await
        {
            Ok(hid) => Some(hid),
            Err(e) => {
                tawai_core::utils::logger::error(&format!("record playback failed: {}", e));
                return (
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    Json(ReportPlaybackResponse {
                        id: payload.id,
                        success: false,
                    }),
                )
                    .into_response();
            }
        }
    } else {
        None
    };

    if rules.scrobble {
        let mk = match state.master_key() {
            Ok(key) => key,
            Err(status) => return status.into_response(),
        };
        let token = history::get_listenbrainz_token(db.pool(), &user.id, &mk).await;
        if let Some(lb_token) = token {
            if let Ok(Some(track)) = library::lookup_track(db.pool(), &payload.track_id).await {
                let client = state.context.client().clone();
                let pool = match db.pool() {
                    DatabasePool::Sqlite(p) => DatabasePool::Sqlite(p.clone()),
                    DatabasePool::Postgres(p) => DatabasePool::Postgres(p.clone()),
                };
                tokio::spawn(async move {
                    match tawai_core::discovery::listenbrainz::scrobble(&client, &lb_token, &track)
                        .await
                    {
                        Ok(()) => {
                            if let Some(hid) = history_id
                                && let Err(e) = history::mark_scrobbled(&pool, &hid).await
                            {
                                tawai_core::utils::logger::error(&format!(
                                    "mark scrobbled failed: {}",
                                    e
                                ));
                            }
                        }
                        Err(e) => {
                            tawai_core::utils::logger::error(&format!("scrobble failed: {}", e));
                        }
                    }
                });
            }
        }
    }

    Json(ReportPlaybackResponse {
        id: payload.id,
        success: true,
    })
    .into_response()
}
