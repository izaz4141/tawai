use crate::secret;
use rinf::{DartSignal, RustSignal};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, DartSignal)]
pub struct RequestNewApiKey {
    pub id: String,
    pub user_id: String,
}

#[derive(Debug, Serialize, RustSignal)]
pub struct NewApiKey {
    pub id: String,
    pub encrypted_api_key: secret::String,
    pub decrypted_api_key: secret::String,
}

#[derive(Debug, Deserialize, DartSignal)]
pub struct DecryptRequest {
    pub id: String,
    pub encrypted_key: secret::String,
}

#[derive(Debug, Serialize, RustSignal)]
pub struct DecryptResponse {
    pub id: String,
    pub decrypted_key: secret::String,
}

#[derive(Debug, Deserialize, DartSignal)]
pub struct EncryptRequest {
    pub id: String,
    pub plain_key: secret::String,
}

#[derive(Debug, Serialize, RustSignal)]
pub struct EncryptResponse {
    pub id: String,
    pub encrypted_key: secret::String,
}

#[derive(Deserialize, DartSignal)]
pub struct GenerateMasterKeyRequest {
    pub id: String,
}

#[derive(Serialize, RustSignal)]
pub struct GenerateMasterKeyResponse {
    pub id: String,
    pub success: bool,
    pub error: Option<String>,
}

#[derive(Debug, Deserialize, DartSignal)]
pub struct Login {
    pub id: String,
    pub iuser: String,
    pub ipass: secret::String,
    pub ruser: String,
    pub rpass: secret::String,
}

#[derive(Serialize, RustSignal)]
pub struct LoginResult {
    pub id: String,
    pub success: bool,
    pub user_id: String,
    pub username: String,
}

#[derive(Deserialize, DartSignal)]
pub struct SignInStoredAccount {
    pub id: String,
    pub account_id: String,
}

#[derive(Debug, Serialize, RustSignal)]
pub struct SignInStoredAccountResult {
    pub id: String,
    pub success: bool,
    pub unauthorized: bool,
    pub access_token: secret::String,
    pub csrf_token: secret::String,
    pub expires_in: u64,
    pub refresh_token: secret::String,
    pub refresh_expires_in: u64,
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub role: String,
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::{Login, SignInStoredAccountResult};

    fn login() -> Login {
        Login {
            id: "req".to_string(),
            iuser: "alice".to_string(),
            ipass: "hash-s3cret".into(),
            ruser: "alice".to_string(),
            rpass: "pass-s3cret".into(),
        }
    }

    fn sign_in_result() -> SignInStoredAccountResult {
        SignInStoredAccountResult {
            id: "req".to_string(),
            success: true,
            unauthorized: false,
            access_token: "access-s3cret".into(),
            csrf_token: "csrf-s3cret".into(),
            expires_in: 900,
            refresh_token: "refresh-s3cret".into(),
            refresh_expires_in: 1209600,
            user_id: "id".to_string(),
            username: "alice".to_string(),
            display_name: "Alice".to_string(),
            role: "user".to_string(),
            error: None,
        }
    }

    #[test]
    fn login_debug_redacts_passwords() {
        let debug = format!("{:?}", login());

        assert!(!debug.contains("hash-s3cret"));
        assert!(!debug.contains("pass-s3cret"));
        assert!(debug.contains("Redacted(<redacted>)"));
    }

    #[test]
    fn login_deserialises_passwords() {
        let json = serde_json::json!({
            "id": "req",
            "iuser": "alice",
            "ipass": "hash-s3cret",
            "ruser": "alice",
            "rpass": "pass-s3cret",
        });

        let login = serde_json::from_value::<Login>(json);

        assert!(matches!(
            login,
            Ok(value)
                if value.ipass.as_str() == "hash-s3cret"
                    && value.rpass.as_str() == "pass-s3cret"
        ));
    }

    #[test]
    fn sign_in_result_debug_redacts_tokens() {
        let debug = format!("{:?}", sign_in_result());

        assert!(!debug.contains("access-s3cret"));
        assert!(!debug.contains("csrf-s3cret"));
        assert!(!debug.contains("refresh-s3cret"));
        assert!(debug.contains("Redacted(<redacted>)"));
    }

    #[test]
    fn sign_in_result_serialises_tokens() {
        let json = serde_json::to_value(sign_in_result()).ok();

        assert!(matches!(
            json,
            Some(value)
                if value.get("access_token").and_then(|v| v.as_str()) == Some("access-s3cret")
                    && value.get("csrf_token").and_then(|v| v.as_str()) == Some("csrf-s3cret")
                    && value.get("refresh_token").and_then(|v| v.as_str())
                        == Some("refresh-s3cret")
        ));
    }
}
