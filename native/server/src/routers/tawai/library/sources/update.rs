use axum::{
    Json,
    extract::{Extension, Path, State},
    response::IntoResponse,
};
use tawai_core::db::{account, library_source};
use tawai_core::libsources::access_rule::normalize_access_rule;
use tawai_core::signals::library::UpdateLibrarySourceRequest;

use crate::utils::server::SharedState;

#[utoipa::path(
    patch,
    path = "/api/tawai/library/sources/{id}",
    tags = ["tawai.library"],
    security(("ApiKeyAuth" = [])),
    request_body = UpdateLibrarySourceRequest,
    responses(
        (status = 200, description = "Source updated"),
        (status = 400, description = "Invalid access rule"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Source not found")
    )
)]
pub async fn handle_update_source(
    State(state): State<SharedState>,
    Extension(user_id): Extension<String>,
    Path(source_id): Path<String>,
    Json(payload): Json<UpdateLibrarySourceRequest>,
) -> impl IntoResponse {
    let db = state.context.db().await;
    let mk = match state.master_key() {
        Ok(key) => key,
        Err(status) => return status.into_response(),
    };
    let user = match account::get_user_by_id(db.pool(), &user_id, &mk).await {
        Ok(u) => u,
        Err(_) => return axum::http::StatusCode::UNAUTHORIZED.into_response(),
    };

    let source = match library_source::get_source_by_id(db.pool(), &source_id, &mk).await {
        Ok(Some(s)) => s,
        Ok(None) => return axum::http::StatusCode::NOT_FOUND.into_response(),
        Err(e) => {
            tawai_core::utils::logger::error(&format!("get source failed: {}", e));
            return axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };

    if source.owner_id != user.id && user.role != "admin" {
        return axum::http::StatusCode::FORBIDDEN.into_response();
    }

    let UpdateLibrarySourceRequest {
        name,
        access_rule,
        rules,
    } = payload;
    let access_rule = match access_rule {
        Some(raw) => match normalize_access_rule(&raw) {
            Ok(rule) => Some(rule),
            Err(e) => {
                tawai_core::utils::logger::warn(&format!(
                    "invalid library source access rule: {e}"
                ));
                return axum::http::StatusCode::BAD_REQUEST.into_response();
            }
        },
        None => None,
    };
    match library_source::update_source(
        db.pool(),
        &source_id,
        &source.owner_id,
        &source.created_at,
        name.as_deref(),
        access_rule.as_deref(),
        &rules,
    )
    .await
    {
        Ok(library_source::UpdateSourceOutcome::Updated) => {
            Json(serde_json::json!({ "success": true })).into_response()
        }
        Ok(library_source::UpdateSourceOutcome::NotFound) => {
            axum::http::StatusCode::NOT_FOUND.into_response()
        }
        Ok(library_source::UpdateSourceOutcome::Conflict) => {
            axum::http::StatusCode::CONFLICT.into_response()
        }
        Err(e) => {
            tawai_core::utils::logger::error(&format!("update source failed: {}", e));
            axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
