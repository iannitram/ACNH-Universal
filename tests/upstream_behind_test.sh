#!/usr/bin/env bash
# tools/upstream_behind.sh reports how far our main is behind upstream's main (issue #440): the count of
# unmerged upstream commits, the oldest one, and whether it is older than a day limit.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
die() { echo "FAIL: $*" >&2; exit 1; }
git_() { git -C "$1" -c user.name=t -c user.email=t@t.invalid "${@:2}"; }
commit() {
  local repo=$1 msg=$2 date=$3
  GIT_AUTHOR_DATE=$date GIT_COMMITTER_DATE=$date git_ "$repo" commit -q --allow-empty -m "$msg"
}
behind() { (cd "$clone" && bash "$root/tools/upstream_behind.sh" ${@+"$@"}); }
behind_now() {
  local now=$1
  shift
  (cd "$clone" && UPSTREAM_BEHIND_NOW=$now bash "$root/tools/upstream_behind.sh" "$@")
}

# A fake upstream, and a clone that uses it as the `upstream` remote.
up=$work/upstream
git init -q -b main "$up"
commit "$up" base "2026-01-01T00:00:00 +0000"

clone=$work/clone
git clone -q "file://$up" "$clone"
git_ "$clone" remote add upstream "file://$up"
git_ "$clone" fetch -q upstream

# 1. Up to date: no commits behind, exit 0.
out=$(behind) || die "an up-to-date clone should exit 0: $out"
[ "$out" = "behind: 0 commits" ] || die "an up-to-date clone prints the wrong line: $out"

# 2. Three commits behind: the count, the oldest sha and its committer date.
commit "$up" two "2026-02-01T00:00:00 +0000"
commit "$up" three "2026-02-02T00:00:00 +0000"
commit "$up" four "2026-02-03T00:00:00 +0000"
oldest_sha=$(git_ "$up" rev-parse HEAD~2)
oldest_ct=$(git_ "$up" show -s --format=%ct "$oldest_sha")
git_ "$clone" fetch -q upstream
out=$(behind) || die "three commits behind should exit 0: $out"
want="behind: 3 commits; oldest unmerged upstream commit: $oldest_sha 2026-02-01"
[ "$out" = "$want" ] || die "three commits behind prints the wrong line: $out"

# 3. --max-days under the limit (age 1 day < 5) exits 0; over the limit (age 10 days > 5) exits 1.
out=$(behind_now $((oldest_ct + 86400)) --max-days 5) \
  || die "one day old with --max-days 5 should exit 0: $out"
[ "$out" = "$want" ] || die "--max-days changed the line: $out"
out=$(behind_now $((oldest_ct + 5 * 86400)) --max-days 5) \
  || die "exactly five days old with --max-days 5 should exit 0: $out"
status=0
out=$(behind_now $((oldest_ct + 10 * 86400)) --max-days 5 2>&1) || status=$?
[ "$status" -ne 0 ] || die "ten days old with --max-days 5 should exit 1: $out"
case "$out" in *"more than 5 days"*) ;; *) die "over the limit gives no reason: $out" ;; esac

# 4. A missing remote fails with a clear message.
status=0
out=$(behind --remote nope 2>&1) || status=$?
[ "$status" -ne 0 ] || die "a missing remote should fail: $out"
case "$out" in *"does not exist"*) ;; *) die "a missing remote gives no message: $out" ;; esac

echo "upstream_behind_test: ok"
