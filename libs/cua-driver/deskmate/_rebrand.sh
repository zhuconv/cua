# shellcheck shell=bash
#
# Sourced by install.sh and uninstall.sh; defines names and functions only.
#
# Upstream installs a source build as Cua Driver Local. These functions put
# this fork's names into run-time copies of upstream's scripts and skill pack,
# so the files in ../scripts and ../rust/Skills stay as upstream wrote them.
# People and agents know the product as Deskmate: System Settings lists it as
# Deskmate with the Deskmate app's icon, and its command, MCP server and skill
# are `deskmate`. Its folders and identifiers say deskmate-driver, so they
# never mix with the Deskmate app's own. Each generator checks its output and
# stops when upstream changed in a way these rules no longer cover: then
# update this file. The Rust side of the same names is
# rust/crates/cua-driver-core/src/local_identity.rs.
#
# The caller sets DESKMATE_DIR to this folder first. Runs on macOS's bash 3.2.

DESKMATE_UPSTREAM_SCRIPTS="$DESKMATE_DIR/../scripts"
DESKMATE_SKILL_SOURCE="$DESKMATE_DIR/../rust/Skills/cua-driver"
DESKMATE_BUNDLE_SOURCE="$DESKMATE_DIR/../rust/scripts/CuaDriverBundle"
# The Deskmate app's own icon file, so both show the same icon.
DESKMATE_ICON="$DESKMATE_DIR/AppIcon.icns"

# The command, the executable, the MCP server and the skill pack.
DESKMATE_CLI="deskmate"
# ~/.deskmate-driver and ~/Library/Caches/deskmate-driver.
DESKMATE_NAMESPACE="deskmate-driver"
DESKMATE_DISPLAY_NAME="Deskmate"
# The app. System Settings lists permissions under the app's file name, so it
# is Deskmate.app, in the driver's hidden folder: /Applications/Deskmate.app
# is the Deskmate app itself, and these scripts must never touch it.
DESKMATE_APP="$HOME/.$DESKMATE_NAMESPACE/Deskmate.app"
# The same path as the generated scripts spell it, expanding $HOME as they run.
# shellcheck disable=SC2016
DESKMATE_APP_IN_SCRIPTS='$HOME/.deskmate-driver/Deskmate.app'
DESKMATE_THE_APP="/Applications/Deskmate.app"
DESKMATE_BUNDLE_ID="io.github.zhuconv.deskmate.driver"
DESKMATE_SKILL_POINTER='> **Deskmate:** read [DESKMATE.md](DESKMATE.md) first. Its rules come before the rest of this skill.'

deskmate_die() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

# Upstream's names for its source-built product -> this fork's: the bundle id
# and LaunchAgent label, the app's place and name, the product's name in what
# the scripts print, `.cua-driver-local` and the cache folder (the namespace)
# -> deskmate-driver, every other `cua-driver-local` (the executable, the CLI
# link, the command in messages) -> deskmate, and its installer's path -> ours.
# The signing identity "CuaDriver Local Signing (cua-driver-rs)", its keychain
# and the CUA_DRIVER_LOCAL_* settings keep their names.
deskmate_rebrand() {
    # shellcheck disable=SC2016 # $HOME stays for the generated script to expand
    sed -e 's/com\.trycua\.cua-driver-local/io.github.zhuconv.deskmate-driver/g' \
        -e 's/com\.trycua\.driver\.local/io.github.zhuconv.deskmate.driver/g' \
        -e 's|/Applications/CuaDriverLocal\.app|$HOME/.deskmate-driver/Deskmate.app|g' \
        -e 's/CuaDriverLocal/Deskmate/g' \
        -e "s/Cua Driver Local/$DESKMATE_DISPLAY_NAME/g" \
        -e "s/Cua Driver/$DESKMATE_DISPLAY_NAME/g" \
        -e 's/\.cua-driver-local/.deskmate-driver/g' \
        -e 's|Caches/cua-driver-local|Caches/deskmate-driver|g' \
        -e 's|\.cache/cua-driver-local|.cache/deskmate-driver|g' \
        -e 's/cua-driver-local\.service/deskmate-driver.service/g' \
        -e 's/bak-cua-driver-local-/bak-deskmate-driver-/g' \
        -e 's/cua-driver-local/deskmate/g' \
        -e 's|libs/cua-driver/scripts/install-local\.sh|libs/cua-driver/deskmate/install.sh|g'
}

# The same for the skill's text, plus `cua-driver` as a command, an MCP server
# name or the product's name (`mcp__cua-driver__` too), and the settings
# folder ~/.cua-driver/ -> ~/.deskmate-driver/. A `cua-driver` right after
# `/`, `\`, `@`, `-`, `.` or a word character is part of a URL, repo path,
# install path or package name (cua.ai/docs/cua-driver, libs/cua-driver,
# @trycua/cua-driver, com.example.cua-driver), and one followed by `-` or a
# word character is another name (cua-driver-rs release artifacts,
# cua-driver-uia): those stay. "Cua Driver" stays too: DESKMATE.md says what
# it means here.
deskmate_rebrand_skill_text() {
    perl -pe '
        s/mcp__cua-driver__/mcp__deskmate__/g;
        s/com\.trycua\.cua-driver-local/io.github.zhuconv.deskmate-driver/g;
        s/com\.trycua\.driver\.local/io.github.zhuconv.deskmate.driver/g;
        s{/Applications/CuaDriverLocal\.app}{~/.deskmate-driver/Deskmate.app}g;
        s/CuaDriverLocal/Deskmate/g;
        s/Cua Driver Local/Deskmate/g;
        s/\.cua-driver-local/.deskmate-driver/g;
        s{~/\.cua-driver/}{~/.deskmate-driver/}g;
        s/cua-driver-local/deskmate/g;
        s{libs/cua-driver/scripts/install-local\.sh}{libs/cua-driver/deskmate/install.sh}g;
        s{(?<![\w/\\\@.-])cua-driver(?![\w-])}{deskmate}g;
    '
}

deskmate_check_has() {
    grep -qF -- "$2" "$1" \
        || deskmate_die "$(basename "$1"): expected '$2' after renaming; upstream changed, update $DESKMATE_DIR/_rebrand.sh"
}

deskmate_check_lacks() {
    if grep -qF -- "$2" "$1"; then
        deskmate_die "$(basename "$1") still has '$2' after renaming; upstream changed, update $DESKMATE_DIR/_rebrand.sh"
    fi
}

deskmate_check_no_old_names() {
    local file name
    for file in "$@"; do
        for name in cua-driver-local CuaDriverLocal 'Cua Driver Local' com.trycua.driver.local \
            DeskmateDriver 'Deskmate Driver' "$DESKMATE_THE_APP"; do
            deskmate_check_lacks "$file" "$name"
        done
    done
}

# The *UsageDescription texts of an Info.plist, one per line: what macOS
# shows when the app asks for a permission.
deskmate_usage_texts() {
    awk '/<key>[A-Za-z]*UsageDescription<\/key>/ { want = 1; next }
         want { sub(/^[[:space:]]*<string>/, ""); sub(/<\/string>[[:space:]]*$/, ""); print; want = 0 }' "$1"
}

deskmate_check_usage_texts() {
    local texts
    texts="$(deskmate_usage_texts "$1")"
    [ -n "$texts" ] || deskmate_die "$1 has no usage texts; upstream changed, update $DESKMATE_DIR/_rebrand.sh"
    if printf '%s\n' "$texts" | grep -qi -e 'cua driver' -e 'cuadriver' -e 'cua-driver'; then
        deskmate_die "a permission prompt in $1 still names Cua Driver; update $DESKMATE_DIR/_rebrand.sh"
    fi
    printf '%s\n' "$texts" | grep -qF "$DESKMATE_DISPLAY_NAME" \
        || deskmate_die "no permission prompt in $1 names $DESKMATE_DISPLAY_NAME; update $DESKMATE_DIR/_rebrand.sh"
}

# The value of a top-level <key> in an Info.plist.
deskmate_plist_value() {
    awk -v key="$2" '$0 ~ "<key>" key "</key>" { want = 1; next }
         want { sub(/^[[:space:]]*<string>/, ""); sub(/<\/string>[[:space:]]*$/, ""); print; exit }' "$1"
}

# Writes a copy of upstream's app bundle template to $1 whose Info.plist says
# Deskmate where it says Cua Driver (the permission prompts' usage texts, and
# the name the installer sets anyway), with the Deskmate app's icon.
deskmate_generate_bundle_template() {
    local out="$1"
    [ -f "$DESKMATE_BUNDLE_SOURCE/Contents/Info.plist" ] \
        || deskmate_die "no app bundle template at $DESKMATE_BUNDLE_SOURCE"
    [ -f "$DESKMATE_ICON" ] || deskmate_die "no icon at $DESKMATE_ICON"
    rm -rf "$out"
    cp -R "$DESKMATE_BUNDLE_SOURCE" "$out"
    sed -e "s/Cua Driver/$DESKMATE_DISPLAY_NAME/g" "$DESKMATE_BUNDLE_SOURCE/Contents/Info.plist" \
        >"$out/Contents/Info.plist"
    deskmate_check_usage_texts "$out/Contents/Info.plist"
    # The icon is the file CFBundleIconFile names. An asset catalog would
    # take its place, so there must be none.
    [ "$(deskmate_plist_value "$out/Contents/Info.plist" CFBundleIconFile)" = "AppIcon" ] \
        || deskmate_die "the bundle template's CFBundleIconFile is not AppIcon; update $DESKMATE_DIR/_rebrand.sh"
    [ ! -e "$out/Contents/Resources/Assets.car" ] \
        || deskmate_die "the bundle template has an asset catalog; update $DESKMATE_DIR/_rebrand.sh"
    mkdir -p "$out/Contents/Resources"
    cp "$DESKMATE_ICON" "$out/Contents/Resources/AppIcon.icns"
}

# Writes the skill pack to $1/deskmate: upstream's Skills/cua-driver renamed
# as above, DESKMATE.md added, and a pointer to it under SKILL.md's title.
deskmate_generate_skill() {
    local out="$1/$DESKMATE_CLI" files file
    [ -f "$DESKMATE_SKILL_SOURCE/SKILL.md" ] \
        || deskmate_die "no upstream skill at $DESKMATE_SKILL_SOURCE"
    rm -rf "$out"
    mkdir -p "$out"
    cp -R "$DESKMATE_SKILL_SOURCE/." "$out/"
    files="$(find "$out" -type f)"
    local IFS=$'\n'
    for file in $files; do
        # Text files only; anything binary is copied as it is.
        grep -Iq . "$file" || continue
        deskmate_rebrand_skill_text <"$file" >"$file.deskmate" \
            || deskmate_die "could not rename $file"
        mv "$file.deskmate" "$file"
        deskmate_check_no_old_names "$file"
        deskmate_check_lacks "$file" "mcp__cua-driver__"
    done
    DESKMATE_SKILL_POINTER="$DESKMATE_SKILL_POINTER" perl -pe '
        if (!$done && $fences == 2 && /^# /) { $_ .= "\n$ENV{DESKMATE_SKILL_POINTER}\n"; $done = 1 }
        $fences++ if $fences < 2 && /^---\s*$/;
    ' "$out/SKILL.md" >"$out/SKILL.md.deskmate" || deskmate_die "could not edit $out/SKILL.md"
    mv "$out/SKILL.md.deskmate" "$out/SKILL.md"
    cp "$DESKMATE_DIR/skill/DESKMATE.md" "$out/DESKMATE.md"
    grep -qx "name: $DESKMATE_CLI" "$out/SKILL.md" \
        || deskmate_die "SKILL.md's frontmatter does not say name: $DESKMATE_CLI; update $DESKMATE_DIR/_rebrand.sh"
    deskmate_check_has "$out/SKILL.md" "$DESKMATE_SKILL_POINTER"
}

# Writes runnable copies of upstream's source installer and the files it
# reads beside itself to $1, renamed. The installer stages the skill pack from
# $DESKMATE_GENERATED/Skills/deskmate, so generate that into $1/Skills.
# Run it with $0 set to upstream's path, from which it finds this checkout:
#   DESKMATE_GENERATED="$1" /bin/bash -c "$(cat "$1/_install-local-rust.sh")" \
#       "$DESKMATE_UPSTREAM_SCRIPTS/_install-local-rust.sh" [options]
deskmate_generate_install() {
    local out="$1" up="$DESKMATE_UPSTREAM_SCRIPTS"
    local installer="$out/_install-local-rust.sh" signing="$out/_local-signing.sh"
    deskmate_generate_bundle_template "$out/DeskmateBundle"
    deskmate_rebrand <"$up/_local-signing.sh" >"$signing"
    deskmate_rebrand <"$up/post-install-hints.txt" >"$out/post-install-hints.txt"
    # shellcheck disable=SC2016 # the $ names are the installer's own variables
    deskmate_rebrand <"$up/_install-local-rust.sh" | sed \
        -e 's|"\$SCRIPT_DIR/_local-signing\.sh"|"$DESKMATE_GENERATED/_local-signing.sh"|' \
        -e 's|"\$SCRIPT_DIR/post-install-hints\.txt"|"$DESKMATE_GENERATED/post-install-hints.txt"|' \
        -e 's|"\$REPO_ROOT/Skills/cua-driver"|"$DESKMATE_GENERATED/Skills/deskmate"|' \
        -e 's|"\$VERSIONED_DIR/Skills/cua-driver"|"$VERSIONED_DIR/Skills/deskmate"|' \
        -e 's|"\$REPO_ROOT/scripts/CuaDriverBundle"|"$DESKMATE_GENERATED/DeskmateBundle"|' \
        >"$installer"
    deskmate_check_no_old_names "$installer" "$signing" "$out/post-install-hints.txt"
    local file
    for file in "$installer" "$signing" "$out/post-install-hints.txt"; do
        deskmate_check_lacks "$file" "Cua Driver"
    done
    # shellcheck disable=SC2016
    {
        deskmate_check_has "$installer" '"$DESKMATE_GENERATED/_local-signing.sh"'
        deskmate_check_has "$installer" '"$DESKMATE_GENERATED/post-install-hints.txt"'
        deskmate_check_has "$installer" '"$DESKMATE_GENERATED/Skills/deskmate"'
        deskmate_check_has "$installer" '"$VERSIONED_DIR/Skills/deskmate"'
        deskmate_check_lacks "$installer" 'Skills/cua-driver"'
        deskmate_check_has "$installer" '"$DESKMATE_GENERATED/DeskmateBundle"'
        deskmate_check_lacks "$installer" 'scripts/CuaDriverBundle'
        deskmate_check_has "$installer" 'HOME_DIR="${CUA_DRIVER_LOCAL_HOME:-$HOME/.deskmate-driver}"'
        deskmate_check_has "$installer" 'plutil -replace CFBundleExecutable -string "deskmate"'
        deskmate_check_has "$installer" '"$BIN_DIR/deskmate"'
    }
    deskmate_check_has "$installer" "APP_DEST=\"$DESKMATE_APP_IN_SCRIPTS\""
    deskmate_check_has "$installer" "\"$DESKMATE_BUNDLE_ID\""
    deskmate_check_has "$signing" "\"$DESKMATE_BUNDLE_ID\""
    deskmate_check_has "$signing" 'CUA_LOCAL_SIGN_CN="CuaDriver Local Signing (cua-driver-rs)"'
    # Anything else it reads beside itself would be upstream's unrenamed copy.
    # shellcheck disable=SC2016
    if grep '\$SCRIPT_DIR' "$installer" | grep -v -e '^SCRIPT_DIR=' -e '"\$SCRIPT_DIR/\.\./rust"' >/dev/null; then
        deskmate_die "upstream's installer reads another file beside itself; generate it in $DESKMATE_DIR/_rebrand.sh"
    fi
}

# Writes a runnable copy of upstream's source uninstaller to $1, renamed. It
# finds nothing through $0, so run it with $0 set to the caller. Claude MCP
# entries are its own when they run `deskmate mcp` or a file in its folder:
# a bare `deskmate` would match any path or name that contains the word.
deskmate_generate_uninstall() {
    local uninstaller="$1/uninstall-local.sh"
    deskmate_rebrand <"$DESKMATE_UPSTREAM_SCRIPTS/uninstall-local.sh" \
        | sed -e 's|/skills/cua-driver"|/skills/deskmate"|g' \
            -e 's|^anchors = ("deskmate", |anchors = ("deskmate mcp", |' \
            >"$uninstaller"
    deskmate_check_no_old_names "$uninstaller"
    deskmate_check_lacks "$uninstaller" "Cua Driver"
    deskmate_check_lacks "$uninstaller" '/skills/cua-driver"'
    deskmate_check_has "$uninstaller" '/skills/deskmate"'
    deskmate_check_has "$uninstaller" 'anchors = ("deskmate mcp", '
    # shellcheck disable=SC2016
    deskmate_check_has "$uninstaller" 'HOME_DIR="${CUA_DRIVER_LOCAL_HOME:-$HOME/.deskmate-driver}"'
    deskmate_check_has "$uninstaller" "APP_BUNDLE=\"$DESKMATE_APP_IN_SCRIPTS\""
    deskmate_check_has "$uninstaller" "$DESKMATE_BUNDLE_ID"
}
