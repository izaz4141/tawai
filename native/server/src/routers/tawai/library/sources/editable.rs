use axum::{
    Json,
    extract::{Extension, State},
    response::IntoResponse,
};
use tawai_core::db::library_source;

use crate::utils::server::SharedState;

pub async fn handle_list_editable_sources(
    State(state): State<SharedState>,
    Extension(user_id): Extension<String>,
) -> impl IntoResponse {
    let current = match state.current_user(&user_id).await {
        Ok(current) => current,
        Err(e) => return nadeko_server::error::ApiError::from(e).into_response(),
    };
    let db = &current.db;
    let mk = &current.mk;
    let user = &current.user;

    match library_source::list_editable_sources(db.pool(), &user.id, &user.role, mk).await {
        Ok(sources) => Json(serde_json::json!({ "sources": sources })).into_response(),
        Err(e) => {
            tawai_core::utils::logger::error(&format!("list editable sources failed: {}", e));
            axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
