#![allow(dead_code)]

use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::header::{CONTENT_ENCODING, CONTENT_TYPE, HOST, LOCATION, RETRY_AFTER, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use futures_util::stream;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// One request recorded by the fixture server.
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub method: String,
    pub host: String,
    pub path: String,
    pub query: Option<String>,
    pub cookie: Option<String>,
    pub at: Instant,
}

struct FixtureState {
    requests: Mutex<Vec<RecordedRequest>>,
    retry_500_count: AtomicUsize,
    retry_429_count: AtomicUsize,
    retry_503_count: AtomicUsize,
}

/// Local axum fixture server bound to a loopback port.
pub struct FixtureServer {
    pub base_url: String,
    pub addr: SocketAddr,
    state: Arc<FixtureState>,
    handle: JoinHandle<()>,
}

/// Compressed payload returned by the compression routes.
pub const COMPRESSED_PAYLOAD: &str = "MultiCrawler compressed payload\n";

impl FixtureServer {
    /// Start the fixture server on an ephemeral loopback port.
    pub async fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind fixture listener");
        let addr = listener.local_addr().expect("fixture local addr");
        let state = Arc::new(FixtureState {
            requests: Mutex::new(Vec::new()),
            retry_500_count: AtomicUsize::new(0),
            retry_429_count: AtomicUsize::new(0),
            retry_503_count: AtomicUsize::new(0),
        });
        let app = Router::new()
            .fallback(handle_request)
            .with_state(Arc::clone(&state));
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            base_url: format!("http://127.0.0.1:{}", addr.port()),
            addr,
            state,
            handle,
        }
    }

    /// Snapshot all recorded requests.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.state
            .requests
            .lock()
            .map(|requests| requests.clone())
            .unwrap_or_default()
    }

    /// Number of recorded requests for an exact path.
    pub fn request_count(&self, path: &str) -> usize {
        self.state
            .requests
            .lock()
            .map(|requests| {
                requests
                    .iter()
                    .filter(|request| request.path == path)
                    .count()
            })
            .unwrap_or(0)
    }

    /// Number of recorded requests whose path starts with the prefix.
    pub fn request_prefix_count(&self, prefix: &str) -> usize {
        self.state
            .requests
            .lock()
            .map(|requests| {
                requests
                    .iter()
                    .filter(|request| request.path.starts_with(prefix))
                    .count()
            })
            .unwrap_or(0)
    }

    /// `Retry-After: 2` route's first-request behavior can be reset between tests.
    pub fn reset_counters(&self) {
        self.state.retry_500_count.store(0, Ordering::SeqCst);
        self.state.retry_429_count.store(0, Ordering::SeqCst);
        self.state.retry_503_count.store(0, Ordering::SeqCst);
    }
}

impl Drop for FixtureServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn handle_request(State(state): State<Arc<FixtureState>>, request: Request) -> Response {
    let method = request.method().to_string();
    let host = request
        .headers()
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let cookie = request
        .headers()
        .get("cookie")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let uri = request.uri().clone();
    let path = uri.path().to_owned();
    let query = uri.query().map(str::to_owned);
    if let Ok(mut requests) = state.requests.lock() {
        requests.push(RecordedRequest {
            method,
            host,
            path: path.clone(),
            query: query.clone(),
            cookie,
            at: Instant::now(),
        });
    }
    route(&state, &path, query.as_deref()).await
}

async fn route(state: &FixtureState, path: &str, query: Option<&str>) -> Response {
    match path {
        "/" => html_response(StatusCode::OK, "<html><body>home</body></html>"),
        "/landing" => html_response(StatusCode::OK, "<html><body>landing</body></html>"),
        "/redirect-internal" => redirect_response("/landing"),
        "/redirect-external" => {
            let target = query
                .and_then(|query| {
                    url::form_urlencoded::parse(query.as_bytes())
                        .find(|(key, _)| key == "to")
                        .map(|(_, value)| value.into_owned())
                })
                .unwrap_or_else(|| "http://localhost:1/landing".to_owned());
            redirect_response(&target)
        }
        "/loop" => redirect_response("/loop"),
        "/status/404" => html_response(StatusCode::NOT_FOUND, "<html>missing</html>"),
        "/status/403" => html_response(StatusCode::FORBIDDEN, "<html>forbidden</html>"),
        "/challenge" => {
            let mut response = html_response(StatusCode::FORBIDDEN, "<html>challenge</html>");
            response
                .headers_mut()
                .insert("cf-mitigated", HeaderValue::from_static("challenge"));
            response
        }
        "/retry/500" => {
            let count = state.retry_500_count.fetch_add(1, Ordering::SeqCst);
            if count == 0 {
                html_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "<html>server error</html>",
                )
            } else {
                html_response(StatusCode::OK, "<html><body>recovered</body></html>")
            }
        }
        "/retry/503" => {
            state.retry_503_count.fetch_add(1, Ordering::SeqCst);
            html_response(StatusCode::SERVICE_UNAVAILABLE, "<html>unavailable</html>")
        }
        "/retry/429" => {
            let count = state.retry_429_count.fetch_add(1, Ordering::SeqCst);
            if count == 0 {
                let mut response =
                    html_response(StatusCode::TOO_MANY_REQUESTS, "<html>slow down</html>");
                response
                    .headers_mut()
                    .insert(RETRY_AFTER, HeaderValue::from_static("2"));
                response
            } else {
                html_response(StatusCode::OK, "<html><body>recovered</body></html>")
            }
        }
        "/headers" => header_storm_response(),
        "/large" => {
            let body = vec![b'a'; 10 * 1024 * 1024 + 1];
            binary_response(StatusCode::OK, body)
        }
        "/large-stream" => large_stream_response(),
        "/slow-header" => {
            let delay = query_millis(query, 1000);
            tokio::time::sleep(Duration::from_millis(delay)).await;
            html_response(StatusCode::OK, "<html>slow header</html>")
        }
        "/slow-body" => slow_body_response(query_millis(query, 1000)),
        "/truncated" => truncated_response(),
        "/compressed/gzip" => {
            use flate2::Compression;
            use flate2::write::GzEncoder;
            use std::io::Write as _;
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder
                .write_all(COMPRESSED_PAYLOAD.as_bytes())
                .expect("gzip write");
            let bytes = encoder.finish().expect("gzip finish");
            compressed_response("gzip", bytes)
        }
        "/compressed/deflate" => {
            use flate2::Compression;
            use flate2::write::ZlibEncoder;
            use std::io::Write as _;
            let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
            encoder
                .write_all(COMPRESSED_PAYLOAD.as_bytes())
                .expect("deflate write");
            let bytes = encoder.finish().expect("deflate finish");
            compressed_response("deflate", bytes)
        }
        "/compressed/br" => {
            use std::io::Write as _;
            let mut writer = Vec::new();
            {
                let mut encoder = brotli::CompressorWriter::new(&mut writer, 4096, 4, 22);
                encoder
                    .write_all(COMPRESSED_PAYLOAD.as_bytes())
                    .expect("brotli write");
            }
            compressed_response("br", writer)
        }
        "/compressed/zstd" => {
            let bytes =
                zstd::stream::encode_all(COMPRESSED_PAYLOAD.as_bytes(), 3).expect("zstd encode");
            compressed_response("zstd", bytes)
        }
        _ => html_response(StatusCode::NOT_FOUND, "<html>missing</html>"),
    }
}

fn html_response(status: StatusCode, body: &str) -> Response {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "text/html; charset=utf-8")
        .body(Body::from(body.to_owned()))
        .expect("build html response")
}

fn binary_response(status: StatusCode, body: Vec<u8>) -> Response {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "application/octet-stream")
        .body(Body::from(body))
        .expect("build binary response")
}

fn compressed_response(encoding: &str, body: Vec<u8>) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(CONTENT_ENCODING, encoding)
        .body(Body::from(body))
        .expect("build compressed response")
}

fn redirect_response(location: &str) -> Response {
    Response::builder()
        .status(StatusCode::FOUND)
        .header(LOCATION, location)
        .body(Body::empty())
        .expect("build redirect response")
}

fn header_storm_response() -> Response {
    let mut response = html_response(StatusCode::OK, "<html><body>headers</body></html>");
    let csp = "default-src 'self'; ".repeat(80 * 1024 / 20);
    let mut headers = HeaderMap::new();
    headers.insert(
        "content-security-policy",
        HeaderValue::from_str(&csp).expect("csp header"),
    );
    for index in 0..150 {
        headers.append(
            SET_COOKIE,
            HeaderValue::from_str(&format!("c{index}=v{index}; Path=/"))
                .expect("set-cookie header"),
        );
    }
    response.headers_mut().extend(headers);
    response
}

fn large_stream_response() -> Response {
    let chunk = Bytes::from(vec![b'b'; 64 * 1024]);
    let stream = stream::iter((0..162).map(move |_| Ok::<Bytes, io::Error>(chunk.clone())));
    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "application/octet-stream")
        .body(Body::from_stream(stream))
        .expect("build streaming response")
}

fn slow_body_response(delay_ms: u64) -> Response {
    let stream = stream::unfold(0_u8, move |state| async move {
        match state {
            0 => {
                tokio::time::sleep(Duration::from_millis(20)).await;
                Some((
                    Ok::<Bytes, io::Error>(Bytes::from_static(b"first chunk ")),
                    1,
                ))
            }
            1 => {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                Some((
                    Ok::<Bytes, io::Error>(Bytes::from_static(b"second chunk")),
                    2,
                ))
            }
            _ => None,
        }
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Body::from_stream(stream))
        .expect("build slow body response")
}

fn truncated_response() -> Response {
    let stream = stream::unfold(0_u8, move |state| async move {
        match state {
            0 => {
                tokio::time::sleep(Duration::from_millis(20)).await;
                Some((
                    Ok::<Bytes, io::Error>(Bytes::from_static(b"partial body that stops early")),
                    1,
                ))
            }
            1 => {
                tokio::time::sleep(Duration::from_millis(20)).await;
                Some((
                    Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "simulated truncated body",
                    )),
                    2,
                ))
            }
            _ => None,
        }
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Body::from_stream(stream))
        .expect("build truncated response")
}

fn query_millis(query: Option<&str>, default_ms: u64) -> u64 {
    query
        .and_then(|query| {
            url::form_urlencoded::parse(query.as_bytes())
                .find(|(key, _)| key == "ms")
                .and_then(|(_, value)| value.parse::<u64>().ok())
        })
        .unwrap_or(default_ms)
}
