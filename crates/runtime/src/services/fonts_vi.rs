//! Split from the old `services.rs` (issue #356).

use super::vblank_rate::{vblanks_per_tick, VblankMeasure, VblankTicks};
use super::*;
#[allow(unused_imports)]
use crate::sync::{CondvarExt, LockExt};

// ---- 5. Shared System Fonts (hle_pl.cpp) ----------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
pub(crate) struct SharedFont {
    pub(crate) addr: u64,
    pub(crate) size: u64,
}

pub(crate) static SHARED_FONTS: Mutex<[SharedFont; 6]> =
    Mutex::new([SharedFont { addr: 0, size: 0 }; 6]);

pub(crate) fn host_game_root() -> String {
    let mut buf = [0 as c_char; 1024];
    let n = with_host(|h| {
        h.game_root
            // SAFETY: f is a host callback installed through acnh_services_set_host; the C++ host keeps it valid for the process lifetime, and every argument is a plain value or a live local buffer sized as passed.
            .map(|f| unsafe { f(buf.as_mut_ptr(), buf.len()) })
            .unwrap_or(0)
    })
    .unwrap_or(0);
    if n == 0 {
        return String::new();
    }
    // SAFETY: the buffer is NUL-terminated: it is a fixed-size array we zero-initialised and the host callback filled, or a C string the caller passed.
    unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

#[cfg(all(target_os = "linux", not(target_os = "android")))]
pub(crate) fn linux_font_candidates() -> Vec<String> {
    #[cfg(all(target_os = "linux", not(target_os = "android")))]
    {
        let mut out = Vec::new();
        if let Ok(output) = std::process::Command::new("fc-match")
            .args(["-s", "-f", "%{file}\n", "sans-serif:fontformat=TrueType"])
            .output()
        {
            if output.status.success() {
                for line in String::from_utf8_lossy(&output.stdout).lines().take(8) {
                    let p = line.trim();
                    if p.ends_with(".ttf") || p.ends_with(".TTF") {
                        out.push(p.to_string());
                    }
                }
            }
        }
        let mut dirs = vec![
            String::from("/usr/share/fonts"),
            String::from("/usr/local/share/fonts"),
        ];
        if let Ok(home) = std::env::var("HOME") {
            dirs.push(format!("{home}/.local/share/fonts"));
            dirs.push(format!("{home}/.fonts"));
            dirs.push(format!("{home}/.local/share/Steam/clientui/fonts"));
            dirs.push(format!("{home}/.steam/steam/clientui/fonts"));
        }
        let mut good = Vec::new();
        let mut other = Vec::new();
        fn walk(
            dir: &std::path::Path,
            budget: &mut usize,
            good: &mut Vec<String>,
            other: &mut Vec<String>,
        ) {
            if *budget == 0 {
                return;
            }
            let Ok(rd) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in rd.flatten() {
                if *budget == 0 {
                    break;
                }
                *budget -= 1;
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, budget, good, other);
                } else if let Some(s) = path.to_str() {
                    if s.ends_with(".ttf") || s.ends_with(".TTF") {
                        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                        let regular = name.contains("Regular") || name.contains("Sans.ttf");
                        let styled = name.contains("Bold")
                            || name.contains("Italic")
                            || name.contains("Mono")
                            || name.contains("Emoji");
                        if regular && !styled {
                            good.push(s.to_string());
                        } else {
                            other.push(s.to_string());
                        }
                    }
                }
            }
        }
        let mut budget = 20_000usize;
        for d in &dirs {
            walk(std::path::Path::new(d), &mut budget, &mut good, &mut other);
        }
        good.sort();
        other.sort();
        out.extend(good);
        out.extend(other);
        out
    }
    #[cfg(not(all(target_os = "linux", not(target_os = "android"))))]
    {
        Vec::new()
    }
}

pub(crate) fn ensure_shared_font(font_type: u32) -> SharedFont {
    let idx = if font_type < 6 { font_type as usize } else { 0 };
    let mut fonts = SHARED_FONTS.lock_or_recover();
    if fonts[idx].addr != 0 {
        return fonts[idx];
    }
    let root = format!("{}/fonts/", host_game_root());
    let mut candidates = vec![
        format!("{root}shared_{font_type}.ttf"),
        format!("{root}shared.ttf"),
    ];
    if let Ok(env_font) = std::env::var("NX_SHARED_FONT") {
        candidates.push(env_font);
    }
    #[cfg(target_os = "macos")]
    {
        candidates.push(String::from(
            "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        ));
        candidates.push(String::from("/System/Library/Fonts/Supplemental/Arial.ttf"));
    }
    #[cfg(target_os = "android")]
    {
        candidates.push(String::from("/system/fonts/Roboto-Regular.ttf"));
    }
    #[cfg(target_os = "windows")]
    {
        candidates.push(String::from("C:/Windows/Fonts/arialuni.ttf"));
        candidates.push(String::from("C:/Windows/Fonts/arial.ttf"));
    }
    #[cfg(all(target_os = "linux", not(target_os = "android")))]
    {
        candidates.extend([
            String::from("/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf"),
            String::from("/usr/share/fonts/liberation-sans/LiberationSans-Regular.ttf"),
            String::from("/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf"),
            String::from("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"),
            String::from("/usr/share/fonts/liberation/LiberationSans-Regular.ttf"),
            String::from("/usr/share/fonts/noto/NotoSans-Regular.ttf"),
            String::from("/usr/share/fonts/TTF/LiberationSans-Regular.ttf"),
            String::from("/usr/share/fonts/TTF/DejaVuSans.ttf"),
            String::from("/usr/share/fonts/google-noto/NotoSans-Regular.ttf"),
            String::from("/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf"),
        ]);
        candidates.extend(linux_font_candidates());
    }

    let mut ttf = Vec::new();
    for path in &candidates {
        if let Ok(bytes) = std::fs::read(path) {
            if !bytes.is_empty() {
                host_log(&format!(
                    "pl: shared font {font_type} <- {path} ({} bytes)",
                    bytes.len()
                ));
                ttf = bytes;
                break;
            }
        }
    }
    if ttf.is_empty() {
        host_log(&format!(
            "pl: no font for shared font {font_type} (put one in {root})"
        ));
    }
    let size = (ttf.len() + 8) as u64;
    let addr = host_kernel_alloc(size);
    if addr != 0 {
        // SAFETY: the range is guest or caller memory of the length passed, mapped for the life of the process; the C++ dispatcher is stopped while this call runs, so nothing else writes it.
        unsafe {
            std::ptr::write_unaligned(addr as *mut u32, 0x1802_9A7F);
            std::ptr::write_unaligned((addr + 4) as *mut u32, ttf.len() as u32);
            if !ttf.is_empty() {
                std::ptr::copy_nonoverlapping(ttf.as_ptr(), (addr + 8) as *mut u8, ttf.len());
            }
        }
    }
    fonts[idx] = SharedFont { addr, size };
    fonts[idx]
}

#[no_mangle]
pub extern "C" fn acnh_hle_pl_get_shared_font_address(font_type: u32) -> u64 {
    ensure_shared_font(font_type).addr
}

#[no_mangle]
pub extern "C" fn acnh_hle_pl_get_shared_font_size(font_type: u32) -> u64 {
    ensure_shared_font(font_type).size
}

#[no_mangle]
///
/// # Safety
/// Called only by the C++ runtime. Every pointer argument must be null (where the function checks) or valid
/// for the reads and writes the function makes, and every `u64` address must lie in mapped guest memory.
pub unsafe extern "C" fn acnh_hle_pl_get_shared_font(
    count_ptr: u64,
    out_ptr: u64,
    max: i32,
) -> u32 {
    let mut n = 0i32;
    for t in 0..6u32 {
        if n >= max {
            break;
        }
        let f = ensure_shared_font(t);
        if out_ptr != 0 {
            let base = out_ptr + 0x18 * (n as u64);
            std::ptr::write_unaligned(base as *mut u32, t);
            std::ptr::write_unaligned((base + 4) as *mut u32, 0);
            std::ptr::write_unaligned((base + 8) as *mut u64, f.addr);
            std::ptr::write_unaligned((base + 0x10) as *mut u64, f.size);
        }
        n += 1;
    }
    if count_ptr != 0 {
        std::ptr::write_unaligned(count_ptr as *mut i32, n);
    }
    SVC_OK
}

// ---- 6. Display / VSync (hle_vi.cpp) --------------------------------------------------------------------------------

pub(crate) static VI_VBLANKS: AtomicU64 = AtomicU64::new(0);
pub(crate) static VI_PER_TICK: AtomicI32 = AtomicI32::new(0);
pub(crate) static VI_TICK_PERIOD: AtomicU64 = AtomicU64::new(0);
pub(crate) static VI_PRESENT_INTERVAL: AtomicI32 = AtomicI32::new(2);
pub(crate) static VI_LAST_DUE: AtomicU64 = AtomicU64::new(0);
pub(crate) static VI_VSYNC_EVENT: AtomicU32 = AtomicU32::new(0);
pub(crate) static VI_VSYNC_STARTED: AtomicBool = AtomicBool::new(false);
pub(crate) static VI_VB_SYNC: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

pub fn parse_display_period_ns(env_val: Option<&str>) -> u64 {
    if let Some(s) = env_val {
        if let Ok(hz) = s.trim().parse::<i32>() {
            if (30..=360).contains(&hz) {
                return 1_000_000_000u64 / (hz as u64);
            }
        }
    }
    16_666_667
}

#[no_mangle]
pub extern "C" fn acnh_vi_display_period_ns() -> u64 {
    static PERIOD: OnceLock<u64> = OnceLock::new();
    *PERIOD.get_or_init(|| {
        let env = std::env::var("NX_DISPLAY_HZ").ok();
        let p = parse_display_period_ns(env.as_deref());
        if p != 16_666_667 {
            let hz = 1_000_000_000u64 / p;
            host_log(&format!("vi: display at {hz} Hz (NX_DISPLAY_HZ)"));
        }
        p
    })
}

#[no_mangle]
pub extern "C" fn acnh_vi_tick_period_ns() -> u64 {
    let p = VI_TICK_PERIOD.load(Ordering::Relaxed);
    if p != 0 {
        p
    } else {
        acnh_vi_display_period_ns()
    }
}

#[no_mangle]
pub extern "C" fn acnh_vi_set_present_interval(interval: i32) {
    VI_PRESENT_INTERVAL.store(interval, Ordering::Relaxed);
}

#[no_mangle]
pub extern "C" fn acnh_vi_vblank_hold() {
    let k = VI_PER_TICK.load(Ordering::Relaxed);
    let interval = VI_PRESENT_INTERVAL.load(Ordering::Relaxed);
    if k <= 0 || interval <= 0 {
        return;
    }
    let seen = VI_VBLANKS.load(Ordering::Acquire);
    let prev = VI_LAST_DUE.load(Ordering::Relaxed);
    let mut due = prev.saturating_add((interval as u64) * (k as u64));
    if prev == 0 || due <= seen {
        due = seen + 1;
    }
    if due - 1 > seen {
        let mut lk = VI_VB_SYNC.0.lock_or_recover();
        let deadline = Instant::now() + Duration::from_millis(100);
        while VI_VBLANKS.load(Ordering::Acquire) < due - 1 {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let (guard, res) = VI_VB_SYNC.1.wait_timeout_or_recover(lk, deadline - now);
            lk = guard;
            if res.timed_out() {
                break;
            }
        }
    }
    VI_LAST_DUE.store(due, Ordering::Relaxed);
}

fn wait_vblank() -> u64 {
    // SAFETY: f is the host's wait-for-vblank callback from acnh_services_set_host; it takes no arguments and is valid for the process lifetime.
    with_host(|h| h.wait_vblank.map(|f| unsafe { f() }))
        .flatten()
        .unwrap_or(0)
}

fn signal_vsync() {
    let ev = VI_VSYNC_EVENT.load(Ordering::Relaxed);
    host_event_signal(ev, true);
    host_notify_all();
}

/// The display's vblanks as measured (vblank 0: none measured yet, or none to tick on).
#[derive(Clone, Copy, Default)]
struct Vblanks {
    vblank: u64,     // the time of the last one
    period: f64,     // ns
    per_tick: i32,   // 0: not a multiple of 60 Hz, or not known
    generation: u64, // host_display_generation() they were measured at
}

/// How a background measurement ended.
#[derive(Clone, Copy)]
enum MeasurePoll {
    Running,
    NoVblanks,
    Found(Vblanks),
}

/// Everything the vsync loop touches: the clock, the timed sleep, the wait for a vblank, the signal, and the measure
/// thread. The real host below waits on the OS and signals the game; the tests drive the same loop with a fake clock,
/// fake vblanks and a counter, so its decisions are tested without threads or sleeps.
trait VsyncHost {
    fn now(&self) -> u64;
    fn sleep_until(&self, ns: u64);
    fn wait_vblank(&self) -> u64; // 0: no vblank to wait on
    fn signal(&self);
    fn generation(&self) -> u64;
    fn timed_period(&self) -> u64;
    fn stop(&self) -> bool;
    fn set_ticks(&self, per_tick: i32, tick_period: u64);
    fn vblank_seen(&self);
    fn log(&self, line: &str);
    fn start_measure(&mut self, before: Vblanks);
    fn poll_measure(&mut self) -> MeasurePoll;
}

const FIRST_WAIT: u64 = 2_000_000_000;
const LAST_WAIT: u64 = 512_000_000_000;

/// The display's vblanks on a thread of its own, for up to 10 s (`true`: any vblank was seen; with `vblank` 0 the rate
/// is still not known, and the measurement is tried again later). The timed tick keeps signalling the game meanwhile,
/// so a measurement never holds the event up. `before`: as last measured.
fn measure_vblanks(before: Vblanks) -> (Vblanks, bool) {
    let mut v = Vblanks {
        generation: host_display_generation(),
        ..Vblanks::default()
    };
    let mut measure = VblankMeasure::new(host_display_refresh_hz(), before.period);
    let mut until = host_monotonic_ns().saturating_add(10_000_000_000);
    let mut prev = 0u64;
    let mut seen = false;
    loop {
        let t = wait_vblank();
        if t == 0 {
            break;
        }
        seen = true;
        if t > until {
            break;
        }
        if t.saturating_sub(prev) < 300_000 {
            host_sleep_ns(1_000_000); // a display that is off may not wait at all
        }
        prev = t;
        let now = host_display_generation();
        if now != v.generation {
            v.generation = now;
            measure = VblankMeasure::new(host_display_refresh_hz(), before.period);
            until = t.saturating_add(10_000_000_000);
        } else if measure.vblank(t) {
            v.vblank = t;
            v.period = measure.period();
            v.per_tick = vblanks_per_tick(v.period);
            break;
        }
    }
    (v, seen)
}

/// The vsync loop. It starts with the timed tick at once, signalling every `timed_period` even while the display's
/// vblanks are still being measured (the first second included); once a multiple of 60 Hz is measured it ticks on every
/// `per_tick` vblanks, until they stop or the window's display changes. The backoff (2 s to 512 s) only spaces the
/// measurements, never the signal.
fn run_vsync_loop<H: VsyncHost>(host: &mut H, vblanks_possible: bool) {
    let mut v = Vblanks {
        generation: host.generation(),
        ..Vblanks::default()
    };
    let mut ticks: Option<VblankTicks> = None;
    let mut possible = vblanks_possible;
    let mut measuring = false;
    let mut next_measure = host.now();
    let mut backoff = FIRST_WAIT;
    let mut next_tick = host.now();
    loop {
        if host.stop() {
            if ticks.is_some() {
                host.set_ticks(0, 0);
            }
            return;
        }
        if let Some(t) = ticks.as_mut() {
            let now = host.wait_vblank();
            if now == 0 || host.generation() != v.generation {
                host.log(if now == 0 {
                    "vi: the display's vblanks stopped: timed vsync"
                } else {
                    "vi: the window's display changed: timed vsync"
                });
                ticks = None;
                host.set_ticks(0, 0);
                v.per_tick = 0;
                possible = true;
                measuring = false;
                next_measure = host.now();
                backoff = FIRST_WAIT;
                next_tick = host.now();
                continue;
            }
            host.vblank_seen();
            if t.vblank(now) {
                host.set_ticks(v.per_tick, t.tick_period());
                host.signal();
            }
            continue;
        }

        next_tick = next_tick.saturating_add(host.timed_period());
        let now = host.now();
        if next_tick > now {
            host.sleep_until(next_tick);
        }
        host.signal();

        if !possible {
            continue;
        }
        let now = host.now();
        if measuring {
            match host.poll_measure() {
                MeasurePoll::Running => {}
                MeasurePoll::NoVblanks => {
                    measuring = false;
                    possible = false;
                    host.log("vi: no vblanks to tick on: timed vsync");
                }
                MeasurePoll::Found(found) => {
                    measuring = false;
                    if found.vblank != 0 && found.per_tick != 0 {
                        v = found;
                        host.log(&format!(
                            "vi: vsync from the display's vblanks ({:.2} Hz now, {} per 60 Hz tick)",
                            1e9 / v.period,
                            v.per_tick
                        ));
                        ticks = Some(VblankTicks::new(v.period, v.per_tick, v.vblank));
                        host.set_ticks(v.per_tick, ticks.as_ref().unwrap().tick_period());
                        continue;
                    }
                    v.generation = found.generation;
                    next_measure = now.saturating_add(backoff);
                    backoff = (backoff * 2).min(LAST_WAIT);
                }
            }
        } else if host.generation() != v.generation {
            v.generation = host.generation();
            next_measure = now;
            backoff = FIRST_WAIT;
        }
        if !measuring && now >= next_measure {
            host.start_measure(v);
            measuring = true;
        }
    }
}

/// The real host: the OS clock, the OS vblanks, the game's vsync event, and the measurement on its own thread.
struct RealVsync {
    measure: Option<std::thread::JoinHandle<(Vblanks, bool)>>,
}

impl VsyncHost for RealVsync {
    fn now(&self) -> u64 {
        host_monotonic_ns()
    }
    fn sleep_until(&self, ns: u64) {
        let now = host_monotonic_ns();
        if ns > now {
            host_sleep_ns((ns - now) as i64);
        }
    }
    fn wait_vblank(&self) -> u64 {
        wait_vblank()
    }
    fn signal(&self) {
        signal_vsync();
    }
    fn generation(&self) -> u64 {
        host_display_generation()
    }
    fn timed_period(&self) -> u64 {
        acnh_vi_display_period_ns()
    }
    fn stop(&self) -> bool {
        false
    }
    fn set_ticks(&self, per_tick: i32, tick_period: u64) {
        VI_TICK_PERIOD.store(tick_period, Ordering::Relaxed);
        VI_PER_TICK.store(per_tick, Ordering::Relaxed);
        VI_VB_SYNC.1.notify_all();
    }
    fn vblank_seen(&self) {
        let _lk = VI_VB_SYNC.0.lock_or_recover();
        VI_VBLANKS.fetch_add(1, Ordering::Release);
        VI_VB_SYNC.1.notify_all();
    }
    fn log(&self, line: &str) {
        host_log(line);
    }
    fn start_measure(&mut self, before: Vblanks) {
        self.measure = std::thread::Builder::new()
            .name(String::from("vblanks"))
            .spawn(move || measure_vblanks(before))
            .ok();
    }
    fn poll_measure(&mut self) -> MeasurePoll {
        let Some(handle) = self.measure.as_ref() else {
            return MeasurePoll::NoVblanks;
        };
        if !handle.is_finished() {
            return MeasurePoll::Running;
        }
        let (found, seen) = self
            .measure
            .take()
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        if seen {
            MeasurePoll::Found(found)
        } else {
            MeasurePoll::NoVblanks
        }
    }
}

fn vsync_thread() {
    let possible = std::env::var_os("NX_DISPLAY_HZ").is_none()
        && std::env::var("NX_REAL_VSYNC").as_deref() != Ok("0")
        && with_host(|h| h.wait_vblank.is_some()).unwrap_or(false);
    let mut host = RealVsync { measure: None };
    run_vsync_loop(&mut host, possible);
}

#[no_mangle]
pub extern "C" fn acnh_vi_get_vsync_event_and_start() -> u32 {
    let mut ev = VI_VSYNC_EVENT.load(Ordering::Acquire);
    if ev == 0 {
        let created = host_event_create(false);
        match VI_VSYNC_EVENT.compare_exchange(0, created, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => ev = created,
            Err(existing) => ev = existing,
        }
    }
    if !VI_VSYNC_STARTED.swap(true, Ordering::AcqRel) {
        std::thread::Builder::new()
            .name(String::from("vsync"))
            .spawn(vsync_thread)
            .ok();
    }
    ev
}

#[cfg(test)]
mod vsync_loop_tests {
    use super::*;
    use std::cell::Cell;

    const TIMED: u64 = 16_666_667;
    const SECOND: u64 = 1_000_000_000;

    /// A display and a clock; `hz` 0: no vblanks at all. The measurement takes `measure_delay` of the simulated clock.
    struct Fake {
        now: Cell<u64>,
        hz: i32,
        stop_at: u64,
        stop_vblanks_at: u64,
        signals: Cell<u64>,
        first_signal: Cell<u64>,
        measure_delay: u64,
        measure_ready: Cell<Option<u64>>,
        per_tick: Cell<i32>,
        per_tick_seen: Cell<i32>,
        tick_period_seen: Cell<u64>,
        switched: Cell<Option<u64>>,
    }

    impl Fake {
        fn new(hz: i32, stop_at: u64, measure_delay: u64) -> Self {
            Self {
                now: Cell::new(0),
                hz,
                stop_at,
                stop_vblanks_at: u64::MAX,
                signals: Cell::new(0),
                first_signal: Cell::new(0),
                measure_delay,
                measure_ready: Cell::new(None),
                per_tick: Cell::new(0),
                per_tick_seen: Cell::new(0),
                tick_period_seen: Cell::new(0),
                switched: Cell::new(None),
            }
        }

        fn period(&self) -> u64 {
            1_000_000_000 / self.hz as u64
        }
    }

    impl VsyncHost for Fake {
        fn now(&self) -> u64 {
            self.now.get()
        }
        fn sleep_until(&self, ns: u64) {
            if ns > self.now.get() {
                self.now.set(ns);
            }
        }
        fn wait_vblank(&self) -> u64 {
            if self.hz <= 0 || self.now.get() >= self.stop_vblanks_at {
                return 0;
            }
            let t = self.now.get() + self.period();
            self.now.set(t);
            t
        }
        fn signal(&self) {
            self.signals.set(self.signals.get() + 1);
            if self.first_signal.get() == 0 {
                self.first_signal.set(self.now.get());
            }
        }
        fn generation(&self) -> u64 {
            0
        }
        fn timed_period(&self) -> u64 {
            TIMED
        }
        fn stop(&self) -> bool {
            self.now.get() >= self.stop_at
        }
        fn set_ticks(&self, per_tick: i32, tick_period: u64) {
            if per_tick != 0 {
                if self.switched.get().is_none() {
                    self.switched.set(Some(self.now.get()));
                }
                self.per_tick_seen.set(per_tick);
                self.tick_period_seen.set(tick_period);
            }
            self.per_tick.set(per_tick);
        }
        fn vblank_seen(&self) {}
        fn log(&self, _line: &str) {}
        fn start_measure(&mut self, _before: Vblanks) {
            self.measure_ready
                .set(Some(self.now.get() + self.measure_delay));
        }
        fn poll_measure(&mut self) -> MeasurePoll {
            let Some(ready) = self.measure_ready.get() else {
                return MeasurePoll::NoVblanks;
            };
            if self.now.get() < ready {
                return MeasurePoll::Running;
            }
            self.measure_ready.set(None);
            if self.hz <= 0 {
                return MeasurePoll::NoVblanks;
            }
            let period = 1e9 / self.hz as f64;
            MeasurePoll::Found(Vblanks {
                vblank: self.now.get(),
                period,
                per_tick: vblanks_per_tick(period),
                generation: 0,
            })
        }
    }

    fn run(hz: i32, measure_delay: u64, stop_at: u64) -> Fake {
        let mut f = Fake::new(hz, stop_at, measure_delay);
        run_vsync_loop(&mut f, true);
        f
    }

    #[test]
    fn the_timed_tick_signals_60_a_second_with_no_vblanks() {
        let f = run(0, 0, SECOND);
        let n = f.signals.get();
        assert!((58..=61).contains(&n), "signals in the first second: {n}");
        assert!(
            f.first_signal.get() <= TIMED + 1,
            "first signal at {}",
            f.first_signal.get()
        );
        assert_eq!(f.per_tick.get(), 0);
    }

    #[test]
    fn vblanks_at_180_hz_signal_60_a_second_in_the_first_second_too() {
        // 31 vblanks to measure the rate: the timed tick has to cover that gap.
        let f = run(180, 31 * (1_000_000_000 / 180), SECOND);
        let n = f.signals.get();
        assert!((56..=61).contains(&n), "signals in the first second: {n}");
        assert_eq!(f.per_tick_seen.get(), 3, "every 3rd vblank is a tick");
        assert!(
            (16_000_000..=17_000_000).contains(&f.tick_period_seen.get()),
            "tick period {}",
            f.tick_period_seen.get()
        );
        assert!(
            f.switched.get().unwrap() < 400_000_000,
            "switched at {:?}",
            f.switched.get()
        );
    }

    #[test]
    fn a_measurement_that_takes_long_never_holds_the_event_up() {
        let f = run(180, 2 * SECOND, SECOND);
        let n = f.signals.get();
        assert!((58..=61).contains(&n), "signals in the first second: {n}");
        assert!(f.switched.get().is_none());
    }

    #[test]
    fn vblanks_that_stop_fall_back_to_the_timed_tick() {
        let mut f = Fake::new(180, 3 * SECOND / 2, 0);
        f.stop_vblanks_at = SECOND / 2;
        run_vsync_loop(&mut f, true);
        let n = f.signals.get();
        // Half a second on the display's vblanks (~30), then the timed tick (60 a second).
        assert!((80..=100).contains(&n), "signals: {n}");
        assert_eq!(f.per_tick_seen.get(), 3);
        assert_eq!(f.per_tick.get(), 0, "the timed tick took over again");
    }
}
