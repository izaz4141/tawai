use crate::utils::server::{COOKIE_NAMES, SharedState, build_session_cookies};
use axum::{
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use axum_extra::{TypedHeader, extract::CookieJar};
use headers::{Authorization, authorization::Basic};
use nadeko_core::redacted::Redacted;
use nadeko_core::security;
use nadeko_server::auth::{
    create_jwt_response, create_session_response, refresh_token_user, revoke_refresh_token,
    validate_jwt_request,
};
use serde::{Deserialize, Serialize};
use tawai_core::signals::User;
use tawai_core::utils::logger;
use utoipa::ToSchema;

#[derive(Deserialize)]
pub struct LoginQuery {
    #[serde(default)]
    pub test: bool,
}

#[derive(Serialize, ToSchema)]
pub struct LoginResponse {
    pub user: User,
    #[schema(value_type = String)]
    pub access_token: Redacted<String>,
    #[schema(value_type = String)]
    pub csrf_token: Redacted<String>,
    pub expires_in: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>)]
    pub refresh_token: Option<Redacted<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_expires_in: Option<u64>,
}

#[utoipa::path(
    post,
    path = "/api/tawai/auth/login",
    tags = ["tawai.auth"],
    security(("BasicAuth" = [])),
    responses(
        (status = 200, description = "Login successful", body = LoginResponse),
        (status = 401, description = "Invalid credentials")
    )
)]
pub async fn handle_login(
    State(state): State<SharedState>,
    jar: CookieJar,
    headers: HeaderMap,
    Query(query): Query<LoginQuery>,
    TypedHeader(Authorization(auth)): TypedHeader<Authorization<Basic>>,
) -> impl IntoResponse {
    let mut authorized = false;
    let mut logged_in_user: Option<User> = None;

    let supplied_username = auth.username();
    let supplied_password = auth.password();

    // 1. Try existing JWT
    if let Ok(claims) = validate_jwt_request(&state.auth, &jar, &headers) {
        let db = state.context.db().await;
        let mk = match state.master_key() {
            Ok(key) => key,
            Err(status) => return status.into_response(),
        };
        match tawai_core::db::account::get_user_by_id(db.pool(), &claims.sub, &mk).await {
            Ok(user) => {
                authorized = true;
                logged_in_user = Some(user);
            }
            Err(e) => {
                logger::error(&format!(
                    "[Login] Failed resolving JWT subject '{}': {}",
                    claims.sub, e
                ));
                return (StatusCode::INTERNAL_SERVER_ERROR,).into_response();
            }
        }
    }

    // 2. Fall back to Basic auth against DB users table
    if !authorized {
        let db = state.context.db().await;
        let mk = match state.master_key() {
            Ok(key) => key,
            Err(status) => return status.into_response(),
        };
        match tawai_core::db::account::get_user_by_username(db.pool(), supplied_username, &mk).await
        {
            Ok(user) => match security::validate_password(&user.password_hash, supplied_password) {
                Ok(true) => {
                    authorized = true;
                    logged_in_user = Some(user);
                }
                Ok(false) => {}
                Err(e) => {
                    logger::error(&format!(
                        "[Login] Password check error for '{}': {}",
                        supplied_username, e
                    ));
                    return (StatusCode::INTERNAL_SERVER_ERROR,).into_response();
                }
            },
            Err(e) => {
                logger::debug(&format!(
                    "[Login] Failed looking up '{}': {}",
                    supplied_username, e
                ));
            }
        }
    }

    // 3. Fall back to a still-valid refresh cookie so a browser reload works
    // even after the short-lived access token has expired.
    if !authorized {
        if let Some(token) = jar.get(COOKIE_NAMES.refresh) {
            match refresh_token_user(&state.auth, token.value()).await {
                Ok(Some(user_id)) => {
                    let db = state.context.db().await;
                    let mk = match state.master_key() {
                        Ok(key) => key,
                        Err(status) => return status.into_response(),
                    };
                    match tawai_core::db::account::get_user_by_id(db.pool(), &user_id, &mk).await {
                        Ok(user) => {
                            authorized = true;
                            logged_in_user = Some(user);
                        }
                        Err(e) => {
                            logger::debug(&format!(
                                "[Login] Refresh token subject '{}' is gone: {}",
                                user_id, e
                            ));
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    logger::warn(&format!("[Login] Refresh token lookup failed: {e}"));
                }
            }
        }
    }

    if !authorized {
        return (StatusCode::UNAUTHORIZED,).into_response();
    }

    let user = match logged_in_user {
        Some(user) => user,
        None => {
            logger::error("[Login] Authenticated but user state is missing");
            return (StatusCode::INTERNAL_SERVER_ERROR,).into_response();
        }
    };

    if query.test {
        let jwt_response = match create_jwt_response(&state.auth, &user.id) {
            Ok(res) => res,
            Err(e) => {
                logger::error(&format!(
                    "[Login] Failed to issue JWT for '{}': {}",
                    user.username, e
                ));
                return (StatusCode::INTERNAL_SERVER_ERROR,).into_response();
            }
        };

        return axum::Json(LoginResponse {
            user,
            access_token: jwt_response.access_token,
            csrf_token: jwt_response.csrf_token,
            expires_in: jwt_response.expires_in,
            refresh_token: None,
            refresh_expires_in: None,
        })
        .into_response();
    }

    let session = match create_session_response(&state.auth, &user.id).await {
        Ok(res) => res,
        Err(e) => {
            logger::error(&format!(
                "[Login] Failed to issue session for '{}': {}",
                user.username, e
            ));
            return (StatusCode::INTERNAL_SERVER_ERROR,).into_response();
        }
    };

    // Only invalidate the previous credential once its replacement exists, so
    // a failed session creation leaves the caller logged in.
    if let Some(existing) = jar.get(COOKIE_NAMES.refresh) {
        if let Err(e) = revoke_refresh_token(&state.auth, existing.value()).await {
            logger::warn(&format!(
                "[Login] Failed revoking previous refresh token: {e}"
            ));
        }
    }

    let jar = build_session_cookies(jar, &session);

    (
        jar,
        axum::Json(LoginResponse {
            user,
            access_token: session.access_token,
            csrf_token: session.csrf_token,
            expires_in: session.expires_in,
            refresh_token: Some(session.refresh_token),
            refresh_expires_in: Some(session.refresh_expires_in),
        }),
    )
        .into_response()
}
