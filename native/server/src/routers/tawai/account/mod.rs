pub mod create;
pub mod delete;
pub mod list;
pub mod update;

use crate::utils::server::SharedState;
use axum::Router;
use axum::middleware;
use axum::routing::{get, post};
use nadeko_server::auth::check_api_key;

pub fn create_account_router(state: SharedState) -> Router<SharedState> {
    Router::new()
        .route("/create", post(create::handle_create_account))
        .route("/delete", post(delete::handle_delete_account))
        .route("/list", get(list::handle_list_users))
        .route("/update", post(update::handle_update_account))
        .layer(middleware::from_fn_with_state(
            state.auth.clone(),
            check_api_key,
        ))
        .with_state(state)
}
