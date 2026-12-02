//! What the runtime is doing right now, for automatic updates: tool calls in
//! flight, commands still running, and when the last of either ended.
//!
//! An automatic update may stop clodex only through [`Activity::close_if_idle`],
//! which checks and closes under one lock: a tool call either started before
//! (so clodex is busy and stays up) or arrives after (and is told clodex is
//! restarting, instead of being cut off half way).

use std::sync::Mutex;

use serde::Serialize;

use crate::duration::now_ms;

#[derive(Debug)]
struct Inner {
    inflight: usize,
    last_activity_ms: i64,
    closed: bool,
}

#[derive(Debug)]
pub struct Activity {
    inner: Mutex<Inner>,
}

/// A point-in-time view of the runtime's activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ActivitySnapshot {
    /// Tool calls being answered right now.
    pub inflight_calls: usize,
    /// Commands still running (foreground or background).
    pub running_commands: usize,
    /// When the last tool call or command ended (or the runtime started).
    pub last_activity_ms: i64,
}

impl ActivitySnapshot {
    pub fn busy(&self) -> bool {
        self.inflight_calls > 0 || self.running_commands > 0
    }

    /// How long nothing has run, or zero while something is running.
    pub fn idle_ms(&self, now: i64) -> i64 {
        if self.busy() {
            0
        } else {
            (now - self.last_activity_ms).max(0)
        }
    }

    /// Idle for at least `min_idle_ms`, with nothing running.
    pub fn idle_for(&self, now: i64, min_idle_ms: i64) -> bool {
        !self.busy() && now >= self.last_activity_ms && self.idle_ms(now) >= min_idle_ms
    }

    /// Why this is not idle enough, for logs and `clodex status`.
    pub fn busy_reason(&self, now: i64, min_idle_ms: i64) -> Option<String> {
        if self.inflight_calls > 0 {
            return Some(format!("{} tool call(s) in progress", self.inflight_calls));
        }
        if self.running_commands > 0 {
            return Some(format!(
                "{} command(s) still running",
                self.running_commands
            ));
        }
        let idle = self.idle_ms(now);
        (idle < min_idle_ms).then(|| {
            format!(
                "last activity {}s ago (needs {}s idle)",
                idle / 1000,
                min_idle_ms / 1000
            )
        })
    }
}

/// Held while a tool call runs; dropping it records the call's end.
pub struct CallGuard<'a> {
    activity: &'a Activity,
}

impl Drop for CallGuard<'_> {
    fn drop(&mut self) {
        let mut inner = self.activity.lock();
        inner.inflight = inner.inflight.saturating_sub(1);
        inner.last_activity_ms = inner.last_activity_ms.max(now_ms());
    }
}

impl Default for Activity {
    fn default() -> Self {
        Self::new(now_ms())
    }
}

impl Activity {
    pub fn new(started_at_ms: i64) -> Self {
        Self {
            inner: Mutex::new(Inner {
                inflight: 0,
                last_activity_ms: started_at_ms,
                closed: false,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Register a tool call. `None` once clodex is closing for an update.
    pub fn begin_call(&self) -> Option<CallGuard<'_>> {
        let mut inner = self.lock();
        if inner.closed {
            return None;
        }
        inner.inflight += 1;
        inner.last_activity_ms = inner.last_activity_ms.max(now_ms());
        Some(CallGuard { activity: self })
    }

    /// Record activity that is not a tool call (a command ending).
    pub fn touch(&self, at_ms: i64) {
        let mut inner = self.lock();
        inner.last_activity_ms = inner.last_activity_ms.max(at_ms);
    }

    pub fn snapshot(&self, running_commands: usize) -> ActivitySnapshot {
        let inner = self.lock();
        ActivitySnapshot {
            inflight_calls: inner.inflight,
            running_commands,
            last_activity_ms: inner.last_activity_ms,
        }
    }

    pub fn is_closed(&self) -> bool {
        self.lock().closed
    }

    /// Close for an update if, and only if, clodex has been idle for
    /// `min_idle_ms` with nothing running. `running_commands` is read inside
    /// the lock, so a call cannot slip in between the check and the close.
    pub fn close_if_idle(
        &self,
        now: i64,
        min_idle_ms: i64,
        running_commands: impl FnOnce() -> usize,
    ) -> Result<(), String> {
        let mut inner = self.lock();
        let snapshot = ActivitySnapshot {
            inflight_calls: inner.inflight,
            running_commands: running_commands(),
            last_activity_ms: inner.last_activity_ms,
        };
        if let Some(reason) = snapshot.busy_reason(now, min_idle_ms) {
            return Err(reason);
        }
        inner.closed = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i64 = 60_000;

    #[test]
    fn idle_needs_the_whole_window_with_nothing_running() {
        let activity = Activity::new(1_000);
        let at = |ms| activity.snapshot(0).idle_for(ms, 10 * MIN);
        assert!(!at(1_000 + 10 * MIN - 1));
        assert!(at(1_000 + 10 * MIN));
        // A running command blocks however long ago the last call was.
        assert!(!activity.snapshot(1).idle_for(1_000 + 60 * MIN, 10 * MIN));
        // Activity restarts the window.
        activity.touch(1_000 + 9 * MIN);
        assert!(!at(1_000 + 10 * MIN));
        assert!(at(1_000 + 19 * MIN));
        // The clock moving backwards never counts as idle time.
        assert!(!at(0));
    }

    #[test]
    fn a_call_in_flight_blocks_closing_and_closing_refuses_new_calls() {
        let activity = Activity::new(0);
        let far = 100 * MIN;
        let call = activity.begin_call().unwrap();
        let err = activity.close_if_idle(far, 10 * MIN, || 0).unwrap_err();
        assert!(err.contains("tool call"), "{err}");
        drop(call);
        // The call just ended: the idle window starts again from now.
        assert!(activity.close_if_idle(far, 10 * MIN, || 0).is_err());
        let later = now_ms() + 10 * MIN;
        let err = activity.close_if_idle(later, 10 * MIN, || 2).unwrap_err();
        assert!(err.contains("2 command"), "{err}");
        assert!(!activity.is_closed());
        activity.close_if_idle(later, 10 * MIN, || 0).unwrap();
        assert!(activity.is_closed());
        assert!(activity.begin_call().is_none());
    }

    #[test]
    fn busy_reason_explains_the_wait() {
        let s = ActivitySnapshot {
            inflight_calls: 0,
            running_commands: 0,
            last_activity_ms: 0,
        };
        assert_eq!(s.busy_reason(10 * MIN, 10 * MIN), None);
        assert!(
            s.busy_reason(MIN, 10 * MIN)
                .unwrap()
                .contains("needs 600s idle")
        );
    }
}
