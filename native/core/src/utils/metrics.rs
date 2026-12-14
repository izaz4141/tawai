//! Tawai's metric names over the shared instruments.

use nadeko_core::metrics::MetricsConfig;

/// Installs Tawai's meter name and namespace. Call once before recording.
pub fn configure() -> bool {
    nadeko_core::metrics::configure(MetricsConfig {
        meter_name: "tawai-server",
        namespace: "tawai",
    })
}
