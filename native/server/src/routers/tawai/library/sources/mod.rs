pub mod add;
pub mod editable;
pub mod list;
pub mod remove;
pub mod test;
pub mod update;

use crate::utils::server::SharedState;
use axum::{
    Router,
    routing::{delete, get, post},
};

pub fn create_sources_router() -> Router<SharedState> {
    Router::new()
        .route("/", get(list::handle_list_sources))
        .route("/", post(add::handle_add_source))
        .route("/editable", get(editable::handle_list_editable_sources))
        .route("/test", post(test::handle_test_source))
        .route(
            "/{id}",
            delete(remove::handle_remove_source).patch(update::handle_update_source),
        )
}
