#!/bin/bash
# Android (arm64-v8a): builds the app (lib<game>.so: the runtime, no game code; Home.java: the screen that asks for the
# game folder) and, from the game set up on this computer, the game's recompiled code as lib<game>_game.so, which
# goes into the game folder on the phone with the data (the adb push script was removed in #327), never into the APK. Packs the APK,
# signs it with the one signing key (below) and, with --install, installs it on the phone connected by adb.
#
# The signing key (#366): Android installs an APK over the one on the phone only when both carry the same key, and the
# way round, an uninstall, removes the game and the saves. So every build, from any checkout, hub or Prepare source
# copy, signs with one keystore outside the checkout: ACNH_ANDROID_KEYSTORE, else
# ${XDG_CONFIG_HOME:-~/.config}/acnh-universal/android.keystore (macOS: ~/Library/Application Support/acnh-universal/).
# The first build that finds none there takes this checkout's old private/android-debug.keystore (the key the phone
# already has), else makes a new one, and says so: back that file up, a lost key means an uninstall. Its password and
# alias: ACNH_ANDROID_KEYSTORE_PASS (default android) and ACNH_ANDROID_KEY_ALIAS (default debug).
# The APK also prepares the game folder on the phone (Prepare.java, prepare/prepare_jni.cpp: lib<game>_prepare.so)
# with the tools it carries as native libraries, the only files Android lets an app run: libzig.so (zig for
# aarch64-linux, acnh-universal dev fetch-zig --android) with its lib folder as assets/zig-lib.zip, and
# libspirv_harness.so (the shader tool built NativeAOT for linux-bionic-arm64, acnh-universal dev shader-tool: the
# .NET 10 SDK, on Linux). Made
# once into private/android-tools/ (PREPARE_TOOLS= another folder; a spirv_harness put in its shaders/ is used as it
# is).
#
# usage: tools/build_android.sh [--install] [--jobs N] [--no-game] [--launcher] [--gen DIR] [--build DIR] [--out DIR]
#   --gen DIR: the game's recompiled code (default private/<game>/gen). Prepare passes the folder it just recompiled.
#   --build DIR: the CMake build folder (default private/<game>/build-android).
#   --out DIR: where the APK and lib<game>_game.so are made (default private/<game>/apk). The script removes it first:
#   give it a folder of its own, never one that holds anything else. Prepare passes folders under its work folder.
#   --launcher: also build and pack the Slint launcher (libacnh_app.so, LauncherActivity). Off by default: the icon
#   opens Home, and the Slint app cannot yet download, prepare or start the game on Android (#363).
#   --no-game: the app only, without the game set up here (what a release carries)
#   --no-phone-prepare: leave out the on-phone Prepare's tools (zig, the shader tool, which builds only on Linux); the
#   app then says on its Prepare screen that this build does not carry them. For an APK whose game comes prepared
#   from a computer (a hub, or the in-app Dropbox download, issue #230).
#   the Vulkan headers: private/third_party/Vulkan-Headers-1.4.357 (tools/setup_acnh.sh; the NDK's are older than
#   what the runtime calls)
#   libvpx (the movies, #253): private/third_party/libvpx-android (NX_VPX_DIR= another folder), built by
#   tools/build_libvpx.sh android when missing; the build stops rather than ship black movies
#   needs: Android SDK with ndk;28.2.13676358, build-tools;35.0.0, platforms;android-35 (ANDROID_SDK_ROOT, default
#   ~/Library/Android/sdk on macOS, ~/Android/Sdk on Linux; ~/Android/sdk too), a JDK 17 or later (JAVA_HOME;
#   Homebrew's openjdk@17 found by itself) and the Rust target aarch64-linux-android; checked before anything is built
cd "$(dirname "$0")/.." || exit 1
set -e
GAME=acnh
# macOS: Android Studio's SDK folder; Linux: ~/Android/Sdk.
if [ "$(uname)" = Darwin ]; then HOST=darwin-x86_64; DEF_SDK=$HOME/Library/Android/sdk; else HOST=linux-x86_64; DEF_SDK=$HOME/Android/Sdk; fi
[ -d "$DEF_SDK" ] || [ ! -d "$HOME/Android/sdk" ] || DEF_SDK=$HOME/Android/sdk  # sdkmanager's own lower-case name
SDK=${ANDROID_SDK_ROOT:-${ANDROID_HOME:-$DEF_SDK}}
NDK=$SDK/ndk/28.2.13676358
BT=$SDK/build-tools/35.0.0
PLATFORM=$SDK/platforms/android-35/android.jar
if [ -z "${JAVA_HOME:-}" ] && [ -d /opt/homebrew/opt/openjdk@17 ]; then export JAVA_HOME=/opt/homebrew/opt/openjdk@17; fi
[ -n "${JAVA_HOME:-}" ] && export PATH=$JAVA_HOME/bin:$PATH
BUILD=private/$GAME/build-android
OUT=private/$GAME/apk
INSTALL=0
# Compile jobs: the cores, as many as the free memory holds (~700 MB each, as tools/setup_acnh.py counts them);
# --jobs or JOBS= to choose.
if [ -n "${JOBS:-}" ]; then :
elif [ -r /proc/meminfo ]; then
  FREE_MB=$(awk '/^MemAvailable:/ { print int($2 / 1024) }' /proc/meminfo)
  CORES=$(nproc)
else  # macOS: half of the memory, as setup_acnh.py
  FREE_MB=$(( $(sysctl -n hw.memsize) / 2097152 ))
  CORES=$(sysctl -n hw.ncpu)
fi
if [ -z "${JOBS:-}" ]; then
  JOBS=$(( (FREE_MB - 1000) / 700 ))
  [ "$JOBS" -gt "$CORES" ] && JOBS=$CORES
  [ "$JOBS" -lt 1 ] && JOBS=1
fi
GAMELIB=1
LAUNCHER=0
GEN_ARG=""
absolute() { case "$1" in /*) echo "$1" ;; *) echo "$PWD/$1" ;; esac; }
while [ $# -gt 0 ]; do
  case $1 in
    --install) INSTALL=1 ;;
    --jobs) JOBS=$2; shift ;;
    --no-game) GAMELIB=0 ;;
    --launcher) LAUNCHER=1 ;;
    --no-phone-prepare) PHONE_PREPARE=0 ;;
    --gen) [ $# -ge 2 ] || { echo "--gen needs a folder"; exit 1; }; GEN_ARG=$(absolute "$2"); shift ;;
    --build) [ $# -ge 2 ] || { echo "--build needs a folder"; exit 1; }; BUILD=$(absolute "$2"); shift ;;
    --out) [ $# -ge 2 ] || { echo "--out needs a folder"; exit 1; }; OUT=$(absolute "$2"); shift ;;
    *) echo "unknown option $1"; exit 1 ;;
  esac
  shift
done

# Preflight (#366): everything the build needs, before any of it runs, with what to install.
missing=()
[ -d "$SDK" ] || missing+=("the Android SDK at $SDK (ANDROID_SDK_ROOT)")
[ -d "$NDK" ] || missing+=("the NDK: sdkmanager 'ndk;28.2.13676358'")
[ -x "$BT/aapt2" ] && [ -x "$BT/d8" ] && [ -x "$BT/apksigner" ] || missing+=("build-tools 35.0.0: sdkmanager 'build-tools;35.0.0'")
[ -f "$PLATFORM" ] || missing+=("platform 35: sdkmanager 'platforms;android-35'")
for t in javac keytool; do command -v $t >/dev/null 2>&1 || missing+=("$t: a JDK 17 or later (JAVA_HOME)"); done
command -v cargo >/dev/null 2>&1 || missing+=("cargo: Rust (https://rustup.rs)")
if command -v rustup >/dev/null 2>&1 && ! rustup target list --installed | grep -qx aarch64-linux-android; then
  missing+=("the Rust target: rustup target add aarch64-linux-android")
fi
export NX_VPX_DIR=${NX_VPX_DIR:-$PWD/private/third_party}
case "$NX_VPX_DIR" in /*) ;; *) NX_VPX_DIR=$PWD/$NX_VPX_DIR ;; esac
VPX=$NX_VPX_DIR/libvpx-android
if [ ! -f "$VPX/lib/libvpx.a" ]; then
  # make: the system's, else the one the NDK carries
  for t in git make perl; do
    PATH=$PATH:$NDK/prebuilt/$HOST/bin command -v $t >/dev/null 2>&1 || missing+=("$t (to build libvpx once)")
  done
fi
command -v zip >/dev/null 2>&1 || missing+=("zip")
if [ ${#missing[@]} -gt 0 ]; then
  echo "error: the Android build needs:" >&2
  printf '  - %s\n' "${missing[@]}" >&2
  exit 1
fi

# The one signing key, outside the checkout (#366; see the top of this file).
if [ -n "${ACNH_ANDROID_KEYSTORE:-}" ]; then
  KEY=$ACNH_ANDROID_KEYSTORE
  [ -f "$KEY" ] || { echo "error: ACNH_ANDROID_KEYSTORE names $KEY, which is not there" >&2; exit 1; }
else
  if [ "$(uname)" = Darwin ]; then KEYDIR="$HOME/Library/Application Support/acnh-universal"
  else KEYDIR=${XDG_CONFIG_HOME:-$HOME/.config}/acnh-universal; fi
  KEY=$KEYDIR/android.keystore
fi
KEY_PASS=${ACNH_ANDROID_KEYSTORE_PASS:-android}
KEY_ALIAS=${ACNH_ANDROID_KEY_ALIAS:-debug}
if [ ! -f "$KEY" ]; then
  mkdir -p "$(dirname "$KEY")"
  if [ -f private/android-debug.keystore ]; then
    cp private/android-debug.keystore "$KEY"
    echo "== the signing key: this checkout's private/android-debug.keystore is now $KEY, used by every build"
  else
    keytool -genkeypair -keystore "$KEY" -storepass "$KEY_PASS" -keypass "$KEY_PASS" -alias "$KEY_ALIAS" \
      -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=ACNH Recomp debug" >/dev/null 2>&1 ||
      { echo "error: keytool could not make the signing key $KEY" >&2; rm -f "$KEY"; exit 1; }
    echo "== a new signing key: $KEY. An APK signed with it cannot be installed over one signed with another key"
    echo "   (only an uninstall, which removes the game and the saves). Back this file up."
  fi
  chmod 600 "$KEY"
fi
if [ -f private/android-debug.keystore ] && ! cmp -s private/android-debug.keystore "$KEY"; then
  echo "note: private/android-debug.keystore is not the signing key ($KEY) and is not used"
fi

# The preparation's tools (prepare/README.md "The tools it runs"), made once.
TOOLS=${PREPARE_TOOLS:-private/android-tools}
if [ "${PHONE_PREPARE:-1}" = 1 ]; then
if [ ! -f "$TOOLS/zig/zig" ] || [ ! -f "$TOOLS/zig/sizes.txt" ]; then
  echo "== zig for the phone (acnh-universal dev fetch-zig aarch64-linux --android)"
  cargo run -q --release --locked -p acnh-cli --bin acnh-universal -- dev fetch-zig aarch64-linux "$TOOLS/zig" --android ||
    { echo "zig could not be downloaded into $TOOLS/zig (no network?): the APK carries it to prepare the game"; exit 1; }
fi
# Built again when .NET's licence texts are not beside it (one built before they were copied): the APK needs them.
if [ ! -f "$TOOLS/shaders/spirv_harness" ] || [ ! -s "$TOOLS/shaders/LICENSE-dotnet.txt" ] ||
   [ ! -s "$TOOLS/shaders/THIRD-PARTY-NOTICES-dotnet.txt" ]; then
  echo "== the shader tool for the phone (acnh-universal dev shader-tool linux-bionic-arm64)"
  if [ "$(uname)" != Linux ] || ! dotnet --list-sdks 2>/dev/null | grep -q '^10\.'; then
    echo "The shader tool the APK carries (spirv_harness, NativeAOT for linux-bionic-arm64) is built with the .NET 10"
    echo "SDK on Linux: not found here ($(uname); dotnet SDKs: $(dotnet --list-sdks 2>/dev/null | cut -d' ' -f1 | tr '\n' ' '))."
    echo "Install it (https://dotnet.microsoft.com/download/dotnet/10.0) and run this again, or put a spirv_harness"
    echo "built on Linux with acnh-universal dev shader-tool linux-bionic-arm64 <dest> into $TOOLS/shaders/, with the two"
    echo "licence texts it leaves beside it (LICENSE-dotnet.txt, THIRD-PARTY-NOTICES-dotnet.txt)."
    exit 1
  fi
  ANDROID_NDK_ROOT=$NDK PATH="$NDK/toolchains/llvm/prebuilt/$HOST/bin:$PATH" \
    cargo run -q --release --locked -p acnh-cli --bin acnh-universal -- dev shader-tool linux-bionic-arm64 "$TOOLS/shaders" > "$TOOLS/shaders.log" 2>&1 ||
    { tail -20 "$TOOLS/shaders.log"; echo "the shader tool did not build (log: $TOOLS/shaders.log)"; exit 1; }
fi
# zig's lib folder with its sizes.txt at its top, as the asset the app unpacks (PrepareService.java); zipped again
# when zig changes
if [ ! -f "$TOOLS/zig-lib.zip" ] || [ "$TOOLS/zig/sizes.txt" -nt "$TOOLS/zig-lib.zip" ]; then
  rm -f "$TOOLS/zig-lib.zip.tmp"
  (cd "$TOOLS/zig/lib" && zip -q -r -9 ../../zig-lib.zip.tmp .)
  (cd "$TOOLS/zig" && zip -q -9 ../zig-lib.zip.tmp sizes.txt)
  mv "$TOOLS/zig-lib.zip.tmp" "$TOOLS/zig-lib.zip"
fi
fi  # PHONE_PREPARE
GEN=${GEN_ARG:-$PWD/private/$GAME/gen}
if [ $GAMELIB = 0 ]; then
  BUILD=private/$GAME/build-android-app
  OUT=private/$GAME/apk-app
  GEN=$PWD/$BUILD/no-gen
elif [ ! -d "$GEN/main" ]; then
  echo "the game's recompiled code is not in $GEN (tools/setup_acnh.py --game <folder>, or Prepare); --no-game: the app only"
  exit 1
fi
mkdir -p "$(dirname "$OUT")"

# The Rust runtime library (save sync, issue #81: crates/runtime with save-relay's C interface), linked into
# lib<game>.so. Its Rust has no C of its own; the NDK's clang is the linker cargo is told about all the same.
echo "== the Rust runtime library (cargo, aarch64-linux-android)"
NDK_BIN=$NDK/toolchains/llvm/prebuilt/$HOST/bin
CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$NDK_BIN/aarch64-linux-android29-clang \
CC_aarch64_linux_android=$NDK_BIN/aarch64-linux-android29-clang AR_aarch64_linux_android=$NDK_BIN/llvm-ar \
  cargo build --locked -p acnh-runtime --release --target aarch64-linux-android -j "$JOBS"
CARGO_OUT=${CARGO_TARGET_DIR:-$PWD/target}
case "$CARGO_OUT" in /*) ;; *) CARGO_OUT=$PWD/$CARGO_OUT ;; esac
RUNTIME_LIB=$CARGO_OUT/aarch64-linux-android/release/libacnh_runtime.a
[ -f "$RUNTIME_LIB" ] || { echo "$RUNTIME_LIB was not built"; exit 1; }

if [ $LAUNCHER = 1 ]; then
echo "== the Slint launcher library (cargo, aarch64-linux-android, android-launcher)"
CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$NDK_BIN/aarch64-linux-android29-clang \
CC_aarch64_linux_android=$NDK_BIN/aarch64-linux-android29-clang AR_aarch64_linux_android=$NDK_BIN/llvm-ar \
  cargo build --locked -p acnh-app --release --target aarch64-linux-android --features android-launcher --lib -j "$JOBS"
LAUNCHER_LIB=$CARGO_OUT/aarch64-linux-android/release/libacnh_app.so
[ -f "$LAUNCHER_LIB" ] || { echo "$LAUNCHER_LIB was not built"; exit 1; }
fi
. tools/build_common.sh
RUNTIME_HEADER=$(newest_runtime_header "$CARGO_OUT/aarch64-linux-android/release/build")
[ -n "$RUNTIME_HEADER" ] || { echo "acnh_runtime.h was not generated"; exit 1; }

# libvpx for the movies (#253, #366): built once when missing; without it the movies would be black.
if [ ! -f "$VPX/lib/libvpx.a" ] || [ ! -f "$VPX/include/vpx/vpx_decoder.h" ] || [ ! -f "$VPX/PATENTS" ]; then
  echo "== libvpx for the movies (tools/build_libvpx.sh android, once)"
  ANDROID_SDK_ROOT=$SDK PATH=$PATH:$NDK/prebuilt/$HOST/bin tools/build_libvpx.sh android > "$OUT.libvpx.log" 2>&1 ||
    { tail -20 "$OUT.libvpx.log"; echo "error: libvpx could not be built (needs git, make, perl and the network, once): the movies would be black (log: $OUT.libvpx.log)" >&2; exit 1; }
fi

. tools/build_version.sh
. tools/versions.env # VK_HEADERS: one list of tool versions for CI, Prepare and the scripts (#328)
# The movies' VP9 decoder, linked in when it was built (CMakeLists.txt, NX_VPX_ANDROID): $VPX is NX_VPX_DIR's, set above.
[ -f "$VPX/lib/libvpx.a" ] ||
  echo "WARNING: no libvpx in $VPX: the game's movies will be BLACK in this app (tools/build_libvpx_android.sh builds it)"

echo "== configure ($BUILD) [version $VNAME ($VCODE)]"
cmake -S . -B "$BUILD" -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_TOOLCHAIN_FILE="$NDK/build/cmake/android.toolchain.cmake" -DANDROID_ABI=arm64-v8a -DANDROID_STL=c++_shared \
  -DANDROID_PLATFORM=android-29 -DNX_GAME=$GAME -DNX_GEN_DIR="$GEN" \
  -DNX_BUILD_VERSION="$VNAME" -DNX_VPX_ANDROID="$VPX" \
  -DNX_VULKAN_SDK="$PWD/private/third_party/Vulkan-Headers-$VK_HEADERS" \
  -DNX_RUNTIME_ARCHIVE="$RUNTIME_LIB" -DNX_RUNTIME_INCLUDE="$(dirname "$RUNTIME_HEADER")" > "$OUT.cmake.log" 2>&1 ||
  { tail -20 "$OUT.cmake.log"; exit 1; }
grep -q 'NX_NO_VPX' "$BUILD/build.ninja" &&
  { echo "error: the app is configured without libvpx (NX_NO_VPX; $VPX): the movies would be black" >&2; exit 1; }

TARGETS="$GAME nx_prepare_jni"
# (NX_ANDROID_GAME_IN_APP=ON in the build's cache, for comparisons: no separate game library)
[ $GAMELIB = 1 ] && ninja -C "$BUILD" -t targets all | grep -q "^lib${GAME}_game.so:" && TARGETS="$TARGETS ${GAME}_game"
echo "== build $TARGETS with $JOBS jobs (the first time compiles the whole game: ~$(( 300 / JOBS + 5 )) min)"
take_build_lock private/build.lock
trap 'release_build_lock private/build.lock' EXIT
ninja -C "$BUILD" -j "$JOBS" $TARGETS
release_build_lock private/build.lock; trap - EXIT

echo "== package"
STRIP=$NDK/toolchains/llvm/prebuilt/$HOST/bin/llvm-strip
rm -rf "$OUT"; mkdir -p "$OUT/lib/arm64-v8a"
"$STRIP" --strip-unneeded -o "$OUT/lib/arm64-v8a/lib$GAME.so" "$BUILD/lib$GAME.so"
"$STRIP" --strip-unneeded -o "$OUT/lib/arm64-v8a/lib${GAME}_prepare.so" "$BUILD/lib${GAME}_prepare.so"
[ $LAUNCHER = 1 ] && "$STRIP" --strip-unneeded -o "$OUT/lib/arm64-v8a/libacnh_app.so" "$LAUNCHER_LIB"
cp "$NDK/toolchains/llvm/prebuilt/$HOST/sysroot/usr/lib/aarch64-linux-android/libc++_shared.so" "$OUT/lib/arm64-v8a/"
# The preparation's tools, run from the app's native library folder (extractNativeLibs in the manifest)
if [ "${PHONE_PREPARE:-1}" = 1 ]; then
  cp "$TOOLS/zig/zig" "$OUT/lib/arm64-v8a/libzig.so"
  cp "$TOOLS/shaders/spirv_harness" "$OUT/lib/arm64-v8a/libspirv_harness.so"
fi
# The game's code, for the game folder on the phone: beside the APK, not in it.
[[ " $TARGETS " == *" ${GAME}_game "* ]] && "$STRIP" --strip-unneeded -o "$OUT/lib${GAME}_game.so" "$BUILD/lib${GAME}_game.so"
# Home.java: javac, then d8 to classes.dex.
mkdir -p "$OUT/classes"
javac -nowarn -Xlint:-options -source 8 -target 8 -bootclasspath "$PLATFORM" -classpath "$BT/core-lambda-stubs.jar" \
  -d "$OUT/classes" $(find android/java -name "*.java")
"$BT/d8" --release --min-api 29 --lib "$PLATFORM" --output "$OUT" $(find "$OUT/classes" -name "*.class")
# libadrenotools' hook libraries, and Turnip when it was built (tools/build_turnip.sh): the Adreno driver it loads.
cp $(find "$BUILD/_deps" -name "lib*hook*.so") "$OUT/lib/arm64-v8a/"
TURNIP=private/third_party/mesa/build-android/src/freedreno/vulkan/libvulkan_freedreno.so
[ -f "$TURNIP" ] && cp "$TURNIP" "$OUT/lib/arm64-v8a/" || echo "(no Turnip: tools/build_turnip.sh; the phone's driver is used)"
# The launcher icons are in git; the build does not draw them (that would need Python, M13).
"$BT/aapt2" compile --dir android/res -o "$OUT/res.zip"
# VNAME and VCODE come from tools/build_version.sh (sourced before configure so CMake's NX_VERSION_STRING matches).
echo "APK version $VNAME ($VCODE)"
"$BT/aapt2" link -o "$OUT/base.apk" --manifest android/AndroidManifest.xml -I "$PLATFORM" "$OUT/res.zip" \
  --version-name "$VNAME" --version-code "$VCODE" --replace-version
# The pt-BR translation and the SpeedFix files as assets, which the app copies into the game folder (mod_fetch.cpp).
rm -rf "${OUT:?}/assets"
tools/bundle_mods.sh "$OUT/assets"
# Mbed TLS is linked into the game library (Nextendo Online): Apache 2.0 asks for its licence text in the package.
mkdir -p "$OUT/assets/licenses" && cp "$BUILD/_deps/mbedtls-src/LICENSE" "$OUT/assets/licenses/LICENSE-mbedtls.txt"
# save-relay (MIT: its C interface and JNI glue in lib<game>.so, its Java wrapper ported in android/java/org/saverelay)
# and the Rust crates linked into lib<game>.so with the runtime library: the list (crate, version, licence) and each
# crate's own licence texts (acnh-universal dev rust-licenses: offline, no local paths; it fails rather than ship
# without them).
cp third_party/save-relay/LICENSE "$OUT/assets/licenses/LICENSE-save-relay.txt"
cargo run -q --release --locked -p acnh-cli --bin acnh-universal -- dev rust-licenses "$OUT/assets/licenses" || { echo "the Rust crates' licence notices were not made"; exit 1; }
# libvpx (BSD 3-clause) and its patent grant, when it is linked in
if [ -f "$VPX/lib/libvpx.a" ]; then
  cp "$VPX/LICENSE" "$OUT/assets/licenses/LICENSE-libvpx.txt"
  cp "$VPX/PATENTS" "$OUT/assets/licenses/PATENTS-libvpx.txt"
fi
# Capstone (BSD 3-clause, LLVM's licence for its tables) and tmouh's SpeedFix (CC BY-NC 4.0: its attribution) are built
# into libacnh_prepare.so (the recompiler): their notices
cp third_party/capstone/LICENSE.TXT "$OUT/assets/licenses/LICENSE-capstone.txt"
cp third_party/capstone/LICENSE_LLVM.TXT "$OUT/assets/licenses/LICENSE-capstone-llvm.txt"
cp prepare/recomp/acnh/SPEEDFIX.md "$OUT/assets/licenses/SPEEDFIX.txt"
# zig's licence (MIT; LLVM's and the libraries' own are in its lib folder) and that folder, unpacked on the phone
if [ "${PHONE_PREPARE:-1}" = 1 ]; then
  cp "$TOOLS/zig/LICENSE" "$OUT/assets/licenses/LICENSE-zig.txt"
  cp "$TOOLS/zig-lib.zip" "$OUT/assets/zig-lib.zip"
fi
# The fonts built into libacnh.so (the menus'): their licences ask for their text in the package
cp assets/fonts/*.txt "$OUT/assets/licenses/"
# This project's and SuperMarioWonderRecomp's; the shader tool's (and a part of libacnh.so); what is linked into
# libacnh.so (Dear ImGui, when it is, and zstd); libadrenotools' and its linkernsbypass'; the NDK's (libc++_shared.so)
cp LICENSE "$OUT/assets/licenses/LICENSE.txt"
cp third_party/licenses/*.txt "$OUT/assets/licenses/"
IMGUI=private/third_party/imgui
[ ! -f "$IMGUI/imgui.cpp" ] || cp "$IMGUI/LICENSE.txt" "$OUT/assets/licenses/LICENSE-imgui.txt"
cp "$BUILD/_deps/zstd-src/LICENSE" "$OUT/assets/licenses/LICENSE-zstd.txt"
cp "$BUILD/_deps/adrenotools-src/LICENSE" "$OUT/assets/licenses/LICENSE-adrenotools.txt"
cp "$BUILD/_deps/adrenotools-src/lib/linkernsbypass/LICENSE" "$OUT/assets/licenses/LICENSE-linkernsbypass.txt"
cp "$NDK/NOTICE.toolchain" "$OUT/assets/licenses/NOTICE-ndk-toolchain.txt"
# .NET's, from the runtime package the shader tool was built with (acnh-universal dev shader-tool leaves them beside it)
for f in LICENSE-dotnet.txt THIRD-PARTY-NOTICES-dotnet.txt; do
  [ -s "$TOOLS/shaders/$f" ] && cp "$TOOLS/shaders/$f" "$OUT/assets/licenses/" ||
    { echo "ERROR: no $f beside the shader tool in $TOOLS/shaders"; exit 1; }
done
# Turnip: Mesa's own licence documents, of the release the driver says it is (no list of what each of its files has)
if [ -f "$OUT/lib/arm64-v8a/libvulkan_freedreno.so" ]; then
  MESA_VER=$(sed -n 's/^TAG=mesa-//p' tools/build_turnip.sh)
  grep -aqF "Mesa $MESA_VER " "$TURNIP" && [ -f "third_party/licenses/mesa-$MESA_VER/license.rst" ] ||
    { echo "ERROR: no licence documents of this Turnip's Mesa: put docs/license.rst and licenses/ of the release it was"
      echo "built from in third_party/licenses/mesa-<version> (tools/build_turnip.sh: $MESA_VER)"; exit 1; }
  cp -r "third_party/licenses/mesa-$MESA_VER" "$OUT/assets/licenses/mesa"
fi
(cd "$OUT" && zip -q -r base.apk lib classes.dex && zip -q -r -0 base.apk assets)
"$BT/zipalign" -f -P 16 4 "$OUT/base.apk" "$OUT/aligned.apk"
ACNH_KEY_PASS=$KEY_PASS "$BT/apksigner" sign --ks "$KEY" --ks-key-alias "$KEY_ALIAS" --ks-pass env:ACNH_KEY_PASS \
  --out "$OUT/$GAME.apk" "$OUT/aligned.apk"
ls -la "$OUT/$GAME.apk"
[ -f "$VPX/lib/libvpx.a" ] || echo "WARNING: built without libvpx: the game's movies are BLACK (tools/build_libvpx_android.sh)"

if [ $INSTALL = 1 ]; then
  echo "== install"
  adb install -r "$OUT/$GAME.apk"
fi
