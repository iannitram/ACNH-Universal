//! Split from the old `services.rs` (issue #356).
//!
//! The game's `movie::Decoder` (an Android MediaCodec-style API) for the codecs we decode in software: VP8 and VP9
//! (libvpx) and Vorbis (libvorbis), through the C++ host. The C++ side (`services_wrapper.cpp`) does every guest
//! call (MediaData, Buffer, os::SignalEvent); this file holds each decoder's buffers, timing and end of stream, as
//! upstream's `hle_movie.cpp` did. The functions that change what the game may do next return a mask of the
//! decoder's events to signal (`MOVIE_SIGNAL_*`).

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

// ---- 10. Movie Decoder (hle_movie.cpp) ------------------------------------------------------------------------------

pub(crate) const MOVIE_INPUTS: usize = 8;
pub(crate) const MOVIE_VIDEO_OUTPUTS: usize = 4;
pub(crate) const MOVIE_AUDIO_OUTPUTS: usize = 8;
/// Bytes in each input buffer (the C++ side allocates them in guest memory at Start).
pub const MOVIE_INPUT_CAPACITY: u64 = 4 << 20;

/// `movie::DecoderEvents` slots: {input available, output available, format changed, error}.
pub const MOVIE_SIGNAL_INPUT: u32 = 1;
pub const MOVIE_SIGNAL_OUTPUT: u32 = 2;
pub const MOVIE_SIGNAL_FORMAT: u32 = 4;

/// The video shown when the next frame is due this late after the last one: the end of stream waits for it.
const MOVIE_LAST_FRAME_US: i64 = 16_000;

/// The first inputs (and outputs) of each decoder are logged in full: the first seconds, where a failing movie goes
/// wrong. Every [`MOVIE_LOG_EVERY`]th after that, as before.
const MOVIE_TRACE_FIRST: u64 = 20;
const MOVIE_LOG_EVERY: u64 = 300;

/// Whether a decoder logs its `n`th (0-based) input or output. The unit test drives this counter through a decoder.
fn logs_this(n: u64) -> bool {
    n < MOVIE_TRACE_FIRST || n.is_multiple_of(MOVIE_LOG_EVERY)
}

#[derive(Default)]
pub(crate) struct MovieFrame {
    pub(crate) data: Vec<u8>, // NV12 picture or s16 PCM
    pub(crate) pts: i64,
    pub(crate) flags: u32,
}

#[derive(Default)]
pub(crate) struct MovieDecoder {
    pub(crate) codec_type: i32,
    pub(crate) out_format: i32,
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) channels: i32,
    pub(crate) sample_rate: i32,
    pub(crate) events: u64, // guest movie::DecoderEvents*
    pub(crate) inputs: [u64; MOVIE_INPUTS],
    pub(crate) free_inputs: VecDeque<i32>,
    pub(crate) free_outputs: VecDeque<i32>,
    pub(crate) decoded: VecDeque<MovieFrame>,
    pub(crate) active_outputs: BTreeMap<i32, MovieFrame>,
    pub(crate) current_frame: MovieFrame,
    pub(crate) play_start_ns: u64,
    pub(crate) last_copy_ns: u64,
    pub(crate) first_pts: i64,
    pub(crate) started: bool,
    pub(crate) format_sent: bool,
    pub(crate) eos: bool,      // the end-of-stream input came
    pub(crate) eos_sent: bool, // and was handed to the game
    pub(crate) generation: u64,
    pub(crate) frames: u64,
    pub(crate) sent: u64,
    pub(crate) acquired: u64,
    pub(crate) copied: u64,
    pub(crate) released: u64,
    pub(crate) codec_ctx: usize, // mirror of CodecState::ctx (0 when none)
    // Each kind of trouble is logged once per decoder (not once per packet), the counters the test reaches.
    pub(crate) decode_error_logged: bool,
    pub(crate) dropped_logged: bool,
    pub(crate) ignored_logged: bool,
}

impl MovieDecoder {
    pub(crate) fn is_audio(&self) -> bool {
        self.codec_type == MOVIE_CODEC_VORBIS
    }
    pub(crate) fn max_outputs(&self) -> usize {
        if self.is_audio() {
            MOVIE_AUDIO_OUTPUTS
        } else {
            MOVIE_VIDEO_OUTPUTS
        }
    }
    fn kind(&self) -> &'static str {
        if self.is_audio() {
            "audio"
        } else {
            "video"
        }
    }
    fn reset_buffers(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.free_inputs = (0..MOVIE_INPUTS as i32).collect();
        self.free_outputs = (0..self.max_outputs() as i32).collect();
        self.play_start_ns = 0;
        self.last_copy_ns = 0;
        self.first_pts = 0;
        self.sent = 0;
        self.frames = 0;
        self.acquired = 0;
        self.copied = 0;
        self.released = 0;
        self.eos = false;
        self.eos_sent = false;
    }
    fn push(&mut self, data: Vec<u8>, pts: i64, flags: u32) {
        let f = MovieFrame { data, pts, flags };
        if !self.is_audio() && self.current_frame.data.is_empty() && !f.data.is_empty() {
            self.current_frame = MovieFrame {
                data: f.data.clone(),
                pts,
                flags,
            };
        }
        self.decoded.push_back(f);
    }
    /// Where the video is now, in stream time (us).
    fn elapsed_us(&self, now: u64) -> i64 {
        self.first_pts + (now.saturating_sub(self.play_start_ns) / 1000) as i64
    }
}

fn log_decode_error(d: &mut MovieDecoder, pts: i64, size: usize) {
    if !d.decode_error_logged {
        d.decode_error_logged = true;
        host_log(&format!(
            "movie: {} decode error at {pts} us: {size} bytes; {} sent, {} decoded, {} acquired, {} released",
            d.kind(),
            d.sent,
            d.frames,
            d.acquired,
            d.released
        ));
    }
}

fn log_dropped_packet(d: &mut MovieDecoder, pts: i64, size: usize) {
    if !d.dropped_logged {
        d.dropped_logged = true;
        host_log(&format!(
            "movie: {} packet dropped at {pts} us: {size} bytes; {} sent, {} decoded, {} acquired, {} released",
            d.kind(),
            d.sent,
            d.frames,
            d.acquired,
            d.released
        ));
    }
}

fn log_ignored_packet(d: &mut MovieDecoder, pts: i64, size: usize) {
    if !d.ignored_logged {
        d.ignored_logged = true;
        host_log(&format!(
            "movie: {} packet ignored at {pts} us: {size} bytes; {} sent, {} decoded, {} acquired, {} released",
            d.kind(),
            d.sent,
            d.frames,
            d.acquired,
            d.released
        ));
    }
}

struct CodecState {
    ctx: usize, // the host codec (*mut c_void as usize, for Send); 0 when none
    codec_type: i32,
}

/// One decoder instance: its buffer/timing state and its software codec context live behind separate locks so
/// `SendInputBufferForDecode` (which decodes VP8/VP9/Vorbis) never blocks `GetOutputBuffer`/`ReleaseOutputBufferIndex`
/// on the game's render thread. Lock rule: never nest `state` and `codec`.
pub(crate) struct MovieSlot {
    pub(crate) state: Mutex<MovieDecoder>,
    codec: Mutex<CodecState>,
}

type Shared = Arc<MovieSlot>;
pub(crate) static MOVIE_DECODERS: Mutex<BTreeMap<u64, Shared>> = Mutex::new(BTreeMap::new());
static ACTIVE_MOVIES: AtomicUsize = AtomicUsize::new(0);

/// Fast lock-free check used by the 1 Hz movie-playback diagnostic hook.
pub(crate) fn movie_is_active() -> bool {
    ACTIVE_MOVIES.load(Ordering::Relaxed) > 0
}

fn set_started(d: &mut MovieDecoder, started: bool) {
    if d.started != started {
        d.started = started;
        if started {
            ACTIVE_MOVIES.fetch_add(1, Ordering::Relaxed);
        } else {
            let mut cur = ACTIVE_MOVIES.load(Ordering::Relaxed);
            while cur > 0 {
                match ACTIVE_MOVIES.compare_exchange_weak(
                    cur,
                    cur - 1,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => break,
                    Err(next) => cur = next,
                }
            }
        }
    }
}

fn decoder(self_addr: u64) -> Option<Shared> {
    MOVIE_DECODERS.lock_or_recover().get(&self_addr).cloned()
}

/// Snapshot of one decoder's counters for the 1 Hz playback diagnostic line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DecoderDiag {
    pub(crate) sent: u64,
    pub(crate) decoded: u64,
    pub(crate) acquired: u64,
    pub(crate) copied: u64,
    pub(crate) released: u64,
    pub(crate) queued: usize,
    pub(crate) active: usize,
}

/// Snapshot of active video and audio decoders for the 1 Hz playback diagnostic line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MovieDiag {
    pub(crate) video: Option<DecoderDiag>,
    pub(crate) audio: Option<DecoderDiag>,
}

pub(crate) fn movie_diag_snapshot() -> MovieDiag {
    let slots: Vec<Shared> = MOVIE_DECODERS.lock_or_recover().values().cloned().collect();
    let mut out = MovieDiag::default();
    for slot in slots {
        let d = slot.state.lock_or_recover();
        if !d.started {
            continue;
        }
        let diag = DecoderDiag {
            sent: d.sent,
            decoded: d.frames,
            acquired: d.acquired,
            copied: d.copied,
            released: d.released,
            queued: d.decoded.len(),
            active: d.active_outputs.len(),
        };
        if d.is_audio() {
            out.audio = Some(diag);
        } else {
            out.video = Some(diag);
        }
    }
    out
}

/// Format the 1 Hz movie-playback diagnostic line (pure helper for unit testing).
#[allow(clippy::too_many_arguments)]
pub(crate) fn format_movie_diag_1hz(
    render_ticks: u64,
    render_ticks_delta: u64,
    updates: u64,
    updates_delta: u64,
    out_samples: u64,
    out_samples_delta: u64,
    out_queued: usize,
    out_released: usize,
    movie: MovieDiag,
    wait_summary: &str,
) -> Option<String> {
    if movie.video.is_none() && movie.audio.is_none() {
        return None;
    }
    let fmt_dec = |label: &str, d: Option<DecoderDiag>| match d {
        Some(d) => format!(
            "{label} s={} d={} a={} c={} r={} q={} act={}",
            d.sent, d.decoded, d.acquired, d.copied, d.released, d.queued, d.active
        ),
        None => format!("{label} none"),
    };
    Some(format!(
        "movie: diag 1Hz: audren ticks={render_ticks} (+{render_ticks_delta}) updates={updates} (+{updates_delta}) | audio_out samples={out_samples} (+{out_samples_delta}) q={out_queued} rel={out_released} | {} | {} | main_wait {wait_summary}",
        fmt_dec("vid", movie.video),
        fmt_dec("aud", movie.audio),
    ))
}

/// Whether the software decoder takes this `movie::DecoderType` (else the game's own decoder runs, which needs the
/// console's hardware decoder and aborts here).
#[no_mangle]
pub extern "C" fn acnh_movie_handles(codec_type: i32, have_vorbis: bool) -> bool {
    codec_type == MOVIE_CODEC_VP8
        || codec_type == MOVIE_CODEC_VP9
        || (have_vorbis && codec_type == MOVIE_CODEC_VORBIS)
}

#[no_mangle]
pub extern "C" fn acnh_movie_create(self_addr: u64, codec_type: i32, out_format: i32) {
    let d = MovieDecoder {
        codec_type,
        out_format,
        ..Default::default()
    };
    if d.is_audio() && out_format != 1 {
        host_log(&format!(
            "movie: audio output format {out_format} asked; PCM16 (1) given"
        ));
    } else if !d.is_audio() && out_format != 4 {
        host_log(&format!(
            "movie: video output format {out_format} asked; NV12 (4) given"
        ));
    }
    MOVIE_DECODERS.lock_or_recover().insert(
        self_addr,
        Arc::new(MovieSlot {
            state: Mutex::new(d),
            codec: Mutex::new(CodecState { ctx: 0, codec_type }),
        }),
    );
}

#[no_mangle]
pub extern "C" fn acnh_movie_destroy(self_addr: u64) {
    let Some(slot) = MOVIE_DECODERS.lock_or_recover().remove(&self_addr) else {
        return;
    };
    {
        let mut d = slot.state.lock_or_recover();
        set_started(&mut d, false);
        d.generation = d.generation.wrapping_add(1);
        d.codec_ctx = 0;
    }
    let (ctx, codec_type) = {
        let mut c = slot.codec.lock_or_recover();
        let ctx = c.ctx;
        c.ctx = 0;
        (ctx, c.codec_type)
    };
    if ctx != 0 {
        if let Some(f) = with_host(|h| h.movie_codec_close).flatten() {
            // SAFETY: f is a host callback installed through acnh_services_set_host; the C++ host keeps it valid for the process lifetime, and ctx is the live codec it returned from movie_codec_open, taken exclusively under slot.codec.
            unsafe { f(ctx as *mut c_void, codec_type) };
        }
    }
    // The input buffers stay allocated: kernel memory is not given back (a few MiB per movie played).
}

/// The channel count and sample rate of a Vorbis identification header.
pub(crate) fn vorbis_ident_format(ident: &[u8]) -> Option<(i32, i32)> {
    if ident.len() < 16 || ident[0] != 1 || &ident[1..7] != b"vorbis" {
        return None;
    }
    let channels = i32::from(ident[11]);
    let rate = u32::from_le_bytes([ident[12], ident[13], ident[14], ident[15]]);
    (channels > 0 && rate > 0).then_some((channels, rate as i32))
}

/// The three Vorbis headers as one Xiph-laced block (as Matroska's CodecPrivate): identification (csd-0), an empty
/// comment header (the decoder needs all three in order; Android's MediaCodec gets only two) and setup (csd-1).
pub(crate) fn vorbis_headers(ident: &[u8], setup: &[u8]) -> Vec<u8> {
    const COMMENT: [u8; 16] = [
        3, b'v', b'o', b'r', b'b', b'i', b's', 0, 0, 0, 0, 0, 0, 0, 0, 1,
    ];
    let mut out = vec![2u8];
    for len in [ident.len(), COMMENT.len()] {
        out.extend(std::iter::repeat_n(255u8, len / 255));
        out.push((len % 255) as u8);
    }
    out.extend_from_slice(ident);
    out.extend_from_slice(&COMMENT);
    out.extend_from_slice(setup);
    out
}

fn open_codec(codec_type: i32, channels: i32, extra: &[u8]) -> usize {
    let Some(open) = with_host(|h| h.movie_codec_open).flatten() else {
        return 0;
    };
    // SAFETY: open is a host callback installed through acnh_services_set_host; the C++ host keeps it valid for the process lifetime, and extra is a live slice of the length passed.
    unsafe { open(codec_type, channels, extra.as_ptr(), extra.len()) as usize }
}

fn replace_codec(slot: &MovieSlot, new_ctx: usize) {
    let (old_ctx, codec_type) = {
        let mut c = slot.codec.lock_or_recover();
        let old = c.ctx;
        c.ctx = new_ctx;
        (old, c.codec_type)
    };
    if old_ctx != 0 {
        if let Some(f) = with_host(|h| h.movie_codec_close).flatten() {
            // SAFETY: old_ctx was opened by movie_codec_open and is no longer reachable under slot.codec.
            unsafe { f(old_ctx as *mut c_void, codec_type) };
        }
    }
}

/// Configure for video: the size from the game's MediaData, then the libvpx decoder.
#[no_mangle]
pub extern "C" fn acnh_movie_configure_video(self_addr: u64, width: i32, height: i32) -> u32 {
    let Some(slot) = decoder(self_addr) else {
        return MOVIE_ERR_INVALID;
    };
    let (codec_type, channels, out_format) = {
        let mut d = slot.state.lock_or_recover();
        d.width = width & !1;
        d.height = height & !1;
        (d.codec_type, d.channels, d.out_format)
    };
    let ctx = open_codec(codec_type, channels, &[]);
    replace_codec(&slot, ctx);
    slot.state.lock_or_recover().codec_ctx = ctx;
    host_log(&format!(
        "movie: configure {width}x{height}, output format {out_format}; {} decoder {}",
        if codec_type == MOVIE_CODEC_VP8 {
            "VP8"
        } else {
            "VP9"
        },
        if ctx != 0 { "ready" } else { "failed" }
    ));
    MOVIE_OK
}

/// Configure for Vorbis: the identification (csd-0) and setup (csd-1) headers from the game's MediaData.
///
/// # Safety
/// Called only by the C++ runtime. `ident` and `setup` must be null or valid for the lengths passed.
#[no_mangle]
pub unsafe extern "C" fn acnh_movie_configure_audio(
    self_addr: u64,
    ident: *const u8,
    ident_len: usize,
    setup: *const u8,
    setup_len: usize,
) -> u32 {
    let Some(slot) = decoder(self_addr) else {
        return MOVIE_ERR_INVALID;
    };
    let slice = |p: *const u8, n: usize| {
        if p.is_null() || n == 0 {
            &[][..]
        } else {
            // SAFETY: the caller guarantees p is valid for n bytes.
            unsafe { std::slice::from_raw_parts(p, n) }
        }
    };
    let (ident, setup) = (slice(ident, ident_len), slice(setup, setup_len));
    let format = vorbis_ident_format(ident);
    let (codec_type, channels, sample_rate) = {
        let mut d = slot.state.lock_or_recover();
        if let Some((channels, rate)) = format {
            d.channels = channels;
            d.sample_rate = rate;
        }
        (d.codec_type, d.channels, d.sample_rate)
    };
    let ctx = if format.is_some() && !setup.is_empty() {
        open_codec(codec_type, channels, &vorbis_headers(ident, setup))
    } else {
        0
    };
    replace_codec(&slot, ctx);
    slot.state.lock_or_recover().codec_ctx = ctx;
    host_log(&format!(
        "movie: Vorbis decoder {} ({channels} channels, {sample_rate} Hz; headers {} + {} bytes)",
        if ctx != 0 { "ready" } else { "failed" },
        ident.len(),
        setup.len()
    ));
    MOVIE_OK
}

#[no_mangle]
pub extern "C" fn acnh_movie_register_events(self_addr: u64, events: u64) -> u32 {
    let Some(slot) = decoder(self_addr) else {
        return MOVIE_ERR_INVALID;
    };
    if events == 0 {
        return MOVIE_ERR_INVALID;
    }
    slot.state.lock_or_recover().events = events;
    MOVIE_OK
}

/// The guest `movie::DecoderEvents*` the game registered (0 when none).
#[no_mangle]
pub extern "C" fn acnh_movie_events(self_addr: u64) -> u64 {
    decoder(self_addr).map_or(0, |s| s.state.lock_or_recover().events)
}

/// The guest address of input buffer `idx` (0 when it is not allocated yet, or out of range).
#[no_mangle]
pub extern "C" fn acnh_movie_input_buffer(self_addr: u64, idx: i32) -> u64 {
    let Some(slot) = decoder(self_addr) else {
        return 0;
    };
    let d = slot.state.lock_or_recover();
    usize::try_from(idx)
        .ok()
        .and_then(|i| d.inputs.get(i).copied())
        .unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn acnh_movie_set_input_buffer(self_addr: u64, idx: i32, addr: u64) {
    if let Some(slot) = decoder(self_addr) {
        let mut d = slot.state.lock_or_recover();
        if let Some(slot_buf) = usize::try_from(idx).ok().and_then(|i| d.inputs.get_mut(i)) {
            *slot_buf = addr;
        }
    }
}

/// Start: every buffer free. Signals input.
#[no_mangle]
pub extern "C" fn acnh_movie_start(self_addr: u64) -> u32 {
    let Some(slot) = decoder(self_addr) else {
        return 0;
    };
    let mut d = slot.state.lock_or_recover();
    set_started(&mut d, true);
    d.reset_buffers();
    MOVIE_SIGNAL_INPUT
}

/// Flush (and Reset): drop everything in flight.
#[no_mangle]
pub extern "C" fn acnh_movie_flush(self_addr: u64) -> u32 {
    let Some(slot) = decoder(self_addr) else {
        return MOVIE_ERR_INVALID;
    };
    let mut d = slot.state.lock_or_recover();
    d.decoded.clear();
    d.active_outputs.clear();
    d.current_frame = MovieFrame::default();
    d.reset_buffers();
    MOVIE_OK
}

#[no_mangle]
pub extern "C" fn acnh_movie_stop(self_addr: u64) -> u32 {
    if let Some(slot) = decoder(self_addr) {
        let mut d = slot.state.lock_or_recover();
        set_started(&mut d, false);
    }
    acnh_movie_flush(self_addr)
}

/// # Safety
/// Called only by the C++ runtime. `out_idx` and `out_rem` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn acnh_movie_acquire_input(
    self_addr: u64,
    out_idx: *mut i32,
    out_rem: *mut i32,
) -> u32 {
    let Some(slot) = decoder(self_addr) else {
        return MOVIE_ERR_INVALID;
    };
    if out_idx.is_null() || out_rem.is_null() {
        return MOVIE_ERR_INVALID;
    }
    *out_idx = -1;
    *out_rem = 0;
    let mut d = slot.state.lock_or_recover();
    // No input after the end of stream: the game would send it again and again.
    if !d.started || d.eos {
        return MOVIE_ERR_NO_BUFFER;
    }
    let Some(idx) = d.free_inputs.pop_front() else {
        return MOVIE_ERR_NO_BUFFER;
    };
    *out_idx = idx;
    *out_rem = d.free_inputs.len() as i32;
    MOVIE_OK
}

/// Whether the game's demuxer should wait a little before sending more: keeps the decoded queue bounded while the
/// movie plays, never once it is stopped (skip).
#[no_mangle]
pub extern "C" fn acnh_movie_should_wait(self_addr: u64) -> bool {
    let Some(slot) = decoder(self_addr) else {
        return false;
    };
    let d = slot.state.lock_or_recover();
    should_wait(&d, host_monotonic_ns())
}

fn should_wait(d: &MovieDecoder, now: u64) -> bool {
    if !d.started || d.eos {
        return false;
    }
    if d.is_audio() {
        return d.released != 0 && d.decoded.len() >= 24;
    }
    let rendering = d.play_start_ns != 0 && now.saturating_sub(d.last_copy_ns) < 60_000_000;
    rendering && d.decoded.len() >= 12
}

enum DecodeOutcome {
    Frame { data: Vec<u8>, ow: i32, oh: i32 },
    DecodeError,
    Ignored,
    DroppedEmpty,
    None,
}

/// Run the software codec without holding `MovieSlot::state`, so `GetOutputBuffer`/`ReleaseOutputBufferIndex` on the
/// game's render thread never stall behind `vpx_codec_decode` or `vorbis_synthesis`.
fn decode_packet(
    codec_ctx: usize,
    is_audio: bool,
    codec_type: i32,
    width: i32,
    height: i32,
    data: &[u8],
    flags: u32,
) -> DecodeOutcome {
    if data.is_empty() {
        return if flags & MOVIE_FLAG_EOS == 0 {
            DecodeOutcome::DroppedEmpty
        } else {
            DecodeOutcome::None
        };
    }
    if is_audio {
        let f = with_host(|h| h.movie_codec_decode_audio).flatten();
        if let (Some(f), true) = (f, codec_ctx != 0) {
            let mut out = vec![0u8; 0x10000];
            let mut written = out.len();
            let (mut ch, mut sr) = (0i32, 0i32);
            // SAFETY: f is a host callback installed through acnh_services_set_host; the C++ host keeps it valid for the process lifetime, codec_ctx is the live codec held exclusively under slot.codec, and every pointer is a live buffer of the length passed.
            let ok = unsafe {
                f(
                    codec_ctx as *mut c_void,
                    data.as_ptr(),
                    data.len(),
                    out.as_mut_ptr(),
                    &mut written,
                    &mut ch,
                    &mut sr,
                )
            };
            if ok && written > 0 {
                out.truncate(written);
                return DecodeOutcome::Frame {
                    data: out,
                    ow: 0,
                    oh: 0,
                };
            }
            return if !ok {
                DecodeOutcome::DecodeError
            } else {
                DecodeOutcome::None
            };
        }
        return DecodeOutcome::Ignored;
    }
    let f = with_host(|h| h.movie_codec_decode_video).flatten();
    if let (Some(f), true) = (f, codec_ctx != 0) {
        let (w, h) = (width.max(1920) as usize, height.max(1080) as usize);
        let mut out = vec![0u8; w * h * 3 / 2];
        let mut written = out.len();
        let (mut ow, mut oh) = (0i32, 0i32);
        // SAFETY: as above.
        let ok = unsafe {
            f(
                codec_ctx as *mut c_void,
                codec_type,
                data.as_ptr(),
                data.len(),
                out.as_mut_ptr(),
                &mut written,
                &mut ow,
                &mut oh,
            )
        };
        if ok && written > 0 {
            out.truncate(written);
            return DecodeOutcome::Frame { data: out, ow, oh };
        }
        return if !ok {
            DecodeOutcome::DecodeError
        } else {
            DecodeOutcome::None
        };
    }
    if width > 0 && height > 0 {
        // No libvpx: black frames, so the movie still runs its course.
        let luma = width as usize * height as usize;
        let mut nv12 = vec![16u8; luma * 3 / 2];
        nv12[luma..].fill(128);
        return DecodeOutcome::Frame {
            data: nv12,
            ow: width,
            oh: height,
        };
    }
    DecodeOutcome::Ignored
}

fn apply_decode_outcome(
    d: &mut MovieDecoder,
    outcome: DecodeOutcome,
    pts: i64,
    size: usize,
    flags: u32,
) {
    match outcome {
        DecodeOutcome::Frame { data, ow, oh } => {
            if !d.is_audio() && d.width == 0 && ow > 0 && oh > 0 {
                d.width = ow;
                d.height = oh;
            }
            d.push(data, pts, 0);
            d.frames += 1;
        }
        DecodeOutcome::DecodeError => log_decode_error(d, pts, size),
        DecodeOutcome::Ignored => log_ignored_packet(d, pts, size),
        DecodeOutcome::DroppedEmpty => log_dropped_packet(d, pts, 0),
        DecodeOutcome::None => {}
    }
    if flags & MOVIE_FLAG_EOS != 0
        && d.decoded
            .back()
            .is_none_or(|f| f.flags & MOVIE_FLAG_EOS == 0)
    {
        d.push(Vec::new(), pts, MOVIE_FLAG_EOS);
        host_log(&format!(
            "movie: {} end of stream after {} frames",
            d.kind(),
            d.frames
        ));
    }
}

/// Decode input buffer `idx` (`size` bytes at `data`). Returns the result; `*signals` gets the events to raise.
///
/// # Safety
/// Called only by the C++ runtime. `data` must be null or valid for `size` bytes; `signals` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn acnh_movie_send_input(
    self_addr: u64,
    idx: i32,
    data: *const u8,
    size: usize,
    pts: i64,
    flags: u32,
    signals: *mut u32,
) -> u32 {
    if !signals.is_null() {
        *signals = 0;
    }
    let Some(slot) = decoder(self_addr) else {
        return MOVIE_ERR_INVALID;
    };
    if idx < 0 || idx as usize >= MOVIE_INPUTS {
        return MOVIE_ERR_INVALID;
    }
    let (is_audio, codec_type, width, height, generation) = {
        let mut d = slot.state.lock_or_recover();
        if !d.started {
            log_ignored_packet(&mut d, pts, size);
            return MOVIE_OK;
        }
        (d.is_audio(), d.codec_type, d.width, d.height, d.generation)
    };
    let bytes = if data.is_null() || size == 0 {
        &[][..]
    } else {
        // SAFETY: the caller guarantees data is valid for size bytes, and input buffer `idx` remains owned by this call until we return it to `free_inputs`.
        unsafe { std::slice::from_raw_parts(data, size) }
    };
    let outcome = {
        let c = slot.codec.lock_or_recover();
        decode_packet(c.ctx, is_audio, codec_type, width, height, bytes, flags)
    };
    let mut d = slot.state.lock_or_recover();
    // Flush, Stop, or Destroy ran while we were decoding: drop the stale frame and do not double-return `idx`.
    if d.generation != generation || !d.started {
        return MOVIE_OK;
    }
    let before = d.decoded.len();
    apply_decode_outcome(&mut d, outcome, pts, size, flags);
    d.sent += 1;
    if logs_this(d.sent - 1) {
        host_log(&format!(
            "movie: {} input {}: {size} bytes at {pts} us, flags {flags:#x}; {} sent, {} decoded, {} acquired, {} released",
            d.kind(),
            d.sent,
            d.sent,
            d.frames,
            d.acquired,
            d.released
        ));
    }
    let grew = d.decoded.len() > before;
    let mut mask = 0;
    if grew && !d.format_sent && (d.width != 0 || d.channels != 0) {
        d.format_sent = true;
        mask |= MOVIE_SIGNAL_FORMAT;
    }
    if grew
        && !d.free_outputs.is_empty()
        && !d.eos_sent
        && (d.is_audio() || d.active_outputs.len() <= 1 || flags & MOVIE_FLAG_EOS != 0)
    {
        mask |= MOVIE_SIGNAL_OUTPUT;
    }
    if flags & MOVIE_FLAG_EOS != 0 {
        d.eos = true;
    }
    d.free_inputs.push_back(idx);
    if d.started && !d.eos {
        mask |= MOVIE_SIGNAL_INPUT;
    }
    if !signals.is_null() {
        *signals = mask;
    }
    MOVIE_OK
}

#[derive(Debug)]
struct Acquired {
    idx: i32,
    pts: i64,
    flags: u32,
    remaining: i32,
}

fn acquire_output(d: &mut MovieDecoder, now: u64) -> Result<Acquired, u32> {
    if !d.started || d.eos_sent {
        return Err(MOVIE_ERR_NO_OUTPUT_BUFFER);
    }
    let Some(&idx) = d.free_outputs.front() else {
        return Err(MOVIE_ERR_NO_OUTPUT_BUFFER);
    };
    let front_eos = d
        .decoded
        .front()
        .is_some_and(|f| f.flags & MOVIE_FLAG_EOS != 0);
    let take_eos = |d: &mut MovieDecoder| {
        let f = d.decoded.pop_front().unwrap_or_default();
        d.free_outputs.pop_front();
        d.eos_sent = true;
        d.acquired += 1;
        let pts = f.pts;
        d.active_outputs.insert(idx, f);
        Acquired {
            idx,
            pts,
            flags: MOVIE_FLAG_EOS,
            remaining: 0,
        }
    };
    if d.is_audio() {
        if d.decoded.is_empty() {
            return Err(MOVIE_ERR_NO_OUTPUT_BUFFER);
        }
        if front_eos {
            // The end of stream only once every buffer handed out came back.
            if d.free_outputs.len() < d.max_outputs() {
                return Err(MOVIE_ERR_NO_OUTPUT_BUFFER);
            }
            return Ok(take_eos(d));
        }
        let f = d.decoded.pop_front().unwrap_or_default();
        d.free_outputs.pop_front();
        d.acquired += 1;
        let mut remaining = d.free_outputs.len().min(d.decoded.len()) as i32;
        if d.decoded
            .front()
            .is_some_and(|f| f.flags & MOVIE_FLAG_EOS != 0)
            && d.free_outputs.len() < d.max_outputs()
        {
            remaining = 0;
        }
        let (pts, flags) = (f.pts, f.flags);
        d.active_outputs.insert(idx, f);
        return Ok(Acquired {
            idx,
            pts,
            flags,
            remaining,
        });
    }
    if d.decoded.is_empty() && d.current_frame.data.is_empty() {
        return Err(MOVIE_ERR_NO_OUTPUT_BUFFER);
    }
    // The video's end of stream once the last real frame has been shown for its time.
    if front_eos
        && d.play_start_ns != 0
        && d.elapsed_us(now) >= d.current_frame.pts + MOVIE_LAST_FRAME_US
    {
        return Ok(take_eos(d));
    }
    d.free_outputs.pop_front();
    let mut pts = d.current_frame.pts;
    if d.play_start_ns != 0 {
        // Wall-clock pacing keeps the guest pulling frames, but a hitch between copies must not run the
        // repeated frame's pts ahead of what we have decoded: that reads as video far ahead of audio and
        // the guest stops feeding both decoders. Follow the clock, capped one frame past the newest
        // decoded frame.
        let newest = d
            .decoded
            .iter()
            .rev()
            .find(|f| f.flags & MOVIE_FLAG_EOS == 0)
            .map_or(d.current_frame.pts, |f| f.pts);
        pts = pts
            .max(d.elapsed_us(now))
            .min(newest.saturating_add(MOVIE_LAST_FRAME_US));
    }
    d.active_outputs.insert(
        idx,
        MovieFrame {
            data: Vec::new(),
            pts,
            flags: 0,
        },
    );
    d.acquired += 1;
    Ok(Acquired {
        idx,
        pts,
        flags: 0,
        remaining: d.free_outputs.len() as i32,
    })
}

/// # Safety
/// Called only by the C++ runtime. Every pointer must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn acnh_movie_acquire_output(
    self_addr: u64,
    out_idx: *mut i32,
    out_pts: *mut i64,
    out_flags: *mut u32,
    out_rem: *mut i32,
) -> u32 {
    let Some(slot) = decoder(self_addr) else {
        return MOVIE_ERR_INVALID;
    };
    if out_idx.is_null() || out_pts.is_null() || out_flags.is_null() || out_rem.is_null() {
        return MOVIE_ERR_INVALID;
    }
    *out_idx = -1;
    *out_pts = 0;
    *out_flags = 0;
    *out_rem = 0;
    let mut d = slot.state.lock_or_recover();
    match acquire_output(&mut d, host_monotonic_ns()) {
        Ok(a) => {
            *out_idx = a.idx;
            *out_pts = a.pts;
            *out_flags = a.flags;
            *out_rem = a.remaining;
            MOVIE_OK
        }
        Err(rc) => rc,
    }
}

/// The bytes output buffer `idx` holds now: its PCM, or the video frame due at this moment.
fn output_bytes(d: &mut MovieDecoder, idx: i32, now: u64) -> Option<&[u8]> {
    if !d.active_outputs.contains_key(&idx) {
        return None;
    }
    if d.is_audio() {
        return d.active_outputs.get(&idx).map(|f| f.data.as_slice());
    }
    d.last_copy_ns = now;
    if d.play_start_ns == 0 {
        d.play_start_ns = now;
        if d.decoded
            .front()
            .is_some_and(|f| f.flags & MOVIE_FLAG_EOS == 0)
        {
            let f = d.decoded.pop_front().unwrap_or_default();
            d.first_pts = f.pts;
            d.current_frame = f;
        } else {
            d.first_pts = d.current_frame.pts;
        }
    } else {
        let elapsed = d.elapsed_us(now);
        while d
            .decoded
            .front()
            .is_some_and(|f| f.flags & MOVIE_FLAG_EOS == 0 && f.pts <= elapsed)
        {
            d.current_frame = d.decoded.pop_front().unwrap_or_default();
        }
    }
    Some(d.current_frame.data.as_slice())
}

/// Copy output buffer `idx` into the game's buffer at `dst` (at most `cap` bytes when `cap` is not 0).
///
/// # Safety
/// Called only by the C++ runtime. `dst` must be 0 or a guest address valid for `cap` bytes of writes;
/// `out_written` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn acnh_movie_copy_output(
    self_addr: u64,
    idx: i32,
    dst: u64,
    cap: usize,
    out_written: *mut usize,
) -> u32 {
    let Some(slot) = decoder(self_addr) else {
        return MOVIE_ERR_INVALID;
    };
    let mut d = slot.state.lock_or_recover();
    let is_audio = d.is_audio();
    let (out_pts, out_flags) = d
        .active_outputs
        .get(&idx)
        .map_or((0, 0), |f| (f.pts, f.flags));
    let n = {
        let Some(bytes) = output_bytes(&mut d, idx, host_monotonic_ns()) else {
            return MOVIE_ERR_INVALID;
        };
        let n = if cap > 0 {
            bytes.len().min(cap)
        } else {
            bytes.len()
        };
        if n > 0 && dst != 0 {
            // SAFETY: the caller guarantees dst is valid for cap bytes of writes, and n <= cap when cap is set.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst as *mut u8, n) };
        }
        n
    };
    d.copied += 1;
    if logs_this(d.copied - 1) {
        host_log(&format!(
            "movie: {} output {}: {n} bytes at {out_pts} us, flags {out_flags:#x}; {} sent, {} decoded, {} acquired, {} released",
            d.kind(),
            d.copied,
            d.sent,
            d.frames,
            d.acquired,
            d.released
        ));
    }
    drop(d);
    if !out_written.is_null() {
        *out_written = n;
    }
    if n > 0 && dst != 0 && !is_audio {
        if let Some(f) = with_host(|h| h.nvn_textures_written).flatten() {
            // SAFETY: f is a host callback installed through acnh_services_set_host; it only marks the range dirty.
            unsafe { f(dst, n) };
        }
    }
    MOVIE_OK
}

/// Give output buffer `idx` back. Returns the events to raise.
#[no_mangle]
pub extern "C" fn acnh_movie_release_output(self_addr: u64, idx: i32) -> u32 {
    let Some(slot) = decoder(self_addr) else {
        return 0;
    };
    let mut d = slot.state.lock_or_recover();
    release_output(&mut d, idx)
}

fn release_output(d: &mut MovieDecoder, idx: i32) -> u32 {
    if d.active_outputs.remove(&idx).is_some() {
        d.free_outputs.push_back(idx);
        d.released += 1;
    }
    if !d.started || d.eos_sent || d.free_outputs.is_empty() {
        return 0;
    }
    let avail = if d.is_audio() {
        d.decoded.front().is_some_and(|f| {
            f.flags & MOVIE_FLAG_EOS == 0 || d.free_outputs.len() >= d.max_outputs()
        })
    } else {
        // Keep at least one repeated video output queued so the game never skips a movie quad (no flicker),
        // without re-signalling VIDEO OUTPUT on every single frame while 2–3 buffers are still in flight:
        // the game's movie thread waits on all 7 events in one MultiWait where VIDEO OUTPUT precedes
        // AUDIO INPUT and AUDIO OUTPUT, so per-frame re-signalling starves audio output.
        d.active_outputs.len() <= 1 && (!d.decoded.is_empty() || !d.current_frame.data.is_empty())
    };
    if avail {
        MOVIE_SIGNAL_OUTPUT
    } else {
        0
    }
}

/// # Safety
/// Called only by the C++ runtime. Both pointers must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn acnh_movie_get_output_buffer_size(
    self_addr: u64,
    out_size: *mut i32,
    out_count: *mut i32,
) -> u32 {
    let Some(slot) = decoder(self_addr) else {
        return MOVIE_ERR_INVALID;
    };
    if out_size.is_null() || out_count.is_null() {
        return MOVIE_ERR_INVALID;
    }
    let d = slot.state.lock_or_recover();
    let w = if d.width > 0 { d.width } else { 1920 };
    let h = if d.height > 0 { d.height } else { 1080 };
    *out_size = if d.is_audio() {
        0x2000 * d.channels.max(1)
    } else {
        w * h * 3 / 2
    };
    *out_count = d.max_outputs() as i32;
    MOVIE_OK
}

/// # Safety
/// Called only by the C++ runtime. Every pointer must be null or valid for writes.
#[no_mangle]
pub unsafe extern "C" fn acnh_movie_get_output_format(
    self_addr: u64,
    out_codec_type: *mut i32,
    out_w: *mut i32,
    out_h: *mut i32,
    out_ch: *mut i32,
    out_sr: *mut i32,
) -> u32 {
    let Some(slot) = decoder(self_addr) else {
        return MOVIE_ERR_INVALID;
    };
    let d = slot.state.lock_or_recover();
    for (p, v) in [
        (out_codec_type, d.codec_type),
        (out_w, d.width),
        (out_h, d.height),
        (out_ch, d.channels),
        (out_sr, d.sample_rate),
    ] {
        if !p.is_null() {
            *p = v;
        }
    }
    MOVIE_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::LockExt;

    static LOG_LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

    extern "C" fn capture_log(msg: *const c_char) {
        LOG_LINES
            .lock_or_recover()
            .push(crate::ffi::cstr_lossy(msg));
    }

    fn with_decoder<R>(addr: u64, f: impl FnOnce(&mut MovieDecoder) -> R) -> R {
        let slot = decoder(addr).expect("decoder");
        let mut d = slot.state.lock_or_recover();
        f(&mut d)
    }

    #[test]
    fn movie_decoder_types_match_the_game() {
        // movie::DecoderType: 1 AVC, 2 VP8, 3 VP9, 4 AAC, 5 Vorbis (#695: 6, 7 and 11 sent every movie to the
        // game's own hardware decoder, which aborts).
        assert!(acnh_movie_handles(2, true));
        assert!(acnh_movie_handles(3, false));
        assert!(acnh_movie_handles(5, true));
        assert!(!acnh_movie_handles(5, false));
        for t in [0, 1, 4, 6, 7, 11] {
            assert!(!acnh_movie_handles(t, true), "type {t}");
        }
    }

    #[test]
    fn vorbis_headers_are_xiph_laced() {
        let mut ident = vec![1u8];
        ident.extend_from_slice(b"vorbis");
        ident.extend_from_slice(&[0, 0, 0, 0, 2, 0x80, 0xbb, 0, 0]);
        ident.resize(30, 0);
        assert_eq!(vorbis_ident_format(&ident), Some((2, 48000)));
        assert_eq!(vorbis_ident_format(&ident[..10]), None);
        let setup = vec![5u8; 600];
        let h = vorbis_headers(&ident, &setup);
        assert_eq!(&h[..3], &[2, 30, 16]);
        assert_eq!(&h[3..33], &ident[..]);
        assert_eq!(h[33], 3);
        assert_eq!(h.len(), 3 + 30 + 16 + 600);
        let long = vec![1u8; 300];
        assert_eq!(&vorbis_headers(&long, &setup)[..4], &[2, 255, 45, 16]);
    }

    #[test]
    fn movie_decoder_lifecycle_and_buffers() {
        let addr = 0x1234_5678u64;
        acnh_movie_create(addr, MOVIE_CODEC_VP9, 4);
        assert_eq!(acnh_movie_configure_video(addr, 64, 32), MOVIE_OK);
        assert_eq!(acnh_movie_start(addr), MOVIE_SIGNAL_INPUT);
        let mut idx = -1i32;
        let mut rem = -1i32;
        // SAFETY: test-only: pointers to locals that outlive the call.
        let rc = unsafe { acnh_movie_acquire_input(addr, &mut idx, &mut rem) };
        assert_eq!(rc, MOVIE_OK);
        assert_eq!((idx, rem), (0, 7));

        // No host codec here: a black frame per input, so the movie still runs.
        let frame = [0u8; 16];
        let mut sig = 0u32;
        // SAFETY: test-only: frame and sig outlive the call.
        let rc = unsafe {
            acnh_movie_send_input(addr, idx, frame.as_ptr(), frame.len(), 0, 0, &mut sig)
        };
        assert_eq!(rc, MOVIE_OK);
        assert_eq!(
            sig,
            MOVIE_SIGNAL_FORMAT | MOVIE_SIGNAL_OUTPUT | MOVIE_SIGNAL_INPUT
        );

        let mut out_idx = -1i32;
        let mut pts = -1i64;
        let mut flags = 0u32;
        // SAFETY: test-only: pointers to locals.
        let rc = unsafe {
            acnh_movie_acquire_output(addr, &mut out_idx, &mut pts, &mut flags, &mut rem)
        };
        assert_eq!((rc, out_idx, pts, flags), (MOVIE_OK, 0, 0, 0));
        let mut buf = vec![0u8; 64 * 32 * 3 / 2];
        let mut written = 0usize;
        // SAFETY: test-only: buf is valid for its length.
        let rc = unsafe {
            acnh_movie_copy_output(
                addr,
                out_idx,
                buf.as_mut_ptr() as u64,
                buf.len(),
                &mut written,
            )
        };
        assert_eq!((rc, written), (MOVIE_OK, buf.len()));
        assert_eq!((buf[0], buf[64 * 32]), (16, 128));
        assert_eq!(
            acnh_movie_release_output(addr, out_idx),
            MOVIE_SIGNAL_OUTPUT
        );

        // The end of stream: no input buffer after it, and the video's end comes once its last frame was shown.
        // SAFETY: test-only.
        let rc = unsafe { acnh_movie_acquire_input(addr, &mut idx, &mut rem) };
        assert_eq!(rc, MOVIE_OK);
        // SAFETY: test-only: a null buffer of size 0.
        let rc = unsafe {
            acnh_movie_send_input(
                addr,
                idx,
                std::ptr::null(),
                0,
                33_000,
                MOVIE_FLAG_EOS,
                &mut sig,
            )
        };
        assert_eq!((rc, sig), (MOVIE_OK, MOVIE_SIGNAL_OUTPUT));
        // SAFETY: test-only.
        let rc = unsafe { acnh_movie_acquire_input(addr, &mut idx, &mut rem) };
        assert_eq!(rc, MOVIE_ERR_NO_BUFFER);
        let (start, first) = with_decoder(addr, |d| (d.play_start_ns, d.first_pts));
        with_decoder(addr, |d| {
            let a = acquire_output(d, start + 1_000).expect("the last frame again");
            assert_eq!(a.flags, 0);
            release_output(d, a.idx);
            let late = start + 1000 * u64::try_from(first + MOVIE_LAST_FRAME_US).unwrap();
            let a = acquire_output(d, late).expect("end of stream");
            assert_eq!(a.flags, MOVIE_FLAG_EOS);
            assert!(acquire_output(d, late).is_err());
        });
        assert_eq!(acnh_movie_stop(addr), MOVIE_OK);
        acnh_movie_destroy(addr);
        assert!(decoder(addr).is_none());
    }

    #[test]
    fn movie_audio_end_of_stream_waits_for_buffers() {
        let addr = 0x2234_5678u64;
        acnh_movie_create(addr, MOVIE_CODEC_VORBIS, 1);
        acnh_movie_start(addr);
        with_decoder(addr, |d| {
            d.push(vec![1, 2, 3, 4], 10, 0);
            d.push(Vec::new(), 20, MOVIE_FLAG_EOS);
            let a = acquire_output(d, 0).expect("pcm");
            assert_eq!((a.pts, a.flags, a.remaining), (10, 0, 0));
            // Not while that buffer is out.
            assert_eq!(acquire_output(d, 0).err(), Some(MOVIE_ERR_NO_OUTPUT_BUFFER));
            assert_eq!(release_output(d, a.idx), MOVIE_SIGNAL_OUTPUT);
            let a = acquire_output(d, 0).expect("end of stream");
            assert_eq!(a.flags, MOVIE_FLAG_EOS);
        });
        acnh_movie_destroy(addr);
    }

    fn video_decoder_playing(play_start_ns: u64) -> MovieDecoder {
        MovieDecoder {
            codec_type: MOVIE_CODEC_VP9,
            started: true,
            play_start_ns,
            free_outputs: (0..MOVIE_VIDEO_OUTPUTS as i32).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn movie_hitch_does_not_run_repeated_video_pts_ahead() {
        let start = 1_000u64;
        let mut d = video_decoder_playing(start);
        d.push(vec![1], 0, 0);
        d.push(vec![2], 33_000, 0);
        d.push(vec![3], 66_000, 0);
        let newest = 66_000;
        // A one-second stall between copies, before any audio came out.
        let a = acquire_output(&mut d, start + 1_000_000_000).expect("a repeated frame");
        assert_eq!(a.flags, 0);
        assert!(
            a.pts <= newest + MOVIE_LAST_FRAME_US,
            "pts {} ran more than one frame past the newest decoded frame {newest}",
            a.pts
        );
    }

    #[test]
    fn movie_normal_playback_timing_is_unchanged() {
        let start = 1_000u64;
        let mut d = video_decoder_playing(start);
        d.push(vec![1], 0, 0);
        d.push(vec![2], 33_000, 0);
        d.push(vec![3], 66_000, 0);
        // 20 ms in, with frames decoded further ahead: the repeated frame follows the clock.
        let a = acquire_output(&mut d, start + 20_000 * 1_000).expect("a repeated frame");
        assert_eq!(a.pts, 20_000);
    }

    #[test]
    fn movie_video_end_of_stream_still_follows_the_last_frame_time() {
        let start = 1_000u64;
        let mut d = video_decoder_playing(start);
        // As after the last real frame was copied: it is current, and only the EOS marker is still queued.
        d.current_frame = MovieFrame {
            data: vec![1],
            pts: 33_000,
            flags: 0,
        };
        d.push(Vec::new(), 66_000, MOVIE_FLAG_EOS);
        let early = acquire_output(&mut d, start + 10_000 * 1_000).expect("the last frame again");
        assert_eq!(early.flags, 0);
        release_output(&mut d, early.idx);
        let last_pts = 33_000u64;
        let after_last = start + (last_pts + MOVIE_LAST_FRAME_US as u64 + 1) * 1_000;
        let eos = acquire_output(&mut d, after_last).expect("end of stream");
        assert_eq!(eos.flags, MOVIE_FLAG_EOS);
        assert!(acquire_output(&mut d, after_last).is_err());
    }

    #[test]
    fn movie_input_backpressure() {
        let mut d = MovieDecoder {
            codec_type: MOVIE_CODEC_VP9,
            started: true,
            ..Default::default()
        };
        for _ in 0..12 {
            d.push(vec![0], 0, 0);
        }
        assert!(!should_wait(&d, 1_000)); // not rendering yet
        d.play_start_ns = 1;
        d.last_copy_ns = 1_000;
        assert!(should_wait(&d, 2_000));
        assert!(!should_wait(&d, 100_000_000)); // not drawn for 60 ms: never block
        d.started = false;
        assert!(!should_wait(&d, 2_000)); // stopped (skip)
    }

    #[test]
    fn first_twenty_inputs_are_logged() {
        let _g = crate::test_lock::lock();
        LOG_LINES.lock_or_recover().clear();
        crate::ffi::set_log(Some(capture_log));

        let addr = 0x3234_5678u64;
        acnh_movie_create(addr, MOVIE_CODEC_VORBIS, 1);
        acnh_movie_start(addr);
        let frame = [0u8; 16];
        let mut sig = 0u32;
        for i in 0..25 {
            let mut idx = -1i32;
            let mut rem = -1i32;
            // SAFETY: test-only: pointers to locals that outlive the call.
            let rc = unsafe { acnh_movie_acquire_input(addr, &mut idx, &mut rem) };
            assert_eq!(rc, MOVIE_OK);
            // SAFETY: test-only: frame and sig outlive the call.
            let rc = unsafe {
                acnh_movie_send_input(
                    addr,
                    idx,
                    frame.as_ptr(),
                    frame.len(),
                    i * 1_000,
                    0,
                    &mut sig,
                )
            };
            assert_eq!(rc, MOVIE_OK);
        }
        let lines = LOG_LINES.lock_or_recover().clone();
        let inputs = lines
            .iter()
            .filter(|line| line.contains("audio input "))
            .count();
        assert_eq!(inputs, 20, "lines: {lines:?}");
        // The counter itself: 25 events log the first 20, then every 300th as before.
        assert_eq!((0..25).filter(|n| logs_this(*n)).count(), 20);
        assert!(!logs_this(299));
        assert!(logs_this(300));
        acnh_movie_destroy(addr);
    }

    fn video_decoder_playing(play_start_ns: u64) -> MovieDecoder {
        MovieDecoder {
            codec_type: MOVIE_CODEC_VP9,
            started: true,
            play_start_ns,
            free_outputs: (0..MOVIE_VIDEO_OUTPUTS as i32).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn video_release_output_does_not_flood_signal_while_queue_is_full() {
        let start = 1_000u64;
        let mut d = video_decoder_playing(start);
        d.push(vec![16; 64], 0, 0);
        // Acquire all 4 video output buffers, as the game's movie thread does.
        let mut out = Vec::new();
        for _ in 0..MOVIE_VIDEO_OUTPUTS {
            out.push(acquire_output(&mut d, start).expect("video output").idx);
        }
        assert_eq!(d.active_outputs.len(), 4);
        // Releasing down to 3 and 2 active buffers must NOT re-signal VIDEO OUTPUT:
        // that leaves the guest MultiWait free to service AUDIO INPUT / AUDIO OUTPUT.
        assert_eq!(release_output(&mut d, out[0]), 0);
        assert_eq!(release_output(&mut d, out[1]), 0);
        // Releasing down to 1 active buffer signals refill before the queue can run empty (no flicker).
        assert_eq!(release_output(&mut d, out[2]), MOVIE_SIGNAL_OUTPUT);
        assert_eq!(release_output(&mut d, out[3]), MOVIE_SIGNAL_OUTPUT);
    }

    #[test]
    fn video_send_input_gates_output_signal_when_buffers_are_already_queued() {
        let addr = 0x4234_5678u64;
        acnh_movie_create(addr, MOVIE_CODEC_VP9, 4);
        assert_eq!(acnh_movie_configure_video(addr, 64, 32), MOVIE_OK);
        assert_eq!(acnh_movie_start(addr), MOVIE_SIGNAL_INPUT);

        let frame = [0u8; 16];
        let mut idx = -1i32;
        let mut rem = -1i32;
        let mut sig = 0u32;
        // SAFETY: test-only pointers to locals.
        unsafe {
            assert_eq!(acnh_movie_acquire_input(addr, &mut idx, &mut rem), MOVIE_OK);
            assert_eq!(
                acnh_movie_send_input(addr, idx, frame.as_ptr(), frame.len(), 0, 0, &mut sig),
                MOVIE_OK
            );
        }
        assert_ne!(sig & MOVIE_SIGNAL_OUTPUT, 0);

        // Acquire 2 output buffers so the game already has a healthy video queue.
        for _ in 0..2 {
            let mut oidx = -1i32;
            let mut pts = 0i64;
            let mut flags = 0u32;
            // SAFETY: test-only pointers to locals.
            unsafe {
                assert_eq!(
                    acnh_movie_acquire_output(addr, &mut oidx, &mut pts, &mut flags, &mut rem),
                    MOVIE_OK
                );
            }
        }
        // Decoding a regular video frame while >= 2 outputs are already active must NOT flood VIDEO OUTPUT.
        // SAFETY: test-only pointers to locals.
        unsafe {
            assert_eq!(acnh_movie_acquire_input(addr, &mut idx, &mut rem), MOVIE_OK);
            assert_eq!(
                acnh_movie_send_input(addr, idx, frame.as_ptr(), frame.len(), 33_000, 0, &mut sig),
                MOVIE_OK
            );
        }
        assert_eq!(sig & MOVIE_SIGNAL_OUTPUT, 0);
        assert_ne!(sig & MOVIE_SIGNAL_INPUT, 0);

        // End of stream still signals VIDEO OUTPUT even with active buffers queued.
        // SAFETY: test-only pointers to locals.
        unsafe {
            assert_eq!(acnh_movie_acquire_input(addr, &mut idx, &mut rem), MOVIE_OK);
            assert_eq!(
                acnh_movie_send_input(
                    addr,
                    idx,
                    std::ptr::null(),
                    0,
                    66_000,
                    MOVIE_FLAG_EOS,
                    &mut sig
                ),
                MOVIE_OK
            );
        }
        assert_ne!(sig & MOVIE_SIGNAL_OUTPUT, 0);
        acnh_movie_destroy(addr);
    }

    #[test]
    fn movie_hitch_does_not_run_repeated_video_pts_ahead() {
        let start = 1_000u64;
        let mut d = video_decoder_playing(start);
        d.push(vec![1], 0, 0);
        d.push(vec![2], 33_000, 0);
        d.push(vec![3], 66_000, 0);
        let newest = 66_000;
        let a = acquire_output(&mut d, start + 1_000_000_000).expect("a repeated frame");
        assert_eq!(a.flags, 0);
        assert!(
            a.pts <= newest + MOVIE_LAST_FRAME_US,
            "pts {} ran more than one frame past the newest decoded frame {newest}",
            a.pts
        );
    }

    #[test]
    fn movie_normal_playback_timing_is_unchanged() {
        let start = 1_000u64;
        let mut d = video_decoder_playing(start);
        d.push(vec![1], 0, 0);
        d.push(vec![2], 33_000, 0);
        d.push(vec![3], 66_000, 0);
        let a = acquire_output(&mut d, start + 20_000 * 1_000).expect("a repeated frame");
        assert_eq!(a.pts, 20_000);
    }

    #[test]
    fn movie_video_end_of_stream_still_follows_the_last_frame_time() {
        let start = 1_000u64;
        let mut d = video_decoder_playing(start);
        d.current_frame = MovieFrame {
            data: vec![1],
            pts: 33_000,
            flags: 0,
        };
        d.push(Vec::new(), 66_000, MOVIE_FLAG_EOS);
        let early = acquire_output(&mut d, start + 10_000 * 1_000).expect("the last frame again");
        assert_eq!(early.flags, 0);
        release_output(&mut d, early.idx);
        let last_pts = 33_000u64;
        let after_last = start + (last_pts + MOVIE_LAST_FRAME_US as u64 + 1) * 1_000;
        let eos = acquire_output(&mut d, after_last).expect("end of stream");
        assert_eq!(eos.flags, MOVIE_FLAG_EOS);
        assert!(acquire_output(&mut d, after_last).is_err());
    }

    #[test]
    fn movie_send_input_does_not_block_copy_or_release_output() {
        use std::sync::atomic::AtomicBool;
        use std::sync::Condvar;

        static DECODE_GATE: (Mutex<(bool, bool)>, Condvar) =
            (Mutex::new((false, false)), Condvar::new());
        static CLOSED: AtomicBool = AtomicBool::new(false);

        unsafe extern "C" fn test_open(
            _codec_type: i32,
            _channels: i32,
            _extra: *const u8,
            _extra_len: usize,
        ) -> *mut c_void {
            std::ptr::dangling_mut::<c_void>()
        }
        unsafe extern "C" fn test_close(_ctx: *mut c_void, _codec_type: i32) {
            CLOSED.store(true, Ordering::SeqCst);
        }
        unsafe extern "C" fn test_decode_video(
            _ctx: *mut c_void,
            _codec_type: i32,
            _data: *const u8,
            _size: usize,
            out: *mut u8,
            written: *mut usize,
            ow: *mut i32,
            oh: *mut i32,
        ) -> bool {
            {
                let mut g = DECODE_GATE.0.lock_or_recover();
                g.0 = true;
                DECODE_GATE.1.notify_all();
                while !g.1 {
                    g = DECODE_GATE.1.wait(g).unwrap_or_else(|e| e.into_inner());
                }
            }
            let n = (64 * 32 * 3 / 2).min(*written);
            std::ptr::write_bytes(out, 42, n);
            *written = n;
            *ow = 64;
            *oh = 32;
            true
        }

        let _g = crate::test_lock::lock();
        {
            let mut g = DECODE_GATE.0.lock_or_recover();
            *g = (false, false);
        }
        CLOSED.store(false, Ordering::SeqCst);

        struct HostGuard(Option<AcnhServicesHost>);
        impl Drop for HostGuard {
            fn drop(&mut self) {
                *HOST.lock_or_recover() = self.0.take();
            }
        }
        let _host_guard = HostGuard(HOST.lock_or_recover().take());
        // SAFETY: AcnhServicesHost is a repr(C) struct of Option<fn> pointers, so all-zero is all-None.
        let mut h: AcnhServicesHost = unsafe { std::mem::zeroed() };
        h.movie_codec_open = Some(test_open);
        h.movie_codec_close = Some(test_close);
        h.movie_codec_decode_video = Some(test_decode_video);
        *HOST.lock_or_recover() = Some(h);

        let addr = 0x5234_5678u64;
        acnh_movie_create(addr, MOVIE_CODEC_VP9, 4);
        assert_eq!(acnh_movie_configure_video(addr, 64, 32), MOVIE_OK);
        assert_eq!(acnh_movie_start(addr), MOVIE_SIGNAL_INPUT);
        // Seed one output so the render thread has an active frame to copy/release while decode runs.
        with_decoder(addr, |d| {
            d.push(vec![7u8; 64 * 32 * 3 / 2], 0, 0);
        });
        let mut out_idx = -1i32;
        let mut pts = 0i64;
        let mut flags = 0u32;
        let mut rem = 0i32;
        // SAFETY: test-only pointers to locals.
        unsafe {
            assert_eq!(
                acnh_movie_acquire_output(addr, &mut out_idx, &mut pts, &mut flags, &mut rem),
                MOVIE_OK
            );
        }

        let mut in_idx = -1i32;
        // SAFETY: test-only pointers to locals.
        unsafe {
            assert_eq!(
                acnh_movie_acquire_input(addr, &mut in_idx, &mut rem),
                MOVIE_OK
            );
        }

        let worker = std::thread::spawn(move || {
            let pkt = [9u8; 16];
            let mut sig = 0u32;
            // SAFETY: test-only pointers to locals.
            unsafe {
                acnh_movie_send_input(addr, in_idx, pkt.as_ptr(), pkt.len(), 33_000, 0, &mut sig)
            }
        });

        // Wait until the worker is paused inside `test_decode_video`.
        {
            let mut g = DECODE_GATE.0.lock_or_recover();
            while !g.0 {
                g = DECODE_GATE.1.wait(g).unwrap_or_else(|e| e.into_inner());
            }
        }

        // Copy and release MUST complete immediately without blocking on the in-flight decode.
        let mut dst = vec![0u8; 64 * 32 * 3 / 2];
        let mut written = 0usize;
        // SAFETY: test-only buffer valid for its length.
        let rc = unsafe {
            acnh_movie_copy_output(
                addr,
                out_idx,
                dst.as_mut_ptr() as u64,
                dst.len(),
                &mut written,
            )
        };
        assert_eq!((rc, written, dst[0]), (MOVIE_OK, dst.len(), 7));
        assert_eq!(
            acnh_movie_release_output(addr, out_idx),
            MOVIE_SIGNAL_OUTPUT
        );

        // Let the decode finish and verify the decoded frame is pushed cleanly.
        {
            let mut g = DECODE_GATE.0.lock_or_recover();
            g.1 = true;
            DECODE_GATE.1.notify_all();
        }
        assert_eq!(worker.join().unwrap(), MOVIE_OK);
        with_decoder(addr, |d| {
            assert_eq!(d.frames, 1);
            assert_eq!(d.free_inputs.len(), MOVIE_INPUTS);
        });

        acnh_movie_destroy(addr);
        assert!(CLOSED.load(Ordering::SeqCst));
    }

    #[test]
    fn movie_active_tracking_and_diag_1hz_formatting() {
        let _g = crate::test_lock::lock();
        assert!(
            format_movie_diag_1hz(200, 200, 60, 60, 0, 0, 0, 0, MovieDiag::default(), "none")
                .is_none()
        );

        let addr = 0x6234_5678u64;
        acnh_movie_create(addr, MOVIE_CODEC_VP9, 4);
        assert!(!movie_is_active());
        acnh_movie_start(addr);
        assert!(movie_is_active());
        let diag = movie_diag_snapshot();
        assert!(diag.video.is_some());
        let line = format_movie_diag_1hz(
            400,
            200,
            60,
            60,
            48_000,
            48_000,
            2,
            1,
            diag,
            "waits=60 total=900.0ms max=16.7ms addr=501234@sdk+13c278",
        )
        .expect("diag line");
        assert!(line.contains("audren ticks=400 (+200) updates=60 (+60)"));
        assert!(line.contains("audio_out samples=48000 (+48000) q=2 rel=1"));
        assert!(line.contains("vid s=0 d=0 a=0 c=0 r=0 q=0 act=0"));
        assert!(line.contains("main_wait waits=60"));

        acnh_movie_stop(addr);
        acnh_movie_stop(addr); // idempotent: never underflows
        assert!(!movie_is_active());
        acnh_movie_start(addr);
        assert!(movie_is_active());
        acnh_movie_destroy(addr); // destroy without stop still decrements
        assert!(!movie_is_active());
    }
}
