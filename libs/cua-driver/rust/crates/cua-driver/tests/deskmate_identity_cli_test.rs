// SPDX-License-Identifier: MIT

//! The built driver, run under its source-built product's name (a hard link
//! named `deskmate-driver`), prints Deskmate Driver and its command where
//! upstream's build prints Cua Driver and `cua-driver`. Only commands that
//! print and exit run here, with a temporary home and telemetry off.

use std::path::{Path, PathBuf};
use std::process::Command;

/// A hard link, not a copy: macOS kills a copied ad-hoc-signed binary, and a
/// link keeps the name the driver reads its identity from.
fn as_deskmate_driver(dir: &Path) -> PathBuf {
    let link = dir.join("deskmate-driver");
    std::fs::hard_link(env!("CARGO_BIN_EXE_cua-driver"), &link).expect("link the driver");
    link
}

fn run(binary: &Path, home: &Path, args: &[&str]) -> String {
    let output = Command::new(binary)
        .args(args)
        .env("HOME", home)
        .env("CUA_DRIVER_RS_HOME", home)
        .env("CUA_DRIVER_RS_TELEMETRY_ENABLED", "0")
        .env("DO_NOT_TRACK", "1")
        .output()
        .expect("run the driver");
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).expect("UTF-8 output")
}

/// One test, so the link is made only after upstream's build has run: making
/// a link while another test starts the same file can get that start killed.
#[test]
fn each_build_prints_its_own_name_and_command() {
    let home = tempfile::tempdir().expect("temp home");
    // Upstream's build keeps its own names.
    let driver = Path::new(env!("CARGO_BIN_EXE_cua-driver"));
    let version = env!("CARGO_PKG_VERSION");

    assert_eq!(
        run(driver, home.path(), &["--version"]),
        format!("cua-driver {version}\n")
    );
    let help = run(driver, home.path(), &["--help"]);
    assert!(help.contains("Usage: cua-driver [SUBCOMMAND]"), "{help}");
    assert!(help.contains("Show whether Cua Driver can"), "{help}");
    assert!(!help.contains("Deskmate"), "{help}");

    // Run under the source-built product's name, it prints that name.
    let driver = as_deskmate_driver(home.path());

    assert_eq!(
        run(&driver, home.path(), &["--version"]),
        format!("deskmate-driver {version}\n")
    );

    let help = run(&driver, home.path(), &["--help"]);
    assert!(
        help.contains("Usage: deskmate-driver [SUBCOMMAND]"),
        "{help}"
    );
    assert!(
        help.contains("deskmate-driver permissions status   Show whether Deskmate Driver can"),
        "{help}"
    );
    assert!(help.contains("If Deskmate Driver isn't running"), "{help}");
    assert!(!help.contains("Cua Driver"), "{help}");
    assert!(!help.contains("cua-driver "), "{help}");

    let codex = run(
        &driver,
        home.path(),
        &["mcp-config", "--client", "codex", "--no-skills"],
    );
    assert_eq!(
        codex,
        format!(
            "codex mcp add deskmate-driver -- {} mcp\n",
            driver.display()
        )
    );
}
