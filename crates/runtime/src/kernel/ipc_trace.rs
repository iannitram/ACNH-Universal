//! `NX_IPC_TRACE`: once a second, report the IPC (service, command) pairs that took the most time.
//!
//! The brief is issue #726: the game falls to ~25 fps after the day-1 tent and the game thread sits in
//! `SendSyncRequest`. With the switch off this module does nothing beyond one cached environment read;
//! with it on, every request time (including the wait for the global IPC lock) is charged to the
//! service and command it ran for, and a request of 2 ms or more is logged as it happens.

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
    *TRACE_ON.get_or_init(|| {
        std::env::var("NX_IPC_TRACE")
            .map(|v| v == "1")
            .unwrap_or(false)
    })
}

static WINDOW: OnceLock<Mutex<Window>> = OnceLock::new();

fn window() -> &'static Mutex<Window> {
    WINDOW.get_or_init(|| Mutex::new(Window::new(0)))
}

/// Times one request. Drop records it, so every return path is covered, including a request that fails
/// before a command is known. Declared before `IPC_LOCK` so the timing includes waiting for that lock.
pub(crate) struct Request {
    start_ns: u64,
    service: Option<String>,
    cmd: Option<u32>,
}

impl Request {
    pub(crate) fn set_service(&mut self, service: &str) {
        self.service = Some(service.to_owned());
    }

    pub(crate) fn set_cmd(&mut self, cmd: u32) {
        self.cmd = Some(cmd);
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        let now = (host().monotonic_ns)();
        let service = self.service.as_deref().unwrap_or("(no session)");
        let cmd = self.cmd.unwrap_or(u32::MAX);
        record(now, service, cmd, now.saturating_sub(self.start_ns));
    }
}

/// Start timing a request, or `None` when the switch is off.
pub(crate) fn request_start() -> Option<Request> {
    trace_on().then(|| Request {
        start_ns: (host().monotonic_ns)(),
        service: None,
        cmd: None,
    })
}

fn record(now_ns: u64, service: &str, cmd: u32, dt_ns: u64) {
    if !trace_on() {
        return;
    }
    if is_slow(dt_ns) {
        host_log(&format!(
            "ipc trace: slow {service} cmd {cmd}: {:.2} ms",
            dt_ns as f64 / 1e6
        ));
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
}
