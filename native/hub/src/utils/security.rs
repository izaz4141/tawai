use std::sync::Arc;
use std::time::Duration;

extern crate tawai_core as core;
use crate::secret;
use crate::signals::crypt::{Login, LoginResult, SignInStoredAccount, SignInStoredAccountResult};
use core::db::account;
use core::utils::config::get_path;
use core::utils::security::validate_password;
use rinf::{DartSignal, RustSignal};
use serde::Deserialize;
use tawai_core::app_context::AppContext;

use crate::utils::master_key_or_log;

pub async fn handle_login(context: Arc<AppContext>) {
    let receiver = Login::get_dart_signal_receiver();
    while let Some(signal_pack) = receiver.recv().await {
        let msg = signal_pack.message;

        let success =
            validate_password(msg.rpass.as_str(), msg.ipass.as_str()).unwrap_or(false)
                & (msg.iuser == msg.ruser);

        let Some(mk) = master_key_or_log(&context) else {
            LoginResult {
                id: msg.id,
                success: false,
                user_id: String::new(),
                username: msg.iuser,
            }
            .send_signal_to_dart();
            continue;
        };
        let db = context.db().await;
        let (user_id, username) =
            match account::get_user_by_username(db.pool(), &msg.iuser, &mk).await {
                Ok(u) => (u.id, u.username),
                Err(_) => (String::new(), msg.iuser.clone()),
            };

        LoginResult {
            id: msg.id.clone(),
            success,
            user_id,
            username,
        }
        .send_signal_to_dart();
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    csrf_token: String,
    #[serde(default)]
    expires_in: u64,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    refresh_expires_in: u64,
}

const TOKEN_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

fn token_url(host: &str, port: u64) -> String {
    let host = host.trim_end_matches('/');
    let base = if host.contains("://") {
        host.to_string()
    } else {
        format!("http://{host}")
    };
    format!("{base}:{port}/api/tawai/auth/token")
}

struct StoredAccount {
    api_key: String,
    host: String,
    port: u64,
    username: String,
    display_name: String,
    role: String,
}

fn find_stored_account(
    value: &serde_json::Value,
    account_id: &str,
) -> Result<StoredAccount, String> {
    let account = get_path(value, "accounts.saved")
        .and_then(|v| v.as_array())
        .and_then(|accounts| {
            accounts
                .iter()
                .find(|acc| acc.get("id").and_then(|v| v.as_str()) == Some(account_id))
        })
        .ok_or_else(|| "Saved account not found".to_string())?;

    let api_key = account
        .get("api_key")
        .and_then(|v| v.as_str())
        .filter(|key| !key.is_empty())
        .ok_or_else(|| "Saved account has no stored credential".to_string())?;

    Ok(StoredAccount {
        api_key: api_key.to_string(),
        host: account
            .get("host")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        port: account.get("port").and_then(|v| v.as_u64()).unwrap_or(8181),
        username: account
            .get("username")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        display_name: account
            .get("display_name")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        role: account
            .get("role")
            .and_then(|v| v.as_str())
            .unwrap_or("user")
            .to_string(),
    })
}

fn failure(
    id: String,
    account_id: String,
    error: String,
    unauthorized: bool,
) -> SignInStoredAccountResult {
    SignInStoredAccountResult {
        id,
        success: false,
        unauthorized,
        access_token: secret::String::default(),
        csrf_token: secret::String::default(),
        expires_in: 0,
        refresh_token: secret::String::default(),
        refresh_expires_in: 0,
        user_id: account_id,
        username: String::new(),
        display_name: String::new(),
        role: String::new(),
        error: Some(error),
    }
}

pub async fn handle_sign_in_stored_account(context: Arc<AppContext>) {
    let receiver = SignInStoredAccount::get_dart_signal_receiver();
    while let Some(signal_pack) = receiver.recv().await {
        let msg = signal_pack.message;

        let account = match find_stored_account(&context.cfg().await.value, &msg.account_id) {
            Ok(account) => account,
            Err(error) => {
                failure(msg.id, msg.account_id, error, false).send_signal_to_dart();
                continue;
            }
        };

        let url = token_url(&account.host, account.port);

        let response = context
            .client()
            .post(url)
            .header("X-API-Key", &account.api_key)
            .timeout(TOKEN_REQUEST_TIMEOUT)
            .send()
            .await;

        let tokens = match response {
            Ok(response) if response.status().is_success() => {
                match response.json::<TokenResponse>().await {
                    Ok(tokens) => tokens,
                    Err(e) => {
                        failure(
                            msg.id,
                            msg.account_id,
                            format!("Invalid token response: {e}"),
                            false,
                        )
                        .send_signal_to_dart();
                        continue;
                    }
                }
            }
            Ok(response) => {
                let status = response.status();
                failure(
                    msg.id,
                    msg.account_id,
                    format!("Token exchange failed: {status}"),
                    status == reqwest::StatusCode::UNAUTHORIZED
                        || status == reqwest::StatusCode::FORBIDDEN,
                )
                .send_signal_to_dart();
                continue;
            }
            Err(e) => {
                failure(
                    msg.id,
                    msg.account_id,
                    format!("Token exchange failed: {e}"),
                    false,
                )
                .send_signal_to_dart();
                continue;
            }
        };

        SignInStoredAccountResult {
            id: msg.id,
            success: true,
            unauthorized: false,
            access_token: tokens.access_token.into(),
            csrf_token: tokens.csrf_token.into(),
            expires_in: tokens.expires_in,
            refresh_token: tokens.refresh_token.into(),
            refresh_expires_in: tokens.refresh_expires_in,
            user_id: msg.account_id,
            username: account.username,
            display_name: account.display_name,
            role: account.role,
            error: None,
        }
        .send_signal_to_dart();
    }
}

#[cfg(test)]
mod tests {
    use super::token_url;

    #[test]
    fn token_url_adds_scheme_and_port_to_bare_host() {
        assert_eq!(
            token_url("127.0.0.1", 8181),
            "http://127.0.0.1:8181/api/tawai/auth/token"
        );
    }

    #[test]
    fn token_url_keeps_existing_scheme() {
        assert_eq!(
            token_url("https://example.com", 443),
            "https://example.com:443/api/tawai/auth/token"
        );
    }

    #[test]
    fn token_url_trims_trailing_slashes_before_port() {
        assert_eq!(
            token_url("https://example.com/", 8181),
            "https://example.com:8181/api/tawai/auth/token"
        );
        assert_eq!(
            token_url("127.0.0.1///", 8181),
            "http://127.0.0.1:8181/api/tawai/auth/token"
        );
    }
}
