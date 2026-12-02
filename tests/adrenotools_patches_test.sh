#!/usr/bin/env bash
# The two libadrenotools patches (third_party/patches/libadrenotools, issue #462) apply to the commit CMakeLists.txt
# pins, apply once, and stop the configure when they cannot. Clones that commit from GitHub into a temp folder (needs
# the network, like the CI runners have); never touches the tree.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
root=$PWD
patches="$root/third_party/patches/libadrenotools"
script="$root/tools/apply_adrenotools_patches.cmake"

pin=$(sed -n '/FetchContent_Declare(adrenotools/,/FetchContent_MakeAvailable(adrenotools)/{s/.*GIT_TAG \([0-9a-f]\{40\}\).*/\1/p}' CMakeLists.txt)
[ -n "$pin" ] || { echo "FAIL: no 40 digit GIT_TAG for adrenotools in CMakeLists.txt" >&2; exit 1; }
grep -q "apply_adrenotools_patches.cmake" CMakeLists.txt || { echo "FAIL: CMakeLists.txt does not run the patch script" >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
git clone -q https://github.com/bylaws/libadrenotools.git "$work/src"
git -C "$work/src" checkout -q "$pin"
git -C "$work/src" submodule update -q --init --recursive

apply() { (cd "$1" && cmake -DPATCH_DIR="$patches" -P "$script"); }

apply "$work/src" >"$work/out1" 2>&1 || { cat "$work/out1" >&2; echo "FAIL: the patches do not apply to $pin" >&2; exit 1; }
[ "$(grep -c 'applied 000' "$work/out1")" = 2 ] || { cat "$work/out1" >&2; echo "FAIL: expected both patches applied" >&2; exit 1; }
echo "ok: both patches apply to $pin"

ns="$work/src/lib/linkernsbypass/android_linker_ns.cpp"
if grep -q '__attribute__((constructor))' "$ns"; then echo "FAIL: linkernsbypass still resolves from a constructor" >&2; exit 1; fi
grep -q 'linkernsbypass_load_status' "$work/src/src/hook/hook_impl.cpp" || { echo "FAIL: hook_impl does not check the load status" >&2; exit 1; }
grep -q 'reinterpret_cast<void \*>(loader_dlopen)' "$ns" || { echo "FAIL: BTI is not stripped from loader_dlopen's page" >&2; exit 1; }
echo "ok: no constructor, the hook checks the status, the right page"

apply "$work/src" >"$work/out2" 2>&1
[ "$(grep -c 'already applied' "$work/out2")" = 2 ] || { cat "$work/out2" >&2; echo "FAIL: a second configure must apply nothing" >&2; exit 1; }
echo "ok: a second run applies nothing"

# A moved pin: the patched line changed upstream, so the patch must stop the configure.
git -C "$work/src" checkout -q -- . 2>/dev/null || true
git -C "$work/src/lib/linkernsbypass" checkout -q -- .
perl -pi -e 's/getpagesize\(\)/getpagesize() + 0/ if /align_ptr\(reinterpret_cast<void \*>\(&dlopen\)\)/' "$ns"
if apply "$work/src" >"$work/out3" 2>&1; then echo "FAIL: a patch that cannot apply did not stop the configure" >&2; exit 1; fi
grep -q 'does not apply' "$work/out3" || { cat "$work/out3" >&2; echo "FAIL: the failure does not name the patch" >&2; exit 1; }
echo "ok: a moved pin stops the configure and names the patch"

mkdir "$work/empty"
if apply "$work/empty" >"$work/out4" 2>&1; then echo "FAIL: a folder that is not libadrenotools was accepted" >&2; exit 1; fi
echo "ok: a folder that is not libadrenotools is refused"
