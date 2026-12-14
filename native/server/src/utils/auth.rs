//! Tawai's authentication backend over the shared server auth layer.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::Response;
use nadeko_core::helper::sha256_hex;
use nadeko_core::master_key::KeyBytes;
use nadeko_core::security;
use nadeko_server::auth::{AuthBackend, AuthError, REFRESH_EXPIRY_DAYS};

use crate::utils::server::SharedState;
use tawai_core::app_context::AppContext;
use tawai_core::db::{account, refresh_token};

const SECONDS_PER_DAY: i64 = 86_400;

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn backend_error(error: anyhow::Error) -> AuthError {
    AuthError::Backend(error.to_string())
}

pub struct TawaiAuth {
    context: Arc<AppContext>,
}

impl TawaiAuth {
    pub fn new(context: Arc<AppContext>) -> Self {
        Self { context }
    }
}

impl AuthBackend for TawaiAuth {
    type Principal = String;

    fn master_key(&self) -> Result<KeyBytes, AuthError> {
        self.context
            .master_key_bytes()
            .map_err(|error| AuthError::Config(error.to_string()))
    }

    async fn verify_credentials(
        &self,
        user: &str,
        password: &str,
    ) -> Result<Option<Self::Principal>, AuthError> {
        let Some(db) = self.context.try_db().await else {
            return Ok(None);
        };
        let Some(user_id) = account::get_user_id_by_username(db.pool(), user)
            .await
            .map_err(backend_error)?
        else {
            return Ok(None);
        };
        let master_key = self.master_key()?;
        let user = account::get_user_by_id(db.pool(), &user_id, &master_key)
            .await
            .map_err(backend_error)?;
        let matches = security::validate_password(&user.password_hash, password).unwrap_or(false);

        Ok(matches.then_some(user.id))
    }

    async fn principal_from_subject(
        &self,
        subject: &str,
    ) -> Result<Option<Self::Principal>, AuthError> {
        let Some(db) = self.context.try_db().await else {
            return Ok(None);
        };
        let role = account::get_user_role(db.pool(), subject)
            .await
            .map_err(backend_error)?;

        Ok(role.map(|_| subject.to_string()))
    }

    async fn principal_from_api_key(
        &self,
        key: &str,
    ) -> Result<Option<Self::Principal>, AuthError> {
        let Some(db) = self.context.try_db().await else {
            return Ok(None);
        };

        account::get_user_id_by_api_key(db.pool(), key)
            .await
            .map_err(backend_error)
    }

    async fn is_admin(&self, principal: &Self::Principal) -> bool {
        let Some(db) = self.context.try_db().await else {
            return false;
        };

        matches!(
            account::get_user_role(db.pool(), principal).await,
            Ok(Some(role)) if role == "admin"
        )
    }

    async fn store_refresh_token(&self, token: &str, subject: &str) -> Result<(), AuthError> {
        let db = self
            .context
            .try_db()
            .await
            .ok_or_else(|| AuthError::Backend("database is not ready".to_string()))?;
        let now = now_secs();
        let expires_at = now + REFRESH_EXPIRY_DAYS as i64 * SECONDS_PER_DAY;

        refresh_token::create(db.pool(), subject, &sha256_hex(token), expires_at, now)
            .await
            .map_err(backend_error)
    }

    async fn load_refresh_token(&self, token: &str) -> Result<Option<String>, AuthError> {
        let Some(db) = self.context.try_db().await else {
            return Ok(None);
        };
        let now = now_secs();
        let hash = sha256_hex(token);
        let Some(user_id) = refresh_token::get_user(db.pool(), &hash, now)
            .await
            .map_err(backend_error)?
        else {
            return Ok(None);
        };
        let expires_at = now + REFRESH_EXPIRY_DAYS as i64 * SECONDS_PER_DAY;
        if !refresh_token::extend(db.pool(), &hash, expires_at, now)
            .await
            .map_err(backend_error)?
        {
            return Ok(None);
        }

        Ok(Some(user_id))
    }

    async fn revoke_refresh_token(&self, token: &str) -> Result<(), AuthError> {
        let db = self
            .context
            .try_db()
            .await
            .ok_or_else(|| AuthError::Backend("database is not ready".to_string()))?;

        refresh_token::delete(db.pool(), &sha256_hex(token))
            .await
            .map_err(backend_error)
    }
}

/// Auth for audio streaming endpoints: accepts an `X-API-Key` header or the
/// `?token=<JWT>` query param used by web players.
pub async fn auth_stream(
    State(state): State<SharedState>,
    req: Request<Body>,
    next: Next,
) -> Result<Response, StatusCode> {
    if let Some(key) = req.headers().get("X-API-Key").and_then(|v| v.to_str().ok())
        && let Ok(Some(principal)) = state.auth.backend().principal_from_api_key(key).await
    {
        let mut req = req;
        req.extensions_mut().insert(principal);
        return Ok(next.run(req).await);
    }

    nadeko_server::auth::auth_query(State(state.auth.clone()), req, next).await
}
