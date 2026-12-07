#!/usr/bin/env bash
# Zip a release folder the way release.yml ships it (issue #846): every time set to the source commit's
# (tools/normalise_times.sh), then the OS's own archiver: .NET's ZipArchive on Windows (tools/release_zip.ps1), ditto on the Mac (it keeps
# the app bundle's signature and extended attributes), zip elsewhere. The zip holds the folder itself, by its name.
# Fails when the archiver fails or writes nothing.
# usage: tools/release_zip.sh <folder> <zip to write>
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
[ "$#" -eq 2 ] || { echo "usage: tools/release_zip.sh <folder> <zip to write>" >&2; exit 2; }
src=$1
zip=$2
[ -d "$src" ] || { echo "error: not a folder: $src" >&2; exit 1; }
case "$zip" in *.zip) ;; *) echo "error: the zip's name must end in .zip: $zip" >&2; exit 2 ;; esac
[ ! -e "$zip" ] || { echo "error: $zip is already there" >&2; exit 1; }

bash "$root/tools/normalise_times.sh" "$src"
parent=$(cd "$(dirname "$src")" && pwd -P)
name=$(basename "$src")
mkdir -p "$(dirname "$zip")"
out="$(cd "$(dirname "$zip")" && pwd -P)/$(basename "$zip")"

case "$(uname -s)" in
  MINGW*|MSYS*|CYGWIN*)
    # Not Compress-Archive: it dates folder entries "now" and exits 0 on its errors (tools/release_zip.ps1).
    powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$(cygpath -w "$root/tools/release_zip.ps1")" \
      "$(cygpath -w "$parent/$name")" "$(cygpath -w "$out")"
    ;;
  Darwin)
    (cd "$parent" && ditto -c -k --keepParent "$name" "$out")
    ;;
  *)
    (cd "$parent" && find "$name" -print | LC_ALL=C sort | zip -X -q "$out" -@)
    ;;
esac
[ -s "$out" ] || { echo "error: the archiver wrote no zip: $out" >&2; exit 1; }
echo "ok: $out"
