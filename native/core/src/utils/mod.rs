pub mod account;
pub mod cache;
pub mod config;
pub mod encryption;
pub mod fs;
pub mod helper;
pub mod identify;
pub mod logger;
pub mod master_key;
pub mod metrics;
pub mod paths;
pub mod playback;
pub mod redacted;
pub mod redaction;
pub mod romajize;
pub mod scrubber;
pub mod security;
pub mod settings;
pub mod tagging;
pub mod types;
pub mod url;
pub mod version;

/// User-Agent sent with outbound requests to public APIs.
pub const MB_UA: &str = "Tawai/0.0.1 ( https://github.com/izaz4141/tawai )";
