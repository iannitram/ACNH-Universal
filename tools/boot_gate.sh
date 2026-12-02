#!/usr/bin/env bash
# A local boot gate (#536): a prepared game must reach nnMain and present frames before main moves.
# The gate reads the game folder only; saves, settings and logs live in a fresh temporary data root.
set -euo pipefail

usage() {
    cat >&2 <<'EOF'
usage: tools/boot_gate.sh <install folder> [--player PATH] [--game PATH] [--frames N] [--timeout S]

  <install folder>  the contained install: <install>/acnh and <install>/game by default
  --player PATH     the player to run (default <install>/acnh)
  --game PATH       the prepared game folder (default <install>/game)
  --frames N        wait for a present #K with K >= N (default 120)
  --timeout S       give up after S seconds (default 90)
EOF
    exit 2
}

install=""
player=""
game=""
frames=120
timeout_s=90

while [ "$#" -gt 0 ]; do
    case "$1" in
        --player)
            [ "$#" -ge 2 ] || usage
            player=$2
            shift 2
            ;;
        --game)
            [ "$#" -ge 2 ] || usage
            game=$2
            shift 2
            ;;
        --frames)
            [ "$#" -ge 2 ] || usage
            frames=$2
            shift 2
            ;;
        --timeout)
            [ "$#" -ge 2 ] || usage
            timeout_s=$2
            shift 2
            ;;
        -h|--help)
            usage
            ;;
        --*)
            echo "boot_gate: unknown option: $1" >&2
            usage
            ;;
        *)
            if [ -n "$install" ]; then
                echo "boot_gate: unexpected argument: $1" >&2
                usage
            fi
            install=$1
            shift
            ;;
    esac
done

[ -n "$install" ] || { echo "boot_gate: missing <install folder>" >&2; usage; }
[[ "$frames" =~ ^[1-9][0-9]*$ ]] || { echo "boot_gate: --frames must be a positive integer: $frames" >&2; exit 2; }
[[ "$timeout_s" =~ ^[1-9][0-9]*$ ]] || { echo "boot_gate: --timeout must be a positive integer: $timeout_s" >&2; exit 2; }

[ -n "$player" ] || player="$install/acnh"
[ -n "$game" ] || game="$install/game"

if [ ! -f "$player" ] || [ ! -x "$player" ]; then
    echo "boot_gate: player not found or not executable: $player" >&2
    exit 2
fi
if [ ! -d "$game" ]; then
    echo "boot_gate: game folder not found: $game" >&2
    exit 2
fi
if [ ! -f "$game/analysis/main.bin" ]; then
    echo "boot_gate: game folder has no analysis/main.bin: $game" >&2
    exit 2
fi

build_id() {
    local id="" ini=""
    for ini in "$game/version.ini" "$game/game.ini"; do
        [ -f "$ini" ] || continue
        id=$(awk -F= '/^[[:space:]]*build_id[[:space:]]*=/{v=$2; gsub(/^[[:space:]]+|[[:space:]]+$/, "", v); print v; exit}' "$ini")
        [ -n "$id" ] && break
    done
    if [ -z "$id" ] && [ -f "$game/build-id" ]; then
        id=$(head -n 1 "$game/build-id" | tr -d '[:space:]')
    fi
    if [ -z "$id" ] && [ -f "$game/version" ]; then
        id=$(head -n 1 "$game/version" | tr -d '[:space:]')
    fi
    if [ -z "$id" ] && [ -f "$install/build-id" ]; then
        id=$(head -n 1 "$install/build-id" | tr -d '[:space:]')
    fi
    if [ -z "$id" ] && [ -f "$install/version" ]; then
        id=$(head -n 1 "$install/version" | tr -d '[:space:]')
    fi
    printf '%s\n' "$id"
}
gid=$(build_id)
if [ -n "$gid" ]; then
    echo "boot_gate: game build id: $gid"
fi

tmp=$(mktemp -d "${TMPDIR:-/tmp}/boot-gate.XXXXXX") || {
    echo "boot_gate: cannot make a temporary folder" >&2
    exit 1
}
data="$tmp/data"
log="$tmp/nx.log"
player_out="$tmp/player.out"
mkdir -p "$data"
: > "$log"
: > "$player_out"
pid=""

is_alive() {
    local p=$1 st=""
    kill -0 "$p" 2>/dev/null || return 1
    st=$(ps -o stat= -p "$p" 2>/dev/null || true)
    case "$st" in
        Z*) return 1 ;;
    esac
    return 0
}

stop_player() {
    local p=$1
    [ -n "$p" ] || return 0
    kill -TERM -- "-$p" 2>/dev/null || kill -TERM "$p" 2>/dev/null || true
    local i=0 st=""
    while [ "$i" -lt 50 ]; do
        if ! kill -0 "$p" 2>/dev/null; then
            break
        fi
        st=$(ps -o stat= -p "$p" 2>/dev/null || true)
        case "$st" in
            Z*) break ;;
        esac
        sleep 0.1
        i=$((i + 1))
    done
    if kill -0 "$p" 2>/dev/null; then
        st=$(ps -o stat= -p "$p" 2>/dev/null || true)
        case "$st" in
            Z*) ;;
            *) kill -KILL -- "-$p" 2>/dev/null || kill -KILL "$p" 2>/dev/null || true ;;
        esac
    fi
    wait "$p" 2>/dev/null || true
}

cleanup() {
    stop_player "$pid"
    pid=""
    rm -rf "$tmp"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP

highest_present() {
    local k=""
    k=$(sed -n 's/.*nvn: present #\([0-9][0-9]*\).*/\1/p' "$log" 2>/dev/null | sort -n | tail -n 1 || true)
    printf '%s\n' "${k:-0}"
}

stage() {
    local k
    k=$(highest_present)
    if [ "$k" -gt 0 ]; then
        echo "frames (highest present #$k, needed #$frames)"
    elif grep -q 'entering nnMain' "$log" 2>/dev/null; then
        echo "nnMain"
    elif grep -q 'entering nn::init::Start' "$log" 2>/dev/null; then
        echo "nn::init::Start"
    else
        echo "none"
    fi
}

fail_gate() {
    echo "boot_gate: FAIL: $1" >&2
    echo "boot_gate: last stage reached: $(stage)" >&2
    echo "boot_gate: last 40 log lines ($log):" >&2
    if [ -s "$log" ]; then
        tail -n 40 "$log" >&2
    else
        echo "  (the log is empty)" >&2
    fi
    echo "boot_gate: player output tail ($player_out):" >&2
    if [ -s "$player_out" ]; then
        tail -n 40 "$player_out" >&2
    else
        echo "  (the player wrote nothing)" >&2
    fi
}

env_args=(NX_GAME_ROOT="$game" NX_DATA_ROOT="$data" NX_HEADLESS=1 NX_MUTE=1 SDL_AUDIO_DRIVER=dummy NX_LOG="$log")
cmd=(env "${env_args[@]}" "$player")
use_xvfb=0
if [ -z "${DISPLAY:-}" ] && [ -z "${WAYLAND_DISPLAY:-}" ] && command -v xvfb-run >/dev/null 2>&1; then
    cmd=(xvfb-run -a "${cmd[@]}")
    use_xvfb=1
fi
if [ "$use_xvfb" -eq 1 ] && command -v setsid >/dev/null 2>&1; then
    setsid "${cmd[@]}" >"$player_out" 2>&1 &
else
    "${cmd[@]}" >"$player_out" 2>&1 &
fi
pid=$!

deadline=$((SECONDS + timeout_s))
last_k=0
while :; do
    last_k=$(highest_present)
    if grep -q 'entering nnMain' "$log" 2>/dev/null && [ "$last_k" -ge "$frames" ]; then
        stop_player "$pid"
        pid=""
        echo "boot_gate: ok (nnMain reached, present #$last_k)"
        exit 0
    fi
    if ! is_alive "$pid"; then
        code=0
        if wait "$pid"; then
            code=0
        else
            code=$?
        fi
        pid=""
        if [ "$code" -eq 0 ]; then
            # A clean exit right after the last frame: read the log once more before judging.
            last_k=$(highest_present)
            if grep -q 'entering nnMain' "$log" 2>/dev/null && [ "$last_k" -ge "$frames" ]; then
                echo "boot_gate: ok (nnMain reached, present #$last_k, player exited 0)"
                exit 0
            fi
            fail_gate "player exited 0 before the boot gate passed"
        elif [ "$code" -gt 128 ]; then
            sig=$((code - 128))
            name=$(kill -l "$sig" 2>/dev/null || echo "$sig")
            case "$name" in
                SIG*) ;;
                *) name="SIG$name" ;;
            esac
            fail_gate "player was stopped by $name (signal $sig) before the boot gate passed"
        else
            fail_gate "player exited with status $code before the boot gate passed"
        fi
        exit 1
    fi
    if [ "$SECONDS" -ge "$deadline" ]; then
        stop_player "$pid"
        pid=""
        fail_gate "timed out after ${timeout_s}s"
        exit 1
    fi
    sleep 0.1
done
