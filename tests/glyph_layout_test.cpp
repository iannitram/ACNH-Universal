// glyph_layout (runtime/src/glyph_layout.h): input.layout auto follows the pad in hand; explicit settings stay.
#include <cstdio>
#include <string>

#include "glyph_layout.h"

static int failures = 0;
static void expect(const char* setting, const char* kind, const char* want) {
    std::string got = nx::glyph_layout(setting, kind);
    if (got != want) {
        std::printf("FAIL: layout %s, kind '%s': %s, wanted %s\n", setting, kind, got.c_str(), want);
        failures++;
    }
}

int main() {
    for (const char* kind : {"xbox", "playstation", "generic"}) expect("auto", kind, "xbox");
    for (const char* kind : {"switch", ""}) expect("auto", kind, "console");
    expect("", "xbox", "xbox");  // unknown values count as auto
    expect("", "switch", "console");
    for (const char* kind : {"xbox", "switch", ""}) {
        expect("xbox", kind, "xbox");
        expect("console", kind, "console");
    }
    // Nintendo's vendor id counts even when SDL types the pad "standard" (a GameCube adapter, 057e:0337).
    if (!nx::nintendo_pad_by("standard", 0x057e) || !nx::nintendo_pad_by("switchpro", 0) ||
        !nx::nintendo_pad_by("joyconleft", 0) || nx::nintendo_pad_by("standard", 0x045e) ||
        nx::nintendo_pad_by("ps5", 0x054c)) {
        std::printf("FAIL: nintendo_pad_by\n");
        failures++;
    }

    // The icon pick (#734): style by setting or by pad, layout as above.
    auto pick = [](const char* style, const char* layout, const char* kind) {
        auto p = nx::glyph_pick(style, layout, kind);
        return p.style + "/" + p.layout;
    };
    auto expect_pick = [&](const char* style, const char* layout, const char* kind, const char* want) {
        std::string got = pick(style, layout, kind);
        if (got != want) {
            std::printf("FAIL: pick %s %s '%s': %s, wanted %s\n", style, layout, kind, got.c_str(), want);
            failures++;
        }
    };
    expect_pick("auto", "auto", "", "switch/console");  // no pad: the original icons
    expect_pick("auto", "auto", "xbox", "xbox/xbox");
    expect_pick("auto", "auto", "playstation", "playstation/xbox");
    expect_pick("auto", "auto", "switch", "switch/console");
    expect_pick("auto", "auto", "generic", "xbox/xbox");
    expect_pick("playstation", "auto", "xbox", "playstation/xbox");  // an explicit style stays
    expect_pick("xbox", "console", "", "xbox/console");
    expect_pick("nonsense", "auto", "xbox", "switch/xbox");

    // A pad that connects after the game opened the archive (no pad at boot, an Xbox pad later) makes the pick
    // stale; the same pad twice, or no archive served yet, does not; a change of kind does again.
    const nx::GlyphPick none{}, boot = nx::glyph_pick("auto", "auto", ""), xbox = nx::glyph_pick("auto", "auto", "xbox"),
                        ps = nx::glyph_pick("auto", "auto", "playstation");
    if (nx::glyph_pick_stale(none, xbox)) std::printf("FAIL: stale before the first open\n"), failures++;
    if (nx::glyph_pick_stale(boot, boot)) std::printf("FAIL: stale with the same pick\n"), failures++;
    if (!nx::glyph_pick_stale(boot, xbox)) std::printf("FAIL: pad connected later not stale\n"), failures++;
    if (nx::glyph_pick_stale(xbox, xbox)) std::printf("FAIL: stale after the re-pick\n"), failures++;
    if (!nx::glyph_pick_stale(xbox, ps)) std::printf("FAIL: pad kind change not stale\n"), failures++;
    // Two Xbox-family pads share one pick: swapping between them is not a change.
    if (nx::glyph_pick_stale(xbox, nx::glyph_pick("auto", "auto", "generic")))
        std::printf("FAIL: generic after xbox stale\n"), failures++;

    // The notice across a hot-plug session (#124): booted with an Xbox pad, unplugged (nothing to say), a DualSense
    // plugged in (told once), the Xbox pad back (re-armed), the DualSense again (told again).
    {
        bool notified = false;
        auto due = [&](const char* kind) {
            return nx::glyph_notice_due(xbox, nx::glyph_pick("auto", "auto", kind), kind, notified);
        };
        if (due("xbox")) std::printf("FAIL: notice for the boot pad\n"), failures++;
        if (due("")) std::printf("FAIL: notice for an unplugged pad\n"), failures++;
        if (!due("playstation")) std::printf("FAIL: no notice for another kind\n"), failures++;
        if (due("playstation")) std::printf("FAIL: notice told twice\n"), failures++;
        if (due("")) std::printf("FAIL: notice for an unplugged pad after a change\n"), failures++;
        if (due("xbox")) std::printf("FAIL: notice for the served kind\n"), failures++;
        if (!due("playstation")) std::printf("FAIL: notice not re-armed\n"), failures++;
        // Nothing served yet (the game has not opened the archive): never a notice.
        bool fresh = false;
        if (nx::glyph_notice_due(none, ps, "playstation", fresh)) std::printf("FAIL: notice before open\n"), failures++;
    }
    if (failures == 0) std::printf("glyph_layout: ok\n");
    return failures ? 1 : 0;
}
