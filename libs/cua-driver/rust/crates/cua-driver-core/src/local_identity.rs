// SPDX-License-Identifier: MIT

//! The names of the source-built local product.
//!
//! Upstream installs a source build as Cua Driver Local
//! (`/Applications/CuaDriverLocal.app`, `cua-driver-local`). In this fork that
//! product is Deskmate Driver, the driver the Deskmate app runs, installed by
//! `libs/cua-driver/deskmate/install.sh`. Its names live here, so upstream's
//! files only refer to them; the installer's copies of the same names are in
//! `libs/cua-driver/deskmate/_rebrand.sh`.

/// Per-user namespace: `~/.deskmate-driver`, the daemon socket under
/// `~/Library/Caches/deskmate-driver/`.
pub const NAMESPACE: &str = "deskmate-driver";

/// The executable, its CLI link, and the installed skill pack's name.
pub const CLI_NAME: &str = "deskmate-driver";

/// The name `connect` and `mcp-config` register the MCP server under, so an
/// agent's tools are `mcp__deskmate-driver__*`, as the skill names them.
pub const MCP_SERVER_NAME: &str = "deskmate-driver";

/// The name a person reads: the app's name in macOS (its CFBundleName and
/// CFBundleDisplayName) and the product named in what the CLI prints.
pub const DISPLAY_NAME: &str = "Deskmate Driver";

/// The macOS app bundle, without `.app`: `/Applications/DeskmateDriver.app`.
pub const APP_NAME: &str = "DeskmateDriver";

/// The app's bundle identifier, which macOS keys the person's permission
/// grants on.
pub const BUNDLE_ID: &str = "io.github.zhuconv.deskmate.driver";

/// Label of the LaunchAgent that `install.sh --autostart` writes.
pub const LAUNCH_AGENT_LABEL: &str = "io.github.zhuconv.deskmate-driver";

/// The script that builds and installs this product from a checkout.
pub const INSTALLER: &str = "libs/cua-driver/deskmate/install.sh";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deskmate_driver_is_the_local_product() {
        assert_eq!(NAMESPACE, "deskmate-driver");
        assert_eq!(CLI_NAME, "deskmate-driver");
        assert_eq!(MCP_SERVER_NAME, "deskmate-driver");
        assert_eq!(DISPLAY_NAME, "Deskmate Driver");
        assert_eq!(APP_NAME, "DeskmateDriver");
        assert_eq!(BUNDLE_ID, "io.github.zhuconv.deskmate.driver");
        assert_eq!(crate::paths::LOCAL_NAMESPACE, NAMESPACE);
        assert_ne!(crate::paths::RELEASE_NAMESPACE, NAMESPACE);
    }
}
