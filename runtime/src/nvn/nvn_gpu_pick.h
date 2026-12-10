/**
 * @file nvn_gpu_pick.h
 * @brief Pure-function physical GPU selection rule (`pick_gpu`) shared with `tests/gpu_pick_test.cpp`.
 *
 * Prefers discrete GPUs over integrated adapters by default (avoiding Optimus/hybrid-laptop iGPU slowdowns) while honoring `NX_GPU` / `video.gpu` index, type, or case-insensitive substring overrides.
 */
#pragma once

#include <cstddef>
#include <string>
#include <vector>

namespace nx::nvn {

struct GpuCandidate {
    std::string name;
    int type = 0;  // VkPhysicalDeviceType: 1 integrated, 2 discrete, 3 virtual, 4 CPU
};

// The device to use for NX_GPU = `want`:
//   null or ""   the first discrete GPU, else the first integrated one, else device 0;
//   "discrete"   the first discrete GPU;  "integrated": the first integrated one;
//   "<n>"        device n (one or two digits; longer numbers such as "3050" are name parts);
//   other text   the first device whose name contains it (case-insensitive), e.g. "nvidia", "intel", "3050".
// A `want` nothing matches falls back to the default, and `matched` is false then (the caller logs it).
size_t pick_gpu(const std::vector<GpuCandidate>& gpus, const char* want, bool& matched);

}  // namespace nx::nvn
