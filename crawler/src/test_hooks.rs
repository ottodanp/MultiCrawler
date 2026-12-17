//! Hidden deterministic test hooks for crash and storage-failure recovery tests.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::error::CrawlError;

/// Action returned by a test hook at a named execution point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TestHookAction {
    /// Continue normal execution.
    Continue,
    /// Panic the current supervisor task to simulate a process crash.
    Crash,
    /// Return a typed storage error from the current operation.
    FailStorage(String),
}

/// Callback invoked at named crawl-engine execution points.
///
/// The first argument is the hook point name (`claim`, `artifact_write`,
/// `commit`, `export`, and their more specific variants). The second is the
/// run directory string so parallel tests can scope hooks to their own run.
pub type TestHook = Arc<dyn Fn(&str, &str) -> TestHookAction + Send + Sync>;

static NEXT_HOOK_ID: AtomicU64 = AtomicU64::new(1);
static TEST_HOOKS: OnceLock<Mutex<Vec<(u64, TestHook)>>> = OnceLock::new();

fn registry() -> &'static Mutex<Vec<(u64, TestHook)>> {
    TEST_HOOKS.get_or_init(|| Mutex::new(Vec::new()))
}

/// RAII guard removing one installed hook on drop, including panics.
#[doc(hidden)]
#[derive(Debug)]
pub struct TestHookGuard {
    id: u64,
}

impl Drop for TestHookGuard {
    fn drop(&mut self) {
        if let Ok(mut hooks) = registry().lock() {
            hooks.retain(|(id, _)| *id != self.id);
        }
    }
}

/// Install a hidden test point hook and return a reset guard.
#[doc(hidden)]
#[must_use]
pub fn install_test_hook(hook: TestHook) -> TestHookGuard {
    let id = NEXT_HOOK_ID.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut hooks) = registry().lock() {
        hooks.push((id, hook));
    }
    TestHookGuard { id }
}

/// Clear every installed test point hook.
#[doc(hidden)]
pub fn clear_test_hook() {
    if let Ok(mut hooks) = registry().lock() {
        hooks.clear();
    }
}

pub(crate) fn point(name: &str, context: &str) -> Result<(), CrawlError> {
    let hooks: Vec<TestHook> = registry()
        .lock()
        .map(|hooks| hooks.iter().map(|(_, hook)| Arc::clone(hook)).collect())
        .unwrap_or_default();
    for hook in hooks {
        match hook(name, context) {
            TestHookAction::Continue => {}
            TestHookAction::Crash => panic!("simulated crawler crash at hook point {name}"),
            TestHookAction::FailStorage(message) => {
                return Err(CrawlError::Storage {
                    path: None,
                    message: format!("injected storage failure at {name}: {message}"),
                });
            }
        }
    }
    Ok(())
}
