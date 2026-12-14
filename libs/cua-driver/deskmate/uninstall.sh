#!/usr/bin/env bash
#
# Remove Deskmate Driver, and nothing else: its daemons and LaunchAgent,
# /Applications/DeskmateDriver.app, the ~/.local/bin/deskmate-driver link,
# ~/.deskmate-driver's install files, ~/Library/Caches/deskmate-driver, agent
# skill links named deskmate-driver that point into this install, and Claude
# MCP entries that run it. Cua Driver Local and the released Cua Driver keep
# their own names and paths, so this cannot reach them.
#
# It runs upstream's ../scripts/uninstall-local.sh with Deskmate Driver's
# names put in at run time (see _rebrand.sh).
set -euo pipefail

usage() {
    cat <<EOF
Usage: $0 [--force] [--reset-permissions] [--validate-only] [--bin-dir <path>]

  --force              don't ask first
  --reset-permissions  also revoke the app's Accessibility, Screen Recording
                       and Automation grants
  --validate-only      print the paths it would remove, and remove nothing
  --bin-dir <path>     where install.sh put the deskmate-driver link, if it
                       was given --bin-dir
EOF
}

ARGS=()
BIN_DIR=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        -h | --help) usage; exit 0 ;;
        --bin-dir)
            [ "$#" -ge 2 ] || { echo "error: --bin-dir needs a path" >&2; exit 2; }
            BIN_DIR="$2"
            shift
            ;;
        --bin-dir=*) BIN_DIR="${1#*=}" ;;
        *) ARGS+=("$1") ;;
    esac
    shift
done

DESKMATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=_rebrand.sh
. "$DESKMATE_DIR/_rebrand.sh"

# Upstream's settings for Cua Driver Local's home and CLI folder must not
# point this uninstall at that product's files.
unset CUA_DRIVER_LOCAL_HOME CUA_DRIVER_LOCAL_INSTALL_DIR
if [ -n "$BIN_DIR" ]; then
    export CUA_DRIVER_LOCAL_INSTALL_DIR="$BIN_DIR"
fi

GENERATED="$(mktemp -d "${TMPDIR:-/tmp}/deskmate-driver-uninstall.XXXXXX")"
trap 'rm -rf "$GENERATED"' EXIT
deskmate_generate_uninstall "$GENERATED"

# `${ARGS[@]+...}` keeps bash 3.2's `set -u` quiet when there are none.
/bin/bash -c "$(cat "$GENERATED/uninstall-local.sh")" "$0" ${ARGS[@]+"${ARGS[@]}"}
