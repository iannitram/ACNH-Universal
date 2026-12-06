#!/usr/bin/env bash
# The player-facing name is "ACNH Universal" (#401): no string a player reads says "ACNHRecomp" or "ACNH Recomp"
# (#785), and nothing points at upstream's Discord server. Credits, the "ACNHRecomp-Importer" compatibility name,
# upstream URLs and code comments stay (a comment line starts with //, /// or //! after its indentation).
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

fail=0

# A listed file that is gone fails: grep on it inside $(...) with || true would otherwise pass in silence (#785).
present() {
    if [ -f "$1" ]; then
        return 0
    fi
    echo "FAIL: $1 is listed but missing; update the list in tests/user_facing_name_test.sh" >&2
    fail=1
    return 1
}

# Every Java file of the Android app, not a fixed list: a fixed list went stale and left out the download
# notification and the Dropbox sign-in pages (#785).
java_files=$(find android/java -name '*.java' | LC_ALL=C sort)
if [ -z "$java_files" ]; then
    echo "FAIL: no .java file found under android/java" >&2
    fail=1
fi

files="runtime/src/ui/i18n.cpp runtime/src/ui/i18n_launcher.inc runtime/src/platform_win_host.cpp
runtime/src/platform_unix_host.cpp runtime/src/platform_wrapper.cpp runtime/src/files_wrapper.cpp
crates/runtime/src/files/ffi_extra.rs crates/runtime/src/files/mod.rs ios/Info.plist.in
$java_files"
for f in $files; do
    present "$f" || continue
    # Drop the names that stay (upstream URLs, the Importer's name), then look for what is left.
    # "ACNH ?Recomp": the one-word name and the spaced one (#785).
    hits=$(grep -nE "ACNH ?Recomp" "$f" \
        | grep -v -E '^[0-9]+:[[:space:]]*(//|\*|<!--)' \
        | grep -v "launcher.credits" \
        | sed -e 's#Nycolazs/ACNHRecomp##g' -e 's#ACNHRecomp-Importer##g' \
        | grep -E "ACNH ?Recomp" || true)
    if [ -n "$hits" ]; then
        echo "FAIL: $f still names the product ACNHRecomp / ACNH Recomp:" >&2
        echo "$hits" | cut -c1-140 >&2
        fail=1
    fi
done

no_dodo() {
    # The same: code comments, credits and upstream URLs may name upstream's project.
    # "Project-Dodo" too: the German texts hyphenate it (Project-Dodo-Ordner).
    local hits
    hits=$(grep -nE "Project[ -]Dodo" "$1" \
        | grep -v -E '^[0-9]+:[[:space:]]*(//|\*|<!--)' \
        | grep -v "launcher.credits" \
        | sed -e 's#Nycolazs/Project Dodo##g' \
        | grep -E "Project[ -]Dodo" || true)
    if [ -n "$hits" ]; then
        echo "FAIL: $1 still names the product Project Dodo:" >&2
        echo "$hits" | cut -c1-140 >&2
        fail=1
    fi
}
for f in $files; do
    # A missing one was reported above.
    if [ -f "$f" ]; then no_dodo "$f"; fi
done
for f in android/AndroidManifest.xml runtime/src/brand.h runtime/src/cpu_guard.cpp \
    prepare/prepare.cpp prepare/prepare_cli.cpp prepare/io/inputs.cpp \
    prepare/gamelib/gamelib.cpp recomplauncher.json; do
    if present "$f"; then no_dodo "$f"; fi
done

if grep -rn "discord.gg" runtime/src crates app android/java ios 2>/dev/null | grep -v -E ':[0-9]+:[[:space:]]*//'; then
    echo "FAIL: a link to a Discord server is back in the code" >&2
    fail=1
fi
if ! grep -q 'config_get_bool("discord.enabled", false)' runtime/src/discord_presence.cpp; then
    echo "FAIL: Rich Presence is not off by default" >&2
    fail=1
fi
[ "$fail" = 0 ] && echo "user_facing_name_test: ok"
exit "$fail"
