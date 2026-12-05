//! Split from the old `services.rs` (issue #356).
//!
//! The game's `movie::Decoder` (an Android MediaCodec-style API) for the codecs we decode in software: VP8 and VP9
//! (libvpx) and Vorbis (libvorbis), through the C++ host. The C++ side (`services_wrapper.cpp`) does every guest
//! call (MediaData, Buffer, os::SignalEvent); this file holds each decoder's buffers, timing and end of stream, as
//! upstream's `hle_movie.cpp` did. The functions that change what the game may do next return a mask of the
//! decoder's events to signal (`MOVIE_SIGNAL_*`).

use super::*;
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
    pub(crate) frames: u64,
    pub(crate) sent: u64,
    pub(crate) acquired: u64,
    pub(crate) copied: u64,
    pub(crate) released: u64,
    pub(crate) codec_ctx: usize, // the host codec (*mut c_void as usize, for Send); 0 when none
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

type Shared = Arc<Mutex<MovieDecoder>>;
pub(crate) static MOVIE_DECODERS: Mutex<BTreeMap<u64, Shared>> = Mutex::new(BTreeMap::new());

fn decoder(self_addr: u64) -> Option<Shared> {
    MOVIE_DECODERS.lock_or_recover().get(&self_addr).cloned()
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
    MOVIE_DECODERS
        .lock_or_recover()
        .insert(self_addr, Arc::new(Mutex::new(d)));
}

#[no_mangle]
pub extern "C" fn acnh_movie_destroy(self_addr: u64) {
    let Some(d) = MOVIE_DECODERS.lock_or_recover().remove(&self_addr) else {
        return;
    };
    let d = d.lock_or_recover();
    if d.codec_ctx != 0 {
        if let Some(f) = with_host(|h| h.movie_codec_close).flatten() {
            // SAFETY: f is a host callback installed through acnh_services_set_host; the C++ host keeps it valid for the process lifetime, and codec_ctx is the live codec it returned from movie_codec_open.
            unsafe { f(d.codec_ctx as *mut c_void, d.codec_type) };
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

fn open_codec(d: &MovieDecoder, extra: &[u8]) -> usize {
    let Some(open) = with_host(|h| h.movie_codec_open).flatten() else {
        return 0;
    };
    // SAFETY: open is a host callback installed through acnh_services_set_host; the C++ host keeps it valid for the process lifetime, and extra is a live slice of the length passed.
    unsafe { open(d.codec_type, d.channels, extra.as_ptr(), extra.len()) as usize }
}

/// Configure for video: the size from the game's MediaData, then the libvpx decoder.
#[no_mangle]
pub extern "C" fn acnh_movie_configure_video(self_addr: u64, width: i32, height: i32) -> u32 {
    let Some(d) = decoder(self_addr) else {
        return MOVIE_ERR_INVALID;
    };
    let mut d = d.lock_or_recover();
    d.width = width & !1;
    d.height = height & !1;
    let ctx = open_codec(&d, &[]);
    d.codec_ctx = ctx;
    host_log(&format!(
        "movie: configure {width}x{height}, output format {}; {} decoder {}",
        d.out_format,
        if d.codec_type == MOVIE_CODEC_VP8 {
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
    let Some(d) = decoder(self_addr) else {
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
    let mut d = d.lock_or_recover();
    let format = vorbis_ident_format(ident);
    if let Some((channels, rate)) = format {
        d.channels = channels;
        d.sample_rate = rate;
    }
    let ctx = if format.is_some() && !setup.is_empty() {
        open_codec(&d, &vorbis_headers(ident, setup))
    } else {
        0
    };
    d.codec_ctx = ctx;
    host_log(&format!(
        "movie: Vorbis decoder {} ({} channels, {} Hz; headers {} + {} bytes)",
        if ctx != 0 { "ready" } else { "failed" },
        d.channels,
        d.sample_rate,
        ident.len(),
        setup.len()
    ));
    MOVIE_OK
}

#[no_mangle]
pub extern "C" fn acnh_movie_register_events(self_addr: u64, events: u64) -> u32 {
    let Some(d) = decoder(self_addr) else {
        return MOVIE_ERR_INVALID;
    };
    if events == 0 {
        return MOVIE_ERR_INVALID;
    }
    d.lock_or_recover().events = events;
    MOVIE_OK
}

/// The guest `movie::DecoderEvents*` the game registered (0 when none).
#[no_mangle]
pub extern "C" fn acnh_movie_events(self_addr: u64) -> u64 {
    decoder(self_addr).map_or(0, |d| d.lock_or_recover().events)
}

/// The guest address of input buffer `idx` (0 when it is not allocated yet, or out of range).
#[no_mangle]
pub extern "C" fn acnh_movie_input_buffer(self_addr: u64, idx: i32) -> u64 {
    let Some(d) = decoder(self_addr) else {
        return 0;
    };
    let d = d.lock_or_recover();
    usize::try_from(idx)
        .ok()
        .and_then(|i| d.inputs.get(i).copied())
        .unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn acnh_movie_set_input_buffer(self_addr: u64, idx: i32, addr: u64) {
    if let Some(d) = decoder(self_addr) {
        let mut d = d.lock_or_recover();
        if let Some(slot) = usize::try_from(idx).ok().and_then(|i| d.inputs.get_mut(i)) {
            *slot = addr;
        }
    }
}

/// Start: every buffer free. Signals input.
#[no_mangle]
pub extern "C" fn acnh_movie_start(self_addr: u64) -> u32 {
    let Some(d) = decoder(self_addr) else {
        return 0;
    };
    let mut d = d.lock_or_recover();
    d.started = true;
    d.reset_buffers();
    MOVIE_SIGNAL_INPUT
}

/// Flush (and Reset): drop everything in flight.
#[no_mangle]
pub extern "C" fn acnh_movie_flush(self_addr: u64) -> u32 {
    let Some(d) = decoder(self_addr) else {
        return MOVIE_ERR_INVALID;
    };
    let mut d = d.lock_or_recover();
    d.decoded.clear();
    d.active_outputs.clear();
    d.current_frame = MovieFrame::default();
    d.reset_buffers();
    MOVIE_OK
}

#[no_mangle]
pub extern "C" fn acnh_movie_stop(self_addr: u64) -> u32 {
    if let Some(d) = decoder(self_addr) {
        d.lock_or_recover().started = false;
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
    let Some(d) = decoder(self_addr) else {
        return MOVIE_ERR_INVALID;
    };
    if out_idx.is_null() || out_rem.is_null() {
        return MOVIE_ERR_INVALID;
    }
    *out_idx = -1;
    *out_rem = 0;
    let mut d = d.lock_or_recover();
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
    let Some(d) = decoder(self_addr) else {
        return false;
    };
    let d = d.lock_or_recover();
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

fn decode(d: &mut MovieDecoder, data: &[u8], pts: i64, flags: u32) {
    let eos = |d: &mut MovieDecoder| {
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
    };
    if data.is_empty() {
        if flags & MOVIE_FLAG_EOS == 0 {
            // An empty packet that is not the end of stream has nothing to decode.
            log_dropped_packet(d, pts, 0);
        }
        return eos(d);
    }
    if d.is_audio() {
        let f = with_host(|h| h.movie_codec_decode_audio).flatten();
        if let (Some(f), true) = (f, d.codec_ctx != 0) {
            let mut out = vec![0u8; 0x10000];
            let mut written = out.len();
            let (mut ch, mut sr) = (0i32, 0i32);
            // SAFETY: f is a host callback installed through acnh_services_set_host; the C++ host keeps it valid for the process lifetime, codec_ctx is the live codec it returned, and every pointer is a live buffer of the length passed.
            let ok = unsafe {
                f(
                    d.codec_ctx as *mut c_void,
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
                d.push(out, pts, 0);
                d.frames += 1;
            } else if !ok {
                log_decode_error(d, pts, data.len());
            }
        } else {
            log_ignored_packet(d, pts, data.len());
        }
        return eos(d);
    }
    let f = with_host(|h| h.movie_codec_decode_video).flatten();
    if let (Some(f), true) = (f, d.codec_ctx != 0) {
        let (w, h) = (d.width.max(1920) as usize, d.height.max(1080) as usize);
        let mut out = vec![0u8; w * h * 3 / 2];
        let mut written = out.len();
        let (mut ow, mut oh) = (0i32, 0i32);
        // SAFETY: as above.
        let ok = unsafe {
            f(
                d.codec_ctx as *mut c_void,
                d.codec_type,
                data.as_ptr(),
                data.len(),
                out.as_mut_ptr(),
                &mut written,
                &mut ow,
                &mut oh,
            )
        };
        if ok && written > 0 {
            if d.width == 0 {
                d.width = ow;
                d.height = oh;
            }
            out.truncate(written);
            d.push(out, pts, 0);
            d.frames += 1;
        } else if !ok {
            log_decode_error(d, pts, data.len());
        }
    } else if d.width > 0 && d.height > 0 {
        // No libvpx: black frames, so the movie still runs its course.
        let luma = d.width as usize * d.height as usize;
        let mut nv12 = vec![16u8; luma * 3 / 2];
        nv12[luma..].fill(128);
        d.push(nv12, pts, 0);
        d.frames += 1;
    } else {
        log_ignored_packet(d, pts, data.len());
    }
    eos(d)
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
    let Some(d) = decoder(self_addr) else {
        return MOVIE_ERR_INVALID;
    };
    let mut d = d.lock_or_recover();
    if idx < 0 || idx as usize >= MOVIE_INPUTS {
        return MOVIE_ERR_INVALID;
    }
    if !d.started {
        log_ignored_packet(&mut d, pts, size);
        return MOVIE_OK;
    }
    let bytes = if data.is_null() || size == 0 {
        &[][..]
    } else {
        // SAFETY: the caller guarantees data is valid for size bytes.
        unsafe { std::slice::from_raw_parts(data, size) }
    };
    let before = d.decoded.len();
    decode(&mut d, bytes, pts, flags);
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
    if grew && !d.free_outputs.is_empty() && !d.eos_sent {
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
    let Some(d) = decoder(self_addr) else {
        return MOVIE_ERR_INVALID;
    };
    if out_idx.is_null() || out_pts.is_null() || out_flags.is_null() || out_rem.is_null() {
        return MOVIE_ERR_INVALID;
    }
    *out_idx = -1;
    *out_pts = 0;
    *out_flags = 0;
    *out_rem = 0;
    let mut d = d.lock_or_recover();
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
    let Some(d) = decoder(self_addr) else {
        return MOVIE_ERR_INVALID;
    };
    let mut d = d.lock_or_recover();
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
    let Some(d) = decoder(self_addr) else {
        return 0;
    };
    let mut d = d.lock_or_recover();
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
        !d.decoded.is_empty() || !d.current_frame.data.is_empty()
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
    let Some(d) = decoder(self_addr) else {
        return MOVIE_ERR_INVALID;
    };
    if out_size.is_null() || out_count.is_null() {
        return MOVIE_ERR_INVALID;
    }
    let d = d.lock_or_recover();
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
    let Some(d) = decoder(self_addr) else {
        return MOVIE_ERR_INVALID;
    };
    let d = d.lock_or_recover();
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
        let d = decoder(addr).expect("decoder");
        let mut d = d.lock_or_recover();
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
}
