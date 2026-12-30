use axum::{
    Json,
    extract::{Extension, State},
    response::IntoResponse,
};
use tawai_core::db::library_source;
use tawai_core::libsources::access_rule::normalize_access_rule;
use tawai_core::libsources::rule::SourceRules;
use tawai_core::signals::library::{AddLibrarySourceRequest, AddLibrarySourceResponse};

use crate::utils::server::SharedState;

pub async fn handle_add_source(
    State(state): State<SharedState>,
    Extension(user_id): Extension<String>,
    Json(payload): Json<AddLibrarySourceRequest>,
) -> impl IntoResponse {
    let current = match state.current_user(&user_id).await {
        Ok(current) => current,
        Err(e) => return nadeko_server::error::ApiError::from(e).into_response(),
    };
    let db = &current.db;
    let mk = &current.mk;
    let user = &current.user;

    let access_rule = match normalize_access_rule(&payload.access_rule) {
        Ok(rule) => rule,
        Err(e) => {
            tawai_core::utils::logger::warn(&format!("invalid library source access rule: {e}"));
            return (
                axum::http::StatusCode::BAD_REQUEST,
                Json(AddLibrarySourceResponse {
                    id: payload.id,
                    source_id: String::new(),
                    success: false,
                }),
            )
                .into_response();
        }
    };
    let rules = payload
        .rules
        .apply(&SourceRules::defaults_for(&payload.source_type));
    match library_source::add_source(
        db.pool(),
        &user.id,
        &payload.urls,
        &payload.name,
        &payload.source_type,
        &access_rule,
        &rules,
        mk,
    )
    .await
    {
        Ok(source_id) => Json(AddLibrarySourceResponse {
            id: payload.id,
            source_id,
            success: true,
        })
        .into_response(),
        Err(e) => {
            tawai_core::utils::logger::error(&format!("add source failed: {}", e));
            (
                nadeko_server::error::status_code(e.kind()),
                Json(AddLibrarySourceResponse {
                    id: payload.id,
                    source_id: String::new(),
                    success: false,
                }),
            )
                .into_response()
        }
    }
}
