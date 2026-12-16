// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! Who operates a window an agent is working in: the agent, or the person
//! watching it.
//!
//! A viewer that mirrors an agent's window can relay the person's own input
//! to that window through the daemon, marked human-origin and run in the
//! viewer's own session. This module keeps the resulting control state and
//! the gate every agent call passes at the registry's dispatch boundary
//! ([`ControlState::admit`]). The rules follow zenius' user-control
//! semantics:
//!
//! * The person's first touch of a watched window ([`ControlState::touch`])
//!   pauses the agent's *next* action on it for up to [`ASK_WINDOW`] while the
//!   viewer asks whether they are taking over. The action already running is
//!   never interrupted.
//! * Taking over ([`ControlState::take`]: answering yes, or relaying any
//!   input) refuses every later agent call on that window, and every call of
//!   the agent sessions that were operating it, with [`USER_IN_CONTROL`].
//!   Nothing is queued, and the refusal tells the agent not to retry or route
//!   around it.
//! * Letting the agent continue ([`ControlState::let_agent_continue`]), or
//!   leaving the question unanswered, lets the paused action run.
//! * The agent can hand the window to the person itself
//!   ([`ControlState::hand_off`], with a message and a reason).
//! * Handing back takes two steps: the person releases the window
//!   ([`ControlState::release`]), then each agent session it stopped claims it
//!   again ([`ControlState::claim`]). Nothing times out by itself.
//! * Nothing the person does reaches the agent: their calls run in the
//!   viewer's session, and refusals and claims name the window only.
//!
//! A session works in the window it last called a tool on, a call that names
//! its element only by `element_token` counting at the token's window. A
//! lookup that searches several windows of an app for an element makes only
//! one of them the agent's ([`search`]).

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// Tokio's clock, so a paused test runtime drives the question's deadline.
use tokio::time::Instant;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::protocol::ToolResult;
use crate::tool::{Tool, ToolDef};

/// Refusal code of an agent call stopped because the person holds the window.
pub const USER_IN_CONTROL: &str = "user_in_control";

/// How long the person's first touch pauses the agent's next action while the
/// viewer asks whether they are taking over.
pub const ASK_WINDOW: Duration = Duration::from_secs(10);

/// Longest message an agent can leave the person with [`HandOffTool`].
pub const MAX_MESSAGE_CHARS: usize = 500;

/// Sessions whose last window is remembered, so a takeover knows whom it
/// stops; the oldest is forgotten first.
const MAX_TRACKED_SESSIONS: usize = 512;

/// Longest tag kept for an MCP connection (Deskmate's are short ids).
const MAX_TAG_CHARS: usize = 128;

/// Tools an agent may still call while the person holds its window: they
/// neither act on a window nor show one.
const ALWAYS_ALLOWED: &[&str] = &[
    "claim_control",
    "hand_off",
    "start_session",
    "get_session",
    "list_sessions",
    "end_session",
    "get_config",
    "get_guide",
    "check_permissions",
    "check_for_update",
    "health_report",
    "get_screen_size",
    "get_agent_cursor_state",
    "set_agent_cursor_badge",
    "set_agent_cursor_enabled",
    "set_agent_cursor_motion",
    "set_agent_cursor_theme",
    "list_apps",
    "list_windows",
];

/// The process-wide control state the registry gate and the daemon share.
pub static CONTROL: LazyLock<ControlState> = LazyLock::new(ControlState::new);

/// One window: the process that owns it and its window id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WindowRef {
    pub pid: i64,
    pub window_id: u64,
}

/// Why an agent hands a window to the person (zenius' four reasons).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandOffReason {
    /// A password, code or passkey the agent was not given.
    SignIn,
    /// Paying, or sharing beyond the user's own accounts.
    Irreversible,
    /// A CAPTCHA or another check that a human is present.
    HumanCheck,
    /// Working in front of the person: bringing a window to the front, or
    /// input that moves their pointer. A Deskmate task's agent asks this way,
    /// and the person allows it or not ([`ControlState::decide_foreground`]).
    Foreground,
    /// Any other step only the person can do.
    Other,
}

impl HandOffReason {
    pub const NAMES: [&'static str; 5] =
        ["sign_in", "irreversible", "human_check", "foreground", "other"];

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "sign_in" => Some(Self::SignIn),
            "irreversible" => Some(Self::Irreversible),
            "human_check" => Some(Self::HumanCheck),
            "foreground" => Some(Self::Foreground),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

/// The code of a refusal for working in front without the person's yes.
pub const FOREGROUND_NEEDS_YES: &str = "foreground_needs_yes";

/// The argument an agent outside a Deskmate task (one in a terminal) sets on a
/// call once the user said yes, in its own chat, to that step in front of
/// them. A Deskmate task's agent is answered in Deskmate instead, and the
/// argument changes nothing for it.
pub const FOREGROUND_YES_ARG: &str = "user_allowed_foreground";

/// Input tools that act on the desktop itself when aimed at it.
const DESKTOP_INPUT: &[&str] = &[
    "click",
    "double_click",
    "right_click",
    "type_text",
    "press_key",
    "hotkey",
    "scroll",
    "drag",
    "move_cursor",
];

/// Whether an agent call works in front of the person: it brings a window to
/// the front, sends input in the foreground (which moves their pointer and
/// raises the window), or sends input to the desktop itself.
pub fn is_foreground_call(tool: &str, args: &Value) -> bool {
    tool == "bring_to_front"
        || args
            .get("delivery_mode")
            .and_then(Value::as_str)
            .is_some_and(|mode| mode.trim().eq_ignore_ascii_case("foreground"))
        || (DESKTOP_INPUT.contains(&tool) && aims_at_desktop(args))
}

/// Input on the desktop: a typed desktop target, or `scope: "desktop"`.
/// Dispatch rewrites the first into the second before the gate runs
/// ([`crate::action_target::normalize_action_target`]), and a caller can send
/// the scope itself.
fn aims_at_desktop(args: &Value) -> bool {
    args.get("scope").and_then(Value::as_str) == Some("desktop")
        || args
            .get("target")
            .and_then(|target| target.get("kind"))
            .and_then(Value::as_str)
            == Some("desktop")
}

/// Whether `tool` takes [`FOREGROUND_YES_ARG`]: every tool a call in front of
/// the person can name, and the batch tools whose steps inherit it.
pub fn accepts_foreground_yes(tool: &str, schema: &Value) -> bool {
    tool == "bring_to_front"
        || tool == crate::batch_tools::RUN_STEPS_TOOL
        || tool == crate::script_tool::RUN_SCRIPT_TOOL
        || DESKTOP_INPUT.contains(&tool)
        || schema
            .get("properties")
            .and_then(|properties| properties.get("delivery_mode"))
            .is_some()
}

/// The JSON schema of [`FOREGROUND_YES_ARG`].
pub fn foreground_yes_schema() -> Value {
    json!({
        "type": "boolean",
        "description": "true only after the user said yes in chat to this step in front of them \
                        (bring_to_front, delivery_mode \"foreground\", input on the desktop: these \
                        move their pointer or keyboard focus). Being asked to do the task is not a \
                        yes. A Deskmate task's agent is answered in Deskmate instead."
    })
}

tokio::task_local! {
    /// The user's yes to working in front, carried by the call being
    /// dispatched, for the steps a batch tool dispatches inside it.
    static FOREGROUND_YES: bool;
}

/// Take [`FOREGROUND_YES_ARG`] off a call's arguments, so no platform tool
/// sees it: whether the call, or the call it runs inside, carries the yes.
pub fn take_foreground_yes(args: &mut Value) -> bool {
    let said = args
        .as_object_mut()
        .and_then(|arguments| arguments.remove(FOREGROUND_YES_ARG))
        == Some(Value::Bool(true));
    said || inherited_foreground_yes()
}

/// Run a tool's work with `yes` reaching the calls it dispatches.
pub async fn with_foreground_yes<F: Future>(yes: bool, work: F) -> F::Output {
    FOREGROUND_YES.scope(yes, work).await
}

fn inherited_foreground_yes() -> bool {
    FOREGROUND_YES.try_with(|yes| *yes).unwrap_or(false)
}

fn says_user_allowed_foreground(args: &Value) -> bool {
    args.get(FOREGROUND_YES_ARG) == Some(&Value::Bool(true)) || inherited_foreground_yes()
}

/// Whether a connection is one agents reach the driver over: MCP (stdio or
/// HTTP) or the CLI's one-shot connection, as the session layer reads it off
/// the id.
fn is_agent_connection(transport: &str) -> bool {
    use crate::session::SessionClientKind;
    matches!(
        crate::session::infer_transport_metadata(transport).1,
        SessionClientKind::Mcp | SessionClientKind::Cli
    )
}

/// Why an agent call was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// The person took the window over.
    ManualTakeover,
    /// The agent handed the window to the person and they still have it.
    HandedOff,
    /// The person handed the window back; the session has not claimed it yet.
    HandedBack,
    /// A Deskmate task's agent asked to work in front without the person's yes.
    ForegroundNeedsYes,
    /// The person said no to working in front of this app, for this turn.
    ForegroundRefused,
    /// An agent outside a Deskmate task asked to work in front without saying
    /// that the user allowed it.
    ForegroundAskUser,
}

impl StopReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ManualTakeover => "manual_takeover",
            Self::HandedOff => "handed_off",
            Self::HandedBack => "handed_back",
            Self::ForegroundNeedsYes => "needs_yes",
            Self::ForegroundRefused => "refused",
            Self::ForegroundAskUser => "ask_user",
        }
    }
}

/// An agent call the person's hold refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stop {
    pub reason: StopReason,
    pub window: WindowRef,
}

impl Stop {
    /// The refusal the agent sees. It names the window, never what the person
    /// did there.
    pub fn into_result(self, public_label: Option<&str>) -> ToolResult {
        let WindowRef { pid, window_id } = self.window;
        let claim = match public_label {
            Some(label) => format!("call claim_control with session '{label}'"),
            None => "call claim_control".to_owned(),
        };
        let message = match self.reason {
            StopReason::ManualTakeover => format!(
                "The person watching you took control of window {window_id} (pid {pid}). Stop here: \
                 do not retry, and do not reach the window another way. Tell the user you are \
                 waiting for them; once they hand it back, {claim}, then read the window again."
            ),
            StopReason::HandedOff => format!(
                "You handed window {window_id} (pid {pid}) to the person watching you. Wait for \
                 them and do not act on it. Once they hand it back, {claim}, then read the window \
                 again."
            ),
            StopReason::HandedBack => format!(
                "The person handed window {window_id} (pid {pid}) back. {} once, then read the \
                 window again before acting: it may have changed while they had it.",
                capitalize(&claim)
            ),
            StopReason::ForegroundNeedsYes => format!(
                "Working in front of the user needs their yes in this task: bringing a window to \
                 the front, input with delivery_mode \"foreground\" and input on the desktop move \
                 their pointer and their windows. Keep to the background: element tokens, \
                 set_value, invoke_menu, delivery_mode \"background\". If only the front will do, \
                 call hand_off on window {window_id} (pid {pid}) with reason \"foreground\" and a \
                 message that says what you want to do there and why, then wait. If they allow it, \
                 they hand the window back: {claim}, then try again. If they don't, carry on in \
                 the background, or stop and tell them what you couldn't do."
            ),
            StopReason::ForegroundRefused => format!(
                "The user said no to working in front of pid {pid} for this turn. Carry on in the \
                 background, or stop and tell them what you couldn't do."
            ),
            StopReason::ForegroundAskUser => format!(
                "Working in front of the user needs their yes: bringing a window to the front, \
                 input with delivery_mode \"foreground\" and input on the desktop move their \
                 pointer and keyboard focus. Keep to the background first: element tokens, \
                 set_value, invoke_menu, and clicks or keys at a point in the window (pid, \
                 window_id, x, y) with delivery_mode \"background\", which leave their pointer \
                 alone. If only the front will do, stop and ask the user in chat: say what you \
                 would do in front of them and why, or tell them exactly what to click \
                 themselves. Being asked to do the task is not a yes. Only after they say yes, \
                 send this call again with \"{FOREGROUND_YES_ARG}\": true. Don't reach the front \
                 another way, such as open or osascript."
            ),
        };
        let code = match self.reason {
            StopReason::ForegroundNeedsYes
            | StopReason::ForegroundRefused
            | StopReason::ForegroundAskUser => FOREGROUND_NEEDS_YES,
            _ => USER_IN_CONTROL,
        };
        ToolResult::error(message.clone()).with_structured(json!({
            "status": "refused",
            "code": code,
            "reason": self.reason.as_str(),
            "pid": pid,
            "window_id": window_id,
            "refusal": { "code": code, "message": message },
        }))
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Holder {
    /// The person touched the window; the agent's next action waits for their
    /// answer until `until`.
    Asking { until: Instant },
    /// The person took the window over.
    Person,
    /// The agent handed the window to the person.
    HandedOff {
        message: String,
        reason: HandOffReason,
    },
    /// The person handed the window back; each stopped session must claim it.
    Released,
}

struct Held {
    window: WindowRef,
    holder: Holder,
    /// Agent sessions (cursor keys) this hold stops until each claims again.
    sessions: BTreeSet<String>,
    /// The tags of the connections that handed the window off: the agents the
    /// person's answer to a `foreground` hand-off is for. Kept here because
    /// the agent's turn usually ends while it waits, and with it the record of
    /// where its sessions worked.
    tags: BTreeSet<String>,
    since_ms: u64,
}

impl Held {
    fn covers(&self, target: Target) -> bool {
        target.pid == self.window.pid
            && target
                .window_id
                .map_or(true, |window_id| window_id == self.window.window_id)
    }

    fn view(&self, now: Instant) -> HeldView {
        let (state, message, reason, asks_until_ms) = match &self.holder {
            Holder::Asking { until } => (
                "asking",
                None,
                None,
                Some(
                    unix_ms()
                        .saturating_add(until.saturating_duration_since(now).as_millis() as u64),
                ),
            ),
            Holder::Person => ("person", None, None, None),
            Holder::HandedOff { message, reason } => {
                ("handed_off", Some(message.clone()), Some(*reason), None)
            }
            Holder::Released => ("released", None, None, None),
        };
        HeldView {
            pid: self.window.pid,
            window_id: self.window.window_id,
            state,
            message,
            reason,
            agents: self.sessions.len(),
            since_ms: self.since_ms,
            asks_until_ms,
        }
    }
}

/// A held window as the viewer sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HeldView {
    pub pid: i64,
    pub window_id: u64,
    /// `asking`, `person`, `handed_off` or `released`.
    pub state: &'static str,
    /// The agent's hand-off message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<HandOffReason>,
    /// Agent sessions this hold stops.
    pub agents: usize,
    /// When the current holder began, Unix milliseconds.
    pub since_ms: u64,
    /// When an unanswered question lets the agent continue.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asks_until_ms: Option<u64>,
}

/// Where an agent session works now, for the viewer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AgentWindowView {
    pub pid: i64,
    pub window_id: u64,
    /// The tag of the MCP connection its calls came through.
    pub tag: Option<String>,
    /// Milliseconds since its last call there.
    pub idle_ms: u64,
}

/// The window a call names: a pid, and a window id when it has one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Target {
    pid: i64,
    window_id: Option<u64>,
}

/// The window a call goes to: the `pid` and `window_id` it names, else the
/// window its `element_token` was read from (`token_window`, when the token
/// is current and of the named process), else just its `pid`.
fn target_of(args: &Value, token_window: Option<WindowRef>) -> Option<Target> {
    let pid = args.get("pid").and_then(Value::as_i64);
    match (
        pid,
        args.get("window_id").and_then(Value::as_u64),
        token_window,
    ) {
        (Some(pid), Some(window_id), _) => Some(Target {
            pid,
            window_id: Some(window_id),
        }),
        (pid, None, Some(token)) if pid.is_none_or(|pid| pid == token.pid) => Some(Target {
            pid: token.pid,
            window_id: Some(token.window_id),
        }),
        (pid, _, _) => pid.map(|pid| Target {
            pid,
            window_id: None,
        }),
    }
}

tokio::task_local! {
    /// The windows a lookup searches, set around each of its reads ([`search`]).
    static SEARCH: Search;
}

/// A lookup's read of one of the windows it searches.
struct Search {
    windows: Vec<WindowRef>,
    /// The gate found this read is not of the agent's window.
    passing: AtomicBool,
}

/// Run `read`, a lookup's read of one of `windows`, the windows it searches
/// for an element (an app's, frontmost first). Of several, only one counts as
/// a window the agent works in: the one its session last worked in if the
/// search covers it, else the first. The lookup only looks through the
/// others: reading one does not make it the session's window, and
/// [`read_in_passing`] tells the platform not to enlarge it for the agent.
/// So a person's other windows of an app the agent searches stay as they
/// are, and using them pauses no one.
pub async fn search<F: Future>(windows: Vec<WindowRef>, read: F) -> F::Output {
    if windows.len() < 2 {
        return read.await;
    }
    let search = Search {
        windows,
        passing: AtomicBool::new(false),
    };
    SEARCH.scope(search, read).await
}

/// Whether the read being dispatched only looks through its window: one of
/// several a lookup searches, not the agent's (see [`search`]).
pub fn read_in_passing() -> bool {
    SEARCH
        .try_with(|search| search.passing.load(Ordering::Relaxed))
        .unwrap_or(false)
}

/// The MCP connection a stamped call came through.
fn transport_key(args: &Value) -> Option<&str> {
    args.get("_transport_session_id")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

/// The session a call belongs to, as its agent cursor is keyed: the stamped
/// `session`, else the trusted `_session_id`.
pub fn session_key(args: &Value) -> Option<&str> {
    ["session", "_session_id"].into_iter().find_map(|key| {
        args.get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    })
}

/// Where one agent session last acted.
#[derive(Clone, Debug)]
struct Seen {
    window: WindowRef,
    /// The call's place among all calls.
    clock: u64,
    /// When, so a window counts as in use only for a while.
    at: Instant,
    /// The MCP connection the call came through.
    transport: Option<String>,
}

#[derive(Default)]
struct Control {
    held: Vec<Held>,
    /// Where each agent session last acted.
    last_window: HashMap<String, Seen>,
    /// The tag each MCP connection's proxy was started with: Deskmate
    /// tags each task's agent, to learn where it works and end its turn there.
    tags: HashMap<String, String>,
    /// The person's answers to tagged agents that asked to work in front of an
    /// app, by (tag, pid).
    foreground: HashMap<(String, i64), Answer>,
    clock: u64,
}

impl Control {
    /// Drop questions nobody answered in time: the agent goes on.
    fn settle(&mut self, now: Instant) -> bool {
        let before = self.held.len();
        self.held
            .retain(|held| !matches!(held.holder, Holder::Asking { until } if until <= now));
        self.held.len() != before
    }

    fn stopping(&self, session: Option<&str>, target: Option<Target>) -> Option<&Held> {
        self.held.iter().find(|held| {
            session.is_some_and(|session| held.sessions.contains(session))
                || (!matches!(held.holder, Holder::Released)
                    && target.is_some_and(|target| held.covers(target)))
        })
    }

    fn note(&mut self, session: &str, window: WindowRef, transport: Option<&str>) {
        self.clock += 1;
        self.last_window.insert(
            session.to_owned(),
            Seen {
                window,
                clock: self.clock,
                at: Instant::now(),
                transport: transport.map(str::to_owned),
            },
        );
        if self.last_window.len() > MAX_TRACKED_SESSIONS {
            if let Some(oldest) = self
                .last_window
                .iter()
                .min_by_key(|(_, seen)| seen.clock)
                .map(|(session, _)| session.clone())
            {
                self.last_window.remove(&oldest);
            }
        }
    }

    /// Of the windows a lookup searches, the one that counts as the agent's:
    /// where `session` last worked, if the search covers it, else the first.
    fn searched_for(&self, session: Option<&str>, windows: &[WindowRef]) -> WindowRef {
        session
            .and_then(|session| self.last_window.get(session))
            .map(|seen| seen.window)
            .filter(|window| windows.contains(window))
            .unwrap_or(windows[0])
    }

    fn sessions_at(&self, window: WindowRef) -> BTreeSet<String> {
        self.last_window
            .iter()
            .filter(|(_, seen)| seen.window == window)
            .map(|(session, _)| session.clone())
            .collect()
    }

    /// A call that works in front of the person stops unless they said yes.
    /// From a connection Deskmate tagged, the person answers in Deskmate, for
    /// that app until the agent's turn ends. Any other MCP or CLI connection
    /// (an agent in a terminal, Deskmate's own Watch) says on the call, with
    /// [`FOREGROUND_YES_ARG`], that the user allowed it.
    fn foreground_stop(
        &mut self,
        tool: &str,
        session: Option<&str>,
        args: &Value,
        target: Option<Target>,
    ) -> Option<Stop> {
        if !is_foreground_call(tool, args) {
            return None;
        }
        let last = session.and_then(|session| self.last_window.get(session)).map(|seen| seen.window);
        let window = match target {
            Some(Target {
                pid,
                window_id: Some(window_id),
            }) => WindowRef { pid, window_id },
            Some(Target { pid, window_id: None }) => last
                .filter(|window| window.pid == pid)
                .unwrap_or(WindowRef { pid, window_id: 0 }),
            None => last.unwrap_or(WindowRef { pid: 0, window_id: 0 }),
        };
        let transport = transport_key(args)?;
        let Some(tag) = self.tags.get(transport).cloned() else {
            // No one can answer this agent in Deskmate: it asks in its own
            // chat. A caller in the driver's own process (an embedding host,
            // the SDK) answers for itself.
            if !is_agent_connection(transport) || says_user_allowed_foreground(args) {
                return None;
            }
            return Some(Stop {
                reason: StopReason::ForegroundAskUser,
                window,
            });
        };
        let answer = match target {
            Some(target) => self.foreground.get_mut(&(tag, target.pid)).map(|answer| {
                answer.spent = true;
                answer.allow
            }),
            // Input on the desktop names no app: any app the person allowed will do.
            None => self
                .foreground
                .iter_mut()
                .filter(|((tagged, _), _)| *tagged == tag)
                .map(|(_, answer)| {
                    answer.spent = true;
                    answer.allow
                })
                .max(),
        };
        match answer {
            Some(true) => None,
            Some(false) => Some(Stop {
                reason: StopReason::ForegroundRefused,
                window,
            }),
            None => Some(Stop {
                reason: StopReason::ForegroundNeedsYes,
                window,
            }),
        }
    }

    fn held_mut(&mut self, window: WindowRef) -> Option<&mut Held> {
        self.held.iter_mut().find(|held| held.window == window)
    }

    fn hold(&mut self, window: WindowRef, holder: Holder) -> &mut Held {
        if let Some(index) = self.held.iter().position(|held| held.window == window) {
            return &mut self.held[index];
        }
        let sessions = self.sessions_at(window);
        self.held.push(Held {
            window,
            holder,
            sessions,
            tags: BTreeSet::new(),
            since_ms: unix_ms(),
        });
        self.held.last_mut().expect("just pushed")
    }
}

/// The person's answer to an agent that asked to work in front of an app. It
/// holds until the end of a turn in which a call used it: the turn that asked
/// usually ends while the agent waits, before or after the person answers.
#[derive(Clone, Copy, Debug)]
struct Answer {
    allow: bool,
    spent: bool,
}

/// Control state of every window a person holds. See the module docs.
pub struct ControlState {
    inner: Mutex<Control>,
    changes: tokio::sync::watch::Sender<u64>,
}

impl Default for ControlState {
    fn default() -> Self {
        Self::new()
    }
}

impl ControlState {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Control::default()),
            changes: tokio::sync::watch::channel(0).0,
        }
    }

    fn changed(&self) {
        self.changes
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Control> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The gate for one agent call. Waits while the person is being asked
    /// whether they are taking over the call's window, then admits the call or
    /// stops it. An admitted call that names a window records it as where its
    /// session works, unless it is a lookup's read in passing ([`search`]).
    /// `token_window` is the window the call's `element_token` was read from,
    /// for a call that names no window itself.
    pub async fn admit(
        &self,
        tool: &str,
        session: Option<&str>,
        args: &Value,
        token_window: Option<WindowRef>,
    ) -> Result<(), Stop> {
        if ALWAYS_ALLOWED.contains(&tool) {
            return Ok(());
        }
        let target = target_of(args, token_window);
        let mut changes = self.changes.subscribe();
        loop {
            let (until, settled) = {
                let mut control = self.lock();
                let settled = control.settle(Instant::now());
                let until = match control.stopping(session, target) {
                    None => {
                        if let Some(Target {
                            pid,
                            window_id: Some(window_id),
                        }) = target
                        {
                            let window = WindowRef { pid, window_id };
                            let agents = SEARCH
                                .try_with(|search| {
                                    let agents =
                                        control.searched_for(session, &search.windows) == window;
                                    search.passing.store(!agents, Ordering::Relaxed);
                                    agents
                                })
                                .unwrap_or(true);
                            if let (true, Some(session)) = (agents, session) {
                                control.note(session, window, transport_key(args));
                            }
                        }
                        if let Some(stop) = control.foreground_stop(tool, session, args, target) {
                            return Err(stop);
                        }
                        None
                    }
                    Some(held) => match &held.holder {
                        Holder::Asking { until } => Some(*until),
                        Holder::Person => {
                            return Err(Stop {
                                reason: StopReason::ManualTakeover,
                                window: held.window,
                            })
                        }
                        Holder::HandedOff { .. } => {
                            return Err(Stop {
                                reason: StopReason::HandedOff,
                                window: held.window,
                            })
                        }
                        Holder::Released => {
                            return Err(Stop {
                                reason: StopReason::HandedBack,
                                window: held.window,
                            })
                        }
                    },
                };
                (until, settled)
            };
            if settled {
                self.changed();
            }
            let Some(until) = until else {
                return Ok(());
            };
            let _ = tokio::time::timeout_at(until, changes.changed()).await;
        }
    }

    /// The person touched `window` in the viewer without operating it yet:
    /// the agent's next action on it waits for their answer. Touching it again
    /// while the question is open starts the wait over.
    pub fn touch(&self, window: WindowRef) -> HeldView {
        let now = Instant::now();
        let view = {
            let mut control = self.lock();
            control.settle(now);
            let until = now + ASK_WINDOW;
            let held = control.hold(window, Holder::Asking { until });
            match &mut held.holder {
                Holder::Released => {
                    held.holder = Holder::Asking { until };
                    held.since_ms = unix_ms();
                }
                // Touched again while being asked: the wait starts over.
                Holder::Asking { until: open } => *open = until,
                Holder::Person | Holder::HandedOff { .. } => {}
            }
            held.view(now)
        };
        self.changed();
        view
    }

    /// The person takes `window` over: they answered yes, or operate it.
    pub fn take(&self, window: WindowRef) -> HeldView {
        let now = Instant::now();
        let view = {
            let mut control = self.lock();
            control.settle(now);
            let held = control.hold(window, Holder::Person);
            if matches!(held.holder, Holder::Asking { .. } | Holder::Released) {
                held.holder = Holder::Person;
                held.since_ms = unix_ms();
            }
            held.view(now)
        };
        self.changed();
        view
    }

    /// The person answered that the agent may go on: the paused action runs.
    /// Only a pending question can be answered this way.
    pub fn let_agent_continue(&self, window: WindowRef) -> Result<(), &'static str> {
        {
            let mut control = self.lock();
            control.settle(Instant::now());
            let asking = match control.held.iter().find(|held| held.window == window) {
                None => return Ok(()),
                Some(held) => matches!(held.holder, Holder::Asking { .. }),
            };
            if !asking {
                return Err("the person holds this window; hand it back instead");
            }
            control.held.retain(|held| held.window != window);
        }
        self.changed();
        Ok(())
    }

    /// The person hands `window` back. Sessions it stopped must claim it;
    /// with none, the window is simply free again.
    pub fn release(&self, window: WindowRef) -> Option<HeldView> {
        let now = Instant::now();
        let view = {
            let mut control = self.lock();
            control.settle(now);
            let held = control.held_mut(window)?;
            if held.sessions.is_empty() {
                control.held.retain(|held| held.window != window);
                None
            } else {
                held.holder = Holder::Released;
                held.since_ms = unix_ms();
                Some(held.view(now))
            }
        };
        self.changed();
        view
    }

    /// The person answers an agent that handed `window` off to work in front
    /// of its app (reason `foreground`): `allow` lets the agents it stopped
    /// work in front of that app until their turn ends; otherwise they are
    /// refused there for the turn. Either way the window is handed back, so
    /// each claims it and goes on.
    pub fn decide_foreground(
        &self,
        window: WindowRef,
        allow: bool,
    ) -> Result<Option<HeldView>, &'static str> {
        let now = Instant::now();
        let view = {
            let mut guard = self.lock();
            let control = &mut *guard;
            control.settle(now);
            let Some(held) = control.held.iter().find(|held| held.window == window) else {
                return Err("no agent asks about that window");
            };
            if !matches!(
                held.holder,
                Holder::HandedOff {
                    reason: HandOffReason::Foreground,
                    ..
                }
            ) {
                return Err("the agent did not ask to work in front of that window");
            }
            let mut tags = held.tags.clone();
            tags.extend(
                held.sessions
                    .iter()
                    .filter_map(|session| control.last_window.get(session)?.transport.as_ref())
                    .filter_map(|transport| control.tags.get(transport))
                    .cloned(),
            );
            if tags.is_empty() {
                return Err("the agent that asked is gone");
            }
            for tag in tags {
                control
                    .foreground
                    .insert((tag, window.pid), Answer { allow, spent: false });
            }
            let held = control.held_mut(window).expect("found above");
            if held.sessions.is_empty() {
                control.held.retain(|held| held.window != window);
                None
            } else {
                held.holder = Holder::Released;
                held.since_ms = unix_ms();
                Some(held.view(now))
            }
        };
        self.changed();
        Ok(view)
    }

    /// The person's viewer went away while `window` was theirs. A question
    /// left open lets the agent go on, as when nobody answers; a window they
    /// held is handed back, so the agents it stopped still claim it first.
    pub fn person_left(&self, window: WindowRef) {
        {
            let mut control = self.lock();
            control.settle(Instant::now());
            let Some(held) = control.held_mut(window) else {
                return;
            };
            let keep = match held.holder {
                Holder::Released => return,
                Holder::Asking { .. } => false,
                Holder::Person | Holder::HandedOff { .. } => !held.sessions.is_empty(),
            };
            if keep {
                held.holder = Holder::Released;
                held.since_ms = unix_ms();
            } else {
                control.held.retain(|held| held.window != window);
            }
        }
        self.changed();
    }

    /// An agent session hands `window` to the person with a message, through
    /// MCP connection `transport` when it has one.
    pub fn hand_off(
        &self,
        session: &str,
        window: WindowRef,
        message: String,
        reason: HandOffReason,
        transport: Option<&str>,
    ) -> HeldView {
        let now = Instant::now();
        let view = {
            let mut control = self.lock();
            control.settle(now);
            let tag = transport.and_then(|transport| control.tags.get(transport)).cloned();
            let holder = Holder::HandedOff { message, reason };
            let held = control.hold(window, holder.clone());
            held.holder = holder;
            held.since_ms = unix_ms();
            held.sessions.insert(session.to_owned());
            held.tags.extend(tag);
            held.view(now)
        };
        self.changed();
        view
    }

    /// An agent session takes back every window the person handed back to it.
    /// Refused, and nothing claimed, while the person still holds any of them.
    pub fn claim(&self, session: &str) -> Result<Vec<WindowRef>, Stop> {
        let claimed = {
            let mut control = self.lock();
            control.settle(Instant::now());
            if let Some(held) = control
                .held
                .iter()
                .find(|held| held.sessions.contains(session) && held.holder != Holder::Released)
            {
                let reason = match held.holder {
                    Holder::HandedOff { .. } => StopReason::HandedOff,
                    _ => StopReason::ManualTakeover,
                };
                return Err(Stop {
                    reason,
                    window: held.window,
                });
            }
            let mut claimed = Vec::new();
            for held in &mut control.held {
                if held.sessions.remove(session) {
                    claimed.push(held.window);
                }
            }
            control
                .held
                .retain(|held| !(held.holder == Holder::Released && held.sessions.is_empty()));
            claimed
        };
        self.changed();
        Ok(claimed)
    }

    /// A session ended for good: nothing waits for it to claim.
    pub fn forget_session(&self, session: &str) {
        {
            let mut control = self.lock();
            control.last_window.remove(session);
            for held in &mut control.held {
                held.sessions.remove(session);
            }
            control
                .held
                .retain(|held| !(held.holder == Holder::Released && held.sessions.is_empty()));
        }
        self.changed();
    }

    /// The window `session` last acted on.
    pub fn last_window(&self, session: &str) -> Option<WindowRef> {
        self.lock().last_window.get(session).map(|seen| seen.window)
    }

    /// Whoever started the proxy of MCP connection `transport` tagged it
    /// (Deskmate tags each task's agent): [`Self::agent_windows`] names the
    /// tag, and [`Self::agent_done`] ends that agent's turn by it.
    pub fn tag_transport(&self, transport: &str, tag: &str) {
        let tag: String = tag.trim().chars().take(MAX_TAG_CHARS).collect();
        if transport.is_empty() || tag.is_empty() {
            return;
        }
        self.lock().tags.insert(transport.to_owned(), tag);
    }

    /// MCP connection `transport` closed: its tag goes. (Its sessions end
    /// through [`Self::forget_session`].)
    pub fn forget_transport(&self, transport: &str) {
        self.lock().tags.remove(transport);
    }

    /// The window each agent session works in now, latest first, with the tag
    /// of the connection its calls came through.
    pub fn agent_windows(&self) -> Vec<AgentWindowView> {
        let now = Instant::now();
        let control = self.lock();
        let mut seen: Vec<&Seen> = control.last_window.values().collect();
        seen.sort_by(|a, b| b.clock.cmp(&a.clock));
        seen.into_iter()
            .map(|seen| AgentWindowView {
                pid: seen.window.pid,
                window_id: seen.window.window_id,
                tag: seen
                    .transport
                    .as_ref()
                    .and_then(|transport| control.tags.get(transport))
                    .cloned(),
                idle_ms: now.saturating_duration_since(seen.at).as_millis() as u64,
            })
            .collect()
    }

    /// The turn of the agent tagged `tag` is over: its sessions no longer work
    /// in their windows, so the person's input there pauses nothing, and a
    /// question still open on one of them goes unless another agent works
    /// there. Returns its connections, whose enlarged windows go back too.
    pub fn agent_done(&self, tag: &str) -> Vec<String> {
        let transports = {
            let mut control = self.lock();
            let transports: Vec<String> = control
                .tags
                .iter()
                .filter(|(_, tagged)| tagged.as_str() == tag)
                .map(|(transport, _)| transport.clone())
                .collect();
            let mut left = Vec::new();
            control.last_window.retain(|_, seen| {
                let done = seen
                    .transport
                    .as_ref()
                    .is_some_and(|transport| transports.contains(transport));
                if done {
                    left.push(seen.window);
                }
                !done
            });
            let still: Vec<WindowRef> = control.last_window.values().map(|s| s.window).collect();
            control
                .foreground
                .retain(|(tagged, _), answer| tagged != tag || !answer.spent);
            control.held.retain(|held| {
                !(matches!(held.holder, Holder::Asking { .. })
                    && left.contains(&held.window)
                    && !still.contains(&held.window))
            });
            transports
        };
        self.changed();
        transports
    }

    /// Whether the agent's next action on `window` waits for the person's
    /// answer now.
    pub fn asking_on(&self, window: WindowRef) -> bool {
        let mut control = self.lock();
        control.settle(Instant::now());
        control
            .held
            .iter()
            .any(|held| held.window == window && matches!(held.holder, Holder::Asking { .. }))
    }

    /// The window each agent session works in now, each once: the last one it
    /// called a tool on, if that was within `within` or `still_used` says its
    /// turn still runs there. A window it only glanced at before going back to
    /// its own is not one of them.
    pub fn windows_in_use(
        &self,
        within: Duration,
        still_used: impl Fn(&WindowRef) -> bool,
    ) -> Vec<WindowRef> {
        let now = Instant::now();
        let control = self.lock();
        let mut windows: Vec<WindowRef> = control
            .last_window
            .values()
            .filter(|seen| {
                now.saturating_duration_since(seen.at) <= within || still_used(&seen.window)
            })
            .map(|seen| seen.window)
            .collect();
        windows.sort_by_key(|window| (window.pid, window.window_id));
        windows.dedup();
        windows
    }

    /// The person's own input reached `window`, which an agent works in: ask
    /// whether they are taking over, as [`Self::touch`] does, unless they
    /// already hold it or it was handed to them. Another press while the
    /// question is open starts its wait again, so the agent stays paused while
    /// they keep using the window. Returns whether the agent now waits.
    pub fn person_input(&self, window: WindowRef) -> bool {
        {
            let control = self.lock();
            if control
                .held
                .iter()
                .any(|held| held.window == window && !matches!(held.holder, Holder::Asking { .. }))
            {
                return false;
            }
        }
        self.touch(window);
        true
    }

    /// Every held window, for the viewer.
    pub fn views(&self) -> Vec<HeldView> {
        let now = Instant::now();
        let mut control = self.lock();
        control.settle(now);
        control.held.iter().map(|held| held.view(now)).collect()
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// The public label a stamped call carries, for messages.
fn public_label(args: &Value) -> Option<&str> {
    args.get("_public_session_label")
        .and_then(Value::as_str)
        .filter(|label| !label.is_empty())
}

/// `hand_off`: the agent gives its window to the person for a step only they
/// can do.
pub struct HandOffTool;

static HAND_OFF_DEF: std::sync::OnceLock<ToolDef> = std::sync::OnceLock::new();

#[async_trait]
impl Tool for HandOffTool {
    fn def(&self) -> &ToolDef {
        HAND_OFF_DEF.get_or_init(|| ToolDef {
            name: "hand_off".into(),
            description: "Hand the window you are operating to the person watching you, for a \
                step only they can do: signing in with a password, code or passkey you were not \
                given (`sign_in`), paying or sharing beyond the user's own accounts \
                (`irreversible`), a CAPTCHA or other human check (`human_check`), working in \
                front of them when a refusal says it needs their yes (`foreground`), or another \
                manual step (`other`). `message` tells them exactly what to do; their viewer shows \
                it until they hand the window back. Until then every call of this session, and \
                every call on that window, is refused with `user_in_control`. Tell the user what \
                to do and wait; after they hand it back, call `claim_control`, then read the \
                window again. Never guess credentials or work around the step instead. The window \
                is the one this session last used unless you pass pid and window_id."
                .into(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["message", "reason"],
                "properties": {
                    "message": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": MAX_MESSAGE_CHARS,
                        "description": "What the person should do, in one or two sentences."
                    },
                    "reason": {
                        "type": "string",
                        "enum": HandOffReason::NAMES,
                        "description": "sign_in, irreversible, human_check, foreground or other."
                    },
                    "pid": { "type": "integer", "description": "Owner of the window to hand over." },
                    "window_id": { "type": "integer", "description": "The window to hand over." },
                    "session": crate::tool_schema::session_schema()
                }
            }),
            read_only: false,
            destructive: false,
            idempotent: true,
            open_world: false,
        })
    }

    async fn invoke(&self, args: Value) -> ToolResult {
        let Some(session) = session_key(&args) else {
            return ToolResult::error("hand_off needs a session.");
        };
        let message = args
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if message.is_empty() || message.chars().count() > MAX_MESSAGE_CHARS {
            return ToolResult::error(format!(
                "hand_off.message must say what the person should do, in 1 to {MAX_MESSAGE_CHARS} characters."
            ))
            .with_structured(json!({ "code": "invalid_arguments" }));
        }
        let Some(reason) = args
            .get("reason")
            .and_then(Value::as_str)
            .and_then(HandOffReason::parse)
        else {
            return ToolResult::error(
                "hand_off.reason must be sign_in, irreversible, human_check, foreground or other.",
            )
            .with_structured(json!({ "code": "invalid_arguments" }));
        };
        let named = match (
            args.get("pid").and_then(Value::as_i64),
            args.get("window_id").and_then(Value::as_u64),
        ) {
            (Some(pid), Some(window_id)) => Some(WindowRef { pid, window_id }),
            (None, None) => None,
            _ => {
                return ToolResult::error("hand_off needs both pid and window_id, or neither.")
                    .with_structured(json!({ "code": "invalid_arguments" }))
            }
        };
        let Some(window) = named.or_else(|| CONTROL.last_window(session)) else {
            return ToolResult::error(
                "hand_off needs pid and window_id: this session has not used a window yet.",
            )
            .with_structured(json!({ "code": "invalid_arguments" }));
        };
        CONTROL.hand_off(session, window, message.to_owned(), reason, transport_key(&args));
        ToolResult::text(format!(
            "Handed window {} (pid {}) to the person watching. Tell the user what to do and wait; \
             after they hand it back, call claim_control, then read the window again.",
            window.window_id, window.pid
        ))
        .with_structured(json!({
            "handed_off": true,
            "pid": window.pid,
            "window_id": window.window_id,
            "reason": reason,
        }))
    }
}

/// `claim_control`: an agent session resumes the windows the person handed
/// back to it.
pub struct ClaimControlTool;

static CLAIM_DEF: std::sync::OnceLock<ToolDef> = std::sync::OnceLock::new();

#[async_trait]
impl Tool for ClaimControlTool {
    fn def(&self) -> &ToolDef {
        CLAIM_DEF.get_or_init(|| ToolDef {
            name: "claim_control".into(),
            description: "Resume operating the windows the person watching you held, after they \
                handed them back. Call it once a call was refused with `user_in_control` reason \
                `handed_back`, or after a `hand_off` once the user says they are done. It is \
                refused with `user_in_control` while the person still holds a window. After \
                claiming, read the window again before acting: element tokens, captures and \
                screenshots from before are stale."
                .into(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "session": crate::tool_schema::session_schema()
                }
            }),
            read_only: false,
            destructive: false,
            idempotent: true,
            open_world: false,
        })
    }

    async fn invoke(&self, args: Value) -> ToolResult {
        let Some(session) = session_key(&args) else {
            return ToolResult::error("claim_control needs a session.");
        };
        match CONTROL.claim(session) {
            Ok(windows) => {
                let text = if windows.is_empty() {
                    "Nothing to claim: the person holds no window of this session.".to_owned()
                } else {
                    "Claimed. Read each window again before acting.".to_owned()
                };
                ToolResult::text(text).with_structured(json!({
                    "claimed": true,
                    "windows": windows,
                }))
            }
            Err(stop) => stop.into_result(public_label(&args)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: WindowRef = WindowRef {
        pid: 41,
        window_id: 7,
    };
    const OTHER: WindowRef = WindowRef {
        pid: 41,
        window_id: 8,
    };

    fn at(window: WindowRef) -> Value {
        json!({ "pid": window.pid, "window_id": window.window_id })
    }

    async fn act(state: &ControlState, session: &str, window: WindowRef) -> Result<(), Stop> {
        state.admit("click", Some(session), &at(window), None).await
    }

    #[tokio::test]
    async fn a_takeover_stops_the_sessions_that_were_operating_the_window_and_its_other_callers() {
        let state = ControlState::new();
        act(&state, "agent", W).await.unwrap();
        act(&state, "elsewhere", OTHER).await.unwrap();
        state.take(W);

        let stop = act(&state, "agent", OTHER).await.unwrap_err();
        assert_eq!(stop.reason, StopReason::ManualTakeover);
        assert_eq!(stop.window, W);
        // Another session cannot reach the window either, by id or by pid alone...
        assert!(act(&state, "newcomer", W).await.is_err());
        assert!(state
            .admit("press_key", Some("newcomer"), &json!({"pid": 41}), None)
            .await
            .is_err());
        // ...but keeps working on its own window, and the agent may still look itself up.
        act(&state, "elsewhere", OTHER).await.unwrap();
        state
            .admit("get_session", Some("agent"), &json!({}), None)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_viewer_that_goes_away_hands_back_what_its_person_held() {
        let state = ControlState::new();
        act(&state, "agent", W).await.unwrap();
        act(&state, "other", OTHER).await.unwrap();
        state.take(W);
        state.touch(OTHER);

        state.person_left(W);
        state.person_left(OTHER);
        // The held window waits for its agent's claim; the open question is dropped.
        assert_eq!(
            act(&state, "agent", W).await.unwrap_err().reason,
            StopReason::HandedBack
        );
        act(&state, "other", OTHER).await.unwrap();
        assert_eq!(state.claim("agent").unwrap(), vec![W]);
        assert!(state.views().is_empty());

        // A window held with no agent behind it is simply free again.
        state.take(OTHER);
        state.claim("other").unwrap_err();
        state.forget_session("other");
        state.person_left(OTHER);
        assert!(state.views().is_empty());
    }

    #[tokio::test]
    async fn handing_back_takes_the_person_s_release_and_then_the_agent_s_claim() {
        let state = ControlState::new();
        act(&state, "agent", W).await.unwrap();
        state.take(W);
        assert_eq!(
            state.claim("agent").unwrap_err().reason,
            StopReason::ManualTakeover,
            "no claim while the person holds the window"
        );

        state.release(W).expect("the agent still has to claim");
        assert_eq!(
            act(&state, "agent", W).await.unwrap_err().reason,
            StopReason::HandedBack
        );
        // A session the hold never stopped may use the released window.
        act(&state, "newcomer", W).await.unwrap();

        assert_eq!(state.claim("agent").unwrap(), vec![W]);
        act(&state, "agent", W).await.unwrap();
        assert!(state.views().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_touch_pauses_the_next_action_until_the_person_answers() {
        let state = std::sync::Arc::new(ControlState::new());
        act(&state, "agent", W).await.unwrap();
        state.touch(W);

        let waiting = tokio::spawn({
            let state = state.clone();
            async move { act(&state, "agent", W).await }
        });
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(
            !waiting.is_finished(),
            "the next action waits for the answer"
        );
        state.take(W);
        assert_eq!(
            waiting.await.unwrap().unwrap_err().reason,
            StopReason::ManualTakeover
        );

        // Answering "go on" lets the paused action run.
        state.release(W);
        state.claim("agent").unwrap();
        state.touch(W);
        let waiting = tokio::spawn({
            let state = state.clone();
            async move { act(&state, "agent", W).await }
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
        state.let_agent_continue(W).unwrap();
        waiting.await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn an_unanswered_question_lets_the_agent_go_on_after_the_wait() {
        let state = ControlState::new();
        act(&state, "agent", W).await.unwrap();
        state.touch(W);
        let started = tokio::time::Instant::now();
        act(&state, "agent", W).await.unwrap();
        assert!(started.elapsed() >= ASK_WINDOW);
        assert!(state.views().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn each_press_of_the_person_starts_the_wait_over() {
        let state = std::sync::Arc::new(ControlState::new());
        act(&state, "agent", W).await.unwrap();
        let started = tokio::time::Instant::now();
        assert!(state.person_input(W));
        let waiting = tokio::spawn({
            let state = state.clone();
            async move { act(&state, "agent", W).await }
        });
        // They keep using the window: 8 s, then another press.
        tokio::time::sleep(Duration::from_secs(8)).await;
        assert!(state.person_input(W));
        tokio::time::sleep(Duration::from_secs(8)).await;
        assert!(!waiting.is_finished(), "still paused 16 s in");
        waiting.await.unwrap().unwrap();
        assert!(started.elapsed() >= Duration::from_secs(8) + ASK_WINDOW);
        assert!(state.views().is_empty());
    }

    #[tokio::test]
    async fn the_person_s_input_does_not_reopen_a_window_they_hold() {
        let state = ControlState::new();
        act(&state, "agent", W).await.unwrap();
        state.take(W);
        assert!(!state.person_input(W), "they hold it: nothing to ask");
        assert_eq!(state.views()[0].state, "person");
        state.release(W);
        assert!(
            !state.person_input(W),
            "handed back, the agent claims it first"
        );
        assert_eq!(state.views()[0].state, "released");
        // A window nobody holds gets the question.
        assert!(state.person_input(OTHER));
        assert_eq!(
            state
                .views()
                .iter()
                .find(|held| held.window_id == OTHER.window_id)
                .unwrap()
                .state,
            "asking"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_agent_s_window_is_the_one_it_works_in_now() {
        let state = ControlState::new();
        let minute = Duration::from_secs(60);
        let never = |_: &WindowRef| false;
        act(&state, "agent", W).await.unwrap();
        act(&state, "second", W).await.unwrap();
        act(&state, "other", OTHER).await.unwrap();
        assert_eq!(state.windows_in_use(minute, never), vec![W, OTHER]);
        // A glance at another window, then back: only the window it went back to.
        act(&state, "agent", OTHER).await.unwrap();
        act(&state, "agent", W).await.unwrap();
        state.forget_session("second");
        state.forget_session("other");
        assert_eq!(state.windows_in_use(minute, never), vec![W]);
        // A long think: past the minute, the window counts while its turn still runs there.
        tokio::time::sleep(Duration::from_secs(75)).await;
        assert!(state.windows_in_use(minute, never).is_empty());
        assert_eq!(state.windows_in_use(minute, |w| *w == W), vec![W]);
        state.forget_session("agent");
        assert!(state.windows_in_use(minute, |_| true).is_empty());
    }

    /// A lookup's read of `window`, one of `searched`, by `session`: whether
    /// it only looked through the window.
    async fn searched(
        state: &ControlState,
        session: &str,
        window: WindowRef,
        searched: &[WindowRef],
    ) -> bool {
        search(searched.to_vec(), async {
            state
                .admit("get_window_state", Some(session), &at(window), None)
                .await
                .unwrap();
            read_in_passing()
        })
        .await
    }

    #[tokio::test]
    async fn a_search_through_an_app_s_windows_makes_only_one_of_them_the_agent_s() {
        let state = ControlState::new();
        let minute = Duration::from_secs(60);
        let never = |_: &WindowRef| false;
        let app = [W, OTHER];
        // The first search: the app's frontmost window is the agent's; the
        // other is only looked through.
        assert!(!searched(&state, "agent", W, &app).await);
        assert!(searched(&state, "agent", OTHER, &app).await);
        assert_eq!(state.windows_in_use(minute, never), vec![W]);
        // It acts on what it found in the other window, by token alone...
        state
            .admit(
                "click",
                Some("agent"),
                &json!({"element_token": "s2:5"}),
                Some(OTHER),
            )
            .await
            .unwrap();
        assert_eq!(state.windows_in_use(minute, never), vec![OTHER]);
        // ...so its next search keeps it there instead of going back to the front.
        assert!(searched(&state, "agent", W, &app).await);
        assert!(!searched(&state, "agent", OTHER, &app).await);
        assert_eq!(state.windows_in_use(minute, never), vec![OTHER]);
        // A search of one window, or a read outside a search, is the agent's.
        assert!(!searched(&state, "agent", W, &[W]).await);
        assert_eq!(state.windows_in_use(minute, never), vec![W]);
        assert!(!read_in_passing());
    }

    #[tokio::test]
    async fn a_call_that_names_its_element_by_token_alone_is_held_at_the_token_s_window() {
        let state = ControlState::new();
        act(&state, "agent", W).await.unwrap();
        act(&state, "agent", OTHER).await.unwrap();
        state.take(W);
        // Its last call was elsewhere, but a token read from the held window
        // still goes there.
        let stop = state
            .admit(
                "click",
                Some("agent"),
                &json!({"element_token": "s1:2"}),
                Some(W),
            )
            .await
            .unwrap_err();
        assert_eq!(stop.reason, StopReason::ManualTakeover);
        // A token from its own window goes through, with or without the pid,
        // and a pid the token does not belong to keeps the call to that pid.
        state
            .admit(
                "click",
                Some("agent"),
                &json!({"element_token": "s2:2"}),
                Some(OTHER),
            )
            .await
            .unwrap();
        state
            .admit(
                "click",
                Some("agent"),
                &json!({"pid": 41, "element_token": "s2:2"}),
                Some(OTHER),
            )
            .await
            .unwrap();
        assert!(state
            .admit(
                "click",
                Some("agent"),
                &json!({"pid": 41, "element_token": "s9:2"}),
                Some(WindowRef {
                    pid: 99,
                    window_id: 3
                })
            )
            .await
            .is_err());
    }

    fn through(window: WindowRef, transport: &str) -> Value {
        json!({ "pid": window.pid, "window_id": window.window_id, "_transport_session_id": transport })
    }

    #[tokio::test]
    async fn a_tagged_agent_s_window_is_known_by_its_tag_until_its_turn_ends() {
        let state = ControlState::new();
        state.tag_transport("conn-a", "task-1");
        state
            .admit("click", Some("a"), &through(W, "conn-a"), None)
            .await
            .unwrap();
        state
            .admit("click", Some("b"), &through(OTHER, "conn-b"), None)
            .await
            .unwrap();
        let windows = state.agent_windows();
        let seen: Vec<(u64, Option<&str>)> = windows
            .iter()
            .map(|w| (w.window_id, w.tag.as_deref()))
            .collect();
        // Latest first; an untagged connection has no tag.
        assert_eq!(
            seen,
            vec![(OTHER.window_id, None), (W.window_id, Some("task-1"))]
        );
        // The person pressed in W; then the agent's turn ends: the question goes
        // with it, and W is no longer an agent's window.
        state.touch(W);
        assert_eq!(state.agent_done("task-1"), vec!["conn-a".to_owned()]);
        assert!(!state.asking_on(W));
        assert_eq!(
            state.windows_in_use(Duration::from_secs(60), |_| false),
            vec![OTHER]
        );
        // A tag no connection has ends nothing.
        assert!(state.agent_done("task-2").is_empty());
        assert_eq!(state.agent_windows().len(), 1);
    }

    #[tokio::test]
    async fn ending_a_turn_keeps_the_question_on_a_window_another_agent_works_in() {
        let state = ControlState::new();
        state.tag_transport("conn-a", "task-1");
        state
            .admit("click", Some("a"), &through(W, "conn-a"), None)
            .await
            .unwrap();
        state
            .admit("click", Some("b"), &through(W, "conn-b"), None)
            .await
            .unwrap();
        state.touch(W);
        state.agent_done("task-1");
        assert!(state.asking_on(W));
        assert_eq!(state.agent_windows().len(), 1);
    }

    #[tokio::test]
    async fn a_closed_connection_s_tag_goes_and_a_blank_one_is_not_kept() {
        let state = ControlState::new();
        state.tag_transport("conn-a", "task-1");
        state.tag_transport("conn-b", "   ");
        state.forget_transport("conn-a");
        state
            .admit("click", Some("a"), &through(W, "conn-a"), None)
            .await
            .unwrap();
        state
            .admit("click", Some("b"), &through(OTHER, "conn-b"), None)
            .await
            .unwrap();
        assert!(state.agent_windows().iter().all(|w| w.tag.is_none()));
        assert!(state.agent_done("task-1").is_empty());
    }

    #[tokio::test]
    async fn a_hand_off_holds_the_window_with_the_message_until_handed_back_and_claimed() {
        let state = ControlState::new();
        act(&state, "agent", W).await.unwrap();
        let view = state.hand_off(
            "agent",
            W,
            "Sign in with your password, then press Hand back.".into(),
            HandOffReason::SignIn,
            None,
        );
        assert_eq!(view.state, "handed_off");
        assert_eq!(view.reason, Some(HandOffReason::SignIn));
        assert_eq!(
            act(&state, "agent", W).await.unwrap_err().reason,
            StopReason::HandedOff
        );
        assert_eq!(
            state.claim("agent").unwrap_err().reason,
            StopReason::HandedOff
        );
        // The person operating the window keeps the agent's message on show.
        assert_eq!(state.take(W).state, "handed_off");

        state.release(W);
        assert_eq!(state.claim("agent").unwrap(), vec![W]);
        act(&state, "agent", W).await.unwrap();
    }

    #[tokio::test]
    async fn a_release_with_nobody_to_claim_frees_the_window() {
        let state = ControlState::new();
        state.take(W);
        assert!(act(&state, "newcomer", W).await.is_err());
        assert!(state.release(W).is_none());
        act(&state, "newcomer", W).await.unwrap();
    }

    #[tokio::test]
    async fn an_ended_session_is_not_waited_for() {
        let state = ControlState::new();
        act(&state, "agent", W).await.unwrap();
        state.take(W);
        state.release(W);
        state.forget_session("agent");
        assert!(state.views().is_empty());
        act(&state, "agent", W).await.unwrap();
    }

    #[test]
    fn the_refusal_names_the_window_and_the_way_back_but_nothing_the_person_did() {
        let result = Stop {
            reason: StopReason::HandedBack,
            window: W,
        }
        .into_result(Some("fill-form-2"));
        assert_eq!(result.is_error, Some(true));
        let structured = result.structured_content.clone().unwrap();
        assert_eq!(structured["code"], USER_IN_CONTROL);
        assert_eq!(structured["reason"], "handed_back");
        assert_eq!(structured["window_id"], 7);
        let text = serde_json::to_string(&result).unwrap();
        assert!(
            text.contains("claim_control with session 'fill-form-2'"),
            "{text}"
        );
    }

    fn foreground(window: WindowRef, transport: &str) -> Value {
        json!({
            "pid": window.pid,
            "window_id": window.window_id,
            "delivery_mode": "foreground",
            "_transport_session_id": transport,
        })
    }

    #[test]
    fn foreground_calls_are_the_ones_that_work_in_front_of_the_person() {
        assert!(is_foreground_call("bring_to_front", &json!({"pid": 1})));
        assert!(is_foreground_call("click", &json!({"pid": 1, "delivery_mode": "Foreground"})));
        assert!(is_foreground_call("click", &json!({"target": {"kind": "desktop"}, "x": 1, "y": 2})));
        // Dispatch hands the gate a desktop target as the scope it normalized it to.
        assert!(is_foreground_call("click", &json!({"scope": "desktop", "x": 1, "y": 2})));
        assert!(is_foreground_call("press_key", &json!({"scope": "desktop", "key": ","})));
        assert!(!is_foreground_call("click", &json!({"scope": "window", "pid": 1, "window_id": 2})));
        assert!(!is_foreground_call("click", &json!({"pid": 1, "delivery_mode": "background"})));
        assert!(!is_foreground_call("get_desktop_state", &json!({"target": {"kind": "desktop"}})));
        assert!(!is_foreground_call("get_desktop_state", &json!({"scope": "desktop"})));
        assert!(!is_foreground_call("launch_app", &json!({"bundle_id": "com.apple.TextEdit"})));
    }

    fn with_yes(mut args: Value) -> Value {
        args[FOREGROUND_YES_ARG] = json!(true);
        args
    }

    /// Connection ids as dispatch hands them to the gate: runtime-private,
    /// with the kind the session layer reads off them.
    const CLI: &str = "__cua_runtime_t:cli-explicit";
    const MCP: &str = "__cua_runtime_t:mcp-7";
    const IN_PROCESS: &str = "__cua_runtime_t:trusted-1";

    #[tokio::test]
    async fn an_agent_in_a_terminal_works_in_front_only_once_it_says_the_user_allowed_it() {
        let state = ControlState::new();
        let desktop = json!({"scope": "desktop", "x": 1, "y": 2, "_transport_session_id": CLI});
        for (tool, args) in [
            ("bring_to_front", through(OTHER, CLI)),
            ("bring_to_front", through(OTHER, MCP)),
            ("click", foreground(W, MCP)),
            ("click", desktop.clone()),
            ("press_key", desktop.clone()),
        ] {
            let stop = state
                .admit(tool, Some("terminal"), &args, None)
                .await
                .unwrap_err();
            assert_eq!(stop.reason, StopReason::ForegroundAskUser, "{tool} {args}");
            let result = stop.into_result(Some("terminal"));
            let structured = result.structured_content.clone().unwrap();
            assert_eq!(structured["code"], FOREGROUND_NEEDS_YES);
            assert_eq!(structured["reason"], "ask_user");
            let text = serde_json::to_string(&result).unwrap();
            assert!(text.contains("ask the user in chat"), "{text}");
            assert!(text.contains(FOREGROUND_YES_ARG), "{text}");

            // Once the user said yes in its chat, it says so on the call.
            state
                .admit(tool, Some("terminal"), &with_yes(args.clone()), None)
                .await
                .unwrap();
            // A batch tool's steps inherit the yes of the call they run in.
            with_foreground_yes(true, state.admit(tool, Some("terminal"), &args, None))
                .await
                .unwrap();
        }
        // Anything but true is no yes.
        let mut maybe = foreground(W, CLI);
        maybe[FOREGROUND_YES_ARG] = json!("true");
        assert!(state.admit("click", Some("terminal"), &maybe, None).await.is_err());
        // The background needs no yes.
        state
            .admit("click", Some("terminal"), &through(W, CLI), None)
            .await
            .unwrap();
        // A caller in the driver's own process answers for itself.
        state
            .admit("bring_to_front", Some("host"), &through(W, IN_PROCESS), None)
            .await
            .unwrap();
    }

    #[test]
    fn dispatch_takes_the_yes_off_the_arguments_and_steps_inherit_it() {
        let mut args = with_yes(json!({"pid": 1}));
        assert!(take_foreground_yes(&mut args));
        assert_eq!(args, json!({"pid": 1}));
        let mut args = json!({"pid": 1});
        assert!(!take_foreground_yes(&mut args));
        let inherited = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(with_foreground_yes(true, async {
                take_foreground_yes(&mut json!({"pid": 1}))
            }));
        assert!(inherited);
    }

    #[test]
    fn the_yes_is_offered_wherever_a_call_can_work_in_front() {
        let open = json!({"type": "object", "properties": {}});
        let delivery = json!({"type": "object", "properties": {"delivery_mode": {"type": "string"}}});
        for tool in ["bring_to_front", "run_steps", "run_script", "click", "press_key", "drag"] {
            assert!(accepts_foreground_yes(tool, &open), "{tool}");
        }
        assert!(accepts_foreground_yes("set_value", &delivery));
        for tool in ["get_window_state", "list_windows", "launch_app", "hand_off"] {
            assert!(!accepts_foreground_yes(tool, &open), "{tool}");
        }
    }

    #[tokio::test]
    async fn a_tagged_agent_works_in_front_only_once_the_person_allows_it() {
        let state = ControlState::new();
        state.tag_transport("conn-a", "task-1");
        // In the background a tagged agent goes on; in front it needs a yes.
        state.admit("click", Some("a"), &through(W, "conn-a"), None).await.unwrap();
        let stop = state
            .admit("click", Some("a"), &foreground(W, "conn-a"), None)
            .await
            .unwrap_err();
        assert_eq!((stop.reason, stop.window), (StopReason::ForegroundNeedsYes, W));
        let result = stop.into_result(None);
        let structured = result.structured_content.clone().unwrap();
        assert_eq!(structured["code"], FOREGROUND_NEEDS_YES);
        assert_eq!(structured["reason"], "needs_yes");
        // Its own word is not the person's: only Deskmate answers it.
        for args in [
            with_yes(foreground(W, "conn-a")),
            with_yes(json!({"scope": "desktop", "x": 1, "y": 2, "_transport_session_id": "conn-a"})),
        ] {
            assert_eq!(
                state.admit("click", Some("a"), &args, None).await.unwrap_err().reason,
                StopReason::ForegroundNeedsYes
            );
        }

        // Only an agent that asked can be answered.
        assert!(state.decide_foreground(W, true).is_err());
        state.hand_off("a", W, "Bring Slack to the front to read it".into(), HandOffReason::Foreground, Some("conn-a"));
        let view = state.decide_foreground(W, true).unwrap().unwrap();
        assert_eq!(view.state, "released");
        // It claims the window, then works in front of that app, any of its windows.
        assert_eq!(state.claim("a").unwrap(), vec![W]);
        state.admit("click", Some("a"), &foreground(W, "conn-a"), None).await.unwrap();
        state
            .admit("bring_to_front", Some("a"), &through(OTHER, "conn-a"), None)
            .await
            .unwrap();
        // Input on the desktop names no app: an app it was allowed will do.
        state
            .admit(
                "click",
                Some("a"),
                &json!({"target": {"kind": "desktop"}, "x": 1, "y": 2, "_transport_session_id": "conn-a"}),
                None,
            )
            .await
            .unwrap();

        // The yes lasts until the agent's turn ends.
        state.agent_done("task-1");
        let stop = state
            .admit("click", Some("a"), &foreground(W, "conn-a"), None)
            .await
            .unwrap_err();
        assert_eq!(stop.reason, StopReason::ForegroundNeedsYes);
    }

    #[tokio::test]
    async fn a_no_from_the_person_holds_for_the_turn() {
        let state = ControlState::new();
        state.tag_transport("conn-a", "task-1");
        state.admit("click", Some("a"), &through(W, "conn-a"), None).await.unwrap();
        state.hand_off("a", W, "Click the video's play button".into(), HandOffReason::Foreground, Some("conn-a"));
        // Another reason's hand-off isn't a question about the front.
        state.hand_off("b", OTHER, "Sign in".into(), HandOffReason::SignIn, None);
        assert!(state.decide_foreground(OTHER, false).is_err());

        state.decide_foreground(W, false).unwrap();
        state.claim("a").unwrap();
        let stop = state
            .admit("bring_to_front", Some("a"), &through(W, "conn-a"), None)
            .await
            .unwrap_err();
        assert_eq!(stop.reason, StopReason::ForegroundRefused);
        assert!(stop.into_result(None).content.iter().any(|content| matches!(
            content,
            crate::protocol::Content::Text { text, .. } if text.contains("said no")
        )));
        // The background stays open to it.
        state.admit("click", Some("a"), &through(W, "conn-a"), None).await.unwrap();
    }

    #[tokio::test]
    async fn a_yes_reaches_the_agent_whose_turn_ended_while_it_waited() {
        let state = ControlState::new();
        state.tag_transport("conn-a", "task-1");
        state
            .admit("bring_to_front", Some("a"), &through(W, "conn-a"), None)
            .await
            .unwrap_err();
        state.hand_off("a", W, "Bring it to the front".into(), HandOffReason::Foreground, Some("conn-a"));
        // The turn that asked ends while the agent waits: the app tells the driver so.
        state.agent_done("task-1");
        state.decide_foreground(W, true).unwrap();
        // The turn's end can also come after the answer: an answer no call used yet stays.
        state.agent_done("task-1");
        state.claim("a").unwrap();
        state
            .admit("bring_to_front", Some("a"), &through(W, "conn-a"), None)
            .await
            .unwrap();
        // Used in this turn, it goes when this turn ends.
        state.agent_done("task-1");
        assert_eq!(
            state
                .admit("bring_to_front", Some("a"), &through(W, "conn-a"), None)
                .await
                .unwrap_err()
                .reason,
            StopReason::ForegroundNeedsYes
        );
    }
}
