#!/usr/bin/env bash
# Say how far our branch is behind upstream's main (issue #440). It does not fetch: the caller fetches first.
#
# Usage: tools/upstream_behind.sh [--remote <name>] [--branch <ref>] [--max-days N]
#   --remote   remote to read, default upstream
#   --branch   local branch compared against <remote>/<branch>, default main
#   --max-days exit 1 when the oldest unmerged upstream commit is more than N days old, else 0
#
# Prints one line:
#   behind: <n> commits; oldest unmerged upstream commit: <sha> <YYYY-MM-DD>
# or `behind: 0 commits` when up to date. Without --max-days it always exits 0.
# UPSTREAM_BEHIND_NOW overrides "now" (seconds since 1970) so tests are deterministic.
set -euo pipefail

remote=upstream
branch=main
max_days=""

die() { echo "upstream_behind: $*" >&2; exit 2; }

while [ $# -gt 0 ]; do
  case $1 in
    --remote) [ $# -ge 2 ] || die "--remote needs a name"; remote=$2; shift 2 ;;
    --branch) [ $# -ge 2 ] || die "--branch needs a ref"; branch=$2; shift 2 ;;
    --max-days) [ $# -ge 2 ] || die "--max-days needs a number"; max_days=$2; shift 2 ;;
    -h|--help) sed -n '2,13p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done

[[ $max_days =~ ^[0-9]+$ ]] || [ -z "$max_days" ] || die "--max-days is not a number: $max_days"

git rev-parse --git-dir >/dev/null 2>&1 || die "not inside a git repository"
upstream_ref="$remote/$branch"
git rev-parse --verify --quiet "$upstream_ref^{commit}" >/dev/null \
  || die "$upstream_ref does not exist (fetch $remote first)"
git rev-parse --verify --quiet "$branch^{commit}" >/dev/null \
  || die "local branch $branch does not exist"

range="$branch..$upstream_ref"
count=$(git rev-list --count "$range")

if [ "$count" = 0 ]; then
  echo "behind: 0 commits"
  exit 0
fi

# The oldest unmerged upstream commit is the one with the earliest committer date.
oldest=$(git log --format='%ct %H' "$range" \
  | awk 'NR == 1 || $1 < t { t = $1; s = $2 } END { print t " " s }')
oldest_ct=${oldest%% *}
oldest_sha=${oldest##* }
oldest_date=$(git show -s --format=%cs "$oldest_sha")

echo "behind: $count commits; oldest unmerged upstream commit: $oldest_sha $oldest_date"

if [ -n "$max_days" ]; then
  now=${UPSTREAM_BEHIND_NOW:-$(date +%s)}
  [[ $now =~ ^[0-9]+$ ]] || die "UPSTREAM_BEHIND_NOW is not a number: $now"
  if [ $((now - oldest_ct)) -gt $((max_days * 86400)) ]; then
    age=$(( (now - oldest_ct) / 86400 ))
    echo "upstream_behind: oldest unmerged upstream commit is ${age} days old (more than ${max_days} days)" >&2
    exit 1
  fi
fi
