/**
 * @file jpeg_size.h
 * @brief Row-aligned RGBA8 byte-size calculator (`decoded_size`) for `nn::image::JpegDecoder` texture invalidation.
 *
 * Computes exact byte spans written by CPU JPEG decoding so `textures_written` marks the entire target dirty (`tests/jpeg_size_test.cpp`).
 */
#pragma once

#include <algorithm>
#include <cstdint>

namespace nx {

inline uint64_t picture_bytes(int32_t width, int32_t height, int32_t align) {
    const uint64_t a = align > 0 ? uint64_t(align) : 1;
    return (uint64_t(width) + a - 1) / a * a * 4 * uint64_t(height);
}

// What Decode writes: the decoded picture's bytes, never more than the buffer it was given.
inline uint64_t decoded_size(uint64_t buffer, int32_t width, int32_t height, int32_t align) {
    return std::min(buffer, picture_bytes(width, height, align));
}

}  // namespace nx
