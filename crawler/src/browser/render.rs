//! Run-scoped browser request interception policy shared by real and fake
//! gateways: scope, exclusion, URL patterns, robots, and per-origin pacing.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use url::Url;

use crate::api::{LinkKind, LinkRow};
use crate::events::LogLevel;
use crate::frontier::FrontierPolicy;
use crate::robots::{RobotsLoader, origin_key};
use crate::run::{EventEmitter, OriginPacer, RunControl, emit_log};
use crate::store::Store;
use crate::url_scope::{ScopeInfo, is_in_scope, scope_host_key};

use super::{
    BlockReason, BoxFuture, BrowserRequest, BrowserRequestPolicy, InterceptDecision,
    RequestPacingPlan, RequestPolicyDecision,
};

struct PolicyState {
    current_doc_url: Option<Url>,
    redirect_links: Vec<LinkRow>,
    blocked_count: u64,
}

pub(crate) struct RunRenderPolicy<'a> {
    store: &'a Store,
    emitter: &'a EventEmitter,
    control: &'a RunControl,
    pacer: &'a OriginPacer,
    robots: Option<&'a RobotsLoader>,
    scope_info: &'a ScopeInfo,
    filters: &'a FrontierPolicy,
    request_delay_ms: u64,
    claim_depth: u32,
    state: Mutex<PolicyState>,
    pacing_wait_ms: AtomicU64,
}

impl<'a> RunRenderPolicy<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        store: &'a Store,
        emitter: &'a EventEmitter,
        control: &'a RunControl,
        pacer: &'a OriginPacer,
        robots: Option<&'a RobotsLoader>,
        scope_info: &'a ScopeInfo,
        filters: &'a FrontierPolicy,
        request_delay_ms: u64,
        claim_depth: u32,
    ) -> Self {
        Self {
            store,
            emitter,
            control,
            pacer,
            robots,
            scope_info,
            filters,
            request_delay_ms,
            claim_depth,
            state: Mutex::new(PolicyState {
                current_doc_url: None,
                redirect_links: Vec::new(),
                blocked_count: 0,
            }),
            pacing_wait_ms: AtomicU64::new(0),
        }
    }

    pub(crate) fn take_redirect_links(&self) -> Vec<LinkRow> {
        self.state
            .lock()
            .map(|mut state| std::mem::take(&mut state.redirect_links))
            .unwrap_or_default()
    }

    pub(crate) fn blocked_count(&self) -> u64 {
        self.state
            .lock()
            .map(|state| state.blocked_count)
            .unwrap_or(0)
    }

    async fn decide_inner(&self, request: BrowserRequest) -> InterceptDecision {
        match self.quick_decision_inner(request).await {
            RequestPolicyDecision::Decided(decision) => decision,
            RequestPolicyDecision::Pace(plan) => self.await_pacing_inner(plan).await,
        }
    }

    async fn quick_decision_inner(&self, request: BrowserRequest) -> RequestPolicyDecision {
        if self.control.is_cancelled() {
            return RequestPolicyDecision::Decided(InterceptDecision::Block {
                reason: BlockReason::RunStopped,
            });
        }
        let url = request.url;
        let is_navigation = request.is_navigation;
        let is_redirect = request.is_redirect;
        if !matches!(url.scheme(), "http" | "https") {
            return RequestPolicyDecision::Decided(
                if matches!(url.scheme(), "data" | "blob" | "about") {
                    InterceptDecision::Allow
                } else {
                    InterceptDecision::Block {
                        reason: BlockReason::UnsupportedScheme,
                    }
                },
            );
        }
        let host = url.host_str().map(scope_host_key).unwrap_or_default();
        if self.control.is_host_excluded(&host)
            || self.store.is_host_excluded(&host).unwrap_or(false)
        {
            if is_navigation && is_redirect {
                self.record_redirect(&url, &host);
            }
            return RequestPolicyDecision::Decided(
                self.block_and_log(&url, BlockReason::ExcludedHost).await,
            );
        }
        if !is_in_scope(self.scope_info, &url) {
            if is_navigation && is_redirect {
                self.record_redirect(&url, &host);
            }
            return RequestPolicyDecision::Decided(
                self.block_and_log(&url, BlockReason::OutOfScope).await,
            );
        }
        let pattern_url = crate::url_scope::canonicalize_url(url.as_str())
            .map(|canonical| canonical.to_string())
            .unwrap_or_else(|_| url.to_string());
        if !self.filters.url_pattern_allows(&pattern_url) {
            return RequestPolicyDecision::Decided(
                self.block_and_log(&url, BlockReason::UrlPattern).await,
            );
        }
        let mut delay = Duration::from_millis(self.request_delay_ms);
        if let Some(robots) = self.robots {
            let mut receiver = self.control.subscribe();
            let rules_future =
                robots.rules_for_render_paced(&url, self.store, self.pacer, self.request_delay_ms);
            tokio::pin!(rules_future);
            let rules_result = loop {
                if self.control.is_cancelled() {
                    return RequestPolicyDecision::Decided(InterceptDecision::Block {
                        reason: BlockReason::RunStopped,
                    });
                }
                if self.control.is_host_excluded(&host)
                    || self.store.is_host_excluded(&host).unwrap_or(false)
                {
                    if is_navigation && is_redirect {
                        self.record_redirect(&url, &host);
                    }
                    return RequestPolicyDecision::Decided(
                        self.block_and_log(&url, BlockReason::ExcludedHost).await,
                    );
                }
                tokio::select! {
                    result = &mut rules_future => break result,
                    changed = receiver.changed() => {
                        if changed.is_err() {
                            break rules_future.await;
                        }
                    }
                }
            };
            let rules = match rules_result {
                Ok(rules) => rules,
                Err(_) => {
                    return RequestPolicyDecision::Decided(
                        self.block_and_log(&url, BlockReason::RobotsDisallowed)
                            .await,
                    );
                }
            };
            if self.control.is_cancelled() {
                return RequestPolicyDecision::Decided(InterceptDecision::Block {
                    reason: BlockReason::RunStopped,
                });
            }
            if !rules.is_allowed(&url) {
                return RequestPolicyDecision::Decided(
                    self.block_and_log(&url, BlockReason::RobotsDisallowed)
                        .await,
                );
            }
            if let Some(crawl_delay) = rules.crawl_delay() {
                delay = delay.max(crawl_delay);
            }
        }
        if self.control.is_cancelled() {
            return RequestPolicyDecision::Decided(InterceptDecision::Block {
                reason: BlockReason::RunStopped,
            });
        }
        if is_navigation && let Ok(mut state) = self.state.lock() {
            state.current_doc_url = Some(url.clone());
        }
        let origin = origin_key(&url);
        RequestPolicyDecision::Pace(RequestPacingPlan {
            url,
            host,
            origin,
            delay,
            is_navigation,
            is_redirect,
        })
    }

    async fn await_pacing_inner(&self, plan: RequestPacingPlan) -> InterceptDecision {
        if self.control.is_cancelled() {
            return InterceptDecision::Block {
                reason: BlockReason::RunStopped,
            };
        }
        if self.control.is_host_excluded(&plan.host)
            || self.store.is_host_excluded(&plan.host).unwrap_or(false)
        {
            if plan.is_navigation && plan.is_redirect {
                self.record_redirect(&plan.url, &plan.host);
            }
            return self
                .block_and_log(&plan.url, BlockReason::ExcludedHost)
                .await;
        }
        let remaining = self.pacer.remaining(&plan.origin, plan.delay);
        if !remaining.is_zero() {
            let wait_started = Instant::now();
            let ready = self.wait_with_control(remaining, &plan.host).await;
            self.record_pacing_wait(wait_started.elapsed());
            if !ready {
                return InterceptDecision::Block {
                    reason: BlockReason::RunStopped,
                };
            }
        }
        if self.control.is_cancelled() {
            return InterceptDecision::Block {
                reason: BlockReason::RunStopped,
            };
        }
        if self.control.is_host_excluded(&plan.host)
            || self.store.is_host_excluded(&plan.host).unwrap_or(false)
        {
            if plan.is_navigation && plan.is_redirect {
                self.record_redirect(&plan.url, &plan.host);
            }
            return self
                .block_and_log(&plan.url, BlockReason::ExcludedHost)
                .await;
        }
        self.pacer.mark(&plan.origin);
        InterceptDecision::Allow
    }

    fn record_pacing_wait(&self, elapsed: Duration) {
        let millis = elapsed.as_millis().min(u128::from(u64::MAX)) as u64;
        let _ = self
            .pacing_wait_ms
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                Some(current.saturating_add(millis))
            });
    }

    async fn wait_with_control(&self, duration: Duration, host: &str) -> bool {
        let mut receiver = self.control.subscribe();
        let sleep = tokio::time::sleep(duration);
        tokio::pin!(sleep);
        loop {
            if self.stop_requested(host) {
                return false;
            }
            tokio::select! {
                () = &mut sleep => {
                    return !self.stop_requested(host);
                }
                changed = receiver.changed() => {
                    if changed.is_err() {
                        return !self.stop_requested(host);
                    }
                }
            }
        }
    }

    fn stop_requested(&self, host: &str) -> bool {
        self.control.is_cancelled()
            || self.control.is_host_excluded(host)
            || self.store.is_host_excluded(host).unwrap_or(false)
    }

    async fn block_and_log(&self, url: &Url, reason: BlockReason) -> InterceptDecision {
        if let Ok(mut state) = self.state.lock() {
            state.blocked_count += 1;
        }
        let _ = emit_log(
            self.store,
            self.emitter,
            LogLevel::Warn,
            format!("Blocked browser request {url}: {}", reason.as_str()),
        )
        .await;
        InterceptDecision::Block { reason }
    }

    fn record_redirect(&self, target: &Url, target_host: &str) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let Some(source) = state.current_doc_url.clone() else {
            return;
        };
        let target_url = target.to_string();
        let source_url = source.to_string();
        if source_url == target_url {
            return;
        }
        if state
            .redirect_links
            .iter()
            .any(|row| row.source_url == source_url && row.target_url == target_url)
        {
            return;
        }
        let source_host = source.host_str().map(scope_host_key).unwrap_or_default();
        state.redirect_links.push(LinkRow {
            source_url,
            target_url,
            anchor_text: String::new(),
            kind: LinkKind::Redirect,
            source_host,
            target_host: target_host.to_owned(),
            source_depth: self.claim_depth,
            exclusion_reason: None,
        });
    }
}

impl BrowserRequestPolicy for RunRenderPolicy<'_> {
    fn decide<'a>(&'a self, request: BrowserRequest) -> BoxFuture<'a, InterceptDecision> {
        Box::pin(self.decide_inner(request))
    }

    fn quick_decision<'a>(
        &'a self,
        request: BrowserRequest,
    ) -> BoxFuture<'a, RequestPolicyDecision> {
        Box::pin(self.quick_decision_inner(request))
    }

    fn await_pacing<'a>(&'a self, plan: RequestPacingPlan) -> BoxFuture<'a, InterceptDecision> {
        Box::pin(self.await_pacing_inner(plan))
    }

    fn settle_extension_ms(&self) -> u64 {
        self.pacing_wait_ms.load(Ordering::Relaxed)
    }
}
