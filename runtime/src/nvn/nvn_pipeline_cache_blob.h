/**
 * @file nvn_pipeline_cache_blob.h
 * @brief Vulkan-header-free validator (`pipeline_cache_blob_valid`) for `VkPipelineCacheHeaderVersionOne` disk blobs.
 *
 * Rejects truncated, oversized (>64 MiB), or mismatched `(vendorID, deviceID, pipelineCacheUUID)` cache files that would otherwise crash mobile Mali/Adreno drivers on startup.
 *
 * Attribution: Header validation idea from Timqt/d2r-android nvn_vulkan_pipeline_cache.inc (MIT); written fresh here.
 */
#pragma once
#include <cstddef>
#include <cstdint>
#include <cstring>

namespace nx::nvn {

constexpr size_t kPipelineCacheMaxBytes = size_t(64) << 20;

inline bool pipeline_cache_blob_valid(const uint8_t* data, size_t n, uint32_t vendor, uint32_t device,
                                      const uint8_t uuid[16]) {
    if (!data || n < 32 || n > kPipelineCacheMaxBytes) return false;
    uint32_t header_size, version, v, d;
    std::memcpy(&header_size, data, 4);
    std::memcpy(&version, data + 4, 4);
    std::memcpy(&v, data + 8, 4);
    std::memcpy(&d, data + 12, 4);
    if (header_size < 32 || header_size > n || version != 1) return false;  // VK_PIPELINE_CACHE_HEADER_VERSION_ONE
    return v == vendor && d == device && std::memcmp(data + 16, uuid, 16) == 0;
}

}  // namespace nx::nvn
