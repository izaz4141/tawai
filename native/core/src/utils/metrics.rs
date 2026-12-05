use std::sync::OnceLock;
use std::time::Duration;

use opentelemetry::metrics::{Counter, Histogram, UpDownCounter};
use opentelemetry::{KeyValue, global};

const METER_NAME: &str = "tawai-server";

struct HttpMetrics {
    duration: Histogram<f64>,
    active: UpDownCounter<i64>,
}

struct DomainMetrics {
    scan_duration: Histogram<f64>,
    scan_tracks: Histogram<u64>,
    download_operations: Counter<u64>,
    outbound_requests: Counter<u64>,
}

fn http_metrics() -> &'static HttpMetrics {
    static METRICS: OnceLock<HttpMetrics> = OnceLock::new();
    METRICS.get_or_init(|| {
        let meter = global::meter(METER_NAME);
        HttpMetrics {
            duration: meter
                .f64_histogram("http.server.request.duration")
                .with_unit("s")
                .with_description("Duration of HTTP server requests")
                .build(),
            active: meter
                .i64_up_down_counter("http.server.active_requests")
                .with_unit("{request}")
                .with_description("Number of HTTP requests currently in flight")
                .build(),
        }
    })
}

fn domain_metrics() -> &'static DomainMetrics {
    static METRICS: OnceLock<DomainMetrics> = OnceLock::new();
    METRICS.get_or_init(|| {
        let meter = global::meter(METER_NAME);
        DomainMetrics {
            scan_duration: meter
                .f64_histogram("tawai.library.scan.duration")
                .with_unit("s")
                .with_description("Duration of library scans")
                .build(),
            scan_tracks: meter
                .u64_histogram("tawai.library.scan.tracks")
                .with_unit("{track}")
                .with_description("Number of tracks found by a library scan")
                .build(),
            download_operations: meter
                .u64_counter("tawai.download.operations")
                .with_unit("{operation}")
                .with_description("Download client operations")
                .build(),
            outbound_requests: meter
                .u64_counter("tawai.outbound.requests")
                .with_unit("{request}")
                .with_description("Outbound requests to external services")
                .build(),
        }
    })
}

/// Counts one in-flight request for as long as the value is alive.
///
/// Dropping the value decrements the gauge, so a cancelled request cannot leak
/// the counter.
pub struct ActiveRequest {
    method: String,
    route: String,
}

impl ActiveRequest {
    pub fn start(method: &str, route: &str) -> Self {
        let request = Self {
            method: method.to_owned(),
            route: route.to_owned(),
        };
        http_metrics().active.add(1, &request.attributes());
        request
    }

    fn attributes(&self) -> [KeyValue; 2] {
        [
            KeyValue::new("http.request.method", self.method.clone()),
            KeyValue::new("http.route", self.route.clone()),
        ]
    }
}

impl Drop for ActiveRequest {
    fn drop(&mut self) {
        http_metrics().active.add(-1, &self.attributes());
    }
}

pub fn record_http_request(method: &str, route: &str, status: u16, seconds: f64) {
    http_metrics().duration.record(
        seconds,
        &[
            KeyValue::new("http.request.method", method.to_owned()),
            KeyValue::new("http.route", route.to_owned()),
            KeyValue::new("http.response.status_code", i64::from(status)),
        ],
    );
}

pub fn record_scan(force: bool, success: bool, tracks: u32, elapsed: Duration) {
    let outcome = if success { "success" } else { "error" };
    let metrics = domain_metrics();
    metrics.scan_duration.record(
        elapsed.as_secs_f64(),
        &[
            KeyValue::new("tawai.scan.force", force),
            KeyValue::new("tawai.scan.outcome", outcome),
        ],
    );
    metrics.scan_tracks.record(
        u64::from(tracks),
        &[KeyValue::new("tawai.scan.outcome", outcome)],
    );
}

#[derive(Clone, Copy)]
pub enum DownloadOperationOutcome {
    Success,
    Error,
    Unsupported,
}

pub fn record_download_operation(
    backend: &'static str,
    operation: &'static str,
    outcome: DownloadOperationOutcome,
) {
    let mut attributes = vec![
        KeyValue::new("tawai.download.backend", backend),
        KeyValue::new("tawai.download.operation", operation),
    ];
    match outcome {
        DownloadOperationOutcome::Success => {}
        DownloadOperationOutcome::Error => attributes.push(KeyValue::new("error.type", "error")),
        DownloadOperationOutcome::Unsupported => {
            attributes.push(KeyValue::new("error.type", "unsupported"));
        }
    }
    domain_metrics().download_operations.add(1, &attributes);
}

pub fn record_outbound(service: &'static str, ok: bool) {
    let mut attributes = vec![KeyValue::new("tawai.outbound.service", service)];
    if !ok {
        attributes.push(KeyValue::new("error.type", "error"));
    }
    domain_metrics().outbound_requests.add(1, &attributes);
}
