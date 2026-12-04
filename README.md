<div align="center">
  <a href="https://github.com/izaz4141/tawai">
    <img src="assets/icons/tawai-filled.svg" alt="Tawai Logo" width="150">
  </a>
  <h3>Tawai</h3>
  <p>Music Discovery, Metadata Management, and Player</p>
  <p>
    <a href="releases"><img src="https://img.shields.io/github/v/release/izaz4141/tawai?style=for-the-badge&labelColor=101418&color=9ccbfb" alt="GitHub release"></a>
    <a href="LICENSE.md"><img src="https://img.shields.io/github/license/izaz4141/tawai?style=for-the-badge&labelColor=101418&color=b9c8da" alt="GitHub License"></a>
    <a href="actions/workflows/build.yml"><img src="https://img.shields.io/github/actions/workflow/status/izaz4141/tawai/build.yml?branch=master&style=for-the-badge&labelColor=101418&label=BUILD" alt="Build Status"></a>
  </p>

  <p>
    <a href="#features">Features</a> •
    <a href="#screenshots">Screenshots</a> •
    <a href="#roadmap">Roadmap</a> •
    <a href="#installation">Installation</a> •
    <a href="#architecture">Architecture</a> •
    <a href="#contributing">Contributing</a> •
    <a href="#license">License</a>
  </p>

</div>

Tawai is an open-source music player and discovery tool. It combines automatic audio fingerprinting, metadata lookup from public databases, and ListenBrainz scrobbling/recommendations into a single cross-platform application. Built with a Rust backend for performance and a Flutter frontend for a responsive UI.

## Features

- **Music Discovery**: Fetch metadata and cover art via AcoustID + MusicBrainz. Integrate with ListenBrainz for personalized recommendations and scrobbling.
- **Library Management**: Scan local music directories, detect duplicates via fingerprinting, and automatically tag your files.
- **Audio Analysis**: Chromaprint-based fingerprinting for accurate track identification.
- **Cross-Platform**: Linux, Windows, Android, and Web — one codebase.
- **Scrobbling**: Automatic ListenBrainz scrobbling with user token configuration.
- **Remote Control**: Standalone Axum REST API server for remote clients and web access.
- **slskd Integration**: Connect to a slskd instance for Soulseek music discovery.

## Screenshots

<details close>
  <summary>Desktop</summary>
  <img src="assets/preview/desktop-library.png" alt="Tawai Desktop Library Preview" width="1200">  
</details>

<details close>
  <summary>Mobile</summary>
  <img src="assets/preview/mobile-library.png" alt="Tawai Mobbile Library Preview" width="200">  
</details>

## Roadmap

- [x] Audio fingerprinting (Chromaprint)
- [x] MusicBrainz + AcoustID metadata lookup
- [x] ListenBrainz scrobbling
- [ ] gapless playback
- [x] ReplayGain support

## Installation

### From Source

Prerequisites: Flutter 3.38.5 (FVM-managed), Rust toolchain, and FVM. See [DEVELOPMENT](DEVELOPMENT.md) for details.

1.  **Clone the repository:**
    ```sh
    git clone https://github.com/izaz4141/tawai.git
    cd tawai
    ```

2.  **Install Flutter and generate bindings:**
    ```sh
    fvm install
    cargo install rinf_cli
    rinf gen
    ```

3.  **Set required environment variables:**
    ```sh
    export TAWAI_SERVER_MASTER_KEY=$(openssl rand -hex 32) # required (64 hex chars)
    export TAWAI_DATABASE_URL=postgresql://user:pass@localhost/tawai # optional; defaults to SQLite
    ```

4.  **Build for your platform:**
    ```sh
    # Linux (x64)
    fvm flutter build linux --release --target-platform linux-x64

    # Windows
    fvm flutter build windows --release

    # Android (ARM64)
    fvm flutter build apk --release --target-platform android-arm64

    # Web
    fvm flutter build web --release
    ```

### Docker

```sh
curl -o docker-compose.yml https://raw.githubusercontent.com/izaz4141/tawai/refs/heads/main/docker-compose.yml
# Set the required master key first (see docker-compose.yml / .env)
echo "TAWAI_SERVER_MASTER_KEY=$(openssl rand -hex 32)" >> .env

docker compose up -d
```

The web UI is served at http://localhost:3000 and proxies `/api/` to the Rust server. Set `TAWAI_SLSKD_URL`/`TAWAI_SLSKD_API_KEY` and `TAWAI_NADEKODON_URL`/`TAWAI_NADEKODON_API_KEY` to connect downstream download sources.

## Architecture

```
native/
├── hub/           Rinf entry point. Dart↔Rust signal dispatch.
├── core/          Domain logic. Fingerprinting, metadata APIs, DB access.
└── server/        Standalone Axum REST API server.
```

- **hub** depends on `core` and `server`.
- **core** is a reusable library (no Rinf dependency, testable in isolation).
- **server** is a binary crate that can run standalone or embedded via hub.

| Direction | Mechanism |
|-----------|-----------|
| Dart → Rust | Rinf signal (request with unique ID) |
| Rust → Dart | Rinf signal (response with matching ID) |
| Remote client ↔ Server | REST API (JSON over HTTP) |

## Environment Variables

| Variable | Required | Purpose |
|----------|----------|---------|
| `TAWAI_SERVER_MASTER_KEY` | Yes | 64-hex master key; encrypts stored API keys + signs JWTs. Required for the container and the standalone server; the desktop app uses it when set and otherwise resolves `{TAWAI_HOME}/config/master.key`, generating it on first run |
| `TAWAI_HOME` | No | Base data folder; config at `config/config.toml`, database at `data/tawai.db`, downloads at `downloads/`; default `/home/tawai` |
| `TAWAI_SERVER_HOST` | No | API bind address; default `127.0.0.1` (`0.0.0.0` in Docker) |
| `TAWAI_SERVER_PORT` | No | API port; default `8181` |
| `TAWAI_TRUSTED_PROXY` | No | Additional comma-separated proxy IPs/CIDRs allowed to set forwarded IP headers; loopback is always trusted |
| `TAWAI_FORWARDED_HEADER` | No | Pipe-separated forwarding headers trusted from proxies, in priority order. `forwarded` uses RFC 7239, `x-real-ip` is a single IP, any other header is a comma-separated IP chain. Default `x-forwarded-for\|x-real-ip\|forwarded` |
| `TAWAI_DATABASE_URL` | No | `postgresql://`/`postgres://` → PostgreSQL, else SQLite at `{TAWAI_HOME}/data/tawai.db` |
| `TAWAI_SLSKD_URL` | No | slskd server URL (e.g. `http://slskd:5030`) |
| `TAWAI_SLSKD_API_KEY` | No | slskd API key |
| `TAWAI_NADEKODON_URL` | No | Nadeko~don server URL |
| `TAWAI_NADEKODON_API_KEY` | No | Nadeko~don API key |
| `TAWAI_LOG_LEVEL` | No | `tracing` filter directives for the server. Default `info`. `RUST_LOG` is not read |
| `TAWAI_OTEL_*` | No | OpenTelemetry settings (see [Logging and tracing](#logging-and-tracing)). Unprefixed `OTEL_*` is also accepted and wins when both are set |

Environment variables override config-backed values from `config.toml` on every
startup.

### Configuration

The global settings file is `{TAWAI_HOME}/config/config.toml`.

Loading is layered, lowest precedence first:

1. defaults from [`assets/docs/settings_schema.toml`](assets/docs/settings_schema.toml)
2. `{TAWAI_HOME}/config/config.toml`
3. config-backed environment variables: `TAWAI_SERVER_PORT`,
   `TAWAI_SLSKD_URL`, `TAWAI_SLSKD_API_KEY`, `TAWAI_NADEKODON_URL`,
   `TAWAI_NADEKODON_API_KEY`

`TAWAI_SERVER_HOST` only overrides the server's bind address; it is not part of
the config layer and is never written to the file. A missing `config.toml` is
created from the schema defaults. A malformed `config.toml` is left untouched:
the process runs on read-only defaults and logs the parse error. TOML has no
`null`, and the file is machine-managed, so hand-written comments are not
preserved when the app saves.

### Logging and tracing

The server logs through `tracing` to **stdout**, one JSON object per line, with
`timestamp`, `level`, `target`, `message` and — for request-scoped events — a
`trace_id`. Debug builds print a human-readable format to stderr instead. If
subscriber or exporter setup fails before tracing is enabled, `init` writes a
plain fallback diagnostic to stderr. Nothing is written to `{TAWAI_HOME}/logs`;
use your container runtime to collect both stdout and stderr.

`TAWAI_LOG_LEVEL` takes `tracing` filter directives (`info`,
`tawai_core=debug,info`, `tower_governor=warn`). `RUST_LOG` is deliberately
ignored so a stale shell export cannot change production logging.

Every HTTP request produces one access-log line on the `tawai::access` target
with `method`, `path`, `status` and `duration_ms`. Query strings are stripped
before the line and before any span is created, so `?token=` never appears.
Health checks (`/api/tawai/system/status`) and API docs (`/api/docs*`,
`/api/openapi.json`) produce neither a span nor an access line.

Distributed traces are exported over OTLP. Nothing is exported until an endpoint
is configured:

```sh
TAWAI_OTEL_EXPORTER_OTLP_ENDPOINT=http://otel-collector:4318
TAWAI_OTEL_EXPORTER_OTLP_PROTOCOL=http/protobuf
TAWAI_OTEL_TRACES_SAMPLER=parentbased_traceidratio
TAWAI_OTEL_TRACES_SAMPLER_ARG=0.1
```

DASH manifests and every media segment are individual requests, so a trace per
segment is a trace per segment: run a sampling ratio outside of development.
Incoming W3C `traceparent` headers are honoured (`TAWAI_OTEL_PROPAGATORS`,
default `tracecontext,baggage`), so a reverse proxy or frontend can contribute
spans.

Supported variables (each is also accepted as the unprefixed `OTEL_*` name,
which takes precedence): `TAWAI_OTEL_SDK_DISABLED`,
`TAWAI_OTEL_SERVICE_NAME` (default `tawai-server`),
`TAWAI_OTEL_TRACES_EXPORTER`, `TAWAI_OTEL_TRACES_SAMPLER`,
`TAWAI_OTEL_TRACES_SAMPLER_ARG`, `TAWAI_OTEL_PROPAGATORS`,
`TAWAI_OTEL_EXPORTER_OTLP_ENDPOINT`,
`TAWAI_OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`,
`TAWAI_OTEL_EXPORTER_OTLP_PROTOCOL`,
`TAWAI_OTEL_EXPORTER_OTLP_TRACES_PROTOCOL`,
`TAWAI_OTEL_EXPORTER_OTLP_HEADERS`,
`TAWAI_OTEL_EXPORTER_OTLP_TRACES_HEADERS`,
`TAWAI_OTEL_EXPORTER_OTLP_INSECURE`,
`TAWAI_OTEL_EXPORTER_OTLP_CERTIFICATE`,
`TAWAI_OTEL_METRICS_EXPORTER`,
`TAWAI_OTEL_EXPORTER_OTLP_METRICS_ENDPOINT`,
`TAWAI_OTEL_EXPORTER_OTLP_METRICS_PROTOCOL`,
`TAWAI_OTEL_EXPORTER_OTLP_METRICS_HEADERS`,
`TAWAI_OTEL_EXPORTER_OTLP_METRICS_INSECURE`,
`TAWAI_OTEL_EXPORTER_OTLP_METRICS_CERTIFICATE`,
`TAWAI_OTEL_EXPORTER_OTLP_METRICS_TIMEOUT`,
`TAWAI_OTEL_EXPORTER_OTLP_METRICS_COMPRESSION`,
`TAWAI_OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE`,
`TAWAI_OTEL_METRIC_EXPORT_INTERVAL`, `TAWAI_OTEL_RESOURCE_ATTRIBUTES`.

Traces now have depth: a request span contains `db.*` child spans for every
database dispatcher it calls and `tawai.outbound.*` client spans for
MusicBrainz, ListenBrainz, LRCLIB, and the source/download facades. Periodic
scans run as their own root `tawai.job.library_scan` spans, so their log lines
carry a `trace_id`.

### Metrics

Metrics use their own OTLP pipeline and are enabled only when a metrics
endpoint (or the generic OTLP endpoint) is configured and
`TAWAI_OTEL_METRICS_EXPORTER` is not `none`. They are independent of trace
sampling and of `TAWAI_OTEL_TRACES_EXPORTER`, so a server with only traces
configured exports no metrics unless you add `TAWAI_OTEL_EXPORTER_OTLP_ENDPOINT`
or `TAWAI_OTEL_EXPORTER_OTLP_METRICS_ENDPOINT`.

Instruments:

| Instrument | Type | Labels |
| --- | --- | --- |
| `http.server.request.duration` | histogram (s) | `http.request.method`, `http.route`, `http.response.status_code` |
| `http.server.active_requests` | up-down counter | `http.request.method`, `http.route` |
| `tawai.library.scan.duration` | histogram (s) | `tawai.scan.force`, `tawai.scan.outcome` |
| `tawai.library.scan.tracks` | histogram (`{track}`) | `tawai.scan.outcome` |
| `tawai.download.operations` | counter | `tawai.download.backend`, `tawai.download.operation`, `error.type` |
| `tawai.outbound.requests` | counter | `tawai.outbound.service`, `error.type` |

`http.route` is the router template (`/api/tawai/library/albums/{id}`), never a
raw path, so cardinality stays bounded. Health checks and API docs are excluded
from metrics the same way they are excluded from spans.

`TAWAI_OTEL_METRIC_EXPORT_INTERVAL` sets the export period in milliseconds
(default `60000`). `TAWAI_OTEL_METRICS_EXPORTER=none` keeps traces and stops
metric export.

## Contributing

See [**DEVELOPMENT**](DEVELOPMENT.md) for detailed setup and code standards.

## License

This project is licensed under the AGPL-3.0 License. See [**LICENSE**](LICENSE.md) for details.
