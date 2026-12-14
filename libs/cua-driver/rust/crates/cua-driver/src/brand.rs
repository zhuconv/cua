// SPDX-License-Identifier: MIT

//! What the source-built product prints names it.
//!
//! Upstream's CLI text says "Cua Driver" and `cua-driver` in a few hundred
//! places. For the source-built product (Deskmate Driver in this fork) this
//! crate's print macros, defined in main.rs, pass each line through [`text`],
//! which puts the product's own name and command in their place. It does so
//! only while a command runs whose output a person reads: tool calls, MCP, the
//! daemon and `--json` output print exactly what they produce, so an app's
//! content or a machine-read value is never changed. The permission guide
//! window and the gate's banners take the app's name from its bundle
//! (platform-macos `guide::for_app`), so they need nothing here.

use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};

use cua_driver_core::local_identity::{CLI_NAME, DISPLAY_NAME};

use crate::cli::Command;

static ACTIVE: AtomicBool = AtomicBool::new(false);

/// At startup, before anything is printed: rename from here on when this is
/// the source-built product.
pub(crate) fn start() {
    ACTIVE.store(crate::bundle::is_local_installation(), Ordering::Relaxed);
}

/// Once the command is parsed: keep renaming only for one a person reads.
pub(crate) fn scope(command: &Command) {
    let json = std::env::args().any(|arg| arg == "--json");
    if !reads_as_text(command, json) {
        ACTIVE.store(false, Ordering::Relaxed);
    }
}

/// The commands that print for a person rather than for a program.
fn reads_as_text(command: &Command, json: bool) -> bool {
    !json
        && matches!(
            command,
            Command::Permissions { .. }
                | Command::PermissionsVnc { .. }
                | Command::Test { .. }
                | Command::Doctor { .. }
                | Command::Diagnose
                | Command::Telemetry(_)
                | Command::Status { .. }
                | Command::Stop { .. }
                | Command::Revoke { .. }
                | Command::Connect { .. }
                | Command::McpConfig { .. }
                | Command::Skills { .. }
                | Command::Update { .. }
                | Command::CheckUpdate { .. }
                | Command::Channel { .. }
                | Command::History { .. }
                | Command::Extension { .. }
                | Command::Autostart { .. }
        )
}

/// One printed line, in this product's names while renaming is on.
pub(crate) fn text(line: &str) -> Cow<'_, str> {
    if ACTIVE.load(Ordering::Relaxed) {
        rename(line)
    } else {
        Cow::Borrowed(line)
    }
}

/// "Cua Driver" becomes the display name, and `cua-driver` the command name
/// where it is one: not inside a path, URL, package or longer name
/// (`~/.cua-driver`, cua.ai/docs/cua-driver, @trycua/cua-driver,
/// cua-driver-rs).
fn rename(text: &str) -> Cow<'_, str> {
    const COMMAND: &str = "cua-driver";
    if !text.contains("Cua Driver") && !text.contains(COMMAND) {
        return Cow::Borrowed(text);
    }
    let text = text
        .replace("Cua Driver Local", DISPLAY_NAME)
        .replace("Cua Driver", DISPLAY_NAME);
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    // The character before `rest`: the end of the previous match, or none.
    let mut previous = None;
    while let Some(at) = rest.find(COMMAND) {
        let before = rest[..at].chars().next_back().or(previous);
        let after = rest[at + COMMAND.len()..].chars().next();
        let standalone = !before.is_some_and(|c| c.is_alphanumeric() || "_/\\@-.".contains(c))
            && !after.is_some_and(|c| c.is_alphanumeric() || "_-".contains(c));
        out.push_str(&rest[..at]);
        out.push_str(if standalone { CLI_NAME } else { COMMAND });
        previous = Some('r');
        rest = &rest[at + COMMAND.len()..];
    }
    out.push_str(rest);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_product_and_its_command() {
        for (before, after) in [
            (
                "Opening Cua Driver to set up its permissions.",
                "Opening Deskmate Driver to set up its permissions.",
            ),
            (
                "Cua Driver sends content-free product telemetry by default. Run `cua-driver telemetry disable` to stop it; `cua-driver telemetry status` shows the current setting.",
                "Deskmate Driver sends content-free product telemetry by default. Run `deskmate-driver telemetry disable` to stop it; `deskmate-driver telemetry status` shows the current setting.",
            ),
            (
                "Cua Driver Local's daemon; run cua-driver stop, then cua-driver.",
                "Deskmate Driver's daemon; run deskmate-driver stop, then deskmate-driver.",
            ),
            ("[cua-driver] All set.", "[deskmate-driver] All set."),
            ("Use /skill:cua-driver", "Use /skill:deskmate-driver"),
            ("cua-driver cua-driver", "deskmate-driver deskmate-driver"),
        ] {
            assert_eq!(rename(before), after);
        }
    }

    #[test]
    fn leaves_paths_urls_packages_and_other_names() {
        for kept in [
            "https://cua.ai/docs/cua-driver/guides/connect-your-agent",
            "~/.cua-driver/config.json and /usr/local/bin/cua-driver",
            "@trycua/cua-driver, cua-driver-rs-v0.75.4, cua-driver-uia, cua-driver_x",
            "/Applications/CuaDriver.app (com.trycua.driver)",
            "cua-drivercua-driver",
            "nothing to rename",
        ] {
            assert_eq!(rename(kept), kept);
        }
        assert!(matches!(rename("nothing to rename"), Cow::Borrowed(_)));
    }

    #[test]
    fn only_what_a_person_reads_is_renamed() {
        let grant = Command::Permissions {
            subcommand: "grant".to_owned(),
            json: false,
        };
        assert!(reads_as_text(&grant, false));
        assert!(reads_as_text(&Command::Diagnose, false));
        assert!(reads_as_text(&Command::Test { json: false }, false));
        assert!(!reads_as_text(&grant, true));
        assert!(!reads_as_text(&Command::ListTools, false));
        assert!(!reads_as_text(
            &Command::Describe("click".to_owned()),
            false
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_permission_guide_named_for_the_app_says_deskmate_driver() {
        use platform_macos::permissions::guide::{self, GuideStep};
        let mut texts = vec![
            guide::WINDOW_TITLE,
            guide::DONE_TITLE,
            guide::ADD_HINT,
            guide::TILE_NAME,
            guide::TILE_TOOLTIP,
        ];
        for step in [
            GuideStep::Accessibility,
            GuideStep::ScreenRecording,
            GuideStep::Done,
        ] {
            let copy = step.copy();
            texts.extend([copy.title, copy.why, copy.how, copy.note]);
        }
        for text in texts {
            let shown = guide::for_app(text, DISPLAY_NAME);
            assert!(!shown.contains("Cua Driver"), "{shown}");
        }
        assert_eq!(
            guide::for_app(guide::WINDOW_TITLE, DISPLAY_NAME),
            "Set up Deskmate Driver"
        );
    }
}
