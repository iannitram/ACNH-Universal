#!/usr/bin/env bash
# libvpx (BSD-3-Clause, WebM Project) cross-built as a static VP8/VP9 decoder for the phone and tablet players, so
# the game's movies play there (runtime/src/hle_movie.cpp: the opening flight to the island is a VP9 movie). Without
# it the Android and iOS builds get NX_NO_VPX and the movies are black (issue #253). The macOS and Windows
# builds take the system's libvpx or vcpkg's (tools/setup_acnh.py); Linux builds it here when the system has none
# (#532).
#
#   tools/build_libvpx.sh android              -> private/third_party/libvpx-android/{include,lib/libvpx.a}
#   tools/build_libvpx.sh iphoneos             -> private/third_party/libvpx-ios/iphoneos/{include,lib/libvpx.a}
#   tools/build_libvpx.sh iphonesimulator      -> private/third_party/libvpx-ios/iphonesimulator/...
#   tools/build_libvpx.sh linux                -> private/third_party/libvpx-linux/{include,lib/libvpx.a}
#
# CMakeLists.txt links whichever is there (NX_VPX_ANDROID, NX_VPX_IOS, NX_VPX_LINUX). Decoder only: no encoders,
# tools or tests. Needs: git, make, perl; Android: the NDK (ANDROID_SDK_ROOT, as tools/build_android.sh); iOS: Xcode.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
. tools/versions.env
TAG=$LIBVPX
target=${1:-}
case "$target" in android|iphoneos|iphonesimulator|linux) ;; *) sed -n 8,13p "$0"; exit 2 ;; esac

# NX_VPX_DIR moves the clone, the builds and the results out of the checkout: Prepare keeps them beside the prepared
# folder, as its copy of the source is made anew every time. Default: private/third_party.
work=${NX_VPX_DIR:-$root/private/third_party}
final=$work
src=$work/libvpx-src-$TAG
if [ ! -d "$src/.git" ]; then
    rm -rf "$src"
    mkdir -p "$work"
    git clone --quiet --depth 1 --branch "$TAG" https://chromium.googlesource.com/webm/libvpx "$src"
fi
# libvpx's configure and makefiles cannot cope with a space in a path (the Mac's ~/Library/Application Support has
# one): build in a scratch folder without one, then copy the result to its place under $final.
staged=0
case "$work" in
*[[:space:]]*)
    staged=1
    work=$(mktemp -d "${TMPDIR:-/tmp}/nxvpx.XXXXXX")
    case "$work" in *[[:space:]]*) work=$(mktemp -d /tmp/nxvpx.XXXXXX) ;; esac
    trap 'rm -rf "$work"' EXIT
    cp -R "$src" "$work/libvpx-src-$TAG"
    src=$work/libvpx-src-$TAG ;;
esac
jobs=$(sysctl -n hw.ncpu 2>/dev/null || nproc)
common=(--disable-vp8-encoder --disable-vp9-encoder --enable-vp8-decoder --enable-vp9-decoder --disable-examples
        --disable-tools --disable-docs --disable-unit-tests --disable-install-bins --disable-install-srcs
        --enable-static --disable-shared --enable-pic --disable-debug)

if [ "$target" = android ]; then
    SDK=${ANDROID_SDK_ROOT:-${ANDROID_HOME:-$HOME/Library/Android/sdk}}
    NDK=$SDK/ndk/28.2.13676358
    [ -d "$NDK" ] || { echo "NDK not found: $NDK"; exit 1; }
    host=$( [ "$(uname)" = Darwin ] && echo darwin-x86_64 || echo linux-x86_64 )
    bin=$NDK/toolchains/llvm/prebuilt/$host/bin
    out=$work/libvpx-android
    vpxtarget=arm64-android-gcc
    export CC=$bin/aarch64-linux-android29-clang CXX=$bin/aarch64-linux-android29-clang++ AR=$bin/llvm-ar
    export AS=$CC LD=$CC STRIP=$bin/llvm-strip NM=$bin/llvm-nm
    extra=()
elif [ "$target" = linux ]; then
    out=$work/libvpx-linux
    case "$(uname -m)" in
        x86_64 | amd64) vpxtarget=x86_64-linux-gcc ;;
        aarch64 | arm64) vpxtarget=arm64-linux-gcc ;;
        *) vpxtarget=generic-gnu ;;
    esac
    extra=()
    # The host player builds with clang (CMakeLists.txt); use it here too when the system has it.
    if command -v clang >/dev/null 2>&1; then export CC=${CC:-clang} CXX=${CXX:-clang++}; fi
    # x86's assembly needs yasm or nasm, which a SteamOS hub does not necessarily have: fall back to
    # libvpx's portable C target rather than fail the prepare.
    if [ "$vpxtarget" = x86_64-linux-gcc ] && ! command -v yasm >/dev/null 2>&1 && ! command -v nasm >/dev/null 2>&1; then
        vpxtarget=generic-gnu
    fi
else
    sdk=$target
    extra=()
    sysroot=$(xcrun --sdk "$sdk" --show-sdk-path)
    out=$work/libvpx-ios/$target
    if [ "$target" = iphoneos ]; then
        vpxtarget=arm64-darwin-gcc
        minflag=-miphoneos-version-min=15.0
        extra=(--extra-cflags=-miphoneos-version-min=15.0)  # configure adds its own -miphoneos-version-min=7.0 first
    else
        vpxtarget=generic-gnu  # libvpx has no simulator target: plain C (the Simulator is for checking, not speed)
        minflag=-mios-simulator-version-min=15.0
    fi
    export CC="$(xcrun --sdk "$sdk" -f clang) -isysroot $sysroot $minflag" CXX="$(xcrun --sdk "$sdk" -f clang++) -isysroot $sysroot $minflag"
    export AR=$(xcrun --sdk "$sdk" -f ar) LD="$CC" AS="$CC"
fi

build=$work/libvpx-build-$target
rm -rf "$build" "$out"
mkdir -p "$build"
(
    cd "$build"
    "$src/configure" --target="$vpxtarget" --prefix="$out" "${common[@]}" ${extra[@]+"${extra[@]}"} > configure.log 2>&1 ||
        { tail -30 configure.log; exit 1; }
    make -j"$jobs" > make.log 2>&1 || { tail -30 make.log; exit 1; }
    make install > install.log 2>&1 || { tail -30 install.log; exit 1; }
)
[ -f "$out/lib/libvpx.a" ] || { echo "no $out/lib/libvpx.a"; exit 1; }
cp "$src/LICENSE" "$out/LICENSE"
cp "$src/PATENTS" "$out/PATENTS"
if [ "$staged" = 1 ]; then
    dest=$final${out#"$work"}
    rm -rf "$dest"
    mkdir -p "$(dirname "$dest")"
    cp -R "$out" "$dest"
    out=$dest
fi
echo "libvpx $TAG for $target: $out/lib/libvpx.a ($(du -h "$out/lib/libvpx.a" | cut -f1))"
