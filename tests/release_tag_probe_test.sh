#!/usr/bin/env bash
# Probe tests (R28) for tools/check_release_tag.sh and its wiring: stated behaviour from issue #458 that the
# locked tests/release_tag_test.sh does not cover. Manifests are made up here; nothing needs a network or a tag.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
die() { echo "FAIL: $*" >&2; exit 1; }
script=$root/tools/check_release_tag.sh
[ -f "$script" ] || die "tools/check_release_tag.sh does not exist"
ver=$(awk '/^\[/{p=($0=="[workspace.package]")} p&&/^version[ \t]*=/{gsub(/^[^"]*"|".*$/,""); print; exit}' "$root/Cargo.toml" | tr -d '\r')
[ -n "$ver" ] || die "cannot read the workspace version from Cargo.toml"

# run <tag> [<manifest>]: sets rc and out (stdout and stderr together), from the current directory
run() { set +e; out=$(bash "$script" "$@" 2>&1); rc=$?; set -e; }

# P1. With no manifest argument, the default is the Cargo.toml beside the script's folder, whatever the current
# directory is: run from a folder that is not the repository, by absolute path.
cd "$work"
run "v$ver"
[ "$rc" = 0 ] || die "default manifest not found from another directory (rc $rc): $out"
run v0.0.1
[ "$rc" != 0 ] || die "v0.0.1 accepted from another directory"
case "$out" in *"expected v$ver"*) ;; *) die "message from another directory does not name v$ver: $out" ;; esac

# P2. The same default holds when the script is run by a relative path from the repository's parent folder.
(cd "$root/.." && bash "$(basename "$root")/tools/check_release_tag.sh" "v$ver") >/dev/null 2>&1 \
  || die "relative-path run with the default manifest was refused"
cd "$root"

# P3. A tag with an embedded newline is not equal to v<version>, even when its first line matches.
printf '[workspace.package]\nversion = "0.12.0"\n' > "$work/ok.toml"
run $'v0.12.0\n' "$work/ok.toml"
[ "$rc" != 0 ] || die "a tag with a trailing newline was accepted"
run $'v0.12.0\nv0.13.0' "$work/ok.toml"
[ "$rc" != 0 ] || die "a tag with an embedded newline was accepted"

# P4. The manifest version is read with the same awk program as tools/build_version.sh.
awk_prog() { grep -o "awk '[^']*'" "$1" | head -n 1; }
[ -n "$(awk_prog "$root/tools/check_release_tag.sh")" ] || die "check_release_tag.sh has no awk version reader"
[ "$(awk_prog "$root/tools/check_release_tag.sh")" = "$(awk_prog "$root/tools/build_version.sh")" ]   || die "the version awk program differs from tools/build_version.sh"

# P5. check.yml runs the locked test as its own step, directly after the build-version step.
chk=$root/.github/workflows/check.yml
l1=$(grep -n -F 'name: Build version comes from the workspace manifest' "$chk" | cut -d: -f1 || true)
[ -n "$l1" ] || die "check.yml has no build-version step"
l2=$(grep -n -F 'name: Release tag matches the workspace version' "$chk" | cut -d: -f1 || true)
[ -n "$l2" ] || die "check.yml has no release-tag step"
[ "$l2" = $((l1 + 2)) ] || die "the release-tag step is not right after the build-version step (lines $l1 and $l2)"
sed -n "$((l2 + 1))p" "$chk" | grep -q -x '        run: bash tests/release_tag_test.sh' \
  || die "the release-tag step does not run tests/release_tag_test.sh"

# P6. The check job in release.yml: pinned checkout without submodules, runs on ubuntu-24.04, and its script step
# carries the tag-only condition on the step itself.
yml=$root/.github/workflows/release.yml
job() { awk -v j="$1" '/^[^ #]/{inj=0} $0=="  " j ":"{inj=1; next} /^  [A-Za-z0-9_-]+:/{if(inj)inj=0} inj' "$yml"; }
ck=$(job check-tag)
[ -n "$ck" ] || die "release.yml has no check-tag job"
printf '%s\n' "$ck" | grep -q -x '    runs-on: ubuntu-24.04' || die "check-tag does not run on ubuntu-24.04"
printf '%s\n' "$ck" | grep -q -x '      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262 # v4' \
  || die "check-tag does not use the pinned actions/checkout"
printf '%s\n' "$ck" | grep -q -x '          submodules: false' || die "check-tag checkout does not set submodules: false"
printf '%s\n' "$ck" | grep -q -x "        if: github.ref_type == 'tag'" || die "the tag condition is not on the check step"
# The tag reaches the script through an env: variable, never interpolated into the run: text (shell injection).
printf '%s\n' "$ck" | grep -q -x '        env:' || die "the check step has no env: block"
# shellcheck disable=SC2016 # literal workflow expression
printf '%s\n' "$ck" | grep -q -x '          TAG: ${{ github.ref_name }}' || die "the check step does not pass the tag in env: TAG"
# shellcheck disable=SC2016 # literal workflow expression
printf '%s\n' "$ck" | grep -q -x '        run: bash tools/check_release_tag.sh "$TAG"' \
  || die "check-tag does not run the script on the TAG variable"
# shellcheck disable=SC2016 # literal workflow expression
if printf '%s\n' "$ck" | grep -q -E '^        run:.*[$][{][{]'; then die 'a run: line of check-tag interpolates a ${{ }} expression'; fi

# P7. The three build jobs carry no job-level if: (a dispatch run must still build), and publish keeps the
# build jobs in its needs list exactly.
for j in linux windows mac; do
  if job "$j" | grep -q -E '^    if:'; then die "build job $j has a job-level if:"; fi
done
job publish | grep -q -x '    needs: \[linux, windows, mac\]' || die "publish no longer needs exactly linux, windows, mac"

echo "release_tag_probe_test: ok"
