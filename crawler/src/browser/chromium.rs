//! `chromiumoxide`-backed browser gateway with request interception, pacing
//! extension, settle protocol, dialog dismissal, and download/permission denial.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use chromiumoxide::Page;
use chromiumoxide::browser::{Browser, BrowserConfig};
use chromiumoxide::cdp::browser_protocol::browser::{
    PermissionDescriptor, PermissionSetting, SetDownloadBehaviorBehavior,
    SetDownloadBehaviorParams, SetPermissionParams,
};
use chromiumoxide::cdp::browser_protocol::fetch::{
    ContinueRequestParams, EventRequestPaused, FailRequestParams,
};
use chromiumoxide::cdp::browser_protocol::network::{
    EnableParams as NetworkEnableParams, ErrorReason, EventResponseReceived, Headers as CdpHeaders,
    ResourceType,
};
use chromiumoxide::cdp::browser_protocol::page::{
    EventJavascriptDialogOpening, HandleJavaScriptDialogParams,
};
use chromiumoxide::cdp::browser_protocol::storage::GetCookiesParams as StorageGetCookiesParams;
use fs2::FileExt;
use futures_util::StreamExt;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};
use tokio::task::JoinHandle;
use url::Url;
use uuid::Uuid;

use super::session::{
    BrowserCookie, ProfileHarvestRequest, SessionSnapshot, VerificationBrowserRequest,
    map_cdp_cookie,
};
use super::{
    BoxFuture, BrowserGateway, BrowserRenderError, BrowserRequest, BrowserRequestPolicy,
    BrowserResourceType, InstalledBrowser, InterceptDecision, RenderOutcome, RenderRequest,
    RequestPolicyDecision, SETTLE_HARD_CAP_MS, SETTLE_QUIET_WINDOW_MS,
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
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Object(map)) => Value::Object(map),
            Ok(_) | Err(_) => json!({}),
        },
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
    let temp_path = default_dir.join(format!(".Preferences.tmp-{}", Uuid::now_v7()));
    std::fs::write(&temp_path, bytes).map_err(|error| {
        format!(
            "failed to write temporary profile Preferences at {}: {error}",
            temp_path.display()
        )
    })?;
    if let Err(error) = std::fs::rename(&temp_path, &preferences_path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(format!(
            "failed to replace profile Preferences at {}: {error}",
            preferences_path.display()
        ));
    }
    Ok(())
}

const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(25);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
const SETTLE_POLL_INTERVAL_MS: u64 = 100;

/// Run the bounded interception/robots decision under the non-pacing settle
/// budget, then await any per-origin pacing without that wall-clock budget.
async fn decide_request_with_budget(
    policy: &(dyn BrowserRequestPolicy + '_),
    request: BrowserRequest,
    non_pacing_budget: Duration,
) -> Result<InterceptDecision, BrowserRenderError> {
    if non_pacing_budget.is_zero() {
        return Err(BrowserRenderError::Timeout(
            "render non-pacing settle budget exceeded while waiting for request policy".to_owned(),
        ));
    }
    let quick = match tokio::time::timeout(non_pacing_budget, policy.quick_decision(request)).await
    {
        Ok(decision) => decision,
        Err(_) => {
            return Err(BrowserRenderError::Timeout(
                "render non-pacing settle budget exceeded while waiting for request policy"
                    .to_owned(),
            ));
        }
    };
    match quick {
        RequestPolicyDecision::Decided(decision) => Ok(decision),
        RequestPolicyDecision::Pace(plan) => Ok(policy.await_pacing(plan).await),
    }
}

/// OS advisory exclusive lock held for the browser session's lifetime so two
/// MultiCrawler processes cannot launch browsers on the same persistent profile.
#[derive(Debug)]
struct ProfileFileLock {
    file: std::fs::File,
}

impl ProfileFileLock {
    const FILE_NAME: &'static str = ".multicrawler-profile.lock";

    fn try_acquire(profile_dir: &Path) -> Result<Self, BrowserRenderError> {
        let path = profile_dir.join(Self::FILE_NAME);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|error| {
                BrowserRenderError::LaunchFailed(format!(
                    "failed to open browser profile lock file {}: {error}",
                    path.display()
                ))
            })?;
        file.try_lock_exclusive().map_err(|error| {
            BrowserRenderError::LaunchFailed(format!(
                "browser profile {} is already in use by another MultiCrawler process or could not be locked ({error}); close the other browser window and retry",
                profile_dir.display()
            ))
        })?;
        Ok(Self { file })
    }
}

impl Drop for ProfileFileLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.file);
    }
}

struct BrowserSession {
    browser: Browser,
    handler_task: JoinHandle<()>,
    _profile_guard: OwnedMutexGuard<()>,
    _profile_file_lock: ProfileFileLock,
    visible: bool,
    _verification_page: Option<Page>,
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
    cancel_flag: Mutex<Option<Arc<AtomicBool>>>,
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
            cancel_flag: Mutex::new(None),
        }
    }

    fn cancel_flag(&self) -> Option<Arc<AtomicBool>> {
        self.cancel_flag
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    async fn lock_session_cancellable(
        &self,
    ) -> Result<tokio::sync::MutexGuard<'_, Option<BrowserSession>>, BrowserRenderError> {
        let cancel = self.cancel_flag();
        let mut acquire = Box::pin(self.session.lock());
        loop {
            if cancel
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::SeqCst))
            {
                return Err(BrowserRenderError::Failed(
                    "browser operation cancelled while waiting for the browser session".to_owned(),
                ));
            }
            tokio::select! {
                guard = &mut acquire => return Ok(guard),
                () = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
    }

    async fn lock_profile_cancellable(&self) -> Result<OwnedMutexGuard<()>, BrowserRenderError> {
        let cancel = self.cancel_flag();
        let mut acquire = Box::pin(self.profile_lock.clone().lock_owned());
        loop {
            if cancel
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::SeqCst))
            {
                return Err(BrowserRenderError::Failed(
                    "browser operation cancelled while waiting for the profile lock".to_owned(),
                ));
            }
            tokio::select! {
                guard = &mut acquire => return Ok(guard),
                () = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
    }

    async fn launch_session(
        &self,
        profile_guard: OwnedMutexGuard<()>,
        visible: bool,
        url: Option<&Url>,
    ) -> Result<BrowserSession, BrowserRenderError> {
        std::fs::create_dir_all(&self.profile_dir).map_err(|error| {
            BrowserRenderError::LaunchFailed(format!(
                "failed to create browser profile directory {}: {error}",
                self.profile_dir.display()
            ))
        })?;
        let profile_file_lock = ProfileFileLock::try_acquire(&self.profile_dir)?;
        prepare_profile_preferences(&self.profile_dir).map_err(BrowserRenderError::LaunchFailed)?;
        let mut builder = BrowserConfig::builder()
            .chrome_executable(&self.installation.executable)
            .user_data_dir(&self.profile_dir)
            .disable_cache()
            .launch_timeout(LAUNCH_TIMEOUT)
            .request_timeout(COMMAND_TIMEOUT)
            .arg("block-new-web-contents")
            .arg("disable-save-password-bubble")
            // chromiumoxide's default args include `--disable-features=TranslateUI`;
            // its ArgsBuilder merges duplicate keys, so these values append without
            // dropping TranslateUI.
            .arg((
                "disable-features",
                "PasswordManagerOnboarding,AutofillServerCommunication",
            ))
            .arg("no-first-run");
        if visible {
            builder = builder.with_head();
        } else {
            builder = builder.new_headless_mode().enable_request_intercept();
        }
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
        let verification_page = if visible {
            let Some(url) = url else {
                return Err(BrowserRenderError::LaunchFailed(
                    "verification browser requires a URL".to_owned(),
                ));
            };
            let page =
                tokio::time::timeout(Duration::from_secs(15), browser.new_page(url.to_string()))
                    .await
                    .map_err(|_| {
                        BrowserRenderError::LaunchFailed(
                            "timed out opening verification browser page".to_owned(),
                        )
                    })?
                    .map_err(|error| {
                        BrowserRenderError::LaunchFailed(format!(
                            "failed to open verification browser page: {error}"
                        ))
                    })?;
            Some(page)
        } else {
            None
        };
        Ok(BrowserSession {
            browser,
            handler_task,
            _profile_guard: profile_guard,
            _profile_file_lock: profile_file_lock,
            visible,
            _verification_page: verification_page,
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
        let _ = tokio::time::timeout(
            COMMAND_TIMEOUT,
            page.execute(NetworkEnableParams::default()),
        )
        .await;
        let network_responses = match command(
            "registering response listener",
            COMMAND_TIMEOUT,
            page.event_listener::<EventResponseReceived>(),
        )
        .await
        {
            Ok(stream) => stream,
            Err(error) => {
                let _ = tokio::time::timeout(Duration::from_secs(2), page.close()).await;
                return Err(error);
            }
        };
        tokio::pin!(network_responses);
        let mut response_stream_closed = false;
        let mut top_status: Option<u16> = None;
        let mut top_mitigation: Option<String> = None;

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
                    let extension = Duration::from_millis(policy.settle_extension_ms());
                    let non_pacing_elapsed = started.elapsed().saturating_sub(extension);
                    let remaining_budget = hard_cap.saturating_sub(non_pacing_elapsed);
                    let decision = match decide_request_with_budget(
                        policy.as_ref(),
                        browser_request,
                        remaining_budget,
                    )
                    .await
                    {
                        Ok(decision) => decision,
                        Err(error) => {
                            terminal_error = Some(error);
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
                response = network_responses.next(), if !response_stream_closed => {
                    let Some(event) = response else {
                        response_stream_closed = true;
                        continue;
                    };
                    let is_main_document = event.r#type == ResourceType::Document
                        && main_frame_id
                            .as_ref()
                            .is_none_or(|main| event.frame_id.as_ref() == Some(main));
                    if is_main_document {
                        let status = event.response.status;
                        if (100..=999).contains(&status) {
                            top_status = Some(status as u16);
                        }
                        if let Some(header) = mitigation_header_from_cdp(&event.response.headers) {
                            top_mitigation = Some(header);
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
                            http_status: top_status,
                            mitigation_header: top_mitigation.clone(),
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
                    if effective_elapsed >= hard_cap {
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
            http_status: top_status,
            mitigation_header: top_mitigation,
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
            let mut guard = self.lock_session_cancellable().await?;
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
                let profile_guard = self.lock_profile_cancellable().await?;
                *guard = Some(self.launch_session(profile_guard, false, None).await?);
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

    fn set_cancellation_flag(&self, flag: Arc<AtomicBool>) {
        *self
            .cancel_flag
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(flag);
    }

    fn shutdown<'a>(&'a self) -> BoxFuture<'a, Result<(), BrowserRenderError>> {
        Box::pin(async move {
            let mut guard = self.session.lock().await;
            if let Some(session) = guard.take() {
                return close_browser_session(session).await;
            }
            Ok(())
        })
    }

    fn launch_verification_browser<'a>(
        &'a self,
        request: VerificationBrowserRequest,
    ) -> BoxFuture<'a, Result<(), BrowserRenderError>> {
        Box::pin(async move {
            let mut guard = self.lock_session_cancellable().await?;
            if let Some(existing) = guard.as_ref()
                && existing.visible
            {
                return Ok(());
            }
            if let Some(existing) = guard.take() {
                let _ = close_browser_session(existing).await;
            }
            let profile_guard = self.lock_profile_cancellable().await?;
            let session = self
                .launch_session(profile_guard, true, Some(&request.url))
                .await?;
            *guard = Some(session);
            Ok(())
        })
    }

    fn harvest_verification_session<'a>(
        &'a self,
    ) -> BoxFuture<'a, Result<SessionSnapshot, BrowserRenderError>> {
        Box::pin(async move {
            let guard = self.lock_session_cancellable().await?;
            let Some(session) = guard.as_ref() else {
                return Err(BrowserRenderError::Failed(
                    "no visible verification browser is open".to_owned(),
                ));
            };
            if !session.visible {
                return Err(BrowserRenderError::Failed(
                    "no visible verification browser is open".to_owned(),
                ));
            }
            harvest_browser(&session.browser, session._verification_page.as_ref()).await
        })
    }

    fn close_verification_browser<'a>(&'a self) -> BoxFuture<'a, Result<(), BrowserRenderError>> {
        Box::pin(async move {
            let mut guard = self.session.lock().await;
            let is_visible = guard.as_ref().is_some_and(|session| session.visible);
            if !is_visible {
                return Ok(());
            }
            let Some(session) = guard.take() else {
                return Ok(());
            };
            close_browser_session(session).await
        })
    }

    fn harvest_profile_session<'a>(
        &'a self,
        _request: ProfileHarvestRequest,
    ) -> BoxFuture<'a, Result<SessionSnapshot, BrowserRenderError>> {
        Box::pin(async move {
            let mut guard = self.lock_session_cancellable().await?;
            if let Some(existing) = guard.as_ref() {
                if existing.visible {
                    return Err(BrowserRenderError::Failed(
                        "visible verification browser is open; close it before harvesting"
                            .to_owned(),
                    ));
                }
                if existing.handler_task.is_finished() {
                    if let Some(dead) = guard.take() {
                        dead.handler_task.abort();
                    }
                    return Err(BrowserRenderError::Crashed(
                        "browser process exited before session harvest".to_owned(),
                    ));
                }
            }
            if guard.is_none() {
                let profile_guard = self.lock_profile_cancellable().await?;
                *guard = Some(self.launch_session(profile_guard, false, None).await?);
            }
            let session = guard.as_ref().expect("headless session launched");
            harvest_browser(&session.browser, None).await
        })
    }
}

async fn close_browser_session(mut session: BrowserSession) -> Result<(), BrowserRenderError> {
    let close_result = tokio::time::timeout(CLOSE_TIMEOUT, session.browser.close()).await;
    let close_ok = matches!(&close_result, Ok(Ok(_)));
    if close_ok {
        let _ = tokio::time::timeout(Duration::from_secs(3), session.browser.wait()).await;
    } else {
        let _ = tokio::time::timeout(Duration::from_secs(3), session.browser.kill()).await;
    }
    let _ = tokio::time::timeout(Duration::from_secs(3), &mut session.handler_task).await;
    session.handler_task.abort();
    // Dropping the session releases both the in-process guard and OS profile
    // file lock on every close outcome so a later launch can retry cleanly.
    drop(session);
    match close_result {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(error)) => Err(BrowserRenderError::Failed(format!(
            "browser close failed: {error}"
        ))),
        Err(_) => Err(BrowserRenderError::Timeout(
            "browser close timed out".to_owned(),
        )),
    }
}

fn mitigation_header_from_cdp(headers: &CdpHeaders) -> Option<String> {
    let object = headers.inner().as_object()?;
    for (name, value) in object {
        let lower = name.to_ascii_lowercase();
        let texts = |value: &serde_json::Value| -> Option<String> {
            value
                .as_str()
                .map(str::to_owned)
                .or_else(|| value.as_array()?.first()?.as_str().map(str::to_owned))
        };
        match lower.as_str() {
            "cf-mitigated" => {
                let text = texts(value).unwrap_or_default().to_ascii_lowercase();
                if text.contains("challenge") || text.contains("block") {
                    return Some("cf-mitigated".to_owned());
                }
            }
            "cf-challenge" | "x-challenge" | "cf-chl-bypass" | "x-cf-challenge" => {
                return Some(name.clone());
            }
            _ => {}
        }
    }
    None
}

async fn harvest_browser(
    browser: &Browser,
    existing_page: Option<&Page>,
) -> Result<SessionSnapshot, BrowserRenderError> {
    let cookies_response = command(
        "reading browser cookies",
        COMMAND_TIMEOUT,
        browser.execute(StorageGetCookiesParams::default()),
    )
    .await?;
    let cookies: Vec<BrowserCookie> = cookies_response
        .result
        .cookies
        .into_iter()
        .map(map_cdp_cookie)
        .collect();
    let version = command(
        "reading browser version",
        COMMAND_TIMEOUT,
        browser.version(),
    )
    .await?;
    let user_agent = Some(version.user_agent.trim().to_owned()).filter(|value| !value.is_empty());
    let client_hints = read_low_entropy_client_hints(browser, existing_page).await;
    Ok(SessionSnapshot {
        cookies,
        user_agent,
        client_hints,
    })
}

async fn read_low_entropy_client_hints(
    browser: &Browser,
    existing_page: Option<&Page>,
) -> Vec<(String, String)> {
    let script = "JSON.stringify({brands: (navigator.userAgentData && navigator.userAgentData.brands) || null, mobile: (navigator.userAgentData ? navigator.userAgentData.mobile : null), platform: (navigator.userAgentData ? navigator.userAgentData.platform : null)})";
    let evaluation = if let Some(page) = existing_page {
        tokio::time::timeout(Duration::from_secs(3), page.evaluate(script))
            .await
            .ok()
            .and_then(|result| result.ok())
            .and_then(|value| value.into_value::<String>().ok())
    } else if let Ok(Ok(page)) =
        tokio::time::timeout(Duration::from_secs(5), browser.new_page("about:blank")).await
    {
        let value = tokio::time::timeout(Duration::from_secs(3), page.evaluate(script))
            .await
            .ok()
            .and_then(|result| result.ok())
            .and_then(|evaluation| evaluation.into_value::<String>().ok());
        let _ = tokio::time::timeout(Duration::from_secs(2), page.close()).await;
        value
    } else {
        None
    };
    let Some(json) = evaluation else {
        return Vec::new();
    };
    client_hint_headers_from_json(&json)
}

fn client_hint_headers_from_json(json: &str) -> Vec<(String, String)> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let mut headers = Vec::new();
    if let Some(brands) = value.get("brands").and_then(|brands| brands.as_array()) {
        let parts: Vec<String> = brands
            .iter()
            .filter_map(|brand| {
                let name = brand.get("brand")?.as_str()?;
                let version = brand.get("version")?.as_str()?;
                Some(format!("\"{name}\";v=\"{version}\""))
            })
            .collect();
        if !parts.is_empty() {
            headers.push(("sec-ch-ua".to_owned(), parts.join(", ")));
        }
    }
    if let Some(mobile) = value.get("mobile").and_then(|mobile| mobile.as_bool()) {
        headers.push((
            "sec-ch-ua-mobile".to_owned(),
            if mobile {
                "?1".to_owned()
            } else {
                "?0".to_owned()
            },
        ));
    }
    if let Some(platform) = value.get("platform").and_then(|platform| platform.as_str())
        && !platform.is_empty()
    {
        headers.push(("sec-ch-ua-platform".to_owned(), format!("\"{platform}\"")));
    }
    headers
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

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use url::Url;

    use super::{BrowserRenderError, decide_request_with_budget};
    use crate::browser::{
        BoxFuture, BrowserRequest, BrowserRequestPolicy, BrowserResourceType, InterceptDecision,
        RequestPacingPlan, RequestPolicyDecision,
    };

    struct BudgetProbePolicy {
        quick_wait: Duration,
        pacing_wait: Option<Duration>,
    }

    impl BrowserRequestPolicy for BudgetProbePolicy {
        fn decide<'a>(&'a self, _request: BrowserRequest) -> BoxFuture<'a, InterceptDecision> {
            Box::pin(async { InterceptDecision::Allow })
        }

        fn quick_decision<'a>(
            &'a self,
            request: BrowserRequest,
        ) -> BoxFuture<'a, RequestPolicyDecision> {
            let quick_wait = self.quick_wait;
            let pacing_wait = self.pacing_wait;
            Box::pin(async move {
                if !quick_wait.is_zero() {
                    tokio::time::sleep(quick_wait).await;
                }
                match pacing_wait {
                    Some(delay) => RequestPolicyDecision::Pace(RequestPacingPlan {
                        url: request.url,
                        host: "example.test".to_owned(),
                        origin: "http://example.test".to_owned(),
                        delay,
                        is_navigation: false,
                        is_redirect: false,
                    }),
                    None => RequestPolicyDecision::Decided(InterceptDecision::Allow),
                }
            })
        }

        fn await_pacing<'a>(&'a self, plan: RequestPacingPlan) -> BoxFuture<'a, InterceptDecision> {
            Box::pin(async move {
                tokio::time::sleep(plan.delay).await;
                InterceptDecision::Allow
            })
        }
    }

    fn request() -> BrowserRequest {
        BrowserRequest {
            url: Url::parse("http://example.test/asset.png").expect("url"),
            is_navigation: false,
            is_redirect: false,
            method: "GET".to_owned(),
            resource_type: BrowserResourceType::Image,
        }
    }

    #[tokio::test]
    async fn pacing_wait_longer_than_non_pacing_budget_still_completes() {
        let policy = BudgetProbePolicy {
            quick_wait: Duration::ZERO,
            pacing_wait: Some(Duration::from_millis(180)),
        };
        let started = Instant::now();
        let decision = decide_request_with_budget(&policy, request(), Duration::from_millis(40))
            .await
            .expect("pacing wait must not be killed by non-pacing budget");
        assert_eq!(decision, InterceptDecision::Allow);
        assert!(
            started.elapsed() >= Duration::from_millis(140),
            "pacing wait must be honored in full, elapsed {:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn quick_policy_decision_remains_bounded_by_non_pacing_budget() {
        let policy = BudgetProbePolicy {
            quick_wait: Duration::from_millis(500),
            pacing_wait: None,
        };
        let started = Instant::now();
        let error = decide_request_with_budget(&policy, request(), Duration::from_millis(30))
            .await
            .expect_err("quick policy decision should time out");
        assert!(matches!(error, BrowserRenderError::Timeout(_)));
        assert!(
            started.elapsed() < Duration::from_millis(300),
            "quick decision timeout should be prompt, elapsed {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn profile_file_lock_contends_and_releases() {
        let dir =
            std::env::temp_dir().join(format!("mc-profile-file-lock-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("temp profile dir");
        let first = super::ProfileFileLock::try_acquire(&dir).expect("first lock");
        let error = match super::ProfileFileLock::try_acquire(&dir) {
            Ok(_) => panic!("second same-process lock must fail while first is held"),
            Err(error) => error,
        };
        assert!(
            error.message().contains("already in use"),
            "actionable contention message: {}",
            error.message()
        );
        drop(first);
        let second = super::ProfileFileLock::try_acquire(&dir).expect("lock released on drop");
        drop(second);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn profile_lock_wait_is_cancellation_aware() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        use super::{ChromiumGateway, InstalledBrowser};
        use crate::browser::session::ProfileHarvestRequest;
        use crate::browser::{BrowserGateway, BrowserKind};

        let dir =
            std::env::temp_dir().join(format!("mc-profile-cancel-wait-{}", uuid::Uuid::now_v7()));
        let profile_dir = dir.join("profile");
        let gateway = ChromiumGateway::new(
            InstalledBrowser {
                kind: BrowserKind::Chrome,
                executable: std::path::PathBuf::from("missing-chrome.exe"),
                version: "0".to_owned(),
            },
            profile_dir.clone(),
        );
        let flag = Arc::new(AtomicBool::new(false));
        gateway.set_cancellation_flag(Arc::clone(&flag));
        let held_guard = Arc::clone(&gateway.profile_lock).lock_owned().await;
        let setter = Arc::clone(&flag);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            setter.store(true, Ordering::SeqCst);
        });
        let started = Instant::now();
        let error = tokio::time::timeout(
            Duration::from_secs(2),
            gateway.harvest_profile_session(ProfileHarvestRequest {
                profile_dir: profile_dir.clone(),
            }),
        )
        .await
        .expect("profile lock wait must be bounded by cancellation")
        .expect_err("cancelled profile lock wait fails");
        assert!(
            error.message().contains("cancelled"),
            "unexpected cancellation error: {}",
            error.message()
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "cancellation wait took too long: {:?}",
            started.elapsed()
        );
        drop(held_guard);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
