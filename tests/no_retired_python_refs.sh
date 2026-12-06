#!/usr/bin/env bash
# Locked test for #648: the stale references to the retired Python scripts are gone from the four files the issue names.
# Provenance comments in Rust ports (a port of tools/nso2bin.py) are fine; this test only checks the listed files.
# #781: nothing under tests/ or tools/ may import the deleted Python recompiler (`from recomp import`, `import recomp`).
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

# recomp_imports <dir>...: print every line that imports the Python recompiler package `recomp`, at the start of a line
# (after spaces), in any text file under the folders. Exit 0 with hits, 1 without, 2 or more when grep fails.
recomp_imports() {
    grep -rnIE '^[[:space:]]*(from[[:space:]]+recomp([.][A-Za-z_0-9]+)*[[:space:]]+import|import[[:space:]]+recomp([.,[:space:]]|$))' "$@"
}

# The scan itself, on made-up files: each import form is found, and look-alikes are not.
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
for line in "from recomp import analysis, nso" "    from recomp.emit import i_br" "import recomp" "import recomp.analysis as a" \
    "import recomp, os"; do
    printf 'x = 1\n%s\n' "$line" > "$scratch/bad.py"
    rc=0
    recomp_imports "$scratch" > /dev/null || rc=$?
    [ "$rc" -eq 0 ] || die "the scan missed: $line (grep exit $rc)"
done
printf '%s\n' "from recompiler import x" "import recomp_tools" "# see from recomp import in #781" "use acnh_recomp::clobbers;" \
    > "$scratch/bad.py"
rc=0
recomp_imports "$scratch" > /dev/null || rc=$?
[ "$rc" -eq 1 ] || die "the scan matched a look-alike or failed (grep exit $rc)"

for dir in tests tools; do
    [ -d "$root/$dir" ] || die "$dir does not exist"
done
rc=0
hits=$(cd "$root" && recomp_imports tests tools) || rc=$?
[ "$rc" -le 1 ] || die "grep failed on tests/ and tools/ (exit $rc)"
if [ "$rc" -eq 0 ]; then
    printf '%s\n' "$hits" >&2
    die "tests/ or tools/ imports the deleted Python recompiler (#49, #781)"
fi

echo "no_retired_python_refs_test: ok"
