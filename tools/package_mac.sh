#!/usr/bin/env bash
# Package the Mac's one contained app, ACNH-Universal.app, with the prepared game inside, as
# ACNH-Universal-<version>.zip for the owner's Dropbox (#171, SPEC.md M4, M14).
# Run only from the launcher's prepare (the app's Prepare, or `acnh-universal build --target
# mac`); nobody runs it by hand, and no workflow names it. CI uses it only on stand-ins:
# `--no-game`, or a game folder of empty files.
# usage: tools/package_mac.sh <version> <app> <game folder>|--no-game <out folder> [--mods <mods folder>]
# The package is staged outside <out folder> (the owner's Dropbox delivery folder) on the same volume, under $ACNH_STAGE_ROOT,
# $TMPDIR or ~/Library/Caches (tools/package_common.sh), and only the finished zip is moved in; a stage left by a killed run
# is cleared by the next one.
# --mods: the folder tools/bundle_mods.sh makes (bundle.txt, ptbr/, speedfix60/). It goes to Contents/Resources/mods,
# where the player's first start copies the SpeedFix's files into its data root (video.frame_rate = 60 needs them).
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
usage() { echo "usage: tools/package_mac.sh <version> <app> <game folder>|--no-game <out folder> [--mods <mods folder>]" >&2; exit 2; }
die() { echo "error: $*" >&2; exit 1; }
# shellcheck source=tools/package_common.sh
. "$root/tools/package_common.sh"
[ "$#" -eq 4 ] || { [ "$#" -eq 6 ] && [ "$5" = --mods ]; } || usage
version=$1
case "$version" in ''|*[!a-zA-Z0-9._-]*|.|..) usage ;; esac
real() { pkg_realpath "$1"; }
[ -n "$4" ] || die "the out folder is required; this script has no default"
app=$(real "$2")
out=$(real "$4")
game=
[ "$3" = --no-game ] || game=$(real "$3")
mods=
[ "$#" -eq 6 ] && { [ -n "$6" ] || die "the mods folder is empty"; mods=$(real "$6"); }
ci=${CI:-}${GITHUB_ACTIONS:-}

# --- the out folder: nothing is written until every refusal has been checked ---
# Fail closed: any git error other than "not a git repository" refuses the folder, as package_ios.sh always did.
msg=$(pkg_refuse_git "$out") || die "$msg"
case "$out/" in "$root/"*) die "the out folder must be outside the checkout: $out" ;; esac
case "$out/" in "$app/"*) die "the out folder must not be inside the app" ;; esac
if [ -n "$game" ]; then
  case "$out/" in "$game/"*) die "the out folder must not be inside the game folder" ;; esac
fi
msg=$(pkg_refuse_ci_out "$out") || die "$msg"
zip=$out/ACNH-Universal-$version.zip
if [ -L "$zip" ] || [ -d "$zip" ]; then die "the zip destination must not be a link or a folder"; fi

# --- the app ---
[ ! -L "$app" ] && [ -d "$app/Contents" ] || die "the app must be a folder with a Contents folder"
[ -f "$app/Contents/Info.plist" ] || die "the app has no Contents/Info.plist"
[ ! -e "$app/Contents/Resources/game" ] || die "the app already holds a Contents/Resources/game folder"
[ ! -e "$app/Contents/Resources/mods" ] || [ -z "$mods" ] || die "the app already holds a Contents/Resources/mods folder"
if [ -n "$mods" ]; then
  case "$out/" in "$mods/"*) die "the out folder must not be inside the mods folder" ;; esac
  bash "$root/tools/check_bundled_mods.sh" "$mods" || die "the mods folder is refused"
fi

# --- the game folder ---
if [ -n "$game" ]; then
  [ -d "$game" ] || die "the game folder is not a folder"
  for need in analysis/main.bin romfs.pak spirv.pak; do
    [ -e "$game/$need" ] || die "the game folder has no $need"
  done
  if [ -n "$ci" ] && [ -n "$(find -L "$game" -type f -size +0 -print -quit)" ]; then
    die "under CI a game folder may hold only empty files; this one holds a file that is not empty"
  fi
fi

# --- every Mach-O in the app is arm64 only; the rest passes the release file check ---
while IFS= read -r -d '' f; do
  if file -b "$f" | grep -q 'Mach-O'; then
    [ "$(lipo -archs "$f" 2>/dev/null)" = arm64 ] || die "a Mach-O file in the app is not arm64 only"
  fi
done < <(find "$app" -type f -print0)
(cd "$app" && find . \( -type f -o -type l \)) | ACNH_ALLOW_BUNDLED_MODS=1 bash "$root/tools/check_release_files.sh" >/dev/null ||
  die "the app's file list fails tools/check_release_files.sh"

# --- stage, sign, zip ---
# The out folder is the owner's Dropbox delivery folder: stage outside the synced tree, on the same volume, and move
# only the finished zip in (tools/package_common.sh).
stage=$(pkg_stage_path "$out" "$version") || die "$stage"  # on a refusal the output is the reason
partial=$stage/ACNH-Universal-$version.zip.partial
# shellcheck source=tools/remove_tree.sh
. "$root/tools/remove_tree.sh"
cleanup() { pkg_drop_stage "$stage" "$out"; }
mkdir -p "$out"
# A staging folder left by an earlier run is cleared first; one that cannot be removed stops here.
pkg_clear_stage "$stage" "$out" "$version" || die "$stage is left from an earlier run and cannot be removed: remove it, then run again"
trap cleanup EXIT
mkdir -p "$stage"
bundle=$stage/ACNH-Universal.app
ditto "$app" "$bundle"
rm -rf "$bundle/Contents/_CodeSignature"

# Stamp the bundle's version from git as tools/build_ios.sh does the iOS one (tools/build_version.sh): a short version
# of dotted numbers and a CFBundleVersion that rises with every commit. The launcher's own plist carries the engine's
# 0.0.0 and no build number. In a packaged source (no .git of its own) build_version.sh reads the BUILD_VERSION file the
# release wrote; without one the values fall back to 0.0.0 and 10000.
plist=$bundle/Contents/Info.plist
stamp=$(cd "$root" && . tools/build_version.sh && s=${BASE_VER%%-*} && echo "${s%%+*} $VCODE") ||
  die "cannot compute the version stamp"
read -r short_version build_number <<<"$stamp"
case "$short_version" in ''|*[!0-9.]*|.*|*.|*..*) die "the short version is not dotted numbers: $short_version" ;; esac
case "$build_number" in ''|*[!0-9]*) die "the build number is not a number: $build_number" ;; esac
for kv in "CFBundleShortVersionString:$short_version" "CFBundleVersion:$build_number"; do
  /usr/libexec/PlistBuddy -c "Set :${kv%%:*} ${kv#*:}" "$plist" 2>/dev/null ||
    /usr/libexec/PlistBuddy -c "Add :${kv%%:*} string ${kv#*:}" "$plist" || die "cannot stamp ${kv%%:*}"
done
plutil -lint "$plist" >/dev/null || die "the stamped Info.plist is not valid"

if [ -n "$game" ]; then
  dest=$bundle/Contents/Resources/game
  mkdir -p "$dest"
  for name in analysis romfs.pak spirv.pak fonts aoc; do
    # Copied as files (through any link), never as links back into the game folder.
    if [ -e "$game/$name" ]; then cp -RL "$game/$name" "$dest/$name"; fi
  done
  for entry in "$dest"/*; do
    case "$(basename "$entry")" in analysis|romfs.pak|spirv.pak|fonts|aoc) ;; *) die "game/ holds a name that is not allowed" ;; esac
  done
  chmod -R a-w "$dest"
fi

if [ -n "$mods" ]; then
  # Plain copies (no links, no extended attributes); the folder passed check_bundled_mods.sh above.
  mkdir -p "$bundle/Contents/Resources"
  ditto --norsrc --noextattr --noqtn "$mods" "$bundle/Contents/Resources/mods"
  find "$bundle/Contents/Resources/mods" -name .DS_Store -delete
  # The release check again, over what is in the app now (everything but the game): the one path it lets pass is mods/.
  (cd "$stage" && find ACNH-Universal.app -path ACNH-Universal.app/Contents/Resources/game -prune -o \( -type f -o -type l \) -print) |
    ACNH_ALLOW_BUNDLED_MODS=1 bash "$root/tools/check_release_files.sh" >/dev/null || die "the package's file list fails tools/check_release_files.sh"
fi

# The identity: ACNH_SIGN_IDENTITY when set and not empty, else the owner's certificate when
# the login keychain lists it (quoted, full name), else ad hoc (-). Same rule as assemble.rs.
identity=${ACNH_SIGN_IDENTITY:-}
if [ -z "$identity" ]; then
  if security find-identity -p codesigning 2>/dev/null | grep -qF '"ACNH Universal Signing"'; then
    identity='ACNH Universal Signing'
  else
    identity=-
  fi
fi
if [ "$identity" = - ]; then echo "signing with: ad hoc" >&2; else echo "signing with: $identity" >&2; fi

# Sign each binary first, then the bundle, so the signature seals the game files too.
while IFS= read -r -d '' f; do
  if file -b "$f" | grep -q 'Mach-O'; then codesign --force -s "$identity" "$f" >/dev/null 2>&1; fi
done < <(find "$bundle" -path "$bundle/Contents/Resources/game" -prune -o -type f -print0)
codesign --force -s "$identity" "$bundle" >/dev/null 2>&1
codesign --verify --deep --strict "$bundle" || die "the signature does not verify"

# `ditto -c -k` unpacks a 4 GB file correctly but writes its size modulo 4 GiB into the zip's
# central directory (tests/package_mac_test.sh), which other readers trust; `zip` writes ZIP64
# sizes, keeps modes (the read-only game) and, with -y, links. A .DS_Store Finder writes into the
# bundle after signing stays out: the signature omits that name, so the unpacked app still verifies.
(cd "$stage" && zip -qry "$partial" ACNH-Universal.app -x '.DS_Store' '*/.DS_Store')
mv -f "$partial" "$zip"

size=$(stat -f %z "$zip")
sha=$(shasum -a 256 "$zip" | awk '{print $1}')
printf 'Zip: %s\nSize: %s bytes\nSHA-256: %s\n' "$zip" "$size" "$sha"
