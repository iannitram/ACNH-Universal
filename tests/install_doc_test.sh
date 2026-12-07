#!/usr/bin/env bash
# The install guide (#789) must not drift from the code or point at tools this repository does not have:
# - every repository path docs/INSTALL.md names in backticks exists;
# - it names none of upstream's removed tools or releases;
# - each fact it states that the code decides is still what the code says (one line per fact below);
# - docs/ANDROID.md points to it at the top, and the code map's Docs table lists it.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd -P)
doc="$root/docs/INSTALL.md"
die() { echo "FAIL: $*" >&2; exit 1; }
[ -f "$doc" ] || die "docs/INSTALL.md does not exist"

# has <file> <text>: the file holds the text (fixed string). A grep error is a failure, not "no match".
has() {
    local rc=0
    grep -q -F -- "$2" "$root/$1" || rc=$?
    [ "$rc" -le 1 ] || die "grep failed on $1 (exit $rc)"
    [ "$rc" -eq 0 ]
}

# 1. Repository paths in backticks exist. Placeholders (<...>), home and data folders are not repository paths.
# shellcheck disable=SC2016 # the backticks are literal Markdown, not a command
paths=$(grep -o '`[^`]*`' "$doc" | tr -d '`' | grep -E '^(docs|tools|tests|crates|app|android|runtime)/' | sort -u)
[ -n "$paths" ] || die "found no repository paths in docs/INSTALL.md (the pattern broke)"
while IFS= read -r path; do
    case "$path" in *'<'*) continue ;; esac
    [ -e "$root/$path" ] || die "docs/INSTALL.md names $path, which does not exist"
done <<EOF
$paths
EOF

# 2. None of upstream's removed tools, or its releases, as a step to follow.
for gone in setup_acnh tools/launcher.sh acnhrecomp_launcher android_install.sh push_android.sh \
    "Nycolazs/ACNHRecomp/releases" "ACNHRecomp-<version>-android.apk"; do
    if has docs/INSTALL.md "$gone"; then die "docs/INSTALL.md names $gone"; fi
done

# 3. Facts the code decides: <text in the guide> | <file> | <text in that file>. The guide is read as one line with
# runs of spaces made one, so a phrase that wraps still matches.
flat=$(tr '
' ' ' < "$doc" | tr -s ' ')
says() { case "$flat" in *"$1"*) return 0 ;; *) return 1 ;; esac; }
while IFS='|' read -r said file code; do
    [ -n "$said" ] || continue
    says "$said" || die "docs/INSTALL.md no longer says: $said"
    has "$file" "$code" || die "$file no longer holds '$code', which docs/INSTALL.md relies on ($said)"
done <<'EOF'
_transfers/ACNH-Universal/mac/|crates/core/src/prepare/deliver.rs|pub const DELIVERY_ROOT: [&str; 2] = ["_transfers", "ACNH-Universal"];
Apps/save-relay/acnh-universal-game/android/|crates/core/src/prepare/deliver.rs|pub const ANDROID_GAME_FOLDER: [&str; 2] = ["acnh-universal-game", "android"];
Apps/save-relay/acnh-universal-game/android/|crates/core/src/prepare/deliver.rs|_ => dropbox_folder(config, home).join("Apps").join("save-relay"),
`acnh.apk`|crates/core/src/prepare/deliver.rs|std::fs::copy(apk, staging.join("acnh.apk"))?;
~/Applications/ACNH-Universal/|crates/core/src/pack_folder.rs|_ => home.join("Applications"),
%LOCALAPPDATA%\Programs\ACNH-Universal\|crates/core/src/pack_folder.rs|_ if os == Os::Windows => data.join("Programs"),
install/root/|crates/core/src/platform.rs|self.install().join("root")
install/logs/|crates/core/src/platform.rs|self.install().join("logs")
~/Library/Application Support/ACNH-Universal/|crates/core/src/platform.rs|ACNH-Universal
nx.log` in `~/.local/share/acnh-universal/install/|crates/runtime/src/loader/mod.rs|format!("{root}/../nx.log")
`nx.log` in `<files>/root/`|crates/runtime/src/loader/mod.rs|format!("{root}/nx.log")
five newest runs|crates/runtime/src/loader/mod.rs|const MAX_KEPT_RUN_LOGS: usize = 5;
keeps the 10 newest|crates/core/src/backup.rs|the 10 newest kept
prepare/logs/|crates/core/src/prepare/build.rs|let logs = req.out.join("logs");
**Choose a local game folder**|app/src/vm/first_run.rs|"Choose a local game folder".into(),
**Pull from a hub on this network**|app/src/vm/first_run.rs|"Pull from a hub on this network".into(),
**Sign in with Dropbox**|app/src/vm/first_run.rs|"Sign in with Dropbox".into(),
**Use this folder**|app/src/vm/first_run.rs|"Use this folder".into()
**Add to Steam**|app/src/vm/first_run.rs|"Add to Steam".into(),
**Enter address**|app/src/vm/first_run.rs|"Enter address".into()
**Turn hub on**|app/ui/fleet.slint|"Turn hub on"
Player received.|app/src/vm/first_run.rs|"Player received. Prepare the game on this device to finish setup."
Pairing stays open 5 minutes|crates/core/src/hub/pair.rs|pub const CODE_LIFETIME: Duration = Duration::from_secs(5 * 60);
allows 3 refused tries|crates/core/src/hub/pair.rs|pub const MAX_FAILED_ATTEMPTS: u32 = 3;
waits 2 minutes for both|crates/core/src/hub/pair.rs|pub const PAIR_WAIT: Duration = Duration::from_secs(2 * 60);
**Codes match**|app/src/vm/first_run.rs|vec!["Codes match".into(), "Back".into()]
(#666)|crates/core/src/hub/prepared.rs|prepared path is a symlink
**Strix Halo tablet**: full screen, 2560x1600, 60 FPS|crates/core/src/profile.rs|("video.window", "2560x1600"),
**AMD handheld**: full screen, 1280x800, 30 FPS|crates/core/src/profile.rs|("video.window", "1280x800"),
"Animal Crossing: New Horizons"|app/src/vm/settings/links.rs|pub const STEAM_NAME: &str = "Animal Crossing: New Horizons";
menu, *Exit*)|crates/core/src/steam.rs|quit Steam (Steam menu, Exit)
**Set up save sync**|app/src/vm/settings.rs|"Set up save sync"
**Turn off save sync** (press|app/src/vm/settings.rs|"Press again to turn off save sync"
**Nextcloud**|app/src/vm/relay_setup.rs|Service::Nextcloud => "Nextcloud",
**Google Drive**|app/src/vm/relay_setup.rs|Service::GoogleDrive => "Google Drive",
**Download the game from Dropbox**|android/java/io/github/acnhrecomp/Home.java|t("Download the game from Dropbox",
**Pull the game from a paired hub**|android/java/io/github/acnhrecomp/Home.java|t("Pull the game from a paired hub",
**Choose the game folder**|android/java/io/github/acnhrecomp/Home.java|t("Choose the game folder",
**Play the downloaded game**|android/java/io/github/acnhrecomp/Home.java|t("Play the downloaded game",
**Set up save sync (Dropbox)**|android/java/io/github/acnhrecomp/Home.java|t("Set up save sync (Dropbox)",
**Enter address manually...**|android/java/io/github/acnhrecomp/HubPull.java|t("Enter address manually...",
**Change game folder**|android/res/values/strings.xml|<string name="change_folder">Change game folder</string>
`libacnh_game.so`, `romfs.pak` and `spirv.pak` at the top|crates/core/src/hub/prepared.rs|root_files: &["libacnh_game.so", "romfs.pak", "spirv.pak"],
the delivery folder is not set|crates/core/src/prepare/runner.rs|the delivery folder is not set
EOF

# 4. The ways in: docs/ANDROID.md's note at the top, and the code map's Docs table.
head -n 8 "$root/docs/ANDROID.md" | grep -q -F "INSTALL.md" || die "docs/ANDROID.md does not point to INSTALL.md at the top"
# shellcheck disable=SC2016 # literal Markdown
grep -q -F '| `docs/INSTALL.md` |' "$root/docs/code-map.md" || die "the code map's Docs table does not list docs/INSTALL.md"

echo "install_doc_test: ok"
