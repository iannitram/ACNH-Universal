/**
 * @file glyph_layout.h
 * @brief Controller button-prompt glyph & face-button layout resolver (`controls.glyphs` + `input.layout`).
 *
 * Maps physical controller kinds and A/B-X/Y swap preferences to the matching in-game button icon set (`tests/glyph_layout_test.cpp`).
 */
#pragma once
#include <string>

namespace nx {

// Whether a pad is Nintendo's own, from SDL's name for its type ("switchpro", "joyconleft", ...) or its USB vendor id
// (0x057e: adapters and licensed pads that SDL types "standard"). The button mapping and the icon layout both use
// this, so the icons always match the buttons.
inline bool nintendo_pad_by(const std::string& type_name, unsigned vendor) {
    return type_name.rfind("switch", 0) == 0 || type_name.rfind("joycon", 0) == 0 || vendor == 0x057e;
}

// "xbox": the game's A on the bottom button; "console": on the right one, as on a Switch. An explicit setting is
// kept; "auto" (the default) follows the host's input.layout auto: xbox when a pad that is not Nintendo's is in
// hand, console for Nintendo's own pads or none.
inline std::string glyph_layout(const std::string& setting, const std::string& kind) {
    if (setting == "xbox") return "xbox";
    if (setting == "console") return "console";
    return kind == "xbox" || kind == "playstation" || kind == "generic" ? "xbox" : "console";
}

// The button-icon archive picked for a pad: the icon style (controls.glyphs) and the face-button layout (input.layout),
// both settings and the kind of pad in hand ("" for none). "auto" style follows the pad (an unnamed pad, "generic",
// takes the Xbox icons; no pad keeps the Switch ones); an unknown style is "switch".
struct GlyphPick {
    std::string style, layout;
    bool operator==(const GlyphPick& o) const { return style == o.style && layout == o.layout; }
    bool operator!=(const GlyphPick& o) const { return !(*this == o); }
};

inline GlyphPick glyph_pick(const std::string& style_setting, const std::string& layout_setting,
                            const std::string& kind) {
    std::string style = style_setting;
    if (style == "auto") style = kind == "generic" ? "xbox" : kind;
    if (style != "xbox" && style != "playstation" && style != "switch") style = "switch";
    return {style, glyph_layout(layout_setting, kind)};
}

// The game opens the archive once, while booting, so a pad that connects afterwards (or changes kind) is only seen
// by it at its next open. This tells the runtime when that has happened: `served` is the pick the game was given
// ("" style: none yet) and `now` the pick for the pad in hand.
inline bool glyph_pick_stale(const GlyphPick& served, const GlyphPick& now) {
    return !served.style.empty() && served != now;
}

// The once-per-change notice (#734, #124): true when the player should be told now. `kind` is the pad in hand's
// ("" for none) and `notified` says whether the current mismatch was already told. No pad in hand (one unplugged
// mid-game) is nothing to announce and keeps the state; a pick that matches the served one again re-arms the notice,
// so a pad unplugged and another kind plugged in later is announced too.
inline bool glyph_notice_due(const GlyphPick& served, const GlyphPick& now, const std::string& kind, bool& notified) {
    if (kind.empty()) return false;
    if (!glyph_pick_stale(served, now)) {
        notified = false;
        return false;
    }
    if (notified) return false;
    notified = true;
    return true;
}

}  // namespace nx
