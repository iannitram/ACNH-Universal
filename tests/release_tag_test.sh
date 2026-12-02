#!/usr/bin/env bash
# Locked tests for tools/check_release_tag.sh and its place in .github/workflows/release.yml (issue 0.06b, #324 ruling):
# a release tag must be v<workspace version>. Manifests are made up here; nothing needs a network or a tag.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
die() { echo "FAIL: $*" >&2; exit 1; }
script=$root/tools/check_release_tag.sh
[ -f "$script" ] || die "tools/check_release_tag.sh does not exist"

manifest() { # manifest <file> <workspace version> : [workspace.package] holds it, [package] holds another
  printf '[workspace]\nmembers = []\n\n[workspace.package]\nversion = "%s"\nedition = "2021"\n\n[package]\nversion = "9.9.9"\n' "$2" > "$1"
}
manifest "$work/ok.toml" 0.12.0

# run <tag> <manifest>: sets rc and out (stdout and stderr together)
run() { set +e; out=$(bash "$script" "$@" 2>&1); rc=$?; set -e; }

# 1. The matching tag passes, and says nothing that looks like a failure.
run v0.12.0 "$work/ok.toml"
[ "$rc" = 0 ] || die "v0.12.0 against 0.12.0 was refused (rc $rc): $out"

# 2. A tag that is not v<version> fails, and the message names both the tag and the expected tag.
for bad in v0.13.0 v0.11.9 v0.12.1 v1.12.0 0.12.0 V0.12.0 v0.12.0-rc1 v0.12.0+1 v0.12 v0.12.0.0 vv0.12.0 v0.12.00 v0.12.0x " v0.12.0" "v0.12.0 " refs/tags/v0.12.0; do
  run "$bad" "$work/ok.toml"
  [ "$rc" != 0 ] || die "tag '$bad' was accepted for 0.12.0"
  case "$out" in *"$bad"*) ;; *) die "message for '$bad' does not name the tag: $out" ;; esac
  case "$out" in *v0.12.0*) ;; *) die "message for '$bad' does not name v0.12.0: $out" ;; esac
done

# 3. Only [workspace.package] counts: the [package] version (9.9.9) is not the one tags follow.
run v9.9.9 "$work/ok.toml"
[ "$rc" != 0 ] || die "the [package] version was used"

# 4. The version is read from the manifest it is given, not a fixed value.
manifest "$work/b.toml" 1.4.2
run v1.4.2 "$work/b.toml"
[ "$rc" = 0 ] || die "v1.4.2 against 1.4.2 was refused: $out"
run v0.12.0 "$work/b.toml"
[ "$rc" != 0 ] || die "v0.12.0 was accepted for 1.4.2"
case "$out" in *v1.4.2*) ;; *) die "message does not name v1.4.2: $out" ;; esac

# 5. CRLF line endings in the manifest (a Windows checkout) change nothing.
sed 's/$/\r/' "$work/ok.toml" > "$work/crlf.toml"
run v0.12.0 "$work/crlf.toml"
[ "$rc" = 0 ] || die "a CRLF manifest was refused: $out"

# 6. An empty tag, no tag, and a manifest with no workspace version all fail (never pass by default).
run "" "$work/ok.toml"
[ "$rc" != 0 ] || die "an empty tag was accepted"
run
[ "$rc" != 0 ] || die "no arguments were accepted"
printf '[package]\nversion = "0.12.0"\n' > "$work/nows.toml"
run v0.12.0 "$work/nows.toml"
[ "$rc" != 0 ] || die "a manifest with no [workspace.package] version passed"
run v0.12.0 "$work/missing.toml"
[ "$rc" != 0 ] || die "a missing manifest passed"

# 7. With no manifest argument it reads the repository's own Cargo.toml.
ver=$(awk '/^\[/{p=($0=="[workspace.package]")} p&&/^version[ \t]*=/{gsub(/^[^"]*"|".*$/,""); print; exit}' "$root/Cargo.toml" | tr -d '\r')
[ -n "$ver" ] || die "cannot read the workspace version from Cargo.toml"
run "v$ver"
[ "$rc" = 0 ] || die "v$ver against the repository's own version was refused: $out"
run v0.0.1
[ "$rc" != 0 ] || die "v0.0.1 was accepted against the repository's own version"

# 8. release.yml runs the check in a job of its own that does not build anything, and the three build jobs wait for it.
yml=$root/.github/workflows/release.yml
job() { awk -v j="$1" '/^[^ #]/{inj=0} $0=="  " j ":"{inj=1; next} /^  [A-Za-z0-9_-]+:/{if(inj)inj=0} inj' "$yml"; }
check=""
for j in $(sed -n 's/^  \([A-Za-z0-9_-]*\):[[:space:]]*$/\1/p' "$yml" | grep -v -x -e jobs -e permissions -e env -e on); do
  if job "$j" | grep -q 'tools/check_release_tag.sh'; then check=$j; fi
done
[ -n "$check" ] || die "no job of release.yml runs tools/check_release_tag.sh"
job "$check" | grep -q 'ref_name' || die "the check job does not pass the tag name (github.ref_name)"
job "$check" | grep -q 'ref_type' || die "the check job does not run only for a tag (github.ref_type)"
if job "$check" | grep -q -e 'cargo build' -e 'cmake' -e 'upload-artifact'; then die "the check job builds something"; fi
for j in linux windows mac; do
  job "$j" | grep -E '^    needs:' | grep -q -w "$check" || die "job $j does not wait for $check"
done
job publish | grep -E '^    needs:' | grep -q -e linux || die "publish no longer waits for the builds"
# A job-level condition on the check would skip every job that waits for it on a dispatch run: only a step may carry it.
if job "$check" | grep -q -E '^    if:'; then die "the check job has a job-level if: (a dispatch run would skip the builds)"; fi

echo "release_tag_test: ok"
