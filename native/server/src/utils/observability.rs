use axum::{
    body::Body,
    extract::{MatchedPath, Request},
    http::uri::{PathAndQuery, Uri},
    middleware::Next,
    response::Response,
};
use init_tracing_opentelemetry::opentelemetry_sdk::metrics::SdkMeterProvider;
use init_tracing_opentelemetry::resource::DetectResource;
use init_tracing_opentelemetry::{Guard, TracingConfig};
use tawai_core::utils::logger::{self, LogLevel};
use tawai_core::utils::metrics;

use crate::utils::redaction;

const DEFAULT_SERVICE_NAME: &str = "tawai-server";

const OTEL_ALIASES: &[(&str, &str)] = &[
    ("TAWAI_OTEL_SDK_DISABLED", "OTEL_SDK_DISABLED"),
    ("TAWAI_OTEL_SERVICE_NAME", "OTEL_SERVICE_NAME"),
    ("TAWAI_OTEL_TRACES_EXPORTER", "OTEL_TRACES_EXPORTER"),
    ("TAWAI_OTEL_TRACES_SAMPLER", "OTEL_TRACES_SAMPLER"),
    ("TAWAI_OTEL_TRACES_SAMPLER_ARG", "OTEL_TRACES_SAMPLER_ARG"),
    ("TAWAI_OTEL_PROPAGATORS", "OTEL_PROPAGATORS"),
    (
        "TAWAI_OTEL_EXPORTER_OTLP_ENDPOINT",
        "OTEL_EXPORTER_OTLP_ENDPOINT",
    ),
    (
        "TAWAI_OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
        "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
    ),
    (
        "TAWAI_OTEL_EXPORTER_OTLP_PROTOCOL",
        "OTEL_EXPORTER_OTLP_PROTOCOL",
    ),
    (
        "TAWAI_OTEL_EXPORTER_OTLP_TRACES_PROTOCOL",
        "OTEL_EXPORTER_OTLP_TRACES_PROTOCOL",
    ),
    (
        "TAWAI_OTEL_EXPORTER_OTLP_HEADERS",
        "OTEL_EXPORTER_OTLP_HEADERS",
    ),
    (
        "TAWAI_OTEL_EXPORTER_OTLP_TRACES_HEADERS",
        "OTEL_EXPORTER_OTLP_TRACES_HEADERS",
    ),
    (
        "TAWAI_OTEL_EXPORTER_OTLP_INSECURE",
        "OTEL_EXPORTER_OTLP_INSECURE",
    ),
    (
        "TAWAI_OTEL_EXPORTER_OTLP_CERTIFICATE",
        "OTEL_EXPORTER_OTLP_CERTIFICATE",
    ),
    ("TAWAI_OTEL_METRICS_EXPORTER", "OTEL_METRICS_EXPORTER"),
    (
        "TAWAI_OTEL_EXPORTER_OTLP_METRICS_ENDPOINT",
        "OTEL_EXPORTER_OTLP_METRICS_ENDPOINT",
    ),
    (
        "TAWAI_OTEL_EXPORTER_OTLP_METRICS_PROTOCOL",
        "OTEL_EXPORTER_OTLP_METRICS_PROTOCOL",
    ),
    (
        "TAWAI_OTEL_EXPORTER_OTLP_METRICS_HEADERS",
        "OTEL_EXPORTER_OTLP_METRICS_HEADERS",
    ),
    (
        "TAWAI_OTEL_EXPORTER_OTLP_METRICS_INSECURE",
        "OTEL_EXPORTER_OTLP_METRICS_INSECURE",
    ),
    (
        "TAWAI_OTEL_EXPORTER_OTLP_METRICS_CERTIFICATE",
        "OTEL_EXPORTER_OTLP_METRICS_CERTIFICATE",
    ),
    (
        "TAWAI_OTEL_EXPORTER_OTLP_METRICS_TIMEOUT",
        "OTEL_EXPORTER_OTLP_METRICS_TIMEOUT",
    ),
    (
        "TAWAI_OTEL_EXPORTER_OTLP_METRICS_COMPRESSION",
        "OTEL_EXPORTER_OTLP_METRICS_COMPRESSION",
    ),
    (
        "TAWAI_OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE",
        "OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE",
    ),
    (
        "TAWAI_OTEL_METRIC_EXPORT_INTERVAL",
        "OTEL_METRIC_EXPORT_INTERVAL",
    ),
    ("TAWAI_OTEL_RESOURCE_ATTRIBUTES", "OTEL_RESOURCE_ATTRIBUTES"),
];

pub const EXCLUDED_PATHS: &[&str] = &["/api/openapi.json"];
pub const EXCLUDED_PREFIXES: &[&str] = &["/api/docs", "/api/tawai/system/status"];

#[derive(Clone)]
struct OriginalRequestUri(PathAndQuery);

/// Replaces sensitive query values before tracing so credentials such as
/// `?token=` never reach a span, then restores the original request URI before
/// routing and authentication so handlers still see the raw request.
pub async fn redact_request_uri(mut req: Request<Body>, next: Next) -> Response {
    let Some(query) = req.uri().query() else {
        return next.run(req).await;
    };

    let Some(sanitized) = redaction::redact_urlencoded(query) else {
        return next.run(req).await;
    };

    let Some(original) = req.uri().path_and_query().cloned() else {
        return next.run(req).await;
    };

    let rebuilt = format!("{}?{}", req.uri().path(), sanitized)
        .parse::<PathAndQuery>()
        .ok()
        .and_then(|path_and_query| {
            let mut parts = req.uri().clone().into_parts();
            parts.path_and_query = Some(path_and_query);
            Uri::from_parts(parts).ok()
        });

    if let Some(uri) = rebuilt {
        req.extensions_mut().insert(OriginalRequestUri(original));
        *req.uri_mut() = uri;
    }

    next.run(req).await
}

pub async fn restore_request_uri(mut req: Request<Body>, next: Next) -> Response {
    let Some(OriginalRequestUri(original)) = req.extensions().get::<OriginalRequestUri>().cloned()
    else {
        return next.run(req).await;
    };

    let mut parts = req.uri().clone().into_parts();
    parts.path_and_query = Some(original);

    if let Ok(uri) = Uri::from_parts(parts) {
        *req.uri_mut() = uri;
    }

    next.run(req).await
}

/// Logs one event per non-excluded request with exactly `method`, `path`,
/// `status`, and `duration_ms`, and records the RED metrics for it.
///
/// `duration_ms` is the time to response headers: `next.run` resolves once the
/// response is produced, while a streaming body is polled by hyper afterward.
/// This keeps every segment unbuffered and does not measure full body transfer.
pub async fn access_log(req: Request<Body>, next: Next) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let route = req.extensions().get::<MatchedPath>().map_or_else(
        || "unmatched".to_owned(),
        |matched| matched.as_str().to_owned(),
    );
    let excluded = is_excluded(&path);
    let started = std::time::Instant::now();

    let active = (!excluded).then(|| metrics::ActiveRequest::start(method.as_str(), &route));
    let response = next.run(req).await;
    let elapsed = started.elapsed().as_secs_f64();
    let status = response.status().as_u16();

    if !excluded {
        drop(active);
        metrics::record_http_request(method.as_str(), &route, status, elapsed);
        logger::access(method.as_str(), &path, status, elapsed * 1000.0);
    }

    response
}

pub fn should_trace(path: &str) -> bool {
    !is_excluded(path)
}

pub fn is_excluded(path: &str) -> bool {
    EXCLUDED_PATHS.contains(&path)
        || EXCLUDED_PREFIXES
            .iter()
            .any(|prefix| path.starts_with(prefix))
}

/// Maps `TAWAI_OTEL_*` variables onto the `OTEL_*` names read by the
/// OpenTelemetry SDK.
///
/// Must run from the synchronous entry point before the Tokio runtime starts
/// and before any other thread exists. An explicit `OTEL_*` value set by the
/// operator always takes precedence over its `TAWAI_OTEL_*` alias.
pub fn apply_env_aliases() {
    for &(tawai_name, otel_name) in OTEL_ALIASES {
        if std::env::var_os(otel_name).is_some() {
            continue;
        }

        let Ok(value) = std::env::var(tawai_name) else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }

        // SAFETY: called from the synchronous entry point before the Tokio
        // runtime is created, so no other thread can read or write the
        // process environment concurrently.
        unsafe {
            std::env::set_var(otel_name, value);
        }
    }

    if !service_name_is_configured() {
        // SAFETY: see the alias loop above.
        unsafe {
            std::env::set_var("OTEL_SERVICE_NAME", DEFAULT_SERVICE_NAME);
        }
    }

    if !has_otlp_endpoint() && std::env::var_os("OTEL_TRACES_EXPORTER").is_none() {
        // SAFETY: see the alias loop above.
        unsafe {
            std::env::set_var("OTEL_TRACES_EXPORTER", "none");
        }
    }
}

pub(crate) fn has_otlp_endpoint() -> bool {
    [
        "OTEL_EXPORTER_OTLP_ENDPOINT",
        "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
        "OTEL_EXPORTER_OTLP_METRICS_ENDPOINT",
    ]
    .iter()
    .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

pub(crate) fn has_metrics_endpoint() -> bool {
    [
        "OTEL_EXPORTER_OTLP_METRICS_ENDPOINT",
        "OTEL_EXPORTER_OTLP_ENDPOINT",
    ]
    .iter()
    .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

pub(crate) fn exporter_is_none(name: &str) -> bool {
    std::env::var(name).ok().is_some_and(|value| {
        value
            .split(',')
            .any(|part| part.trim().eq_ignore_ascii_case("none"))
    })
}

pub(crate) fn sdk_disabled() -> bool {
    std::env::var("OTEL_SDK_DISABLED")
        .ok()
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("true"))
}

fn env_var_is_set(name: &str) -> bool {
    std::env::var_os(name).is_some()
}

fn resource_attributes_configure_service_name(attributes: &str) -> bool {
    attributes.split(',').any(|attribute| {
        attribute
            .split_once('=')
            .is_some_and(|(key, _)| key.trim() == "service.name")
    })
}

fn service_name_is_configured() -> bool {
    ["OTEL_SERVICE_NAME", "SERVICE_NAME", "APP_NAME"]
        .iter()
        .any(|name| env_var_is_set(name))
        || std::env::var("OTEL_RESOURCE_ATTRIBUTES")
            .ok()
            .is_some_and(|value| resource_attributes_configure_service_name(&value))
}

const OTEL_ENV_TARGET: &str = "otel::setup::env";

fn log_directives(filter: &str) -> Result<String, String> {
    let directives = format!("{filter},{OTEL_ENV_TARGET}=off");
    tracing_subscriber::EnvFilter::try_new(&directives)
        .map(|_| directives)
        .map_err(|error| error.to_string())
}

fn preset() -> TracingConfig {
    let base = if cfg!(debug_assertions) {
        TracingConfig::development()
    } else {
        TracingConfig::production()
    };

    base.with_otel_tracer_name(DEFAULT_SERVICE_NAME)
        .with_resource_config(
            DetectResource::default().with_fallback_service_version(env!("CARGO_PKG_VERSION")),
        )
}

fn build(directives: &str) -> Result<Guard, String> {
    preset()
        .with_log_directives(directives)
        .init_subscriber()
        .map_err(|e| e.to_string())
}

fn build_console(level: LogLevel) -> Result<Guard, String> {
    let directives = log_directives(level.as_directive())?;
    preset()
        .with_otel(false)
        .with_log_directives(directives)
        .init_subscriber()
        .map_err(|e| e.to_string())
}

pub fn init() -> (Guard, bool) {
    let filter = logger::log_filter();

    let directives = match log_directives(&filter) {
        Ok(directives) => directives,
        Err(error) => {
            logger::error(&format!(
                "invalid TAWAI_LOG_LEVEL value {filter}; using {}: {error}",
                LogLevel::Info.as_directive()
            ));
            log_directives(LogLevel::Info.as_directive())
                .expect("the info fallback filter is always valid")
        }
    };

    match build(&directives) {
        Ok(guard) => (guard, true),
        Err(error) => match build_console(LogLevel::Info) {
            Ok(guard) => {
                logger::error(&format!("tracing subscriber init failed: {error}"));
                (guard, true)
            }
            Err(fallback_error) => {
                logger::error(&format!(
                    "tracing subscriber init failed: {error}; console fallback failed: {fallback_error}"
                ));
                (Guard::global(None), false)
            }
        },
    }
}

/// Installs the OTLP meter provider once the tracing subscriber exists, so
/// exporter warnings go through the normal JSON pipeline.
pub fn init_metrics() -> Option<SdkMeterProvider> {
    crate::utils::metrics::init()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_directives_silences_otel_env_dump() {
        for level in [LogLevel::Debug, LogLevel::Trace, LogLevel::Info] {
            let directives = log_directives(level.as_directive()).unwrap();
            assert!(directives.starts_with(level.as_directive()));
            assert!(directives.ends_with("otel::setup::env=off"));
        }
    }

    #[test]
    fn log_directives_preserve_custom_filters() {
        assert_eq!(
            log_directives("tawai_core=debug,info").unwrap(),
            "tawai_core=debug,info,otel::setup::env=off"
        );
    }

    #[test]
    fn log_directives_reject_invalid_filters() {
        assert!(log_directives("tawai_core=not-a-level").is_err());
    }

    #[test]
    fn resource_attributes_detect_service_name() {
        assert!(resource_attributes_configure_service_name(
            "deployment.environment=prod,service.name=tawai"
        ));
        assert!(resource_attributes_configure_service_name(
            "deployment.environment=prod, service.name = custom"
        ));
        assert!(!resource_attributes_configure_service_name(
            "deployment.environment=prod"
        ));
        assert!(!resource_attributes_configure_service_name(
            "service.version=1"
        ));
        assert!(resource_attributes_configure_service_name("service.name="));
    }

    #[test]
    fn excluded_paths_are_not_traced() {
        for path in [
            "/api/openapi.json",
            "/api/docs",
            "/api/docs/swagger-ui.css",
            "/api/tawai/system/status",
        ] {
            assert!(is_excluded(path));
            assert!(!should_trace(path));
        }

        assert!(!is_excluded("/api/tawai/library/tracks"));
        assert!(should_trace("/api/tawai/library/tracks"));
    }
}
