// Button icons for the player's controller (settings: controls.glyphs = auto, switch, xbox or playstation).
//
// ACNH draws every button prompt (dialogs, menus, the key guide) as private-use characters of ParkExt.bfttf, its
// own extension font in Font/ScalableFont.sarc.zs, which every combined font in Font/Fcpx.sarc.zs lists first; the
// shared system fonts (services/fonts_vi.rs) play no part in them. glyphs/ writes a copy of that archive
// with the icons redrawn for each style and face-button layout (input.layout, which moves the game's A to the
// bottom button), under <game root>/fonts/glyphs_<style>/<layout>/romfs/. This picks the copy to serve.
//
// The game opens the archive once, while booting, so a change of style or layout shows at the next start; "auto"
// asks which kind of controller is connected at that moment (none: the original icons). A pad that connects later:
// glyph_pick_changed() says so (ui.cpp tells the player), and every later open of the archive gets the new pick.
//
// Entry point, for resolve() in files/mod.rs on the RomFS mount (path relative to the RomFS, '/' separated):
//   std::string glyph_override(const std::string& romfs_path);  // host path to serve instead, or "" for the RomFS
#include <filesystem>
#include <mutex>
#include <string>

#include <nx/runtime.h>

#include "config.h"
#include "glyph_layout.h"
#include "platform.h"

namespace fs = std::filesystem;

namespace nx {

namespace {
std::mutex g_pick_lock;
GlyphPick g_served;       // the pick the game was last given (style "" until it opens the archive)
bool g_notified = false;  // the current mismatch was already announced
}  // namespace

// True once each time the pad in hand wants a different icon pick than the one the game was given: the caller tells
// the player (glyph_notice_due: an unplugged pad says nothing, a pad matching the served pick again re-arms it). The
// game opens the archive while booting, so a pad that connects later, or changes kind, shows its icons from the
// game's next open of it (glyph_override picks again each time).
bool glyph_pick_changed() {
    const std::string kind = plat::controller_kind();
    const GlyphPick now = glyph_pick(config_get("controls.glyphs", "auto"), config_get("input.layout", "auto"), kind);
    std::lock_guard lk(g_pick_lock);
    if (!glyph_notice_due(g_served, now, kind, g_notified)) return false;
    log("glyphs: the controller wants %s/%s button icons; the game has %s/%s until it opens the font archive again",
        now.style.c_str(), now.layout.c_str(), g_served.style.c_str(), g_served.layout.c_str());
    return true;
}

std::string glyph_override(const std::string& romfs_path) {
    if (romfs_path != "Font/ScalableFont.sarc.zs") return {};
    const std::string kind = plat::controller_kind();
    // Pads SDL cannot name mostly follow the Xbox layout and labels (XInput); no pad: the keyboard, original icons.
    const GlyphPick pick = glyph_pick(config_get("controls.glyphs", "auto"), config_get("input.layout", "auto"), kind);
    const std::string &style = pick.style, &layout = pick.layout;

    static std::mutex lock;
    static std::string logged;  // log each choice once: the game may open the archive more than once
    std::lock_guard lk(lock);
    {
        std::lock_guard pk(g_pick_lock);
        g_served = pick;
        g_notified = false;
    }
    std::string choice = style + "/" + layout, path;
    if (style != "switch" || layout != "console") {  // switch on the Switch layout is the RomFS's own archive
        fs::path p = fs::u8path(plat::game_root()) / "fonts" / ("glyphs_" + style) / layout / "romfs" /
                     fs::u8path(romfs_path);
        std::error_code ec;
        if (layout == "console" && !fs::is_regular_file(p, ec)) {  // made before the layout was named "console"
            fs::path old = fs::u8path(plat::game_root()) / "fonts" / ("glyphs_" + style) / "nintendo" / "romfs" /
                           fs::u8path(romfs_path);
            if (fs::is_regular_file(old, ec)) p = old;
        }
        if (fs::is_regular_file(p, ec)) {
            auto s = p.u8string();
            path.assign(s.begin(), s.end());
        } else if (logged != choice) {
            auto s = p.u8string();  // not string(): Windows converts that to the ANSI code page and throws
            log("glyphs: no %s icons (%s missing: run tools/make_button_glyphs.py); the original ones are shown",
                choice.c_str(), std::string(s.begin(), s.end()).c_str());
        }
    }
    if (logged != choice && !path.empty()) log("glyphs: %s button icons <- %s", choice.c_str(), path.c_str());
    logged = choice;
    return path;
}

}  // namespace nx
