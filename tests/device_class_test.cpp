// The Android and iOS device class rule (runtime/src/device_class.h, issues #670 and #693). Through CMake (ctest,
// -DNX_TESTS=ON), or
//   c++ -std=c++20 -Iruntime/src tests/device_class_test.cpp && ./a.out
// Exit code 0: every case passed.
#include <cstdio>
#include <cstring>

#include "device_class.h"

using nx::plat::class_target;
using nx::plat::classify_device;
using nx::plat::classify_ios;
using nx::plat::device_class_name;
using nx::plat::DeviceClass;

namespace {

int g_failed = 0;

void expect(int sw, bool hinge, DeviceClass want, bool docked, int line) {
    const DeviceClass c = classify_device(sw, hinge);
    const auto t = class_target(c);
    if (c != want || t.docked != docked || t.fps != 30) {
        std::printf("FAIL line %d: %d dp, hinge %d -> %s (docked %d, %d fps), expected %s (docked %d, 30 fps)\n", line,
                    sw, int(hinge), device_class_name(c), int(t.docked), t.fps, device_class_name(want), int(docked));
        g_failed++;
    }
}

void expect_ios(bool ipad, DeviceClass want, bool docked, int line) {
    const DeviceClass c = classify_ios(ipad);
    const auto t = class_target(c);
    if (c != want || t.docked != docked || t.fps != 30) {
        std::printf("FAIL line %d: iPad %d -> %s (docked %d, %d fps), expected %s (docked %d, 30 fps)\n", line,
                    int(ipad), device_class_name(c), int(t.docked), t.fps, device_class_name(want), int(docked));
        g_failed++;
    }
}

}  // namespace

#define EXPECT(sw, hinge, want, docked) expect(sw, hinge, want, docked, __LINE__)
#define EXPECT_IOS(ipad, want, docked) expect_ios(ipad, want, docked, __LINE__)

int main() {
    // Galaxy Tab S12+ (SM-X840): 1752x2800 at 320 dpi, sw876dp, no hinge: 1080p.
    EXPECT(876, false, DeviceClass::tablet, true);
    // Pixel Fold: a hinge, open (inner screen over 600 dp) or folded (cover screen under 600 dp): 720p either way.
    EXPECT(840, true, DeviceClass::foldable, false);
    EXPECT(411, true, DeviceClass::foldable, false);
    // Phones: 720p.
    EXPECT(411, false, DeviceClass::phone, false);
    EXPECT(360, false, DeviceClass::phone, false);
    // The line itself: 600 dp is a tablet, 599 a phone.
    EXPECT(600, false, DeviceClass::tablet, true);
    EXPECT(599, false, DeviceClass::phone, false);
    // Unknown size (0 or negative from a failed query): a phone, the lighter target.
    EXPECT(0, false, DeviceClass::phone, false);
    EXPECT(-1, false, DeviceClass::phone, false);
    if (std::strcmp(device_class_name(DeviceClass::foldable), "foldable") != 0) {
        std::printf("FAIL: foldable's name\n");
        g_failed++;
    }
    // iOS (#693): the pad idiom (any iPad, mini included) is a tablet, the phone idiom is a phone. Both 30 fps.
    EXPECT_IOS(true, DeviceClass::tablet, true);
    EXPECT_IOS(false, DeviceClass::phone, false);
    static_assert(classify_device(876, false) == DeviceClass::tablet);
    static_assert(classify_ios(true) == DeviceClass::tablet);
    if (g_failed) return 1;
    std::printf("device_class: ok\n");
    return 0;
}
