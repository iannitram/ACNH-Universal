/**
 * @file services_movie_host.h
 * @brief Software VP8/VP9 (`libvpx`) and Vorbis (`libvorbis`) codec callbacks plus the guest
 *        `movie::Decoder` HLE vtable bridging `subsdk0` (`nn::movie`) to `crates/runtime/src/services/movie.rs`.
 */
#pragma once

#include <cstddef>
#include <cstdint>

namespace nx::services_detail {

/** @brief Open a software VP8/VP9 (`libvpx`) or Vorbis (`libvorbis`) decoder instance for `AcnhServicesHost`. */
void* host_movie_open(int32_t codec_type, int32_t channels, const uint8_t* extra, size_t extra_size);

/** @brief Tear down and free a `MovieCodecState` created by `host_movie_open`. */
void host_movie_close(void* ptr, int32_t codec_type);

/** @brief Decode one compressed VP8/VP9 frame into NV12 (Y plane + interleaved UV plane). */
bool host_movie_decode_video(void* ptr, int32_t codec_type, const uint8_t* data, size_t size, uint8_t* out,
                             size_t* out_written, int32_t* out_w, int32_t* out_h);

/** @brief Decode one compressed Vorbis packet into interleaved signed 16-bit PCM samples. */
bool host_movie_decode_audio(void* ptr, const uint8_t* data, size_t size, uint8_t* out, size_t* out_written,
                             int32_t* out_ch, int32_t* out_sr);

}  // namespace nx::services_detail
