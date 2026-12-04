// The device class a device belongs to, and its default target (issue #670, potn-dev#384). On Android the class comes
// from two signals, never a model name:
// - the display's smallest side in dp (the largest window it allows, so split screen doesn't demote a tablet);
// - whether the device has a hinge (the android.hardware.sensor.hinge_angle feature: a foldable, open or folded).
// Size alone can't tell a tablet from a foldable's inner screen (both 600 dp or more), hence the hinge.
//
// iOS (#693): the signal is UIKit's user-interface idiom (UIUserInterfaceIdiomPad), never a model name. Every iPad,
// mini included, reports the pad idiom (a tablet, 1080p); an iPhone is a phone (720p). Both 30 fps for 1.0.
//
// Owner targets, 2026-12-03 (#670): tablet 1080p, Pixel Fold 720p, phones 720p. All three at 30 fps for 1.0; the
// tablet's 60 fps is the first after-1.0 project (#674). Header only, so tests/device_class_test.cpp builds it alone.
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
