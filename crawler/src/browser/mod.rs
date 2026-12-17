//! Browser gateway abstraction, installed-browser detection, and hidden test
//! hooks for deterministic rendering tests.

pub mod chromium;
pub(crate) mod render;
pub mod session;

pub use session::{
    BrowserCookie, ProfileHarvestRequest, SessionSnapshot, VerificationBrowserRequest,
};

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use sha2::{Digest, Sha256};
use url::Url;

/// Boxed future used by the object-safe browser gateway trait.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Installed Chromium-family browser kind in preference order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BrowserKind {
    /// Google Chrome.
    Chrome,
    /// Microsoft Edge.
    Edge,
    /// Chromium.
    Chromium,
}

impl BrowserKind {
    /// Display name used in run manifests and logs.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Chrome => "Chrome",
            Self::Edge => "Edge",
            Self::Chromium => "Chromium",
        }
    }
}

/// An installed Chromium-family browser detected on the machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledBrowser {
    /// Browser family.
    pub kind: BrowserKind,
    /// Path to the browser executable.
    pub executable: PathBuf,
    /// Detected version string (for example `159.0.8154.59`).
    pub version: String,
}

impl InstalledBrowser {
    /// Combined display label recorded in `run.json`.
    #[must_use]
    pub fn version_label(&self) -> String {
        format!("{} {}", self.kind.display_name(), self.version)
    }
}

/// Resource type attached to a browser network request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BrowserResourceType {
    /// Top-level or frame document navigation.
    Document,
    /// Stylesheet.
    Stylesheet,
    /// Script.
    Script,
    /// Image.
    Image,
    /// Font.
    Font,
    /// XHR/Fetch request.
    Xhr,
    /// Any other resource type.
    Other,
}

/// One browser network request presented to interception policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserRequest {
    /// Requested URL.
    pub url: Url,
    /// Whether the request is a document navigation.
    pub is_navigation: bool,
    /// Whether this navigation is the target of a redirect hop.
    pub is_redirect: bool,
    /// HTTP method.
    pub method: String,
    /// Resource classification.
    pub resource_type: BrowserResourceType,
}

/// Reason a browser request was stopped before leaving the machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlockReason {
    /// Target is outside the registrable domain / exact-host scope.
    OutOfScope,
    /// Target host was excluded mid-run.
    ExcludedHost,
    /// Target URL is excluded by include/exclude patterns.
    UrlPattern,
    /// Target is disallowed by robots.txt.
    RobotsDisallowed,
    /// Run was cancelled or the host was excluded while deciding.
    RunStopped,
    /// Non-HTTP(S) scheme that is not an internal browser scheme.
    UnsupportedScheme,
    /// URL could not be parsed.
    InvalidUrl,
}

impl BlockReason {
    /// Short label for logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OutOfScope => "out_of_scope",
            Self::ExcludedHost => "excluded_host",
            Self::UrlPattern => "url_pattern",
            Self::RobotsDisallowed => "robots_disallowed",
            Self::RunStopped => "run_stopped",
            Self::UnsupportedScheme => "unsupported_scheme",
            Self::InvalidUrl => "invalid_url",
        }
    }
}

/// Interception decision for one browser request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterceptDecision {
    /// Continue the request.
    Allow,
    /// Fail the request before it leaves the machine.
    Block {
        /// Why it was blocked.
        reason: BlockReason,
    },
}

/// Per-request pacing plan returned by a policy's quick decision.
#[derive(Debug, Clone)]
pub struct RequestPacingPlan {
    /// Request URL being paced.
    pub url: Url,
    /// Normalized host used for cancellation and exclusion checks.
    pub host: String,
    /// Origin key used for the per-origin pacing clock.
    pub origin: String,
    /// Required spacing before this request may start.
    pub delay: Duration,
    /// Whether this request is a document navigation.
    pub is_navigation: bool,
    /// Whether this navigation is a redirect target.
    pub is_redirect: bool,
}

/// Result of the bounded, non-pacing portion of browser request policy.
#[derive(Debug, Clone)]
pub enum RequestPolicyDecision {
    /// Final interception decision; no pacing wait is required.
    Decided(InterceptDecision),
    /// Request is allowed subject to the supplied per-origin pacing plan.
    Pace(RequestPacingPlan),
}

/// Policy callback used by browser gateways for request interception.
pub trait BrowserRequestPolicy: Send + Sync {
    /// Decide whether one request may leave the machine, including any pacing
    /// wait. Simple gateways may use this single-call path.
    fn decide<'a>(&'a self, request: BrowserRequest) -> BoxFuture<'a, InterceptDecision>;

    /// Perform only bounded interception, scope, pattern, and robots work.
    ///
    /// Returning [`RequestPolicyDecision::Pace`] lets the gateway await pacing
    /// outside its non-pacing render budget.
    fn quick_decision<'a>(
        &'a self,
        request: BrowserRequest,
    ) -> BoxFuture<'a, RequestPolicyDecision> {
        Box::pin(async move { RequestPolicyDecision::Decided(self.decide(request).await) })
    }

    /// Await the per-origin pacing plan from [`Self::quick_decision`], honoring
    /// cancellation and host exclusion. Configured request delay/Crawl-delay
    /// bounds the wait.
    fn await_pacing<'a>(&'a self, plan: RequestPacingPlan) -> BoxFuture<'a, InterceptDecision> {
        Box::pin(async move {
            let _ = plan;
            InterceptDecision::Allow
        })
    }

    /// Cumulative milliseconds spent waiting on actual pacing; the render
    /// settle deadline pauses/extends by this amount.
    fn settle_extension_ms(&self) -> u64 {
        0
    }
}

/// Render request handed to a browser gateway.
pub struct RenderRequest<'a> {
    /// Top-level URL to navigate to.
    pub url: Url,
    /// Interception and pacing policy.
    pub policy: Arc<dyn BrowserRequestPolicy + 'a>,
}

/// Successful render result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderOutcome {
    /// Final DOM serialization (`document.documentElement.outerHTML`).
    pub dom: String,
    /// Final browser URL after redirects/history navigation.
    pub final_url: Url,
    /// Whether top-level navigation was blocked before leaving scope.
    pub top_level_blocked: bool,
    /// Top-level navigation response status, when observed.
    pub http_status: Option<u16>,
    /// Non-secret challenge/mitigation header name observed on the top-level response.
    pub mitigation_header: Option<String>,
}

/// Typed browser render failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserRenderError {
    /// The render or command timed out.
    Timeout(String),
    /// The browser process or handler crashed.
    Crashed(String),
    /// The browser could not be launched.
    LaunchFailed(String),
    /// Any other render failure.
    Failed(String),
}

impl BrowserRenderError {
    /// Short machine-readable label.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Timeout(_) => "render_timeout",
            Self::Crashed(_) => "browser_crash",
            Self::LaunchFailed(_) => "browser_launch_failed",
            Self::Failed(_) => "render_failed",
        }
    }

    /// Human-readable message without secrets.
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::Timeout(message)
            | Self::Crashed(message)
            | Self::LaunchFailed(message)
            | Self::Failed(message) => message,
        }
    }

    /// Whether this failure counts toward the two-crash rendering cutoff.
    #[must_use]
    pub const fn counts_as_crash(&self) -> bool {
        matches!(self, Self::Crashed(_) | Self::LaunchFailed(_))
    }
}

/// Browser rendering backend.
pub trait BrowserGateway: Send + Sync {
    /// Browser version label recorded in `run.json`, when available.
    fn browser_version(&self) -> Option<String>;

    /// Render a page in a headless browser using the supplied policy.
    fn render<'a>(
        &'a self,
        request: RenderRequest<'a>,
    ) -> BoxFuture<'a, Result<RenderOutcome, BrowserRenderError>>;

    /// Close any browser process owned by this gateway.
    fn shutdown<'a>(&'a self) -> BoxFuture<'a, Result<(), BrowserRenderError>> {
        Box::pin(async { Ok(()) })
    }

    /// Share the run cancellation flag so long profile/session lock waits can
    /// abort promptly when the run is cancelled.
    fn set_cancellation_flag(&self, flag: Arc<AtomicBool>) {
        let _ = flag;
    }

    /// Open the one visible browser window at the pending verification's
    /// triggering URL.
    ///
    /// Only invoked from the explicit `begin_verification` command, never
    /// automatically at challenge detection.
    fn launch_verification_browser<'a>(
        &'a self,
        request: VerificationBrowserRequest,
    ) -> BoxFuture<'a, Result<(), BrowserRenderError>> {
        let _ = request;
        Box::pin(async {
            Err(BrowserRenderError::Failed(
                "this browser gateway does not support visible verification".to_owned(),
            ))
        })
    }

    /// Harvest cookies and identity from the still-open visible browser.
    fn harvest_verification_session<'a>(
        &'a self,
    ) -> BoxFuture<'a, Result<SessionSnapshot, BrowserRenderError>> {
        Box::pin(async {
            Err(BrowserRenderError::Failed(
                "this browser gateway does not support verification harvesting".to_owned(),
            ))
        })
    }

    /// Close the visible verification browser and release its profile lock.
    fn close_verification_browser<'a>(&'a self) -> BoxFuture<'a, Result<(), BrowserRenderError>> {
        Box::pin(async {
            Err(BrowserRenderError::Failed(
                "this browser gateway does not support closing a verification browser".to_owned(),
            ))
        })
    }

    /// Re-harvest the persistent profile in a headless browser.
    fn harvest_profile_session<'a>(
        &'a self,
        request: ProfileHarvestRequest,
    ) -> BoxFuture<'a, Result<SessionSnapshot, BrowserRenderError>> {
        let _ = request;
        Box::pin(async {
            Err(BrowserRenderError::Failed(
                "this browser gateway does not support profile session harvesting".to_owned(),
            ))
        })
    }
}

/// Hard non-pacing settle cap in milliseconds (KTD7 8-12 second window).
/// Pacing waits pause/remove time from this cap rather than consuming it.
pub const SETTLE_HARD_CAP_MS: u64 = 10_000;
/// Quiet window in milliseconds after DOMContentLoaded and last DOM change.
pub const SETTLE_QUIET_WINDOW_MS: u64 = 500;

/// Detect an installed browser in preference order Chrome, Edge, Chromium.
#[must_use]
pub fn detect_installed_browser() -> Option<InstalledBrowser> {
    for kind in [
        BrowserKind::Chrome,
        BrowserKind::Edge,
        BrowserKind::Chromium,
    ] {
        for candidate in browser_candidate_paths(kind) {
            if candidate.is_file() {
                let version = detect_browser_version(&candidate);
                return Some(InstalledBrowser {
                    kind,
                    executable: candidate,
                    version,
                });
            }
        }
    }
    None
}

/// Lowercase hex SHA-256 site key for a normalized registrable domain or
/// exact start host.
#[must_use]
pub fn browser_site_key(registrable_domain: &str) -> String {
    let normalized = crate::url_scope::scope_host_key(registrable_domain);
    let digest = Sha256::digest(normalized.as_bytes());
    let mut output = String::with_capacity(64);
    for byte in digest {
        output.push_str(&format!("{byte:02x}"));
    }
    output
}

/// Dedicated persistent profile directory for a site.
#[must_use]
pub fn profile_directory(registrable_domain: &str) -> PathBuf {
    if let Some(root) = test_profile_root() {
        return root.join(browser_site_key(registrable_domain));
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    profile_directory_under(&base, registrable_domain)
}

fn profile_directory_under(base: &Path, registrable_domain: &str) -> PathBuf {
    base.join("MultiCrawler")
        .join("browser-profiles")
        .join(browser_site_key(registrable_domain))
}

fn browser_candidate_paths(kind: BrowserKind) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    #[cfg(windows)]
    {
        let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from);
        let program_files_x86 = std::env::var_os("ProgramFiles(x86)").map(PathBuf::from);
        let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        match kind {
            BrowserKind::Chrome => {
                if let Some(base) = &program_files {
                    paths.push(
                        base.join("Google")
                            .join("Chrome")
                            .join("Application")
                            .join("chrome.exe"),
                    );
                }
                if let Some(base) = &program_files_x86 {
                    paths.push(
                        base.join("Google")
                            .join("Chrome")
                            .join("Application")
                            .join("chrome.exe"),
                    );
                }
                if let Some(base) = &local_app_data {
                    paths.push(
                        base.join("Google")
                            .join("Chrome")
                            .join("Application")
                            .join("chrome.exe"),
                    );
                }
            }
            BrowserKind::Edge => {
                if let Some(base) = &program_files_x86 {
                    paths.push(
                        base.join("Microsoft")
                            .join("Edge")
                            .join("Application")
                            .join("msedge.exe"),
                    );
                }
                if let Some(base) = &program_files {
                    paths.push(
                        base.join("Microsoft")
                            .join("Edge")
                            .join("Application")
                            .join("msedge.exe"),
                    );
                }
                if let Some(base) = &local_app_data {
                    paths.push(
                        base.join("Microsoft")
                            .join("Edge")
                            .join("Application")
                            .join("msedge.exe"),
                    );
                }
            }
            BrowserKind::Chromium => {
                if let Some(base) = &program_files {
                    paths.push(base.join("Chromium").join("Application").join("chrome.exe"));
                }
                if let Some(base) = &program_files_x86 {
                    paths.push(base.join("Chromium").join("Application").join("chrome.exe"));
                }
                if let Some(base) = &local_app_data {
                    paths.push(base.join("Chromium").join("Application").join("chrome.exe"));
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        let names = match kind {
            BrowserKind::Chrome => ["google-chrome", "google-chrome-stable"],
            BrowserKind::Edge => ["microsoft-edge", "microsoft-edge-stable"],
            BrowserKind::Chromium => ["chromium", "chromium-browser"],
        };
        for name in names {
            for directory in ["/usr/bin", "/usr/local/bin", "/snap/bin"] {
                paths.push(Path::new(directory).join(name));
            }
        }
    }
    paths
}

fn detect_browser_version(executable: &Path) -> String {
    if let Some(parent) = executable.parent() {
        if let Some(name) = parent.file_name().and_then(|name| name.to_str())
            && looks_like_version(name)
        {
            return name.to_owned();
        }
        if let Ok(entries) = std::fs::read_dir(parent) {
            let mut versions: Vec<String> = entries
                .flatten()
                .filter(|entry| entry.path().is_dir())
                .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
                .filter(|name| looks_like_version(name))
                .collect();
            versions.sort_by(|left, right| compare_versions(left, right));
            if let Some(latest) = versions.pop() {
                return latest;
            }
        }
    }
    "unknown".to_owned()
}

fn looks_like_version(value: &str) -> bool {
    value.contains('.')
        && value
            .chars()
            .all(|character| character.is_ascii_digit() || character == '.')
}

fn compare_versions(left: &str, right: &str) -> std::cmp::Ordering {
    let left_parts: Vec<u64> = left
        .split('.')
        .filter_map(|part| part.parse().ok())
        .collect();
    let right_parts: Vec<u64> = right
        .split('.')
        .filter_map(|part| part.parse().ok())
        .collect();
    left_parts.cmp(&right_parts)
}

// ---- Hidden deterministic test hooks -------------------------------------

#[derive(Clone)]
pub(crate) enum TestBrowserEntry {
    Gateway(Arc<dyn BrowserGateway>),
    Unavailable,
}

static TEST_BROWSERS: OnceLock<RwLock<HashMap<String, TestBrowserEntry>>> = OnceLock::new();
static TEST_PROFILE_ROOT: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();
static TEST_LAUNCH_ARGS: OnceLock<RwLock<Vec<String>>> = OnceLock::new();

/// Register a fake browser gateway for a registrable domain in tests.
#[doc(hidden)]
pub fn register_test_browser_gateway(registrable_domain: &str, gateway: Arc<dyn BrowserGateway>) {
    let key = crate::url_scope::scope_host_key(registrable_domain);
    let map = TEST_BROWSERS.get_or_init(|| RwLock::new(HashMap::new()));
    if let Ok(mut guard) = map.write() {
        guard.insert(key, TestBrowserEntry::Gateway(gateway));
    }
}

/// Mark a registrable domain as having no installed browser in tests.
#[doc(hidden)]
pub fn register_test_browser_unavailable(registrable_domain: &str) {
    let key = crate::url_scope::scope_host_key(registrable_domain);
    let map = TEST_BROWSERS.get_or_init(|| RwLock::new(HashMap::new()));
    if let Ok(mut guard) = map.write() {
        guard.insert(key, TestBrowserEntry::Unavailable);
    }
}

/// Clear all fake browser registrations.
#[doc(hidden)]
pub fn clear_test_browser_gateways() {
    if let Some(map) = TEST_BROWSERS.get()
        && let Ok(mut guard) = map.write()
    {
        guard.clear();
    }
}

/// Override the browser profile root for isolated real-browser tests.
#[doc(hidden)]
pub fn set_test_browser_profile_root(path: Option<&Path>) {
    let lock = TEST_PROFILE_ROOT.get_or_init(|| RwLock::new(None));
    if let Ok(mut guard) = lock.write() {
        *guard = path.map(Path::to_path_buf);
    }
}

/// Add an extra launch argument for real-browser tests (for example
/// `--host-resolver-rules=MAP fixture.test 127.0.0.1`).
#[doc(hidden)]
pub fn add_test_browser_launch_arg(arg: impl Into<String>) {
    let lock = TEST_LAUNCH_ARGS.get_or_init(|| RwLock::new(Vec::new()));
    if let Ok(mut guard) = lock.write() {
        guard.push(arg.into());
    }
}

/// Clear extra launch arguments registered by tests.
#[doc(hidden)]
pub fn clear_test_browser_launch_args() {
    if let Some(lock) = TEST_LAUNCH_ARGS.get()
        && let Ok(mut guard) = lock.write()
    {
        guard.clear();
    }
}

pub(crate) fn test_browser_for(registrable_domain: &str) -> Option<TestBrowserEntry> {
    let key = crate::url_scope::scope_host_key(registrable_domain);
    TEST_BROWSERS
        .get()
        .and_then(|map| map.read().ok())
        .and_then(|guard| guard.get(&key).cloned())
}

pub(crate) fn test_profile_root() -> Option<PathBuf> {
    TEST_PROFILE_ROOT
        .get()
        .and_then(|lock| lock.read().ok())
        .and_then(|guard| guard.clone())
}

pub(crate) fn test_launch_args() -> Vec<String> {
    TEST_LAUNCH_ARGS
        .get()
        .and_then(|lock| lock.read().ok())
        .map(|guard| guard.clone())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{browser_site_key, profile_directory_under};
    use std::path::Path;

    #[test]
    fn site_key_is_lowercase_sha256_of_normalized_domain() {
        let key = browser_site_key("Example.COM.");
        assert_eq!(key.len(), 64);
        assert!(
            key.bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        );
        assert_eq!(key, browser_site_key("example.com"));
        assert_ne!(key, browser_site_key("example.co.uk"));
        let path = profile_directory_under(Path::new("C:\\base"), "example.com");
        assert_eq!(
            path,
            Path::new("C:\\base")
                .join("MultiCrawler")
                .join("browser-profiles")
                .join(&key)
        );
    }
}
