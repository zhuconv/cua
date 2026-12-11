// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! Windows a person is watching, so an agent cursor working there stays in
//! sight between actions.
//!
//! An agent cursor fades after `motion.idle_hide_ms` without activity, which
//! suits a person who isn't looking. A person who brought the agent's window
//! forward to watch it wants the opposite: an agent that thinks for a minute
//! between two clicks should leave its cursor where it was, as a person's
//! pointer stays where they left it. While a window is watched, every agent
//! cursor pinned above it keeps its idle clock at zero, and a cursor that had
//! already faded comes back; the fade resumes once the watch ends.
//!
//! A watch is a lease: [`hold`] keeps a window watched for a while and the
//! watcher renews it while it watches, so a watcher that goes away without a
//! word lets the cursors fade on their own. Nothing here moves a cursor,
//! shows a session's cursor that is turned off, or keeps an ended session's.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The longest one [`hold`] keeps a window watched.
pub const MAX_LEASE: Duration = Duration::from_secs(30);

static WATCHED: Mutex<Option<HashMap<u64, Instant>>> = Mutex::new(None);

/// How the platform's render loop learns that a watch started, was renewed or
/// ended. The loop parks once no cursor moves or fades, and a lease alone
/// sends it nothing: a cursor that faded before the person began watching
/// would stay hidden until the agent's next action, and one above a window
/// the watch just raised would stay under it.
static WAKER: OnceLock<fn()> = OnceLock::new();
/// Whether any lease may still run: a cheap check for the render loop,
/// which asks for every cursor on every frame.
static ANY: AtomicBool = AtomicBool::new(false);

/// Keep `window_id` watched for `lease` (at most [`MAX_LEASE`]); a zero lease
/// ends its watch. Returns whether the window is watched now.
pub fn hold(window_id: u64, lease: Duration) -> bool {
    let watched = hold_at(window_id, lease, Instant::now());
    if let Some(wake) = WAKER.get() {
        wake();
    }
    watched
}

/// Sets how [`hold`] wakes the platform's render loop (once, when the
/// overlay starts): it should bring the overlay above its pinned window and
/// tick, so a watched cursor shows at once.
pub fn set_waker(wake: fn()) {
    let _ = WAKER.set(wake);
}

/// Ends the watch of `window_id`.
pub fn release(window_id: u64) {
    hold(window_id, Duration::ZERO);
}

/// Whether a person is watching `window_id`.
pub fn is_watched(window_id: u64) -> bool {
    ANY.load(Ordering::Acquire) && is_watched_at(window_id, Instant::now())
}

fn hold_at(window_id: u64, lease: Duration, now: Instant) -> bool {
    let mut guard = WATCHED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let leases = guard.get_or_insert_with(HashMap::new);
    leases.retain(|_, until| *until > now);
    let watched = !lease.is_zero();
    if watched {
        leases.insert(window_id, now + lease.min(MAX_LEASE));
    } else {
        leases.remove(&window_id);
    }
    ANY.store(!leases.is_empty(), Ordering::Release);
    watched
}

fn is_watched_at(window_id: u64, now: Instant) -> bool {
    let guard = WATCHED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    guard
        .as_ref()
        .and_then(|leases| leases.get(&window_id))
        .is_some_and(|until| *until > now)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Window ids far from the ones other tests in this process use.
    const W: u64 = 9_100_001;

    #[test]
    fn a_watch_lasts_its_lease_and_ends_on_release() {
        let now = Instant::now();
        assert!(!is_watched_at(W, now));
        assert!(hold_at(W, Duration::from_secs(3), now));
        assert!(is_watched_at(W, now + Duration::from_secs(2)));
        assert!(!is_watched_at(W, now + Duration::from_secs(4)));
        assert!(!is_watched_at(W + 1, now));
        assert!(!hold_at(W, Duration::ZERO, now));
        assert!(!is_watched_at(W, now));
    }

    #[test]
    fn every_hold_wakes_the_render_loop() {
        use std::sync::atomic::AtomicUsize;
        static WAKES: AtomicUsize = AtomicUsize::new(0);
        fn count() {
            WAKES.fetch_add(1, Ordering::SeqCst);
        }
        if WAKER.set(count).is_err() {
            return; // another test in this process set its own waker first
        }
        let before = WAKES.load(Ordering::SeqCst);
        hold(W + 4, Duration::from_secs(3));
        hold(W + 4, Duration::from_secs(3));
        release(W + 4);
        assert_eq!(WAKES.load(Ordering::SeqCst) - before, 3, "a start, a renewal and an end each wake it");
    }

    #[test]
    fn a_lease_is_capped() {
        let now = Instant::now();
        hold_at(W + 2, Duration::from_secs(3_600), now);
        assert!(is_watched_at(W + 2, now + MAX_LEASE - Duration::from_secs(1)));
        assert!(!is_watched_at(W + 2, now + MAX_LEASE + Duration::from_secs(1)));
        hold_at(W + 2, Duration::ZERO, now);
    }
}
