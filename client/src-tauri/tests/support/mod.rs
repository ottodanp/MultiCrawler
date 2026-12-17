#![allow(dead_code)]

use std::collections::HashMap;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use multicrawler_client_lib::db::SiteInput;
use multicrawler_client_lib::events::AppEvent;
use multicrawler_crawler::JsMode;
use tauri::ipc::{Channel, InvokeResponseBody};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("mc-client-{prefix}-{}", Uuid::now_v7()));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn join(&self, relative: &str) -> PathBuf {
        self.path.join(relative)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub fn site_input(name: &str, root_url: &str) -> SiteInput {
    SiteInput {
        site_id: None,
        name: name.to_owned(),
        root_url: root_url.to_owned(),
        per_site_concurrency: 4,
        request_delay_ms: 0,
        max_depth: 5,
        max_pages: 10_000,
        url_include_patterns: Vec::new(),
        url_exclude_patterns: Vec::new(),
        respect_robots_txt: false,
        js_mode: JsMode::Auto,
        save_raw_responses: false,
        mirror_site: false,
        browser_fallback_enabled: true,
        pattern_set_ids: Vec::new(),
    }
}

#[derive(Debug, Clone)]
struct TestRoute {
    status: u16,
    content_type: String,
    body: String,
    location: Option<String>,
    delay: Option<Duration>,
}

#[derive(Debug, Clone)]
struct RecordedRequest {
    host: String,
    path: String,
}

/// Minimal HTTP/1.1 fixture server for client tests.
pub struct TestServer {
    address: SocketAddr,
    base_url: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    delays: Arc<Mutex<HashMap<String, Duration>>>,
    routes: Arc<Mutex<HashMap<(String, String), TestRoute>>>,
    accept_task: JoinHandle<()>,
}

impl TestServer {
    pub async fn start() -> Self {
        Self::start_on("127.0.0.1").await
    }

    pub async fn start_on(host: &str) -> Self {
        let listener = TcpListener::bind((host, 0))
            .await
            .expect("bind fixture listener");
        let address = listener.local_addr().expect("fixture local addr");
        let base_url = format!("http://{host}:{}", address.port());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let delays = Arc::new(Mutex::new(HashMap::new()));
        let routes: Arc<Mutex<HashMap<(String, String), TestRoute>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let accept_requests = Arc::clone(&requests);
        let accept_delays = Arc::clone(&delays);
        let accept_routes = Arc::clone(&routes);

        let accept_task = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let requests = Arc::clone(&accept_requests);
                let delays = Arc::clone(&accept_delays);
                let routes = Arc::clone(&accept_routes);
                tokio::spawn(async move {
                    let mut buffer = vec![0_u8; 16 * 1024];
                    let read = match socket.read(&mut buffer).await {
                        Ok(read) if read > 0 => read,
                        _ => return,
                    };
                    let request = String::from_utf8_lossy(&buffer[..read]);
                    let mut host = String::new();
                    for line in request.lines().skip(1) {
                        if line.is_empty() {
                            break;
                        }
                        if let Some((name, value)) = line.split_once(':')
                            && name.trim().eq_ignore_ascii_case("host")
                        {
                            let raw = value.trim().to_ascii_lowercase();
                            host = raw
                                .strip_prefix('[')
                                .and_then(|rest| {
                                    rest.split(']').next().map(|inner| format!("[{inner}]"))
                                })
                                .unwrap_or_else(|| {
                                    raw.split(':').next().unwrap_or_default().to_owned()
                                });
                            break;
                        }
                    }
                    let path = request
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/")
                        .to_owned();
                    if let Ok(mut log) = requests.lock() {
                        log.push(RecordedRequest {
                            host: host.clone(),
                            path: path.clone(),
                        });
                    }
                    let route = routes
                        .lock()
                        .ok()
                        .and_then(|map| map.get(&(host.clone(), path.clone())).cloned());
                    if let Some(route) = route {
                        if let Some(delay) = route.delay {
                            tokio::time::sleep(delay).await;
                        }
                        let mut headers = format!(
                            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n",
                            route.status,
                            status_text(route.status),
                            route.content_type,
                            route.body.len()
                        );
                        if let Some(location) = route.location {
                            headers.push_str(&format!("Location: {location}\r\n"));
                        }
                        headers.push_str("Connection: close\r\n\r\n");
                        let response = format!("{headers}{}", route.body);
                        let _ = socket.write_all(response.as_bytes()).await;
                        let _ = socket.shutdown().await;
                        return;
                    }
                    let delay = {
                        let map = delays.lock().expect("delays lock");
                        map.get(&path).copied().or_else(|| map.get("*").copied())
                    };
                    if let Some(delay) = delay {
                        tokio::time::sleep(delay).await;
                    }
                    let body = format!(
                        "<html><body><h1>MultiCrawler fixture</h1><p>{path}</p></body></html>"
                    );
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });

        Self {
            address,
            base_url,
            requests,
            delays,
            routes,
            accept_task,
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn addr(&self) -> SocketAddr {
        self.address
    }

    pub fn set_delay(&self, path: &str, delay: Duration) {
        self.delays
            .lock()
            .expect("delays lock")
            .insert(path.to_owned(), delay);
    }

    pub fn set_page(&self, host: &str, path: &str, body: &str) {
        self.set_route(
            host,
            path,
            TestRoute {
                status: 200,
                content_type: "text/html; charset=utf-8".to_owned(),
                body: body.to_owned(),
                location: None,
                delay: None,
            },
        );
    }

    pub fn set_page_with_delay(&self, host: &str, path: &str, body: &str, delay: Duration) {
        self.set_route(
            host,
            path,
            TestRoute {
                status: 200,
                content_type: "text/html; charset=utf-8".to_owned(),
                body: body.to_owned(),
                location: None,
                delay: Some(delay),
            },
        );
    }

    pub fn set_redirect(&self, host: &str, path: &str, location: &str) {
        self.set_route(
            host,
            path,
            TestRoute {
                status: 302,
                content_type: "text/html; charset=utf-8".to_owned(),
                body: String::new(),
                location: Some(location.to_owned()),
                delay: None,
            },
        );
    }

    fn set_route(&self, host: &str, path: &str, route: TestRoute) {
        self.routes
            .lock()
            .expect("routes lock")
            .insert((host.to_ascii_lowercase(), path.to_owned()), route);
    }

    pub fn requests(&self) -> Vec<String> {
        self.requests
            .lock()
            .expect("requests lock")
            .iter()
            .map(|request| request.path.clone())
            .collect()
    }

    pub fn requests_for_host(&self, host: &str) -> Vec<String> {
        let host = host.to_ascii_lowercase();
        self.requests
            .lock()
            .expect("requests lock")
            .iter()
            .filter(|request| request.host == host)
            .map(|request| request.path.clone())
            .collect()
    }
}

fn status_text(status: u16) -> &'static str {
    match status {
        301 => "Moved Permanently",
        302 => "Found",
        404 => "Not Found",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "OK",
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.accept_task.abort();
    }
}

/// Captures serialized `AppEvent` JSON payloads sent over a Tauri channel.
pub struct EventCapture {
    events: Arc<Mutex<Vec<serde_json::Value>>>,
}

impl EventCapture {
    pub fn new() -> (Self, Channel<AppEvent>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&events);
        let channel = Channel::<AppEvent>::new(move |body| {
            let InvokeResponseBody::Json(json) = body else {
                return Err(tauri::Error::FailedToReceiveMessage);
            };
            let value: serde_json::Value =
                serde_json::from_str(&json).map_err(tauri::Error::from)?;
            sink.lock().expect("events lock").push(value);
            Ok(())
        });
        (Self { events }, channel)
    }

    pub fn snapshot(&self) -> Vec<serde_json::Value> {
        self.events.lock().expect("events lock").clone()
    }

    pub fn clear(&self) {
        self.events.lock().expect("events lock").clear();
    }
}

pub fn failing_channel() -> Channel<AppEvent> {
    Channel::<AppEvent>::new(|_| Err(tauri::Error::FailedToReceiveMessage))
}
