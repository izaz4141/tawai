use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::utils::redacted::Redacted;

pub mod account;
pub mod crypt;
pub mod discovery;
pub mod download;
pub mod identify;
pub mod library;
pub mod metadata;
pub mod playback;
pub mod settings;
pub mod tools;
pub mod version;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct User {
    pub id: String,
    pub username: String,
    pub display_name: String,
    #[serde(default, skip_serializing)]
    #[schema(ignore)]
    pub password_hash: Redacted<String>,
    #[schema(value_type = String)]
    pub api_key: Redacted<String>,
    pub role: String,
    pub created_at: String,
    pub updated_at: String,
}
