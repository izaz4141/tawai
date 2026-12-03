use crate::secret;
use rinf::{DartSignal, RustSignal, SignalPiece};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, DartSignal)]
pub struct GenerateApiKeyRequest {
    pub id: String,
    pub user_id: String,
}

#[derive(Debug, Serialize, RustSignal)]
pub struct ApiKeyResponse {
    pub id: String,
    pub api_key: secret::String,
}

#[derive(Deserialize, DartSignal)]
pub struct GetUserByUsernameRequest {
    pub id: String,
    pub username: String,
}

#[derive(Serialize, RustSignal)]
pub struct GetUserByUsernameResponse {
    pub id: String,
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub role: String,
    pub found: bool,
}

#[derive(Deserialize, DartSignal)]
pub struct GetUserByIdRequest {
    pub id: String,
    pub user_id: String,
}

#[derive(Serialize, RustSignal)]
pub struct GetUserByIdResponse {
    pub id: String,
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub role: String,
    pub found: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, SignalPiece)]
pub struct UserListItem {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub role: String,
    pub api_key: secret::String,
}

impl From<tawai_core::signals::account::UserListItem> for UserListItem {
    fn from(u: tawai_core::signals::account::UserListItem) -> Self {
        Self {
            id: u.id,
            username: u.username,
            display_name: u.display_name,
            role: u.role,
            api_key: u.api_key.into(),
        }
    }
}

#[derive(Deserialize, DartSignal)]
pub struct ListUsersRequest {
    pub id: String,
}

#[derive(Serialize, RustSignal)]
pub struct ListUsersResponse {
    pub id: String,
    pub users: Vec<UserListItem>,
}

#[derive(Debug, Deserialize, DartSignal)]
pub struct UpdateAccountRequest {
    pub id: String,
    pub operator_user_id: String,
    pub operator_password: secret::String,
    pub target_user_id: String,
    pub new_username: Option<String>,
    pub new_password: Option<secret::String>,
    pub display_name: Option<String>,
    pub role: Option<String>,
}

#[derive(Debug, Serialize, RustSignal)]
pub struct UpdateAccountResponse {
    pub id: String,
    pub success: bool,
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub role: String,
    pub api_key: secret::String,
}

#[derive(Debug, Deserialize, DartSignal)]
pub struct CreateAccountRequest {
    pub id: String,
    pub admin_username: String,
    pub admin_password: secret::String,
    pub username: String,
    pub password: secret::String,
    pub display_name: Option<String>,
    pub role: Option<String>,
}

#[derive(Debug, Serialize, RustSignal)]
pub struct CreateAccountResponse {
    pub id: String,
    pub success: bool,
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub role: String,
    pub api_key: secret::String,
}

#[derive(Debug, Deserialize, DartSignal)]
pub struct DeleteAccountRequest {
    pub id: String,
    pub admin_username: String,
    pub admin_password: secret::String,
    pub target_username: String,
}

#[derive(Serialize, RustSignal)]
pub struct DeleteAccountResponse {
    pub id: String,
    pub success: bool,
    pub username: String,
}

#[derive(Debug, Deserialize, DartSignal)]
pub struct VerifyPasswordRequest {
    pub id: String,
    pub user_id: String,
    pub password: secret::String,
}

#[derive(Serialize, RustSignal)]
pub struct VerifyPasswordResponse {
    pub id: String,
    pub valid: bool,
}

#[cfg(test)]
mod tests {
    use super::{CreateAccountRequest, UserListItem};

    fn user_list_item() -> UserListItem {
        UserListItem {
            id: "id".to_string(),
            username: "alice".to_string(),
            display_name: "Alice".to_string(),
            role: "user".to_string(),
            api_key: "key-s3cret".into(),
        }
    }

    fn create_account_request() -> CreateAccountRequest {
        CreateAccountRequest {
            id: "req".to_string(),
            admin_username: "admin".to_string(),
            admin_password: "admin-s3cret".into(),
            username: "alice".to_string(),
            password: "user-s3cret".into(),
            display_name: None,
            role: None,
        }
    }

    #[test]
    fn user_list_item_debug_redacts_the_api_key() {
        let debug = format!("{:?}", user_list_item());

        assert!(!debug.contains("key-s3cret"));
        assert!(debug.contains("Redacted(<redacted>)"));
    }

    #[test]
    fn user_list_item_serialises_the_api_key() {
        let json = serde_json::to_value(user_list_item()).ok();

        assert!(matches!(
            json,
            Some(value) if value.get("api_key").and_then(|v| v.as_str()) == Some("key-s3cret")
        ));
    }

    #[test]
    fn create_account_request_debug_redacts_passwords() {
        let debug = format!("{:?}", create_account_request());

        assert!(!debug.contains("admin-s3cret"));
        assert!(!debug.contains("user-s3cret"));
        assert!(debug.contains("Redacted(<redacted>)"));
    }

    #[test]
    fn create_account_request_deserialises_passwords() {
        let json = serde_json::json!({
            "id": "req",
            "admin_username": "admin",
            "admin_password": "admin-s3cret",
            "username": "alice",
            "password": "user-s3cret",
            "display_name": null,
            "role": null,
        });

        let request = serde_json::from_value::<CreateAccountRequest>(json);

        assert!(matches!(
            request,
            Ok(value)
                if value.admin_password.as_str() == "admin-s3cret"
                    && value.password.as_str() == "user-s3cret"
        ));
    }
}
