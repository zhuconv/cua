// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

use async_trait::async_trait;
use cua_driver_core::{
    protocol::ToolResult,
    tool::{Tool, ToolDef},
};
use serde_json::{json, Value};

use cua_driver_core::tool_args::ArgsExt;

use crate::session_resources;
use crate::virtual_display::{self, DisplayInfo};

pub struct AgentDisplayTool;

static DEF: std::sync::OnceLock<ToolDef> = std::sync::OnceLock::new();

fn def() -> &'static ToolDef {
    DEF.get_or_init(|| ToolDef {
        name: "agent_display".into(),
        description: "List or remove the virtual displays this daemon created. `create` is off \
             in this build unless the person running it set DESKMATE_DRIVER_AGENT_DISPLAY=1: macOS \
             treats a virtual display as a real screen, so it moves the person's Dock, menu bar \
             and windows and breaks their shortcuts while it exists. Work on the window where it \
             is; if it has to stay uncovered, ask the person. When on, `create` adds a display of \
             width x height pixels owned by the calling session (removed by `remove`, when that \
             session ends or idles out, or when the daemon exits) for set_window_frame to move \
             windows onto; `list` returns this daemon's displays; `remove` needs a display_id. \
             Requires no TCC permissions."
            .into(),
        input_schema: json!({
            "type": "object",
            "required": ["action"],
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["create", "list", "remove"],
                    "description": "create a display, list this daemon's displays, or remove one."
                },
                "width": { "type": "integer", "description": "create: pixels, default 1920." },
                "height": { "type": "integer", "description": "create: pixels, default 1080." },
                "name": { "type": "string", "description": "create: display name, default \"Agent Desktop\"." },
                "display_id": { "type": "integer", "description": "remove: id returned by create or list." },
                "session": cua_driver_core::tool_schema::session_schema()
            },
            "additionalProperties": false,
        }),
        read_only: false,
        destructive: false,
        idempotent: false,
        open_world: false,
    })
}

fn info_json(info: &DisplayInfo) -> Value {
    json!({
        "display_id": info.display_id,
        "x": info.x,
        "y": info.y,
        "width": info.width,
        "height": info.height,
    })
}

/// The environment switch that lets `create` add a display.
const ALLOW_ENV: &str = "DESKMATE_DRIVER_AGENT_DISPLAY";

/// Whether this daemon may create virtual displays: only when the person who
/// started it asked for it, since a new display rearranges their own screen.
fn creation_allowed(value: Option<&str>) -> bool {
    matches!(value.map(str::trim), Some("1" | "true" | "on" | "yes"))
}

const CREATION_OFF: &str = "agent_display: creating a virtual display is off in this build \
     (macOS treats it as a real screen: the person's Dock, menu bar and windows move, and their \
     shortcuts stop working while it exists). Work on the window where it is; if it has to stay \
     uncovered for you to read it, ask the person instead. The person can turn creation on by \
     starting the driver with DESKMATE_DRIVER_AGENT_DISPLAY=1.";

fn edge(args: &Value, key: &str, default: u32) -> Result<u32, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => value
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| format!("agent_display: `{key}` must be a positive integer")),
    }
}

#[async_trait]
impl Tool for AgentDisplayTool {
    fn def(&self) -> &ToolDef {
        def()
    }

    async fn invoke(&self, args: Value) -> ToolResult {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("");
        match action {
            "create" if !creation_allowed(std::env::var(ALLOW_ENV).ok().as_deref()) => {
                ToolResult::error(CREATION_OFF)
            }
            "create" => {
                let (width, height) =
                    match (edge(&args, "width", 1920), edge(&args, "height", 1080)) {
                        (Ok(w), Ok(h)) => (w, h),
                        (Err(e), _) | (_, Err(e)) => return ToolResult::error(e),
                    };
                let name = args
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|n| !n.is_empty())
                    .unwrap_or("Agent Desktop")
                    .to_owned();
                let session = args.opt_str("_session_id").unwrap_or_default();
                match session_resources::create_owned(session, move || {
                    virtual_display::create(width, height, &name)
                })
                .await
                {
                    Ok(Ok(info)) => ToolResult::text(format!(
                        "✅ Created display {} at ({}, {}) {}x{}.",
                        info.display_id, info.x, info.y, info.width, info.height
                    ))
                    .with_structured(info_json(&info)),
                    Ok(Err(error)) => ToolResult::error(format!("agent_display: {error}")),
                    Err(error) => ToolResult::error(format!("agent_display: task failed: {error}")),
                }
            }
            "list" => {
                let journal = super::set_window_frame::parking::lock();
                let displays: Vec<Value> = virtual_display::list().iter().map(info_json).collect();
                let mut text = format!("{} virtual display(s).", displays.len());
                journal.describe(&mut text);
                ToolResult::text(text).with_structured(json!({ "displays": displays }))
            }
            "remove" => match args
                .get("display_id")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
            {
                Some(id) => match virtual_display::remove(id) {
                    Ok(()) => {
                        session_resources::forget_display(id);
                        ToolResult::text(format!("✅ Removed display {id}."))
                            .with_structured(json!({ "display_id": id }))
                    }
                    Err(error) => ToolResult::error(format!("agent_display: {error}")),
                },
                None => ToolResult::error("agent_display: `remove` needs an integer `display_id`"),
            },
            _ => ToolResult::error("agent_display: `action` must be create, list or remove"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creation_is_off_unless_the_person_turned_it_on() {
        assert!(!creation_allowed(None));
        for off in ["", "0", "false", "off", "no", "2"] {
            assert!(!creation_allowed(Some(off)), "{off:?}");
        }
        for on in ["1", "true", "on", "yes", " 1 "] {
            assert!(creation_allowed(Some(on)), "{on:?}");
        }
    }
}
