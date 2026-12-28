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
    /// Whether to forward the deletion to remote servers. False prevents
    /// another forwarding hop without suppressing local media deletion.
    propagate: Option<bool>,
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
        (status = 409, description = "Track no longer belongs to the expected source"),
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
        query.propagate.unwrap_or(true),
        &mk,
        Arc::downgrade(&state.context),
    )
    .await
    {
        Ok(()) => StatusCode::OK.into_response(),
        Err(e) => {
            tawai_core::utils::logger::error(&format!("delete track failed: {}", e));
            let (status, code) = match e.downcast_ref::<library::DeleteTrackError>() {
                Some(library::DeleteTrackError::NotFound(_)) => {
                    (StatusCode::NOT_FOUND, "track_not_found")
                }
                Some(library::DeleteTrackError::Forbidden(_)) => {
                    (StatusCode::FORBIDDEN, "forbidden")
                }
                Some(library::DeleteTrackError::ReadOnly(_)) => {
                    (StatusCode::FORBIDDEN, "read_only")
                }
                Some(library::DeleteTrackError::SourceConflict(_)) => {
                    (StatusCode::CONFLICT, "source_mismatch")
                }
                Some(library::DeleteTrackError::PartialDeletion(_)) => {
                    (StatusCode::INTERNAL_SERVER_ERROR, "partial_deletion")
                }
                _ => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
            };
            let message = e.to_string();
            (
                status,
                axum::Json(serde_json::json!({"error": message, "code": code})),
            )
                .into_response()
        }
    }
}
