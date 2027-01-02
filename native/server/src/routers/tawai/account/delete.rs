use crate::utils::server::SharedState;
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use nadeko_core::error::ErrorKind;
use nadeko_server::error::status_code;
use tawai_core::signals::account::{DeleteAccountRequest, DeleteAccountResponse};
use tawai_core::utils::account::delete_user;

#[utoipa::path(
    post,
    path = "/api/tawai/account/delete",
    tags = ["tawai.account"],
    security(("ApiKeyAuth" = [])),
    request_body = DeleteAccountRequest,
    responses(
        (status = 200, description = "Account deleted"),
        (status = 400, description = "Cannot delete the last admin"),
        (status = 401, description = "Invalid admin credentials"),
        (status = 404, description = "Target account not found"),
        (status = 500, description = "Server error")
    ),
)]
pub async fn handle_delete_account(
    State(state): State<SharedState>,
    Json(payload): Json<DeleteAccountRequest>,
) -> impl IntoResponse {
    let db = state.context.db().await;
    let mk = match state.master_key() {
        Ok(key) => key,
        Err(status) => return status.into_response(),
    };

    match delete_user(&db, &mk, &payload).await {
        Ok(response) => (StatusCode::OK, Json(response)).into_response(),
        Err(e) => match e.kind() {
            ErrorKind::Unauthorized | ErrorKind::NotFound | ErrorKind::BadRequest => (
                status_code(e.kind()),
                Json(DeleteAccountResponse {
                    id: payload.id,
                    success: false,
                    username: payload.target_username,
                }),
            )
                .into_response(),
            _ => {
                tawai_core::utils::logger::error(&format!("Failed to delete user: {}", e));
                (StatusCode::INTERNAL_SERVER_ERROR,).into_response()
            }
        },
    }
}
