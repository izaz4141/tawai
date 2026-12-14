use crate::utils::server::SharedState;
use axum::Json;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use nadeko_server::auth::{SessionResponse, create_session_response};

/// Issues a session for a caller already authenticated by its API key. The key
/// is exchanged once, so it never has to be sent on every request; the
/// returned refresh token renews the session and can be revoked server-side.
#[utoipa::path(
    post,
    path = "/api/tawai/auth/token",
    tags = ["tawai.auth"],
    security(("ApiKeyAuth" = [])),
    responses(
        (status = 200, description = "Session issued", body = SessionResponse),
        (status = 401, description = "Missing or invalid API key"),
        (status = 500, description = "Failed to issue the session")
    )
)]
pub async fn handle_token(
    State(state): State<SharedState>,
    Extension(user_id): Extension<String>,
) -> impl IntoResponse {
    match create_session_response(&state.auth, &user_id).await {
        Ok(session) => Json(session).into_response(),
        Err(e) => {
            tawai_core::utils::logger::error(&format!(
                "Failed to issue session for '{}': {e}",
                user_id
            ));
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
