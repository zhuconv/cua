// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! Keep the windows an agent works in from being judged fully covered.
//!
//! macOS tells an app when none of its window can be seen, and several toolkits
//! stop drawing then: WebKit stops animation frames (a Tauri app such as
//! Anarlog freezes), Chrome stops painting the page. An agent working behind
//! the person's windows then reads a window that no longer changes.
//!
//! WindowServer's test is coarse: it treats the rounded corners of the windows
//! in front as see-through, so a window that fills its display's usable area is
//! never judged fully covered by the person's normal windows (measured
//! 2026-12-10: behind a full-size window, a window of the same size or inset by
//! up to 16 pt stayed visible; inset by 24 pt it was covered). When an MCP proxy
//! asks for it at `session_begin` (`DESKMATE_DRIVER_KEEP_VISIBLE=fill`), a read of
//! a window in that session enlarges the window to that area, unless it already
//! is. A read that couldn't (the window was hidden or on another Space, or its
//! app was in front) leaves it as it is, and a read [`RETRY_AFTER`] later tries
//! again: a window hidden at the first read used to stay small for the whole
//! session once its app brought it out (2026-12-14, Slack, which then stopped
//! drawing behind the person's windows). The
//! window goes back to its old frame when the viewer gives it back
//! ([`give_back`], at the end of the agent's turn) or when the proxy
//! disconnects ([`forget`]), unless the person moved or resized it in the
//! meantime. A session idling out gives nothing back: the person may be holding
//! the window after a takeover, and resizing it would void what they act on.
//!
//! A window can't be moved while its app keeps it hidden (an app may keep a
//! window it closed, as Anarlog does; the agent may have closed it). Its give-back
//! then waits: the window goes back once it shows again ([`retry_later`]), or to
//! the next session that reads it, whose turn's end puts it back.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

use crate::windows::{self, WindowBounds};

/// Points of slack when comparing frames; WindowServer rounds them.
const SLACK: f64 = 2.0;

/// What [`restore`] says when the window couldn't be moved.
const RESTORE_FAILED: &str = "restore failed";
/// How often a window whose give-back failed is looked at again.
const RETRY_EVERY: std::time::Duration = std::time::Duration::from_secs(2);
/// How long it may stay hidden before its give-back is dropped.
const RETRY_FOR: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// The value of `session_begin`'s `keep_visible` argument that turns this on.
pub const FILL: &str = "fill";

/// How long after a read that couldn't enlarge a window the next read tries.
const RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Default)]
struct State {
    /// Transport sessions whose MCP proxy asked for this.
    enabled: HashSet<String>,
    /// Per transport session, when its reads last tried to enlarge each window
    /// that isn't enlarged now.
    tried: HashMap<String, HashMap<u32, Instant>>,
    /// Windows enlarged for a session, by window id.
    lent: HashMap<u32, Lent>,
    /// Windows still enlarged because their give-back failed, by window id.
    pending: HashMap<u32, Pending>,
    /// The thread that tries the pending windows again is running.
    retrying: bool,
}

#[derive(Debug, Clone)]
struct Pending {
    lent: Lent,
    since: std::time::Instant,
}

#[derive(Debug, Clone)]
struct Lent {
    /// The proxy's session that enlarged the window.
    transport: String,
    pid: i32,
    original: WindowBounds,
    given: WindowBounds,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Turn this on for one transport session: its proxy asked at `session_begin`.
pub fn enable(transport: &str) {
    state()
        .get_or_insert_with(State::default)
        .enabled
        .insert(transport.to_owned());
}

/// Whether reads in `transport` enlarge the windows they look at.
pub fn is_enabled(transport: &str) -> bool {
    state()
        .as_ref()
        .is_some_and(|state| state.enabled.contains(transport))
}

/// The proxy behind `transport` disconnected: give back what it still holds and
/// forget it.
pub fn forget(transport: &str) {
    let lent = {
        let mut guard = state();
        let Some(state) = guard.as_mut() else {
            return;
        };
        state.enabled.remove(transport);
        state.tried.remove(transport);
        take_lent(state, |lent| lent.transport == transport)
    };
    restore_later(lent);
}

/// The windows enlarged for an agent right now, as `(pid, window_id)`: its
/// turn is still running (they go back when it ends).
pub fn lent_windows() -> Vec<(i32, u32)> {
    state().as_ref().map_or_else(Vec::new, |state| {
        state
            .lent
            .iter()
            .map(|(window_id, lent)| (lent.pid, *window_id))
            .collect()
    })
}

fn take_lent(state: &mut State, matches: impl Fn(&Lent) -> bool) -> Vec<(u32, Lent)> {
    let ids: Vec<u32> = state
        .lent
        .iter()
        .filter(|(_, lent)| matches(lent))
        .map(|(id, _)| *id)
        .collect();
    let mut taken = Vec::new();
    for id in ids {
        if let Some(lent) = state.lent.remove(&id) {
            if let Some(tried) = state.tried.get_mut(&lent.transport) {
                tried.remove(&id);
            }
            taken.push((id, lent));
        }
    }
    taken
}

/// Restore off the caller's thread: each restore waits on WindowServer.
fn restore_later(lent: Vec<(u32, Lent)>) {
    if lent.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        for (window_id, lent) in lent {
            let outcome = give_back_now(window_id, lent);
            tracing::info!(window_id, outcome, "keep_visible: proxy gone, window given back");
        }
    });
}

/// Give one window back now: the viewer calls this when the agent's turn ends.
/// A later read in the same session enlarges it again. `None` when no session
/// holds this window of `pid`.
pub fn give_back(pid: i32, window_id: u32) -> Option<&'static str> {
    let lent = {
        let mut guard = state();
        let state = guard.as_mut()?;
        if state.lent.get(&window_id)?.pid != pid {
            return None;
        }
        let lent = state.lent.remove(&window_id)?;
        if let Some(tried) = state.tried.get_mut(&lent.transport) {
            tried.remove(&window_id);
        }
        lent
    };
    Some(give_back_now(window_id, lent))
}

/// Give back now every window enlarged for a session `ended` picks: the
/// viewer ends a tagged agent's turn, whatever windows it read. A later read in
/// the same session enlarges a window again. Each window's pid, id and what
/// became of it.
pub fn give_back_where(ended: impl Fn(&str) -> bool) -> Vec<(i32, u32, &'static str)> {
    let lent = {
        let mut guard = state();
        let Some(state) = guard.as_mut() else {
            return Vec::new();
        };
        take_lent(state, |lent| ended(&lent.transport))
    };
    lent.into_iter()
        .map(|(window_id, lent)| (lent.pid, window_id, give_back_now(window_id, lent)))
        .collect()
}

/// The person hands a window back after a takeover. Left as the agent had it,
/// it stays enlarged (`"kept"`). Moved or resized meanwhile, it is let go
/// without a restore: the person's frame stands, the agent's next read enlarges
/// it again from there, and the end of the turn gives it back to that frame.
/// Kept small, it would be covered again and stop drawing for the agent.
/// `None` when no session holds this window of `pid`.
pub fn let_go_if_moved(pid: i32, window_id: u32) -> Option<&'static str> {
    let given = {
        let guard = state();
        let lent = guard.as_ref()?.lent.get(&window_id)?;
        if lent.pid != pid {
            return None;
        }
        lent.given.clone()
    };
    let outcome = match windows::window_bounds_by_id(window_id) {
        Some(now) if same_frame(&now, &given) => return Some("kept"),
        Some(_) => "let go where the person put it",
        None => "closed",
    };
    if let Some(state) = state().as_mut() {
        if let Some(lent) = state.lent.remove(&window_id) {
            if let Some(tried) = state.tried.get_mut(&lent.transport) {
                tried.remove(&window_id);
            }
        }
    }
    Some(outcome)
}

/// Put one window back now; if it can't be moved (its app keeps it hidden),
/// later, once it shows again.
fn give_back_now(window_id: u32, lent: Lent) -> &'static str {
    settle(window_id, lent.clone(), restore(window_id, &lent))
}

fn settle(window_id: u32, lent: Lent, outcome: &'static str) -> &'static str {
    if outcome != RESTORE_FAILED {
        return outcome;
    }
    retry_later(window_id, lent);
    "restore failed: it goes back once the window shows again"
}

/// Keep a window whose give-back failed, and look at it again every
/// [`RETRY_EVERY`] until it shows, closes or has waited [`RETRY_FOR`].
fn retry_later(window_id: u32, lent: Lent) {
    let start = {
        let mut guard = state();
        let state = guard.get_or_insert_with(State::default);
        let since = std::time::Instant::now();
        state.pending.insert(window_id, Pending { lent, since });
        !std::mem::replace(&mut state.retrying, true)
    };
    if start {
        std::thread::spawn(retry_pending);
    }
}

fn retry_pending() {
    loop {
        std::thread::sleep(RETRY_EVERY);
        let due: Vec<(u32, Pending)> = {
            let mut guard = state();
            let Some(state) = guard.as_mut() else {
                return;
            };
            if state.pending.is_empty() {
                state.retrying = false;
                return;
            }
            // A give-back that just failed waits a round first.
            let ripe: Vec<u32> = state
                .pending
                .iter()
                .filter(|(_, pending)| pending.since.elapsed() >= RETRY_EVERY)
                .map(|(window_id, _)| *window_id)
                .collect();
            ripe.into_iter()
                .filter_map(|window_id| state.pending.remove(&window_id).map(|p| (window_id, p)))
                .collect()
        };
        for (window_id, pending) in due {
            let on_screen = windows::window_info_by_id(window_id).map(|info| info.is_on_screen);
            let waited = pending.since.elapsed();
            let settle = || std::thread::sleep(ANIMATE_IN);
            match retry_outcome(on_screen, waited, settle, || {
                restore(window_id, &pending.lent)
            }) {
                Some(outcome) => {
                    tracing::info!(window_id, outcome, "keep_visible: window given back late");
                }
                None => {
                    if let Some(state) = state().as_mut() {
                        state.pending.entry(window_id).or_insert(pending);
                    }
                }
            }
        }
    }
}

/// What became of a window whose give-back failed, looked at again: `None` to
/// wait on. `on_screen` is `None` once it closed; a hidden window isn't tried.
/// A window that shows may have just come back: `settle` waits out its
/// animation before `restore` compares its frame and moves it.
fn retry_outcome(
    on_screen: Option<bool>,
    waited: std::time::Duration,
    settle: impl FnOnce(),
    restore: impl FnOnce() -> &'static str,
) -> Option<&'static str> {
    let waited_long = waited >= RETRY_FOR;
    match on_screen {
        None => Some("closed"),
        Some(false) if waited_long => Some("given up: hidden too long"),
        Some(false) => None,
        Some(true) => {
            settle();
            match restore() {
                RESTORE_FAILED if !waited_long => None,
                outcome => Some(outcome),
            }
        }
    }
}

/// How long a window that shows again gets before its frame is compared. It
/// animates in over about a quarter of a second, its frame a few points off
/// the one it settles at; compared then, it would look moved by the person and
/// stay enlarged.
const ANIMATE_IN: std::time::Duration = std::time::Duration::from_millis(600);

/// Put one window back where it was, unless the person moved or resized it since.
fn restore(window_id: u32, lent: &Lent) -> &'static str {
    let Some(now) = windows::window_bounds_by_id(window_id) else {
        return "closed";
    };
    if !same_frame(&now, &lent.given) {
        return "left where the person put it";
    }
    match crate::tools::set_window_frame::move_window(lent.pid, window_id, &lent.original) {
        Ok(Some(back)) if same_frame(&back, &lent.original) => "restored",
        Ok(_) => "partly restored",
        Err(_) => RESTORE_FAILED,
    }
}

/// Before `transport` reads a window: enlarge it to the usable area of its
/// display, unless it already is. Reads in sessions that didn't ask, of windows
/// another session already enlarged, of the app the person has in front, and of
/// windows off screen or on another Space do nothing, and a read
/// [`RETRY_AFTER`] later tries again.
pub(crate) fn before_read(transport: &str, pid: i32, window_id: u32) {
    {
        let mut guard = state();
        let Some(state) = guard.as_mut() else {
            return;
        };
        if !state.enabled.contains(transport) {
            return;
        }
        if state.lent.contains_key(&window_id) {
            return;
        }
        // Still enlarged from a session whose give-back failed: this session holds
        // it now, and the end of its turn puts it back where it first was.
        if let Some(pending) = state.pending.remove(&window_id) {
            if pending.lent.pid == pid {
                let lent = Lent {
                    transport: transport.to_owned(),
                    ..pending.lent
                };
                state.lent.insert(window_id, lent);
                return;
            }
        }
        let now = Instant::now();
        let tried = state.tried.entry(transport.to_owned()).or_default();
        if tried
            .get(&window_id)
            .is_some_and(|at| now.duration_since(*at) < RETRY_AFTER)
        {
            return;
        }
        tried.insert(window_id, now);
    }
    // The person is using this app now: its window is seen anyway, and resizing
    // it would move things under their hands. A later read, once they have
    // moved on, tries again.
    if crate::input::skylight::front_process_pid() == Some(pid) {
        return;
    }
    let Some(info) = windows::window_info_by_id(window_id) else {
        return;
    };
    if info.layer != 0 || !info.is_on_screen || info.pid != pid {
        return;
    }
    if windows::window_on_current_space_by_id(window_id) == Some(false) {
        return;
    }
    let menu_bars: Vec<WindowBounds> = windows::all_windows_any_layer()
        .into_iter()
        .filter(|window| window.app_name == "Window Server" && window.title == "Menubar")
        .map(|window| window.bounds)
        .collect();
    let Some(usable) = usable_area(&info.bounds, &display_bounds(), &menu_bars) else {
        return;
    };
    let Some(target) = target_frame(&info.bounds, &usable) else {
        return;
    };
    let given = match crate::tools::set_window_frame::move_window(pid, window_id, &target) {
        Ok(Some(given)) => given,
        // A window that can't be resized can still be moved: its top-left corner
        // in the area's corner keeps it under the corner of a full-size window.
        Ok(None) | Err(_) => {
            let corner = WindowBounds {
                x: usable.x,
                y: usable.y,
                ..info.bounds.clone()
            };
            match crate::tools::set_window_frame::move_window(pid, window_id, &corner) {
                Ok(Some(given)) => given,
                _ => return,
            }
        }
    };
    if same_frame(&given, &info.bounds) {
        return;
    }
    tracing::info!(window_id, from = ?info.bounds, to = ?given, "keep_visible: enlarged for the agent");
    if let Some(state) = state().as_mut() {
        state.lent.insert(
            window_id,
            Lent {
                transport: transport.to_owned(),
                pid,
                original: info.bounds,
                given,
            },
        );
    }
    // WindowServer has the new frame; give the app time to lay out and draw at
    // that size before the read this precedes, so its first look isn't of a
    // half-redrawn window. Once per window per session.
    std::thread::sleep(SETTLE);
}

/// How long an enlarged window gets to redraw before the read that follows.
const SETTLE: std::time::Duration = std::time::Duration::from_millis(600);

fn display_bounds() -> Vec<WindowBounds> {
    use core_graphics::display::CGDisplay;
    let Ok(displays) = CGDisplay::active_displays() else {
        return Vec::new();
    };
    displays
        .into_iter()
        .map(|display| {
            let bounds = CGDisplay::new(display).bounds();
            WindowBounds {
                x: bounds.origin.x,
                y: bounds.origin.y,
                width: bounds.size.width,
                height: bounds.size.height,
            }
        })
        .collect()
}

/// The usable area of the display that holds most of `window`: the display
/// below its menu bar. The Dock stays in: a window may lie under it, and it is
/// see-through, so the part under it never counts as covered.
fn usable_area(
    window: &WindowBounds,
    displays: &[WindowBounds],
    menu_bars: &[WindowBounds],
) -> Option<WindowBounds> {
    let display = displays
        .iter()
        .map(|display| (display, windows::overlap_area(window, display)))
        .filter(|(_, area)| *area > 0.0)
        .max_by(|(_, left), (_, right)| left.total_cmp(right))
        .map(|(display, _)| display)?;
    let top = menu_bars
        .iter()
        .filter(|bar| (bar.y - display.y).abs() <= SLACK && windows::overlap_area(bar, display) > 0.0)
        .map(|bar| bar.y + bar.height)
        .fold(display.y, f64::max);
    let height = display.y + display.height - top;
    (height > 0.0).then(|| WindowBounds {
        x: display.x,
        y: top,
        width: display.width,
        height,
    })
}

/// The frame that keeps `window` from being judged fully covered: the whole
/// usable area, or `None` when it already spans it.
fn target_frame(window: &WindowBounds, usable: &WindowBounds) -> Option<WindowBounds> {
    let spans = window.x <= usable.x + SLACK
        && window.y <= usable.y + SLACK
        && window.x + window.width >= usable.x + usable.width - SLACK
        && window.y + window.height >= usable.y + usable.height - SLACK;
    (!spans).then(|| usable.clone())
}

fn same_frame(left: &WindowBounds, right: &WindowBounds) -> bool {
    (left.x - right.x).abs() <= SLACK
        && (left.y - right.y).abs() <= SLACK
        && (left.width - right.width).abs() <= SLACK
        && (left.height - right.height).abs() <= SLACK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> WindowBounds {
        WindowBounds {
            x,
            y,
            width,
            height,
        }
    }

    const LAPTOP: WindowBounds = WindowBounds {
        x: 0.0,
        y: 0.0,
        width: 1440.0,
        height: 932.0,
    };
    const MENU_BAR: WindowBounds = WindowBounds {
        x: 0.0,
        y: 0.0,
        width: 1440.0,
        height: 29.0,
    };

    #[test]
    fn usable_area_is_the_display_below_its_menu_bar() {
        let usable = usable_area(&rect(530.0, 181.0, 910.0, 601.0), &[LAPTOP], &[MENU_BAR]);
        assert_eq!(usable, Some(rect(0.0, 29.0, 1440.0, 903.0)));
    }

    #[test]
    fn usable_area_without_a_menu_bar_is_the_whole_display() {
        let usable = usable_area(&rect(10.0, 10.0, 100.0, 100.0), &[LAPTOP], &[]);
        assert_eq!(usable, Some(LAPTOP));
    }

    #[test]
    fn usable_area_follows_the_display_holding_most_of_the_window() {
        let external = rect(1440.0, -200.0, 1920.0, 1080.0);
        let external_bar = rect(1440.0, -200.0, 1920.0, 25.0);
        let window = rect(1300.0, 100.0, 800.0, 600.0);
        let usable = usable_area(&window, &[LAPTOP, external.clone()], &[MENU_BAR, external_bar]);
        assert_eq!(usable, Some(rect(1440.0, -175.0, 1920.0, 1055.0)));
    }

    #[test]
    fn a_window_off_every_display_has_no_usable_area() {
        assert_eq!(usable_area(&rect(5000.0, 0.0, 100.0, 100.0), &[LAPTOP], &[MENU_BAR]), None);
    }

    #[test]
    fn a_smaller_window_is_given_the_whole_area() {
        let usable = rect(0.0, 29.0, 1440.0, 903.0);
        assert_eq!(
            target_frame(&rect(530.0, 181.0, 910.0, 601.0), &usable),
            Some(usable.clone())
        );
        // Same size, a few points off: still under the corner zone, but give it the area.
        assert_eq!(target_frame(&rect(8.0, 37.0, 1424.0, 887.0), &usable), Some(usable));
    }

    #[test]
    fn a_window_that_spans_the_area_is_left_alone() {
        let usable = rect(0.0, 29.0, 1440.0, 903.0);
        assert_eq!(target_frame(&rect(0.0, 29.0, 1440.0, 903.0), &usable), None);
        assert_eq!(target_frame(&rect(1.0, 30.0, 1439.0, 902.0), &usable), None);
        // A full-screen window, menu bar area included.
        assert_eq!(target_frame(&LAPTOP, &usable), None);
    }

    #[test]
    fn reads_in_sessions_that_did_not_ask_do_nothing() {
        before_read("keep-visible-test-not-enabled", 1, 1);
        assert!(!is_enabled("keep-visible-test-not-enabled"));
        assert!(state()
            .as_ref()
            .map_or(true, |state| !state.tried.contains_key("keep-visible-test-not-enabled")));
    }

    #[test]
    fn forgetting_a_session_turns_it_off() {
        enable("keep-visible-test-forget");
        assert!(is_enabled("keep-visible-test-forget"));
        forget("keep-visible-test-forget");
        assert!(!is_enabled("keep-visible-test-forget"));
    }

    #[test]
    fn nothing_to_give_back_for_a_window_no_session_holds() {
        assert_eq!(give_back(1, 987_654), None);
        assert_eq!(let_go_if_moved(1, 987_654), None);
    }

    fn lent_by(transport: &str) -> Lent {
        Lent {
            transport: transport.into(),
            pid: 7,
            original: rect(265.0, 181.0, 910.0, 601.0),
            given: rect(0.0, 29.0, 1440.0, 903.0),
        }
    }

    #[test]
    fn a_give_back_that_fails_is_kept_for_later_and_others_are_final() {
        let said = settle(987_002, lent_by("keep-visible-test-failed"), RESTORE_FAILED);
        assert!(said.starts_with("restore failed"), "{said}");
        assert!(state()
            .as_ref()
            .is_some_and(|state| state.pending.contains_key(&987_002)));
        assert_eq!(settle(987_003, lent_by("keep-visible-test-final"), "restored"), "restored");
        assert!(state()
            .as_ref()
            .is_some_and(|state| !state.pending.contains_key(&987_003)));
    }

    #[test]
    fn a_window_whose_give_back_failed_goes_back_once_it_shows_again() {
        use std::time::Duration;
        fn no_wait() {
            panic!("a hidden or closed window isn't waited for");
        }
        let never = || -> &'static str { panic!("a hidden or closed window isn't moved") };
        assert_eq!(
            retry_outcome(None, Duration::ZERO, no_wait, never),
            Some("closed")
        );
        assert_eq!(
            retry_outcome(Some(false), Duration::from_secs(60), no_wait, never),
            None
        );
        assert_eq!(
            retry_outcome(Some(false), RETRY_FOR, no_wait, never),
            Some("given up: hidden too long")
        );
        let shown =
            |waited, outcome: &'static str| retry_outcome(Some(true), waited, || {}, || outcome);
        let soon = Duration::from_secs(5);
        assert_eq!(shown(soon, "restored"), Some("restored"));
        assert_eq!(
            shown(soon, "left where the person put it"),
            Some("left where the person put it")
        );
        assert_eq!(shown(soon, RESTORE_FAILED), None);
        assert_eq!(shown(RETRY_FOR, RESTORE_FAILED), Some(RESTORE_FAILED));
    }

    #[test]
    fn a_window_that_shows_again_is_compared_only_once_it_has_settled() {
        let steps = std::cell::RefCell::new(Vec::new());
        let outcome = retry_outcome(
            Some(true),
            std::time::Duration::from_secs(5),
            || steps.borrow_mut().push("settle"),
            || {
                steps.borrow_mut().push("restore");
                "restored"
            },
        );
        assert_eq!(outcome, Some("restored"));
        assert_eq!(*steps.borrow(), ["settle", "restore"]);
    }

    #[test]
    fn the_next_session_to_read_a_window_whose_give_back_failed_holds_it() {
        enable("keep-visible-test-adopt");
        {
            let mut guard = state();
            let state = guard.get_or_insert_with(State::default);
            let since = std::time::Instant::now();
            state.pending.insert(987_004, Pending { lent: lent_by("keep-visible-test-gone"), since });
        }
        before_read("keep-visible-test-adopt", 7, 987_004);
        {
            let guard = state();
            let state = guard.as_ref().expect("state");
            assert!(!state.pending.contains_key(&987_004));
            let lent = state.lent.get(&987_004).expect("held by the session that read it");
            assert_eq!(lent.transport, "keep-visible-test-adopt");
            assert_eq!(lent.original, rect(265.0, 181.0, 910.0, 601.0));
        }
        // No such window here: its give-back finds it closed.
        assert_eq!(give_back(7, 987_004), Some("closed"));
        forget("keep-visible-test-adopt");
    }

    #[test]
    fn frames_within_two_points_are_the_same() {
        assert!(same_frame(&rect(0.0, 29.0, 1440.0, 903.0), &rect(1.5, 30.0, 1439.0, 904.5)));
        assert!(!same_frame(&rect(0.0, 29.0, 1440.0, 903.0), &rect(0.0, 29.0, 1400.0, 903.0)));
    }

    #[test]
    fn a_read_that_could_not_enlarge_a_window_tries_again_a_little_later() {
        let transport = "keep-visible-test-retry";
        enable(transport);
        let tried_at = || {
            state()
                .as_ref()
                .and_then(|state| state.tried.get(transport)?.get(&987_005).copied())
        };
        // No such window: nothing moves, but the try is noted.
        before_read(transport, 7, 987_005);
        let first = tried_at().expect("the try is noted");
        before_read(transport, 7, 987_005);
        assert_eq!(tried_at(), Some(first), "too soon to try again");
        if let Some(at) = state()
            .as_mut()
            .and_then(|state| state.tried.get_mut(transport)?.get_mut(&987_005))
        {
            *at -= RETRY_AFTER;
        }
        before_read(transport, 7, 987_005);
        assert!(tried_at().is_some_and(|again| again > first - RETRY_AFTER), "tried again");
        assert_ne!(tried_at(), Some(first - RETRY_AFTER));
        forget(transport);
        assert!(state().as_ref().map_or(true, |state| !state.tried.contains_key(transport)));
    }
}
