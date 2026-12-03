//! The SDL hosts' audio stream: an S16, 48 kHz default playback device fed from the queue of
//! submitted buffers.
//!
//! Ported from the `// ---- audio: SDL3 stream ...` block in the former Windows host wrapper
//! (`platform_win_host.cpp` now holds the hooks) and the former Linux, macOS and iOS host wrappers
//! (the C++ hooks now in `platform_unix_host.cpp`, iOS's remainder in `platform_mac_wrapper.cpp`). The pure parts (the
//! frame chunk and the ring) carry the same behaviour as `sdl_audio_frame.h` and
//! `sdl_audio_queue.h`.

use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicPtr, Ordering};
use std::sync::Mutex;

use super::sys::*;
use crate::ffi::host_log;
use crate::platform::acnh_platform_headless;
use crate::sync::LockExt;

/// `nx::plat::AudioDone`: called on the audio thread when a submitted buffer has been played.
pub type AudioDone = extern "C" fn(*mut c_void);

const CAPACITY: usize = 16;
const CALLBACK_BUF: usize = 4096;

/// One submitted buffer the callback has not finished playing.
#[derive(Clone, Copy)]
struct Pending {
    data: *const u8,
    size: usize,
    pos: usize,
    ctx: *mut c_void,
}

impl Pending {
    const EMPTY: Self = Self {
        data: std::ptr::null(),
        size: 0,
        pos: 0,
        ctx: std::ptr::null_mut(),
    };
}

/// `SdlAudioQueue`: a 16-slot ring of submitted buffers. The HLE caps its queue at 12 buffers;
/// extra slots leave room for transitions between output paths.
struct PendingQueue {
    entries: [Pending; CAPACITY],
    head: usize,
    size: usize,
}

impl PendingQueue {
    const fn new() -> Self {
        Self {
            entries: [Pending::EMPTY; CAPACITY],
            head: 0,
            size: 0,
        }
    }

    fn push_back(&mut self, pending: Pending) -> bool {
        if self.size == CAPACITY {
            return false;
        }
        let mut tail = self.head + self.size;
        if tail >= CAPACITY {
            tail -= CAPACITY;
        }
        self.entries[tail] = pending;
        self.size += 1;
        true
    }

    fn front_mut(&mut self) -> &mut Pending {
        &mut self.entries[self.head]
    }

    fn pop_front(&mut self) {
        self.entries[self.head] = Pending::EMPTY;
        self.head = next(self.head);
        self.size -= 1;
    }

    fn is_empty(&self) -> bool {
        self.size == 0
    }

    fn len(&self) -> usize {
        self.size
    }
}

fn next(index: usize) -> usize {
    if index + 1 == CAPACITY {
        0
    } else {
        index + 1
    }
}

// SAFETY: the queue holds raw pointers to buffers the game owns until its `done` callback runs; it
// is only touched under `PENDING`'s mutex, and the pointers are not used after that callback.
unsafe impl Send for PendingQueue {}

/// The contexts of the buffers one fill step finished, in playback order.
struct Finished {
    ctxs: [*mut c_void; CAPACITY],
    len: usize,
}

impl Finished {
    const fn new() -> Self {
        Self {
            ctxs: [std::ptr::null_mut(); CAPACITY],
            len: 0,
        }
    }

    fn push(&mut self, ctx: *mut c_void) {
        self.ctxs[self.len] = ctx;
        self.len += 1;
    }

    fn slice(&self) -> &[*mut c_void] {
        &self.ctxs[..self.len]
    }
}

/// `sdl_audio_frame_chunk`: SDL rejects partial source frames, so round down to whole frames and
/// always ask for at least one.
fn frame_chunk(additional: i32, capacity: i32, frame_bytes: i32) -> i32 {
    let n = additional.min(capacity);
    frame_bytes.max(n - n % frame_bytes)
}

/// Copies up to `n` bytes from the queue into `buf`, zeros the rest on an underrun, and returns the
/// contexts of the buffers that finished.
fn fill_from_queue(queue: &mut PendingQueue, buf: &mut [u8], n: usize) -> Finished {
    let out = &mut buf[..n];
    let mut filled = 0;
    let mut finished = Finished::new();
    while filled < n && !queue.is_empty() {
        let pending = queue.front_mut();
        let take = (n - filled).min(pending.size - pending.pos);
        if take > 0 {
            // SAFETY: the buffer was submitted with at least `size` bytes and `pos <= size`, so the
            // source range is valid; `out` has `n` bytes and `filled + take <= n`.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    pending.data.add(pending.pos),
                    out.as_mut_ptr().add(filled),
                    take,
                );
            }
        }
        filled += take;
        pending.pos += take;
        if pending.pos == pending.size {
            finished.push(pending.ctx);
            queue.pop_front();
        }
    }
    out[filled..].fill(0);
    finished
}

static DONE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static STREAM: AtomicPtr<SdlAudioStream> = AtomicPtr::new(std::ptr::null_mut());
static FRAME_BYTES: AtomicI32 = AtomicI32::new(4);
static PENDING: Mutex<PendingQueue> = Mutex::new(PendingQueue::new());

extern "C" fn audio_callback(
    _userdata: *mut c_void,
    stream: *mut SdlAudioStream,
    additional: i32,
    _total: i32,
) {
    let frame_bytes = FRAME_BYTES.load(Ordering::Acquire);
    let max_chunk = CALLBACK_BUF as i32 - CALLBACK_BUF as i32 % frame_bytes;
    let mut buf = [0u8; CALLBACK_BUF];
    let mut additional = additional;
    while additional > 0 {
        let n = frame_chunk(additional, max_chunk, frame_bytes);
        let finished = {
            let mut queue = PENDING.lock_or_recover();
            fill_from_queue(&mut queue, &mut buf, n as usize)
        };
        let window = super::window::window();
        // SAFETY: `window` is the live SDL window SDL gave us, or null, which is checked.
        let focused = window.is_null()
            || (unsafe { SDL_GetWindowFlags(window) } & SDL_WINDOW_INPUT_FOCUS) != 0;
        // SAFETY: `buf[..n]` holds `n / 2` writable i16 samples.
        unsafe {
            crate::platform::acnh_platform_apply_gain(
                buf.as_mut_ptr().cast::<i16>(),
                (n / 2) as usize,
                focused,
            );
        }
        // SAFETY: `stream` is the live stream SDL passed to the callback; `buf[..n]` is readable.
        if !unsafe { SDL_PutAudioStreamData(stream, buf.as_ptr().cast(), n) } {
            host_log(&format!("audio: SDL_PutAudioStreamData: {}", sdl_error()));
        }
        let done = DONE.load(Ordering::Acquire);
        if !done.is_null() {
            // SAFETY: `done` was stored from a valid `AudioDone` in `acnh_platform_audio_open`.
            let done: AudioDone = unsafe { std::mem::transmute(done) };
            for &ctx in finished.slice() {
                done(ctx);
            }
        }
        additional -= n;
    }
}

/// `audio_open`: opens the default playback device as an S16, `channels`-channel, 48 kHz stream.
#[no_mangle]
pub extern "C" fn acnh_platform_audio_open(done: AudioDone, channels: i32) -> bool {
    DONE.store(done as *const () as *mut c_void, Ordering::Release);
    // Headless test runs (and NX_MUTE=1) are silent: no device, the callers pace themselves with a timer.
    if acnh_platform_headless() || std::env::var_os("NX_MUTE").is_some() {
        return false;
    }
    FRAME_BYTES.store(channels * 2, Ordering::Release);
    let spec = SdlAudioSpec {
        format: SDL_AUDIO_S16LE,
        channels,
        freq: 48_000,
    };
    // SAFETY: `spec` is a live `SDL_AudioSpec` for the call; SDL keeps its own copy.
    let stream = unsafe {
        SDL_OpenAudioDeviceStream(
            SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK,
            &spec,
            Some(audio_callback),
            std::ptr::null_mut(),
        )
    };
    if stream.is_null() {
        host_log(&format!("audio: {}", sdl_error()));
        return false;
    }
    STREAM.store(stream, Ordering::Release);
    // SAFETY: `stream` was just opened and is non-null.
    unsafe { SDL_ResumeAudioStreamDevice(stream) };
    true
}

/// `audio_submit`: queues `data` for playback; false when there is no stream or the queue is full.
#[no_mangle]
pub extern "C" fn acnh_platform_audio_submit(
    data: *const c_void,
    bytes: usize,
    ctx: *mut c_void,
) -> bool {
    if STREAM.load(Ordering::Acquire).is_null() {
        return false;
    }
    let mut queue = PENDING.lock_or_recover();
    if !queue.push_back(Pending {
        data: data.cast(),
        size: bytes,
        pos: 0,
        ctx,
    }) {
        host_log("audio: SDL pending queue full");
        return false;
    }
    true
}

/// `audio_queued`: the buffers queued but not yet played.
#[no_mangle]
pub extern "C" fn acnh_platform_audio_queued() -> u32 {
    PENDING.lock_or_recover().len() as u32
}

/// `audio_pause`: pauses or resumes the stream (the app went to the background or came back).
#[no_mangle]
pub extern "C" fn acnh_platform_audio_pause(paused: bool) {
    let stream = STREAM.load(Ordering::Acquire);
    if stream.is_null() {
        return;
    }
    // SAFETY: `stream` is the live stream opened by `acnh_platform_audio_open`.
    unsafe {
        if paused {
            SDL_PauseAudioStreamDevice(stream);
        } else {
            SDL_ResumeAudioStreamDevice(stream);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(index: usize) -> *mut c_void {
        index as *mut c_void
    }

    fn pending(data: &[u8], ctx: *mut c_void) -> Pending {
        Pending {
            data: data.as_ptr(),
            size: data.len(),
            pos: 0,
            ctx,
        }
    }

    #[test]
    fn frame_chunk_rounds_down_to_whole_frames() {
        // additional < capacity and additional > capacity.
        assert_eq!(frame_chunk(10, 4096, 4), 8);
        assert_eq!(frame_chunk(5000, 4096, 4), 4096);
        // 4-byte stereo and 12-byte 5.1.
        assert_eq!(frame_chunk(4095, 4096, 4), 4092);
        assert_eq!(frame_chunk(4096, 4096, 12), 4092);
        assert_eq!(frame_chunk(20, 4096, 12), 12);
        // The capacity itself may end mid-frame.
        assert_eq!(frame_chunk(5000, 4093, 4), 4092);
    }

    #[test]
    fn frame_chunk_always_asks_for_one_frame() {
        assert_eq!(frame_chunk(1, 4096, 4), 4);
        assert_eq!(frame_chunk(3, 4096, 4), 4);
        assert_eq!(frame_chunk(1, 4096, 12), 12);
    }

    #[test]
    fn the_ring_takes_sixteen_and_refuses_the_seventeenth() {
        let mut queue = PendingQueue::new();
        let data = [0u8; 1];
        for _ in 0..CAPACITY {
            assert!(queue.push_back(pending(&data, std::ptr::null_mut())));
        }
        assert_eq!(queue.len(), CAPACITY);
        assert!(!queue.push_back(pending(&data, std::ptr::null_mut())));
        assert_eq!(queue.len(), CAPACITY);
    }

    #[test]
    fn the_ring_pops_in_fifo_order() {
        let mut queue = PendingQueue::new();
        let data = [0u8; 1];
        for i in 0..CAPACITY {
            assert!(queue.push_back(pending(&data, ctx(i))));
        }
        for i in 0..CAPACITY {
            assert_eq!(queue.front_mut().ctx, ctx(i));
            queue.pop_front();
        }
        assert!(queue.is_empty());
        assert_eq!(queue.len(), 0);
    }

    #[test]
    fn the_ring_wraps_around() {
        let mut queue = PendingQueue::new();
        let data = [0u8; 1];
        for i in 0..10 {
            assert!(queue.push_back(pending(&data, ctx(i))));
        }
        for i in 0..10 {
            assert_eq!(queue.front_mut().ctx, ctx(i));
            queue.pop_front();
        }
        for i in 10..10 + CAPACITY {
            assert!(queue.push_back(pending(&data, ctx(i))));
        }
        for i in 10..10 + CAPACITY {
            assert_eq!(queue.front_mut().ctx, ctx(i));
            queue.pop_front();
        }
        assert!(queue.is_empty());
    }

    #[test]
    fn a_partial_buffer_carries_its_position_across_calls() {
        let mut queue = PendingQueue::new();
        let data = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let done = ctx(9);
        assert!(queue.push_back(pending(&data, done)));
        let mut buf = [0u8; 4];
        let finished = fill_from_queue(&mut queue, &mut buf, 4);
        assert!(finished.slice().is_empty());
        assert_eq!(buf, [1, 2, 3, 4]);
        let finished = fill_from_queue(&mut queue, &mut buf, 4);
        assert_eq!(buf, [5, 6, 7, 8]);
        assert_eq!(finished.slice(), &[done]);
        assert!(queue.is_empty());
    }

    #[test]
    fn finished_contexts_come_back_in_order() {
        let mut queue = PendingQueue::new();
        let first = [1u8, 2];
        let second = [3u8, 4];
        let third = [5u8, 6];
        assert!(queue.push_back(pending(&first, ctx(1))));
        assert!(queue.push_back(pending(&second, ctx(2))));
        assert!(queue.push_back(pending(&third, ctx(3))));
        let mut buf = [0u8; 6];
        let finished = fill_from_queue(&mut queue, &mut buf, 6);
        assert_eq!(buf, [1, 2, 3, 4, 5, 6]);
        assert_eq!(finished.slice(), &[ctx(1), ctx(2), ctx(3)]);
        assert!(queue.is_empty());
    }

    #[test]
    fn an_underrun_is_zero_filled() {
        let mut queue = PendingQueue::new();
        let data = [9u8, 8];
        let done = ctx(4);
        assert!(queue.push_back(pending(&data, done)));
        let mut buf = [0xAAu8; 6];
        let finished = fill_from_queue(&mut queue, &mut buf, 6);
        assert_eq!(buf, [9, 8, 0, 0, 0, 0]);
        assert_eq!(finished.slice(), &[done]);
        assert!(queue.is_empty());
    }
}
