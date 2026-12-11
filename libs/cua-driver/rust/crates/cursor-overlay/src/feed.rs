// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! A read-only feed of the agent cursors, for a surface outside the driver
//! process that draws them itself, such as a viewer that mirrors the window
//! an agent works in.
//!
//! The platform overlay hands every keyed message it renders to [`mirror`].
//! One feed thread replays them through a [`PoseModel`] built from the
//! overlay's own cursor config, so a subscriber plays the same planned moves
//! the on-screen cursor does, and turns each message into JSON event lines
//! for every subscriber.
//!
//! The feed is privacy-bounded. An event carries only what the on-screen
//! overlay itself paints: a cursor's poses, its click and press marks, the
//! window it is pinned above, its public session label and its action cue.
//! It never carries tool arguments, typed text, key names, page content or
//! pixels. Cursors are named by an opaque per-feed number, never by the
//! driver's private session keys. Subscribing cannot act, change
//! configuration, or name, create or claim a session.
//!
//! Mirroring is best effort and never blocks the caller: a full queue drops
//! the message, and a subscriber that cannot keep up is dropped rather than
//! holding up the others.
//!
//! # Events
//!
//! One JSON object per line. Every event has `type`, `cursor` (the opaque
//! number) and `at_ms`: the Unix time in milliseconds when the driver issued
//! the command, which is when a `move` track starts.
//!
//! - `state`: a cursor's whole state, sent once per live cursor when a
//!   subscription starts and when a cursor first appears: `label`,
//!   `label_visible`, `window_id`, `enabled`, `pressed`, `look` and `track`
//!   (the rest of the move in flight or the resting pose; `null` before the
//!   cursor is placed).
//! - `move`: a planned move or a snap, as `track`: `samples` of
//!   `[t, x, y, float_dx, float_dy, rotation]` (seconds from `at_ms`; the
//!   hotspot in global screen points, top-left origin; the float offset in
//!   points; radians clockwise from upright), `arrival` and `release`
//!   (seconds, `null` for a snap) and `rest` (the float clock at the last
//!   sample: `[phase, hold, from]`).
//! - `click`: a click mark at `x`, `y`.
//! - `press`: `pressed` is true while a drag holds the button.
//! - `window`: the `window_id` the cursor is pinned above, or `null`.
//! - `action`: `phase` (`begin` or `end`) of `action`; `begin` also has
//!   `delivery` and `target` when known.
//! - `label`: the public session `label` and whether it is `visible`.
//! - `enabled`: whether the overlay draws this cursor.
//! - `look`: the resting float and halo, as
//!   [`crate::pose_stream::PoseLook::to_value`] gives them.
//! - `ended`: the cursor's session ended.

use std::collections::HashMap;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::pose_stream::{PoseModel, PoseTrack};
use crate::{
    CursorConfig, CursorKey, KeyedOverlayCommand, OverlayCommand, OverlayMsg, RenderStateCore,
};

/// Version of the event lines. A consumer checks it once, from the
/// subscription acknowledgement.
pub const FEED_VERSION: u32 = 1;

/// Messages waiting for the feed thread; a burst beyond this is dropped.
const QUEUE: usize = 4096;

/// Receives each event line on the feed thread. It must not block. Returning
/// `false` unsubscribes it.
pub type FeedSink = Box<dyn FnMut(&str) -> bool + Send>;

enum Input {
    Msg {
        msg: OverlayMsg,
        at: Instant,
        at_ms: u64,
    },
    Subscribe(FeedSink),
}

static INPUT: OnceLock<SyncSender<Input>> = OnceLock::new();

/// Start the feed with the overlay's cursor config. Later calls do nothing.
pub fn start(template: CursorConfig) {
    INPUT.get_or_init(|| {
        let (tx, rx) = sync_channel(QUEUE);
        if let Err(error) = std::thread::Builder::new()
            .name("cua-cursor-feed".into())
            .spawn(move || run(template, rx))
        {
            tracing::warn!("cursor feed did not start: {error}");
        }
        tx
    });
}

/// Mirror one message the overlay renders. Never blocks; does nothing before
/// [`start`].
pub fn mirror(msg: &OverlayMsg) {
    let Some(tx) = INPUT.get() else {
        return;
    };
    if matches!(msg, OverlayMsg::Wake) {
        return;
    }
    let _ = tx.try_send(Input::Msg {
        msg: msg.clone(),
        at: Instant::now(),
        at_ms: unix_ms(),
    });
}

/// Subscribe `sink`: first one `state` event per live cursor, then every
/// event as it happens. `false` when the feed is not running or is
/// momentarily full.
pub fn subscribe(sink: FeedSink) -> bool {
    INPUT
        .get()
        .is_some_and(|tx| tx.try_send(Input::Subscribe(sink)).is_ok())
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

fn run(template: CursorConfig, rx: Receiver<Input>) {
    let mut feed = Feed::new(template.clone());
    let mut sinks: Vec<FeedSink> = Vec::new();
    while let Ok(input) = rx.recv() {
        match input {
            Input::Msg { msg, at, at_ms } => {
                let applied = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    feed.apply(&msg, at, at_ms)
                }));
                let events = applied.unwrap_or_else(|_| {
                    // A bug in the replay must not end the feed: start over
                    // from an empty model.
                    tracing::warn!("cursor feed reset after a replay panic");
                    feed = Feed::new(template.clone());
                    Vec::new()
                });
                for event in events {
                    let line = event.to_string();
                    sinks.retain_mut(|sink| sink(&line));
                }
            }
            Input::Subscribe(mut sink) => {
                if feed
                    .snapshot(Instant::now(), unix_ms())
                    .iter()
                    .all(|event| sink(&event.to_string()))
                {
                    sinks.push(sink);
                }
            }
        }
    }
}

/// The parts of a cursor's state that are reported when they change.
#[derive(Clone, PartialEq)]
struct Shown {
    window_id: Option<u64>,
    label: Option<String>,
    label_visible: bool,
    enabled: bool,
    pressed: bool,
}

impl Shown {
    fn of(core: &RenderStateCore) -> Self {
        Self {
            window_id: core.pinned_wid,
            label: core.session_label.clone(),
            label_visible: core.show_session_label,
            enabled: core.cfg.enabled && core.visible,
            pressed: core.pressed,
        }
    }
}

struct Feed {
    model: PoseModel,
    ids: HashMap<CursorKey, u64>,
    next_id: u64,
}

impl Feed {
    fn new(template: CursorConfig) -> Self {
        Self {
            model: PoseModel::new(template),
            ids: HashMap::new(),
            next_id: 0,
        }
    }

    /// Apply one message and return the events it causes.
    fn apply(&mut self, msg: &OverlayMsg, at: Instant, at_ms: u64) -> Vec<Value> {
        let (key, cmd) = match msg {
            OverlayMsg::Cmd(KeyedOverlayCommand { key, cmd }) => (key, cmd),
            OverlayMsg::Remove(key) => {
                self.model.apply(msg, true, at);
                return self
                    .ids
                    .remove(key)
                    .map(|id| json!({"type": "ended", "cursor": id, "at_ms": at_ms}))
                    .into_iter()
                    .collect();
            }
            OverlayMsg::Revive(_) | OverlayMsg::Wake => {
                self.model.apply(msg, true, at);
                return Vec::new();
            }
        };
        let before = self.model.cursor(key).map(Shown::of);
        let track = self.model.apply(msg, true, at);
        // A command for an ended session reaches no cursor.
        let Some(after) = self.model.cursor(key).map(Shown::of) else {
            return Vec::new();
        };
        let mut events = Vec::new();
        let id = match self.ids.get(key) {
            Some(id) => *id,
            None => {
                self.next_id += 1;
                self.ids.insert(key.clone(), self.next_id);
                let look = self.model.look(key);
                events.push(state_event(self.next_id, at_ms, &after, look, None));
                self.next_id
            }
        };
        if let Some(before) = before.filter(|before| *before != after) {
            if before.window_id != after.window_id {
                events.push(json!({
                    "type": "window", "cursor": id, "at_ms": at_ms, "window_id": after.window_id,
                }));
            }
            if before.label != after.label || before.label_visible != after.label_visible {
                events.push(json!({
                    "type": "label", "cursor": id, "at_ms": at_ms,
                    "label": after.label, "visible": after.label_visible,
                }));
            }
            if before.enabled != after.enabled {
                events.push(json!({
                    "type": "enabled", "cursor": id, "at_ms": at_ms, "enabled": after.enabled,
                }));
            }
            if before.pressed != after.pressed {
                events.push(json!({
                    "type": "press", "cursor": id, "at_ms": at_ms, "pressed": after.pressed,
                }));
            }
        }
        let event = match cmd {
            OverlayCommand::MoveTo { .. } | OverlayCommand::SnapTo { .. } => track.map(|track| {
                json!({"type": "move", "cursor": id, "at_ms": at_ms, "track": track_value(&track)})
            }),
            OverlayCommand::ClickPulse { x, y } => Some(json!({
                "type": "click", "cursor": id, "at_ms": at_ms, "x": round(*x, 2), "y": round(*y, 2),
            })),
            OverlayCommand::BeginAction {
                action,
                delivery,
                target,
            } => Some(json!({
                "type": "action", "cursor": id, "at_ms": at_ms, "phase": "begin",
                "action": action, "delivery": delivery, "target": target,
            })),
            OverlayCommand::EndAction(action) => Some(json!({
                "type": "action", "cursor": id, "at_ms": at_ms, "phase": "end", "action": action,
            })),
            OverlayCommand::SetTheme { .. }
            | OverlayCommand::SetMotion(_)
            | OverlayCommand::ApplyMotion(_) => self.model.look(key).map(|look| {
                json!({"type": "look", "cursor": id, "at_ms": at_ms, "look": look.to_value()})
            }),
            // Reported above as state changes.
            OverlayCommand::SetPressed(_)
            | OverlayCommand::SetEnabled(_)
            | OverlayCommand::PinAbove(_)
            | OverlayCommand::Unpin
            | OverlayCommand::SetSessionLabel(_)
            | OverlayCommand::SetSessionLabelVisible(_) => None,
            // Key names are input content; focus rects are retired.
            OverlayCommand::ShowKeyCombo(_) | OverlayCommand::ShowFocusRect(_) => None,
        };
        events.extend(event);
        events
    }

    /// One `state` event per live cursor, as of `now`.
    fn snapshot(&mut self, now: Instant, at_ms: u64) -> Vec<Value> {
        let mut ids: Vec<(CursorKey, u64)> = self
            .ids
            .iter()
            .map(|(key, id)| (key.clone(), *id))
            .collect();
        ids.sort_by_key(|(_, id)| *id);
        let mut events = Vec::with_capacity(ids.len());
        for (key, id) in ids {
            let Some(shown) = self.model.cursor(&key).map(Shown::of) else {
                continue;
            };
            let track = self.model.current(&key, now);
            let look = self.model.look(&key);
            events.push(state_event(id, at_ms, &shown, look, track.as_ref()));
        }
        events
    }
}

fn state_event(
    id: u64,
    at_ms: u64,
    shown: &Shown,
    look: Option<crate::pose_stream::PoseLook>,
    track: Option<&PoseTrack>,
) -> Value {
    json!({
        "type": "state",
        "cursor": id,
        "at_ms": at_ms,
        "label": shown.label,
        "label_visible": shown.label_visible,
        "window_id": shown.window_id,
        "enabled": shown.enabled,
        "pressed": shown.pressed,
        "look": look.map(|look| look.to_value()),
        "track": track.map(track_value),
    })
}

fn track_value(track: &PoseTrack) -> Value {
    let mut value = track.to_value();
    value["release"] = json!(track.release.map(|t| round(t, 4)));
    value
}

fn round(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale).round() / scale
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CursorAction, DeliveryModifier, TargetModifier};
    use std::time::Duration;

    const KEY: &str = "__cua_runtime_r1:run-7-private";

    fn cmd(key: &str, cmd: OverlayCommand) -> OverlayMsg {
        OverlayMsg::Cmd(KeyedOverlayCommand {
            key: key.to_owned(),
            cmd,
        })
    }

    fn move_to(x: f64, y: f64) -> OverlayCommand {
        OverlayCommand::MoveTo {
            x,
            y,
            end_heading_radians: std::f64::consts::FRAC_PI_4,
            target: None,
        }
    }

    fn types(events: &[Value]) -> Vec<&str> {
        events
            .iter()
            .map(|event| event["type"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn a_new_cursor_is_announced_whole_under_an_opaque_number() {
        let mut feed = Feed::new(CursorConfig::default());
        let t0 = Instant::now();
        let events = feed.apply(
            &cmd(KEY, OverlayCommand::SetSessionLabel("Research run".into())),
            t0,
            1_000,
        );
        assert_eq!(types(&events), ["state"]);
        assert_eq!(events[0]["cursor"], 1);
        assert_eq!(events[0]["label"], "Research run");
        assert_eq!(events[0]["at_ms"], 1_000);
        assert!(events[0]["track"].is_null(), "not placed yet");

        // A second session gets the next number.
        let other = feed.apply(&cmd("default", move_to(10.0, 10.0)), t0, 1_001);
        assert_eq!(types(&other), ["state", "move"]);
        assert_eq!(other[0]["cursor"], 2);
    }

    #[test]
    fn a_move_is_a_track_that_lands_the_hotspot_on_the_target() {
        let mut feed = Feed::new(CursorConfig::default());
        let t0 = Instant::now();
        feed.apply(&cmd(KEY, OverlayCommand::SetEnabled(true)), t0, 1_000);
        let events = feed.apply(&cmd(KEY, move_to(400.0, 300.0)), t0, 2_000);
        assert_eq!(types(&events), ["move"]);
        let track = &events[0]["track"];
        assert_eq!(events[0]["at_ms"], 2_000);
        let samples = track["samples"].as_array().unwrap();
        assert!(samples.len() > 2, "a glide, not a snap: {track}");
        let last = samples.last().unwrap();
        assert!((last[1].as_f64().unwrap() - 400.0).abs() < 0.5, "{last}");
        assert!((last[2].as_f64().unwrap() - 300.0).abs() < 0.5, "{last}");
        assert!(track["arrival"].as_f64().unwrap() > 0.0);
        assert!(track["release"].as_f64().is_some());
        assert_eq!(track["rest"].as_array().unwrap().len(), 3);

        let snap = feed.apply(
            &cmd(
                KEY,
                OverlayCommand::SnapTo {
                    x: 50.0,
                    y: 60.0,
                    heading_radians: None,
                },
            ),
            t0 + Duration::from_secs(3),
            5_000,
        );
        assert_eq!(types(&snap), ["move"]);
        assert_eq!(snap[0]["track"]["samples"].as_array().unwrap().len(), 1);
        assert!(snap[0]["track"]["arrival"].is_null());
    }

    #[test]
    fn window_label_press_and_actions_are_reported_once_per_change() {
        let mut feed = Feed::new(CursorConfig::default());
        let t0 = Instant::now();
        feed.apply(&cmd(KEY, OverlayCommand::SetEnabled(true)), t0, 1);
        let pin = feed.apply(&cmd(KEY, OverlayCommand::PinAbove(77)), t0, 2);
        assert_eq!(types(&pin), ["window"]);
        assert_eq!(pin[0]["window_id"], 77);
        assert!(feed
            .apply(&cmd(KEY, OverlayCommand::PinAbove(77)), t0, 3)
            .is_empty());
        let unpin = feed.apply(&cmd(KEY, OverlayCommand::Unpin), t0, 4);
        assert!(unpin[0]["window_id"].is_null());

        let label = feed.apply(
            &cmd(KEY, OverlayCommand::SetSessionLabel("Run 7".into())),
            t0,
            5,
        );
        assert_eq!(types(&label), ["label"]);
        assert_eq!(label[0]["label"], "Run 7");
        assert_eq!(label[0]["visible"], true);

        let press = feed.apply(&cmd(KEY, OverlayCommand::SetPressed(true)), t0, 6);
        assert!(types(&press).contains(&"press"));

        let begin = feed.apply(
            &cmd(
                KEY,
                OverlayCommand::BeginAction {
                    action: CursorAction::Click,
                    delivery: Some(DeliveryModifier::Background),
                    target: Some(TargetModifier::Ax),
                },
            ),
            t0,
            7,
        );
        assert_eq!(types(&begin), ["action"]);
        assert_eq!(begin[0]["phase"], "begin");
        assert_eq!(begin[0]["action"], "click");
        assert_eq!(begin[0]["delivery"], "background");
        assert_eq!(begin[0]["target"], "ax");
        let end = feed.apply(
            &cmd(KEY, OverlayCommand::EndAction(CursorAction::Click)),
            t0,
            8,
        );
        assert_eq!(end[0]["phase"], "end");
    }

    #[test]
    fn input_content_and_private_session_keys_never_leave_the_feed() {
        let mut feed = Feed::new(CursorConfig::default());
        let t0 = Instant::now();
        let mut lines = Vec::new();
        for command in [
            OverlayCommand::SetSessionLabel("Research run".into()),
            move_to(120.0, 80.0),
            OverlayCommand::ShowKeyCombo(vec!["cmd".into(), "v".into()]),
            OverlayCommand::ClickPulse { x: 120.0, y: 80.0 },
            OverlayCommand::PinAbove(9),
        ] {
            lines.extend(feed.apply(&cmd(KEY, command), t0, 1));
        }
        lines.extend(feed.snapshot(t0, 2));
        let text: String = lines.iter().map(Value::to_string).collect();
        assert!(!text.contains("__cua_runtime"), "{text}");
        assert!(!text.contains("run-7-private"), "{text}");
        assert!(!text.contains("\"cmd\""), "key names leaked: {text}");
        assert!(!types(&lines).contains(&"keys"));
    }

    #[test]
    fn an_ended_session_is_announced_and_then_silent() {
        let mut feed = Feed::new(CursorConfig::default());
        let t0 = Instant::now();
        feed.apply(&cmd(KEY, move_to(10.0, 10.0)), t0, 1);
        let ended = feed.apply(&OverlayMsg::Remove(KEY.into()), t0, 2);
        assert_eq!(types(&ended), ["ended"]);
        assert_eq!(ended[0]["cursor"], 1);
        assert!(feed.apply(&cmd(KEY, move_to(20.0, 20.0)), t0, 3).is_empty());
        assert!(feed.snapshot(t0, 4).is_empty());
    }

    #[test]
    fn a_late_subscriber_gets_the_rest_of_the_move_in_flight() {
        let mut feed = Feed::new(CursorConfig::default());
        let t0 = Instant::now();
        feed.apply(
            &cmd(KEY, OverlayCommand::SetSessionLabel("Run".into())),
            t0,
            1,
        );
        feed.apply(&cmd(KEY, OverlayCommand::PinAbove(5)), t0, 1);
        let moved = feed.apply(&cmd(KEY, move_to(900.0, 600.0)), t0, 1);
        let full = moved[0]["track"]["samples"].as_array().unwrap().len();

        let state = feed.snapshot(t0 + Duration::from_millis(50), 2);
        assert_eq!(types(&state), ["state"]);
        assert_eq!(state[0]["label"], "Run");
        assert_eq!(state[0]["window_id"], 5);
        let rest = state[0]["track"]["samples"].as_array().unwrap();
        assert!(rest.len() < full, "{} of {full}", rest.len());
        let last = rest.last().unwrap();
        assert!((last[1].as_f64().unwrap() - 900.0).abs() < 0.5, "{last}");

        // Long after the move: one resting sample at the target.
        let later = feed.snapshot(t0 + Duration::from_secs(30), 3);
        let still = later[0]["track"]["samples"].as_array().unwrap();
        assert_eq!(still.len(), 1);
        assert!((still[0][1].as_f64().unwrap() - 900.0).abs() < 0.5);
    }

    #[test]
    fn subscribers_receive_state_then_live_events_through_the_thread() {
        start(CursorConfig::default());
        mirror(&cmd("feed-test-a", OverlayCommand::PinAbove(41)));
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let sink_tx = tx.clone();
        assert!(subscribe(Box::new(move |line: &str| sink_tx
            .send(line.to_owned())
            .is_ok())));
        mirror(&cmd("feed-test-a", move_to(300.0, 200.0)));
        let mut seen = Vec::new();
        while !seen.iter().any(|line: &String| line.contains("\"move\"")) {
            let line = rx
                .recv_timeout(Duration::from_secs(5))
                .expect("feed event within 5 s");
            seen.push(line);
        }
        let first: Value = serde_json::from_str(&seen[0]).unwrap();
        assert_eq!(first["type"], "state", "{seen:?}");
        assert_eq!(first["window_id"], 41);
    }
}
