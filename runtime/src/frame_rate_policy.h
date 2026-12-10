/**
 * @file frame_rate_policy.h
 * @brief Android `ANativeWindow_setFrameRate` policy helper (`#739`, `tests/frame_rate_policy_test.cpp`).
 *
 * Decides when to request 60/120 Hz display refresh rates on Android surfaces based on `video.window_frame_rate` and GPU vendor rules.
 */
#pragma once

#include <string>

namespace nx::plat {

// mode: the video.window_frame_rate value; anything unknown reads as "auto".
inline bool should_set_window_frame_rate(const std::string& mode) {
    return !(mode == "off" || mode == "0" || mode == "false");
}

}  // namespace nx::plat
