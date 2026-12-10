/**
 * @file device_class.h
 * @brief Mobile/desktop hardware tier classifier selecting safe default render modes (`docked` vs. `handheld`, `#670`).
 *
 * Classifies devices from RAM capacity and GPU driver properties without fragile marketing-name allowlists (`tests/device_class_test.cpp`).
 */
#pragma once

namespace nx::plat {

enum class DeviceClass { phone, foldable, tablet };

// 600 dp: Android's own line between phone and tablet layouts (sw600dp).
constexpr DeviceClass classify_device(int display_smallest_dp, bool hinge) {
    if (hinge) return DeviceClass::foldable;
    return display_smallest_dp >= 600 ? DeviceClass::tablet : DeviceClass::phone;
}

// iOS (#693): iPad is a tablet (docked 1080p), iPhone is a phone (handheld 720p). The signal is UIKit's pad idiom.
constexpr DeviceClass classify_ios(bool ipad) { return ipad ? DeviceClass::tablet : DeviceClass::phone; }

struct ClassTarget {
    bool docked;  // video.mode: docked renders 1080p, handheld 720p
    int fps;      // video.frame_rate's default
};

constexpr ClassTarget class_target(DeviceClass c) {
    switch (c) {
        case DeviceClass::tablet: return {true, 30};
        case DeviceClass::foldable:
        case DeviceClass::phone: break;
    }
    return {false, 30};
}

constexpr const char* device_class_name(DeviceClass c) {
    switch (c) {
        case DeviceClass::tablet: return "tablet";
        case DeviceClass::foldable: return "foldable";
        case DeviceClass::phone: break;
    }
    return "phone";
}

}  // namespace nx::plat
