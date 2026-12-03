#!/usr/bin/env bash
# Tests for tools/package_mac.sh (#171): a fake ACNH-Universal.app, empty decoy game files and
# the script's refusals. macOS only. No real game file is read or written (SPEC.md M14).
# Folders are made under $RUNNER_TEMP (a temporary folder of its own when that is unset).
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
script=$root/tools/package_mac.sh
[ "$(uname -s)" = Darwin ] || { echo "skipped: macOS only"; exit 0; }

own_runner_temp=
if [ -z "${RUNNER_TEMP:-}" ]; then
  RUNNER_TEMP=$(mktemp -d "${TMPDIR:-/tmp}/package-mac-runner.XXXXXX")
  own_runner_temp=$RUNNER_TEMP
fi
export RUNNER_TEMP
RUNNER_TEMP=$(cd "$RUNNER_TEMP" && pwd -P)
work=$(mktemp -d "$RUNNER_TEMP/package-mac-test.XXXXXX")
elsewhere=$(mktemp -d /tmp/package-mac-elsewhere.XXXXXX)
cleanup() {
  chmod -R u+w "$work" "$elsewhere" 2>/dev/null || true
  rm -rf "$work" "$elsewhere" "$root/package-mac-test-out"
  if [ -n "$own_runner_temp" ]; then rm -rf "$own_runner_temp"; fi
}
trap cleanup EXIT

fail() { echo "FAIL: $*" >&2; exit 1; }
pass() { echo "ok: $*"; }
# shellcheck source=tests/race_rm.sh
. "$root/tests/race_rm.sh"
# shellcheck source=tools/package_common.sh
. "$root/tools/package_common.sh"
# pkg_realpath resolves a symlink the way os.path.realpath did, and a path that does not exist yet keeps its existing
# part resolved (the out folder may not exist when it is resolved).
rp_real=$work/realpath/actual
mkdir -p "$rp_real/sub"
ln -s "$rp_real" "$work/realpath/link"
[ "$(pkg_realpath "$work/realpath/link/sub")" = "$(pkg_realpath "$rp_real")/sub" ] \
  || fail "pkg_realpath did not resolve a symlink: $(pkg_realpath "$work/realpath/link/sub")"
[ "$(pkg_realpath "$work/realpath/link/new/file")" = "$(pkg_realpath "$rp_real")/new/file" ] \
  || fail "pkg_realpath did not resolve the existing part of a path that does not exist yet: $(pkg_realpath "$work/realpath/link/new/file")"
pass "pkg_realpath resolves a symlink and the existing part of a path that does not exist yet"
# The package is staged outside the out folder (#362); the tests give it a root of their own.
export ACNH_STAGE_ROOT=$work/stage-root
mkdir -p "$ACNH_STAGE_ROOT"
# Run the script under CI, as the macOS job does.
ci() { CI=1 "$script" "$@"; }
# `refused <reason text> <script args>`: the script exits non-zero and its message has the reason.
refused() {
  local reason=$1; shift
  local log=$work/refusal.log
  if ci "$@" >"$log" 2>&1; then fail "was not refused: $reason"; fi
  grep -qi -- "$reason" "$log" || { cat "$log" >&2; fail "refusal does not say: $reason"; }
}
make_mods() { # <folder>: decoy mods in the shape tools/bundle_mods.sh makes (empty files; never the real mods)
  local m=$1
  mkdir -p "$m/speedfix60/romfs/Pack" "$m/speedfix60/romfs/Bcsv" "$m/ptbr/romfs/Message"
  : >"$m/speedfix60/romfs/Pack/Decoy.pack"
  : >"$m/speedfix60/romfs/Bcsv/Decoy.bcsv"
  : >"$m/ptbr/romfs/Message/Decoy.sarc.zs"
  { echo decoybundle; (cd "$m" && find . -type f ! -name bundle.txt | sed 's|^\./||' | LC_ALL=C sort); } >"$m/bundle.txt"
}
empty_or_missing() { [ ! -e "$1" ] || [ -z "$(ls -A "$1")" ]; }

# ---- the fake app: three arm64 executables, a dylib, an Info.plist, an ad-hoc signature ----
src=$work/src
mkdir -p "$src"
printf 'int main(void){return 0;}\n' >"$src/main.c"
printf 'int fake(void){return 1;}\n' >"$src/fake.c"
app=$work/app/ACNH-Universal.app
mkdir -p "$app/Contents/MacOS" "$app/Contents/Frameworks" "$app/Contents/Resources"
for exe in acnh-app acnh-universal acnh; do
  cc -arch arm64 -o "$app/Contents/MacOS/$exe" "$src/main.c"
done
cc -arch arm64 -dynamiclib -o "$app/Contents/Frameworks/libfake.dylib" "$src/fake.c"
cat >"$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>acnh-app</string>
<key>CFBundleIdentifier</key><string>test.acnh.universal</string>
<key>CFBundleName</key><string>ACNH-Universal</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
</dict></plist>
PLIST
plutil -lint "$app/Contents/Info.plist" >/dev/null
for f in "$app/Contents/Frameworks/libfake.dylib" "$app"/Contents/MacOS/*; do codesign --force -s - "$f" >/dev/null 2>&1; done
codesign --force -s - "$app" >/dev/null 2>&1

# ---- the stub: --no-game ----
out=$work/out-stub
ci t1 "$app" --no-game "$out" >"$work/stub.log"
grep -q '^Zip: ' "$work/stub.log" || fail "no path printed"
grep -q '^SHA-256: ' "$work/stub.log" || fail "no hash printed"
[ "$(wc -l <"$work/stub.log" | tr -d ' ')" = 3 ] || fail "output is more than path, size and SHA-256"
zip=$out/ACNH-Universal-t1.zip
[ -f "$zip" ] || fail "no zip"
[ ! -e "$out/.ACNH-Universal-t1.partial" ] && [ ! -e "$zip.partial" ] || fail "partial files left behind"
zipinfo -1 "$zip" >"$work/stub.list"
ACNH_ALLOW_BUNDLED_MODS=1 bash "$root/tools/check_release_files.sh" <"$work/stub.list" >/dev/null || fail "stub list fails the release check"
! grep -q 'Contents/Resources/game/' "$work/stub.list" || fail "stub zip holds a game folder"
grep -q '^ACNH-Universal.app/Contents/MacOS/acnh$' "$work/stub.list" || fail "stub zip is missing the player"
pass "stub zip"

# ---- Finder or Dropbox writing into the staging folder while it is removed: the zip still succeeds, nothing left ----
race_bin=$work/race-bin
make_race_rm "$race_bin"
export RACE_MARKS=$work/race-marks
mkdir -p "$RACE_MARKS"
out=$work/out-race
PATH="$race_bin:$PATH" ci race "$app" --no-game "$out" >"$work/race.log" 2>&1 \
  || { cat "$work/race.log" >&2; fail "a write into the staging folder during clean-up failed the package"; }
[ -e "$RACE_MARKS/.ACNH-Universal-race.partial" ] || fail "the racing rm never ran on the staging folder"
[ "$(ls -A "$out")" = "ACNH-Universal-race.zip" ] || fail "the raced run left files behind: $(ls -A "$out")"
unset RACE_MARKS
# A leftover staging folder that cannot be removed stops the run with a clear message.
stuck_bin=$work/stuck-bin
mkdir -p "$stuck_bin"
cat >"$stuck_bin/rm" <<'SHIM'
#!/bin/bash
for a in "$@"; do case "$a" in */.ACNH-Universal-*.partial) echo "rm: $a: Directory not empty" >&2; exit 1 ;; esac; done
exec /bin/rm "$@"
SHIM
chmod +x "$stuck_bin/rm"
stuck_stage=$(pkg_stage_path "$(pkg_realpath "$out")" stuck)
case "$stuck_stage" in "$(pkg_realpath "$out")/"*) fail "the stage is inside the out folder" ;; esac
mkdir -p "$stuck_stage"
if PATH="$stuck_bin:$PATH" REMOVE_TREE_WAIT=0 ci stuck "$app" --no-game "$out" >"$work/stuck.log" 2>&1; then
  fail "a leftover staging folder that cannot be removed did not stop the run"
fi
grep -q 'left from an earlier run' "$work/stuck.log" || { cat "$work/stuck.log" >&2; fail "no clear message for a stuck staging folder"; }
[ ! -e "$out/ACNH-Universal-stuck.zip" ] || fail "a zip was written although the staging folder was stuck"
chmod -R u+w "$stuck_stage"; rm -rf "$stuck_stage"; rmdir "$(dirname "$stuck_stage")"
pass "a write into the staging folder during clean-up does not fail the zip"

# ---- the stage lies outside the out folder; a leftover from a killed run is cleared; the stage is gone after ----
zip_bin=$work/zip-where-bin
mkdir -p "$zip_bin"
cat >"$zip_bin/zip" <<'SHIM'
#!/bin/bash
pwd -P >>"$ZIP_WHERE"
exec /usr/bin/zip "$@"
SHIM
chmod +x "$zip_bin/zip"
out=$work/out-stage
mkdir -p "$out"
left=$(pkg_stage_path "$(pkg_realpath "$out")" where)
mkdir -p "$left/ACNH-Universal.app/Contents"
: >"$left/ACNH-Universal.app/Contents/leftover"
chmod -R a-w "$left"
ZIP_WHERE=$work/zip-where PATH="$zip_bin:$PATH" ci where "$app" --no-game "$out" >"$work/where.log" 2>&1 \
  || { cat "$work/where.log" >&2; fail "a leftover staging folder from a killed run stopped the package"; }
case "$(cat "$work/zip-where")" in "$(pkg_realpath "$ACNH_STAGE_ROOT")/"*) ;; *) fail "the zip was not made under the stage root" ;; esac
[ "$(ls -A "$out")" = "ACNH-Universal-where.zip" ] || fail "the out folder holds more than the zip: $(ls -A "$out")"
[ -z "$(ls -A "$ACNH_STAGE_ROOT")" ] || fail "the stage root is not empty afterwards: $(ls -A "$ACNH_STAGE_ROOT")"
# Without ACNH_STAGE_ROOT the stage is never inside the out folder (it is under TMPDIR or ~/Library/Caches).
default_stage=$(env -u ACNH_STAGE_ROOT bash -c '. "$1/tools/package_common.sh"; pkg_stage_path "$2" x' _ "$root" "$(pkg_realpath "$out")")
case "$default_stage" in "$(pkg_realpath "$out")/"*) fail "the default stage is inside the out folder: $default_stage" ;; esac
# A stage root that is inside the out folder is refused.
ACNH_STAGE_ROOT=$out refused "ACNH_STAGE_ROOT" where2 "$app" --no-game "$out"
pass "the package is staged outside the out folder and a killed run's leftover is cleared"

# ---- any git error, not only "not a git repository", refuses the out folder ----
git_bin=$work/git-bin
mkdir -p "$git_bin"
cat >"$git_bin/git" <<'SHIM'
#!/bin/bash
echo "fatal: detected dubious ownership in repository" >&2
exit 128
SHIM
chmod +x "$git_bin/git"
out=$work/out-git-error
PATH="$git_bin:$PATH" refused "cannot tell whether the out folder is inside a Git work tree" gerr "$app" --no-game "$out"
[ ! -e "$out" ] || fail "wrote to the out folder after a git error"
pass "a git error refuses the out folder"

# ---- a .DS_Store Finder writes into the signed bundle before it is zipped stays out, and the app still verifies ----
finder_bin=$work/finder-bin
make_finder_zip "$finder_bin"
out=$work/out-finder
FINDER_MARK=$work/finder-ran PATH="$finder_bin:$PATH" ci finder "$app" --no-game "$out" >"$work/finder.log" 2>&1 \
  || { cat "$work/finder.log" >&2; fail "the Finder-like zip failed the package"; }
[ -e "$work/finder-ran" ] || fail "the Finder-like zip never ran"
! zipinfo -1 "$out/ACNH-Universal-finder.zip" | grep -q '\.DS_Store$' || fail "a .DS_Store is inside the zip"
mkdir "$work/unpacked-finder"
ditto -x -k "$out/ACNH-Universal-finder.zip" "$work/unpacked-finder"
codesign --verify --deep --strict "$work/unpacked-finder/ACNH-Universal.app" || fail "the signature does not verify without the .DS_Store"
pass "a .DS_Store written into the bundle stays out of the zip"

# ---- empty decoys: the game's names, and others that must never be copied ----
prep=$work/prepared
mkdir -p "$prep"
for f in analysis/main.bin romfs.pak spirv.pak fonts/shared.ttf aoc/1/data \
         gen/main/table.cpp build/acnh exefs/main extract/romfs/a user/device_save/main.dat config.ini; do
  mkdir -p "$prep/$(dirname "$f")"
  : >"$prep/$f"
done
out=$work/out-decoy
ci t2 "$app" "$prep" "$out" >"$work/decoy.log"
zip=$out/ACNH-Universal-t2.zip
[ -f "$zip" ] || fail "no decoy zip"
[ ! -e "$out/.ACNH-Universal-t2.partial" ] || fail "staging folder left behind"
zipinfo -1 "$zip" >"$work/decoy.list"
grep '^ACNH-Universal.app/Contents/Resources/game/.' "$work/decoy.list" | grep -v '/$' | sort >"$work/game.list"
printf '%s\n' \
  ACNH-Universal.app/Contents/Resources/game/analysis/main.bin \
  ACNH-Universal.app/Contents/Resources/game/aoc/1/data \
  ACNH-Universal.app/Contents/Resources/game/fonts/shared.ttf \
  ACNH-Universal.app/Contents/Resources/game/romfs.pak \
  ACNH-Universal.app/Contents/Resources/game/spirv.pak | sort >"$work/game.want"
diff "$work/game.want" "$work/game.list" || fail "game/ does not hold exactly the five names"
for other in gen/ build/ exefs/ extract/ user/ config.ini; do
  ! grep -q "$other" "$work/decoy.list" || fail "a decoy outside the five names was copied: $other"
done
grep -v 'Contents/Resources/game/' "$work/decoy.list" | ACNH_ALLOW_BUNDLED_MODS=1 bash "$root/tools/check_release_files.sh" >/dev/null ||
  fail "decoy zip's list outside game/ fails the release check"
unpacked=$work/unpacked
mkdir "$unpacked"
ditto -x -k "$zip" "$unpacked"
[ -z "$(find "$unpacked/ACNH-Universal.app/Contents/Resources/game" -perm +222)" ] || fail "game/ holds a writable entry"
codesign --verify --deep --strict "$unpacked/ACNH-Universal.app" || fail "signature does not verify"
pass "empty decoys"

# ---- the version stamps: the fake app has only CFBundleVersion 1; the package gives both, from git ----
plist=$unpacked/ACNH-Universal.app/Contents/Info.plist
want_short=$(cd "$root" && . tools/build_version.sh && s=${BASE_VER%%-*} && echo "${s%%+*}")
want_build=$(cd "$root" && . tools/build_version.sh && echo "$VCODE")
[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$plist")" = "$want_short" ] || fail "short version not stamped"
[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' "$plist")" = "$want_build" ] || fail "bundle version not stamped"
case "$want_build" in ''|*[!0-9]*) fail "the build number is not an integer: $want_build" ;; esac
[ "$want_build" -gt 1 ] || fail "the build number did not replace the app's own 1"
plutil -lint "$plist" >/dev/null || fail "stamped Info.plist is not valid"
pass "version stamps"

# ---- refusals: each names its reason and writes nothing to the out folder ----
printf 'x' >"$prep/analysis/main.bin"
out=$work/out-nonempty
refused "not empty" t3 "$app" "$prep" "$out"
empty_or_missing "$out" || fail "a non-empty decoy wrote to the out folder"
: >"$prep/analysis/main.bin"

git init -q "$work/repo"
out=$work/repo/new
refused "git" t3 "$app" --no-game "$out"
[ ! -e "$out" ] || fail "wrote inside a git work tree"
out=$root/package-mac-test-out
refused "git" t3 "$app" --no-game "$out"
[ ! -e "$out" ] || fail "wrote inside this clone"
out=$elsewhere/out
refused "RUNNER_TEMP" t3 "$app" --no-game "$out"
[ ! -e "$out" ] || fail "wrote outside RUNNER_TEMP under CI"
out=$app/Contents/out
refused "inside the app" t3 "$app" --no-game "$out"
[ ! -e "$out" ] || fail "wrote inside the app"
out=$prep/out
refused "inside the game folder" t3 "$app" "$prep" "$out"
[ ! -e "$out" ] || fail "wrote inside the game folder"
out=$work/out-no-main
rm "$prep/analysis/main.bin"
refused "analysis/main.bin" t3 "$app" "$prep" "$out"
: >"$prep/analysis/main.bin"
empty_or_missing "$out" || fail "an incomplete game folder wrote to the out folder"

x86=$work/x86/ACNH-Universal.app
mkdir -p "$work/x86"
cp -R "$app" "$x86"
cc -arch x86_64 -o "$x86/Contents/MacOS/acnh" "$src/main.c"
out=$work/out-x86
refused "arm64" t3 "$x86" --no-game "$out"
empty_or_missing "$out" || fail "an x86-64 executable wrote to the out folder"
pass "refusals"

# ---- the bundled mods: --mods puts them in Contents/Resources/mods (the SpeedFix's 60 fps files), nothing else passes ----
mods=$work/bundled/mods
make_mods "$mods"
res=ACNH-Universal.app/Contents/Resources
out=$work/out-mods
ci t4 "$app" "$prep" "$out" --mods "$mods" >"$work/mods.log"
zip=$out/ACNH-Universal-t4.zip
zipinfo -1 "$zip" >"$work/mods.list"
grep "^$res/mods/." "$work/mods.list" | grep -v '/$' | sort >"$work/mods.got"
printf '%s\n' "$res/mods/bundle.txt" "$res/mods/ptbr/romfs/Message/Decoy.sarc.zs" \
  "$res/mods/speedfix60/romfs/Bcsv/Decoy.bcsv" "$res/mods/speedfix60/romfs/Pack/Decoy.pack" | sort >"$work/mods.want"
diff "$work/mods.want" "$work/mods.got" || fail "the zip's mods/ is not exactly the bundle"
grep -v "^$res/game/" "$work/mods.list" | ACNH_ALLOW_BUNDLED_MODS=1 bash "$root/tools/check_release_files.sh" >/dev/null ||
  fail "the zip with mods fails the release check outside game/"
! grep -q "^$res/game/.*mods" "$work/mods.list" || fail "mods went into game/"
mkdir "$work/unpacked-mods"
ditto -x -k "$zip" "$work/unpacked-mods"
codesign --verify --deep --strict "$work/unpacked-mods/ACNH-Universal.app" || fail "signature with mods does not verify"
# what the player reads (acnh_files_mods_fetch): bundle.txt's first line is the version, then the files
bt=$work/unpacked-mods/$res/mods/bundle.txt
[ "$(head -n1 "$bt")" = decoybundle ] || fail "bundle.txt lost its version line"
grep -qx 'speedfix60/romfs/Pack/Decoy.pack' "$bt" || fail "bundle.txt does not list the SpeedFix file"
# the prepared folder's own mods/ is never taken, and a stub carries the mods too
mkdir -p "$prep/mods/speedfix60/romfs"; : >"$prep/mods/speedfix60/romfs/FromPrepared.bcsv"
ci t5 "$app" "$prep" "$work/out-mods2" --mods "$mods" >/dev/null
zipinfo -1 "$work/out-mods2/ACNH-Universal-t5.zip" >"$work/mods2.list"
! grep -q FromPrepared "$work/mods2.list" || fail "the prepared folder's mods/ was copied"
ci t5 "$app" --no-game "$work/out-mods3" --mods "$mods" >/dev/null
zipinfo -1 "$work/out-mods3/ACNH-Universal-t5.zip" >"$work/mods3.list"
grep -q "$res/mods/speedfix60/romfs/Pack/Decoy.pack" "$work/mods3.list" || fail "a stub with --mods lost the mods"
# without --mods the zip has no mods/ folder (and romfs/ stays refused outside game/)
! grep -q "$res/mods" "$work/decoy.list" || fail "a zip made without --mods holds mods/"
# refusals leave the out folder empty
badm=$work/bundled-bad/mods
make_mods "$badm"; mkdir -p "$badm/other/romfs"; : >"$badm/other/romfs/x.bcsv"
refused "not allowed" t6 "$app" --no-game "$work/out-badmods" --mods "$badm"
rm -rf "$badm/other"; mkdir -p "$badm/ptbr/romfs/gen"; : >"$badm/ptbr/romfs/gen/x.zs"
refused "check_release_files" t6 "$app" --no-game "$work/out-badmods" --mods "$badm"
rm -rf "$badm/ptbr/romfs/gen"; ln -s /etc/hosts "$badm/ptbr/romfs/link"
refused "link" t6 "$app" --no-game "$work/out-badmods" --mods "$badm"
rm -f "$badm/ptbr/romfs/link"; rm -rf "$badm/speedfix60"
refused "speedfix60" t6 "$app" --no-game "$work/out-badmods" --mods "$badm"
refused "not a folder" t6 "$app" --no-game "$work/out-badmods" --mods "$work/bundled-missing"
empty_or_missing "$work/out-badmods" || fail "a refused mods folder wrote to the out folder"
# check_release_files.sh lets exactly the bundled mods' romfs/ through, in either package, and nothing like it
ok_list=$work/release-ok.list
printf '%s\n' "$res/mods/speedfix60/romfs/Pack/Decoy.pack" "$res/mods/ptbr/romfs/Message/Decoy.sarc.zs" \
  Payload/ACNH.app/mods/speedfix60/romfs/Bcsv/Decoy.bcsv >"$ok_list"
ACNH_ALLOW_BUNDLED_MODS=1 bash "$root/tools/check_release_files.sh" <"$ok_list" >/dev/null || fail "the release check refuses the bundled mods"
for bad in "$res/game/romfs/Decoy.bcsv" "$res/mods/other/romfs/Decoy.bcsv" "$res/mods/ptbr/romfs/Decoy.bin" \
           "$res/mods/ptbr/romfs/gen/Decoy.zs" "$res/mods/ptbr/romfs/../x/romfs/Decoy.zs" "$res/other/romfs/Decoy.zs" \
           "$res/mods/ptbr/Decoy.zs" "$res/Decoy.pack" Payload/ACNH.app/game/mods/ptbr/romfs/Decoy.bcsv \
           Payload/ACNH.app/x/mods/ptbr/romfs/Decoy.bcsv; do
  if printf '%s\n' "$bad" | ACNH_ALLOW_BUNDLED_MODS=1 bash "$root/tools/check_release_files.sh" >/dev/null 2>&1; then fail "the release check lets through: $bad"; fi
done
# without the opt-in (the public release check) the very same list is refused
if bash "$root/tools/check_release_files.sh" <"$ok_list" >/dev/null 2>&1; then fail "the release check lets the bundled mods through without ACNH_ALLOW_BUNDLED_MODS"; fi
pass "bundled mods"

# ---- past 4 GB: a ZIP64 archive that lists the full size and unpacks with ditto ----
# `ditto -c -k` stores a file past 4 GiB with its size modulo 4 GiB in the central directory
# (zipinfo and Python then list 109051904 bytes for this file) although `ditto -x -k` unpacks it
# in full, so package_mac.sh zips with `zip -qry`. Both are checked here.
big=$work/big
mkdir "$big"
mkfile -n 4200m "$big/sparse"
want=$((4200 * 1024 * 1024))
(cd "$work" && zip -qry big.zip big)
zipinfo "$work/big.zip" | grep -q " $want " || fail "zipinfo does not list the full size"
mkdir "$work/big-out"
ditto -x -k "$work/big.zip" "$work/big-out"
[ "$(stat -f %z "$work/big-out/big/sparse")" = "$want" ] || fail "unpacked size differs"
rm -rf "$work/big.zip" "$work/big-out"
ditto -c -k "$big" "$work/big.zip"
mkdir "$work/big-out"
ditto -x -k "$work/big.zip" "$work/big-out"
[ "$(stat -f %z "$work/big-out/sparse")" = "$want" ] || fail "ditto's unpacked size differs"
rm -rf "$big" "$work/big.zip" "$work/big-out"
pass "ZIP64 past 4 GB"

# ---- the release workflow never names the script ----
! grep -q 'package_mac' "$root/.github/workflows/release.yml" || fail "release.yml names package_mac.sh"
pass "release.yml does not name the script"
# ---- the Info.plist template: Game Mode category and the local-network prompt text ----
tpl=$root/assets/mac/Info.plist.in
sed "s/@VERSION@/1.0/" "$tpl" > "$work/template.plist"
plutil -lint "$work/template.plist" >/dev/null || fail "assets/mac/Info.plist.in is not a valid plist"
[ "$(/usr/libexec/PlistBuddy -c 'Print :LSApplicationCategoryType' "$work/template.plist")" = public.app-category.simulation-games ] \
  || fail "the Mac Info.plist lacks LSApplicationCategoryType simulation-games (Game Mode)"
[ -n "$(/usr/libexec/PlistBuddy -c 'Print :NSLocalNetworkUsageDescription' "$work/template.plist")" ] \
  || fail "the Mac Info.plist lacks NSLocalNetworkUsageDescription"
[ "$(/usr/libexec/PlistBuddy -c 'Print :LSAppNapIsDisabled' "$work/template.plist")" = true ] \
  || fail "the Mac Info.plist lets App Nap throttle the launcher while the game covers it"
pass "Info.plist template keys"
echo "all package_mac tests passed"
