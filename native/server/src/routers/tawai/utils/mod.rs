pub mod img;

use crate::utils::server::SharedState;
use axum::middleware;
use axum::{Router, routing::get};
use nadeko_server::auth::check_api_key;

pub fn create_utils_router(state: SharedState) -> Router<SharedState> {
    Router::new()
        .route("/img", get(img::handle_proxy_image))
        .layer(middleware::from_fn_with_state(
            state.auth.clone(),
            check_api_key,
        ))
}
