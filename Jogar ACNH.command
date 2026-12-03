#!/bin/bash
# Double-click in Finder (or run it) to play on a Mac: rebuilds what changed in the runtime (seconds; nothing when
# up to date), then starts the game with the settings of private/acnh/config.ini. A copy on the desktop works too:
# it finds the repository from the path below, written by tools/install_mac_shortcut.sh.
REPO="$(cd "$(dirname "$0")" && pwd)"
[ -f "$REPO/tools/acnh_mac.sh" ] || REPO="$(cat "$HOME/.acnhrecomp_repo" 2>/dev/null)"
cd "$REPO" || { echo "Project Dodo folder not found ($REPO)"; read -r -p "Press Enter to close"; exit 1; }
BUILD=private/acnh/build

# The pt-BR fan translation, when its zip is in Downloads and not installed yet: copied to private/translations, where
# the launcher's Prepare finds it. Settings > Brazilian Portuguese fan translation then turns it on, and the next
# Prepare installs it (archives as the game reads them, long dialogue lines re-wrapped). It stays on this computer:
# private/ is never published. This runs before the launcher opens, so the first Prepare already sees the zip.
if [ ! -d private/acnh/mods/ptbr/romfs ]; then
  ptbr=$(ls -t "$HOME"/Downloads/acnh_ptbr*.zip 2>/dev/null | head -1)
  if [ -n "$ptbr" ] && [ ! -f "private/translations/$(basename "$ptbr")" ] && mkdir -p private/translations &&
     cp "$ptbr" private/translations/; then
    echo "pt-BR translation copied to private/translations ($ptbr): turn on Settings > Brazilian Portuguese fan translation"
  fi
fi

# Not set up yet: the launcher (the Mac app's own, acnh-app beside acnh-universal; built here the first time, a few
# minutes) asks for the game folder, prepares the game from it and starts it.
if [ ! -x "$BUILD/acnh" ]; then
  if [ ! -x target/release/acnh-app ] || [ ! -x target/release/acnh-universal ]; then
    if ! command -v cargo >/dev/null; then
      echo "To open the launcher this needs Rust: install it from https://rustup.rs, then double-click this again"
      read -r -p "Press Enter to close"
      exit 1
    fi
    echo "Preparing the launcher (once, a few minutes)..."
    mkdir -p private
    cargo build --locked --release -p acnh-app -p acnh-cli > private/launcher-build.log 2>&1 ||
      { tail -20 private/launcher-build.log
        read -r -p "The launcher did not build (full output: private/launcher-build.log). Press Enter to close"
        exit 1; }
  fi
  exec target/release/acnh-app
fi

if command -v ninja >/dev/null && [ -f "$BUILD/build.ninja" ]; then
  # Another build in progress (tools and agents share private/build.lock): wait for it.
  # A lock older than 2 hours is a leftover of a build that was killed.
  [ -n "$(find private/build.lock -maxdepth 0 -mmin +120 2>/dev/null)" ] && rmdir private/build.lock 2>/dev/null
  until mkdir private/build.lock 2>/dev/null; do echo "Waiting for another build to finish..."; sleep 5; done
  trap 'rmdir private/build.lock 2>/dev/null' EXIT
  echo "Updating the build..."
  if ! ninja -C "$BUILD" acnh > private/acnh/logs/play_build.log 2>&1; then
    tail -20 private/acnh/logs/play_build.log
    echo
    echo "The build failed (full output: private/acnh/logs/play_build.log)."
    read -r -p "Press Enter to close"
    exit 1
  fi
  rmdir private/build.lock 2>/dev/null
  trap - EXIT
fi

echo "Starting Animal Crossing: New Horizons..."
tools/acnh_mac.sh
status=$?
if [ $status -ne 0 ]; then
  echo
  echo "The game closed with an error ($status). Settings > About > Create problem report, or run:"
  echo "  NX_REPORT=1 $BUILD/acnh"
  read -r -p "Press Enter to close"
fi
