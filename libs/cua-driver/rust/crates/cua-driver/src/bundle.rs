// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! Installed-product identity.
//!
//! Release and source builds deliberately use different executable/app names.
//! Deriving the channel from the canonical executable path keeps every runtime
//! entry point (MCP proxy, daemon, status, autostart) in the same namespace
//! without a mutable "active version" switch.

use std::path::Path;

use cua_driver_core::local_identity;
use cua_driver_core::paths::{AppPaths, LOCAL_NAMESPACE, RELEASE_NAMESPACE};

pub const RELEASE_CLI_NAME: &str = "cua-driver";
pub const LOCAL_CLI_NAME: &str = local_identity::CLI_NAME;

#[cfg(target_os = "macos")]
pub const RELEASE_APP_NAME: &str = "CuaDriver";
#[cfg(target_os = "macos")]
pub const LOCAL_APP_NAME: &str = local_identity::APP_NAME;
#[cfg(target_os = "macos")]
pub const RELEASE_BUNDLE_ID: &str = "com.trycua.driver";
#[cfg(target_os = "macos")]
pub const LOCAL_BUNDLE_ID: &str = local_identity::BUNDLE_ID;

pub(crate) fn path_is_local(path: &Path) -> bool {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    file_name == LOCAL_CLI_NAME
        || file_name == format!("{LOCAL_CLI_NAME}.exe")
        || path.components().any(|component| {
            component
                .as_os_str()
                .to_str()
                .and_then(|name| name.strip_suffix(".app"))
                == Some(local_identity::APP_NAME)
        })
}

/// Whether this process is the explicitly-installed source-build product.
pub fn is_local_installation() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|path| std::fs::canonicalize(path).ok())
        .is_some_and(|path| path_is_local(&path))
}

pub fn cli_name() -> &'static str {
    if is_local_installation() {
        LOCAL_CLI_NAME
    } else {
        RELEASE_CLI_NAME
    }
}

pub fn state_namespace() -> &'static str {
    if is_local_installation() {
        LOCAL_NAMESPACE
    } else {
        RELEASE_NAMESPACE
    }
}

/// This installation's per-user locations.
pub fn app_paths() -> AppPaths {
    AppPaths::from_env(state_namespace(), &crate::env_vars::var_os)
}

#[cfg(target_os = "windows")]
pub fn autostart_task_name() -> &'static str {
    if is_local_installation() {
        "cua-driver-local-serve"
    } else {
        "cua-driver-serve"
    }
}

#[cfg(target_os = "macos")]
pub fn app_name() -> &'static str {
    if is_local_installation() {
        LOCAL_APP_NAME
    } else {
        RELEASE_APP_NAME
    }
}

/// The installed app. Upstream's builds live in `/Applications`; the
/// source-built product lives in its hidden folder in the person's home
/// ([`local_identity::app_bundle_in`]), never at `/Applications/Deskmate.app`,
/// which is the Deskmate app itself.
#[cfg(target_os = "macos")]
pub fn app_bundle_path() -> String {
    if is_local_installation() {
        let home = crate::env_vars::var_os("HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_default();
        return local_identity::app_bundle_in(&home).display().to_string();
    }
    format!("/Applications/{}.app", app_name())
}

#[cfg(target_os = "macos")]
pub fn bundle_id() -> &'static str {
    if is_local_installation() {
        LOCAL_BUNDLE_ID
    } else {
        RELEASE_BUNDLE_ID
    }
}

/// A bundled daemon already has its stable TCC responsibility identity and
/// must not disclaim it during startup.
#[cfg(target_os = "macos")]
pub fn is_executable_inside_cuadriver_app() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|path| std::fs::canonicalize(path).ok())
        .is_some_and(|path| {
            path.to_str().is_some_and(|path| {
                path.contains("/CuaDriver.app/Contents/MacOS/")
                    || path.contains(&format!("/{LOCAL_APP_NAME}.app/Contents/MacOS/"))
            })
        })
}

/// Returns `true` when the env var is one of `1|true|yes|on`
/// (case-insensitive). Anything else, including unset, is falsy.
#[cfg(all(target_os = "windows", test))]
pub fn is_env_truthy(name: &str) -> bool {
    match crate::env_vars::var(name) {
        Some(value) => matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_identity_requires_the_explicit_local_product_name() {
        assert!(path_is_local(Path::new(
            "/Users/me/.deskmate-driver/Deskmate.app/Contents/MacOS/deskmate"
        )));
        assert!(path_is_local(Path::new("/dev/.deskmate-driver/deskmate.exe")));
        assert!(path_is_local(Path::new(
            "/Users/me/.deskmate-driver/packages/current/Deskmate.app/Contents/MacOS/other"
        )));
        assert!(!path_is_local(Path::new(
            "/Applications/CuaDriver.app/Contents/MacOS/cua-driver"
        )));
        assert!(!path_is_local(Path::new("/tmp/deskmate-test")));
        // Upstream's own source build is another product, not this one.
        assert!(!path_is_local(Path::new(
            "/Applications/CuaDriverLocal.app/Contents/MacOS/cua-driver-local"
        )));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_local_product_is_deskmate() {
        assert_eq!(LOCAL_CLI_NAME, "deskmate");
        assert_eq!(LOCAL_APP_NAME, "Deskmate");
        assert_eq!(LOCAL_BUNDLE_ID, "io.github.zhuconv.deskmate.driver");
        assert_eq!(LOCAL_NAMESPACE, "deskmate-driver");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn env_truthiness_is_strict() {
        let name = "CUA_DRIVER_RS_TEST_TRUTHY";
        let mut env = crate::env_vars::Overrides::new();
        for value in ["1", "true", "TRUE", "Yes", "on", " 1 "] {
            env.set(name, value);
            assert!(is_env_truthy(name), "expected truthy for {value:?}");
        }
        for value in ["0", "false", "no", "off", ""] {
            env.set(name, value);
            assert!(!is_env_truthy(name), "expected falsy for {value:?}");
        }
    }
}
