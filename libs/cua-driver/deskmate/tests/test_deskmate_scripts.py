"""The installer, uninstaller and generated skill pack of the driver Deskmate runs.

Nothing here builds, installs or touches the real home or a running driver:
the generators write to temporary folders, the installer and uninstaller run
against a fake home on a pretend Linux host (so no app bundle is made), and
every command that could stop or inspect a real process or permission (pkill,
pgrep, launchctl, systemctl, tccutil, sudo) is a stub.

Run offline with: uv run --offline --with pytest pytest libs/cua-driver/deskmate/tests
"""

from __future__ import annotations

import json
import os
from pathlib import Path
import plistlib
import re
import subprocess

import pytest

REPO_ROOT = Path(__file__).resolve().parents[4]
DESKMATE = REPO_ROOT / "libs/cua-driver/deskmate"
UPSTREAM_SCRIPTS = REPO_ROOT / "libs/cua-driver/scripts"
UPSTREAM_SKILL = REPO_ROOT / "libs/cua-driver/rust/Skills/cua-driver"
UPSTREAM_BUNDLE = REPO_ROOT / "libs/cua-driver/rust/scripts/CuaDriverBundle"
LOCAL_IDENTITY = REPO_ROOT / "libs/cua-driver/rust/crates/cua-driver-core/src/local_identity.rs"
OLD_NAMES = ("cua-driver-local", "CuaDriverLocal", "Cua Driver Local", "com.trycua.driver.local")
# This fork's names before the driver became Deskmate, and the Deskmate app,
# which nothing generated may name.
FORMER_NAMES = ("DeskmateDriver", "Deskmate Driver", "/Applications/Deskmate.app")


def _bash(script: str, *args: str, env: dict[str, str] | None = None) -> str:
    """Runs `script` in macOS's bash 3.2 with _rebrand.sh sourced."""
    result = subprocess.run(
        ["/bin/bash", "-c", f'set -euo pipefail; DESKMATE_DIR="$1"; shift; . "$DESKMATE_DIR/_rebrand.sh"; {script}', "_", str(DESKMATE), *args],
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )
    assert result.returncode == 0, result.stdout + result.stderr
    return result.stdout


def _rename_skill_text(text: str) -> str:
    result = subprocess.run(
        ["/bin/bash", "-c", 'DESKMATE_DIR="$1"; . "$DESKMATE_DIR/_rebrand.sh"; deskmate_rebrand_skill_text', "_", str(DESKMATE)],
        input=text,
        text=True,
        capture_output=True,
        check=True,
    )
    return result.stdout


def _rust_identity() -> dict[str, str]:
    text = LOCAL_IDENTITY.read_text(encoding="utf-8")
    return dict(re.findall(r'pub const (\w+): &str = "([^"]+)";', text))


def _files(root: Path) -> dict[str, bytes]:
    return {str(path.relative_to(root)): path.read_bytes() for path in sorted(root.rglob("*")) if path.is_file()}


def _usage_texts(plist: Path) -> dict[str, str]:
    values = plistlib.loads(plist.read_bytes())
    return {key: value for key, value in values.items() if key.endswith("UsageDescription")}


@pytest.fixture(scope="module")
def generated(tmp_path_factory: pytest.TempPathFactory) -> Path:
    out = tmp_path_factory.mktemp("generated")
    before = (_files(UPSTREAM_SKILL), _files(UPSTREAM_BUNDLE))
    _bash('deskmate_generate_skill "$1/Skills"; deskmate_generate_install "$1"; deskmate_generate_uninstall "$1"', str(out))
    assert (_files(UPSTREAM_SKILL), _files(UPSTREAM_BUNDLE)) == before
    return out


def test_shell_and_rust_agree_on_the_names() -> None:
    rust = _rust_identity()
    shell = _bash(
        'printf "%s\\n" "$DESKMATE_CLI" "$DESKMATE_NAMESPACE" "$DESKMATE_APP" "$DESKMATE_APP_IN_SCRIPTS"'
        ' "$DESKMATE_BUNDLE_ID" "$DESKMATE_DISPLAY_NAME"',
        env=dict(os.environ, HOME="/h"),
    ).splitlines()
    assert shell == [
        rust["CLI_NAME"],
        rust["NAMESPACE"],
        f"/h/.{rust['NAMESPACE']}/{rust['APP_NAME']}.app",
        f"$HOME/.{rust['NAMESPACE']}/{rust['APP_NAME']}.app",
        rust["BUNDLE_ID"],
        rust["DISPLAY_NAME"],
    ]
    assert rust["DISPLAY_NAME"] == rust["APP_NAME"] == "Deskmate"
    assert rust["CLI_NAME"] == rust["MCP_SERVER_NAME"] == "deskmate"
    assert rust["NAMESPACE"] == "deskmate-driver"
    assert rust["BUNDLE_ID"] == "io.github.zhuconv.deskmate.driver"
    assert (REPO_ROOT / rust["INSTALLER"]).is_file()


def test_skill_text_renames_commands_servers_and_product_but_not_urls_or_artifacts() -> None:
    cases = {
        "cua-driver call list_apps; cua-driver cua-driver": "deskmate call list_apps; deskmate deskmate",
        "`cua-driver doctor`": "`deskmate doctor`",
        "# cua-driver: macOS specifics": "# deskmate: macOS specifics",
        '{"mcpServers": {"cua-driver": {"command": "cua-driver"}}}': '{"mcpServers": {"deskmate": {"command": "deskmate"}}}',
        "mcp__cua-driver__click": "mcp__deskmate__click",
        "~/.cua-driver/config.json": "~/.deskmate-driver/config.json",
        "~/.cua-driver-local/packages": "~/.deskmate-driver/packages",
        "`cua-driver-local` and `CuaDriverLocal.app`": "`deskmate` and `Deskmate.app`",
        "`/Applications/CuaDriverLocal.app`": "`~/.deskmate-driver/Deskmate.app`",
        "Cua Driver Local (com.trycua.driver.local)": "Deskmate (io.github.zhuconv.deskmate.driver)",
        "libs/cua-driver/scripts/install-local.sh": "libs/cua-driver/deskmate/install.sh",
        # Kept: URLs, repo paths, packages, release artifacts and other names.
        "https://cua.ai/docs/cua-driver": "https://cua.ai/docs/cua-driver",
        "https://github.com/trycua/cua/tree/main/libs/cua-driver/rust": "https://github.com/trycua/cua/tree/main/libs/cua-driver/rust",
        "Skills/cua-driver/EMBEDDING.md": "Skills/cua-driver/EMBEDDING.md",
        "import { CuaDriver } from '@trycua/cua-driver';": "import { CuaDriver } from '@trycua/cua-driver';",
        "cua-driver-rs-v0.75.4-skills.tar.gz": "cua-driver-rs-v0.75.4-skills.tar.gz",
        "schtasks /Run /TN cua-driver-serve": "schtasks /Run /TN cua-driver-serve",
        "the cua-driver-uia pipe": "the cua-driver-uia pipe",
        "CuaDriver.app (com.trycua.driver), Cua Driver": "CuaDriver.app (com.trycua.driver), Cua Driver",
        "<string>com.example.cua-driver.privacy</string>": "<string>com.example.cua-driver.privacy</string>",
    }
    for before, after in cases.items():
        assert _rename_skill_text(before + "\n") == after + "\n", before


def test_generated_skill_is_deskmate_with_its_rules(generated: Path) -> None:
    pack = generated / "Skills/deskmate"
    assert sorted(path.name for path in pack.iterdir()) == sorted(
        [path.name for path in UPSTREAM_SKILL.iterdir()] + ["DESKMATE.md"]
    )
    skill = (pack / "SKILL.md").read_text(encoding="utf-8")
    lines = skill.splitlines()
    assert lines[0] == "---"
    assert "name: deskmate" in lines
    assert "via the deskmate CLI (default) or MCP server" in skill
    assert "        - deskmate" in lines
    assert "    homepage: https://cua.ai/docs/cua-driver" in lines
    title = lines.index("# deskmate")
    assert lines[title + 1 : title + 3] == [
        "",
        "> **Deskmate:** read [DESKMATE.md](DESKMATE.md) first. Its rules come before the rest of this skill.",
    ]
    assert (pack / "DESKMATE.md").read_bytes() == (DESKMATE / "skill/DESKMATE.md").read_bytes()
    for path in pack.iterdir():
        text = path.read_text(encoding="utf-8")
        assert "mcp__cua-driver__" not in text, path.name
        for name in OLD_NAMES:
            assert name not in text, (path.name, name)
        if path.name != "DESKMATE.md":
            for name in FORMER_NAMES:
                assert name not in text, (path.name, name)
    rules = (pack / "DESKMATE.md").read_text(encoding="utf-8")
    assert "`~/.deskmate-driver/Deskmate.app`" in rules
    assert "DeskmateDriver" not in rules and "Deskmate Driver" not in rules


def test_deskmate_rules_name_the_tools_and_codes_the_driver_uses() -> None:
    rules = (DESKMATE / "skill/DESKMATE.md").read_text(encoding="utf-8")
    rust = REPO_ROOT / "libs/cua-driver/rust/crates"
    human_control = (rust / "cua-driver-core/src/human_control.rs").read_text(encoding="utf-8")
    for fact in (
        'pub const USER_IN_CONTROL: &str = "user_in_control";',
        "pub const ASK_WINDOW: Duration = Duration::from_secs(10);",
        'name: "hand_off".into()',
        'name: "claim_control".into()',
        '"sign_in", "irreversible", "human_check", "foreground", "other"',
        'pub const FOREGROUND_NEEDS_YES: &str = "foreground_needs_yes";',
        'Self::HandedBack => "handed_back"',
    ):
        assert fact in human_control, fact
    for words in ("`user_in_control`", "up to 10 s", "`hand_off`", "`claim_control`", "`handed_back`",
                  "`sign_in`", "`irreversible`", "`human_check`", "`other`", "`agent_display`", "`update --apply`",
                  "`foreground`", "`foreground_needs_yes`", "`delivery_mode: \"foreground\"`"):
        assert words in rules, words
    agent_display = (rust / "platform-macos/src/tools/agent_display.rs").read_text(encoding="utf-8")
    assert 'const ALLOW_ENV: &str = "DESKMATE_DRIVER_AGENT_DISPLAY";' in agent_display


def test_generated_installer_installs_deskmate_and_keeps_the_signing_identity(generated: Path) -> None:
    installer = (generated / "_install-local-rust.sh").read_text(encoding="utf-8")
    signing = (generated / "_local-signing.sh").read_text(encoding="utf-8")
    label = _rust_identity()["LAUNCH_AGENT_LABEL"]
    for line in (
        'HOME_DIR="${CUA_DRIVER_LOCAL_HOME:-$HOME/.deskmate-driver}"',
        'APP_DEST="$HOME/.deskmate-driver/Deskmate.app"',
        'APP_STAGE="$VERSIONED_DIR/Deskmate.app"',
        'plutil -replace CFBundleExecutable -string "deskmate" \\',
        'plutil -replace CFBundleIdentifier -string "io.github.zhuconv.deskmate.driver" \\',
        'plutil -replace CFBundleName -string "Deskmate" \\',
        'plutil -replace CFBundleDisplayName -string "Deskmate" \\',
        'BIN_TARGET="$APP_DEST/Contents/MacOS/deskmate"',
        'ln -sf "$BIN_TARGET" "$BIN_DIR/deskmate"',
        'SOURCE_SKILLS="$DESKMATE_GENERATED/Skills/deskmate"',
        'STAGED_SKILLS="$VERSIONED_DIR/Skills/deskmate"',
        '. "$DESKMATE_GENERATED/_local-signing.sh"',
        'HINTS_TXT="$DESKMATE_GENERATED/post-install-hints.txt"',
        'SKELETON="$DESKMATE_GENERATED/DeskmateBundle"',
        f"<key>Label</key><string>{label}</string>",
    ):
        assert line in installer, line
    assert 'CUA_LOCAL_SIGN_CN="CuaDriver Local Signing (cua-driver-rs)"' in signing
    assert '"$HOME/Library/Keychains/cua-driver-signing.keychain-db"' in signing
    assert 'local bundle_id="io.github.zhuconv.deskmate.driver"' in signing
    assert "bash libs/cua-driver/deskmate/install.sh --require-stable-signing" in signing
    hints = (generated / "post-install-hints.txt").read_text(encoding="utf-8")
    assert "every dialog and\n     Settings entry names Deskmate, not your terminal." in hints
    uninstaller = (generated / "uninstall-local.sh").read_text(encoding="utf-8")
    for text in (installer, signing, hints, uninstaller):
        for name in (*OLD_NAMES, *FORMER_NAMES, "Cua Driver"):
            assert name not in text, name
    for script in ("_install-local-rust.sh", "_local-signing.sh", "uninstall-local.sh"):
        subprocess.run(["/bin/bash", "-n", str(generated / script)], check=True)


def test_app_template_names_deskmate_in_every_permission_prompt_with_its_icon(generated: Path) -> None:
    template = generated / "DeskmateBundle"
    plist = template / "Contents/Info.plist"
    usage = _usage_texts(plist)
    assert set(usage) == set(_usage_texts(UPSTREAM_BUNDLE / "Contents/Info.plist"))
    assert {"NSScreenCaptureUsageDescription", "NSAppleEventsUsageDescription"} <= set(usage)
    for key, text in usage.items():
        assert "Deskmate" in text, key
        assert not re.search(r"cua[ -]?driver", text, re.IGNORECASE), key
    values = plistlib.loads(plist.read_bytes())
    assert values["CFBundleName"] == values["CFBundleDisplayName"] == "Deskmate"
    assert values["CFBundleIconFile"] == "AppIcon"
    # Everything but those texts and names is upstream's template as it is.
    upstream = plistlib.loads((UPSTREAM_BUNDLE / "Contents/Info.plist").read_bytes())
    unchanged = set(upstream) - set(usage) - {"CFBundleName", "CFBundleDisplayName"}
    assert {key: values[key] for key in unchanged} == {key: upstream[key] for key in unchanged}
    # The Deskmate app's icon in place of upstream's; every other file as it is.
    files = _files(template)
    del files["Contents/Info.plist"]
    assert files.pop("Contents/Resources/AppIcon.icns") == (DESKMATE / "AppIcon.icns").read_bytes()
    expected = _files(UPSTREAM_BUNDLE)
    del expected["Contents/Info.plist"]
    assert expected.pop("Contents/Resources/AppIcon.icns") != (DESKMATE / "AppIcon.icns").read_bytes()
    assert files == expected


@pytest.mark.parametrize(
    "texts, complaint",
    [
        (["Cua Driver captures the screen."], "still names Cua Driver"),
        (["Deskmate captures the screen.", "CuaDriver uses Automation."], "still names Cua Driver"),
        (["Captures the screen."], "names Deskmate"),
        ([], "has no usage texts"),
    ],
)
def test_usage_text_check_stops_an_install_that_would_name_cua_driver(
    tmp_path: Path, texts: list[str], complaint: str
) -> None:
    keys = ["NSScreenCaptureUsageDescription", "NSAppleEventsUsageDescription"]
    plist = tmp_path / "Info.plist"
    plist.write_bytes(plistlib.dumps({"CFBundleName": "Deskmate", **dict(zip(keys, texts))}))
    result = subprocess.run(
        ["/bin/bash", "-c", 'DESKMATE_DIR="$1"; . "$DESKMATE_DIR/_rebrand.sh"; deskmate_check_usage_texts "$2"',
         "_", str(DESKMATE), str(plist)],
        text=True, capture_output=True, check=False,
    )
    assert result.returncode == 1
    assert complaint in result.stderr


def test_generated_installer_runs_from_upstream_path_and_finds_this_checkout(generated: Path, tmp_path: Path) -> None:
    # `--help` returns after the source-commit lookup and before any build.
    env = dict(os.environ, DESKMATE_GENERATED=str(generated), PATH=_stubbed_path(tmp_path, linux=False))
    result = subprocess.run(
        [
            "/bin/bash",
            "-c",
            (generated / "_install-local-rust.sh").read_text(encoding="utf-8"),
            str(UPSTREAM_SCRIPTS / "_install-local-rust.sh"),
            "--help",
        ],
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "io.github.zhuconv.deskmate.driver (not your terminal)" in result.stdout
    assert "Install the visible deskmate symlink" in result.stdout


def test_wrappers_parse_under_macos_bash() -> None:
    for script in ("install.sh", "uninstall.sh", "_rebrand.sh"):
        subprocess.run(["/bin/bash", "-n", str(DESKMATE / script)], check=True)
    usage = subprocess.run(["/bin/bash", str(DESKMATE / "install.sh"), "--help"], text=True, capture_output=True, check=True)
    assert "--require-stable-signing" in usage.stdout


def _executable(path: Path, body: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f"#!/bin/sh\n{body}\n", encoding="utf-8")
    path.chmod(0o755)


def _stubbed_path(tmp_path: Path, *, linux: bool) -> str:
    """A PATH whose process, service and permission commands touch nothing."""
    fake_bin = tmp_path / "fake-bin"
    stubs = {"pkill": "exit 0", "pgrep": "exit 1", "launchctl": "exit 0", "systemctl": "exit 0",
             "tccutil": "exit 0", "sudo": "exit 0"}
    if linux:
        stubs["uname"] = 'case "${1:-}" in -m) echo x86_64 ;; *) echo Linux ;; esac'
    for name, body in stubs.items():
        _executable(fake_bin / name, body)
    return f"{fake_bin}:/usr/bin:/bin"


def test_uninstall_validate_only_names_only_deskmates_driver(tmp_path: Path) -> None:
    home = tmp_path / "home"
    home.mkdir()
    env = dict(
        os.environ,
        HOME=str(home),
        PATH=_stubbed_path(tmp_path, linux=False),
        # Cua Driver Local's settings must not steer this uninstall.
        CUA_DRIVER_LOCAL_HOME=str(home / ".cua-driver-local"),
        CUA_DRIVER_LOCAL_INSTALL_DIR=str(home / "elsewhere"),
    )
    result = subprocess.run(
        ["/bin/bash", str(DESKMATE / "uninstall.sh"), "--validate-only"],
        env=env, text=True, capture_output=True, check=True,
    )
    assert result.stdout.splitlines() == [
        f"cli={home}/.local/bin/deskmate",
        f"home={home}/.deskmate-driver",
        f"cache={home}/Library/Caches/deskmate-driver",
        f"app={home}/.deskmate-driver/Deskmate.app",
        "bundle=io.github.zhuconv.deskmate.driver",
        f"launchagent={home}/Library/LaunchAgents/io.github.zhuconv.deskmate-driver.plist",
        f"systemd={home}/.config/systemd/user/deskmate-driver.service",
    ]


def test_install_lays_out_deskmates_driver_on_a_pretend_linux_host(tmp_path: Path) -> None:
    # As upstream's own installer test does: a fake cargo, and Linux, so no
    # app bundle, signing or permission step runs. Only tmp_path is written.
    path = _stubbed_path(tmp_path, linux=True)
    _executable(tmp_path / "fake-bin/cargo", """set -eu
test "${1:-}" = build
mkdir -p "$CARGO_TARGET_DIR/release"
printf 'driver\\n' > "$CARGO_TARGET_DIR/release/cua-driver"
printf 'theme\\n' > "$CARGO_TARGET_DIR/release/cua-cursor-theme"
chmod +x "$CARGO_TARGET_DIR/release/cua-driver" "$CARGO_TARGET_DIR/release/cua-cursor-theme\"""")
    home = tmp_path / "home"
    home.mkdir()
    env = {key: value for key, value in os.environ.items() if key != "SUDO_USER"}
    env.update(
        HOME=str(home),
        PATH=path,
        CARGO_TARGET_DIR=str(tmp_path / "target"),
        CUA_DRIVER_SOURCE_SHA="a" * 40,
        # Cua Driver Local's settings must not steer this install.
        CUA_DRIVER_LOCAL_HOME=str(home / ".cua-driver-local"),
        CUA_DRIVER_LOCAL_INSTALL_DIR=str(home / "elsewhere"),
    )
    result = subprocess.run(
        ["/bin/bash", str(DESKMATE / "install.sh"), "--release"],
        env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, check=False,
    )
    assert result.returncode == 0, result.stdout

    current = home / ".deskmate-driver/packages/current"
    assert (current / "deskmate").read_text() == "driver\n"
    assert (home / ".local/bin/deskmate").resolve() == (current / "deskmate").resolve()
    assert sorted(path.name for path in (current / "Skills").iterdir()) == ["deskmate"]
    assert "name: deskmate" in (current / "Skills/deskmate/SKILL.md").read_text()
    assert (current / "Skills/deskmate/DESKMATE.md").is_file()
    assert not (home / ".cua-driver-local").exists()
    assert not (home / "elsewhere").exists()
    assert "deskmate skills install" in result.stdout
    assert "Settings entry names Deskmate, not your terminal." in result.stdout
    for name in ("Cua Driver", "Deskmate Driver", "deskmate-driver skills"):
        assert name not in result.stdout, name


def test_uninstall_removes_deskmates_driver_and_leaves_the_rest(tmp_path: Path) -> None:
    home = tmp_path / "home"
    path = _stubbed_path(tmp_path, linux=True)

    ours = home / ".deskmate-driver"
    theirs = home / ".cua-driver-local"
    for product, binary in ((ours, "deskmate"), (theirs, "cua-driver-local")):
        (product / "packages/current/Skills").mkdir(parents=True)
        (product / "packages/current" / binary).write_text("driver\n", encoding="utf-8")
        (home / ".cache" / product.name.lstrip(".")).mkdir(parents=True)
    pack = ours / "packages/current/Skills/deskmate"
    pack.mkdir()
    their_pack = theirs / "packages/current/Skills/cua-driver"
    their_pack.mkdir()

    bin_dir = home / ".local/bin"
    bin_dir.mkdir(parents=True)
    (bin_dir / "deskmate").symlink_to(ours / "packages/current/deskmate")
    (bin_dir / "cua-driver-local").symlink_to(theirs / "packages/current/cua-driver-local")
    skills = home / ".agents/skills"
    skills.mkdir(parents=True)
    (skills / "deskmate").symlink_to(pack)
    (skills / "cua-driver").symlink_to(their_pack)
    claude_json = home / ".claude.json"
    # Entries whose paths merely contain the word deskmate are not this driver.
    kept = {
        "cua-driver": {"command": str(bin_dir / "cua-driver-local"), "args": ["mcp"]},
        "deskmate-tap": {"command": str(home / "Library/Application Support/io.github.zhuconv.deskmate/backend/deskmate-backend"),
                         "args": ["tap"]},
        "repo-tool": {"command": str(home / "src/deskmate/tools/server"), "args": ["serve"]},
    }
    claude_json.write_text(json.dumps({"mcpServers": {
        "deskmate": {"command": str(bin_dir / "deskmate"), "args": ["mcp"]},
        "by-app-path": {"command": str(ours / "Deskmate.app/Contents/MacOS/deskmate"), "args": ["mcp", "--socket", "/s"]},
        **kept,
    }}), encoding="utf-8")

    env = dict(os.environ, HOME=str(home), PATH=path)
    result = subprocess.run(
        ["/bin/bash", str(DESKMATE / "uninstall.sh"), "--force"],
        env=env, text=True, capture_output=True, check=False,
    )
    assert result.returncode == 0, result.stdout + result.stderr

    assert not ours.exists()
    assert not (home / ".cache/deskmate-driver").exists()
    assert not (bin_dir / "deskmate").is_symlink()
    assert not (skills / "deskmate").is_symlink()
    assert json.loads(claude_json.read_text(encoding="utf-8"))["mcpServers"] == kept

    assert (theirs / "packages/current/cua-driver-local").is_file()
    assert their_pack.is_dir()
    assert (home / ".cache/cua-driver-local").is_dir()
    assert (bin_dir / "cua-driver-local").is_symlink()
    assert (skills / "cua-driver").is_symlink()
