#!/usr/bin/env bash
# Release zips and old file dates (issue #846): a folder holding files dated 1970, as the crate licence texts copied
# from the cargo registry are, packs with this OS's release archiver (tools/release_zip.sh) once
# tools/normalise_times.sh has dated every file at the source commit, and packs the same twice.
# Run by release.yml and check.yml on Linux, Windows and macOS.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd -P)
work=$(mktemp -d "${TMPDIR:-/tmp}/release-zip-times.XXXXXX")
trap 'rm -rf "$work"' EXIT
fail() { echo "FAIL: $*" >&2; exit 1; }
pass() { echo "ok: $*"; }
mtime() { stat -c %Y "$1" 2>/dev/null || stat -f %m "$1"; }
old() { find "$1" -exec env TZ=UTC0 touch -h -t 197001010000.01 {} +; }

pack="$work/ACNH-Universal-test"
make_pack() {
  rm -rf "$pack"
  mkdir -p "$pack/licences/rust/hmac-0.12.1"
  printf 'MIT text\n' > "$pack/licences/rust/hmac-0.12.1/LICENSE-MIT.txt"
  printf 'Apache text\n' > "$pack/licences/rust/hmac-0.12.1/LICENSE-APACHE.txt"
  printf 'launcher\n' > "$pack/acnh-app"
  old "$pack"
}

# The case the 2026-12-07 Windows beta build hit: the 1970 file is really dated 1970.
make_pack
[ "$(mtime "$pack/licences/rust/hmac-0.12.1/LICENSE-MIT.txt")" -lt 315532800 ] || fail "the test file is not dated before 1980"
pass "the test files are dated 1970"

# Windows: Compress-Archive (the old release step) refuses the 1970 file; the archiver alone, without the times set, fails
# loudly rather than writing nothing.
case "$(uname -s)" in
  MINGW*|MSYS*|CYGWIN*)
    if (cd "$work" && powershell -NoProfile -NonInteractive -Command \
      "\$ErrorActionPreference = 'Stop'; Compress-Archive -LiteralPath 'ACNH-Universal-test' -DestinationPath 'raw.zip'") >"$work/raw.log" 2>&1; then
      fail "Compress-Archive packed a 1970 file: this test no longer shows the bug"
    fi
    grep -q 'cannot be converted into a Zip' "$work/raw.log" || { cat "$work/raw.log" >&2; fail "Compress-Archive failed for another reason"; }
    pass "Compress-Archive refuses a file dated 1970 and the call fails"
    if powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$(cygpath -w "$root/tools/release_zip.ps1")" \
      "$(cygpath -w "$pack")" "$(cygpath -w "$work/raw2.zip")" >"$work/raw2.log" 2>&1; then
      fail "tools/release_zip.ps1 packed a 1970 file without failing"
    fi
    [ ! -e "$work/raw2.zip" ] || fail "tools/release_zip.ps1 left a broken zip behind"
    pass "tools/release_zip.ps1 alone fails on a 1970 file and leaves no zip"
    ;;
esac

# Dated at SOURCE_DATE_EPOCH: every file and folder, then the zip packs.
epoch=1796644800 # 2026-12-07 12:00:00 UTC
SOURCE_DATE_EPOCH=$epoch bash "$root/tools/release_zip.sh" "$pack" "$work/a.zip" >/dev/null
while IFS= read -r path; do
  [ "$(mtime "$path")" = "$epoch" ] || fail "not dated $epoch: $path ($(mtime "$path"))"
done < <(find "$pack")
pass "every file and folder dated SOURCE_DATE_EPOCH, and the zip packed"

# The same zip from a fresh copy of the folder (new times, then normalised again): the archive is reproducible.
make_pack
SOURCE_DATE_EPOCH=$epoch bash "$root/tools/release_zip.sh" "$pack" "$work/b.zip" >/dev/null
cmp -s "$work/a.zip" "$work/b.zip" || fail "two packs of the same folder differ"
pass "two packs of the same folder are byte for byte the same"

# The zip holds the folder by its name, with the files.
if command -v unzip >/dev/null; then
  unzip -Z1 "$work/a.zip" > "$work/list.txt"
  grep -qx 'ACNH-Universal-test/licences/rust/hmac-0.12.1/LICENSE-MIT.txt' "$work/list.txt" || { cat "$work/list.txt" >&2; fail "the zip lacks the licence file"; }
  pass "the zip holds the folder and its files"
fi

# Without SOURCE_DATE_EPOCH: the time of the commit checked out.
make_pack
want=$(git -C "$root" log -1 --format=%ct)
(unset SOURCE_DATE_EPOCH; bash "$root/tools/normalise_times.sh" "$pack" >/dev/null)
[ "$(mtime "$pack/acnh-app")" = "$want" ] || fail "not dated at the commit ($want): $(mtime "$pack/acnh-app")"
pass "without SOURCE_DATE_EPOCH the files take the commit's time"

# A time a zip cannot hold, or not a number, is refused before anything is touched.
for bad in 0 abc 4354819200; do
  if SOURCE_DATE_EPOCH=$bad bash "$root/tools/normalise_times.sh" "$pack" 2>/dev/null; then
    fail "SOURCE_DATE_EPOCH=$bad was taken"
  fi
done
[ "$(mtime "$pack/acnh-app")" = "$want" ] || fail "a refused time still changed the files"
pass "a time outside 1980-2107 or not a number is refused"

echo "release zip times: all ok"
