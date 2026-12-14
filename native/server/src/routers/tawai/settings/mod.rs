pub mod global;
pub mod user;

use crate::utils::server::SharedState;
use axum::{
    Router, middleware,
    routing::{get, put},
};
use nadeko_server::auth::{check_api_key, require_admin};

pub fn create_settings_router(state: SharedState) -> Router<SharedState> {
    // Any authenticated user may read the global settings (with a reduced key
    // set for non-admins); only admins may change them.
    let global_read_router = Router::new()
        .route("/global", get(global::handle_get_global_settings))
        .layer(middleware::from_fn_with_state(
            state.auth.clone(),
            check_api_key,
        ));

    let global_write_router = Router::new()
        .route("/global", put(global::handle_update_global_settings))
        .layer(middleware::from_fn_with_state(
            state.auth.clone(),
            require_admin,
        ));

    let user_router = Router::new()
        .route("/user", get(user::handle_get_all_user_settings))
        .route(
            "/user/{key}",
            get(user::handle_get_user_setting).put(user::handle_set_user_setting),
        )
        .layer(middleware::from_fn_with_state(
            state.auth.clone(),
            check_api_key,
        ));

    Router::new()
        .merge(global_read_router)
        .merge(global_write_router)
        .merge(user_router)
        .with_state(state)
}
