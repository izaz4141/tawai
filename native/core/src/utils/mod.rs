pub mod account;
pub mod cache;
pub mod config;
pub mod identify;
pub mod logger;
pub mod master_key;
pub mod metrics;
pub mod paths;
pub mod playback;
pub mod romajize;
pub mod settings;
pub mod tagging;
pub mod types;

/// User-Agent sent with outbound requests to public APIs.
pub const MB_UA: &str = "Tawai/0.0.1 ( https://github.com/izaz4141/tawai )";
