pub mod iprev;
pub mod nadekodon;
pub mod slskd;

use anyhow::Result;
use reqwest::Client;
use serde_json::Value;

use crate::db::database::DatabasePool;
use crate::signals::download::{DlListResponse, DlSearchResponse, DownloadTestConnectionRequest};
use crate::utils::config::{AppConfig, get_path};
use crate::utils::metrics;

fn request_backend(source_type: &str) -> &'static str {
    match source_type {
        "slskd" => "slskd",
        "nadekodon" => "nadekodon",
        _ => "unknown",
    }
}

pub enum DownloadClient {
    Nadekodon(nadekodon::NadekodonClient),
    Slskd(slskd::SlskdClient),
}

impl DownloadClient {
    const fn backend(&self) -> &'static str {
        match self {
            Self::Nadekodon(_) => "nadekodon",
            Self::Slskd(_) => "slskd",
        }
    }

    fn record<T>(&self, operation: &'static str, result: &Result<T>, unsupported: bool) {
        let outcome = match (result, unsupported) {
            (Ok(_), _) => metrics::DownloadOperationOutcome::Success,
            (Err(_), true) => metrics::DownloadOperationOutcome::Unsupported,
            (Err(_), false) => metrics::DownloadOperationOutcome::Error,
        };
        metrics::record_download_operation(self.backend(), operation, outcome);
    }

    pub fn from_config(source_type: &str, cfg: &AppConfig, client: &Client) -> Result<Self> {
        match source_type {
            "nadekodon" => Ok(DownloadClient::Nadekodon(
                nadekodon::NadekodonClient::from_config(cfg, client)?,
            )),
            "slskd" => {
                let url = get_path(&cfg.value, "integrations.slskd.url")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("integrations.slskd.url not configured"))?
                    .to_string();
                let key = get_path(&cfg.value, "integrations.slskd.api_key")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("integrations.slskd.api_key not configured"))?
                    .to_string();
                Ok(DownloadClient::Slskd(slskd::SlskdClient::new(
                    url,
                    key,
                    client.clone(),
                )))
            }
            _ => Err(anyhow::anyhow!(
                "unknown download source type: {}",
                source_type
            )),
        }
    }

    #[tracing::instrument(
        name = "tawai.download.create",
        skip_all,
        fields(tawai.download.backend = self.backend(), otel.kind = "client")
    )]
    pub async fn create(&self, url: &str, dest: &str, extra: Option<Value>) -> Result<String> {
        let result = match self {
            DownloadClient::Nadekodon(c) => c.create(url, dest, extra).await,
            DownloadClient::Slskd(c) => c.create(url, dest, extra).await,
        };
        self.record("create", &result, false);
        result
    }

    #[tracing::instrument(
        name = "tawai.download.list",
        skip_all,
        fields(tawai.download.backend = self.backend(), otel.kind = "client")
    )]
    pub async fn list(
        &self,
        offset: u64,
        limit: u64,
        statuses: Vec<String>,
    ) -> Result<DlListResponse> {
        let result = match self {
            DownloadClient::Nadekodon(c) => c.list(offset, limit, statuses).await,
            DownloadClient::Slskd(c) => c.list(offset, limit, statuses).await,
        };
        self.record("list", &result, false);
        result
    }

    #[tracing::instrument(
        name = "tawai.download.pause",
        skip_all,
        fields(tawai.download.backend = self.backend(), otel.kind = "client")
    )]
    pub async fn pause(&self, id: &str) -> Result<()> {
        let result = match self {
            DownloadClient::Nadekodon(c) => c.pause(id).await,
            DownloadClient::Slskd(_) => Err(anyhow::anyhow!("slskd does not support pause")),
        };
        self.record("pause", &result, matches!(self, Self::Slskd(_)));
        result
    }

    #[tracing::instrument(
        name = "tawai.download.resume",
        skip_all,
        fields(tawai.download.backend = self.backend(), otel.kind = "client")
    )]
    pub async fn resume(&self, id: &str) -> Result<()> {
        let result = match self {
            DownloadClient::Nadekodon(c) => c.resume(id).await,
            DownloadClient::Slskd(_) => Err(anyhow::anyhow!("slskd does not support resume")),
        };
        self.record("resume", &result, matches!(self, Self::Slskd(_)));
        result
    }

    #[tracing::instrument(
        name = "tawai.download.cancel",
        skip_all,
        fields(tawai.download.backend = self.backend(), otel.kind = "client")
    )]
    pub async fn cancel(&self, id: &str, pool: Option<&DatabasePool>) -> Result<()> {
        let result = match self {
            DownloadClient::Nadekodon(c) => c.cancel(id).await,
            DownloadClient::Slskd(c) => c.cancel(id, pool).await,
        };
        self.record("cancel", &result, false);
        result
    }

    #[tracing::instrument(
        name = "tawai.download.delete",
        skip_all,
        fields(tawai.download.backend = self.backend(), otel.kind = "client")
    )]
    pub async fn delete(&self, id: &str, delete_file: bool) -> Result<()> {
        let result = match self {
            DownloadClient::Nadekodon(c) => c.delete(id, delete_file).await,
            DownloadClient::Slskd(_) => Err(anyhow::anyhow!("slskd does not support delete")),
        };
        self.record("delete", &result, matches!(self, Self::Slskd(_)));
        result
    }

    #[tracing::instrument(
        name = "tawai.download.sync",
        skip_all,
        fields(tawai.download.backend = self.backend(), otel.kind = "client")
    )]
    pub async fn sync(&self, pool: &DatabasePool) -> Result<u32> {
        let result = match self {
            DownloadClient::Nadekodon(c) => c.sync(pool).await,
            DownloadClient::Slskd(c) => c.sync(pool).await,
        };
        self.record("sync", &result, false);
        result
    }

    #[tracing::instrument(
        name = "tawai.download.search",
        skip_all,
        fields(tawai.download.backend = self.backend(), otel.kind = "client")
    )]
    pub async fn search(&self, query: &str) -> Result<DlSearchResponse> {
        let result = match self {
            DownloadClient::Nadekodon(c) => c.search(query).await,
            DownloadClient::Slskd(c) => c.search(query).await,
        };
        self.record("search", &result, false);
        result
    }

    #[tracing::instrument(
        name = "tawai.download.test_connection",
        skip_all,
        fields(tawai.download.backend = request_backend(request.source_type.as_str()), otel.kind = "client")
    )]
    pub async fn test_connection(
        request: &DownloadTestConnectionRequest,
        cfg: &AppConfig,
        http: &reqwest::Client,
    ) -> Result<String> {
        let backend = request_backend(request.source_type.as_str());
        let result = match request.source_type.as_str() {
            "slskd" => {
                let url = request.url.clone().filter(|s| !s.is_empty()).or_else(|| {
                    get_path(&cfg.value, "integrations.slskd.url")
                        .and_then(|v| v.as_str())
                        .map(String::from)
                });
                match url {
                    Some(url) => {
                        let token = request
                            .token
                            .as_ref()
                            .filter(|s| !s.expose().is_empty())
                            .map(|s| s.expose().clone())
                            .or_else(|| {
                                get_path(&cfg.value, "integrations.slskd.api_key")
                                    .and_then(|v| v.as_str())
                                    .map(String::from)
                            })
                            .unwrap_or_default();
                        slskd::SlskdClient::new(url, token, http.clone())
                            .test_connection()
                            .await
                    }
                    None => Err(anyhow::anyhow!("slskd_url not configured")),
                }
            }
            "nadekodon" => {
                let url = request.url.clone().filter(|s| !s.is_empty()).or_else(|| {
                    get_path(&cfg.value, "integrations.nadekodon.url")
                        .and_then(|v| v.as_str())
                        .map(String::from)
                });
                match url {
                    Some(url) => {
                        let token = request
                            .token
                            .as_ref()
                            .filter(|s| !s.expose().is_empty())
                            .map(|s| s.expose().clone())
                            .or_else(|| {
                                get_path(&cfg.value, "integrations.nadekodon.api_key")
                                    .and_then(|v| v.as_str())
                                    .map(String::from)
                            })
                            .unwrap_or_default();
                        nadekodon::NadekodonClient::new(url, token, http.clone())
                            .test_connection()
                            .await
                    }
                    None => Err(anyhow::anyhow!("nadekodon_url not configured")),
                }
            }
            _ => Err(anyhow::anyhow!(
                "unknown download source type: {}",
                request.source_type
            )),
        };
        let outcome = match &result {
            Ok(_) => metrics::DownloadOperationOutcome::Success,
            Err(_) if backend == "unknown" => metrics::DownloadOperationOutcome::Unsupported,
            Err(_) => metrics::DownloadOperationOutcome::Error,
        };
        metrics::record_download_operation(backend, "test_connection", outcome);
        result
    }

    #[tracing::instrument(
        name = "tawai.download.get_info",
        skip_all,
        fields(tawai.download.backend = self.backend(), otel.kind = "client")
    )]
    pub async fn get_info(&self, url: &str) -> Result<Value> {
        let result = match self {
            DownloadClient::Nadekodon(c) => c.get_info(url).await,
            DownloadClient::Slskd(_) => Err(anyhow::anyhow!("slskd does not support get_info")),
        };
        self.record("get_info", &result, matches!(self, Self::Slskd(_)));
        result
    }
}
