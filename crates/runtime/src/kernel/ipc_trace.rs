//! `NX_IPC_TRACE`: once a second, report the IPC `(service, command)` pairs that took the most
//! time (issues #726, #852).
//!
//! Originally introduced for issue #726 to diagnose `SendSyncRequest` frame stalls, this profiler
//! adds zero overhead beyond one cached environment-variable check when `NX_IPC_TRACE` is unset.
//! When enabled, each request's duration—split across `lock` (waiting for the session tree's
//! `ReentrantMutex`), `parse`, `dispatch` (C++ handler execution), and `reply`—is charged to its
//! `(service, command)` pair, and any single request taking 2 ms or more is logged immediately.

use super::*;
#[allow(unused_imports)]
use crate::sync::LockExt;

/// How often the aggregated report is written.
pub(crate) const IPC_TRACE_WINDOW_NS: u64 = 1_000_000_000;
/// A single request this slow is logged immediately, not just in the window report.
pub(crate) const IPC_TRACE_SLOW_NS: u64 = 2_000_000;
/// How many (service, command) pairs the report lists.
pub(crate) const IPC_TRACE_TOP: usize = 5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stat {
    pub(crate) total_ns: u64,
    pub(crate) count: u64,
    pub(crate) max_ns: u64,
}

/// The sub-stages of a hid cmd 206 request, timed inside `acnh_svc_hid_send_vibration`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HidStages {
    pub(crate) config_ns: u64,
    pub(crate) mix_ns: u64,
    pub(crate) host_ns: u64,
}

/// Where one request spent its time. `hid` is filled only by the vibration handler.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stages {
    pub(crate) lock_ns: u64,
    pub(crate) parse_ns: u64,
    pub(crate) dispatch_ns: u64,
    pub(crate) reply_ns: u64,
    pub(crate) hid: Option<HidStages>,
}

impl Stages {
    /// The stage times added up: the same amount the request itself took (barring clock skew).
    pub(crate) fn total_ns(&self) -> u64 {
        self.lock_ns
            .saturating_add(self.parse_ns)
            .saturating_add(self.dispatch_ns)
            .saturating_add(self.reply_ns)
    }

    /// `lock 0.0, parse 0.0, dispatch 28.0 [config 27.9, mix 0.0, host 0.0], reply 0.1`
    pub(crate) fn breakdown(&self) -> String {
        fn ms(ns: u64) -> f64 {
            ns as f64 / 1e6
        }
        let mut out = format!(
            "lock {:.1}, parse {:.1}, dispatch {:.1}",
            ms(self.lock_ns),
            ms(self.parse_ns),
            ms(self.dispatch_ns)
        );
        if let Some(hid) = self.hid {
            out.push_str(&format!(
                " [config {:.1}, mix {:.1}, host {:.1}]",
                ms(hid.config_ns),
                ms(hid.mix_ns),
                ms(hid.host_ns)
            ));
        }
        out.push_str(&format!(", reply {:.1}", ms(self.reply_ns)));
        out
    }
}

/// The slow-request line, whole, so the format is unit-tested without a host.
pub(crate) fn slow_line(service: &str, cmd: u32, total_ns: u64, stages: &Stages) -> String {
    format!(
        "ipc trace: slow {service} cmd {cmd}: {:.1} ms ({})",
        total_ns as f64 / 1e6,
        stages.breakdown()
    )
}

std::thread_local! {
    /// The hid sub-stages of the request being handled on this thread. `request_start` clears it,
    /// so a request that sets no sub-stages never sees the previous request's.
    static HID_STAGES: std::cell::Cell<Option<HidStages>> = const { std::cell::Cell::new(None) };
}

fn take_hid_stages() -> Option<HidStages> {
    HID_STAGES.with(std::cell::Cell::take)
}

/// Record the hid handler's sub-stages for the request that is being timed on this thread.
pub(crate) fn record_hid_stages(stages: HidStages) {
    if trace_on() {
        HID_STAGES.with(|cell| cell.set(Some(stages)));
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) service: String,
    pub(crate) cmd: u32,
    pub(crate) total_ns: u64,
    pub(crate) count: u64,
    pub(crate) max_ns: u64,
}

/// The requests seen in one window. Pure aggregation, so the unit tests drive it without a host.
#[derive(Debug)]
pub(crate) struct Window {
    start_ns: u64,
    stats: BTreeMap<(String, u32), Stat>,
}

impl Window {
    pub(crate) fn new(start_ns: u64) -> Self {
        Self {
            start_ns,
            stats: BTreeMap::new(),
        }
    }

    pub(crate) fn record(&mut self, now_ns: u64, service: &str, cmd: u32, dt_ns: u64) {
        if self.start_ns == 0 {
            self.start_ns = now_ns;
        }
        let entry = self.stats.entry((service.to_owned(), cmd)).or_default();
        entry.total_ns = entry.total_ns.saturating_add(dt_ns);
        entry.count += 1;
        entry.max_ns = entry.max_ns.max(dt_ns);
    }

    pub(crate) fn due(&self, now_ns: u64) -> bool {
        self.start_ns != 0 && now_ns.saturating_sub(self.start_ns) >= IPC_TRACE_WINDOW_NS
    }

    /// Take the window's elapsed time, total call count and the `limit` slowest pairs, then start a new
    /// window at `now_ns`. Ties break by service then command so the output is stable.
    pub(crate) fn take(&mut self, now_ns: u64, limit: usize) -> (u64, u64, Vec<Entry>) {
        let elapsed_ns = now_ns.saturating_sub(self.start_ns);
        let mut entries: Vec<Entry> = self
            .stats
            .iter()
            .map(|((service, cmd), stat)| Entry {
                service: service.clone(),
                cmd: *cmd,
                total_ns: stat.total_ns,
                count: stat.count,
                max_ns: stat.max_ns,
            })
            .collect();
        let total_calls: u64 = entries.iter().map(|e| e.count).sum();
        entries.sort_by(|a, b| {
            b.total_ns
                .cmp(&a.total_ns)
                .then_with(|| a.service.cmp(&b.service))
                .then_with(|| a.cmd.cmp(&b.cmd))
        });
        entries.truncate(limit);
        self.stats.clear();
        self.start_ns = now_ns;
        (elapsed_ns, total_calls, entries)
    }
}

/// A single request this slow is logged at once, so the tester sees the stall as it happens.
pub(crate) fn is_slow(dt_ns: u64) -> bool {
    dt_ns >= IPC_TRACE_SLOW_NS
}

static TRACE_ON: OnceLock<bool> = OnceLock::new();

pub(crate) fn trace_on() -> bool {
    *TRACE_ON.get_or_init(|| acnh_envflag::flag("NX_IPC_TRACE"))
}

static WINDOW: OnceLock<Mutex<Window>> = OnceLock::new();

fn window() -> &'static Mutex<Window> {
    WINDOW.get_or_init(|| Mutex::new(Window::new(0)))
}

/// Times one IPC request. `Drop` records it automatically so every return path is covered,
/// including refusals before a command ID is decoded. Constructed at the top of
/// `ipc_request_inner` so `lock_ns` captures any wait for the session tree's `ReentrantMutex`.
pub(crate) struct Request {
    start_ns: u64,
    service: Option<String>,
    cmd: Option<u32>,
    locked_ns: Option<u64>,
    dispatch_start_ns: Option<u64>,
    dispatch_end_ns: Option<u64>,
}

impl Request {
    pub(crate) fn set_service(&mut self, service: &str) {
        self.service = Some(service.to_owned());
    }

    pub(crate) fn set_cmd(&mut self, cmd: u32) {
        self.cmd = Some(cmd);
    }

    /// The lock is held from here on.
    pub(crate) fn note_locked(&mut self) {
        self.locked_ns = Some((host().monotonic_ns)());
    }

    /// The session lookup and header/buffer parsing are done; the C++ dispatch starts here.
    pub(crate) fn note_dispatch_start(&mut self) {
        self.dispatch_start_ns = Some((host().monotonic_ns)());
    }

    /// The C++ dispatch returned; only the reply is left.
    pub(crate) fn note_dispatch_end(&mut self) {
        self.dispatch_end_ns = Some((host().monotonic_ns)());
    }

    fn stages(&self, now_ns: u64) -> Stages {
        let lock_end = self.locked_ns.unwrap_or(now_ns);
        let lock_ns = lock_end.saturating_sub(self.start_ns);
        if let (Some(start), Some(end)) = (self.dispatch_start_ns, self.dispatch_end_ns) {
            Stages {
                lock_ns,
                parse_ns: start.saturating_sub(lock_end),
                dispatch_ns: end.saturating_sub(start),
                reply_ns: now_ns.saturating_sub(end),
                hid: take_hid_stages(),
            }
        } else {
            // An early return: everything after the lock (including a return before any dispatch) is
            // charged to parsing, and there is no dispatch or reply stage.
            Stages {
                lock_ns,
                parse_ns: now_ns.saturating_sub(lock_end),
                ..Stages::default()
            }
        }
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        let now = (host().monotonic_ns)();
        let service = self.service.as_deref().unwrap_or("(no session)");
        let cmd = self.cmd.unwrap_or(u32::MAX);
        let stages = self.stages(now);
        record(now, service, cmd, stages.total_ns(), &stages);
    }
}

/// Start timing a request, or `None` when the switch is off.
pub(crate) fn request_start() -> Option<Request> {
    trace_on().then(|| {
        HID_STAGES.with(|cell| cell.set(None));
        Request {
            start_ns: (host().monotonic_ns)(),
            service: None,
            cmd: None,
            locked_ns: None,
            dispatch_start_ns: None,
            dispatch_end_ns: None,
        }
    })
}

fn record(now_ns: u64, service: &str, cmd: u32, dt_ns: u64, stages: &Stages) {
    if !trace_on() {
        return;
    }
    if is_slow(dt_ns) {
        host_log(&slow_line(service, cmd, dt_ns, stages));
    }
    let mut guard = window().lock_or_recover();
    guard.record(now_ns, service, cmd, dt_ns);
    if !guard.due(now_ns) {
        return;
    }
    let (elapsed_ns, total_calls, top) = guard.take(now_ns, IPC_TRACE_TOP);
    drop(guard);
    if top.is_empty() {
        return;
    }
    host_log(&format!(
        "ipc trace: {total_calls} calls over {:.2} s, top {IPC_TRACE_TOP} by total time:",
        elapsed_ns as f64 / 1e9
    ));
    for entry in &top {
        host_log(&format!(
            "ipc trace:   {} cmd {}: {:.2} ms total, {} calls, {:.2} ms max",
            entry.service,
            entry.cmd,
            entry.total_ns as f64 / 1e6,
            entry.count,
            entry.max_ns as f64 / 1e6
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(service: &str, cmd: u32, total_ns: u64, count: u64, max_ns: u64) -> Entry {
        Entry {
            service: service.to_owned(),
            cmd,
            total_ns,
            count,
            max_ns,
        }
    }

    #[test]
    fn aggregates_total_count_and_max_per_command() {
        let mut window = Window::new(1_000);
        window.record(1_000, "hid", 206, 100);
        window.record(1_000, "hid", 206, 300);
        window.record(1_000, "IParentalControlService", 1018, 50);

        let (elapsed_ns, total_calls, entries) = window.take(1_000, 5);
        assert_eq!(elapsed_ns, 0);
        assert_eq!(total_calls, 3);
        assert_eq!(
            entries,
            vec![
                entry("hid", 206, 400, 2, 300),
                entry("IParentalControlService", 1018, 50, 1, 50),
            ]
        );
    }

    #[test]
    fn top_is_sorted_by_total_and_limited() {
        let mut window = Window::new(1);
        for (cmd, ns) in [
            (1u32, 10u64),
            (2, 50),
            (3, 20),
            (4, 40),
            (5, 30),
            (6, 60),
            (7, 5),
        ] {
            window.record(1, "svc", cmd, ns);
        }

        let (_, total_calls, top) = window.take(1, 5);
        assert_eq!(total_calls, 7);
        let cmds: Vec<u32> = top.iter().map(|e| e.cmd).collect();
        assert_eq!(cmds, vec![6, 2, 4, 5, 3]);
    }

    #[test]
    fn ties_break_by_service_then_command() {
        let mut window = Window::new(1);
        window.record(1, "b", 2, 10);
        window.record(1, "a", 9, 10);
        window.record(1, "a", 1, 10);

        let (_, _, top) = window.take(1, 5);
        let keys: Vec<(&str, u32)> = top.iter().map(|e| (e.service.as_str(), e.cmd)).collect();
        assert_eq!(keys, vec![("a", 1), ("a", 9), ("b", 2)]);
    }

    #[test]
    fn window_is_due_after_one_second_and_take_resets_it() {
        let start = 5_000;
        let mut window = Window::new(start);
        window.record(start, "svc", 1, 10);
        assert!(!window.due(IPC_TRACE_WINDOW_NS));
        assert!(window.due(start + IPC_TRACE_WINDOW_NS));

        window.take(start + IPC_TRACE_WINDOW_NS, 5);
        assert!(!window.due(start + IPC_TRACE_WINDOW_NS + 1));
        window.record(start + IPC_TRACE_WINDOW_NS + 1, "svc", 1, 10);
        assert!(window.due(start + 2 * IPC_TRACE_WINDOW_NS + 1));
    }

    #[test]
    fn first_record_starts_the_window() {
        let mut window = Window::new(0);
        window.record(7_000, "svc", 1, 10);
        assert!(!window.due(7_000 + IPC_TRACE_WINDOW_NS - 1));
        assert!(window.due(7_000 + IPC_TRACE_WINDOW_NS));
    }

    #[test]
    fn slow_threshold_is_two_milliseconds() {
        assert!(!is_slow(IPC_TRACE_SLOW_NS - 1));
        assert!(is_slow(IPC_TRACE_SLOW_NS));
    }

    #[test]
    fn breakdown_prints_every_stage_and_the_hid_sub_stages() {
        let stages = Stages {
            lock_ns: 0,
            parse_ns: 0,
            dispatch_ns: 28_000_000,
            reply_ns: 100_000,
            hid: Some(HidStages {
                config_ns: 27_900_000,
                mix_ns: 0,
                host_ns: 0,
            }),
        };
        assert_eq!(
            slow_line("hid", 206, 28_100_000, &stages),
            "ipc trace: slow hid cmd 206: 28.1 ms (lock 0.0, parse 0.0, dispatch 28.0 [config 27.9, mix 0.0, host 0.0], reply 0.1)"
        );
    }

    #[test]
    fn breakdown_omits_the_hid_sub_stages_for_other_services() {
        let stages = Stages {
            lock_ns: 100_000,
            parse_ns: 200_000,
            dispatch_ns: 1_500_000,
            reply_ns: 300_000,
            hid: None,
        };
        assert_eq!(
            slow_line("pctl", 1018, stages.total_ns(), &stages),
            "ipc trace: slow pctl cmd 1018: 2.1 ms (lock 0.1, parse 0.2, dispatch 1.5, reply 0.3)"
        );
    }

    #[test]
    fn stage_times_aggregate_to_the_request_total() {
        let stages = Stages {
            lock_ns: 1,
            parse_ns: 2,
            dispatch_ns: 3,
            reply_ns: 4,
            hid: Some(HidStages {
                config_ns: 1,
                mix_ns: 1,
                host_ns: 1,
            }),
        };
        assert_eq!(stages.total_ns(), 10);
        let hid = stages.hid.unwrap();
        let hid_total = hid.config_ns + hid.mix_ns + hid.host_ns;
        assert_eq!(hid_total, 3);
        assert!(hid_total <= stages.dispatch_ns);
    }
}
