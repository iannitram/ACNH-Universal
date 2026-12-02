#!/usr/bin/env bash
# The boot gate's self-test: fake players need no game and no player build (#536).
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd -P)
gate="$root/tools/boot_gate.sh"
work=$(mktemp -d "${TMPDIR:-/tmp}/boot-gate-test.XXXXXX")
trap 'rm -rf "$work"' EXIT
fail() { echo "FAIL: $*" >&2; exit 1; }
pass() { echo "ok: $*"; }

export BOOT_GATE_TEST_CAPTURE="$work/capture"
mkdir -p "$BOOT_GATE_TEST_CAPTURE"
game="$work/game"
mkdir -p "$game/analysis"
: > "$game/analysis/main.bin"
install="$work/install"
mkdir -p "$install"
players="$work/players"
mkdir -p "$players"

expect_gate() {
    local want=$1 out=$2
    shift 2
    local code=0
    if bash "$gate" "$@" >"$out" 2>&1; then
        code=0
    else
        code=$?
    fi
    if [ "$code" -ne "$want" ]; then
        cat "$out" >&2
        fail "gate exited $code, wanted $want"
    fi
}

case_all() {
    local player out code fake_pid data_root home_data

    player="$players/a"
    cat >"$player" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "$$" > "$BOOT_GATE_TEST_CAPTURE/a.pid"
printf '%s\n' "$NX_DATA_ROOT" > "$BOOT_GATE_TEST_CAPTURE/a.data_root"
printf '%s\n' "entering nn::init::Start at 0x0" >> "$NX_LOG"
printf '%s\n' "entering nnMain" >> "$NX_LOG"
for ((k = 1; k <= 128; k++)); do
    printf 'nvn: present #%s (texture 0)\n' "$k" >> "$NX_LOG"
done
exec sleep 30
SH
    chmod +x "$player"
    out="$work/a.out"
    expect_gate 0 "$out" "$install" --player "$player" --game "$game" --frames 120 --timeout 30
    grep -q 'boot_gate: ok (nnMain reached, present #' "$out" || {
        cat "$out" >&2
        fail "(a) no ok line"
    }
    fake_pid=$(cat "$BOOT_GATE_TEST_CAPTURE/a.pid")
    if kill -0 "$fake_pid" 2>/dev/null; then
        kill -KILL "$fake_pid" 2>/dev/null || true
        fail "(a) the fake player was not stopped"
    fi
    data_root=$(cat "$BOOT_GATE_TEST_CAPTURE/a.data_root")
    [ -n "$data_root" ] || fail "(a) the fake player saw an empty NX_DATA_ROOT"
    home_data="${XDG_DATA_HOME:-$HOME/.local/share}/acnh-universal"
    case "$data_root" in
        "$home_data"|"$home_data"/*) fail "(a) the gate used the user's data folder: $data_root" ;;
    esac
    [ ! -e "$data_root" ] || fail "(a) the temporary data root was not removed: $data_root"
    pass "(a) pass, fake stopped, temporary data root removed"

    player="$players/b"
    cat >"$player" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "entering nn::init::Start at 0x0" >> "$NX_LOG"
kill -SEGV $$
SH
    chmod +x "$player"
    out="$work/b.out"
    expect_gate 1 "$out" "$install" --player "$player" --game "$game" --frames 120 --timeout 30
    grep -q 'SIGSEGV' "$out" || { cat "$out" >&2; fail "(b) the failure does not name SIGSEGV"; }
    grep -q 'nn::init::Start' "$out" || { cat "$out" >&2; fail "(b) the failure does not name nn::init::Start"; }
    pass "(b) fails on SIGSEGV at nn::init::Start"

    player="$players/c"
    cat >"$player" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
exec sleep 30
SH
    chmod +x "$player"
    out="$work/c.out"
    expect_gate 1 "$out" "$install" --player "$player" --game "$game" --timeout 3
    grep -q 'timed out' "$out" || { cat "$out" >&2; fail "(c) the failure does not name the timeout"; }
    grep -q 'none' "$out" || { cat "$out" >&2; fail "(c) the failure does not name the none stage"; }
    pass "(c) times out at the none stage"

    player="$players/d"
    cat >"$player" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "entering nn::init::Start at 0x0" >> "$NX_LOG"
printf '%s\n' "entering nnMain" >> "$NX_LOG"
for ((k = 1; k <= 64; k++)); do
    printf 'nvn: present #%s (texture 0)\n' "$k" >> "$NX_LOG"
done
exit 0
SH
    chmod +x "$player"
    out="$work/d.out"
    expect_gate 1 "$out" "$install" --player "$player" --game "$game"
    grep -q 'frames' "$out" || { cat "$out" >&2; fail "(d) the failure does not name the frames stage"; }
    grep -q '#64' "$out" || { cat "$out" >&2; fail "(d) the failure does not show present #64"; }
    pass "(d) fails after too few frames"

    player="$players/f"
    cat >"$player" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "entering nnMain" >> "$NX_LOG"
printf 'nvn: present #%s (texture 0)\n' 128 >> "$NX_LOG"
exit 0
SH
    chmod +x "$player"
    out="$work/f.out"
    expect_gate 0 "$out" "$install" --player "$player" --game "$game"
    pass "(f) a clean exit right after the last frame passes"

    out="$work/e.out"
    expect_gate 2 "$out" "$work/no-game-install" --player "$players/d"
    grep -q 'game folder not found' "$out" || { cat "$out" >&2; fail "(e) the missing game folder was not named"; }
    pass "(e) refuses a missing game folder"
}

mode=all
if [ "$#" -gt 0 ]; then
    case "$1" in
        --e2e-only) mode=e2e ;;
        *) echo "usage: tests/boot_gate_test.sh [--e2e-only]" >&2; exit 2 ;;
    esac
fi

# In --e2e-only mode (CI) a missing player or fixture is a failure; the default mode may skip.
skip_e2e() {
    if [ "$mode" = e2e ]; then
        echo "FAIL: end to end: $1" >&2
        exit 1
    fi
    echo "skip: $1"
    return 0
}

run_e2e() {
    local smoke="$root/target/boot-smoke"
    if [ ! -f "$smoke/build.json" ]; then
        skip_e2e "tools/boot_smoke.sh has not built a player (no target/boot-smoke/build.json)"
        return 0
    fi
    if ! command -v python3 >/dev/null 2>&1; then
        skip_e2e "python3 is not available to find the boot-smoke player"
        return 0
    fi
    local player
    player=$(python3 - "$smoke/build.json" <<'PY'
import json
import pathlib
import sys

players = []
for line in pathlib.Path(sys.argv[1]).read_text().splitlines():
    try:
        message = json.loads(line)
    except ValueError:
        continue
    if message.get("reason") == "build-script-executed":
        candidate = pathlib.Path(message["out_dir"]) / "player/build/acnh"
        if candidate.is_file():
            players.append(candidate.resolve())
print(players[-1] if players else "")
PY
)
    if [ -z "$player" ] || [ ! -x "$player" ]; then
        skip_e2e "the boot-smoke player is not built"
        return 0
    fi
    local fixture
    fixture="$(dirname "$player")/boot-smoke"
    if [ ! -f "$fixture/analysis/main.bin" ]; then
        skip_e2e "the boot-smoke fake game fixture is missing"
        return 0
    fi
    echo "ok: end to end on the boot-smoke player (--frames 1)"
    bash "$gate" "$work" --player "$player" --game "$fixture" --frames 1 --timeout 90
}

if [ "$mode" = all ]; then
    case_all
fi
run_e2e
echo "boot_gate_test: ok"
