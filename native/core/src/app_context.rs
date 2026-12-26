use std::collections::HashSet;
use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::Result;
use tokio::sync::{Notify, OnceCell, RwLock, watch};
use tracing::Instrument;

use crate::audio;
use crate::db::{account, database::DatabaseManager, library_source, user_settings};
use crate::discovery::sync::{SyncRecsParams, sync_recs};
use crate::signals::library::ScanProgress;
use crate::utils::config::merge_config;
use crate::utils::{cache, logger};
use nadeko_core::config::{
    AppConfig, config_file_mtime, config_to_toml, defaults, environment_server_port, get_path,
    get_path_mut, is_local_host, is_unusable_config, load_config, load_default_config,
    path_is_secret, readonly_default_config, remove_path, schema, set_path, strip_paths,
};
use nadeko_core::master_key::{KeyBytes, MasterKey, MasterKeyError, MasterKeySlot};

#[derive(Debug)]
pub struct OperationSignals {
    pub restart_server: Arc<Notify>,
    shutdown: watch::Sender<bool>,
    pub database_done: Arc<Notify>,
}

impl OperationSignals {
    pub fn new() -> Self {
        let (shutdown, _) = watch::channel(false);
        Self {
            restart_server: Arc::new(Notify::new()),
            shutdown,
            database_done: Arc::new(Notify::new()),
        }
    }

    pub fn request_restart(&self) {
        self.restart_server.notify_waiters();
    }

    pub fn request_shutdown(&self) {
        self.shutdown.send_replace(true);
    }

    pub fn shutdown_requested(&self) -> bool {
        *self.shutdown.borrow()
    }

    pub async fn wait_for_shutdown(&self) {
        let mut shutdown = self.shutdown.subscribe();
        if *shutdown.borrow() {
            return;
        }
        let _ = shutdown.changed().await;
    }
}

impl Default for OperationSignals {
    fn default() -> Self {
        Self::new()
    }
}

pub struct AppContext {
    db: OnceCell<Arc<DatabaseManager>>,
    client: reqwest::Client,
    config: Arc<RwLock<Option<Arc<AppConfig>>>>,
    pub operation_signals: Arc<OperationSignals>,
    pub version: OnceCell<String>,
    master_key: MasterKeySlot,
    pub scan_running: Arc<AtomicBool>,
    pub scan_progress: Arc<RwLock<Option<ScanProgress>>>,
}

impl fmt::Debug for AppContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppContext")
            .field("operation_signals", &self.operation_signals)
            .finish()
    }
}

impl AppContext {
    pub fn new(client: reqwest::Client) -> Arc<Self> {
        Arc::new(AppContext {
            db: OnceCell::new(),
            client,
            config: Arc::new(RwLock::new(None)),
            operation_signals: Arc::new(OperationSignals::new()),
            version: OnceCell::new(),
            master_key: MasterKeySlot::new(),
            scan_running: Arc::new(AtomicBool::new(false)),
            scan_progress: Arc::new(RwLock::new(None)),
        })
    }

    pub async fn version(&self) -> &str {
        self.version
            .get_or_init(|| async {
                if let Ok(content) = std::fs::read_to_string("./assets/docs/pubspec.yaml") {
                    let (version, build) = nadeko_core::version::parse_pubspec_version(&content);
                    if let Some(version) = version {
                        return match build {
                            Some(build) => format!("{}+{}", version, build),
                            None => version,
                        };
                    }
                }
                "Unknown".to_string()
            })
            .await
    }

    pub fn client(&self) -> &reqwest::Client {
        &self.client
    }

    /// Stores the process-wide master key. Succeeds when no key is set or when
    /// the supplied key matches the stored one; a different key is rejected.
    pub fn set_master_key(&self, key: MasterKey) -> Result<(), MasterKeyError> {
        self.master_key.install(key)
    }

    /// Returns a zeroized-on-drop copy of the master key for use across an
    /// `await`.
    pub fn master_key_bytes(&self) -> Result<KeyBytes, MasterKeyError> {
        self.master_key.bytes()
    }

    pub fn has_master_key(&self) -> bool {
        self.master_key.is_set()
    }

    /// Reports whether the installed key equals `key`.
    pub fn master_key_matches(&self, key: &MasterKey) -> bool {
        self.master_key.matches(key)
    }

    pub async fn db(&self) -> Arc<DatabaseManager> {
        self.db
            .get()
            .unwrap_or_else(|| {
                let bt = std::backtrace::Backtrace::force_capture();
                panic!("DatabaseManager not initialized; called from:\n{bt}")
            })
            .clone()
    }

    /// Database handle when [`Self::init_database`] has completed.
    pub async fn try_db(&self) -> Option<Arc<DatabaseManager>> {
        self.db.get().cloned()
    }

    pub async fn cfg(&self) -> Arc<AppConfig> {
        let current_config = self
            .config
            .read()
            .await
            .as_ref()
            .unwrap_or_else(|| {
                let bt = std::backtrace::Backtrace::force_capture();
                panic!("No config loaded; called from:\n{bt}")
            })
            .clone();
        let current_path = current_config.path.clone();
        let current_mtime = current_config.mtime;

        let observed_mtime = config_file_mtime(&current_path).await;

        let need_reload = match observed_mtime {
            Some(mtime) => mtime != current_mtime,
            None => {
                // The rejected file is gone (or unreadable). Forget the cached
                // rejection so a file that reappears is loaded again.
                if !current_config.writable && current_mtime != 0 {
                    let refreshed =
                        readonly_default_config(current_path.to_string_lossy().into_owned(), 0);
                    *self.config.write().await = Some(refreshed.clone());
                    return refreshed;
                }
                false
            }
        };

        if !need_reload {
            return current_config;
        }

        let mut write = self.config.write().await;
        let key = self.master_key_bytes().ok();
        match load_config(
            current_path
                .to_str()
                .unwrap_or_else(|| {
                    let bt = std::backtrace::Backtrace::force_capture();
                    panic!("Invalid config path character; called from:\n{bt}")
                })
                .to_string(),
            key.as_ref(),
        )
        .await
        {
            Ok(new_config) => {
                *write = Some(new_config.clone());
                new_config
            }
            Err(e) => {
                logger::error(&format!("Failed to reload config: {}", e));
                if is_unusable_config(&e) {
                    // Never keep retrying a file that is still on another
                    // schema version or cannot be parsed; remember its mtime
                    // and fall back to defaults until the file changes or
                    // disappears.
                    let rejected = readonly_default_config(
                        current_path.to_string_lossy().into_owned(),
                        observed_mtime.unwrap_or(0),
                    );
                    *write = Some(rejected.clone());
                    rejected
                } else {
                    current_config // fallback to old config
                }
            }
        }
    }

    /// Loads the config file at `path`, or bootstraps a default config when the
    /// file is missing. Returns `true` when a default config was created
    /// (first run). An existing file that cannot be read or parsed is never
    /// overwritten: the process runs on read-only defaults instead.
    pub async fn init_config(&self, path: String) -> Result<bool> {
        let key = self.master_key_bytes().ok();
        let exists = tokio::fs::try_exists(&path).await.unwrap_or(false);
        let (app_config, is_first_run) = if exists {
            let mtime = config_file_mtime(Path::new(&path)).await.unwrap_or(0);
            match load_config(path.clone(), key.as_ref()).await {
                Ok(aconfig) => (aconfig, false),
                Err(e) => {
                    logger::error(&format!(
                        "Failed to load config: {e}. Running on read-only defaults; the file will not be written."
                    ));
                    (readonly_default_config(path.clone(), mtime), false)
                }
            }
        } else {
            match load_default_config(path.clone()).await {
                Ok(c) => (c, true),
                Err(e) => {
                    logger::error(&format!(
                        "Cant load default config: {e}\n ConfigPath: {path}"
                    ));
                    anyhow::bail!("Cant load default config: {e}\n ConfigPath: {path}")
                }
            }
        };
        *self.config.write().await = Some(app_config);
        if let Some(db) = self.db.get() {
            let pool = db.pool.clone();
            let cfg = self.cfg().await;
            tokio::spawn(async move {
                if let Err(e) = cache::cleanup_dash_cache(&pool, &cfg).await {
                    logger::warn(&format!("Failed to clean up dash cache: {}", e));
                }
            });
        }
        if let Err(e) = self.sync_accounts_from_db().await {
            logger::warn(&format!("Failed to sync accounts from db: {}", e));
        }
        Ok(is_first_run)
    }

    /// Syncs localhost accounts in config.toml with the users table in the DB.
    /// The DB is the source of truth: localhost accounts whose `id` no longer
    /// exists in the DB are removed, and DB users without a matching localhost
    /// account are added. Existing localhost accounts get their username,
    /// display name, role and api key refreshed from the DB while preserving
    /// their host, port and label. Non-localhost accounts are left untouched.
    pub async fn sync_accounts_from_db(&self) -> Result<()> {
        let Some(db) = self.db.get() else {
            logger::warn("Database not initialized; skipping account sync");
            return Ok(());
        };

        let master_key = self.master_key_bytes()?;
        let users = account::get_all_users_with_keys(db.pool(), &master_key).await?;
        let mut cfg = self.cfg().await.value.clone();

        let server_host = get_path(&cfg, "server.host")
            .and_then(|v| v.as_str())
            .unwrap_or("127.0.0.1")
            .to_string();
        let server_port = get_path(&cfg, "server.port")
            .and_then(|v| v.as_u64())
            .unwrap_or(8181);

        let mut accounts: Vec<serde_json::Value> = get_path(&cfg, "accounts.saved")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let db_ids: HashSet<&str> = users.iter().map(|u| u.id.as_str()).collect();
        accounts.retain(|acc| {
            let host = acc["host"].as_str().unwrap_or("");
            if !is_local_host(host) {
                return true;
            }
            match acc["id"].as_str() {
                Some(id) => db_ids.contains(id),
                None => false,
            }
        });

        for user in &users {
            let mut found = None;
            for acc in accounts.iter_mut() {
                let host = acc["host"].as_str().unwrap_or("");
                if is_local_host(host) && acc["id"].as_str() == Some(user.id.as_str()) {
                    acc["username"] = serde_json::Value::from(user.username.clone());
                    acc["display_name"] = serde_json::Value::from(user.display_name.clone());
                    acc["role"] = serde_json::Value::from(user.role.clone());
                    acc["api_key"] = serde_json::Value::from(user.api_key.expose().clone());
                    found = Some(());
                    break;
                }
            }
            if found.is_none() {
                accounts.push(serde_json::json!({
                    "id": user.id,
                    "host": server_host,
                    "port": server_port,
                    "username": user.username,
                    "display_name": user.display_name,
                    "label": format!("{}@localhost", user.username),
                    "role": user.role,
                    "api_key": user.api_key.expose(),
                }));
            }
        }

        set_path(
            &mut cfg,
            "accounts.saved",
            serde_json::Value::Array(accounts),
        );
        self.save_config(&cfg).await
    }

    /// Returns the current config with secrets stripped, suitable for sending
    /// to the client.
    pub async fn client_config(&self) -> serde_json::Value {
        strip_paths(&self.cfg().await.value, path_is_secret)
    }

    /// Merges `partial` into the current config and persists it.
    ///
    /// Objects merge recursively, arrays replace wholesale except saved
    /// accounts, which keep a stored API key when the incoming account omits
    /// or blanks it, and `null` resets a path to its schema default. An empty
    /// string for a secret path is dropped, so a partial save can't wipe a
    /// stored credential.
    pub async fn update_config(&self, partial: &serde_json::Value) -> Result<()> {
        let current = self.cfg().await.value.clone();

        let mut incoming = partial.clone();
        for (path, spec) in &schema().entries {
            if !spec.secret {
                continue;
            }
            let empty = get_path(&incoming, path)
                .and_then(|v| v.as_str())
                .map(|s| s.trim().is_empty())
                .unwrap_or(false);
            if empty {
                remove_path(&mut incoming, path);
            }
        }

        let mut cfg = merge_config(&current, &incoming, defaults());

        // When the server port changes on a local host, keep every local
        // account's port in sync so saved accounts still match the server. An
        // environment override wins over the requested value, so sync to it.
        if let Some(new_port) = get_path(&incoming, "server.port").and_then(|v| v.as_u64()) {
            let host = get_path(&incoming, "server.host")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .or_else(|| {
                    get_path(&current, "server.host")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                })
                .unwrap_or_default();
            let old_port = get_path(&current, "server.port")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let effective_port = environment_server_port().unwrap_or(new_port);
            if is_local_host(&host) && effective_port != old_port {
                if let Some(accounts) =
                    get_path_mut(&mut cfg, "accounts.saved").and_then(|v| v.as_array_mut())
                {
                    for acc in accounts.iter_mut() {
                        if let Some(acc_host) = acc.get("host").and_then(|v| v.as_str()) {
                            if is_local_host(acc_host) {
                                acc["port"] = serde_json::Value::from(effective_port);
                            }
                        }
                    }
                }
            }
        }

        self.save_config(&cfg).await
    }

    pub async fn save_config(&self, settings: &serde_json::Value) -> Result<()> {
        let app_config = self
            .config
            .read()
            .await
            .clone()
            .ok_or_else(|| anyhow::anyhow!("Config not initialized"))?;

        if !app_config.writable {
            logger::warn("Config is read-only; skipping save");
            return Ok(());
        }

        let master_key = self.master_key_bytes()?;
        let toml_str = config_to_toml(settings, &master_key)?;

        let path = app_config.path.clone();
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(&path, &toml_str).await?;

        // Update in-memory cache so subsequent cfg() calls see the new values
        let new_config = load_config(
            path.to_str()
                .ok_or_else(|| anyhow::anyhow!("[Save Config] Invalid Config Path"))?
                .to_string(),
            Some(&master_key),
        )
        .await?;
        *self.config.write().await = Some(new_config);
        Ok(())
    }

    pub async fn init_database(self: &Arc<Self>, db_url: &str) -> Result<()> {
        if self.db.get().is_some() {
            return Err(anyhow::anyhow!("Database already initialized"));
        }

        if !self.has_master_key() {
            return Err(anyhow::anyhow!("Master key is not set"));
        }

        let master_key = self.master_key_bytes()?;

        self.db
            .get_or_try_init(|| async {
                let pool = Arc::new(DatabaseManager::init_db(db_url).await?);
                let weak_ctx = Arc::downgrade(self);
                let db = DatabaseManager::new(pool, weak_ctx).await;

                account::ensure_default_user(db.pool(), &master_key).await?;
                Ok::<_, anyhow::Error>(db)
            })
            .await?;

        Ok(())
    }

    pub async fn run_database_loop(self: Arc<Self>) {
        let db = self.db().await;
        db.run_loop().await;
    }

    pub fn spawn_periodic_scan(
        self: &Arc<Self>,
        interval: Duration,
        on_progress: Arc<dyn Fn(ScanProgress) + Send + Sync + 'static>,
    ) -> tokio::task::JoinHandle<()> {
        let ctx = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;

                let db = ctx.db().await;
                let scan_mk = match ctx.master_key_bytes() {
                    Ok(key) => key,
                    Err(e) => {
                        logger::error(&format!("Master key unavailable; skipping scan: {e}"));
                        continue;
                    }
                };
                let sources: Vec<_> = library_source::list_all_sources(db.pool(), &scan_mk)
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|s| s.rules.auto_scan)
                    .collect();

                if sources.is_empty() {
                    continue;
                }

                if ctx.scan_running.swap(true, Ordering::SeqCst) {
                    continue;
                }

                *ctx.scan_progress.write().await = None;

                let client = ctx.client().clone();
                let sync_client = client.clone();
                let sources2 = sources.clone();
                let inner_ctx = ctx.clone();
                let cb = on_progress.clone();
                let db_inner = db.clone();

                tokio::spawn(
                    async move {
                        let pool = db_inner.pool();
                        let (tx, mut rx) = watch::channel(ScanProgress::default());
                        let inner_ctx2 = inner_ctx.clone();

                        tokio::spawn(async move {
                            while rx.changed().await.is_ok() {
                                let p = rx.borrow_and_update().clone();
                                *inner_ctx2.scan_progress.write().await = Some(p.clone());
                                cb(p);
                            }
                        });

                        let mk_scan = match inner_ctx.master_key_bytes() {
                            Ok(key) => key,
                            Err(e) => {
                                logger::error(&format!(
                                    "Master key unavailable; skipping scan: {e}"
                                ));
                                inner_ctx.scan_running.store(false, Ordering::SeqCst);
                                return;
                            }
                        };
                        let result = audio::scan::run_scan(
                            &pool,
                            client,
                            &sources2,
                            false,
                            Some(tx),
                            &mk_scan,
                            None,
                            Arc::downgrade(&inner_ctx),
                        )
                        .await;

                        *inner_ctx.scan_progress.write().await = Some(ScanProgress {
                            complete: true,
                            tracks_found: result.tracks_found,
                            new_tracks: result.new_tracks,
                            duplicates: result.duplicates,
                            deleted: result.deleted,
                            error: result.error.clone(),
                            ..Default::default()
                        });

                        inner_ctx.scan_running.store(false, Ordering::SeqCst);

                        // Sync stale recommendation sources for all users
                        if let Ok(users) = account::get_all_users(pool).await {
                            for user in &users {
                                let included = user_settings::get_user_setting(
                                    pool,
                                    &user.id,
                                    "included_recommendations",
                                    &mk_scan,
                                )
                                .await
                                .unwrap_or_default();
                                let _ = sync_recs(SyncRecsParams {
                                    pool,
                                    client: &sync_client,
                                    master_key: &mk_scan,
                                    user_id: &user.id,
                                    included_keys: &included,
                                    context: Arc::downgrade(&inner_ctx),
                                })
                                .await;
                            }
                        }

                        logger::info(&format!(
                            "Periodic scan complete: {} found, {} new, {} deleted",
                            result.tracks_found, result.new_tracks, result.deleted,
                        ));
                    }
                    .instrument(tracing::info_span!("tawai.job.periodic_scan")),
                );
            }
        })
    }

    pub async fn shutdown(&self) {
        self.operation_signals.request_shutdown();
        if self.db.get().is_some() {
            let flushed = tokio::time::timeout(
                Duration::from_secs(10),
                self.operation_signals.database_done.notified(),
            )
            .await;

            if flushed.is_err() {
                logger::error("Timed out waiting for database to flush before shutdown");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn client_config_omits_saved_account_api_keys_after_decryption() {
        crate::utils::config::init_defaults().expect("install config defaults");
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("config.toml");
        let context = AppContext::new(reqwest::Client::new());
        context
            .set_master_key(MasterKey::from_hex(&"11".repeat(32)).expect("key"))
            .expect("install key");
        context
            .init_config(path.to_string_lossy().into_owned())
            .await
            .expect("init config");

        let mut cfg = context.cfg().await.value.clone();
        set_path(
            &mut cfg,
            "accounts.saved",
            serde_json::json!([{
                "id": "user-1",
                "host": "127.0.0.1",
                "port": 8181,
                "username": "alice",
                "display_name": "Alice",
                "label": "alice@localhost",
                "role": "admin",
                "api_key": "account-secret"
            }]),
        );
        context.update_config(&cfg).await.expect("update config");

        let decrypted = context.cfg().await.value.clone();
        assert_eq!(
            decrypted["accounts"]["saved"][0]["api_key"].as_str(),
            Some("account-secret")
        );

        let client = context.client_config().await;
        let account = &client["accounts"]["saved"][0];
        assert!(account.get("api_key").is_none());
        assert_eq!(account["username"], "alice");
        assert_eq!(account["host"], "127.0.0.1");
        assert_eq!(account["port"], 8181);
    }
}
