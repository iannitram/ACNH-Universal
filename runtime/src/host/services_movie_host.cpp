/**
 * @file services_movie_host.cpp
 * @brief Software `libvpx` / `libvorbis` codec backend and guest `movie::Decoder` C++ vtable HLE.
 *
 * Nintendo Switch titles decode WebM/Matroska cinematics (such as ACNH's opening movie) through
 * `subsdk0` (`movie::Decoder`), which on hardware talks to NVDEC (`/dev/nvhost-nvdec`). Because we
 * do not emulate Tegra's hardware video engine, we intercept `movie::Decoder::Decoder(...)` via
 * `NX_HLE` and install a synthetic AArch64 guest vtable (`movie_vtable()`) on supported codecs:
 *   - Buffer queues, presentation timestamps, back-pressure, and EOS state live in Rust
 *     (`crates/runtime/src/services/movie.rs`, `acnh_movie_*`).
 *   - Guest C++ method calls (`movie::MediaData::Find*`/`Set*`, `movie::Buffer::*`, `nn::os::SignalEvent`)
 *     and native C library calls (`libvpx` I420->NV12 conversion, `libvorbis` float->s16 PCM synthesis)
 *     execute here. When `libvorbis` is absent (e.g. iOS/Android), `vorbis == false` lets `subsdk0`
 *     fall back cleanly to its own recompiled software Vorbis decoder!
 */
#include "host/services_movie_host.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstring>
#include <initializer_list>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <unordered_map>
#include <vector>

#if !defined(NX_NO_VPX) && __has_include(<vpx/vpx_decoder.h>)
#include <vpx/vp8dx.h>
#include <vpx/vpx_decoder.h>
#define NX_SERVICES_HAVE_VPX 1
#endif
#if !defined(NX_NO_VORBIS) && __has_include(<vorbis/codec.h>)
#include <vorbis/codec.h>
#define NX_SERVICES_HAVE_VORBIS 1
#endif

#include <nx/runtime.h>
#include <acnh_runtime.h>

#include "host/services_host.h"
#include "kernel.h"

namespace nx {

namespace nvn {
uint64_t guest_call(CPU& c, uint64_t fn, std::initializer_list<uint64_t> args);
uint64_t scratch(CPU& c, size_t size);
}  // namespace nvn

namespace services_detail {

namespace {

struct MovieCodecState {
#ifdef NX_SERVICES_HAVE_VPX
    vpx_codec_ctx_t vpx{};
    bool vpx_open = false;
#endif
#ifdef NX_SERVICES_HAVE_VORBIS
    vorbis_info vi{};
    vorbis_comment vc{};
    vorbis_dsp_state vd{};
    vorbis_block vb{};
    bool vorbis_open = false;
    bool vorbis_error_logged = false;
    int64_t packetno = 0;
#endif
};

#ifdef NX_SERVICES_HAVE_VORBIS
/** @brief Log a `libvorbis` error code at most once per decoder instance to prevent log flooding. */
void log_vorbis_error(MovieCodecState& st, const char* where, int code) {
    if (st.vorbis_error_logged) return;
    st.vorbis_error_logged = true;
    log("movie: vorbis %s error %d", where, code);
}

/**
 * @brief Unpack the three Xiph-laced Vorbis setup headers (`[count=2, lace0, lace1, id, comment, setup]`)
 *        produced by `movie.rs::vorbis_headers` and initialize `vorbis_dsp_state` + `vorbis_block`.
 */
bool movie_vorbis_init(MovieCodecState& st, const uint8_t* extra, size_t size) {
    if (!extra || size < 3 || extra[0] != 2) return false;
    size_t at = 1, len[3] = {};
    for (int i = 0; i < 2; i++) {
        while (at < size && extra[at] == 255) len[i] += 255, at++;
        if (at >= size) return false;
        len[i] += extra[at++];
    }
    if (at + len[0] + len[1] >= size) return false;
    len[2] = size - at - len[0] - len[1];
    vorbis_info_init(&st.vi);
    vorbis_comment_init(&st.vc);
    const uint8_t* p = extra + at;
    for (int i = 0; i < 3; i++) {
        ogg_packet op{};
        op.packet = const_cast<unsigned char*>(p);
        op.bytes = long(len[i]);
        op.b_o_s = i == 0;
        op.packetno = i;
        const int rc = vorbis_synthesis_headerin(&st.vi, &st.vc, &op);
        if (rc != 0) {
            log_vorbis_error(st, "header", rc);
            return false;
        }
        p += len[i];
    }
    const int rc = vorbis_synthesis_init(&st.vd, &st.vi);
    if (rc != 0) {
        log_vorbis_error(st, "init", rc);
        return false;
    }
    const int block_rc = vorbis_block_init(&st.vd, &st.vb);
    if (block_rc != 0) {
        log_vorbis_error(st, "block init", block_rc);
        vorbis_dsp_clear(&st.vd);
        return false;
    }
    st.packetno = 3;
    return true;
}
#endif

}  // namespace

void* host_movie_open(int32_t codec_type, int32_t /*channels*/, const uint8_t* extra, size_t extra_size) {
    auto st = std::make_unique<MovieCodecState>();
#ifdef NX_SERVICES_HAVE_VPX
    if (codec_type == MOVIE_CODEC_VP8 || codec_type == MOVIE_CODEC_VP9) {
        vpx_codec_dec_cfg_t cfg{};
        cfg.threads = 4;
        vpx_codec_iface_t* iface = codec_type == MOVIE_CODEC_VP8 ? vpx_codec_vp8_dx() : vpx_codec_vp9_dx();
        st->vpx_open = vpx_codec_dec_init(&st->vpx, iface, &cfg, 0) == VPX_CODEC_OK;
        return st->vpx_open ? st.release() : nullptr;
    }
#endif
#ifdef NX_SERVICES_HAVE_VORBIS
    if (codec_type == MOVIE_CODEC_VORBIS) {
        st->vorbis_open = movie_vorbis_init(*st, extra, extra_size);
        if (!st->vorbis_open) {
            vorbis_comment_clear(&st.get()->vc);
            vorbis_info_clear(&st.get()->vi);
            return nullptr;
        }
        return st.release();
    }
#endif
    (void)codec_type;
    (void)extra;
    (void)extra_size;
    return nullptr;
}

void host_movie_close(void* ptr, int32_t /*codec_type*/) {
    auto* st = static_cast<MovieCodecState*>(ptr);
    if (!st) return;
#ifdef NX_SERVICES_HAVE_VPX
    if (st->vpx_open) vpx_codec_destroy(&st->vpx);
#endif
#ifdef NX_SERVICES_HAVE_VORBIS
    if (st->vorbis_open) {
        vorbis_block_clear(&st->vb);
        vorbis_dsp_clear(&st->vd);
        vorbis_comment_clear(&st->vc);
        vorbis_info_clear(&st->vi);
    }
#endif
    delete st;
}

bool host_movie_decode_video(void* ptr, int32_t /*codec_type*/, const uint8_t* data, size_t size, uint8_t* out,
                             size_t* out_written, int32_t* out_w, int32_t* out_h) {
    auto* st = static_cast<MovieCodecState*>(ptr);
    if (!st || !data || !out || !out_written) return false;
#ifdef NX_SERVICES_HAVE_VPX
    if (!st->vpx_open) return false;
    if (vpx_codec_decode(&st->vpx, data, unsigned(size), nullptr, 0) != VPX_CODEC_OK) {
        static std::atomic<int> warned{0};
        if (warned++ < 8) log("movie: frame of %zu bytes: %s", size, vpx_codec_error(&st->vpx));
    }
    bool got = false;
    vpx_codec_iter_t iter = nullptr;
    while (vpx_image_t* img = vpx_codec_get_frame(&st->vpx, &iter)) {
        if (img->fmt != VPX_IMG_FMT_I420) continue;  // 8-bit 4:2:0 profile 0
        const int w = int(img->d_w) & ~1, h = int(img->d_h) & ~1;
        const size_t need = size_t(w) * size_t(h) * 3 / 2;
        if (*out_written < need) continue;
        for (int y = 0; y < h; y++)
            std::memcpy(out + size_t(y) * w, img->planes[VPX_PLANE_Y] + size_t(y) * img->stride[VPX_PLANE_Y], size_t(w));
        uint8_t* uv = out + size_t(w) * h;
        for (int y = 0; y < h / 2; y++) {
            const uint8_t* u = img->planes[VPX_PLANE_U] + size_t(y) * img->stride[VPX_PLANE_U];
            const uint8_t* v = img->planes[VPX_PLANE_V] + size_t(y) * img->stride[VPX_PLANE_V];
            uint8_t* o = uv + size_t(y) * w;
            for (int x = 0; x < w / 2; x++) o[2 * x] = u[x], o[2 * x + 1] = v[x];
        }
        if (out_w) *out_w = w;
        if (out_h) *out_h = h;
        got = true;
        *out_written = need;
    }
    return got;
#else
    (void)size;
    (void)out_w;
    (void)out_h;
    return false;
#endif
}

bool host_movie_decode_audio(void* ptr, const uint8_t* data, size_t size, uint8_t* out, size_t* out_written,
                             int32_t* out_ch, int32_t* out_sr) {
    auto* st = static_cast<MovieCodecState*>(ptr);
    if (!st || !data || !out || !out_written) return false;
#ifdef NX_SERVICES_HAVE_VORBIS
    if (!st->vorbis_open) return false;
    ogg_packet op{};
    op.packet = const_cast<unsigned char*>(data);
    op.bytes = long(size);
    op.granulepos = -1;
    op.packetno = st->packetno++;
    int rc = vorbis_synthesis(&st->vb, &op);
    if (rc != 0) {
        log_vorbis_error(*st, "synthesis", rc);
        return false;
    }
    rc = vorbis_synthesis_blockin(&st->vd, &st->vb);
    if (rc != 0) {
        log_vorbis_error(*st, "blockin", rc);
        return false;
    }
    const int ch = st->vi.channels;
    const size_t cap = *out_written;
    size_t at = 0;
    float** pcm = nullptr;
    int n;
    while ((n = vorbis_synthesis_pcmout(&st->vd, &pcm)) > 0) {
        const int take = int(std::min(size_t(n), (cap - at) / (size_t(ch) * 2)));
        auto* o = reinterpret_cast<int16_t*>(out + at);
        for (int i = 0; i < take; i++)
            for (int k = 0; k < ch; k++) *o++ = int16_t(std::clamp(pcm[k][i] * 32767.0f, -32768.0f, 32767.0f));
        at += size_t(take) * size_t(ch) * 2;
        vorbis_synthesis_read(&st->vd, n);
    }
    if (n < 0) log_vorbis_error(*st, "pcmout", n);
    *out_written = at;
    if (out_ch) *out_ch = ch;
    if (out_sr) *out_sr = int32_t(st->vi.rate);
    return at > 0;
#else
    (void)size;
    (void)out_ch;
    (void)out_sr;
    return false;
#endif
}

}  // namespace services_detail

// ---- Guest `movie::Decoder` vtable & `NX_HLE` constructor intercept -----------------------------

namespace {

void hle_movie_ok(CPU& c) { c.x[0] = 0; }

uint64_t movie_sym(const char* name) {
    const uint64_t a = find_symbol(name);
    if (!a) fatal("movie: %s not found", name);
    return a;
}

/** @brief Intern a `MediaData` key string inside guest kernel-allocated memory (`0x1000`-byte arena). */
uint64_t movie_key(const char* k) {
    static std::mutex m;
    static std::unordered_map<std::string, uint64_t> keys;
    static uint64_t page = 0, next = 0;
    std::lock_guard lk(m);
    auto it = keys.find(k);
    if (it != keys.end()) return it->second;
    const size_t n = std::strlen(k) + 1;
    if (!page || next + n > 0x1000) page = kernel_alloc(0x1000), next = 0;
    const uint64_t a = page + next;
    std::memcpy(reinterpret_cast<void*>(a), k, n);
    next += (n + 15) & ~size_t(15);
    keys[k] = a;
    return a;
}

bool movie_known(uint64_t self) {
    return acnh_movie_get_output_format(self, nullptr, nullptr, nullptr, nullptr, nullptr) == MOVIE_OK;
}

/** @brief Fire the guest `movie::DecoderEvents` (`nn::os::EventType*` slots) indicated by `mask`. */
void movie_signal(CPU& c, uint64_t self, uint32_t mask) {
    const uint64_t events = acnh_movie_events(self);
    if (!mask || !events) return;
    static const uint64_t signal = movie_sym("_ZN2nn2os11SignalEventEPNS0_9EventTypeE");
    auto raise = [&](int which) {
        if (uint64_t ev = ld<uint64_t>(events + 8 * which)) nvn::guest_call(c, signal, {ev});
    };
    if (mask & MOVIE_SIGNAL_FORMAT) raise(2);
    if (mask & MOVIE_SIGNAL_OUTPUT) raise(1);
    if (mask & MOVIE_SIGNAL_INPUT) raise(0);
}

void hle_movie_dtor(CPU& c) {
    acnh_movie_destroy(c.x[0]);
    st<uint64_t>(c.x[0], 0);
}

void hle_movie_dtor_del(CPU& c) {
    const uint64_t self = c.x[0];
    hle_movie_dtor(c);
    static const uint64_t del = find_symbol("_ZdlPv");
    if (del) nvn::guest_call(c, del, {self});
}

/** @brief Extract a codec-specific `MediaData` byte buffer (`"csd-0"`, `"csd-1"`) from guest memory. */
std::vector<uint8_t> movie_find_buffer(CPU& c, uint64_t md, const char* k) {
    static const uint64_t find = movie_sym("_ZNK5movie9MediaData10FindBufferEPKcPPNS_6BufferE");
    static const uint64_t data = movie_sym("_ZNK5movie6Buffer4DataEv");
    static const uint64_t size = movie_sym("_ZNK5movie6Buffer4SizeEv");
    const uint64_t out = nvn::scratch(c, 16);
    st<uint64_t>(out, 0);
    if (!md || !(nvn::guest_call(c, find, {md, movie_key(k), out}) & 1)) return {};
    const uint64_t buf = ld<uint64_t>(out);
    if (!buf) return {};
    const uint64_t p = nvn::guest_call(c, data, {buf});
    const uint64_t n = uint32_t(nvn::guest_call(c, size, {buf}));
    if (!p || n > (1u << 20)) return {};
    const auto* b = reinterpret_cast<const uint8_t*>(p);
    return std::vector<uint8_t>(b, b + n);
}

void hle_movie_configure(CPU& c) {
    services_detail::services_ensure_host();
    const uint64_t self = c.x[0], md = c.x[1];
    int32_t type = 0;
    if (acnh_movie_get_output_format(self, &type, nullptr, nullptr, nullptr, nullptr) != MOVIE_OK) {
        c.x[0] = MOVIE_ERR_INVALID;
        return;
    }
    if (type == MOVIE_CODEC_VORBIS) {
        const std::vector<uint8_t> ident = movie_find_buffer(c, md, "csd-0");
        const std::vector<uint8_t> setup = movie_find_buffer(c, md, "csd-1");
        c.x[0] = acnh_movie_configure_audio(self, ident.data(), ident.size(), setup.data(), setup.size());
        return;
    }
    static const uint64_t find = movie_sym("_ZNK5movie9MediaData9FindInt32EPKcPi");
    const uint64_t out = nvn::scratch(c, 16);
    auto get = [&](const char* k) {
        st<int32_t>(out, 0);
        return md && (nvn::guest_call(c, find, {md, movie_key(k), out}) & 1) ? ld<int32_t>(out) : 0;
    };
    c.x[0] = acnh_movie_configure_video(self, get("width"), get("height"));
}

void hle_movie_reg_events(CPU& c) { c.x[0] = acnh_movie_register_events(c.x[0], c.x[1]); }

void hle_movie_get_out_fmt(CPU& c) {
    const uint64_t md = c.x[1];
    int32_t type = 0, w = 0, h = 0, ch = 0, sr = 0;
    if (!md || acnh_movie_get_output_format(c.x[0], &type, &w, &h, &ch, &sr) != MOVIE_OK) {
        c.x[0] = MOVIE_ERR_INVALID;
        return;
    }
    static const uint64_t set32 = movie_sym("_ZN5movie9MediaData8SetInt32EPKci");
    static const uint64_t rect = movie_sym("_ZN5movie9MediaData7SetRectEPKciiii");
    static const uint64_t setstr = movie_sym("_ZN5movie9MediaData9SetStringEPKcS2_");
    auto put = [&](const char* k, int32_t v) { nvn::guest_call(c, set32, {md, movie_key(k), uint64_t(uint32_t(v))}); };
    if (type == MOVIE_CODEC_VORBIS) {
        nvn::guest_call(c, setstr, {md, movie_key("mime"), movie_key("audio/raw")});
        put("channel-count", ch);
        put("sample-rate", sr);
    } else {
        const char* mime = type == MOVIE_CODEC_VP8 ? "video/x-vnd.on2.vp8" : "video/x-vnd.on2.vp9";
        nvn::guest_call(c, setstr, {md, movie_key("mime"), movie_key(mime)});
        put("width", w);
        put("height", h);
        put("stride", w);
        put("slice-height", h);
        nvn::guest_call(c, rect, {md, movie_key("crop"), 0, 0, uint64_t(uint32_t(w - 1)), uint64_t(uint32_t(h - 1))});
    }
    c.x[0] = MOVIE_OK;
}

void hle_movie_start(CPU& c) {
    const uint64_t self = c.x[0];
    if (!movie_known(self)) {
        c.x[0] = MOVIE_ERR_INVALID;
        return;
    }
    for (int k = 0; k < 8; k++)
        if (!acnh_movie_input_buffer(self, k)) acnh_movie_set_input_buffer(self, k, kernel_alloc(MOVIE_INPUT_CAPACITY));
    movie_signal(c, self, acnh_movie_start(self));
    c.x[0] = MOVIE_OK;
}

void hle_movie_stop(CPU& c) { c.x[0] = acnh_movie_stop(c.x[0]); }
void hle_movie_flush(CPU& c) { c.x[0] = acnh_movie_flush(c.x[0]); }

void hle_movie_acq_in(CPU& c) {
    if (!c.x[1] || !c.x[2]) {
        c.x[0] = MOVIE_ERR_INVALID;
        return;
    }
    int32_t idx = -1, rem = 0;
    const uint32_t rc = acnh_movie_acquire_input(c.x[0], &idx, &rem);
    st<int32_t>(c.x[1], idx);
    st<int32_t>(c.x[2], rem);
    c.x[0] = rc;
}

void hle_movie_get_in(CPU& c) {
    const uint64_t buf = c.x[2], data = acnh_movie_input_buffer(c.x[0], int32_t(c.x[1]));
    if (!buf || !data) {
        c.x[0] = MOVIE_ERR_INVALID;
        return;
    }
    static const uint64_t set_data = movie_sym("_ZN5movie6Buffer18SetDataAndCapacityEPvm");
    static const uint64_t set_range = movie_sym("_ZN5movie6Buffer8SetRangeEii");
    nvn::guest_call(c, set_data, {buf, data, MOVIE_INPUT_CAPACITY});
    nvn::guest_call(c, set_range, {buf, 0, 0});
    c.x[0] = MOVIE_OK;
}

void hle_movie_send_in(CPU& c) {
    const uint64_t self = c.x[0];
    const int32_t idx = int32_t(c.x[1]), offset = int32_t(c.x[2]), size = int32_t(c.x[3]);
    const uint64_t data = acnh_movie_input_buffer(self, idx);
    if (!data || offset < 0 || size < 0 || uint64_t(offset) + uint64_t(size) > MOVIE_INPUT_CAPACITY) {
        c.x[0] = MOVIE_ERR_INVALID;
        return;
    }
    for (int wait = 0; wait < 16 && acnh_movie_should_wait(self); wait++)
        std::this_thread::sleep_for(std::chrono::milliseconds(2));
    uint32_t signals = 0;
    const uint32_t rc = acnh_movie_send_input(self, idx, reinterpret_cast<const uint8_t*>(data + uint64_t(offset)),
                                              size_t(size), int64_t(c.x[4]), uint32_t(c.x[5]), &signals);
    movie_signal(c, self, signals);
    c.x[0] = rc;
}

void hle_movie_acq_out(CPU& c) {
    if (!c.x[1] || !c.x[2] || !c.x[3] || !c.x[4]) {
        c.x[0] = MOVIE_ERR_INVALID;
        return;
    }
    int32_t idx = -1, rem = 0;
    int64_t pts = 0;
    uint32_t flags = 0;
    const uint32_t rc = acnh_movie_acquire_output(c.x[0], &idx, &pts, &flags, &rem);
    st<int32_t>(c.x[1], idx);
    st<int64_t>(c.x[2], pts);
    st<uint32_t>(c.x[3], flags);
    st<int32_t>(c.x[4], rem);
    c.x[0] = rc;
}

void hle_movie_get_out(CPU& c) {
    const uint64_t buf = c.x[2];
    if (!buf) {
        c.x[0] = MOVIE_ERR_INVALID;
        return;
    }
    static const uint64_t base = movie_sym("_ZNK5movie6Buffer4BaseEv");
    static const uint64_t cap_fn = movie_sym("_ZNK5movie6Buffer8CapacityEv");
    static const uint64_t set_range = movie_sym("_ZN5movie6Buffer8SetRangeEii");
    const uint64_t self = c.x[0], idx = c.x[1];
    const uint64_t dst = nvn::guest_call(c, base, {buf}), cap = nvn::guest_call(c, cap_fn, {buf});
    size_t written = 0;
    const uint32_t rc = acnh_movie_copy_output(self, int32_t(idx), dst, size_t(cap), &written);
    if (rc == MOVIE_OK) nvn::guest_call(c, set_range, {buf, 0, written});
    c.x[0] = rc;
}

void hle_movie_get_out_sz(CPU& c) {
    if (!c.x[1] || !c.x[2]) {
        c.x[0] = MOVIE_ERR_INVALID;
        return;
    }
    int32_t sz = 0, cnt = 0;
    const uint32_t rc = acnh_movie_get_output_buffer_size(c.x[0], &sz, &cnt);
    if (rc == MOVIE_OK) st<int32_t>(c.x[1], sz), st<int32_t>(c.x[2], cnt);
    c.x[0] = rc;
}

void hle_movie_rel_out(CPU& c) {
    const uint64_t self = c.x[0];
    if (!movie_known(self)) {
        c.x[0] = MOVIE_ERR_INVALID;
        return;
    }
    movie_signal(c, self, acnh_movie_release_output(self, int32_t(c.x[1])));
    c.x[0] = MOVIE_OK;
}

void hle_movie_get_out_fmt_wrap(CPU& c) {
    const uint64_t self = c.x[0], md = c.x[3];
    hle_movie_get_out(c);
    if (c.x[0] == MOVIE_OK && md) {
        const uint64_t saved = c.x[1];
        c.x[0] = self, c.x[1] = md;
        hle_movie_get_out_fmt(c);
        c.x[1] = saved;
    }
}

void hle_movie_get_out_buf_fmt(CPU& c) {
    c.x[1] = c.x[2];
    hle_movie_get_out_fmt(c);
}

/** @brief Build the Itanium C++ ABI guest vtable (`offset-to-top`, `typeinfo`, 19 virtual slots) once. */
uint64_t movie_vtable() {
    static uint64_t vt = 0;
    static std::once_flag once;
    std::call_once(once, [] {
        const uint64_t mem = kernel_alloc(0x1000);
        st<uint64_t>(mem, 0);
        st<uint64_t>(mem + 8, 0);
        struct Slot {
            const char* name;
            HleFn fn;
        };
        const Slot slots[] = {
            {"movie::Decoder::~Decoder", hle_movie_dtor},
            {"movie::Decoder::~Decoder(deleting)", hle_movie_dtor_del},
            {"movie::Decoder::Configure", hle_movie_configure},
            {"movie::Decoder::RegisterClientEvents", hle_movie_reg_events},
            {"movie::Decoder::GetOutputFormat", hle_movie_get_out_fmt},
            {"movie::Decoder::Start", hle_movie_start},
            {"movie::Decoder::Stop", hle_movie_stop},
            {"movie::Decoder::Reset", hle_movie_flush},
            {"movie::Decoder::Flush", hle_movie_flush},
            {"movie::Decoder::AcquireInputBufferIndex", hle_movie_acq_in},
            {"movie::Decoder::GetInputBuffer", hle_movie_get_in},
            {"movie::Decoder::SendInputBufferForDecode", hle_movie_send_in},
            {"movie::Decoder::AcquireOutputBufferIndex", hle_movie_acq_out},
            {"movie::Decoder::GetOutputBuffer", hle_movie_get_out},
            {"movie::Decoder::GetOutputBufferSize", hle_movie_get_out_sz},
            {"movie::Decoder::ReleaseOutputBufferIndex", hle_movie_rel_out},
            {"movie::Decoder::GetLastError", hle_movie_ok},
            {"movie::Decoder::GetOutputBuffer(format)", hle_movie_get_out_fmt_wrap},
            {"movie::Decoder::GetOutputBufferFormat", hle_movie_get_out_buf_fmt},
        };
        int k = 0;
        for (const auto& s : slots) st<uint64_t>(mem + 16 + 8 * k++, hle_address_or(s.name, s.fn));
        vt = mem + 16;
    });
    return vt;
}

void hle_movie_ctor(CPU& c) {
    services_detail::services_ensure_host();
    const int type = int(c.x[1]), format = int(c.x[2]);
#ifdef NX_SERVICES_HAVE_VORBIS
    const bool vorbis = true;
#else
    const bool vorbis = false;
#endif
    const bool ours = acnh_movie_handles(type, vorbis);
    log("movie: Decoder(type %d, output format %d, mode %d): %s", type, format, int(c.x[3]),
        ours ? "software decoder" : "the game's decoder");
    if (!ours) {
        static const uint64_t real =
            find_symbol("_ZN5movie7DecoderC1ENS_11DecoderTypeENS_19DecoderOutputFormatENS_11DecoderModeEi");
        call(c, real);
        return;
    }
    st<uint64_t>(c.x[0], movie_vtable());
    st<uint64_t>(c.x[0] + 8, 0);
    acnh_movie_create(c.x[0], type, format);
}
NX_HLE("_ZN5movie7DecoderC1ENS_11DecoderTypeENS_19DecoderOutputFormatENS_11DecoderModeEi", hle_movie_ctor);

}  // namespace

}  // namespace nx
