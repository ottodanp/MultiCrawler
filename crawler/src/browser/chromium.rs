//! `chromiumoxide`-backed browser gateway with request interception, pacing
//! extension, settle protocol, dialog dismissal, and download/permission denial.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use chromiumoxide::browser::{Browser, BrowserConfig};
use chromiumoxide::cdp::browser_protocol::browser::{
    PermissionDescriptor, PermissionSetting, SetDownloadBehaviorBehavior,
    SetDownloadBehaviorParams, SetPermissionParams,
};
use chromiumoxide::cdp::browser_protocol::fetch::{
    ContinueRequestParams, EventRequestPaused, FailRequestParams,
};
use chromiumoxide::cdp::browser_protocol::network::{ErrorReason, ResourceType};
use chromiumoxide::cdp::browser_protocol::page::{
    EventJavascriptDialogOpening, HandleJavaScriptDialogParams,
};
use futures_util::StreamExt;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};
use tokio::task::JoinHandle;
use url::Url;

use super::{
    BoxFuture, BrowserGateway, BrowserRenderError, BrowserRequest, BrowserResourceType,
    InstalledBrowser, InterceptDecision, MAX_RENDER_TOTAL_MS, RenderOutcome, RenderRequest,
    SETTLE_HARD_CAP_MS, SETTLE_QUIET_WINDOW_MS,
};

/// Seed/merge profile preferences that disable browser password storage and
/// autofill before the first launch, preserving unrelated existing settings.
pub fn prepare_profile_preferences(profile_dir: &Path) -> Result<(), String> {
    use serde_json::{Map, Value, json};

    let default_dir = profile_dir.join("Default");
    std::fs::create_dir_all(&default_dir).map_err(|error| {
        format!(
            "failed to create profile directory {}: {error}",
            default_dir.display()
        )
    })?;
    let preferences_path = default_dir.join("Preferences");
    let mut root = match std::fs::read(&preferences_path) {
        Ok(bytes) => {
            let value: Value = serde_json::from_slice(&bytes).map_err(|error| {
                format!(
                    "existing profile Preferences is not valid JSON at {}: {error}",
                    preferences_path.display()
                )
            })?;
            match value {
                Value::Object(map) => Value::Object(map),
                _ => {
                    return Err(format!(
                        "existing profile Preferences is not a JSON object at {}",
                        preferences_path.display()
                    ));
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(error) => {
            return Err(format!(
                "failed to read profile Preferences at {}: {error}",
                preferences_path.display()
            ));
        }
    };
    let Some(root_obj) = root.as_object_mut() else {
        return Err("profile Preferences root is not an object".to_owned());
    };
    root_obj.insert("credentials_enable_service".to_owned(), Value::Bool(false));
    root_obj.insert("credentials_enable_autofill".to_owned(), Value::Bool(false));
    let autofill = root_obj
        .entry("autofill".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    if !autofill.is_object() {
        *autofill = Value::Object(Map::new());
    }
    if let Some(autofill_obj) = autofill.as_object_mut() {
        autofill_obj.insert("enabled".to_owned(), Value::Bool(false));
        autofill_obj.insert("profile_enabled".to_owned(), Value::Bool(false));
    }
    let profile = root_obj
        .entry("profile".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    if !profile.is_object() {
        *profile = Value::Object(Map::new());
    }
    if let Some(profile_obj) = profile.as_object_mut() {
        profile_obj.insert("password_manager_enabled".to_owned(), Value::Bool(false));
        profile_obj.insert(
            "password_manager_leak_detection".to_owned(),
            Value::Bool(false),
        );
    }
    let bytes = serde_json::to_vec_pretty(&root)
        .map_err(|error| format!("failed to serialize profile Preferences: {error}"))?;
    std::fs::write(&preferences_path, bytes).map_err(|error| {
        format!(
            "failed to write profile Preferences at {}: {error}",
            preferences_path.display()
        )
    })
}

const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(25);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
const SETTLE_POLL_INTERVAL_MS: u64 = 100;

struct BrowserSession {
    browser: Browser,
    handler_task: JoinHandle<()>,
    _profile_guard: OwnedMutexGuard<()>,
}

static PROFILE_LOCKS: OnceLock<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>> = OnceLock::new();

fn profile_lock_for(profile_dir: &Path) -> Arc<AsyncMutex<()>> {
    let key = profile_dir.to_string_lossy().to_ascii_lowercase();
    let locks = PROFILE_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = locks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard
        .entry(key)
        .or_insert_with(|| Arc::new(AsyncMutex::new(())))
        .clone()
}

/// Headless Chromium-family gateway using an installed browser and dedicated
/// persistent profile directory.
pub struct ChromiumGateway {
    installation: InstalledBrowser,
    profile_dir: PathBuf,
    session: AsyncMutex<Option<BrowserSession>>,
    profile_lock: Arc<AsyncMutex<()>>,
}

impl std::fmt::Debug for ChromiumGateway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChromiumGateway")
            .field("kind", &self.installation.kind)
            .field("executable", &self.installation.executable)
            .field("profile_dir", &self.profile_dir)
            .finish_non_exhaustive()
    }
}

impl ChromiumGateway {
    /// Create a gateway that launches the supplied browser on first render.
    #[must_use]
    pub fn new(installation: InstalledBrowser, profile_dir: PathBuf) -> Self {
        let profile_lock = profile_lock_for(&profile_dir);
        Self {
            installation,
            profile_dir,
            session: AsyncMutex::new(None),
            profile_lock,
        }
    }

    async fn launch_session(
        &self,
        profile_guard: OwnedMutexGuard<()>,
    ) -> Result<BrowserSession, BrowserRenderError> {
        std::fs::create_dir_all(&self.profile_dir).map_err(|error| {
            BrowserRenderError::LaunchFailed(format!(
                "failed to create browser profile directory {}: {error}",
                self.profile_dir.display()
            ))
        })?;
        prepare_profile_preferences(&self.profile_dir).map_err(BrowserRenderError::LaunchFailed)?;
        let mut builder = BrowserConfig::builder()
            .chrome_executable(&self.installation.executable)
            .user_data_dir(&self.profile_dir)
            .new_headless_mode()
            .enable_request_intercept()
            .disable_cache()
            .launch_timeout(LAUNCH_TIMEOUT)
            .request_timeout(COMMAND_TIMEOUT)
            .arg("block-new-web-contents")
            .arg("disable-save-password-bubble")
            .arg((
                "disable-features",
                "PasswordManagerOnboarding,AutofillServerCommunication",
            ))
            .arg("no-first-run");
        for raw_arg in super::test_launch_args() {
            let raw_arg = raw_arg.strip_prefix("--").unwrap_or(&raw_arg).to_owned();
            if let Some((key, value)) = raw_arg.split_once('=') {
                builder = builder.arg((key, value));
            } else {
                builder = builder.arg(raw_arg);
            }
        }
        let config = builder.build().map_err(BrowserRenderError::LaunchFailed)?;
        let (browser, mut handler) =
            tokio::time::timeout(Duration::from_secs(30), Browser::launch(config))
                .await
                .map_err(|_| {
                    BrowserRenderError::LaunchFailed(format!(
                        "launching {} timed out",
                        self.installation.version_label()
                    ))
                })?
                .map_err(|error| {
                    BrowserRenderError::LaunchFailed(format!(
                        "failed to launch {}: {error}",
                        self.installation.version_label()
                    ))
                })?;
        let handler_task = tokio::spawn(async move {
            while let Some(result) = handler.next().await {
                if result.is_err() {
                    break;
                }
            }
        });
        // Deny downloads and common permissions for every page in this profile.
        let _ = tokio::time::timeout(
            COMMAND_TIMEOUT,
            browser.execute(SetDownloadBehaviorParams::new(
                SetDownloadBehaviorBehavior::Deny,
            )),
        )
        .await;
        for permission in [
            "geolocation",
            "notifications",
            "camera",
            "microphone",
            "clipboard-read",
            "clipboard-write",
            "midi",
            "background-sync",
            "persistent-storage",
        ] {
            let _ = tokio::time::timeout(
                Duration::from_secs(3),
                browser.execute(SetPermissionParams::new(
                    PermissionDescriptor::new(permission),
                    PermissionSetting::Denied,
                )),
            )
            .await;
        }
        Ok(BrowserSession {
            browser,
            handler_task,
            _profile_guard: profile_guard,
        })
    }

    async fn render_in_session(
        session: &mut BrowserSession,
        request: RenderRequest<'_>,
    ) -> Result<RenderOutcome, BrowserRenderError> {
        let browser = &session.browser;
        let requested_url = request.url.clone();
        let policy = request.policy;
        let page = command(
            "opening page",
            COMMAND_TIMEOUT,
            browser.new_page("about:blank"),
        )
        .await?;
        let main_frame_id = tokio::time::timeout(Duration::from_secs(2), page.mainframe())
            .await
            .ok()
            .and_then(|result| result.ok())
            .flatten();
        let request_paused = match command(
            "registering interception listener",
            COMMAND_TIMEOUT,
            page.event_listener::<EventRequestPaused>(),
        )
        .await
        {
            Ok(stream) => stream,
            Err(error) => {
                let _ = tokio::time::timeout(Duration::from_secs(2), page.close()).await;
                return Err(error);
            }
        };
        let dialogs = match command(
            "registering dialog listener",
            COMMAND_TIMEOUT,
            page.event_listener::<EventJavascriptDialogOpening>(),
        )
        .await
        {
            Ok(stream) => stream,
            Err(error) => {
                let _ = tokio::time::timeout(Duration::from_secs(2), page.close()).await;
                return Err(error);
            }
        };
        tokio::pin!(request_paused);
        tokio::pin!(dialogs);

        let nav_page = page.clone();
        let target = request.url.to_string();
        let mut navigation_task = tokio::spawn(async move {
            nav_page
                .goto(target)
                .await
                .map(|_| ())
                .map_err(|error| error.to_string())
        });
        let mut navigation_done = false;
        let mut navigation_error: Option<(String, Instant)> = None;
        let blocked_top_url: Arc<Mutex<Option<Url>>> = Arc::new(Mutex::new(None));
        let mut request_stream_closed = false;
        let mut dialog_stream_closed = false;
        let mut tick = tokio::time::interval(Duration::from_millis(SETTLE_POLL_INTERVAL_MS));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        tick.tick().await;
        let started = Instant::now();
        let quiet_window = Duration::from_millis(SETTLE_QUIET_WINDOW_MS);
        let hard_cap = Duration::from_millis(SETTLE_HARD_CAP_MS);
        let total_budget = Duration::from_millis(MAX_RENDER_TOTAL_MS);
        let mut saw_dom_ready = false;
        let mut last_length = 0_usize;
        let mut last_change: Option<Instant> = None;
        let mut saw_any_content = false;
        let mut settled = false;
        let mut terminal_error: Option<BrowserRenderError> = None;

        loop {
            tokio::select! {
                result = &mut navigation_task, if !navigation_done => {
                    navigation_done = true;
                    match result {
                        Ok(Ok(())) => {}
                        Ok(Err(message)) => {
                            navigation_error = Some((message, Instant::now()));
                        }
                        Err(join_error) => {
                            navigation_error = Some((format!("navigation task failed: {join_error}"), Instant::now()));
                        }
                    }
                }
                event = request_paused.next(), if !request_stream_closed => {
                    let Some(event) = event else {
                        request_stream_closed = true;
                        continue;
                    };
                    let Ok(url) = Url::parse(&event.request.url) else {
                        let _ = tokio::time::timeout(
                            Duration::from_secs(2),
                            page.execute(FailRequestParams::new(
                                event.request_id.clone(),
                                ErrorReason::BlockedByClient,
                            )),
                        ).await;
                        continue;
                    };
                    let is_document = matches!(event.resource_type, ResourceType::Document);
                    let is_navigation = is_document
                        && main_frame_id.as_ref().is_none_or(|main| *main == event.frame_id);
                    let browser_request = BrowserRequest {
                        url: url.clone(),
                        is_navigation,
                        is_redirect: event.redirected_request_id.is_some(),
                        method: event.request.method.clone(),
                        resource_type: map_resource_type(&event.resource_type),
                    };
                    let remaining_budget = total_budget.saturating_sub(started.elapsed());
                    if remaining_budget.is_zero() {
                        terminal_error = Some(BrowserRenderError::Timeout(
                            "render total budget exceeded while waiting for request policy"
                                .to_owned(),
                        ));
                        break;
                    }
                    let decision = match tokio::time::timeout(
                        remaining_budget,
                        policy.decide(browser_request),
                    )
                    .await
                    {
                        Ok(decision) => decision,
                        Err(_) => {
                            terminal_error = Some(BrowserRenderError::Timeout(
                                "render total budget exceeded while pacing a browser request"
                                    .to_owned(),
                            ));
                            break;
                        }
                    };
                    match decision {
                        InterceptDecision::Allow => {
                            let _ = tokio::time::timeout(
                                Duration::from_secs(3),
                                page.execute(ContinueRequestParams::new(event.request_id.clone())),
                            ).await;
                        }
                        InterceptDecision::Block { .. } => {
                            if is_navigation
                                && let Ok(mut slot) = blocked_top_url.lock()
                            {
                                *slot = Some(url);
                            }
                            let _ = tokio::time::timeout(
                                Duration::from_secs(3),
                                page.execute(FailRequestParams::new(
                                    event.request_id.clone(),
                                    ErrorReason::BlockedByClient,
                                )),
                            ).await;
                        }
                    }
                }
                dialog = dialogs.next(), if !dialog_stream_closed => {
                    if dialog.is_none() {
                        dialog_stream_closed = true;
                        continue;
                    }
                    let _ = tokio::time::timeout(
                        Duration::from_secs(2),
                        page.execute(HandleJavaScriptDialogParams::new(false)),
                    ).await;
                }
                _ = tick.tick() => {
                    if session.handler_task.is_finished() {
                        terminal_error = Some(BrowserRenderError::Crashed(
                            "browser process exited during render".to_owned(),
                        ));
                        break;
                    }
                    if let Some(url) = blocked_top_url.lock().ok().and_then(|slot| slot.clone()) {
                        let _ = tokio::time::timeout(Duration::from_secs(2), page.close()).await;
                        navigation_task.abort();
                        return Ok(RenderOutcome {
                            dom: String::new(),
                            final_url: url,
                            top_level_blocked: true,
                        });
                    }
                    if let Some((message, at)) = &navigation_error
                        && at.elapsed() >= Duration::from_millis(300)
                    {
                        terminal_error = Some(BrowserRenderError::Failed(message.clone()));
                        break;
                    }
                    let state_expression = "(document.readyState || '') + '|' + \
                        (document.documentElement ? document.documentElement.outerHTML.length : 0)";
                    if let Ok(Ok(evaluation)) = tokio::time::timeout(
                        Duration::from_secs(1),
                        page.evaluate(state_expression),
                    ).await
                        && let Ok(state) = evaluation.into_value::<String>()
                    {
                        let mut parts = state.splitn(2, '|');
                        let ready = parts.next().unwrap_or_default();
                        let length = parts.next().and_then(|value| value.parse::<usize>().ok()).unwrap_or(0);
                        if matches!(ready, "interactive" | "complete") {
                            saw_dom_ready = true;
                        }
                        if length > 0 {
                            saw_any_content = true;
                            if Some(length) != Some(last_length) || last_change.is_none() {
                                last_length = length;
                                last_change = Some(Instant::now());
                            }
                        }
                    }
                    if saw_dom_ready
                        && saw_any_content
                        && let Some(change) = last_change
                        && change.elapsed() >= quiet_window
                    {
                        settled = true;
                        break;
                    }
                    let extension = Duration::from_millis(policy.settle_extension_ms());
                    let effective_elapsed = started.elapsed().saturating_sub(extension);
                    if effective_elapsed >= hard_cap || started.elapsed() >= total_budget {
                        break;
                    }
                }
            }
        }

        navigation_task.abort();
        if let Some(error) = terminal_error {
            let _ = tokio::time::timeout(Duration::from_secs(2), page.close()).await;
            return Err(error);
        }
        if !settled && !saw_any_content {
            let _ = tokio::time::timeout(Duration::from_secs(2), page.close()).await;
            return Err(BrowserRenderError::Timeout(format!(
                "render settle cap reached without content for {requested_url}"
            )));
        }
        let dom = match tokio::time::timeout(Duration::from_secs(3), page.content()).await {
            Ok(Ok(dom)) => dom,
            Ok(Err(error)) => {
                let _ = tokio::time::timeout(Duration::from_secs(2), page.close()).await;
                return Err(BrowserRenderError::Failed(format!(
                    "failed to extract rendered DOM: {error}"
                )));
            }
            Err(_) => {
                let _ = tokio::time::timeout(Duration::from_secs(2), page.close()).await;
                return Err(BrowserRenderError::Timeout(
                    "timed out extracting rendered DOM".to_owned(),
                ));
            }
        };
        let final_url = tokio::time::timeout(Duration::from_secs(2), page.url())
            .await
            .ok()
            .and_then(|result| result.ok())
            .flatten()
            .and_then(|value| Url::parse(&value).ok())
            .unwrap_or(requested_url);
        let _ = tokio::time::timeout(Duration::from_secs(2), page.close()).await;
        Ok(RenderOutcome {
            dom,
            final_url,
            top_level_blocked: false,
        })
    }
}

impl BrowserGateway for ChromiumGateway {
    fn browser_version(&self) -> Option<String> {
        Some(self.installation.version_label())
    }

    fn render<'a>(
        &'a self,
        request: RenderRequest<'a>,
    ) -> BoxFuture<'a, Result<RenderOutcome, BrowserRenderError>> {
        Box::pin(async move {
            let mut guard = self.session.lock().await;
            if let Some(existing) = guard.as_ref()
                && existing.handler_task.is_finished()
            {
                if let Some(dead) = guard.take() {
                    dead.handler_task.abort();
                }
                return Err(BrowserRenderError::Crashed(
                    "browser process exited before render".to_owned(),
                ));
            }
            if guard.is_none() {
                let profile_guard = self.profile_lock.clone().lock_owned().await;
                *guard = Some(self.launch_session(profile_guard).await?);
            }
            let session = guard.as_mut().expect("session launched");
            let result = Self::render_in_session(session, request).await;
            let handler_finished = session.handler_task.is_finished();
            if handler_finished && !matches!(result, Err(BrowserRenderError::Crashed(_))) {
                if let Some(dead) = guard.take() {
                    dead.handler_task.abort();
                }
                return Err(BrowserRenderError::Crashed(
                    "browser handler exited during render".to_owned(),
                ));
            }
            if matches!(result, Err(BrowserRenderError::Crashed(_)))
                && let Some(dead) = guard.take()
            {
                dead.handler_task.abort();
            }
            result
        })
    }

    fn shutdown<'a>(&'a self) -> BoxFuture<'a, Result<(), BrowserRenderError>> {
        Box::pin(async move {
            let mut guard = self.session.lock().await;
            if let Some(mut session) = guard.take() {
                let close_result =
                    tokio::time::timeout(CLOSE_TIMEOUT, session.browser.close()).await;
                if matches!(&close_result, Ok(Ok(_))) {
                    let _ =
                        tokio::time::timeout(Duration::from_secs(3), session.browser.wait()).await;
                }
                let _ =
                    tokio::time::timeout(Duration::from_secs(3), &mut session.handler_task).await;
                session.handler_task.abort();
                return match close_result {
                    Ok(Ok(_)) => Ok(()),
                    Ok(Err(error)) => Err(BrowserRenderError::Failed(format!(
                        "browser close failed: {error}"
                    ))),
                    Err(_) => Err(BrowserRenderError::Timeout(
                        "browser close timed out".to_owned(),
                    )),
                };
            }
            Ok(())
        })
    }
}

impl Drop for ChromiumGateway {
    fn drop(&mut self) {
        // Dropping the session kills the Chromium child process automatically
        // through chromiumoxide's kill-on-drop child handle.
        if let Ok(mut guard) = self.session.try_lock()
            && let Some(session) = guard.take()
        {
            session.handler_task.abort();
        }
    }
}

fn map_resource_type(resource_type: &ResourceType) -> BrowserResourceType {
    match resource_type {
        ResourceType::Document => BrowserResourceType::Document,
        ResourceType::Stylesheet => BrowserResourceType::Stylesheet,
        ResourceType::Script => BrowserResourceType::Script,
        ResourceType::Image => BrowserResourceType::Image,
        ResourceType::Font => BrowserResourceType::Font,
        ResourceType::Xhr | ResourceType::Fetch => BrowserResourceType::Xhr,
        _ => BrowserResourceType::Other,
    }
}

async fn command<T, E: std::fmt::Display>(
    label: &str,
    duration: Duration,
    future: impl Future<Output = Result<T, E>>,
) -> Result<T, BrowserRenderError> {
    match tokio::time::timeout(duration, future).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(BrowserRenderError::Failed(format!("{label}: {error}"))),
        Err(_) => Err(BrowserRenderError::Timeout(format!("{label} timed out"))),
    }
}
