#!/usr/bin/env bash
# Set the modification time of every file and folder under a release folder to the source commit's time
# (SOURCE_DATE_EPOCH when it is set, else the time of the commit checked out), before release.yml archives it
# (issue #846). Licence files copied from the cargo registry carry 1970 dates (crates.io packs them that way),
# and a zip cannot hold a date before 1980: Windows' Compress-Archive refuses them. One time for every file
# also makes the archive the same from run to run. The same on Linux, Windows (Git Bash) and the Mac.
# usage: tools/normalise_times.sh <folder>
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
[ "$#" -eq 1 ] || { echo "usage: tools/normalise_times.sh <folder>" >&2; exit 2; }
dir=$1
[ -d "$dir" ] || { echo "error: not a folder: $dir" >&2; exit 1; }

epoch=${SOURCE_DATE_EPOCH:-$(git -C "$root" log -1 --format=%ct)}
case "$epoch" in ''|*[!0-9]*) echo "error: SOURCE_DATE_EPOCH is not a number of seconds: $epoch" >&2; exit 1 ;; esac
# A zip holds 1980-01-01 to 2107; refuse a time outside it rather than make the archiver fail later.
if [ "$epoch" -lt 315532800 ] || [ "$epoch" -gt 4354819199 ]; then
  echo "error: $epoch is outside the times a zip can hold (1980 to 2107)" >&2
  exit 1
fi

# touch -t is the one form GNU, BSD (the Mac) and Git Bash share; it reads the time in TZ, so both use UTC.
stamp=$(TZ=UTC0 date -u -d "@$epoch" +%Y%m%d%H%M.%S 2>/dev/null || TZ=UTC0 date -u -r "$epoch" +%Y%m%d%H%M.%S)
find "$dir" -exec env TZ=UTC0 touch -h -t "$stamp" {} +
echo "ok: every file under $dir dated $stamp UTC"
