#!/usr/bin/env bash
#
# Build the driver the Deskmate app runs from this checkout and install it
# (macOS). People and agents know it as Deskmate:
#   ~/.deskmate-driver/Deskmate.app        System Settings lists it as Deskmate;
#                                          bundle id io.github.zhuconv.deskmate.driver
#   ~/.local/bin/deskmate                  the CLI, a link into the app
#   ~/.deskmate-driver/packages/current/   with the skill pack, Skills/deskmate
#   ~/Library/Caches/deskmate-driver/      the daemon's socket
# /Applications/Deskmate.app is the Deskmate app itself; this never touches it.
#
# It runs upstream's source installer (../scripts/_install-local-rust.sh,
# which installs Cua Driver Local) with this fork's names put in at run time
# (see _rebrand.sh), so upstream's scripts stay untouched. It replaces only an
# earlier install of this driver and stops only its daemons.
set -euo pipefail

usage() {
    cat <<EOF
Usage: $0 [--release] [--require-stable-signing] [--autostart] [--bin-dir <path>]

  --release                 build the release configuration (default: debug)
  --require-stable-signing  stop unless the app can be signed with the stable
                            local identity, so permission grants survive rebuilds
  --autostart               also start the daemon at login (LaunchAgent
                            io.github.zhuconv.deskmate-driver)
  --bin-dir <path>          put the deskmate link there, not ~/.local/bin

Usual: $0 --release --require-stable-signing
EOF
}

for arg in "$@"; do
    case "$arg" in
        -h | --help) usage; exit 0 ;;
    esac
done

DESKMATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=_rebrand.sh
. "$DESKMATE_DIR/_rebrand.sh"

# Upstream's settings for Cua Driver Local's home and CLI folder must not
# point this install at that product's files.
unset CUA_DRIVER_LOCAL_HOME CUA_DRIVER_LOCAL_INSTALL_DIR

DESKMATE_GENERATED="$(mktemp -d "${TMPDIR:-/tmp}/deskmate-driver-install.XXXXXX")"
trap 'rm -rf "$DESKMATE_GENERATED"' EXIT
deskmate_generate_skill "$DESKMATE_GENERATED/Skills"
deskmate_generate_install "$DESKMATE_GENERATED"
export DESKMATE_GENERATED

/bin/bash -c "$(cat "$DESKMATE_GENERATED/_install-local-rust.sh")" \
    "$DESKMATE_UPSTREAM_SCRIPTS/_install-local-rust.sh" "$@"

echo ""
echo "Deskmate's driver"
echo "  app:    $DESKMATE_APP ($DESKMATE_BUNDLE_ID)"
echo "  skill:  $HOME/.$DESKMATE_NAMESPACE/packages/current/Skills/$DESKMATE_CLI"
echo "  socket: $HOME/Library/Caches/$DESKMATE_NAMESPACE/$DESKMATE_NAMESPACE.sock"
echo "Link the skill into your agents' skills folders with: $DESKMATE_CLI skills install"
