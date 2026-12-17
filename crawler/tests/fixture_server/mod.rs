#![allow(dead_code)]

use std::collections::HashMap;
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
use multicrawler_crawler::http::register_test_host_override;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// Programmable response for one fixture host/path pair.
#[derive(Debug, Clone)]
pub struct RouteSpec {
    /// HTTP status code.
    pub status: u16,
    /// Response body bytes.
    pub body: Vec<u8>,
    /// Response content type (empty omits the header).
    pub content_type: String,
    /// Extra response headers.
    pub headers: Vec<(String, String)>,
    /// Delay before returning the response.
    pub delay_ms: u64,
}

impl RouteSpec {
    /// 200 HTML response.
    #[must_use]
    pub fn html(body: &str) -> Self {
        Self {
            status: 200,
            body: body.as_bytes().to_vec(),
            content_type: "text/html; charset=utf-8".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        }
    }

    /// 200 plain-text response.
    #[must_use]
    pub fn text(body: &str) -> Self {
        Self {
            status: 200,
            body: body.as_bytes().to_vec(),
            content_type: "text/plain; charset=utf-8".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        }
    }

    /// Empty response with the given status.
    #[must_use]
    pub fn empty(status: u16) -> Self {
        Self {
            status,
            body: Vec::new(),
            content_type: String::new(),
            headers: Vec::new(),
            delay_ms: 0,
        }
    }

    /// Override the status code.
    #[must_use]
    pub fn status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }

    /// Add a response header.
    #[must_use]
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    /// Delay the response by the given milliseconds.
    #[must_use]
    pub fn delay_ms(mut self, delay_ms: u64) -> Self {
        self.delay_ms = delay_ms;
        self
    }

    fn to_response(&self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::OK);
        let mut builder = Response::builder().status(status);
        if !self.content_type.is_empty() {
            builder = builder.header(CONTENT_TYPE, &self.content_type);
        }
        for (name, value) in &self.headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        builder
            .body(Body::from(self.body.clone()))
            .expect("build custom fixture response")
    }
}

/// One request recorded by the fixture server.
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub method: String,
    pub host: String,
    pub path: String,
    pub query: Option<String>,
    pub cookie: Option<String>,
    pub user_agent: Option<String>,
    pub headers: Vec<(String, String)>,
    pub at: Instant,
}

type RouteKey = (String, String);
type SequenceState = (Vec<RouteSpec>, usize);

struct FixtureState {
    requests: Mutex<Vec<RecordedRequest>>,
    active_requests: AtomicUsize,
    max_active_requests: AtomicUsize,
    retry_500_count: AtomicUsize,
    retry_429_count: AtomicUsize,
    retry_503_count: AtomicUsize,
    challenge_twice_truncated_count: AtomicUsize,
    routes: Mutex<HashMap<RouteKey, RouteSpec>>,
    sequences: Mutex<HashMap<RouteKey, SequenceState>>,
}

impl FixtureState {
    fn next_route(&self, host: &str, path: &str) -> Option<RouteSpec> {
        let key = (host.to_owned(), path.to_owned());
        if let Ok(mut sequences) = self.sequences.lock()
            && let Some((routes, index)) = sequences.get_mut(&key)
            && !routes.is_empty()
        {
            let chosen = routes[(*index).min(routes.len() - 1)].clone();
            *index = index.saturating_add(1);
            return Some(chosen);
        }
        self.routes
            .lock()
            .ok()
            .and_then(|routes| routes.get(&key).cloned())
    }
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
            active_requests: AtomicUsize::new(0),
            max_active_requests: AtomicUsize::new(0),
            retry_500_count: AtomicUsize::new(0),
            retry_429_count: AtomicUsize::new(0),
            retry_503_count: AtomicUsize::new(0),
            challenge_twice_truncated_count: AtomicUsize::new(0),
            routes: Mutex::new(HashMap::new()),
            sequences: Mutex::new(HashMap::new()),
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
        self.state.max_active_requests.store(0, Ordering::SeqCst);
    }

    /// Maximum number of fixture requests active at the same time.
    pub fn max_active(&self) -> usize {
        self.state.max_active_requests.load(Ordering::SeqCst)
    }

    /// Register a loopback host override without adding a route yet, for tests
    /// that only use built-in fixture routes.
    pub fn register_host(&self, host: &str) {
        register_test_host_override(&normalize_host(host), self.addr);
    }

    /// Register a programmable route for a virtual host and path.
    pub fn set_route(&self, host: &str, path: &str, route: RouteSpec) {
        let host = normalize_host(host);
        register_test_host_override(&host, self.addr);
        if let Ok(mut routes) = self.state.routes.lock() {
            routes.insert((host, path.to_owned()), route);
        }
    }

    /// Register a sequence of responses for a virtual host and path.
    pub fn set_sequence(&self, host: &str, path: &str, routes: Vec<RouteSpec>) {
        let host = normalize_host(host);
        register_test_host_override(&host, self.addr);
        if let Ok(mut sequences) = self.state.sequences.lock() {
            sequences.insert((host, path.to_owned()), (routes, 0));
        }
    }

    /// Register a 200 HTML page for a virtual host and path.
    pub fn set_page(&self, host: &str, path: &str, body: &str) {
        self.set_route(host, path, RouteSpec::html(body));
    }

    /// Register a redirect for a virtual host and path.
    pub fn set_redirect(&self, host: &str, path: &str, location: &str) {
        self.set_route(
            host,
            path,
            RouteSpec::empty(302).header("location", location),
        );
    }

    /// Register `/robots.txt` for a virtual host.
    pub fn set_robots(&self, host: &str, status: u16, body: &str) {
        self.set_route(host, "/robots.txt", RouteSpec::text(body).status(status));
    }

    /// Recorded requests for one exact host (port stripped, lowercase).
    pub fn requests_for_host(&self, host: &str) -> Vec<RecordedRequest> {
        let host = normalize_host(host);
        self.state
            .requests
            .lock()
            .map(|requests| {
                requests
                    .iter()
                    .filter(|request| request.host == host)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl Drop for FixtureServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn handle_request(State(state): State<Arc<FixtureState>>, request: Request) -> Response {
    let method = request.method().to_string();
    let host = normalize_host(
        request
            .headers()
            .get(HOST)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default(),
    );
    let cookie = request
        .headers()
        .get("cookie")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let user_agent = request
        .headers()
        .get("user-agent")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let headers = request
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            Some((
                name.as_str().to_ascii_lowercase(),
                value.to_str().ok()?.to_owned(),
            ))
        })
        .collect();
    let uri = request.uri().clone();
    let path = uri.path().to_owned();
    let query = uri.query().map(str::to_owned);
    if let Ok(mut requests) = state.requests.lock() {
        requests.push(RecordedRequest {
            method,
            host: host.clone(),
            path: path.clone(),
            query: query.clone(),
            cookie,
            user_agent,
            headers,
            at: Instant::now(),
        });
    }
    let active = state.active_requests.fetch_add(1, Ordering::SeqCst) + 1;
    state
        .max_active_requests
        .fetch_max(active, Ordering::SeqCst);
    let response = route(&state, &host, &path, query.as_deref()).await;
    state.active_requests.fetch_sub(1, Ordering::SeqCst);
    response
}

fn normalize_host(host: &str) -> String {
    let host = host.trim().to_ascii_lowercase();
    if host.starts_with('[') {
        return host;
    }
    host.split(':').next().unwrap_or_default().to_owned()
}

async fn route(state: &FixtureState, host: &str, path: &str, query: Option<&str>) -> Response {
    if let Some(custom) = state.next_route(host, path) {
        if custom.delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(custom.delay_ms)).await;
        }
        return custom.to_response();
    }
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
        "/challenge-twice-then-truncated" => {
            let call = state
                .challenge_twice_truncated_count
                .fetch_add(1, Ordering::SeqCst);
            if call < 2 {
                let mut response = html_response(
                    StatusCode::FORBIDDEN,
                    "<html><head><title>Just a moment...</title></head><body>Checking your browser before accessing the site</body></html>",
                );
                response
                    .headers_mut()
                    .insert("cf-mitigated", HeaderValue::from_static("challenge"));
                response
            } else {
                truncated_response()
            }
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
