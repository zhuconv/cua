// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! The person's side of a window an agent operates: the daemon methods a
//! viewer uses to watch it, take it over and hand it back (rules in
//! [`cua_driver_core::human_control`]).
//!
//! They exist on the daemon socket only, like `cursor_feed`: no MCP tool or
//! argument reaches them, so an agent cannot speak as the person through its
//! own connection. The socket admits only this user's processes, and the
//! methods grant nothing an agent's `call` lacks: every call passes the same
//! authorization, and a click must name the capture of the frame the person
//! saw (`click` with `capture_id`), admitted and mapped onto the screen by the
//! same capture binding and window frame as an agent's capture-bound click.
//! A stale or resized frame is refused, never re-aimed at where the window is
//! now.
//!
//! * `control_state`: the windows a person holds.
//! * `human_touch`, `human_take`, `human_continue`, `human_release`, with
//!   `{pid, window_id}`: the person touched the window, took it over, let the
//!   agent go on, or handed it back.
//! * `human_watch`, with `{pid, window_id, seconds}`: the person is watching
//!   that window for the next `seconds` (default 5, at most 30, 0 ends it).
//!   Agent cursors above it stay in sight between actions instead of fading
//!   ([`cursor_overlay::watched`]); a watcher renews it while it watches. It
//!   takes nothing over and starts no session.
//! * `human_call`, with `{name, args}`: one tool call as the person, in this
//!   connection's own session and marked human-origin, so no agent cursor is
//!   drawn for it and the cursor feed never sees it. `get_window_state` reads
//!   the frames the person sees; `click`, `scroll`, `type_text`, `press_key`
//!   and `hotkey` are their input, and input takes the window over. The
//!   result goes back on this connection only.

use std::sync::Arc;

use cua_driver_core::daemon::{DaemonRequest, DaemonResponse};
use cua_driver_core::human_control::{HeldView, WindowRef, CONTROL};
use serde_json::{json, Map, Value};

use crate::sdk_adapter::SdkAdapter;

const METHODS: &[&str] = &[
    "control_state",
    "human_touch",
    "human_take",
    "human_continue",
    "human_release",
    "human_allow_foreground",
    "human_deny_foreground",
    "human_watch",
    "human_call",
    "return_window",
    "agent_windows",
    "agent_done",
];

/// What the person can do through a viewer: read the window, and use it.
const HUMAN_TOOLS: &[&str] = &[
    "get_window_state",
    "click",
    "scroll",
    "type_text",
    "press_key",
    "hotkey",
];

/// Arguments a person's call never carries: the window is named by pid and
/// window_id, points are pixels of the person's own frame, and the session is
/// the connection's.
const REFUSED_ARGS: &[&str] = &[
    "target",
    "scope",
    "session",
    "element_token",
    "element_index",
    "from_zoom",
    "debug_image_out",
];

const USAGE: i32 = 64;
const DATA: i32 = 65;

pub(crate) fn is_method(method: &str) -> bool {
    METHODS.contains(&method)
}

/// The person behind one viewer connection: their session, minted on first
/// use and ended with the connection.
#[derive(Default)]
pub(crate) struct Person {
    session: Option<String>,
    /// Windows this connection touched, took or used: theirs until handed
    /// back, or until the connection closes.
    windows: Vec<WindowRef>,
}

impl Person {
    fn session(&mut self) -> String {
        self.session
            .get_or_insert_with(|| format!("human-{}", uuid::Uuid::new_v4()))
            .clone()
    }

    /// Whether this connection has acted as the person yet.
    pub(crate) fn is_bound(&self) -> bool {
        self.session.is_some()
    }

    fn mark(&mut self, window: WindowRef) {
        if !self.windows.contains(&window) {
            self.windows.push(window);
        }
    }

    /// The connection closed: hand back what the person held, and end their
    /// session.
    pub(crate) fn close(self, sdk: &SdkAdapter) {
        for window in self.windows {
            CONTROL.person_left(window);
        }
        if let Some(session) = self.session {
            sdk.end_transport_sessions(&session);
        }
    }
}

pub(crate) async fn handle(
    sdk: &Arc<SdkAdapter>,
    person: &mut Person,
    req: DaemonRequest,
) -> DaemonResponse {
    let args = req.args.unwrap_or(Value::Null);
    match req.method.as_str() {
        "control_state" => DaemonResponse::ok(json!({ "held": CONTROL.views() })),
        "human_touch" => with_window(&args, |window| {
            person.mark(window);
            held(Some(CONTROL.touch(window)))
        }),
        "human_take" => with_window(&args, |window| {
            person.mark(window);
            held(Some(CONTROL.take(window)))
        }),
        "human_continue" => with_window(&args, |window| match CONTROL.let_agent_continue(window) {
            Ok(()) => held(None),
            Err(why) => DaemonResponse::err(why, DATA),
        }),
        "human_release" => with_window(&args, |window| held(CONTROL.release(window))),
        // The person's answer to an agent that handed a window off to work in
        // front of its app (reason `foreground`): yes or no, until its turn ends.
        method @ ("human_allow_foreground" | "human_deny_foreground") => {
            let allow = method == "human_allow_foreground";
            with_window(&args, |window| match CONTROL.decide_foreground(window, allow) {
                Ok(view) => held(view),
                Err(why) => DaemonResponse::err(why, DATA),
            })
        }
        "human_watch" => with_window(&args, |window| match watch_lease(&args) {
            Ok(lease) => DaemonResponse::ok(json!({
                "watching": cursor_overlay::watched::hold(window.window_id, lease),
            })),
            Err(why) => DaemonResponse::err(why, DATA),
        }),
        "human_call" => human_call(sdk, person, req.name, args).await,
        "return_window" => match args.as_object().and_then(window_of) {
            Some(window) => {
                let only_if_moved = args
                    .get("only_if_moved")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                return_window(window, only_if_moved).await
            }
            None => DaemonResponse::err("name the window with pid and window_id", DATA),
        },
        // Where each agent works now, with the tag its proxy's starter gave it
        // (Deskmate tags each task's agent, whatever tools it calls).
        "agent_windows" => DaemonResponse::ok(json!({ "windows": CONTROL.agent_windows() })),
        "agent_done" => match args
            .get("tag")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|tag| !tag.is_empty())
        {
            Some(tag) => agent_done(tag.to_owned()).await,
            None => DaemonResponse::err("agent_done: name the agent's tag", DATA),
        },
        other => DaemonResponse::err(format!("Unknown method: {other}"), USAGE),
    }
}

/// The agent's turn is over: put a window that keep_visible enlarged for it back
/// where it was. With `only_if_moved`, the person hands the window back after a
/// takeover instead: it stays enlarged unless they moved or resized it, and then
/// the agent's next read enlarges it again from their frame. `returned` says what
/// happened, null when no session held it.
async fn return_window(window: WindowRef, only_if_moved: bool) -> DaemonResponse {
    #[cfg(target_os = "macos")]
    {
        let (Ok(pid), Ok(window_id)) = (i32::try_from(window.pid), u32::try_from(window.window_id))
        else {
            return DaemonResponse::err("pid or window_id is out of range", DATA);
        };
        match tokio::task::spawn_blocking(move || {
            if only_if_moved {
                platform_macos::keep_visible::let_go_if_moved(pid, window_id)
            } else {
                platform_macos::keep_visible::give_back(pid, window_id)
            }
        })
        .await
        {
            Ok(returned) => DaemonResponse::ok(json!({ "returned": returned })),
            Err(error) => DaemonResponse::err(format!("return_window failed: {error}"), DATA),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (window, only_if_moved);
        DaemonResponse::ok(json!({ "returned": null }))
    }
}

/// The turn of the agent tagged `tag` is over (the viewer says so): its
/// windows stop counting as an agent's, so the person's input there pauses
/// nothing, and each window enlarged for it goes back where it was.
async fn agent_done(tag: String) -> DaemonResponse {
    let connections = CONTROL.agent_done(&tag);
    #[cfg(target_os = "macos")]
    let returned: Vec<Value> = {
        let ended = connections.clone();
        tokio::task::spawn_blocking(move || {
            platform_macos::keep_visible::give_back_where(|transport| {
                ended.iter().any(|ended| ended == transport)
            })
        })
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|(pid, window_id, outcome)| json!({ "pid": pid, "window_id": window_id, "returned": outcome }))
        .collect()
    };
    #[cfg(not(target_os = "macos"))]
    let returned: Vec<Value> = Vec::new();
    DaemonResponse::ok(json!({ "connections": connections.len(), "returned": returned }))
}

/// How long a `human_watch` keeps the window watched.
fn watch_lease(args: &Value) -> Result<std::time::Duration, String> {
    match args.get("seconds") {
        None | Some(Value::Null) => Ok(std::time::Duration::from_secs(5)),
        Some(value) => value
            .as_f64()
            .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
            .map(|seconds| std::time::Duration::from_secs_f64(seconds.min(30.0)))
            .ok_or_else(|| "human_watch: `seconds` is a number from 0 to 30".to_owned()),
    }
}

fn held(view: Option<HeldView>) -> DaemonResponse {
    DaemonResponse::ok(json!({ "window": view, "held": CONTROL.views() }))
}

fn window_of(args: &Map<String, Value>) -> Option<WindowRef> {
    Some(WindowRef {
        pid: args
            .get("pid")
            .and_then(Value::as_i64)
            .filter(|pid| *pid > 0)?,
        window_id: args.get("window_id").and_then(Value::as_u64)?,
    })
}

fn with_window(args: &Value, act: impl FnOnce(WindowRef) -> DaemonResponse) -> DaemonResponse {
    match args.as_object().and_then(window_of) {
        Some(window) => act(window),
        None => DaemonResponse::err("name the person's window with pid and window_id", DATA),
    }
}

/// Check one person's call before it runs. `Ok` carries the window it names.
fn admit_person_call(name: &str, args: &Map<String, Value>) -> Result<WindowRef, String> {
    if !HUMAN_TOOLS.contains(&name) {
        return Err(format!(
            "human_call runs only {}; `{name}` is not one",
            HUMAN_TOOLS.join(", ")
        ));
    }
    if let Some(key) = REFUSED_ARGS.iter().find(|key| args.contains_key(**key)) {
        return Err(format!(
            "human_call does not take `{key}`: name the window with pid and window_id, and point \
             with x,y on the person's own frame"
        ));
    }
    let window = window_of(args).ok_or_else(|| {
        "human_call needs the pid and window_id of the person's window".to_owned()
    })?;
    if args.get("delivery_mode").and_then(Value::as_str) == Some("foreground") {
        return Err(
            "a person's input is delivered in the background: the window stays where it is"
                .to_owned(),
        );
    }
    if name == "click"
        && !(args.get("capture_id").and_then(Value::as_str).is_some()
            && args.get("x").is_some_and(Value::is_number)
            && args.get("y").is_some_and(Value::is_number))
    {
        return Err(
            "a person's click carries the capture_id of the frame they clicked, with x,y on it"
                .to_owned(),
        );
    }
    Ok(window)
}

async fn human_call(
    sdk: &Arc<SdkAdapter>,
    person: &mut Person,
    name: Option<String>,
    args: Value,
) -> DaemonResponse {
    if let Some(refusal) = sdk.permissions_pending_result() {
        return DaemonResponse::ok(refusal);
    }
    let name = name.unwrap_or_default();
    let Value::Object(object) = args else {
        return DaemonResponse::err("human_call args must be an object", DATA);
    };
    let window = match admit_person_call(&name, &object) {
        Ok(window) => window,
        Err(why) => return DaemonResponse::err(why, DATA),
    };
    if name != "get_window_state" {
        // Using the window is taking it over (zenius: operating answers the
        // question). The agent's action already running finishes.
        person.mark(window);
        CONTROL.take(window);
    }
    let mut args = Value::Object(object);
    cua_driver_core::tool_args::sanitize_reserved_args(&mut args);
    let session = person.session();
    cua_driver_core::tool_args::apply_session_identity(&mut args, Some(&session));
    args[cua_driver_core::agent_cursor::INPUT_ORIGIN_ARG] = json!("human");
    match sdk.invoke_raw(&name, args).await {
        Ok(result) => DaemonResponse::ok(result),
        Err(error) => DaemonResponse::err(error, 1),
    }
}

/// How long after an agent's last call its window counts as in use, when no
/// enlarged frame says its turn still runs (thinking between calls rarely
/// lasts this).
#[cfg(target_os = "macos")]
const IN_USE_FOR: std::time::Duration = std::time::Duration::from_secs(60);

/// Starts watching for the person's own presses on the windows agents work in
/// (once per process). Using one asks whether the person is taking it over:
/// the agent's next action waits, as after a viewer's `human_touch`, and each
/// further press starts the wait over. Unanswered, the agent goes on once they
/// stop for the question's wait.
///
/// Using means pressing on what the window shows, scrolling it, or typing into
/// it. Handling the window does not count: pressing its title bar, an empty
/// toolbar or a window button, dragging or sizing it (a press that turns into
/// one lets its question go), or leaving it with a shortcut (Command-Tab).
#[cfg(target_os = "macos")]
pub(crate) fn watch_person_input() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let spawned = std::thread::Builder::new()
            .name("person-input".into())
            .spawn(person_input_loop);
        if let Err(error) = spawned {
            eprintln!("cua-driver: could not watch for the person's input: {error}");
        }
    });
}

/// A press that asked the question, while its button is down: if its window
/// moves or changes size meanwhile, the press was dragging it.
#[cfg(target_os = "macos")]
struct HeldPress {
    window: WindowRef,
    frame: [f64; 4],
    at: std::time::Instant,
}

/// A key typed with Command held: it counts once Command is up, if its window
/// is still the one in front then.
#[cfg(target_os = "macos")]
struct Shortcut {
    window: WindowRef,
    at: std::time::Instant,
    up: Option<std::time::Instant>,
}

#[cfg(target_os = "macos")]
fn same_frame(a: &[f64; 4], b: &[f64; 4]) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() <= 1.0)
}

#[cfg(target_os = "macos")]
fn window_ref(pid: i32, window_id: u32) -> WindowRef {
    WindowRef {
        pid: pid.into(),
        window_id: window_id.into(),
    }
}

#[cfg(target_os = "macos")]
fn native(window: WindowRef) -> Option<(i32, u32)> {
    Some((i32::try_from(window.pid).ok()?, u32::try_from(window.window_id).ok()?))
}

#[cfg(target_os = "macos")]
fn person_input_loop() {
    use platform_macos::person_input::{
        command_down, focus_elsewhere, key_window, left_button_down, pointer, spot_at,
        window_frame, window_under, PressKind, PressWatch, Spot,
    };
    use std::collections::HashMap;
    use std::time::{Duration, Instant};
    const ACTIVE_POLL: Duration = Duration::from_millis(100);
    const IDLE_POLL: Duration = Duration::from_millis(300);
    // Longest a held press is watched for dragging its window.
    const LONGEST_PRESS: Duration = Duration::from_secs(30);
    // Longest a shortcut waits for Command to come up.
    const LONGEST_SHORTCUT: Duration = Duration::from_secs(5);
    // After Command comes up, the time an app switch takes to show.
    const SWITCH_SETTLES: Duration = Duration::from_millis(150);

    let mut presses = PressWatch::new();
    // Each agent window's frame at the last look: a press on one that has
    // moved since is dragging it.
    let mut frames: HashMap<WindowRef, [f64; 4]> = HashMap::new();
    let mut held_press: Option<HeldPress> = None;
    let mut shortcut: Option<Shortcut> = None;
    loop {
        let in_use = windows_in_use();
        if in_use.is_empty() {
            presses.skip();
            frames.clear();
            held_press = None;
            shortcut = None;
            std::thread::sleep(IDLE_POLL);
            continue;
        }
        let now = Instant::now();

        if let Some(press) = &held_press {
            let moved = native(press.window)
                .and_then(|(_, window_id)| window_frame(window_id))
                .is_some_and(|frame| !same_frame(&frame, &press.frame));
            if moved {
                if CONTROL.let_agent_continue(press.window).is_ok() {
                    eprintln!(
                        "cua-driver: the person dragged window {} instead of using it; its agent goes on",
                        press.window.window_id
                    );
                }
                held_press = None;
            } else if !left_button_down() || now.duration_since(press.at) > LONGEST_PRESS {
                held_press = None;
            }
        }

        if let Some(key) = &mut shortcut {
            if !command_down() || now.duration_since(key.at) > LONGEST_SHORTCUT {
                let up = *key.up.get_or_insert(now);
                if now.duration_since(up) >= SWITCH_SETTLES {
                    let window = key.window;
                    shortcut = None;
                    let still_in_front = native(window).is_some_and(|(pid, window_id)| {
                        key_window(&[(pid, window_id)]) == Some((pid, window_id))
                            && !focus_elsewhere(pid)
                    });
                    if still_in_front && in_use.contains(&window) && CONTROL.person_input(window) {
                        eprintln!(
                            "cua-driver: the person typed into window {}; its agent waits for their answer",
                            window.window_id
                        );
                    }
                }
            }
        }

        for kind in presses.poll() {
            match kind {
                PressKind::Mouse | PressKind::Scroll => {
                    let Some((x, y)) = pointer() else { continue };
                    let Some((pid, window_id)) = window_under(x, y) else {
                        continue;
                    };
                    let window = window_ref(pid, window_id);
                    if !in_use.contains(&window) {
                        continue;
                    }
                    let frame = window_frame(window_id);
                    let dragging = kind == PressKind::Mouse
                        && frame.is_some_and(|now| {
                            frames.get(&window).is_some_and(|before| !same_frame(&now, before))
                        });
                    if dragging || spot_at(pid, x, y) == Some(Spot::Frame) {
                        continue;
                    }
                    let opened = !CONTROL.asking_on(window);
                    if CONTROL.person_input(window) {
                        eprintln!(
                            "cua-driver: the person used window {window_id} (pid {pid}) by {kind:?}; its agent waits for their answer"
                        );
                        if kind == PressKind::Mouse && opened && left_button_down() {
                            if let Some(frame) = frame {
                                held_press = Some(HeldPress { window, frame, at: now });
                            }
                        }
                    }
                }
                PressKind::Key => {
                    let candidates: Vec<(i32, u32)> =
                        in_use.iter().copied().filter_map(native).collect();
                    let Some((pid, window_id)) = key_window(&candidates) else {
                        continue;
                    };
                    if focus_elsewhere(pid) {
                        continue;
                    }
                    let window = window_ref(pid, window_id);
                    if command_down() {
                        shortcut = Some(Shortcut { window, at: now, up: None });
                    } else if CONTROL.person_input(window) {
                        eprintln!(
                            "cua-driver: the person typed into window {window_id} (pid {pid}); its agent waits for their answer"
                        );
                    }
                }
            }
        }

        frames = in_use
            .iter()
            .filter_map(|&window| Some((window, window_frame(native(window)?.1)?)))
            .collect();
        std::thread::sleep(ACTIVE_POLL);
    }
}

/// The window each agent works in now: its last one, while it called a tool
/// there lately or its turn still runs there (the window is still enlarged
/// for it).
#[cfg(target_os = "macos")]
fn windows_in_use() -> Vec<WindowRef> {
    let lent: Vec<WindowRef> = platform_macos::keep_visible::lent_windows()
        .into_iter()
        .map(|(pid, window_id)| WindowRef {
            pid: pid.into(),
            window_id: window_id.into(),
        })
        .collect();
    CONTROL.windows_in_use(IN_USE_FOR, |window| lent.contains(window))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn a_person_clicks_only_on_the_frame_they_saw() {
        let window = admit_person_call(
            "click",
            &object(
                json!({"pid": 7, "window_id": 9, "capture_id": "capture_ab_01", "x": 3, "y": 4}),
            ),
        )
        .unwrap();
        assert_eq!(
            window,
            WindowRef {
                pid: 7,
                window_id: 9
            }
        );

        for (args, why) in [
            (
                json!({"pid": 7, "window_id": 9, "x": 3, "y": 4}),
                "capture_id",
            ),
            (
                json!({"pid": 7, "window_id": 9, "capture_id": "capture_ab_01"}),
                "capture_id",
            ),
            (
                json!({"pid": 7, "capture_id": "c", "x": 3, "y": 4}),
                "pid and window_id",
            ),
            (
                json!({"pid": 7, "window_id": 9, "element_token": "s1:4"}),
                "element_token",
            ),
            (
                json!({"pid": 7, "window_id": 9, "session": "agent-1", "capture_id": "c", "x": 1, "y": 1}),
                "session",
            ),
            (
                json!({"target": {"kind": "window", "pid": 7, "window_id": 9}}),
                "target",
            ),
            (
                json!({"pid": 7, "window_id": 9, "capture_id": "c", "x": 1, "y": 1, "delivery_mode": "foreground"}),
                "background",
            ),
        ] {
            let error = admit_person_call("click", &object(args.clone())).unwrap_err();
            assert!(error.contains(why), "{args}: {error}");
        }
    }

    #[test]
    fn a_watch_lease_defaults_caps_and_ends() {
        use std::time::Duration;
        assert_eq!(watch_lease(&json!({})).unwrap(), Duration::from_secs(5));
        assert_eq!(watch_lease(&json!({"seconds": 3})).unwrap(), Duration::from_secs(3));
        assert_eq!(watch_lease(&json!({"seconds": 600})).unwrap(), Duration::from_secs(30));
        assert_eq!(watch_lease(&json!({"seconds": 0})).unwrap(), Duration::ZERO);
        for bad in [json!({"seconds": -1}), json!({"seconds": "5"})] {
            assert!(watch_lease(&bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn giving_back_or_handing_back_a_window_no_agent_holds_returns_null() {
        for only_if_moved in [false, true] {
            let response = return_window(
                WindowRef {
                    pid: 1,
                    window_id: 987_656,
                },
                only_if_moved,
            )
            .await;
            assert!(response.ok, "{:?}", response.error);
            assert_eq!(response.result, Some(json!({ "returned": null })));
        }
    }

    #[test]
    fn a_person_reads_and_types_but_runs_no_other_tool() {
        assert!(admit_person_call(
            "get_window_state",
            &object(json!({"pid": 7, "window_id": 9, "display_only": true, "include_accessibility_tree": false}))
        )
        .is_ok());
        assert!(admit_person_call(
            "type_text",
            &object(json!({"pid": 7, "window_id": 9, "text": "hello"}))
        )
        .is_ok());
        for tool in [
            "run_script",
            "launch_app",
            "kill_app",
            "clipboard_read",
            "drag",
        ] {
            let error =
                admit_person_call(tool, &object(json!({"pid": 7, "window_id": 9}))).unwrap_err();
            assert!(error.contains("runs only"), "{tool}: {error}");
        }
    }
}
