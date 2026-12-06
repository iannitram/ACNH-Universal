#!/usr/bin/env bash
# Boolean NX_* switches read through one parser (#752): nx::env_flag (runtime/include/nx/env_flag.h) in C++,
# acnh_envflag in Rust. Fails when a line reads one the old ways, where "set to anything" or "starts with 1" decided
# (NX_HEADLESS=0 ran headless). Variables that carry a value (a path, a number, a name) are not switches and are listed.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
root="$here/.."

# Value variables whose presence is checked on purpose.
values='NX_AB|NX_FRAME_SIG|NX_TRACE_CUBES|NX_HDR|NX_SKIP_CLEAR_AT|NX_CLEAR_ONCE_AT|NX_LANGUAGE|NX_MODS|NX_INPUT_RECORD|NX_DISPLAY_HZ|NX_DATA_ROOT|NX_FULLSCREEN'

cpp=$(grep -rnE --include='*.cpp' --include='*.h' --include='*.mm' \
    -e 'getenv\("NX_[A-Z0-9_]+"\) *[!=]= *nullptr' \
    -e '!(std::)?getenv\("NX_' \
    -e 'getenv\("NX_[A-Z0-9_]+"\) *&& *(std::)?getenv\("NX_[A-Z0-9_]+"\)\[0\] *[!=]= *.[01].' \
    "$root/runtime" "$root/games" "$root/prepare" | grep -vE "\"($values)\"" || true)
rust=$(grep -rnE --include='*.rs' \
    -e 'var_os\("NX_[A-Z0-9_]+"\)\.is_(some|none)\(\)' \
    -e 'var\("NX_[A-Z0-9_]+"\)\.(is_ok|is_err)\(\)' \
    -e 'var\("NX_[A-Z0-9_]+"\).*(starts_with\(.[01].\)|[!=]= (Ok|Some)\("[01]"\))' \
    "$root/crates" | grep -vE '/tests/|assert' | grep -vE "\"($values)\"" || true)
if [ -n "$cpp$rust" ]; then
    printf 'Boolean NX_* switches read without the shared parser (nx::env_flag / acnh_envflag):\n%s\n%s\n' "$cpp" "$rust" >&2
    exit 1
fi
printf 'env_flag_check: boolean NX_* switches share one parser\n'
