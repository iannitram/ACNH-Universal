// Whether to call ANativeWindow_setFrameRate (issue #739). A peer project saw Surface::setFrameRate crash in
// SurfaceComposerClient::Transaction::apply on a Mali device; it is not proven to be the cause, so the call is skipped
// on Mali until it has been tested there. video.window_frame_rate: "auto" (the default: set it, except on Mali),
// "on" (always set it) or "off" (never). Header only, so tests/frame_rate_policy_test.cpp builds it alone.
#pragma once

#include <string>

namespace nx::plat {

// A Mali GPU by its Vulkan device name ("Mali-G715", "Mali-G78 MC20"; Arm's Immortalis is a Mali too), any case.
inline bool is_mali_gpu(const std::string& device_name) {
    std::string n;
    for (char c : device_name) n += (c >= 'A' && c <= 'Z') ? char(c - 'A' + 'a') : c;
    return n.find("mali") != std::string::npos || n.find("immortalis") != std::string::npos;
}

// mode: the video.window_frame_rate value; anything unknown reads as "auto".
inline bool should_set_window_frame_rate(const std::string& mode, const std::string& gpu_name) {
    if (mode == "off" || mode == "0" || mode == "false") return false;
    if (mode == "on" || mode == "1" || mode == "true") return true;
    return !is_mali_gpu(gpu_name);
}

}  // namespace nx::plat
