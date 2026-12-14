//! Tawai's settings policy over the shared config engine.

use std::path::Path;
use std::sync::OnceLock;

use nadeko_core::config::{AppConfig, ConfigEnv, ConfigSchema, merge_into_with};
use serde_json::Value;

/// The settings schema, embedded at compile time.
const SETTINGS_SCHEMA_TOML: &str = include_str!("../../../../assets/docs/settings_schema.toml");

const TAWAI_ENV: ConfigEnv = ConfigEnv {
    prefix: "TAWAI",
    mappings: &[
        ("TAWAI_SERVER_PORT", "server.port"),
        ("TAWAI_SLSKD_URL", "integrations.slskd.url"),
        ("TAWAI_SLSKD_API_KEY", "integrations.slskd.api_key"),
        ("TAWAI_NADEKODON_URL", "integrations.nadekodon.url"),
        ("TAWAI_NADEKODON_API_KEY", "integrations.nadekodon.api_key"),
    ],
};

static INIT: OnceLock<Result<(), String>> = OnceLock::new();

/// Installs Tawai's schema and environment mappings once per process.
///
/// Repeated calls return the first result, so tests and both entry points can
/// call it without racing.
pub fn init_defaults() -> Result<(), String> {
    INIT.get_or_init(|| {
        nadeko_core::config::init(
            ConfigSchema {
                toml: SETTINGS_SCHEMA_TOML,
            },
            TAWAI_ENV,
        )
    })
    .clone()
}

/// Merges `incoming` into `current` with Tawai's array policy.
pub fn merge_config(current: &Value, incoming: &Value, default: &Value) -> Value {
    merge_into_with(current, incoming, default, Some(merge_config_array))
}

fn merge_config_array(path: &str, current: &[Value], incoming: &[Value]) -> Option<Vec<Value>> {
    (path == "accounts.saved").then(|| merge_saved_accounts(current, incoming))
}

/// Merges saved accounts by identity, keeping a stored nonempty `api_key` when
/// the incoming account omits or blanks it. Accounts missing from `incoming`
/// are deleted; an explicit nonempty incoming key replaces the stored one.
fn merge_saved_accounts(current: &[Value], incoming: &[Value]) -> Vec<Value> {
    incoming
        .iter()
        .map(|account| {
            let Some(prior) = retained_account(current, account) else {
                return account.clone();
            };
            let incoming_key = account.get("api_key").and_then(Value::as_str).unwrap_or("");
            if !incoming_key.trim().is_empty() {
                return account.clone();
            }
            let prior_key = prior.get("api_key").and_then(Value::as_str).unwrap_or("");
            if prior_key.is_empty() {
                return account.clone();
            }
            let mut account = account.clone();
            if let Some(map) = account.as_object_mut() {
                map.insert("api_key".to_string(), Value::String(prior_key.to_string()));
            }
            account
        })
        .collect()
}

/// Finds the single stored account that `account` refers to, or `None` when the
/// identity is missing or ambiguous.
fn retained_account<'a>(current: &'a [Value], account: &Value) -> Option<&'a Value> {
    if let Some(id) = account
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    {
        return unique_match(current, |prior| {
            prior.get("id").and_then(Value::as_str) == Some(id)
        });
    }

    let host = account.get("host").and_then(Value::as_str);
    let port = account.get("port");
    let username = account.get("username").and_then(Value::as_str);
    unique_match(current, |prior| {
        prior
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .is_none()
            && prior.get("host").and_then(Value::as_str) == host
            && prior.get("port") == port
            && prior.get("username").and_then(Value::as_str) == username
    })
}

fn unique_match(current: &[Value], predicate: impl Fn(&Value) -> bool) -> Option<&Value> {
    let mut matches = current.iter().filter(|prior| predicate(prior));
    let first = matches.next()?;
    if matches.next().is_some() {
        None
    } else {
        Some(first)
    }
}

pub fn dash_cache_dir(cfg: &AppConfig) -> String {
    let config_dir = cfg
        .path
        .parent()
        .unwrap_or_else(|| Path::new("/home/tawai/config"));
    config_dir
        .join("..")
        .join("cache")
        .join("dash")
        .to_string_lossy()
        .to_string()
}

pub fn dash_cache_dir_for_track(cfg: &AppConfig, track_id: &str) -> String {
    format!("{}/{}", dash_cache_dir(cfg), track_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nadeko_core::config::{defaults, get_path, set_path};
    use serde_json::json;

    fn default_document() -> Value {
        init_defaults().expect("install config defaults");
        defaults().clone()
    }

    #[test]
    fn merging_saved_accounts_preserves_api_keys() {
        let default = default_document();
        let mut current = default.clone();
        set_path(
            &mut current,
            "accounts.saved",
            json!([
                {
                    "id": "u1",
                    "host": "127.0.0.1",
                    "port": 8181,
                    "username": "alice",
                    "display_name": "Alice",
                    "label": "alice@localhost",
                    "role": "admin",
                    "api_key": "alice-secret"
                },
                {
                    "id": "u2",
                    "host": "127.0.0.1",
                    "port": 8181,
                    "username": "bob",
                    "display_name": "Bob",
                    "label": "bob@localhost",
                    "role": "user",
                    "api_key": "bob-secret"
                }
            ]),
        );

        let incoming = json!({
            "accounts": {
                "saved": [
                    {
                        "id": "u1",
                        "host": "127.0.0.1",
                        "port": 8181,
                        "username": "alice",
                        "display_name": "Alice Updated",
                        "label": "alice@localhost",
                        "role": "admin"
                    },
                    {
                        "id": "u2",
                        "host": "127.0.0.1",
                        "port": 8181,
                        "username": "bob",
                        "display_name": "Bob",
                        "label": "bob@localhost",
                        "role": "user",
                        "api_key": ""
                    },
                    {
                        "id": "u3",
                        "host": "10.0.0.5",
                        "port": 8181,
                        "username": "carol",
                        "display_name": "Carol",
                        "label": "carol@remote",
                        "role": "user",
                        "api_key": ""
                    }
                ]
            }
        });

        let merged = merge_config(&current, &incoming, &default);
        let accounts = get_path(&merged, "accounts.saved")
            .and_then(|v| v.as_array())
            .expect("accounts");
        assert_eq!(accounts.len(), 3);
        assert_eq!(accounts[0]["api_key"], "alice-secret");
        assert_eq!(accounts[0]["display_name"], "Alice Updated");
        assert_eq!(accounts[1]["api_key"], "bob-secret");
        assert_eq!(accounts[2]["api_key"], "");
    }

    #[test]
    fn merging_saved_accounts_replaces_explicit_keys_and_deletes_missing_accounts() {
        let default = default_document();
        let mut current = default.clone();
        set_path(
            &mut current,
            "accounts.saved",
            json!([
                {
                    "id": "u1",
                    "host": "127.0.0.1",
                    "port": 8181,
                    "api_key": "old"
                },
                {
                    "id": "u2",
                    "host": "127.0.0.1",
                    "port": 8181,
                    "api_key": "removed"
                }
            ]),
        );
        let incoming = json!({
            "accounts": {
                "saved": [
                    {
                        "id": "u1",
                        "host": "127.0.0.1",
                        "port": 8181,
                        "api_key": "new"
                    }
                ]
            }
        });

        let merged = merge_config(&current, &incoming, &default);
        let accounts = get_path(&merged, "accounts.saved")
            .and_then(|v| v.as_array())
            .expect("accounts");
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0]["id"], "u1");
        assert_eq!(accounts[0]["api_key"], "new");
    }

    #[test]
    fn merging_saved_accounts_separates_empty_ids_by_username() {
        let default = default_document();
        let mut current = default.clone();
        set_path(
            &mut current,
            "accounts.saved",
            json!([
                {
                    "id": "",
                    "host": "10.0.0.5",
                    "port": 8181,
                    "username": "alice",
                    "api_key": "alice-secret"
                },
                {
                    "id": "",
                    "host": "10.0.0.5",
                    "port": 8181,
                    "username": "bob",
                    "api_key": "bob-secret"
                }
            ]),
        );
        let incoming = json!({
            "accounts": {
                "saved": [
                    {
                        "id": "",
                        "host": "10.0.0.5",
                        "port": 8181,
                        "username": "bob",
                        "api_key": ""
                    }
                ]
            }
        });

        let merged = merge_config(&current, &incoming, &default);
        let accounts = get_path(&merged, "accounts.saved")
            .and_then(|v| v.as_array())
            .expect("accounts");
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0]["username"], "bob");
        assert_eq!(accounts[0]["api_key"], "bob-secret");
    }

    #[test]
    fn merging_saved_accounts_rejects_ambiguous_empty_id_matches() {
        let default = default_document();
        let mut current = default.clone();
        set_path(
            &mut current,
            "accounts.saved",
            json!([
                {
                    "id": "",
                    "host": "10.0.0.5",
                    "port": 8181,
                    "username": "alice",
                    "api_key": "first"
                },
                {
                    "id": "",
                    "host": "10.0.0.5",
                    "port": 8181,
                    "username": "alice",
                    "api_key": "second"
                }
            ]),
        );
        let incoming = json!({
            "accounts": {
                "saved": [
                    {
                        "id": "",
                        "host": "10.0.0.5",
                        "port": 8181,
                        "username": "alice",
                        "api_key": ""
                    }
                ]
            }
        });

        let merged = merge_config(&current, &incoming, &default);
        let accounts = get_path(&merged, "accounts.saved")
            .and_then(|v| v.as_array())
            .expect("accounts");
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0]["api_key"], "");
    }
}
