//! Proxy-aware rate limiting from the shared server, reading Tawai's env names.

pub use nadeko_server::ratelimit::{
    ClientKey, NadekoGovernorConfig, NadekoGovernorLayer, RateLimitEnv, TrustedProxyIpKeyExtractor,
};

pub type TawaiGovernorConfig = NadekoGovernorConfig;
pub type TawaiGovernorLayer = NadekoGovernorLayer;

/// The proxy variables Tawai reads.
pub const TAWAI_ENV: RateLimitEnv = RateLimitEnv {
    trusted_proxy: "TAWAI_TRUSTED_PROXY",
    forwarded_header: "TAWAI_FORWARDED_HEADER",
};

/// Tawai's limiters over the shared governor configuration.
#[derive(Debug)]
pub struct RateLimiters(nadeko_server::ratelimit::RateLimiters);

impl RateLimiters {
    pub fn new() -> Self {
        Self(nadeko_server::ratelimit::RateLimiters::new_with(TAWAI_ENV))
    }

    pub fn global_layer(&self) -> TawaiGovernorLayer {
        self.0.global_layer()
    }

    pub fn auth_layer(&self) -> TawaiGovernorLayer {
        self.0.auth_layer()
    }

    pub fn public_layer(&self) -> TawaiGovernorLayer {
        self.0.public_layer()
    }
}

impl Default for RateLimiters {
    fn default() -> Self {
        Self::new()
    }
}
