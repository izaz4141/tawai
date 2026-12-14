use crate::utils::server::{COOKIE_NAMES, SharedState, build_session_cookies};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use axum_extra::extract::CookieJar;
use nadeko_server::auth::refresh_session;
use tawai_core::utils::logger;

#[utoipa::path(
    post,
    path = "/api/tawai/auth/refresh",
    tags = ["tawai.auth"],
    responses(
        (status = 200, description = "Session refreshed"),
        (status = 401, description = "Missing, expired, or revoked refresh token")
    )
)]
pub async fn handle_refresh(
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

    let Some(token) = token else {
        return (StatusCode::UNAUTHORIZED,).into_response();
    };

    match refresh_session(&state.auth, &token).await {
        Ok(Some(session)) => {
            let jar = build_session_cookies(jar, &session);
            (jar, Json(session)).into_response()
        }
        Ok(None) => (StatusCode::UNAUTHORIZED,).into_response(),
        Err(e) => {
            logger::error(&format!("Failed to refresh session: {e}"));
            (StatusCode::INTERNAL_SERVER_ERROR,).into_response()
        }
    }
}
