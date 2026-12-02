use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use axum_extra::extract::{
    CookieJar,
    cookie::{Cookie, SameSite},
};
use time::Duration as TimeDuration;

use crate::utils::security::revoke_refresh_token;
use crate::utils::server::SharedState;

fn remove_session_cookies(jar: CookieJar) -> CookieJar {
    let jwt = Cookie::build(("tawai_jwt", ""))
        .path("/")
        .secure(true)
        .http_only(true)
        .same_site(SameSite::Lax)
        .max_age(TimeDuration::ZERO)
        .build();
    let csrf = Cookie::build(("tawai_csrf", ""))
        .path("/")
        .secure(true)
        .same_site(SameSite::Lax)
        .max_age(TimeDuration::ZERO)
        .build();
    let refresh = Cookie::build(("tawai_refresh", ""))
        .path("/")
        .secure(true)
        .http_only(true)
        .same_site(SameSite::Lax)
        .max_age(TimeDuration::ZERO)
        .build();
    jar.add(jwt).add(csrf).add(refresh)
}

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
            jar.get("tawai_refresh")
                .map(|cookie| cookie.value().to_string())
        });

    if let Some(token) = token {
        if let Err(e) = revoke_refresh_token(&state, &token).await {
            tawai_core::utils::logger::error(&format!("Failed to revoke refresh token: {e}"));
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    }

    (remove_session_cookies(jar), StatusCode::OK).into_response()
}
