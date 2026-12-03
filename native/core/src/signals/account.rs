use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::utils::redacted::Redacted;

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct GenerateApiKeyRequest {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub user_id: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ApiKeyResponse {
    #[serde(default)]
    pub id: String,
    #[schema(value_type = String)]
    pub api_key: Redacted<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UserListItem {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub role: String,
    #[schema(value_type = String)]
    pub api_key: Redacted<String>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct GetUserByUsernameRequest {
    #[serde(default)]
    pub id: String,
    pub username: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct GetUserByUsernameResponse {
    #[serde(default)]
    pub id: String,
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub role: String,
    pub found: bool,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct GetUserByIdRequest {
    #[serde(default)]
    pub id: String,
    pub user_id: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct GetUserByIdResponse {
    #[serde(default)]
    pub id: String,
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub role: String,
    pub found: bool,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct ListUsersRequest {
    #[serde(default)]
    pub id: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ListUsersResponse {
    #[serde(default)]
    pub id: String,
    pub users: Vec<UserListItem>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdateAccountRequest {
    #[serde(default)]
    pub id: String,
    pub operator_user_id: String,
    #[schema(value_type = String)]
    pub operator_password: Redacted<String>,
    pub target_user_id: String,
    pub new_username: Option<String>,
    #[schema(value_type = Option<String>)]
    pub new_password: Option<Redacted<String>>,
    pub display_name: Option<String>,
    pub role: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct UpdateAccountResponse {
    #[serde(default)]
    pub id: String,
    pub success: bool,
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub role: String,
    #[schema(value_type = String)]
    pub api_key: Redacted<String>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateAccountRequest {
    #[serde(default)]
    pub id: String,
    pub admin_username: String,
    #[schema(value_type = String)]
    pub admin_password: Redacted<String>,
    pub username: String,
    #[schema(value_type = String)]
    pub password: Redacted<String>,
    pub display_name: Option<String>,
    pub role: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CreateAccountResponse {
    #[serde(default)]
    pub id: String,
    pub success: bool,
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub role: String,
    #[schema(value_type = String)]
    pub api_key: Redacted<String>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct DeleteAccountRequest {
    #[serde(default)]
    pub id: String,
    pub admin_username: String,
    #[schema(value_type = String)]
    pub admin_password: Redacted<String>,
    pub target_username: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DeleteAccountResponse {
    #[serde(default)]
    pub id: String,
    pub success: bool,
    pub username: String,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct VerifyPasswordRequest {
    #[serde(default)]
    pub id: String,
    pub user_id: String,
    #[schema(value_type = String)]
    pub password: Redacted<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct VerifyPasswordResponse {
    #[serde(default)]
    pub id: String,
    pub valid: bool,
}
