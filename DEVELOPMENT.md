# Development

## Project Structure

```
tawai/
├── lib/                       # Flutter/Dart frontend
│   ├── main.dart              # App entry point
│   ├── src/bindings/          # Rinf-generated Dart signal bindings
│   ├── ui/                    # Flutter UI pages, widgets, theme
│   ├── utils/                 # Dart utilities: settings, API, platform, IO
│   └── models/                # Data models
├── native/
│   ├── core/                  # `tawai-core` crate — domain logic library
│   │   └── src/
│   │       ├── app_context.rs # Shared state (DB pool, reqwest client, cache)
│   │       ├── audio/         # Audio analysis, fingerprinting
│   │       ├── signals/       # Signal type definitions (shared with hub)
│   │       └── utils/         # Database, library, slskd, security, encryption…
│   ├── hub/                   # hub crate — Rinf entry point
│   │   └── src/
│   │       ├── lib.rs         # tokio::main, spawns all signal listeners
│   │       ├── signals/       # Rinf signal structs (Dart ↔ Rust)
│   │       └── utils/         # Signal handlers: database, server, library, slskd
│   └── server/                # tawai-server crate — standalone axum binary
│       └── src/
│           ├── main.rs        # Server binary entry point
│           ├── lib.rs
│           ├── server.rs      # Router setup, AppState, run_server_loop
│           ├── security.rs    # JWT auth
│           ├── docs/          # API docs router
│                       └── tawai/         # REST API handlers (auth, system, download…)
├── android/                   # Android platform files
├── ios/                       # iOS platform files
├── linux/                     # Linux platform files
├── windows/                   # Windows platform files
├── web/                       # Web platform entry point (index.html)
└── test/                      # Dart tests
```

## App Startup Flow

### Desktop / Android (Full Instance)

On platforms with FFI access (`dart:io` available: desktop, Android), the Rust
binary is embedded inside Flutter via Rinf and runs in a separate thread.

1. **Dart `main()`** (`lib/main.dart:24`) initializes Flutter, then calls
   `initializeRust(assignRustSignal)` — this starts the hub crate's
   `#[tokio::main(flavor = "current_thread")]` function in a native thread.

2. **Hub `main()`** (`native/hub/src/lib.rs:10`) starts immediately:
   - Creates `AppContext` with a `reqwest::Client` and shutdown signal
   - Spawns `handle_set_tawai_home` — waits for the `SetTawaiHome` Rinf signal
   - Spawns `init_database_handler` — waits for the `InitDatabase` Rinf signal
   - Spawns `start_server_listener` — waits for the `StartServer` Rinf signal
   - Spawns `handle_init_config`, `handle_save_config` and
     `handle_get_global_settings`
   - Spawns the remaining library, playback, account, scan and security listeners

3. **Dart continues** after `initializeRust`:
   - `APIService.init()` — starts polling for server status
   - `SettingsManager.init()` — loads the settings schema and UI state
   - `SystemService().init()` — system-level init
   - Sends `SetTawaiHome(id, path: configDir, deviceId)` → Rust resolves
     `{path}/config/master.key` (creating it when missing and a device id is
     available) and installs the key in `AppContext`
   - Sends `InitDatabase(id)` → Rust opens `{TAWAI_HOME}/data/tawai.db`, or
     `TAWAI_DATABASE_URL` when set
   - Sends `InitConfig(id)` → Rust reads `{TAWAI_HOME}/config/config.toml`,
     layers schema defaults → file → config-backed `TAWAI_*` variables, and
     returns the document as JSON over Rinf
   - Sends `StartServer(port)` → Rust builds the axum router and starts the
     loopback HTTP server

4. **Communication**: Dart ↔ Rust exclusively through Rinf signals
   (request/response paired by unique `id` string). All database access,
   filesystem operations, and external API calls happen in Rust.

```
┌──────────────────────┐     Rinf signals      ┌──────────────────────┐
│   Flutter / Dart     │ ◄────────────────────► │  Rust (hub crate)   │
│                      │                        │                      │
│  main()              │  SetTawaiHome          │  master key          │
│  initializeRust()    │  InitDatabase          │  database_handler    │
│  APIService.init()   │  InitConfig            │  config handlers     │
│  SettingsManager     │  StartServer           │  server_listener     │
│  SystemService       │  ListTracks/Albums/…   │  library handlers    │
│                      │  SlskdSearch/Download… │  slskd handlers      │
└──────────────────────┘                        └──────────────────────┘
                                                         │
                                                         ▼
                                                  ┌──────────────────┐
                                                  │  axum HTTP       │
                                                  │  (localhost,     │
                                                  │   embedded)      │
                                                  └──────────────────┘
```

### Web (Remote Client)

On web, Dart runs in a browser and cannot use FFI (`dart:io` is unavailable).
The tawai-server binary runs as a **separate standalone process** (or remote
server). There is no embedded Rust.

1. **tawai-server** (`native/server/src/main.rs`) starts independently:
   - Loads config from filesystem / environment variables
   - Initializes database (PostgreSQL or SQLite)
   - Starts the axum HTTP server on a configurable host:port

2. **Dart `main()`** (`lib/main.dart:24`):
   - `kIsWeb` is `true`, so `initializeRust` is **skipped** — no Rinf, no FFI
   - `APIService.init()` starts polling `GET /api/tawai/system/status`
     to detect the server
   - On first load, tries cookie-based login (JWT + CSRF)

3. **All communication** goes through REST API:
   - `APIService` (`lib/utils/api_service.dart`) wraps every endpoint
     with `http` package calls
   - `baseUrl` defaults to `Uri.base.origin` (same origin in production)
   - Settings are fetched/stored on the server via API

4. **Filesystem**: `WasmIOService` (`lib/utils/src/io_service_wasm.dart`)
   implements the `IOService` interface but **throws `UnsupportedError`**
   for every filesystem operation (`getConfigDir`, `getDatabasePath`,
   `readFile`, `writeFile`, etc.). Only `getCookie()` is functional
   (reads browser cookies for CSRF token).

```
┌──────────────────────┐    REST (JSON/HTTP)    ┌──────────────────────┐
│   Flutter / Dart     │ ◄────────────────────► │  tawai-server        │
│   (browser)          │                        │  (standalone binary) │
│                      │                        │                      │
│  main()              │  GET  /system/status    │  axum HTTP server    │
│  APIService.init()   │  POST /auth/login       │  Auth (JWT)          │
│  (no initializeRust) │  GET  /library/tracks   │  Library queries     │
│  (no Filesystem IO)  │  POST /slskd/search     │  slskd proxy         │
│                      │  …                      │  …                   │
└──────────────────────┘                        └──────────────────────┘
                                                         │
                                                         ▼
                                                  ┌──────────────────┐
                                                  │  PostgreSQL /    │
                                                  │  SQLite          │
                                                  └──────────────────┘
```

**Key limitations on Web:**
- No `dart:io` — no FFI, no filesystem access, no network sockets
- No embedded Rust — all Rust logic runs in the server process
- `WasmIOService` throws on any filesystem I/O
- Cookies are used for JWT/CSRF auth instead of local config files
- Image proxying: external cover art URLs are wrapped via
  `APIService.wrapImageUrl()` to avoid CORS issues in the browser

## Crate Architecture

### `tawai-core` (`native/core`)
Domain logic library. No Rinf dependency — testable in isolation.
Provides: `AppContext`, `DatabaseManager`, library queries, audio analysis,
fingerprinting, slskd HTTP client, encryption, security utilities.

The global settings file is `{TAWAI_HOME}/config/config.toml`, and
`tawai_core::utils::config` is its only reader and writer. Flutter parses only
the schema manifest (`assets/docs/settings_schema.toml`); the settings document
itself crosses the Rinf bridge as JSON.

### `hub` (`native/hub`)
Rinf bridge crate. Depends on `tawai-core` and `tawai-server`.
Owns `#[tokio::main]` — the entry point for embedded Rust.
Listens for Dart signals and dispatches to core/server logic.
Thin dispatch layer — no business logic, just wiring.

### `tawai-server` (`native/server`)
Standalone axum REST API binary. Depends on `tawai-core`.
Can run in two modes:
- **Embedded**: started via hub's `StartServer` signal (Desktop/Android)
- **Standalone**: `cargo run --package tawai-server` (server deployment, or
  alongside web Flutter)

## Communication

### Desktop / Android: Rinf Signals

Every request/response pair shares a unique string `id`:

```dart
// Dart side
final id = DateTime.now().microsecondsSinceEpoch.toString();
final stream = SomeResponse.rustSignalStream.where((s) => s.message.id == id);
SomeRequest(id: id, ...).sendSignalToRust();
final result = await stream.first;
```

```rust
// Rust side
let receiver = SomeRequest::get_dart_signal_receiver();
while let Some(pack) = receiver.recv().await {
    let msg = pack.message;
    // ... process ...
    SomeResponse { id: msg.id, ... }.send_signal_to_dart();
}
```

### Web: REST API

All endpoints are under `/api/tawai/`. Authentication via `X-API-Key` header
or JWT cookie. Rate-limited (30 req/s auth, 20 req/burst global).

### Server ↔ Core (Embedded)

Direct Rust function calls. Same process, no serialization overhead.
`AppContext` is shared via `Arc` between signal handlers and server routes.

## Observability

`tawai-server` installs a `tracing` subscriber and optionally exports OTLP
traces; `hub` does not, so Rinf's stdout is unchanged. See the README's
[Logging and tracing](README.md#logging-and-tracing) section for the variables.

```sh
cargo run -p tawai-server                        # human-readable logs to stderr, no export
TAWAI_LOG_LEVEL=tawai_core=debug,info cargo run -p tawai-server
TAWAI_OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318 cargo run -p tawai-server
```

Core logging goes through `tawai_core::utils::logger`, which forwards to
`tracing` once a subscriber exists. Add new call sites with
`logger::debug/info/warn/error` (they take `&str`); do not use `println!`.

Secrets in DTOs are wrapped in `tawai_core::utils::redacted::Redacted<T>`: it
serialises as the inner value and `Debug`-prints `Redacted(<redacted>)`.

Spans follow a fixed naming convention:

| Prefix | Use |
| --- | --- |
| `db.<module>.<operation>` | database dispatchers, `db.system`/`db.operation.name` fields |
| `tawai.outbound.<operation>` | client calls to MusicBrainz, ListenBrainz, LRCLIB, sources, downloads |
| `tawai.download.<operation>` | `DownloadClient` facade |
| `tawai.job.<name>` | background work: `periodic_scan`, `library_scan`, `database_flush`, `sync_recs` |

Every `#[tracing::instrument]` uses `skip_all` and adds only explicit
`fields(...)`; never record URLs, query strings, tokens, API keys, ids, or file
paths. `err` is fine on database and job spans, but outbound spans omit it
because `reqwest`/decode errors can carry URLs or response bodies.

Periodic scans record `tawai.library.scan.duration` and
`tawai.library.scan.tracks`, but only when a progress watcher is attached
(manual/user-visible scans); per-import refresh scans stay metric-free.

## Deployment Modes

| Mode | Platforms | Rust | Database | Communication |
|------|-----------|------|----------|---------------|
| Full instance | Desktop, Android | Embedded (hub) | Local SQLite | Rinf signals |
| Remote client | Web, Android | Standalone server | Server PostgreSQL | REST API |
| Offline | Desktop, Android | Embedded (hub) | Local SQLite | Rinf signals |
