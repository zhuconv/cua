// SPDX-License-Identifier: MIT

//! The names of the source-built local product.
//!
//! Upstream installs a source build as Cua Driver Local
//! (`/Applications/CuaDriverLocal.app`, `cua-driver-local`). In this fork that
//! product is the driver the Deskmate app runs, installed by
//! `libs/cua-driver/deskmate/install.sh`. People and agents know it as
//! Deskmate: macOS lists its permissions under Deskmate, its command is
//! `deskmate` and its MCP server is `deskmate`. Its files and identifiers say
//! `deskmate-driver`, so they never mix with the Deskmate app's own. Its names
//! live here, so upstream's files only refer to them; the installer's copies
//! of the same names are in `libs/cua-driver/deskmate/_rebrand.sh`.

use std::path::{Path, PathBuf};

/// Per-user namespace: `~/.deskmate-driver`, the daemon socket under
/// `~/Library/Caches/deskmate-driver/`.
pub const NAMESPACE: &str = "deskmate-driver";

/// The executable, its CLI link, and the installed skill pack's name.
pub const CLI_NAME: &str = "deskmate";

/// The name `connect` and `mcp-config` register the MCP server under, so an
/// agent's tools are `mcp__deskmate__*`, as the skill names them.
pub const MCP_SERVER_NAME: &str = "deskmate";

/// Whether product telemetry is on when nothing says otherwise (no opt-out
/// variable, shared setting or `telemetry enable|disable`): Deskmate sends it
/// only once the person turns it on. Upstream's default is on.
pub const TELEMETRY_DEFAULT_ENABLED: bool = false;

/// The name a person reads: the app's name in macOS (its CFBundleName and
/// CFBundleDisplayName) and the product named in what the CLI prints.
pub const DISPLAY_NAME: &str = "Deskmate";

/// The macOS app bundle, without `.app`. System Settings lists an app's
/// permissions under its file name, so the file is `Deskmate.app`.
pub const APP_NAME: &str = "Deskmate";

/// The app's bundle identifier, which macOS keys the person's permission
/// grants on.
pub const BUNDLE_ID: &str = "io.github.zhuconv.deskmate.driver";

/// Label of the LaunchAgent that `install.sh --autostart` writes.
pub const LAUNCH_AGENT_LABEL: &str = "io.github.zhuconv.deskmate-driver";

/// The script that builds and installs this product from a checkout.
pub const INSTALLER: &str = "libs/cua-driver/deskmate/install.sh";

/// Where the installer puts the app: `~/.deskmate-driver/Deskmate.app`.
/// `/Applications/Deskmate.app` is the Deskmate app itself, and a hidden
/// folder keeps this second Deskmate.app out of Finder's Applications,
/// Launchpad and Spotlight, so a person finds one Deskmate.
pub fn app_bundle_in(home: &Path) -> PathBuf {
    home.join(format!(".{NAMESPACE}"))
        .join(format!("{APP_NAME}.app"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deskmate_is_the_local_product() {
        assert_eq!(NAMESPACE, "deskmate-driver");
        assert_eq!(CLI_NAME, "deskmate");
        assert_eq!(MCP_SERVER_NAME, "deskmate");
        assert!(!TELEMETRY_DEFAULT_ENABLED);
        assert_eq!(DISPLAY_NAME, "Deskmate");
        assert_eq!(APP_NAME, "Deskmate");
        assert_eq!(BUNDLE_ID, "io.github.zhuconv.deskmate.driver");
        assert_eq!(crate::paths::LOCAL_NAMESPACE, NAMESPACE);
        assert_ne!(crate::paths::RELEASE_NAMESPACE, NAMESPACE);
    }

    #[test]
    fn the_app_lives_in_the_drivers_hidden_folder() {
        assert_eq!(
            app_bundle_in(Path::new("/Users/me")),
            Path::new("/Users/me/.deskmate-driver/Deskmate.app")
        );
    }
}
