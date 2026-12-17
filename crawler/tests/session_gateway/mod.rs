#![allow(dead_code)]

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use multicrawler_crawler::browser::session::{
    ProfileHarvestRequest, SessionSnapshot, VerificationBrowserRequest,
};
use multicrawler_crawler::browser::{
    BoxFuture, BrowserGateway, BrowserRenderError, RenderOutcome, RenderRequest,
};

#[path = "../fake_browser/mod.rs"]
mod fake_browser;

pub use fake_browser::{FakeGateway, FakePage};

#[derive(Clone, Copy, Debug)]
pub enum FakeSessionError {
    Failed,
    Timeout,
    LaunchFailed,
    Crashed,
}

impl FakeSessionError {
    fn into_render_error(self, label: &str) -> BrowserRenderError {
        match self {
            Self::Failed => BrowserRenderError::Failed(format!("{label} failed")),
            Self::Timeout => BrowserRenderError::Timeout(format!("{label} timed out")),
            Self::LaunchFailed => {
                BrowserRenderError::LaunchFailed(format!("{label} launch failed"))
            }
            Self::Crashed => BrowserRenderError::Crashed(format!("{label} crashed")),
        }
    }
}

pub struct SessionGateway {
    inner: FakeGateway,
    events: Mutex<Vec<String>>,
    launch_calls: Mutex<Vec<VerificationBrowserRequest>>,
    harvest_verification_calls: AtomicUsize,
    close_verification_calls: AtomicUsize,
    active_renders: AtomicUsize,
    max_active_renders: AtomicUsize,
    profile_harvest_calls: AtomicUsize,
    shutdown_calls: AtomicUsize,
    launch_failures: AtomicUsize,
    open: AtomicBool,
    close_delay_ms: AtomicU64,
    visible_profile: Mutex<Option<PathBuf>>,
    verification_harvests: Mutex<VecDeque<Result<SessionSnapshot, FakeSessionError>>>,
    profile_harvests: Mutex<VecDeque<Result<SessionSnapshot, FakeSessionError>>>,
    close_results: Mutex<VecDeque<Result<(), FakeSessionError>>>,
}

impl SessionGateway {
    pub fn new(version: &str) -> Self {
        Self {
            inner: FakeGateway::new(version),
            events: Mutex::new(Vec::new()),
            launch_calls: Mutex::new(Vec::new()),
            harvest_verification_calls: AtomicUsize::new(0),
            close_verification_calls: AtomicUsize::new(0),
            active_renders: AtomicUsize::new(0),
            max_active_renders: AtomicUsize::new(0),
            profile_harvest_calls: AtomicUsize::new(0),
            shutdown_calls: AtomicUsize::new(0),
            launch_failures: AtomicUsize::new(0),
            open: AtomicBool::new(false),
            close_delay_ms: AtomicU64::new(0),
            visible_profile: Mutex::new(None),
            verification_harvests: Mutex::new(VecDeque::new()),
            profile_harvests: Mutex::new(VecDeque::new()),
            close_results: Mutex::new(VecDeque::new()),
        }
    }

    pub fn set_page(&self, url: &str, page: FakePage) {
        self.inner.set_page(url, page);
    }

    pub fn fail_next_launch(&self, count: usize) {
        self.launch_failures.store(count, Ordering::SeqCst);
    }

    pub fn set_close_delay_ms(&self, delay_ms: u64) {
        self.close_delay_ms.store(delay_ms, Ordering::SeqCst);
    }

    pub fn is_open(&self) -> bool {
        self.open.load(Ordering::SeqCst)
    }

    pub fn visible_profile(&self) -> Option<PathBuf> {
        self.visible_profile
            .lock()
            .expect("visible profile")
            .clone()
    }

    pub fn push_verification_harvest(&self, result: Result<SessionSnapshot, FakeSessionError>) {
        self.verification_harvests
            .lock()
            .expect("verification harvest queue")
            .push_back(result);
    }

    pub fn push_profile_harvest(&self, result: Result<SessionSnapshot, FakeSessionError>) {
        self.profile_harvests
            .lock()
            .expect("profile harvest queue")
            .push_back(result);
    }

    pub fn push_close_result(&self, result: Result<(), FakeSessionError>) {
        self.close_results
            .lock()
            .expect("close result queue")
            .push_back(result);
    }

    pub fn events(&self) -> Vec<String> {
        self.events.lock().expect("events").clone()
    }

    pub fn event_positions(&self, needle: &str) -> Vec<usize> {
        self.events()
            .iter()
            .enumerate()
            .filter(|(_, event)| event.as_str() == needle)
            .map(|(index, _)| index)
            .collect()
    }

    pub fn launch_calls(&self) -> Vec<VerificationBrowserRequest> {
        self.launch_calls.lock().expect("launch calls").clone()
    }

    pub fn harvest_verification_calls(&self) -> usize {
        self.harvest_verification_calls.load(Ordering::SeqCst)
    }

    pub fn close_verification_calls(&self) -> usize {
        self.close_verification_calls.load(Ordering::SeqCst)
    }

    pub fn max_active_renders(&self) -> usize {
        self.max_active_renders.load(Ordering::SeqCst)
    }

    pub fn profile_harvest_calls(&self) -> usize {
        self.profile_harvest_calls.load(Ordering::SeqCst)
    }

    pub fn shutdown_calls(&self) -> usize {
        self.shutdown_calls.load(Ordering::SeqCst)
    }

    pub fn render_calls(&self) -> Vec<String> {
        self.inner.render_calls()
    }

    pub fn blocked_requests(&self) -> Vec<(String, String)> {
        self.inner.blocked_requests()
    }

    fn record(&self, event: impl Into<String>) {
        self.events.lock().expect("events").push(event.into());
    }
}

impl BrowserGateway for SessionGateway {
    fn browser_version(&self) -> Option<String> {
        self.inner.browser_version()
    }

    fn render<'a>(
        &'a self,
        request: RenderRequest<'a>,
    ) -> BoxFuture<'a, Result<RenderOutcome, BrowserRenderError>> {
        let url = request.url.to_string();
        self.record(format!("render:{url}"));
        let active = self.active_renders.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_active_renders.fetch_max(active, Ordering::SeqCst);
        Box::pin(async move {
            let result = self.inner.render(request).await;
            self.active_renders.fetch_sub(1, Ordering::SeqCst);
            result
        })
    }

    fn shutdown<'a>(&'a self) -> BoxFuture<'a, Result<(), BrowserRenderError>> {
        Box::pin(async move {
            self.shutdown_calls.fetch_add(1, Ordering::SeqCst);
            self.record("shutdown");
            self.open.store(false, Ordering::SeqCst);
            *self.visible_profile.lock().expect("visible profile") = None;
            self.inner.shutdown().await
        })
    }

    fn launch_verification_browser<'a>(
        &'a self,
        request: VerificationBrowserRequest,
    ) -> BoxFuture<'a, Result<(), BrowserRenderError>> {
        Box::pin(async move {
            if self.open.load(Ordering::SeqCst) {
                return Ok(());
            }
            self.record("launch_verification");
            self.launch_calls
                .lock()
                .expect("launch calls")
                .push(request.clone());
            if self
                .launch_failures
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
                    remaining.checked_sub(1)
                })
                .is_ok()
            {
                return Err(BrowserRenderError::LaunchFailed(
                    "fake verification launch failure".to_owned(),
                ));
            }
            *self.visible_profile.lock().expect("visible profile") = Some(request.profile_dir);
            self.open.store(true, Ordering::SeqCst);
            Ok(())
        })
    }

    fn harvest_verification_session<'a>(
        &'a self,
    ) -> BoxFuture<'a, Result<SessionSnapshot, BrowserRenderError>> {
        Box::pin(async move {
            if !self.open.load(Ordering::SeqCst) {
                return Err(BrowserRenderError::Failed(
                    "no visible verification browser is open".to_owned(),
                ));
            }
            self.record("harvest_verification");
            self.harvest_verification_calls
                .fetch_add(1, Ordering::SeqCst);
            let next = self
                .verification_harvests
                .lock()
                .expect("verification harvest queue")
                .pop_front();
            match next {
                Some(Ok(snapshot)) => Ok(snapshot),
                Some(Err(error)) => Err(error.into_render_error("fake verification harvest")),
                None => Ok(SessionSnapshot::default()),
            }
        })
    }

    fn close_verification_browser<'a>(&'a self) -> BoxFuture<'a, Result<(), BrowserRenderError>> {
        Box::pin(async move {
            self.record("close_verification");
            self.close_verification_calls.fetch_add(1, Ordering::SeqCst);
            let delay = self.close_delay_ms.load(Ordering::SeqCst);
            if delay > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            let next = self
                .close_results
                .lock()
                .expect("close result queue")
                .pop_front();
            // The gateway consumes the visible session even when close fails.
            self.open.store(false, Ordering::SeqCst);
            *self.visible_profile.lock().expect("visible profile") = None;
            match next {
                Some(Ok(())) | None => Ok(()),
                Some(Err(error)) => Err(error.into_render_error("fake verification close")),
            }
        })
    }

    fn harvest_profile_session<'a>(
        &'a self,
        request: ProfileHarvestRequest,
    ) -> BoxFuture<'a, Result<SessionSnapshot, BrowserRenderError>> {
        Box::pin(async move {
            if self.open.load(Ordering::SeqCst) {
                return Err(BrowserRenderError::Failed(
                    "visible verification browser is open; close it before harvesting".to_owned(),
                ));
            }
            self.record(format!("harvest_profile:{}", request.profile_dir.display()));
            self.profile_harvest_calls.fetch_add(1, Ordering::SeqCst);
            let next = self
                .profile_harvests
                .lock()
                .expect("profile harvest queue")
                .pop_front();
            match next {
                Some(Ok(snapshot)) => Ok(snapshot),
                Some(Err(error)) => Err(error.into_render_error("fake profile harvest")),
                None => Ok(SessionSnapshot::default()),
            }
        })
    }
}
