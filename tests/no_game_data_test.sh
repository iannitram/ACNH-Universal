#!/usr/bin/env bash
# Tests for tools/check_no_game_data.sh and tools/check_release_files.sh (#326): a scratch repo gets an empty or
# plain-text decoy of each kind (never a real game file, SPEC.md M14) and the check must refuse it. Both checks must
# read the one shared list in tools/game_data_rules.sh.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
check=$root/tools/check_no_game_data.sh
release=$root/tools/check_release_files.sh
work=$(mktemp -d "${TMPDIR:-/tmp}/no-game-data-test.XXXXXX")
trap 'rm -rf "$work"' EXIT
fail() { echo "FAIL: $*" >&2; exit 1; }
pass() { echo "ok: $*"; }

repo=$work/repo
git init -q "$repo"
cd "$repo"
git config user.email test@example.invalid
git config user.name test
git config core.quotePath true   # the default: non-ASCII names arrive C-quoted without -z

reset() { git rm -rq --cached . 2>/dev/null || true; find . -mindepth 1 -maxdepth 1 ! -name .git -exec rm -rf {} +; }
# `refused <path> [content]`: a staged decoy at <path> makes the commit check fail.
refused() {
  reset
  mkdir -p "$(dirname "$1")"
  printf '%s\n' "${2:-decoy}" > "$1"
  git add -f -- "$1"
  if bash "$check" >"$work/out.log" 2>&1; then cat "$work/out.log" >&2; fail "the commit check let through: $1"; fi
  grep -q BLOCKED "$work/out.log" || { cat "$work/out.log" >&2; fail "no BLOCKED line for: $1"; }
}
accepted() {
  reset
  mkdir -p "$(dirname "$1")"
  printf '%s\n' "${2:-plain text}" > "$1"
  git add -f -- "$1"
  bash "$check" >"$work/out.log" 2>&1 || { cat "$work/out.log" >&2; fail "the commit check refused: $1"; }
}

accepted notes.txt
accepted docs/ünïcode notes.md
pass "plain files pass, including a non-ASCII name"

for ext in nsp xci nsz xcz nca nso npdm keys tik cert spv bin bfsha bntx szs zs sarc bfres ttf otf bfttf bfotf bffnt bcfnt pack pak sav \
           byml msbt bars bwav dat zip 7z; do
  refused "decoy.$ext"
  refused "DECOY.$(printf '%s' "$ext" | tr '[:lower:]' '[:upper:]')"
done
pass "every game file type is refused (text content, so only the name can catch it)"

accepted assets/fonts/Menu-700.ttf
for p in assets/fonts/sub/a.ttf x/assets/fonts/a.ttf assets/fonts/a.otf assets/fonts/A.TTF Assets/Fonts/a.ttf \
         assets/fonts/romfs/a.ttf assets/a.ttf; do
  refused "$p"
done
pass "only a .ttf directly in assets/fonts passes (the menus' fonts)"

accepted app/ui/fonts/NotoSans-Regular.ttf
accepted app/ui/fonts/NotoSans-Bold.ttf
for p in app/ui/fonts/Other.ttf app/ui/fonts/sub/NotoSans-Regular.ttf app/ui/fonts/NotoSans-Regular.otf          app/ui/NotoSans-Regular.ttf x/app/ui/fonts/NotoSans-Regular.ttf app/ui/fonts/romfs/NotoSans-Regular.ttf; do
  refused "$p"
done
pass "only NotoSans-*.ttf directly in app/ui/fonts passes (the launcher's font)"

for dir in gen exefs romfs aoc private refs; do
  refused "$dir/listing.txt"
  refused "sub/$dir/listing.txt"
done
pass "every game folder is refused, at the top and nested"

# The blind spot: a name git C-quotes (core.quotePath) used to be skipped.
refused "ünï/decoy.nsp"
refused "日本語/gen/table.txt"
refused 'tab	name.sav'
refused 'quo"te.byml'
pass "quoted names are read with -z and refused"

refused "ünï/body.txt" 'void main_0123ABCD(nx::CPU'
refused "日本語.txt" 'master_key = 00112233445566778899aabbccddeeff'
pass "content rules still see a non-ASCII path"

# A staged path that is not a file (a gitlink: a folder) cannot be scanned and must fail, not be skipped.
reset
git update-index --add --cacheinfo 160000,0123456789abcdef0123456789abcdef01234567,vendor/odd
if bash "$check" >"$work/out.log" 2>&1; then cat "$work/out.log" >&2; fail "an unreadable path was skipped"; fi
grep -q 'cannot read' "$work/out.log" || fail "no 'cannot read' message"
pass "a path that is not a file fails"

# Both checks read the shared list: the release check refuses the same names.
for p in decoy.byml decoy.msbt decoy.bars decoy.bwav decoy.nsz decoy.sav a/gen/x a/exefs/x a/romfs/x a/aoc/x; do
  if printf '%s\n' "$p" | bash "$release" >/dev/null 2>&1; then fail "the release check let through: $p"; fi
done
printf '%s\n' ACNH-Universal.AppImage bin/acnh-app README.txt | bash "$release" >/dev/null || fail "the release check refused clean names"
pass "the release check reads the same list"

# The repo's own fonts in a package's source/ folder pass the release check (#847), on each OS's package layout and
# in the publish job's zip listings, Windows backslashes too; each is tracked in the repo and named in NOTICE.
own_fonts=(app/ui/fonts/NotoSans-Regular.ttf app/ui/fonts/NotoSans-Bold.ttf assets/fonts/Fredoka-600.ttf
           assets/fonts/Nunito-700.ttf assets/fonts/Lucide-launcher.ttf
           assets/fonts/NotoSansSC-ui.ttf assets/fonts/NotoSansKR-ui.ttf)
for font in "${own_fonts[@]}"; do
  [ -f "$root/$font" ] || fail "an allowed font is not in the repo: $font"
  grep -qF "\`$font\`" "$root/NOTICE" || fail "an allowed font has no NOTICE entry: $font"
  for pkg in AppDir/usr/share/acnh-universal ACNH-Universal-v1.0.0-windows-x64 ACNH-Universal.app/Contents/Resources; do
    printf '%s\n' "$pkg/source/$font" | bash "$release" >/dev/null || fail "the release check refused: $pkg/source/$font"
  done
  printf '%s\n' "ACNH-Universal-v1.0.0-windows-x64\\source\\${font//\//\\}" | bash "$release" >/dev/null \
    || fail "the release check refused the backslash form of $font"
done
# Every font the repo tracks is on the list: a new one must be added (and to NOTICE), or every release fails. A git
# that cannot read the repo fails here rather than finding no fonts.
tracked_fonts=$(git -C "$root" ls-files -- '*.ttf' '*.otf' '*.TTF' '*.OTF') || fail "git could not list the repo's fonts"
[ -n "$tracked_fonts" ] || fail "git found none of the repo's fonts"
while IFS= read -r font; do
  case " ${own_fonts[*]} " in *" $font "*) ;; *) fail "a tracked font is not on the release allow-list: $font" ;; esac
done <<<"$tracked_fonts"
pass "the repo's own fonts pass the release check in source/, and each is in NOTICE"

# Every other font is still refused: game fonts, another name, case, folder or type, and an own font's name in a
# refused folder or outside a source/ folder.
N=ACNH-Universal-v1.0.0-windows-x64
for p in "$N/source/assets/fonts/Other.ttf" "$N/source/assets/fonts/nunito-700.ttf" "$N/source/Assets/Fonts/Nunito-700.ttf" \
         "$N/source/assets/fonts/Nunito-700.otf" "$N/source/assets/fonts/Nunito-700.TTF" \
         "$N/source/assets/fonts/sub/Nunito-700.ttf" "$N/source/app/ui/fonts/NotoSans-Italic.ttf" \
         "$N/source/app/ui/NotoSans-Regular.ttf" "$N/assets/fonts/Nunito-700.ttf" "$N/Nunito-700.ttf" Nunito-700.ttf \
         "$N/sourcex/assets/fonts/Nunito-700.ttf" "$N/my-source/assets/fonts/Nunito-700.ttf" \
         "$N/game/source/assets/fonts/Nunito-700.ttf" "$N/source/romfs/source/assets/fonts/Nunito-700.ttf" \
         "$N/romfs/Font/source/assets/fonts/Fredoka-600.ttf" "$N/source/gen/source/app/ui/fonts/NotoSans-Bold.ttf" \
         "$N/game/romfs/Font/FontStd.ttf" "$N/source/assets/fonts/nintendo_udsg-r_std_003.bfttf" \
         "$N/source/assets/fonts/nintendo_ext_003.bfotf" "$N/game/romfs/Font/Message.bffnt" "$N/x/Normal.bcfnt" \
         ACNH-Universal.app/Contents/Resources/mods/ptbr/romfs/source/assets/fonts/Nunito-700.ttf; do
  if printf '%s\n' "$p" | bash "$release" >/dev/null 2>&1; then fail "the release check let through: $p"; fi
  if printf '%s\n' "$p" | ACNH_ALLOW_BUNDLED_MODS=1 bash "$release" >/dev/null 2>&1; then
    fail "the release check let through, with the bundled mods allowed: $p"
  fi
done
# One own font beside a game font: the list as a whole is refused, and only the game font is named.
printf '%s\n' "$N/source/assets/fonts/Nunito-700.ttf" "$N/source/assets/fonts/Game.ttf" | bash "$release" >"$work/out.log" 2>&1 \
  && fail "a list with a game font passed"
grep -q 'BLOCKED.*Game\.ttf' "$work/out.log" || fail "the game font is not named"
if grep -q 'Nunito-700' "$work/out.log"; then fail "the own font is named as blocked"; fi
pass "game fonts and every other font file are still refused"

# The hook form: a symlink in .git/hooks still finds the shared list.
reset
ln -s "$check" .git/hooks/pre-commit
printf 'x\n' > decoy.nsp
git add decoy.nsp
if .git/hooks/pre-commit >"$work/out.log" 2>&1; then fail "the hook let a decoy through"; fi
grep -q BLOCKED "$work/out.log" || { cat "$work/out.log" >&2; fail "the hook did not run the rules"; }
pass "the hook symlink works"
echo "all passed"
