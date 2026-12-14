pub mod api;
pub mod decrypt;
pub mod encrypt;
pub mod login;
pub mod logout;
pub mod refresh;
pub mod token;
pub mod verify_password;

use crate::utils::server::SharedState;
use axum::middleware;
use axum::{
    Router,
    routing::{get, post},
};
use nadeko_server::auth::check_api_key;

pub fn create_auth_router(state: SharedState) -> Router<SharedState> {
    let public_router = Router::new()
        .route("/login", post(login::handle_login))
        .route("/refresh", post(refresh::handle_refresh))
        .route("/logout", post(logout::handle_logout));

    let protected_router = Router::new()
        .route("/generate-api", get(api::handle_generate_api))
        .route("/decrypt", post(decrypt::handle_decrypt))
        .route("/encrypt", post(encrypt::handle_encrypt))
        .route("/token", post(token::handle_token))
        .route(
            "/verify-password",
            post(verify_password::handle_verify_password),
        )
        .layer(middleware::from_fn_with_state(
            state.auth.clone(),
            check_api_key,
        ));

    public_router.merge(protected_router).with_state(state)
}
