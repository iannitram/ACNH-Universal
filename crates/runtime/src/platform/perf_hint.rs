//! Performance hints: ADPF, KGSL and the clock keeper (`perf_hint.cpp`).

use super::*;
use crate::sync::LockExt;

// ---- Performance Hints / ADPF / Clock Keeper (`perf_hint.cpp`) ---------------------------------

pub(super) struct AdpfState {
    pub(super) tids: Vec<i32>,
    pub(super) session: usize,
    pub(super) dirty: bool,
    pub(super) target: i64,
    pub(super) target_at: u64,
    pub(super) preferred_rate_ns: i64,
    pub(super) last_report_at: u64,
    pub(super) pending_max_ns: i64,
    pub(super) efficiency: i32,
    pub(super) retry_at: u64,
    /// Threads that asked to join (perf_hint_thread): always in the session.
    pub(super) pinned: Vec<i32>,
    /// The last busy-thread scan, and each thread's CPU ticks then.
    pub(super) scan_at: u64,
    pub(super) ticks: std::collections::HashMap<i32, u64>,
    /// Scans in a row each joined-by-scan thread has been quiet: it leaves after QUIET_SCANS.
    pub(super) quiet: std::collections::HashMap<i32, u32>,
}

impl Default for AdpfState {
    fn default() -> Self {
        Self {
            tids: Vec::new(),
            session: 0,
            dirty: false,
            target: 0,
            target_at: 0,
            preferred_rate_ns: 0,
            last_report_at: 0,
            pending_max_ns: 0,
            efficiency: -1,
            retry_at: 0,
            pinned: Vec::new(),
            scan_at: 0,
            ticks: std::collections::HashMap::new(),
            quiet: std::collections::HashMap::new(),
        }
    }
}

pub(super) static ADPF_MU: OnceLock<Mutex<AdpfState>> = OnceLock::new();
pub(super) static LAST_FRAME_NS: AtomicU64 = AtomicU64::new(0);

pub(super) fn adpf_mu() -> &'static Mutex<AdpfState> {
    ADPF_MU.get_or_init(|| Mutex::new(AdpfState::default()))
}

#[no_mangle]
pub extern "C" fn acnh_platform_perf_hint_thread(tid: i32) {
    let mut g = adpf_mu().lock_or_recover();
    if g.pinned.len() < MAX_TIDS && !g.pinned.contains(&tid) {
        g.pinned.push(tid);
        if !g.tids.contains(&tid) {
            g.tids.push(tid);
            g.tids.truncate(MAX_TIDS);
            g.dirty = true;
        }
    }
}

/// The session's thread limit (the joined threads first, then the busiest others).
const MAX_TIDS: usize = 8;
/// How often the busiest threads are looked for again.
const SCAN_NS: u64 = 2_000_000_000;
/// A thread joins when it was on a CPU this share of the time since the last scan (and leaves below it).
const BUSY_SHARE: f64 = 0.10;

/// Each thread of this process and its CPU ticks so far (utime + stime, /proc/self/task/<tid>/stat).
fn thread_ticks() -> Vec<(i32, u64)> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc/self/task") else {
        return out;
    };
    for e in dir.flatten() {
        let Some(tid) = e.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) else {
            continue;
        };
        if let Some(t) = parse_stat_ticks(&stat) {
            out.push((tid, t));
        }
    }
    out
}

/// utime + stime (fields 14 and 15) from a /proc stat line; the name in parentheses may hold spaces.
fn parse_stat_ticks(stat: &str) -> Option<u64> {
    let rest = &stat[stat.rfind(')')? + 1..];
    let mut f = rest.split_whitespace().skip(11); // field 3 is the first after ')': 14 is the 12th
    let utime: u64 = f.next()?.parse().ok()?;
    let stime: u64 = f.next()?.parse().ok()?;
    Some(utime + stime)
}

/// The joined threads, then the busiest others (busy: at least `share` of `ticks_per_scan`), at most MAX_TIDS.
fn pick_threads(
    pinned: &[i32],
    deltas: &[(i32, u64)],
    ticks_per_scan: u64,
    share: f64,
) -> Vec<i32> {
    let mut out: Vec<i32> = pinned.iter().copied().take(MAX_TIDS).collect();
    let mut busy: Vec<(i32, u64)> = deltas
        .iter()
        .copied()
        .filter(|&(tid, d)| !pinned.contains(&tid) && d as f64 >= share * ticks_per_scan as f64)
        .collect();
    busy.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    for (tid, _) in busy {
        if out.len() >= MAX_TIDS {
            break;
        }
        out.push(tid);
    }
    out
}

/// Every SCAN_NS: the busiest threads of the frame join the session, and idle ones leave it (#676: the game's
/// worker threads do part of each frame, and ADPF raises the clocks only for the threads in its session).
fn rescan_threads(g: &mut AdpfState, now: u64) {
    if g.scan_at != 0 && now.saturating_sub(g.scan_at) < SCAN_NS {
        return;
    }
    let elapsed = if g.scan_at == 0 { 0 } else { now - g.scan_at };
    g.scan_at = now;
    let now_ticks = thread_ticks();
    let deltas: Vec<(i32, u64)> = now_ticks
        .iter()
        .filter_map(|&(tid, t)| g.ticks.get(&tid).map(|&was| (tid, t.saturating_sub(was))))
        .collect();
    g.ticks = now_ticks.into_iter().collect();
    if elapsed == 0 {
        return; // the first scan only takes the baseline
    }
    // Kernel ticks are 100 per second on Android.
    let ticks_per_scan = elapsed / 10_000_000;
    let busy = pick_threads(&g.pinned, &deltas, ticks_per_scan, BUSY_SHARE);
    let alive: std::collections::HashSet<i32> = g.ticks.keys().copied().collect();
    let (tids, quiet) = settle_threads(
        &g.pinned,
        &g.tids,
        &busy,
        &alive,
        std::mem::take(&mut g.quiet),
    );
    g.quiet = quiet;
    let (mut a, mut b) = (tids.clone(), g.tids.clone());
    a.sort_unstable();
    b.sort_unstable();
    if a != b && !tids.is_empty() {
        g.tids = tids;
        g.dirty = true;
    }
}

/// Scans a quiet thread stays in the session (a thread busy every other frame batch must not rebuild it each scan).
const QUIET_SCANS: u32 = 3;

/// The next session threads: the joined ones, the current ones that are busy or not yet quiet for QUIET_SCANS scans
/// (and still alive), then newly busy ones while there is room. A session is rebuilt only when this set changes.
fn settle_threads(
    pinned: &[i32],
    current: &[i32],
    busy: &[i32],
    alive: &std::collections::HashSet<i32>,
    mut quiet: std::collections::HashMap<i32, u32>,
) -> (Vec<i32>, std::collections::HashMap<i32, u32>) {
    let mut out: Vec<i32> = pinned.iter().copied().take(MAX_TIDS).collect();
    for &t in current {
        if out.contains(&t) || !alive.contains(&t) {
            continue;
        }
        let q = if busy.contains(&t) {
            0
        } else {
            quiet.get(&t).copied().unwrap_or(0) + 1
        };
        if q < QUIET_SCANS && out.len() < MAX_TIDS {
            out.push(t);
            quiet.insert(t, q);
        } else {
            quiet.remove(&t);
        }
    }
    for &t in busy {
        if out.len() >= MAX_TIDS {
            break;
        }
        if !out.contains(&t) {
            out.push(t);
            quiet.insert(t, 0);
        }
    }
    quiet.retain(|t, _| out.contains(t));
    (out, quiet)
}

#[no_mangle]
pub extern "C" fn acnh_platform_perf_hint_last_frame_ns() -> u64 {
    LAST_FRAME_NS.load(Ordering::Relaxed)
}

#[no_mangle]
pub extern "C" fn acnh_platform_perf_hint_frame(ns: i64) {
    let now = host_monotonic_ns();
    LAST_FRAME_NS.store(now, Ordering::Relaxed);
    if ns <= 0 {
        return;
    }
    let h = host();
    let (Some(create), Some(close), Some(report)) = (
        h.adpf_create_session,
        h.adpf_close_session,
        h.adpf_report_actual,
    ) else {
        return;
    };

    let mode = acnh_platform_thermal_mode();
    let fixed = match std::env::var("NX_FPS_CAP")
        .ok()
        .and_then(|s| s.parse::<i32>().ok())
    {
        Some(v) if v > 0 && v <= 30 => 33_333_333i64,
        _ => 16_666_667i64,
    };
    let period = acnh_platform_frame_period_ns();
    // The frame period once it is known (33.3 ms at 30 fps): a 60 fps target at 30 fps told ADPF each frame was late
    // by the wrong amount. Performance mode asks for the whole period, the others for their share of it.
    let target = match (mode, period > 0) {
        (0, true) => period,
        (_, true) => ((period as f64) * acnh_platform_thermal_adpf_share(mode)) as i64,
        _ => fixed,
    };

    let mut g = adpf_mu().lock_or_recover();
    rescan_threads(&mut g, now);
    if g.dirty && !g.tids.is_empty() && now >= g.retry_at && g.session != 0 {
        // The thread set changed under a live session: in place when the platform can (a rebuilt session starts
        // its boost over).
        if let Some(set) = h.adpf_set_threads {
            if set(g.session as *mut c_void, g.tids.as_ptr(), g.tids.len()) == 0 {
                g.dirty = false;
            }
        }
    }
    if g.dirty && !g.tids.is_empty() && now >= g.retry_at {
        if g.session != 0 {
            close(g.session as *mut c_void);
        }
        let sess = create(g.tids.as_ptr(), g.tids.len(), target);
        g.session = sess as usize;
        host_log(&format!(
            "adpf: session for threads {:?}, target {:.2} ms: {}",
            g.tids,
            target as f64 / 1e6,
            if sess.is_null() {
                "refused (no clock hints)"
            } else {
                "made"
            }
        ));
        g.preferred_rate_ns = h.adpf_preferred_rate_ns.map(|f| f()).unwrap_or(0);
        g.last_report_at = 0;
        g.pending_max_ns = 0;
        // A refused session is asked for again a little later (the app may not have been in front yet).
        g.dirty = sess.is_null();
        g.retry_at = if sess.is_null() {
            now + 2_000_000_000
        } else {
            0
        };
        g.target = target;
        g.efficiency = -1;
    }
    if g.session == 0 {
        return;
    }
    if target != g.target && now.saturating_sub(g.target_at) > 1_000_000_000 {
        if let Some(update) = h.adpf_update_target {
            update(g.session as *mut c_void, target);
        }
        g.target = target;
        g.target_at = now;
    }
    let eff = i32::from(mode == 2);
    if eff != g.efficiency {
        if let Some(set_eff) = h.adpf_set_efficiency {
            set_eff(g.session as *mut c_void, eff != 0);
        }
        g.efficiency = eff;
    }
    let report_ns = if mode == 0 {
        ns
    } else {
        ns.max(acnh_platform_frame_replay_work_ns())
    };
    if g.preferred_rate_ns > 0
        && g.last_report_at != 0
        && now.saturating_sub(g.last_report_at) < g.preferred_rate_ns as u64
    {
        g.pending_max_ns = g.pending_max_ns.max(report_ns);
        return;
    }
    let send_ns = report_ns.max(g.pending_max_ns);
    g.pending_max_ns = 0;
    g.last_report_at = now;
    report(g.session as *mut c_void, send_ns);
}

#[no_mangle]
pub extern "C" fn acnh_platform_gpu_turbo() {
    let turbo = std::env::var("NX_GPU_TURBO")
        .map(|v| v.starts_with('1'))
        .unwrap_or(false);
    if let Some(f) = host().kgsl_set_pwrctrl {
        f(!turbo);
    }
}

/// Parse `NX_CLOCK_KEEPER` comma-separated CPU indices (max 64).
///
/// # Safety
/// `out` must be null or point to `max` writable `i32` elements.
#[no_mangle]
pub unsafe extern "C" fn acnh_platform_parse_keeper_cpus(
    spec: *const c_char,
    out: *mut i32,
    max: usize,
) -> usize {
    let s = cstr_or_empty(spec);
    if s.is_empty() || s == "0" || s == "1" {
        return 0;
    }
    let mut seen = HashSet::new();
    let mut count = 0usize;
    for part in s.split(',') {
        if count >= max {
            break;
        }
        if let Ok(cpu) = part.trim().parse::<i32>() {
            if (0..1024).contains(&cpu) && seen.insert(cpu) {
                if !out.is_null() {
                    // SAFETY: Caller guarantees `out` holds `max` `i32`s.
                    unsafe { *out.add(count) = cpu };
                }
                count += 1;
            }
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_ticks_skip_a_name_with_spaces_and_parens() {
        let line = "1234 (g7 (main) x) S 1 2 3 4 5 6 7 8 9 10 250 50 0 0 20 0";
        assert_eq!(parse_stat_ticks(line), Some(300));
        assert_eq!(parse_stat_ticks("garbage"), None);
    }

    #[test]
    fn joined_threads_first_then_the_busiest_others() {
        let pinned = [10, 11];
        let deltas = [(10, 90), (11, 80), (20, 5), (21, 60), (22, 30), (23, 19)];
        // 200 ticks per scan, 10%: 20 ticks or more
        assert_eq!(
            pick_threads(&pinned, &deltas, 200, 0.10),
            vec![10, 11, 21, 22]
        );
    }

    #[test]
    fn a_thread_leaves_only_after_three_quiet_scans() {
        let alive: std::collections::HashSet<i32> = [1, 7].into_iter().collect();
        let mut quiet = std::collections::HashMap::new();
        let mut cur = vec![1, 7];
        for scan in 1..=3 {
            let (next, q) = settle_threads(&[1], &cur, &[1], &alive, quiet);
            quiet = q;
            if scan < 3 {
                assert_eq!(next, vec![1, 7], "scan {scan}");
            } else {
                assert_eq!(next, vec![1], "scan {scan}");
            }
            cur = next;
        }
    }

    #[test]
    fn a_dead_thread_leaves_at_once() {
        let alive: std::collections::HashSet<i32> = [1].into_iter().collect();
        let (next, _) = settle_threads(&[1], &[1, 7], &[1], &alive, Default::default());
        assert_eq!(next, vec![1]);
    }

    #[test]
    fn never_more_than_the_limit() {
        let deltas: Vec<(i32, u64)> = (100..120).map(|t| (t, 100)).collect();
        let got = pick_threads(&[1], &deltas, 200, 0.10);
        assert_eq!(got.len(), MAX_TIDS);
        assert_eq!(got[0], 1);
    }
}
