use std::sync::Arc;

use axum::{
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    response::IntoResponse,
};
use serde::Deserialize;
use tawai_core::db::library;

use crate::utils::server::SharedState;

#[derive(Deserialize)]
pub struct DeleteTrackQuery {
    source_id: Option<String>,
}

#[utoipa::path(
    delete,
    path = "/api/tawai/library/tracks/{id}",
    tags = ["tawai.library"],
    security(("ApiKeyAuth" = [])),
    params(
        ("id" = String, Path, description = "Track ID"),
    ),
    responses(
        (status = 200, description = "Track deleted"),
        (status = 403, description = "Forbidden: user cannot access the track's source"),
        (status = 404, description = "Track not found"),
        (status = 500, description = "Deletion failed")
    )
)]
pub async fn handle_delete_track(
    State(state): State<SharedState>,
    Extension(user_id): Extension<String>,
    Path(id): Path<String>,
    Query(query): Query<DeleteTrackQuery>,
) -> impl IntoResponse {
    let db = state.context.db().await;
    let client = state.context.client().clone();
    let mk = match state.master_key() {
        Ok(key) => key,
        Err(status) => return status.into_response(),
    };
    match library::delete_track(
        db.pool(),
        &client,
        &user_id,
        &id,
        query.source_id.as_deref(),
        &mk,
        Arc::downgrade(&state.context),
    )
    .await
    {
        Ok(()) => StatusCode::OK.into_response(),
        Err(e) => {
            tawai_core::utils::logger::error(&format!("delete track failed: {}", e));
            let message = e.to_string();
            let status = if message.contains("not found") || message.contains("has no source") {
                StatusCode::NOT_FOUND
            } else if message.contains("does not have access") || message.contains("read-only") {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            (status, axum::Json(serde_json::json!({"error": message}))).into_response()
        }
    }
}
