// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! The person's own presses on the real mouse, keyboard and scroll wheel, and
//! the window each one went to. The daemon pauses an agent whose window the
//! person starts using and asks whether they are taking it over
//! (`cua_driver_core::human_control`).
//!
//! WindowServer keeps, for each event type, how long ago the hardware last
//! sent one (`CGEventSourceSecondsSinceLastEventType` on the HID system
//! state). Reading it needs no permission, and events the driver posts to a
//! pid never count there. Events it posts to the global HID queue (foreground
//! delivery) do, so each such post is noted ([`note_own_hid_post`]) and a press
//! that close to one is taken for the driver's own.
//!
//! A mouse press or a scroll goes to the window under the pointer, read when
//! the press is seen (within a poll of it); a key goes to the frontmost app's
//! front window, unless the keyboard focus is known to be elsewhere (Spotlight
//! and Raycast take keys without coming to the front).
//!
//! Only using the app counts, not handling its window: [`spot_at`] tells a
//! press on what the window shows from one on its title bar, an empty toolbar
//! or a window button, and the daemon lets a press go that turns out to drag
//! or size the window.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// What the person pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PressKind {
    /// A mouse button.
    Mouse,
    /// The scroll wheel or a trackpad scroll.
    Scroll,
    /// A key.
    Key,
}

const HID_SYSTEM_STATE: i32 = 1;

/// The event types watched, and what each counts as.
const WATCHED: [(u32, PressKind); 5] = [
    (1, PressKind::Mouse),   // left mouse down
    (3, PressKind::Mouse),   // right mouse down
    (25, PressKind::Mouse),  // other mouse down
    (22, PressKind::Scroll), // scroll wheel
    (10, PressKind::Key),    // key down
];

/// A press this close to the driver's own post to the HID queue is its own.
const OWN_POST_SLACK: Duration = Duration::from_millis(300);

/// Two readings of one event type closer than this are the same event: the
/// time WindowServer reports drifts by microseconds between reads.
const SAME_EVENT: Duration = Duration::from_millis(20);

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
    fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
    fn CGEventSourceFlagsState(state: i32) -> u64;
    fn AXUIElementCreateSystemWide() -> crate::ax::bindings::AXUIElementRef;
    fn AXUIElementGetPid(element: crate::ax::bindings::AXUIElementRef, pid: *mut i32) -> i32;
}

/// `kCGEventFlagMaskCommand`.
const COMMAND: u64 = 1 << 20;

/// How long an app gets to answer each accessibility question about a press.
const AX_TIMEOUT_S: f32 = 0.25;

fn epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

/// When the driver last posted to the global HID queue, in nanoseconds after
/// [`epoch`]; 0 for never.
static LAST_OWN_POST: AtomicU64 = AtomicU64::new(0);

/// The driver is about to post an event to the global HID queue, where it
/// reads like the person's own.
pub fn note_own_hid_post() {
    let nanos = Instant::now().saturating_duration_since(epoch()).as_nanos();
    LAST_OWN_POST.store((nanos as u64).max(1), Ordering::Relaxed);
}

fn own_post_near(at: Instant) -> bool {
    let nanos = LAST_OWN_POST.load(Ordering::Relaxed);
    if nanos == 0 {
        return false;
    }
    let posted = epoch() + Duration::from_nanos(nanos);
    let gap = if posted > at { posted - at } else { at - posted };
    gap <= OWN_POST_SLACK
}

/// When the hardware last sent an event of `event_type`.
fn last_event_at(event_type: u32, now: Instant) -> Option<Instant> {
    let since =
        unsafe { CGEventSourceSecondsSinceLastEventType(HID_SYSTEM_STATE, event_type) };
    if !since.is_finite() || since < 0.0 || since > 1e9 {
        return None;
    }
    now.checked_sub(Duration::from_secs_f64(since))
}

/// The person's presses since the last look.
pub struct PressWatch {
    last: [Option<Instant>; WATCHED.len()],
}

impl Default for PressWatch {
    fn default() -> Self {
        Self::new()
    }
}

impl PressWatch {
    /// Starts now: earlier presses do not count.
    pub fn new() -> Self {
        let mut watch = Self {
            last: [None; WATCHED.len()],
        };
        watch.skip();
        watch
    }

    /// Lets the presses made until now go by (nothing was in use to pause).
    pub fn skip(&mut self) {
        let now = Instant::now();
        for (slot, (event_type, _)) in self.last.iter_mut().zip(WATCHED) {
            *slot = last_event_at(event_type, now);
        }
    }

    /// What the person pressed since the last look, each kind once, the
    /// driver's own posts left out.
    pub fn poll(&mut self) -> Vec<PressKind> {
        let now = Instant::now();
        let readings = WATCHED.map(|(event_type, _)| last_event_at(event_type, now));
        self.take_new(&readings, own_post_near)
    }

    fn take_new(
        &mut self,
        readings: &[Option<Instant>; WATCHED.len()],
        own: impl Fn(Instant) -> bool,
    ) -> Vec<PressKind> {
        let mut kinds = Vec::new();
        for ((slot, reading), (_, kind)) in self.last.iter_mut().zip(readings).zip(WATCHED) {
            let Some(at) = *reading else {
                continue;
            };
            if slot.is_some_and(|seen| at <= seen + SAME_EVENT) {
                continue;
            }
            *slot = Some(at);
            if !own(at) && !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        kinds
    }
}

/// The window under a point, as `(pid, window_id)`: the front one there that
/// takes presses, the daemon's own windows aside.
pub fn window_under(x: f64, y: f64) -> Option<(i32, u32)> {
    crate::windows::window_at_point(x, y, std::process::id() as i32)
}

/// The window among `candidates` a key goes to: its app is frontmost and it is
/// that app's front window.
pub fn key_window(candidates: &[(i32, u32)]) -> Option<(i32, u32)> {
    candidates.iter().copied().find(|&(pid, window_id)| {
        crate::input::skylight::front_process_matches(pid, window_id) == Some(true)
            && crate::windows::front_window_of(pid) == Some(window_id)
    })
}

/// Whether the keyboard focus is known to be in a process other than `pid`:
/// Spotlight, Raycast and other panels take keys without coming to the front.
/// An app that doesn't say where its focus is leaves this false.
pub fn focus_elsewhere(pid: i32) -> bool {
    focused_pid().is_some_and(|focused| focused != pid)
}

fn focused_pid() -> Option<i32> {
    use crate::ax::bindings::copy_element_attr;
    use core_foundation::base::{CFRelease, CFTypeRef};
    unsafe {
        let system = AXUIElementCreateSystemWide();
        if system.is_null() {
            return None;
        }
        let focused = copy_element_attr(system, "AXFocusedUIElement")
            .or_else(|| copy_element_attr(system, "AXFocusedApplication"));
        CFRelease(system as CFTypeRef);
        let focused = focused?;
        let mut pid = 0;
        let error = AXUIElementGetPid(focused, &mut pid);
        CFRelease(focused as CFTypeRef);
        (error == 0 && pid > 0).then_some(pid)
    }
}

/// Whether the person holds the left mouse button down now.
pub fn left_button_down() -> bool {
    unsafe { CGEventSourceButtonState(HID_SYSTEM_STATE, 0) }
}

/// Whether the person holds Command down now.
pub fn command_down() -> bool {
    let flags = unsafe { CGEventSourceFlagsState(HID_SYSTEM_STATE) };
    flags & COMMAND != 0
}

/// A window's frame now, `[x, y, width, height]` in global points.
pub fn window_frame(window_id: u32) -> Option<[f64; 4]> {
    crate::windows::window_bounds_by_id(window_id)
        .map(|bounds| [bounds.x, bounds.y, bounds.width, bounds.height])
}

/// The hardware pointer, in global display points.
pub fn pointer() -> Option<(f64, f64)> {
    use core_graphics::event::CGEvent;
    use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
    let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState).ok()?;
    let location = CGEvent::new(source).ok()?.location();
    Some((location.x, location.y))
}

/// Where in its window a mouse press or a scroll landed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spot {
    /// On what the window shows: the person is using the app.
    Content,
    /// On the window's own frame: its title bar, the title, an empty toolbar
    /// or a window button. Moving, sizing or raising a window is not using
    /// the app.
    Frame,
}

/// Roles of the controls that use the app from its title bar: a toolbar
/// button, a tab, a search field.
const CONTROLS: &[&str] = &[
    "AXButton",
    "AXMenuButton",
    "AXPopUpButton",
    "AXCheckBox",
    "AXRadioButton",
    "AXTextField",
    "AXTextArea",
    "AXComboBox",
    "AXSlider",
    "AXIncrementor",
    "AXLink",
    "AXDisclosureTriangle",
    "AXSegmentedControl",
];

/// Subroles of a window's own buttons.
const WINDOW_BUTTONS: &[&str] = &[
    "AXCloseButton",
    "AXMinimizeButton",
    "AXZoomButton",
    "AXFullScreenButton",
];

/// What accessibility reports under a press.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hit {
    pub role: Option<String>,
    pub subrole: Option<String>,
    /// Points from the window's top edge down to the press.
    pub depth: f64,
    /// How far down the title bar reaches: the window's close button, with as
    /// much room below it as above; 0 for a window without one.
    pub title_bar: f64,
}

/// Whether a press on `hit` uses the app or only its window.
///
/// Measured 2026-12-11 on macOS 26: an empty toolbar answers as the toolbar
/// itself (Calculator, Zen); an empty title bar as the window itself (Finder)
/// or as a container covering the whole window (Calculator, SwiftUI), the
/// title as static text. WebKit apps (Anarlog) and Deskmate (named Agent Watch
/// then) answer the window itself everywhere, content included: only the title
/// bar's depth tells their title bar from their content.
pub fn spot_of(hit: &Hit) -> Spot {
    let role = hit.role.as_deref().unwrap_or("");
    let window_button = hit
        .subrole
        .as_deref()
        .is_some_and(|subrole| WINDOW_BUTTONS.contains(&subrole));
    if window_button || role == "AXToolbar" {
        return Spot::Frame;
    }
    if hit.depth < hit.title_bar && !CONTROLS.contains(&role) {
        return Spot::Frame;
    }
    Spot::Content
}

/// Where a point falls in `pid`'s window under it, by asking the app. `None`
/// when it can't tell (the app doesn't answer, or has no window there).
pub fn spot_at(pid: i32, x: f64, y: f64) -> Option<Spot> {
    unsafe { hit_at(pid, x, y) }.map(|hit| spot_of(&hit))
}

/// How far down a window whose top edge is at `top` its title bar reaches,
/// from its close button's frame `[x, y, width, height]`.
fn title_bar(top: f64, close: Option<[f64; 4]>) -> f64 {
    match close {
        Some([_, y, _, height]) if y >= top => (y + height - top) + (y - top),
        _ => 0.0,
    }
}

unsafe fn hit_at(pid: i32, x: f64, y: f64) -> Option<Hit> {
    use crate::ax::bindings::{
        copy_element_attr, copy_string_attr, element_screen_rect,
        AXUIElementCopyElementAtPosition, AXUIElementCreateApplication, AXUIElementRef,
        AXUIElementSetMessagingTimeout,
    };
    use core_foundation::base::{CFRelease, CFRetain, CFTypeRef};

    let app = AXUIElementCreateApplication(pid);
    if app.is_null() {
        return None;
    }
    AXUIElementSetMessagingTimeout(app, AX_TIMEOUT_S);
    let mut element: AXUIElementRef = std::ptr::null_mut();
    let error = AXUIElementCopyElementAtPosition(app, x as f32, y as f32, &mut element);
    CFRelease(app as CFTypeRef);
    if error != 0 || element.is_null() {
        return None;
    }
    AXUIElementSetMessagingTimeout(element, AX_TIMEOUT_S);
    let role = copy_string_attr(element, "AXRole");
    let subrole = copy_string_attr(element, "AXSubrole");
    let window = if role.as_deref() == Some("AXWindow") {
        CFRetain(element as CFTypeRef);
        Some(element)
    } else {
        window_of(element)
    };
    CFRelease(element as CFTypeRef);
    let window = window?;
    AXUIElementSetMessagingTimeout(window, AX_TIMEOUT_S);
    let frame = element_screen_rect(window);
    let close = copy_element_attr(window, "AXCloseButton").and_then(|button| {
        AXUIElementSetMessagingTimeout(button, AX_TIMEOUT_S);
        let rect = element_screen_rect(button);
        CFRelease(button as CFTypeRef);
        rect
    });
    CFRelease(window as CFTypeRef);
    let top = frame?[1];
    Some(Hit {
        role,
        subrole,
        depth: y - top,
        title_bar: title_bar(top, close),
    })
}

/// The window an element is in: its `AXWindow`, else the nearest window
/// among its ancestors. Retained.
unsafe fn window_of(
    element: crate::ax::bindings::AXUIElementRef,
) -> Option<crate::ax::bindings::AXUIElementRef> {
    use crate::ax::bindings::{copy_element_attr, copy_string_attr, AXUIElementSetMessagingTimeout};
    use core_foundation::base::{CFRelease, CFTypeRef};
    if let Some(window) = copy_element_attr(element, "AXWindow") {
        return Some(window);
    }
    let mut current = element;
    let mut owned = Vec::new();
    let mut found = None;
    for _ in 0..40 {
        let Some(parent) = copy_element_attr(current, "AXParent") else {
            break;
        };
        AXUIElementSetMessagingTimeout(parent, AX_TIMEOUT_S);
        if copy_string_attr(parent, "AXRole").as_deref() == Some("AXWindow") {
            found = Some(parent);
            break;
        }
        owned.push(parent);
        current = parent;
    }
    for parent in owned {
        CFRelease(parent as CFTypeRef);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn readings(at: [Option<Instant>; 5]) -> [Option<Instant>; 5] {
        at
    }

    #[test]
    fn only_new_presses_count_and_each_kind_once() {
        let start = Instant::now();
        let t = |ms: u64| Some(start + Duration::from_millis(ms));
        let mut watch = PressWatch {
            last: [t(0), t(0), None, t(0), t(0)],
        };
        let never = |_| false;
        // Nothing new: the same times, read again with a little drift.
        assert!(watch
            .take_new(&readings([t(1), t(0), None, t(5), t(0)]), never)
            .is_empty());
        // A left click and a right click are one mouse press; a key press too.
        assert_eq!(
            watch.take_new(&readings([t(500), t(510), None, t(0), t(520)]), never),
            vec![PressKind::Mouse, PressKind::Key]
        );
        // The first press of a button never pressed before counts.
        assert_eq!(
            watch.take_new(&readings([t(500), t(510), t(900), t(0), t(520)]), never),
            vec![PressKind::Mouse]
        );
        assert_eq!(
            watch.take_new(&readings([t(500), t(510), t(900), t(1000), t(520)]), never),
            vec![PressKind::Scroll]
        );
    }

    #[test]
    fn the_driver_s_own_posts_to_the_hid_queue_do_not_count() {
        let start = Instant::now();
        let t = |ms: u64| Some(start + Duration::from_millis(ms));
        let mut watch = PressWatch {
            last: [t(0), t(0), t(0), t(0), t(0)],
        };
        let own_at = start + Duration::from_millis(1000);
        let own = |at: Instant| {
            let gap = if at > own_at { at - own_at } else { own_at - at };
            gap <= OWN_POST_SLACK
        };
        // A click the driver posted at 1.0 s is skipped, and not counted later.
        assert!(watch
            .take_new(&readings([t(1050), t(0), t(0), t(0), t(0)]), own)
            .is_empty());
        assert!(watch
            .take_new(&readings([t(1050), t(0), t(0), t(0), t(0)]), |_| false)
            .is_empty());
        // The person's click a second later counts.
        assert_eq!(
            watch.take_new(&readings([t(2100), t(0), t(0), t(0), t(0)]), own),
            vec![PressKind::Mouse]
        );
    }

    fn hit(role: &str, subrole: Option<&str>, depth: f64, title_bar: f64) -> Hit {
        Hit {
            role: Some(role.to_owned()),
            subrole: subrole.map(str::to_owned),
            depth,
            title_bar,
        }
    }

    #[test]
    fn the_title_bar_reaches_as_far_below_the_close_button_as_above_it() {
        // Calculator and Finder on macOS 26: close button 18..34 below the top.
        assert_eq!(title_bar(100.0, Some([120.0, 118.0, 16.0, 16.0])), 52.0);
        // Anarlog: 15..31.
        assert_eq!(title_bar(0.0, Some([20.0, 15.0, 16.0, 16.0])), 46.0);
        // No close button, or one above the window (Zen hides its own).
        assert_eq!(title_bar(0.0, None), 0.0);
        assert_eq!(title_bar(29.0, Some([10.0, 14.0, 16.0, 16.0])), 0.0);
    }

    #[test]
    fn only_a_press_on_what_the_window_shows_uses_the_app() {
        use Spot::{Content, Frame};
        // Finder: empty title bar, the title, a toolbar menu, the list below.
        assert_eq!(spot_of(&hit("AXWindow", Some("AXStandardWindow"), 10.0, 52.0)), Frame);
        assert_eq!(spot_of(&hit("AXStaticText", None, 20.0, 52.0)), Frame);
        assert_eq!(spot_of(&hit("AXMenuButton", None, 20.0, 52.0)), Content);
        assert_eq!(spot_of(&hit("AXList", Some("AXSectionList"), 60.0, 52.0)), Content);
        // Calculator: the hosting view under the title bar, the empty toolbar,
        // a toolbar button, the keypad.
        assert_eq!(spot_of(&hit("AXGroup", Some("AXHostingView"), 16.0, 52.0)), Frame);
        assert_eq!(spot_of(&hit("AXToolbar", None, 16.0, 52.0)), Frame);
        assert_eq!(spot_of(&hit("AXButton", None, 16.0, 52.0)), Content);
        assert_eq!(spot_of(&hit("AXGroup", None, 200.0, 52.0)), Content);
        // Anarlog (WebKit): the window itself everywhere; only the depth tells.
        assert_eq!(spot_of(&hit("AXWindow", Some("AXStandardWindow"), 30.0, 46.0)), Frame);
        assert_eq!(spot_of(&hit("AXWindow", Some("AXStandardWindow"), 300.0, 46.0)), Content);
        // Zen: no title bar of its own; its toolbar's empty part, a button, the page.
        assert_eq!(spot_of(&hit("AXToolbar", None, 4.0, 0.0)), Frame);
        assert_eq!(spot_of(&hit("AXButton", None, 16.0, 0.0)), Content);
        assert_eq!(spot_of(&hit("AXGroup", Some("AXLandmarkMain"), 16.0, 0.0)), Content);
        // The window's own buttons, wherever they are.
        for button in ["AXCloseButton", "AXMinimizeButton", "AXZoomButton", "AXFullScreenButton"] {
            assert_eq!(spot_of(&hit("AXButton", Some(button), 20.0, 52.0)), Frame);
        }
    }

    /// Live check against the windows on screen (needs Accessibility):
    /// `SPOT_PID=<pid> SPOT_AT=<x>,<y> cargo test -p platform-macos --lib spot_on_screen -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn spot_on_screen() {
        let pid: i32 = std::env::var("SPOT_PID").unwrap().parse().unwrap();
        for point in std::env::var("SPOT_AT").unwrap().split(';') {
            let (x, y) = point.split_once(',').unwrap();
            let (x, y): (f64, f64) = (x.trim().parse().unwrap(), y.trim().parse().unwrap());
            println!("{x},{y}: {:?} {:?}", unsafe { hit_at(pid, x, y) }, spot_at(pid, x, y));
        }
    }

    #[test]
    fn a_noted_post_marks_presses_near_it_as_the_driver_s() {
        note_own_hid_post();
        assert!(own_post_near(Instant::now()));
        assert!(!own_post_near(Instant::now() + Duration::from_secs(2)));
    }
}
