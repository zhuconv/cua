// SPDX-License-Identifier: MIT

//! Skill pack of the source-built product, Deskmate Driver.
//!
//! `libs/cua-driver/deskmate/install.sh` generates the pack from upstream's
//! `Skills/cua-driver`, renamed for this product and with Deskmate's rules in
//! `DESKMATE.md`, and stages it in the installed package at
//! `<package home>/packages/current/Skills/deskmate-driver`, so it follows
//! every reinstall. Upstream's verbs would instead download or unpack
//! upstream's pack under the name `cua-driver`, which names another CLI and
//! lacks those rules. Here `skills` and the skill step of `connect` and
//! `mcp-config --client` only link the staged pack into the agents' skills
//! folders, as `deskmate-driver`. Nothing is downloaded, and a link or folder
//! already there is kept, except a link whose target is gone.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use cua_driver_core::local_identity::INSTALLER;

use super::{
    client_agents, ensure_skills_parent, is_symlink_or_junction, make_dir_symlink, remove_link,
    ClientSkills, LinkStatus, AGENTS,
};
use crate::bundle::LOCAL_CLI_NAME;

/// The pack's folder, its agent links and its frontmatter `name`.
const PACK_NAME: &str = LOCAL_CLI_NAME;

pub(super) fn run(subcommand: &str, flags: &[String]) {
    let result = match subcommand {
        "install" | "update" => link_everywhere(flags),
        "uninstall" => unlink_everywhere(),
        "status" => status(),
        "path" => installed_pack().map(|pack| println!("{}", pack.display())),
        other => {
            eprintln!("Unknown skills subcommand: {other:?}");
            eprintln!("Usage: {LOCAL_CLI_NAME} skills {{install|update|uninstall|status|path}}");
            std::process::exit(64);
        }
    };
    if let Err(error) = result {
        eprintln!("{LOCAL_CLI_NAME} skills {subcommand}: {error:#}");
        std::process::exit(1);
    }
}

/// Where the installer stages the pack.
fn installed_pack() -> Result<PathBuf> {
    let home = crate::bundle::app_paths()
        .package_home
        .ok_or_else(|| anyhow!("HOME not set"))?;
    Ok(pack_in(&home))
}

fn pack_in(package_home: &Path) -> PathBuf {
    package_home
        .join("packages")
        .join("current")
        .join("Skills")
        .join(PACK_NAME)
}

fn require_installed_pack() -> Result<PathBuf> {
    let pack = installed_pack()?;
    if !pack.join("SKILL.md").is_file() {
        bail!(
            "no skill pack at {}: install the driver with {INSTALLER}",
            pack.display()
        );
    }
    Ok(pack)
}

/// Links `pack` into one agent's skills folder `parent` as `deskmate-driver`,
/// creating `parent` only when the agent's `install_marker` folder exists.
fn link(parent: &Path, install_marker: Option<&Path>, pack: &Path) -> Result<LinkStatus> {
    if !ensure_skills_parent(parent, install_marker)? {
        return Ok(LinkStatus::NotDetected);
    }
    let link = parent.join(PACK_NAME);
    if link.symlink_metadata().is_ok() {
        if link.exists() || !is_symlink_or_junction(&link) {
            return Ok(LinkStatus::Existing);
        }
        remove_link(&link)?;
    }
    make_dir_symlink(pack, &link)
        .with_context(|| format!("symlink {} -> {}", link.display(), pack.display()))?;
    Ok(LinkStatus::Created)
}

fn link_everywhere(flags: &[String]) -> Result<()> {
    let pack = require_installed_pack()?;
    if !flags.is_empty() {
        println!(
            "(ignoring {}: {LOCAL_CLI_NAME} links the pack its installer generated)",
            flags.join(" ")
        );
    }
    println!("Skill pack: {}", pack.display());
    let mut detected_any = false;
    for agent in AGENTS {
        let outcome = agent.parent_path().and_then(|parent| {
            let marker = agent.install_marker_path()?;
            let status = link(&parent, marker.as_deref(), &pack)?;
            Ok((parent.join(PACK_NAME), status))
        });
        match outcome {
            Ok((at, LinkStatus::Created)) => {
                detected_any = true;
                println!("  ✅ linked {} skill at {}", agent.label, at.display());
            }
            Ok((at, LinkStatus::Existing)) => {
                detected_any = true;
                println!(
                    "  {} skill link already exists at {} (skipping)",
                    agent.label,
                    at.display()
                );
            }
            Ok((_, LinkStatus::NotDetected)) => {}
            Err(error) => eprintln!("  warning: failed to link {}: {error:#}", agent.label),
        }
    }
    if !detected_any {
        println!("(No supported agent installation or skills directory detected. Install an agent, then re-run.)");
    }
    Ok(())
}

/// Removes the agents' `deskmate-driver` links. The pack stays: it belongs
/// to the installed package.
fn unlink_everywhere() -> Result<()> {
    let mut removed_any = false;
    for agent in AGENTS {
        let Ok(parent) = agent.parent_path() else {
            continue;
        };
        let link = parent.join(PACK_NAME);
        if link.symlink_metadata().is_err() {
            continue;
        }
        if is_symlink_or_junction(&link) {
            remove_link(&link)?;
            println!("  ✅ removed {} link at {}", agent.label, link.display());
            removed_any = true;
        } else {
            println!(
                "  {} link at {} is not a symlink/junction; leaving alone",
                agent.label,
                link.display()
            );
        }
    }
    if !removed_any {
        println!("(no agent skill links found)");
    }
    Ok(())
}

fn status() -> Result<()> {
    let pack = installed_pack()?;
    if pack.join("SKILL.md").is_file() {
        println!("Skill pack: {} ✅", pack.display());
    } else {
        println!(
            "Skill pack: missing at {} (install the driver with {INSTALLER})",
            pack.display()
        );
    }
    println!();
    println!("Agent links:");
    for agent in AGENTS {
        let Ok(parent) = agent.parent_path() else {
            continue;
        };
        let link = parent.join(PACK_NAME);
        if !parent.exists() {
            println!(
                "  {} — agent dir not present ({})",
                agent.label,
                parent.display()
            );
        } else if link.symlink_metadata().is_err() {
            println!("  {} — not linked ({})", agent.label, link.display());
        } else if let Ok(target) = std::fs::read_link(&link) {
            println!(
                "  {} — ✅ linked: {} → {}",
                agent.label,
                link.display(),
                target.display()
            );
        } else {
            println!(
                "  {} — non-symlink path at {} (left alone)",
                agent.label,
                link.display()
            );
        }
    }
    Ok(())
}

/// The skill step of `connect` and `mcp-config --client <client>`.
pub(super) fn install_for_client(client: &str) -> Result<ClientSkills> {
    let agents = client_agents(client);
    if agents.is_empty() {
        return Ok(ClientSkills::Unsupported);
    }
    let mut pack = None;
    let mut installed = Vec::new();
    let mut missing = Vec::new();
    for agent in agents {
        let parent = agent.parent_path()?;
        // As upstream: the client was named, so its own folder is enough to
        // create its skills folder.
        let marker = agent
            .install_marker_path()?
            .filter(|marker| marker.is_dir())
            .or_else(|| parent.parent().map(Path::to_path_buf));
        if !(parent.is_dir() || marker.as_deref().is_some_and(Path::is_dir)) {
            missing.push(agent.label);
            continue;
        }
        if pack.is_none() {
            pack = Some(require_installed_pack()?);
        }
        let pack = pack.as_deref().expect("set above");
        let at = parent.join(PACK_NAME);
        match link(&parent, marker.as_deref(), pack)? {
            LinkStatus::Created => installed.push((agent.label, at, true)),
            LinkStatus::Existing => installed.push((agent.label, at, false)),
            LinkStatus::NotDetected => missing.push(agent.label),
        }
    }
    Ok(if installed.is_empty() {
        ClientSkills::NotFound(missing)
    } else {
        ClientSkills::Installed(installed)
    })
}

/// The line `mcp-config --client <client>` prints about the skill pack.
pub(super) fn client_skills_line(client: &str, outcome: Result<ClientSkills>) -> Option<String> {
    let cli = LOCAL_CLI_NAME;
    match outcome {
        Ok(ClientSkills::Unsupported) => None,
        Ok(ClientSkills::Installed(links)) => {
            let names = links
                .iter()
                .map(|(label, _, _)| *label)
                .collect::<Vec<_>>()
                .join(", ");
            let paths = links
                .iter()
                .map(|(_, path, _)| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ");
            Some(if links.iter().all(|(_, _, created)| !created) {
                format!("{cli}: the skill pack for {names} is already linked at {paths}.")
            } else {
                format!(
                    "{cli}: linked the skill pack for {names} at {paths} \
                     (skip with --no-skills, remove with `{cli} skills uninstall`)."
                )
            })
        }
        Ok(ClientSkills::NotFound(labels)) => Some(format!(
            "{cli}: no {} folder found yet, so the skill pack was not linked. \
             Run `{cli} skills install` once the agent has started.",
            labels.join(" or ")
        )),
        Err(error) => Some(format!(
            "{cli}: could not link the skill pack for {client}: {error:#}. \
             Run `{cli} skills install` to retry."
        )),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn staged_pack(root: &Path) -> PathBuf {
        let pack = pack_in(&root.join(".deskmate-driver"));
        std::fs::create_dir_all(&pack).unwrap();
        std::fs::write(pack.join("SKILL.md"), "---\nname: deskmate-driver\n---\n").unwrap();
        pack
    }

    #[test]
    fn the_pack_is_named_for_the_product_and_staged_in_the_current_package() {
        assert_eq!(PACK_NAME, "deskmate-driver");
        assert_eq!(
            pack_in(Path::new("/h/.deskmate-driver")),
            Path::new("/h/.deskmate-driver/packages/current/Skills/deskmate-driver")
        );
        let home = tempdir().unwrap();
        let mut env = crate::env_vars::Overrides::new();
        env.set("CUA_DRIVER_RS_HOME", home.path());
        assert_eq!(installed_pack().unwrap(), pack_in(home.path()));
        assert!(require_installed_pack()
            .unwrap_err()
            .to_string()
            .contains(INSTALLER));
        std::fs::create_dir_all(pack_in(home.path())).unwrap();
        std::fs::write(pack_in(home.path()).join("SKILL.md"), "skill").unwrap();
        assert_eq!(require_installed_pack().unwrap(), pack_in(home.path()));
    }

    #[test]
    fn links_the_installed_pack_once_under_its_own_name() {
        let root = tempdir().unwrap();
        let pack = staged_pack(root.path());
        let parent = root.path().join(".claude/skills");
        let marker = root.path().join(".claude");
        std::fs::create_dir_all(&marker).unwrap();

        assert_eq!(
            link(&parent, Some(&marker), &pack).unwrap(),
            LinkStatus::Created
        );
        assert_eq!(
            std::fs::read_link(parent.join("deskmate-driver")).unwrap(),
            pack
        );
        assert!(!parent.join("cua-driver").exists());
        assert_eq!(
            link(&parent, Some(&marker), &pack).unwrap(),
            LinkStatus::Existing
        );
    }

    #[test]
    fn keeps_folders_and_live_links_but_replaces_a_dangling_link() {
        let root = tempdir().unwrap();
        let pack = staged_pack(root.path());

        let kept = root.path().join("kept/skills");
        std::fs::create_dir_all(kept.join("deskmate-driver")).unwrap();
        assert_eq!(link(&kept, None, &pack).unwrap(), LinkStatus::Existing);
        assert!(std::fs::read_link(kept.join("deskmate-driver")).is_err());

        let elsewhere = root.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let live = root.path().join("live/skills");
        std::fs::create_dir_all(&live).unwrap();
        std::os::unix::fs::symlink(&elsewhere, live.join("deskmate-driver")).unwrap();
        assert_eq!(link(&live, None, &pack).unwrap(), LinkStatus::Existing);
        assert_eq!(
            std::fs::read_link(live.join("deskmate-driver")).unwrap(),
            elsewhere
        );

        let dangling = root.path().join("dangling/skills");
        std::fs::create_dir_all(&dangling).unwrap();
        std::os::unix::fs::symlink(root.path().join("gone"), dangling.join("deskmate-driver"))
            .unwrap();
        assert_eq!(link(&dangling, None, &pack).unwrap(), LinkStatus::Created);
        assert_eq!(
            std::fs::read_link(dangling.join("deskmate-driver")).unwrap(),
            pack
        );
    }

    #[test]
    fn an_agent_that_is_not_installed_is_not_linked() {
        let root = tempdir().unwrap();
        let pack = staged_pack(root.path());
        let parent = root.path().join(".agents/skills");
        let marker = root.path().join(".codex");
        assert_eq!(
            link(&parent, Some(&marker), &pack).unwrap(),
            LinkStatus::NotDetected
        );
        assert!(!parent.exists());
    }

    #[test]
    fn client_lines_name_this_product() {
        let at = PathBuf::from("/h/.claude/skills/deskmate-driver");
        let created = client_skills_line(
            "claude",
            Ok(ClientSkills::Installed(vec![(
                "Claude Code",
                at.clone(),
                true,
            )])),
        )
        .unwrap();
        assert!(created.starts_with("deskmate-driver: linked the skill pack for Claude Code"));
        assert!(created.contains("`deskmate-driver skills uninstall`"));
        assert!(!created.contains("cua-driver"));
        let existing = client_skills_line(
            "claude",
            Ok(ClientSkills::Installed(vec![("Claude Code", at, false)])),
        )
        .unwrap();
        assert!(existing.contains("already linked"));
        assert_eq!(
            client_skills_line("qwen", Ok(ClientSkills::Unsupported)),
            None
        );
        let failed = client_skills_line("codex", Err(anyhow!("no pack"))).unwrap();
        assert!(failed.contains("`deskmate-driver skills install`"));
    }
}
