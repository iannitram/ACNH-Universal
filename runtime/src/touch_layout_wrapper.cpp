// The drawn touch controls (touch_layout.h): thin forwarders to crates/runtime/src/input/ (the layout, the right
// stick, where a touch on no control goes). Apart from input_wrapper.cpp, so tests/touch_layout_test.cpp links them
// with the Rust archive alone.
#include "touch_layout.h"

#include <cstddef>
#include <cstdint>

#include <acnh_runtime.h>

namespace nx {
void input_ensure_host();  // input_wrapper.cpp: the Rust input group has its host (the game's id) first
}  // namespace nx

namespace nx::plat {

bool touch_enabled() {
    input_ensure_host();
    return acnh_input_touch_enabled();
}

bool touch_mirrored() {
    input_ensure_host();
    return acnh_input_touch_mirrored();
}

float touch_opacity_scale() {
    input_ensure_host();
    return acnh_input_touch_opacity_scale();
}

const TouchButton* touch_buttons(size_t& count, float aspect) {
    input_ensure_host();
    return reinterpret_cast<const TouchButton*>(acnh_input_touch_buttons(&count, aspect));
}

void touch_stick_rest(float aspect, bool mirrored, float& x, float& y, float& r) {
    input_ensure_host();
    acnh_input_touch_stick_rest(aspect, mirrored, &x, &y, &r);
}

const char* touch_group(size_t index) {
    input_ensure_host();
    return acnh_input_touch_group(index);
}

const char* touch_label(size_t index) {
    input_ensure_host();
    return acnh_input_touch_label(index);
}

void touch_layout_move(const char* group, float dx, float dy, float aspect) {
    input_ensure_host();
    acnh_input_touch_layout_move(group, dx, dy, aspect);
}

uint64_t touch_hit(float x, float y, float aspect) {
    input_ensure_host();
    return acnh_input_touch_hit(x, y, aspect);
}

bool touch_stick_hidden() {
    input_ensure_host();
    return acnh_input_touch_stick_hidden();
}

bool touch_right_stick_fits(float aspect) {
    input_ensure_host();
    return acnh_input_touch_right_stick_fits(aspect);
}

bool touch_right_stick_default(float aspect) {
    input_ensure_host();
    return acnh_input_touch_right_stick_default(aspect);
}

bool touch_screen_enabled() {
    input_ensure_host();
    return acnh_input_touch_screen_enabled();
}

bool touch_screen_at(float x, float y, float aspect) {
    input_ensure_host();
    return acnh_input_touch_screen_at(x, y, aspect);
}

TouchZone touch_zone(float x, float y, float aspect) {
    input_ensure_host();
    switch (acnh_input_touch_zone(x, y, aspect)) {
        case 1: return TouchZone::Stick;
        case 2: return TouchZone::Screen;
        default: return TouchZone::None;
    }
}

float touch_stick_zone(float aspect) {
    input_ensure_host();
    return acnh_input_touch_stick_zone(aspect);
}

void touch_layout_reset() {
    input_ensure_host();
    acnh_input_touch_layout_reset();
}

}  // namespace nx::plat
