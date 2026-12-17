//! App-wide adjustable request concurrency gate.

use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::watch;

#[derive(Debug)]
struct GateState {
    limit: usize,
    in_flight: usize,
}

#[derive(Debug)]
struct GateInner {
    state: Mutex<GateState>,
    changed: watch::Sender<u64>,
}

/// App-wide adjustable request gate shared by every active run.
///
/// The gate admits up to `limit` concurrent acquisitions. Lowering the limit
/// affects new acquisitions as in-flight permits release; raising the limit
/// admits waiting work immediately.
#[derive(Debug)]
pub struct RequestGate {
    inner: GateInner,
}

/// A permit held for the lifetime of one HTTP request or browser render.
///
/// Dropping the permit releases its slot and wakes waiting acquisitions.
#[derive(Debug)]
pub struct RequestPermit<'a> {
    gate: &'a RequestGate,
}

impl RequestGate {
    /// Create a shared gate with the given concurrency limit.
    #[must_use]
    pub fn new(limit: usize) -> Arc<Self> {
        let (changed, _receiver) = watch::channel(0_u64);
        Arc::new(Self {
            inner: GateInner {
                state: Mutex::new(GateState {
                    limit,
                    in_flight: 0,
                }),
                changed,
            },
        })
    }

    /// Update the concurrency limit.
    ///
    /// Lowering the limit takes effect as in-flight permits are released.
    /// Raising the limit wakes waiting acquisitions immediately.
    pub fn set_limit(&self, limit: usize) {
        let mut state = self.lock_state();
        state.limit = limit;
        drop(state);
        self.notify_waiters();
    }

    /// Wait for a permit and return it. The permit releases on drop.
    pub async fn acquire(&self) -> RequestPermit<'_> {
        let mut changed = self.inner.changed.subscribe();
        loop {
            {
                let mut state = self.lock_state();
                if state.in_flight < state.limit {
                    state.in_flight += 1;
                    return RequestPermit { gate: self };
                }
            }
            // The receiver was subscribed before checking state, so any change
            // that frees a slot or raises the limit is observed here.
            if changed.changed().await.is_err() {
                // The sender lives inside `self`, so this cannot happen while
                // the borrowed gate is alive. Yield once to avoid a hot loop in
                // the impossible case.
                tokio::task::yield_now().await;
            }
        }
    }

    fn release(&self) {
        let mut state = self.lock_state();
        state.in_flight = state.in_flight.saturating_sub(1);
        drop(state);
        self.notify_waiters();
    }

    fn notify_waiters(&self) {
        let current = *self.inner.changed.borrow();
        self.inner.changed.send_replace(current.wrapping_add(1));
    }

    fn lock_state(&self) -> MutexGuard<'_, GateState> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Drop for RequestPermit<'_> {
    fn drop(&mut self) {
        self.gate.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<RequestGate>();
        assert_send_sync::<RequestPermit<'_>>();
    }
}
