use crate::utils::security::create_session_response;
use crate::utils::server::SharedState;
use axum::Json;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;

/// Issues a session for a caller already authenticated by its API key, so a
/// client that holds the key outside the app can obtain short-lived tokens
/// without the key ever being sent to the UI layer. The refresh token lets the
/// client renew the session for up to two weeks.
pub async fn handle_token(
    State(state): State<SharedState>,
    Extension(user_id): Extension<String>,
) -> impl IntoResponse {
    match create_session_response(&state, &user_id).await {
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
