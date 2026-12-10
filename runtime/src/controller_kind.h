/**
 * @file controller_kind.h
 * @brief USB Vendor/Product ID and name classifier (`"switch"`, `"playstation"`, `"xbox"`) for connected gamepads.
 *
 * Header-only classifier shared between SDL/Android input layers and `tests/controller_kind_test.cpp` (`tests/data/pad_kinds.tsv`).
 */
#pragma once

#include <cctype>
#include <string>

namespace nx::plat {

// The kind by the maker's USB vendor id (and, for 8BitDo, the product id), else the name: "switch" (Nintendo's own
// pads, 8BitDo in Switch mode), "xbox", "playstation", or "generic" (a Razer Kishi, ...). The settings screen's
// glyphs and the automatic confirm button (input.layout auto) follow it. The launcher (app/src/input.rs) and the
// Rust twin (platform/mod.rs) use the same rule; all three are held to tests/data/pad_kinds.tsv.
inline std::string pad_kind(int vendor, int product, const std::string& name = "") {
    std::string n;
    for (char ch : name) n += char(std::tolower(static_cast<unsigned char>(ch)));
    auto has = [&](const char* s) { return n.find(s) != std::string::npos; };
    if (vendor == 0x057e) return "switch";
    if (vendor == 0x045e) return "xbox";
    if (vendor == 0x054c) return "playstation";
    if (vendor == 0x17ef && has("legion")) return "xbox";
    if (vendor == 0x2dc8) {
        switch (product) {
            case 0x6001: case 0x6002: case 0x6006: case 0x6007:
            case 0x6101: case 0x6102: case 0x9006: case 0x9012: return "switch";
            case 0x2000: return "xbox";
            default: if (has("switch")) return "switch";
        }
    }
    if (has("nintendo") || has("pro controller") || has("joy-con")) return "switch";
    if (has("xbox")) return "xbox";
    if (has("dualsense") || has("dualshock") || has("playstation")) return "playstation";
    return "generic";
}

// android.view.InputSource bits. A source is a class bit or'd into a type, so the types overlap: SOURCE_TOUCHSCREEN
// (0x1002) and a touchscreen that also reports keys (0x1103) both carry the class-button bit 0x1 that SOURCE_GAMEPAD
// (0x401) is built on. Only a compare of the whole mask tells a pad from a touchscreen, never `src & 0x1`.
constexpr int kSourceGamepad = 0x00000401;
constexpr int kSourceJoystick = 0x01000010;
constexpr int kSourceTouchscreen = 0x00001002;

// A source that is a game controller: gamepad (every bit of 0x401) or joystick (every bit of 0x1000010).
constexpr bool is_pad_source(int src) {
    return (src & kSourceGamepad) == kSourceGamepad || (src & kSourceJoystick) == kSourceJoystick;
}

// A physical pad: a pad source on a device that is not virtual (the on-screen controls, a remote desktop's).
constexpr bool is_physical_pad(int src, bool is_virtual) { return !is_virtual && is_pad_source(src); }

// Events from a touchscreen (and no pad source) are fingers, never a controller.
constexpr bool is_touch_only_source(int src) {
    return (src & kSourceTouchscreen) == kSourceTouchscreen && !is_pad_source(src);
}

// Android controller_kind() rule: "" when no pad is connected, else pad_kind(vendor, product, name).
inline std::string android_controller_kind(bool connected, int vendor, int product, const std::string& name = "") {
    return connected ? pad_kind(vendor, product, name) : "";
}

}  // namespace nx::plat
