#!/usr/bin/env bash
# Android private-storage checks (#192):
# 1. android/AndroidManifest.xml sets android:allowBackup="false" and android:dataExtractionRules.
# 2. android/res/xml/data_extraction_rules.xml excludes game/ from both cloud-backup and device-transfer.
# 3. Home is the only MAIN/LAUNCHER activity and holds the app shortcuts (#363); no LauncherActivity (Slint) is declared
#    and its Java class is gone (#784).
# 4. Home takes nothing from outside beyond the icon (#364): NativeActivity is not exported, only SignInReturn holds the
#    acnhrecomp filter, and no install_from extra is read or written. The on-phone Prepare is gone (#721).
# 5. runtime/src/platform_android_wrapper.cpp (and the Rust platform module) does not reference data_root.txt or /storage/emulated/0/.
# 6. Every native method Home declares has its JNI export in platform_android_wrapper.cpp (a missing one is an
#    UnsatisfiedLinkError only on a device: nativeEndGameForHome for "Change game folder", #838).
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
root="$here/.."

manifest="$root/android/AndroidManifest.xml"
rules="$root/android/res/xml/data_extraction_rules.xml"
plat="$root/runtime/src/platform_android_wrapper.cpp"
plat_rs="$root/crates/runtime/src/platform"  # a folder since f4f7bc86 split platform.rs

python3 - "$manifest" "$rules" <<'PY'
import sys
import xml.etree.ElementTree as ET

manifest_path, rules_path = sys.argv[1], sys.argv[2]
ns = {"android": "http://schemas.android.com/apk/res/android"}

m_tree = ET.parse(manifest_path)
app = m_tree.getroot().find("application")
if app is None:
    sys.exit("AndroidManifest.xml: missing <application>")

allow_backup = app.get(f"{{{ns['android']}}}allowBackup")
if allow_backup != "false":
    sys.exit(f"AndroidManifest.xml: android:allowBackup must be 'false', got {allow_backup!r}")

extraction_rules = app.get(f"{{{ns['android']}}}dataExtractionRules")
if not extraction_rules:
    sys.exit("AndroidManifest.xml: missing android:dataExtractionRules")

r_tree = ET.parse(rules_path)
r_root = r_tree.getroot()
for section in ("cloud-backup", "device-transfer"):
    el = r_root.find(section)
    if el is None:
        sys.exit(f"data_extraction_rules.xml: missing <{section}>")
    excludes = [
        (c.get("domain"), c.get("path"))
        for c in el.findall("exclude")
    ]
    if not any(d == "file" and p in ("game", "game/", ".") for d, p in excludes):
        sys.exit(f"data_extraction_rules.xml: <{section}> does not exclude game/")
    if not any(d == "file" and p in ("game", "game/") for d, p in excludes):
        sys.exit(f"data_extraction_rules.xml: <{section}> must explicitly exclude domain='file' path='game'")
PY

python3 - "$manifest" "$root/android/res/xml/shortcuts.xml" <<'PY'
import sys
import xml.etree.ElementTree as ET

A = "{http://schemas.android.com/apk/res/android}"
app = ET.parse(sys.argv[1]).getroot().find("application")
launchers = []
shortcut_owners = []
for act in app.findall("activity"):
    name = act.get(A + "name")
    for f in act.findall("intent-filter"):
        actions = {a.get(A + "name") for a in f.findall("action")}
        cats = {c.get(A + "name") for c in f.findall("category")}
        if "android.intent.action.MAIN" in actions and "android.intent.category.LAUNCHER" in cats:
            launchers.append(name)
    if any(m.get(A + "name") == "android.app.shortcuts" for m in act.findall("meta-data")):
        shortcut_owners.append(name)
    if name.endswith(".LauncherActivity"):
        sys.exit("AndroidManifest.xml: LauncherActivity (the Slint launcher) must not be declared: nothing opens it (#784)")
home = "io.github.acnhrecomp.Home"
if launchers != [home]:
    sys.exit(f"AndroidManifest.xml: Home must be the only MAIN/LAUNCHER activity, got {launchers!r} (#363)")
if shortcut_owners != [home]:
    sys.exit(f"AndroidManifest.xml: android.app.shortcuts must be on Home only, got {shortcut_owners!r} (#363)")
targets = {i.get(A + "targetClass") for i in ET.parse(sys.argv[2]).getroot().iter("intent")}
if targets != {home}:
    sys.exit(f"shortcuts.xml: every shortcut must target Home, got {targets!r}")
PY

python3 - "$manifest" "$root/android/java/io/github/acnhrecomp" <<'PY'
import os
import re
import sys
import xml.etree.ElementTree as ET

A = "{http://schemas.android.com/apk/res/android}"
app = ET.parse(sys.argv[1]).getroot().find("application")
java = sys.argv[2]
acts = {a.get(A + "name"): a for a in app.findall("activity")}
native = acts.get("android.app.NativeActivity")
if native is None or native.get(A + "exported") != "false":
    sys.exit('AndroidManifest.xml: android.app.NativeActivity must have android:exported="false" (#364)')
holders = []
for name, act in acts.items():
    for f in act.findall("intent-filter"):
        for d in f.findall("data"):
            if d.get(A + "scheme") == "acnhrecomp":
                holders.append(name)
fwd = "io.github.acnhrecomp.SignInReturn"
if holders != [fwd]:
    sys.exit(f"AndroidManifest.xml: only SignInReturn may hold the acnhrecomp filter, got {holders!r} (#364)")
if acts[fwd].get(A + "exported") != "true":
    sys.exit("AndroidManifest.xml: SignInReturn must be exported: the browser's return links to it")


def src(n):
    with open(os.path.join(java, n + ".java")) as f:
        return f.read()


sir = src("SignInReturn")
if "getData()" not in sir or re.search(r"getExtras|get[A-Za-z]*Extra\(|putExtras|new Intent\(getIntent", sir):
    sys.exit("SignInReturn.java: must forward the Uri only, no extras (#364)")
home = src("Home")
if '"install_from"' in home:
    sys.exit("install_from must not travel in an intent extra: Home is exported (#364)")
PY

# The Slint launcher left the Android app in #784: Home is the icon (#363) and nothing could start LauncherActivity.
if [ -e "$root/android/java/io/github/acnhrecomp/LauncherActivity.java" ]; then
    printf 'android_app_check: LauncherActivity.java must be gone with the Android Slint launcher (#784)\n' >&2
    exit 1
fi

# The on-phone Prepare left the app in #721: no Prepare screen, service or native library remains.
for gone in Prepare.java PrepareService.java PrepareNative.java; do
    if [ -e "$root/android/java/io/github/acnhrecomp/$gone" ]; then
        printf 'android_app_check: %s must be gone with the on-phone Prepare (#721)\n' "$gone" >&2
        exit 1
    fi
done
set +e
left=$(grep -rnE 'PrepareService|PrepareNative|acnh_prepare' "$root/android")
rc=$?
set -e
if [ "$rc" -gt 1 ]; then
    printf 'android_app_check: grep failed (%s) looking for the on-phone Prepare\n' "$rc" >&2
    exit 1
fi
if [ "$rc" -eq 0 ]; then
    printf 'android_app_check: the on-phone Prepare still appears in android/ (#721):\n%s\n' "$left" >&2
    exit 1
fi

for path in "$plat" "$plat_rs"; do
    [ -e "$path" ] || { printf 'android_app_check: %s is missing; point check 5 at where it moved\n' "$path" >&2; exit 1; }
done
# grep exits 2 on a read error, which `if` would take as "no match": keep 0 (match) and 1 (none) apart from it.
set +e
bad=$(grep -rnE 'data_root\.txt|/storage/emulated/0/' "$plat" "$plat_rs")
rc=$?
set -e
if [ "$rc" -gt 1 ]; then
    printf 'android_app_check: grep failed (%s) on the platform files\n' "$rc" >&2
    exit 1
fi
if [ "$rc" -eq 0 ]; then
    printf 'platform Android files still reference outside storage:\n%s\n' "$bad" >&2
    exit 1
fi

python3 - "$root/android/java/io/github/acnhrecomp/Home.java" "$plat" <<'PY'
import re
import sys

with open(sys.argv[1], encoding="utf-8") as f:
    home = f.read()
with open(sys.argv[2], encoding="utf-8") as f:
    plat = f.read()
natives = re.findall(r"\bnative\s+\w+\s+(\w+)\s*\(", home)
if "nativeEndGameForHome" not in natives:
    sys.exit("Home.java: nativeEndGameForHome (Change game folder ends the running game, #838) is not declared")
for name in natives:
    if not re.search(r"\bJava_io_github_acnhrecomp_Home_" + name + r"\s*\(", plat):
        sys.exit(f"platform_android_wrapper.cpp: no JNI export for Home.{name}")
PY

printf 'android_app_check: private storage manifest, Home as launcher, no LauncherActivity, no outside install_from or sign-in filter on Home, no on-phone Prepare, rules, platform_android_wrapper.cpp, and the JNI exports of Home OK\n'
