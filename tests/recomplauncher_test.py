#!/usr/bin/env python3
"""recomplauncher.json against the Rust + C++ v1.0 codebase: inputs, prepare CLI, player start, saves, and settings.

usage: recomplauncher_test.py [repository]"""
import json
import os
import re
import sys

ROOT = sys.argv[1] if len(sys.argv) > 1 else os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
failed = 0


def check(ok, what):
    global failed
    if not ok:
        failed += 1
        print("FAIL", what)


def text(path):
    with open(os.path.join(ROOT, path), encoding="utf-8") as f:
        return f.read()


m = json.loads(text("recomplauncher.json"))
check(m["format"] == 1 and "game" not in m, "format 1, the copy in inputs")

# The player's own extracted files only: folders, and no keys, packages or files fetched.
for i in m["inputs"]:
    check([f["type"] for f in i["formats"]] == ["folder"], f"input {i['id']}: a folder")
    check("shared" not in i and i.get("role") in ("game", "dlc"), f"input {i['id']}: no keys")
version_rs = text("crates/core/src/version.rs")
m_303 = re.search(r'Version::V3_0_3\s*=>\s*"([0-9A-F]{32})"', version_rs)
check(m_303 is not None and m["inputs"][0]["check"]["nup_build_id"] == m_303.group(1), "the copy's build id is 3.0.3's")

# RecompLauncher copies what is in "saves" and "config", preserving slot order for players 1..8.
saves = ["{data}/game/user/" + s for s in ("device_save", "device_save.size", "profiles", "save")]
saves.append("{data}/game/users.txt")
saves_rs = text("crates/runtime/src/saves/mod.rs")
first_hi = re.search(r"ACNH_FIRST_USER_HI:\s*u64\s*=\s*0x([0-9A-Fa-f_]+)", saves_rs)
count = int(re.search(r"kMaxUsers\s*=\s*(\d+)", text("runtime/src/users.h")).group(1))
scan_rs = text("crates/runtime/src/saves/scan.rs")
check(first_hi is not None and '"users.txt"' in scan_rs, "where the players are kept")
hi_val = int(first_hi.group(1).replace("_", ""), 16)
saves += [f"{{data}}/game/user/save_{hi_val:016x}{k:016x}" for k in range(2, count + 1)]
check(m["saves"] == saves, "saves")
check([c["file"] for c in m["config"]] == [[{"path": "{data}/game/config.ini"}]], "config: config.ini alone")
check(not any(m.get(k) for k in ("actions", "mods", "looks")), "nothing that clears or replaces files")

# Prepare invokes the Rust CLI `acnh-universal build`, and start invokes `acnh`.
for part, program in (("start", "acnh"), ("prepare", "acnh-universal")):
    check(
        m[part]["program"] == [program + ".exe", program, "ACNH-Universal.app/Contents/MacOS/" + program],
        part,
    )
player_env_rs = text("crates/core/src/player_env.rs")
check('"NX_DATA_ROOT"' in player_env_rs and '"NX_LOG"' in player_env_rs, "player_env sets NX_DATA_ROOT and NX_LOG")
check(
    m["start"] == {
        "program": m["start"]["program"],
        "env": {"NX_DATA_ROOT": "{data}/game", "NX_LOG": "{data}/game/nx_play.log"},
    },
    "start: the folder",
)
cli_build = text("crates/cli/src/build.rs")
for arg in ('"--game"', '"--out"'):
    check(arg in cli_build, f"acnh-universal build takes {arg}")
check(m["prepare"]["args"] == ["build", "--game", "{input:game}", "--out", "{data}/game"], "prepare args")
check(m["prepare"]["keeps_copy"] and m["folders"]["game"] == [{"path": "{data}/game"}], "prepared again from itself")
check(
    m["prepare"]["done"] == [
        "{data}/game/analysis/main.bin",
        "{data}/game/romfs.pak",
        "{data}/game/spirv.pak",
    ],
    "prepare: done",
)

# Each setting's key and values match runtime/src/ui/settings.cpp and crates/runtime/src/config.rs.
ui = text("runtime/src/ui/settings.cpp")
config_rs = text("crates/runtime/src/config.rs")
platform = text("runtime/src/platform.h")
desktop_res = re.findall(r'kDefaultResolution\s*=\s*"(\w+)"', platform)[-1]
desktop_fs = re.findall(r'kDefaultFullscreen\s*=\s*"(\w+)"', platform)[-1]
own = {
    "video.resolution": desktop_res,
    "video.fullscreen": desktop_fs,
    "video.frame_rate": "60",
    "video.show_fps": "0",
    "video.vsync": "1" if 'toggle("video.vsync", true' in ui else "0",
}
for s in m["settings"]:
    keys = {k for c in s["choices"] for k in c["set"]}
    check(len(keys) == 1, f"setting {s['id']}: one key")
    key = keys.pop()
    dotted = key.replace("/", ".")
    values = [c["set"][key] for c in s["choices"]]
    shown = s.get("defaults", {key: values[0]}).get(key)
    plain = re.search(rf'combo\("{re.escape(dotted)}", "([^"]*)"', ui)
    expected = own.get(dotted, plain.group(1) if plain else None)
    check(shown == expected and shown in values, f"setting {s['id']}: shows {shown}, the game's default is {expected}")
    if f'toggle("{dotted}"' in ui:
        check(sorted(values) == ["0", "1"], f"setting {s['id']}: on or off")
        continue
    if dotted == "video.fullscreen":
        check(sorted(values) == ["0", "1"] and f'"{dotted}"' in config_rs, "fullscreen")
        continue
    at = ui.find(f'combo("{dotted}"')
    if at < 0:
        at = ui.find(f'choice("{dotted}"')
    check(at >= 0, f"setting {s['id']}: {dotted} is a setting")
    near = ui[max(0, at - 1500) : at + 900]
    for v in values:
        check(f'"{v}"' in near, f"setting {s['id']}: {dotted} takes {v}")

print("recomplauncher.json:", "failed" if failed else "ok")
sys.exit(1 if failed else 0)
