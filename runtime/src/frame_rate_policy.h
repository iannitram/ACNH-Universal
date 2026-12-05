// Whether to call ANativeWindow_setFrameRate (issue #739). video.window_frame_rate: "auto" (the default) and "on" call
// it on every GPU, Mali included; "off" never does. Why the switch exists: Timqt/d2r-android reported a
// Surface::setFrameRate crash in SurfaceComposerClient::Transaction::apply on a Mali device. We have not seen it: the
// Galaxy S12+ (Mali, MediaTek MT6993) has called ANativeWindow_setFrameRate without trouble since #681. So "off" is
// there for a device that does hit it. Header only, so tests/frame_rate_policy_test.cpp builds it alone.
#pragma once

#include <string>

namespace nx::plat {

// mode: the video.window_frame_rate value; anything unknown reads as "auto".
inline bool should_set_window_frame_rate(const std::string& mode) {
    return !(mode == "off" || mode == "0" || mode == "false");
}

}  // namespace nx::plat
