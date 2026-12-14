use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use axum_extra::extract::CookieJar;

use crate::utils::server::{COOKIE_NAMES, SharedState};
use nadeko_server::auth::revoke_refresh_token;

#[utoipa::path(
    post,
    path = "/api/tawai/auth/logout",
    tags = ["tawai.auth"],
    responses(
        (status = 200, description = "Logged out, refresh token revoked, cookies cleared"),
        (status = 500, description = "Refresh token could not be revoked; cookies left intact so the client can retry")
    )
)]
pub async fn handle_logout(
    State(state): State<SharedState>,
    jar: CookieJar,
    headers: HeaderMap,
) -> impl IntoResponse {
    let token = headers
        .get("x-refresh-token")
        .and_then(|value| value.to_str().ok())
        .map(String::from)
        .or_else(|| {
            jar.get(COOKIE_NAMES.refresh)
                .map(|cookie| cookie.value().to_string())
        });

    if let Some(token) = token {
        if let Err(e) = revoke_refresh_token(&state.auth, &token).await {
            tawai_core::utils::logger::error(&format!("Failed to revoke refresh token: {e}"));
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    }

    (
        nadeko_server::cookies::clear_session_cookies(jar, COOKIE_NAMES),
        StatusCode::OK,
    )
        .into_response()
}
