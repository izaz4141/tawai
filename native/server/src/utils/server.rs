use tawai_core as tcore;
use tcore::app_context::{AppContext, OperationSignals};
use tcore::utils;

use crate::routers::create_router;
use crate::utils::auth::TawaiAuth;
use crate::utils::dash_locks::DashGenerationLocks;
use crate::utils::ratelimit::RateLimiters;

use axum::Router;
use axum::http::StatusCode;
use axum_extra::extract::CookieJar;
use nadeko_core::error::AppError;
use nadeko_core::master_key::KeyBytes;
use nadeko_server::auth::{AuthState, JwtResponse, SessionResponse};
use nadeko_server::cookies::{CookieNames, SessionTokens};
use std::env;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

/// The cookie names and flags Tawai's auth routes use.
pub const COOKIE_NAMES: CookieNames = CookieNames {
    jwt: "tawai_jwt",
    csrf: "tawai_csrf",
    refresh: "tawai_refresh",
    secure: true,
};

pub struct CurrentUser {
    pub db: Arc<tawai_core::db::database::DatabaseManager>,
    pub mk: KeyBytes,
    pub user: tawai_core::signals::User,
}

#[derive(Clone)]
pub struct AppState {
    pub context: Arc<AppContext>,
    pub auth: AuthState<TawaiAuth>,
    pub rate_limiters: Arc<RateLimiters>,
    pub dash_generation_locks: Arc<DashGenerationLocks>,
}
pub type SharedState = Arc<AppState>;

impl AppState {
    pub fn new(context: Arc<AppContext>) -> Arc<Self> {
        let auth = AuthState::new(Arc::new(TawaiAuth::new(context.clone())), COOKIE_NAMES);
        Arc::new(Self {
            context,
            auth,
            dash_generation_locks: Arc::new(DashGenerationLocks::new()),
            rate_limiters: Arc::new(RateLimiters::new()),
        })
    }

    /// Returns a zeroized-on-drop copy of the master key, logging the reason
    /// when it is unavailable.
    pub fn master_key(&self) -> Result<KeyBytes, StatusCode> {
        self.context.master_key_bytes().map_err(|e| {
            tcore::utils::logger::error(&format!("master key unavailable: {e}"));
            StatusCode::INTERNAL_SERVER_ERROR
        })
    }

    /// Loads the master key and authenticated user for a request.
    pub async fn current_user(&self, user_id: &str) -> Result<CurrentUser, AppError> {
        let mk = self.context.master_key_bytes().map_err(|e| {
            tcore::utils::logger::error(&format!("master key unavailable: {e}"));
            AppError::internal("Master key unavailable")
        })?;
        let db = self.context.db().await;
        let user = tawai_core::db::account::get_user_by_id(db.pool(), user_id, &mk)
            .await
            .map_err(|_| AppError::unauthorized("User not found"))?;
        Ok(CurrentUser { db, mk, user })
    }
}

pub fn build_jwt_cookie(jar: CookieJar, jwt: &JwtResponse) -> CookieJar {
    nadeko_server::cookies::build_jwt_cookies(
        jar,
        COOKIE_NAMES,
        jwt.expires_in as i64,
        jwt.access_token.expose(),
        jwt.csrf_token.expose(),
    )
}

pub fn build_session_cookies(jar: CookieJar, session: &SessionResponse) -> CookieJar {
    nadeko_server::cookies::build_session_cookies(
        jar,
        COOKIE_NAMES,
        &SessionTokens {
            access_token: session.access_token.expose(),
            csrf_token: session.csrf_token.expose(),
            refresh_token: session.refresh_token.expose(),
            expires_in: session.expires_in as i64,
            refresh_expires_in: session.refresh_expires_in as i64,
        },
    )
}

#[derive(Debug)]
pub enum ServerExit {
    Restart,
    Shutdown,
    BindFailed(std::io::Error),
}

pub async fn run_server(
    router: Router,
    port: u16,
    operation_signals: Arc<OperationSignals>,
) -> ServerExit {
    if operation_signals.shutdown_requested() {
        return ServerExit::Shutdown;
    }

    let host = env::var("TAWAI_SERVER_HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
    let addr: SocketAddr = match host.parse() {
        Ok(ip) => SocketAddr::new(ip, port),
        Err(_) => SocketAddr::from(([127, 0, 0, 1], port)),
    };
    utils::logger::debug(&format!("HTTP server listening on {}", addr));

    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => listener,
        Err(e) => {
            utils::logger::error(&format!("Failed to bind HTTP server: {}", e));
            return ServerExit::BindFailed(e);
        }
    };

    let shutdown_signals = operation_signals.clone();
    let serve = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        tokio::select! {
            _ = shutdown_signals.restart_server.notified() => {}
            _ = shutdown_signals.wait_for_shutdown() => {}
        }
    });

    if let Err(e) = serve.await {
        utils::logger::error(&format!("HTTP server error: {}", e));
    }

    if operation_signals.shutdown_requested() {
        utils::logger::debug("Shutdown signal received, stopping HTTP server...");
        ServerExit::Shutdown
    } else {
        ServerExit::Restart
    }
}

pub async fn run_server_loop(state: SharedState) {
    loop {
        let port = {
            let app_cfg = state.context.cfg().await;
            nadeko_core::config::get_path(&app_cfg.value, "server.port")
                .and_then(|v| v.as_u64())
                .unwrap_or(8181) as u16
        };

        let router = create_router(state.clone());

        let operation_signals = state.context.operation_signals.clone();

        match run_server(router, port, operation_signals).await {
            ServerExit::Shutdown => {
                utils::logger::debug("Shutting down application...");
                state.context.shutdown().await;
                break;
            }
            ServerExit::Restart => {
                utils::logger::debug("Restarting HTTP server...");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            ServerExit::BindFailed(_) => {
                utils::logger::debug("Retrying HTTP server after bind failure...");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    }
}
