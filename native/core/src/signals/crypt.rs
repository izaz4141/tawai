use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::utils::redacted::Redacted;

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct RequestNewApiKey {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub user_id: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct NewApiKey {
    #[serde(default)]
    pub id: String,
    #[schema(value_type = String)]
    pub encrypted_api_key: Redacted<String>,
    #[schema(value_type = String)]
    pub decrypted_api_key: Redacted<String>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct DecryptRequest {
    #[serde(default)]
    pub id: String,
    #[schema(value_type = String)]
    pub encrypted_key: Redacted<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DecryptResponse {
    #[serde(default)]
    pub id: String,
    #[schema(value_type = String)]
    pub decrypted_key: Redacted<String>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct EncryptRequest {
    #[serde(default)]
    pub id: String,
    #[schema(value_type = String)]
    pub plain_key: Redacted<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct EncryptResponse {
    #[serde(default)]
    pub id: String,
    #[schema(value_type = String)]
    pub encrypted_key: Redacted<String>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct Login {
    #[serde(default)]
    pub id: String,
    pub iuser: String,
    #[schema(value_type = String)]
    pub ipass: Redacted<String>,
    pub ruser: String,
    #[schema(value_type = String)]
    pub rpass: Redacted<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct LoginResult {
    #[serde(default)]
    pub id: String,
    pub success: bool,
    pub user_id: String,
    pub username: String,
}
