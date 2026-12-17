#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use multicrawler_crawler::browser::{
    BoxFuture, BrowserGateway, BrowserRenderError, BrowserRequest, BrowserResourceType,
    InterceptDecision, RenderOutcome, RenderRequest,
};
use url::Url;

#[derive(Clone, Debug)]
pub struct FakeSubresource {
    pub url: String,
    pub resource_type: BrowserResourceType,
    pub fetch: bool,
}

impl FakeSubresource {
    #[must_use]
    pub fn new(url: &str, resource_type: BrowserResourceType, fetch: bool) -> Self {
        Self {
            url: url.to_owned(),
            resource_type,
            fetch,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum FakeError {
    Timeout,
    Crashed,
    Failed,
    LaunchFailed,
}

#[derive(Clone, Debug)]
pub struct FakePage {
    pub dom: String,
    pub final_url: Option<String>,
    pub subresources: Vec<FakeSubresource>,
    pub redirect_to: Option<String>,
    pub pre_redirect_delay_ms: u64,
    pub pre_subresources_delay_ms: u64,
    pub settle_delay_ms: u64,
    pub hard_cap_ms: Option<u64>,
    pub error: Option<FakeError>,
    pub http_status: Option<u16>,
    pub mitigation_header: Option<String>,
}

impl FakePage {
    #[must_use]
    pub fn dom(html: &str) -> Self {
        Self {
            dom: html.to_owned(),
            final_url: None,
            subresources: Vec::new(),
            redirect_to: None,
            pre_redirect_delay_ms: 0,
            pre_subresources_delay_ms: 0,
            settle_delay_ms: 0,
            hard_cap_ms: None,
            error: None,
            http_status: None,
            mitigation_header: None,
        }
    }

    #[must_use]
    pub fn with_final_url(mut self, url: &str) -> Self {
        self.final_url = Some(url.to_owned());
        self
    }

    #[must_use]
    pub fn with_subresources(mut self, subresources: Vec<FakeSubresource>) -> Self {
        self.subresources = subresources;
        self
    }

    #[must_use]
    pub fn with_redirect(mut self, target: &str) -> Self {
        self.redirect_to = Some(target.to_owned());
        self
    }

    #[must_use]
    pub fn with_pre_redirect_delay_ms(mut self, delay_ms: u64) -> Self {
        self.pre_redirect_delay_ms = delay_ms;
        self
    }

    #[must_use]
    pub fn with_settle_delay_ms(mut self, delay_ms: u64) -> Self {
        self.settle_delay_ms = delay_ms;
        self
    }

    #[must_use]
    pub fn with_hard_cap_ms(mut self, cap_ms: u64) -> Self {
        self.hard_cap_ms = Some(cap_ms);
        self
    }

    #[must_use]
    pub fn with_error(mut self, error: FakeError) -> Self {
        self.error = Some(error);
        self
    }

    #[must_use]
    pub fn with_http_status(mut self, status: u16) -> Self {
        self.http_status = Some(status);
        self
    }

    #[must_use]
    pub fn with_mitigation_header(mut self, header: &str) -> Self {
        self.mitigation_header = Some(header.to_owned());
        self
    }
}

pub struct FakeGateway {
    version: String,
    pages: Mutex<HashMap<String, FakePage>>,
    render_calls: Mutex<Vec<String>>,
    performed_subresources: Mutex<Vec<String>>,
    blocked_requests: Mutex<Vec<(String, String)>>,
    shutdown_count: AtomicUsize,
    http_client: reqwest::Client,
}

impl FakeGateway {
    pub fn new(version: &str) -> Self {
        Self {
            version: version.to_owned(),
            pages: Mutex::new(HashMap::new()),
            render_calls: Mutex::new(Vec::new()),
            performed_subresources: Mutex::new(Vec::new()),
            blocked_requests: Mutex::new(Vec::new()),
            shutdown_count: AtomicUsize::new(0),
            http_client: multicrawler_crawler::http::build_test_http_client()
                .expect("fake gateway http client"),
        }
    }

    pub fn set_page(&self, url: &str, page: FakePage) {
        self.pages
            .lock()
            .expect("pages lock")
            .insert(url.to_owned(), page);
    }

    pub fn render_calls(&self) -> Vec<String> {
        self.render_calls.lock().expect("render calls").clone()
    }

    pub fn performed_subresources(&self) -> Vec<String> {
        self.performed_subresources
            .lock()
            .expect("performed subresources")
            .clone()
    }

    pub fn blocked_requests(&self) -> Vec<(String, String)> {
        self.blocked_requests
            .lock()
            .expect("blocked requests")
            .clone()
    }

    pub fn shutdown_count(&self) -> usize {
        self.shutdown_count.load(Ordering::SeqCst)
    }

    async fn render_inner(
        &self,
        request: RenderRequest<'_>,
    ) -> Result<RenderOutcome, BrowserRenderError> {
        let requested_url = request.url.to_string();
        self.render_calls
            .lock()
            .expect("render calls")
            .push(requested_url.clone());
        let page = self
            .pages
            .lock()
            .expect("pages")
            .get(&requested_url)
            .cloned()
            .unwrap_or_else(|| FakePage::dom("<html><body>fake default</body></html>"));
        if let Some(error) = page.error {
            return Err(match error {
                FakeError::Timeout => BrowserRenderError::Timeout("fake render timeout".to_owned()),
                FakeError::Crashed => BrowserRenderError::Crashed("fake browser crash".to_owned()),
                FakeError::Failed => BrowserRenderError::Failed("fake render failure".to_owned()),
                FakeError::LaunchFailed => {
                    BrowserRenderError::LaunchFailed("fake launch failure".to_owned())
                }
            });
        }
        let started = Instant::now();
        let initial_decision = request
            .policy
            .decide(BrowserRequest {
                url: request.url.clone(),
                is_navigation: true,
                is_redirect: false,
                method: "GET".to_owned(),
                resource_type: BrowserResourceType::Document,
            })
            .await;
        if let InterceptDecision::Block { reason } = initial_decision {
            self.blocked_requests
                .lock()
                .expect("blocked requests")
                .push((requested_url.clone(), reason.as_str().to_owned()));
            return Ok(RenderOutcome {
                dom: String::new(),
                final_url: request.url.clone(),
                top_level_blocked: true,
                http_status: page.http_status,
                mitigation_header: page.mitigation_header.clone(),
            });
        }
        let mut active = page;
        if let Some(target_text) = active.redirect_to.clone() {
            if active.pre_redirect_delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(active.pre_redirect_delay_ms)).await;
            }
            let target = Url::parse(&target_text).expect("fake redirect target");
            let decision = request
                .policy
                .decide(BrowserRequest {
                    url: target.clone(),
                    is_navigation: true,
                    is_redirect: true,
                    method: "GET".to_owned(),
                    resource_type: BrowserResourceType::Document,
                })
                .await;
            match decision {
                InterceptDecision::Block { reason } => {
                    self.blocked_requests
                        .lock()
                        .expect("blocked requests")
                        .push((target_text.clone(), reason.as_str().to_owned()));
                    return Ok(RenderOutcome {
                        dom: String::new(),
                        final_url: target,
                        top_level_blocked: true,
                        http_status: active.http_status,
                        mitigation_header: active.mitigation_header.clone(),
                    });
                }
                InterceptDecision::Allow => {
                    if let Some(next) = self
                        .pages
                        .lock()
                        .expect("pages")
                        .get(target.as_str())
                        .cloned()
                    {
                        active = next;
                    } else {
                        active.final_url = Some(target.to_string());
                    }
                }
            }
        }
        if active.pre_subresources_delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(active.pre_subresources_delay_ms)).await;
        }
        for resource in &active.subresources {
            let Ok(url) = Url::parse(&resource.url) else {
                continue;
            };
            let decision = request
                .policy
                .decide(BrowserRequest {
                    url: url.clone(),
                    is_navigation: false,
                    is_redirect: false,
                    method: "GET".to_owned(),
                    resource_type: resource.resource_type,
                })
                .await;
            match decision {
                InterceptDecision::Allow => {
                    if resource.fetch {
                        let _ = self.http_client.get(url).send().await;
                    }
                    self.performed_subresources
                        .lock()
                        .expect("performed subresources")
                        .push(resource.url.clone());
                }
                InterceptDecision::Block { reason } => {
                    self.blocked_requests
                        .lock()
                        .expect("blocked requests")
                        .push((resource.url.clone(), reason.as_str().to_owned()));
                }
            }
        }
        if active.settle_delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(active.settle_delay_ms)).await;
        }
        if let Some(cap_ms) = active.hard_cap_ms {
            let extension = Duration::from_millis(request.policy.settle_extension_ms());
            let effective = started.elapsed().saturating_sub(extension);
            if effective > Duration::from_millis(cap_ms) {
                return Err(BrowserRenderError::Timeout(format!(
                    "fake settle cap {cap_ms}ms exceeded after effective {:?}",
                    effective
                )));
            }
        }
        let final_url = active
            .final_url
            .as_deref()
            .and_then(|url| Url::parse(url).ok())
            .unwrap_or_else(|| request.url.clone());
        Ok(RenderOutcome {
            dom: active.dom,
            final_url,
            top_level_blocked: false,
            http_status: active.http_status,
            mitigation_header: active.mitigation_header,
        })
    }
}

impl BrowserGateway for FakeGateway {
    fn browser_version(&self) -> Option<String> {
        Some(self.version.clone())
    }

    fn render<'a>(
        &'a self,
        request: RenderRequest<'a>,
    ) -> BoxFuture<'a, Result<RenderOutcome, BrowserRenderError>> {
        Box::pin(self.render_inner(request))
    }

    fn shutdown<'a>(&'a self) -> BoxFuture<'a, Result<(), BrowserRenderError>> {
        Box::pin(async move {
            self.shutdown_count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    }
}
