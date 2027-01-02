use std::time::Duration;

use anyhow::Result;
use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::{
    ACCEPT_ENCODING, ACCEPT_RANGES, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_RANGE,
    CONTENT_TYPE, ETAG, HOST, HeaderName, HeaderValue, LAST_MODIFIED, LOCATION,
};
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use reqwest::Url;
use tokio::net::TcpListener;

use nadeko_core::url::redact_urls;

const MAX_REDIRECTS: usize = 10;

#[derive(Clone)]
struct RelayState {
    target: Url,
    headers: Vec<(HeaderName, HeaderValue)>,
    path: String,
    client: reqwest::Client,
}

/// A temporary loopback HTTP relay that forwards requests to a remote stream
/// while injecting the stream's authentication headers. The relay URL given to
/// child processes never contains the upstream URL or its credentials.
pub(crate) struct LocalRelay {
    url: String,
    task: tokio::task::JoinHandle<()>,
}

impl LocalRelay {
    pub(crate) fn url(&self) -> &str {
        &self.url
    }
}

impl Drop for LocalRelay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Start a loopback relay for `target`, injecting `headers` into every upstream
/// request. The relay stops when the returned handle is dropped.
pub(crate) async fn start(target: &str, headers: &[(String, String)]) -> Result<LocalRelay> {
    let target = Url::parse(target).map_err(|_| anyhow::anyhow!("invalid upstream URL"))?;
    let mut parsed_headers = Vec::with_capacity(headers.len());
    for (name, value) in headers {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| anyhow::anyhow!("invalid upstream header name"))?;
        let value = HeaderValue::from_str(value)
            .map_err(|_| anyhow::anyhow!("invalid upstream header value"))?;
        parsed_headers.push((name, value));
    }

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .build()?;

    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let token = uuid::Uuid::new_v4().simple().to_string();
    let path = format!("/{token}");
    let state = RelayState {
        target,
        headers: parsed_headers,
        path: path.clone(),
        client,
    };

    let app = Router::new().fallback(handle_request).with_state(state);
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    Ok(LocalRelay {
        url: format!("http://127.0.0.1:{port}{path}"),
        task,
    })
}

async fn handle_request(State(state): State<RelayState>, request: Request) -> Response {
    if request.uri().path() != state.path {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    if request.method() != Method::GET && request.method() != Method::HEAD {
        return (StatusCode::METHOD_NOT_ALLOWED, "method not allowed").into_response();
    }

    match forward_request_response(&state, request).await {
        Ok(response) => response,
        Err(error) => {
            tracing::debug!("stream relay request failed: {error}");
            (StatusCode::BAD_GATEWAY, "upstream request failed").into_response()
        }
    }
}

async fn forward_request_response(state: &RelayState, request: Request) -> Result<Response> {
    let method = request.method().clone();
    let response = forward_request(state, request).await?;
    let status =
        StatusCode::from_u16(response.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);

    let mut headers = axum::http::HeaderMap::new();
    for name in [
        CONTENT_TYPE,
        CONTENT_LENGTH,
        CONTENT_RANGE,
        ACCEPT_RANGES,
        CONTENT_ENCODING,
        ETAG,
        LAST_MODIFIED,
        CACHE_CONTROL,
    ] {
        if let Some(value) = response.headers().get(&name) {
            headers.insert(name, value.clone());
        }
    }

    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from_stream(response.bytes_stream())
    };
    let mut out = Response::new(body);
    *out.status_mut() = status;
    *out.headers_mut() = headers;
    Ok(out)
}

async fn forward_request(state: &RelayState, request: Request) -> Result<reqwest::Response> {
    let method = request.method().clone();
    let inbound: Vec<(HeaderName, HeaderValue)> = request
        .headers()
        .iter()
        .filter(|(name, _)| !is_skipped_header(name))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();

    let original_origin = origin_of(&state.target);
    let mut current = state.target.clone();
    let mut include_headers = true;

    for _ in 0..=MAX_REDIRECTS {
        let mut req_headers = axum::http::HeaderMap::new();
        for (name, value) in &inbound {
            req_headers.insert(name.clone(), value.clone());
        }
        if include_headers {
            for (name, value) in &state.headers {
                req_headers.insert(name.clone(), value.clone());
            }
        }
        req_headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));

        let response = state
            .client
            .request(method.clone(), current.clone())
            .headers(req_headers)
            .send()
            .await
            .map_err(|error| {
                anyhow::anyhow!(
                    "upstream request failed: {}",
                    redact_urls(&error.to_string())
                )
            })?;

        if !response.status().is_redirection() {
            return Ok(response);
        }
        let Some(location) = response.headers().get(LOCATION) else {
            return Ok(response);
        };
        let Ok(location) = location.to_str() else {
            return Ok(response);
        };
        let Ok(next) = current.join(location) else {
            return Ok(response);
        };
        include_headers = include_headers && origin_of(&next) == original_origin;
        current = next;
    }

    anyhow::bail!("too many upstream redirects")
}

fn is_skipped_header(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
    ) || name == HOST
        || name == ACCEPT_ENCODING
        || name == CONTENT_LENGTH
}

fn origin_of(url: &Url) -> (String, String, Option<u16>) {
    (
        url.scheme().to_string(),
        url.host_str().unwrap_or_default().to_string(),
        url.port_or_known_default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct TestServer {
        url: String,
        requests: Arc<Mutex<Vec<String>>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    async fn spawn_server(
        responder: impl Fn(&str) -> String + Send + Sync + 'static,
    ) -> TestServer {
        let responder = Arc::new(responder);
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let task_requests = Arc::clone(&requests);
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let requests = Arc::clone(&task_requests);
                let responder = Arc::clone(&responder);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 1024];
                    let header_end = loop {
                        let n = match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => n,
                        };
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
                    requests.lock().unwrap().push(head.clone());
                    let response = responder(&head);
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        TestServer {
            url: format!("http://127.0.0.1:{port}"),
            requests,
            task,
        }
    }

    fn ok_response(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[tokio::test]
    async fn injects_headers_and_streams_body() {
        let upstream = spawn_server(|_| ok_response("hello")).await;
        let relay = start(
            &format!("{}/stream?token=upstream-secret", upstream.url),
            &[(
                "Authorization".to_string(),
                "Bearer relay-secret".to_string(),
            )],
        )
        .await
        .unwrap();
        assert!(!relay.url().contains("upstream-secret"));
        assert!(!relay.url().contains("relay-secret"));

        let response = reqwest::Client::new()
            .get(relay.url())
            .header("Range", "bytes=0-4")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.bytes().await.unwrap().as_ref(), b"hello");

        let requests = upstream.requests.lock().unwrap();
        let head = requests
            .first()
            .expect("upstream request")
            .to_ascii_lowercase();
        assert!(
            head.contains("authorization: bearer relay-secret"),
            "{head}"
        );
        assert!(head.contains("range: bytes=0-4"), "{head}");
    }

    #[tokio::test]
    async fn rejects_unknown_paths_and_methods() {
        let upstream = spawn_server(|_| ok_response("hello")).await;
        let relay = start(&format!("{}/stream", upstream.url), &[])
            .await
            .unwrap();
        let client = reqwest::Client::new();
        let base = relay.url().rsplit_once('/').unwrap().0;

        let wrong_path = client.get(format!("{base}/wrong")).send().await.unwrap();
        assert_eq!(wrong_path.status(), 404);

        let wrong_method = client.post(relay.url()).send().await.unwrap();
        assert_eq!(wrong_method.status(), 405);
    }

    #[tokio::test]
    async fn strips_credentials_on_cross_origin_redirect() {
        let second = spawn_server(|_| ok_response("redirected")).await;
        let location = format!("{}/final", second.url);
        let first = spawn_server(move |_| {
            format!(
                "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
        })
        .await;
        let relay = start(
            &format!("{}/start", first.url),
            &[(
                "Authorization".to_string(),
                "Bearer relay-secret".to_string(),
            )],
        )
        .await
        .unwrap();

        let response = reqwest::Client::new()
            .get(relay.url())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.bytes().await.unwrap().as_ref(), b"redirected");

        let first_head = first.requests.lock().unwrap()[0].to_ascii_lowercase();
        assert!(
            first_head.contains("authorization: bearer relay-secret"),
            "{first_head}"
        );
        let second_head = second.requests.lock().unwrap()[0].to_ascii_lowercase();
        assert!(!second_head.contains("relay-secret"), "{second_head}");
    }
}
