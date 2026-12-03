#!/usr/bin/env bash
# Locked test for #648: the stale references to the retired Python scripts are gone from the four files the issue names.
# Provenance comments in Rust ports (a port of tools/nso2bin.py) are fine; this test only checks the listed files.
# A grep error (exit 2 or more) is a failure, not "no match", and a missing file fails too.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd -P)
die() { echo "FAIL: $*" >&2; exit 1; }

# need <file>: the file must exist.
need() { [ -f "$root/$1" ] || die "$1 does not exist"; }

# forbid <file> <text>...: none of the texts may appear in the file; each hit is printed with its line number.
forbid() {
    local file=$1 text rc hits
    need "$file"
    shift
    for text in "$@"; do
        rc=0
        hits=$(grep -n -F -- "$text" "$root/$file") || rc=$?
        [ "$rc" -le 1 ] || die "grep failed on $file (exit $rc)"
        if [ "$rc" -eq 0 ]; then
            printf '%s\n' "$hits" >&2
            die "$file still contains: $text"
        fi
    done
}

forbid crates/runtime/src/loader/modules.rs "nso2bin.py"
forbid prepare/io/io.cmake "find_package(Python3" "nso2bin.py" "pack_romfs.py" "pack_spirv.py"
forbid prepare/io/prepare_io_test.cpp "nso2bin.py" "pack_romfs.py" "pack_spirv.py" "Python"
forbid prepare/prepare.cmake "recomp/*.py"

echo "no_retired_python_refs_test: ok"
