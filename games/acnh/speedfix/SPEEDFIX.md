# speedfix-3.0.2.pchtxt, speedfix-3.0.3.pchtxt

tmouh's "ACNH 60 FPS + SpeedFix" for main (https://github.com/tmouh/acnh-60fps, commit
e5e03e64739334c9fbd36f19658b98e805f8ba8d, `ryujinx/mods/contents/01006F8002326000/ACNH 60 FPS + SpeedFix/exefs/`
speedfix_main_302.pchtxt and speedfix_main.pchtxt), unchanged apart from the licence header added at the top.
Licensed CC BY-NC 4.0
(https://creativecommons.org/licenses/by-nc/4.0/) by tmouh. The recompiler builds it as a second body of every
function it changes (`--variant`), which ACNH Universal runs when its frame rate is set to 60.

Which build reads these copies: the recompiler's parser test
`shipped_speedfix_headers_do_not_change_the_patch` (`crates/recomp/tests/driver.rs`), and `tools/build_android.sh`
copies this attribution file into the APK's `assets/licenses/SPEEDFIX.txt` (upstream's legacy C++ `prepare/` pipeline
was retired in #853). The Rust Prepare that the launcher and the hubs run (`find_speedfix_patch` in
`crates/core/src/prepare/game.rs`) does not read the `.pchtxt` copies here: it takes `speedfix_main.pchtxt` (3.0.3) or
`speedfix_main_302.pchtxt` (3.0.2) from the game folder, `<game>/exefs/` or the source tree's `private/mods_cache/`, in
that order, then the output folder's earlier copy. Nothing writes the file there: put it in the game folder of each
machine that prepares (owner ruling on #669). Without it, Prepare warns and builds without the SpeedFix, and the game
runs at 30. A change to the copies here reaches no shipped build.
