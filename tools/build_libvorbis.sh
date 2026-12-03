#!/usr/bin/env bash
# libogg (BSD-3-Clause) and libvorbis (BSD-3-Clause, Xiph.Org) built static and PIC as the Vorbis decoder for the
# Linux player, so the game's movies have their Vorbis audio when the system has no libvorbis/libogg (#532). Without
# it CMake gets NX_NO_VORBIS and the SDK's own Vorbis decoder is used (runtime/src/hle_movie.cpp).
#
#   tools/build_libvorbis.sh linux              -> private/third_party/libvorbis-linux/{include,lib/libogg.a,libvorbis.a}
#
# CMakeLists.txt links it through NX_VORBIS_LINUX. The tarballs are pinned in tools/downloads.sha256.
# Needs: curl, tar, make and a C compiler.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
. tools/versions.env
target=${1:-}
case "$target" in linux) ;; *) sed -n 8,10p "$0"; exit 2 ;; esac

# NX_VORBIS_DIR moves the sources, builds and results out of the checkout, as NX_VPX_DIR does for libvpx.
work=${NX_VORBIS_DIR:-$root/private/third_party}
out=$work/libvorbis-linux
jobs=$(nproc 2>/dev/null || echo 1)
if command -v clang >/dev/null 2>&1; then export CC=${CC:-clang} CXX=${CXX:-clang++}; fi
export CFLAGS="${CFLAGS:--O2 -fPIC}"

# Download `url` to `dest` unless it is there, checking the SHA-256 recorded in tools/downloads.sha256.
fetch() {
    url=$1
    dest=$2
    [ -f "$dest" ] && return
    want=$(awk -v u="$url" '$2 == u { print $1 }' tools/downloads.sha256)
    [ -n "$want" ] || { echo "no pinned SHA-256 for $url in tools/downloads.sha256"; exit 1; }
    mkdir -p "$(dirname "$dest")"
    curl -fsSL -o "$dest.download" "$url"
    got=$(sha256sum "$dest.download" | cut -d' ' -f1)
    if [ "$got" != "$want" ]; then
        rm -f "$dest.download"
        echo "SHA-256 mismatch for $url: expected $want, got $got"
        exit 1
    fi
    mv "$dest.download" "$dest"
}

source_tree() {
    name=$1
    version=$2
    project=$3
    tarball=$work/$name-$version.tar.gz
    src=$work/$name-$version
    fetch "https://downloads.xiph.org/releases/$project/$name-$version.tar.gz" "$tarball"
    rm -rf "$src"
    tar -xzf "$tarball" -C "$work"
    [ -f "$src/configure" ] || { echo "no configure in $src"; exit 1; }
}

rm -rf "$out"
mkdir -p "$out"

# libogg first: libvorbis links it.
source_tree libogg "$LIBOGG" ogg
ogg_src=$src
ogg_build=$work/libogg-build-linux
rm -rf "$ogg_build"
mkdir -p "$ogg_build"
(
    cd "$ogg_build"
    "$ogg_src/configure" --prefix="$out" --disable-shared --enable-static --with-pic --disable-oggtest
    make -j"$jobs"
    make install
)

source_tree libvorbis "$LIBVORBIS" vorbis
vorbis_src=$src
vorbis_build=$work/libvorbis-build-linux
rm -rf "$vorbis_build"
mkdir -p "$vorbis_build"
(
    cd "$vorbis_build"
    PKG_CONFIG_PATH="$out/lib/pkgconfig" "$vorbis_src/configure" --prefix="$out" --with-ogg="$out" \
        --disable-shared --enable-static --with-pic --disable-docs --disable-examples --disable-oggtest \
        --disable-vorbistest
    make -j"$jobs"
    make install
)

for file in "$out/lib/libogg.a" "$out/lib/libvorbis.a" "$out/include/ogg/ogg.h" "$out/include/vorbis/codec.h"; do
    [ -f "$file" ] || { echo "no $file"; exit 1; }
done
cp "$ogg_src/COPYING" "$out/COPYING.libogg"
cp "$vorbis_src/COPYING" "$out/COPYING.libvorbis"
echo "libogg $LIBOGG and libvorbis $LIBVORBIS for linux: $out/lib/libvorbis.a"
