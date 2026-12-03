//! A finger's touches on their way to the game's touch screen (Android), ported from upstream's
//! `runtime/src/finger_queue.h` (Nycolazs/ACNHRecomp, MIT). The game samples its screen once a frame and fingers come
//! and go faster: what begins, ends and cancels a touch waits here, and each sample takes one in order. Only moves
//! merge. One touch at a time: each ends, or is cancelled, before the next begins.
//!
//! What waits gets old when the game stops sampling (a stall): it would press what is on the screen by then. A touch
//! that ended more than [`FingerQueue::MAX_AGE_NS`] ago is dropped whole, or cancelled if the game saw it start; after
//! a stall one click at most is left. A touch still down is kept, however long: its finger is there.

/// What a sample of the game sees. After `Held` (or `Start`), `None` means the touch was cancelled; a touch that lifts
/// has its `End` first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FingerState {
    #[default]
    None,
    Start,
    Held,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct FingerSample {
    pub(crate) state: FingerState,
    pub(crate) x: i32,
    pub(crate) y: i32,
    /// `End`: not after a drag.
    pub(crate) click: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Begin,
    Move,
    End,
    Cancel,
}

#[derive(Debug, Clone, Copy)]
struct Event {
    kind: Kind,
    x: i32,
    y: i32,
    click: bool,
    /// An `End`: when the finger lifted.
    ns: u64,
}

impl Event {
    fn new(kind: Kind, x: i32, y: i32) -> Self {
        Event {
            kind,
            x,
            y,
            click: false,
            ns: 0,
        }
    }
}

/// Not thread-safe: the caller holds the touch lock.
#[derive(Debug, Default)]
pub(crate) struct FingerQueue {
    polled: u64,
    events: Vec<Event>,
    open: bool,
    drag: bool,
    x: i32,
    y: i32,
    held: bool,
    at_x: i32,
    at_y: i32,
}

impl FingerQueue {
    /// What waits at most; one more (the game does not sample) drops it all.
    pub(crate) const MAX: usize = 16;
    /// Three quick taps take 6 samples, 300 ms at 20 fps. No sample for longer than this is a stall.
    pub(crate) const MAX_AGE_NS: u64 = 500_000_000;

    pub(crate) fn begin(&mut self, x: i32, y: i32) {
        self.cancel();
        self.room(1);
        self.events.push(Event::new(Kind::Begin, x, y));
        self.open = true;
        self.drag = false;
        self.x = x;
        self.y = y;
    }

    pub(crate) fn move_to(&mut self, x: i32, y: i32, drag: bool) {
        if !self.open {
            return;
        }
        self.drag = self.drag || drag; // once a drag, one until it ends
        if x == self.x && y == self.y {
            return;
        }
        self.x = x;
        self.y = y;
        if let Some(e) = self.events.last_mut().filter(|e| e.kind == Kind::Move) {
            e.x = x;
            e.y = y;
        } else if self.events.len() < Self::MAX {
            self.events.push(Event::new(Kind::Move, x, y));
        }
    }

    /// The touch lifts where it is. A drag's last move is a sample of its own; a click's is its End's place.
    pub(crate) fn end(&mut self, now: u64) {
        if !self.open {
            return;
        }
        self.open = false;
        if !self.drag && self.events.last().is_some_and(|e| e.kind == Kind::Move) {
            self.events.pop();
        }
        if self.room(1) {
            self.events.push(Event {
                kind: Kind::End,
                x: self.x,
                y: self.y,
                click: !self.drag,
                ns: now,
            });
        }
    }

    /// The touch never was: the game drops what it holds, or sees nothing of one it has not seen begin.
    pub(crate) fn cancel(&mut self) {
        if !self.open {
            return;
        }
        self.open = false;
        while self.events.last().is_some_and(|e| e.kind == Kind::Move) {
            self.events.pop();
        }
        if self.events.last().is_some_and(|e| e.kind == Kind::Begin) {
            self.events.pop();
        } else if self.room(1) {
            self.events.push(Event::new(Kind::Cancel, 0, 0));
        }
    }

    /// Another finger's whole tap. It lifted before the open touch did, so it comes first: the open touch is cancelled
    /// and begins again after it. But not during a drag, which would be cut in two: then there is no tap.
    pub(crate) fn tap(&mut self, x: i32, y: i32, now: u64) {
        if self.open && self.drag {
            return;
        }
        let again = self.open;
        let (ox, oy) = (self.x, self.y);
        self.cancel();
        self.room(if again { 3 } else { 2 });
        self.events.push(Event::new(Kind::Begin, x, y));
        self.events.push(Event {
            kind: Kind::End,
            x,
            y,
            click: true,
            ns: now,
        });
        if again {
            self.begin(ox, oy);
        }
    }

    /// Everything that waits is dropped, and the game's touch, if it holds one, is cancelled.
    pub(crate) fn clear(&mut self) {
        self.events.clear();
        self.open = false;
        if self.held {
            self.events.push(Event::new(Kind::Cancel, 0, 0));
        }
    }

    /// Every sample of the game, with or without a touch (that is how a stall shows): drops what is too old. Whether
    /// `sample` then has anything to say: the game holds a touch, or something waits.
    pub(crate) fn poll(&mut self, now: u64) -> bool {
        let stalled = now.wrapping_sub(self.polled) > Self::MAX_AGE_NS;
        self.polled = now;
        let old = |e: &Event| now.wrapping_sub(e.ns) > Self::MAX_AGE_NS;
        // Past what is left of the touch the game holds: a move, then its end or its cancel.
        let mut k = 0usize;
        let mut click = false;
        while self.held && k < self.events.len() && self.events[k].kind != Kind::Begin {
            if self.events[k].kind == Kind::End {
                if old(&self.events[k]) {
                    // and its move with it
                    self.events.drain(..k);
                    self.events[0] = Event::new(Kind::Cancel, 0, 0);
                    k = 0;
                } else {
                    click = self.events[k].click;
                }
            }
            k += 1;
        }
        // Then whole touches, which the game has not seen: all ended but the last, which may still be down. After a
        // stall only the newest that ended is left, and not even that one after a click of the touch the game holds.
        let last_end = (k..self.events.len())
            .rev()
            .find(|&e| self.events[e].kind == Kind::End)
            .unwrap_or(0);
        let mut kept: Vec<Event> = self.events[..k].to_vec();
        let mut from = k;
        while from < self.events.len() {
            let mut to = from;
            while to < self.events.len() && self.events[to].kind != Kind::End {
                to += 1;
            }
            let ended = to < self.events.len();
            let next = if ended { to + 1 } else { to };
            if !ended || !(old(&self.events[to]) || (stalled && (click || to != last_end))) {
                kept.extend_from_slice(&self.events[from..next]);
            }
            from = next;
        }
        self.events = kept;
        self.held || !self.events.is_empty()
    }

    /// After `poll`.
    pub(crate) fn sample(&mut self) -> FingerSample {
        if self.events.is_empty() {
            return if self.held {
                FingerSample {
                    state: FingerState::Held,
                    x: self.at_x,
                    y: self.at_y,
                    click: false,
                }
            } else {
                FingerSample::default()
            };
        }
        let e = self.events.remove(0);
        self.held = matches!(e.kind, Kind::Begin | Kind::Move);
        if e.kind == Kind::Cancel {
            return FingerSample::default();
        }
        self.at_x = e.x;
        self.at_y = e.y;
        FingerSample {
            state: match e.kind {
                Kind::Begin => FingerState::Start,
                Kind::Move => FingerState::Held,
                _ => FingerState::End,
            },
            x: e.x,
            y: e.y,
            click: e.click,
        }
    }

    /// Room for `n` more; false: there was none, and `clear` made it (the touch they were for is gone too).
    fn room(&mut self, n: usize) -> bool {
        if self.events.len() + n <= Self::MAX {
            return true;
        }
        self.clear();
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cases of upstream's `tests/finger_queue_test.cpp`, with the clock moved by hand.
    struct Run {
        q: FingerQueue,
        ns: u64,
    }

    impl Run {
        fn new() -> Self {
            Run {
                q: FingerQueue::default(),
                ns: 1_000_000_000_000,
            }
        }
        fn wait_ms(&mut self, ms: u64) {
            self.ns += ms * 1_000_000;
        }
        /// The next samples, a frame (33 ms) apart: "S1" a start at x 1, "H1" held, "E1" an end (a click; "e1"
        /// after a drag), "-" no touch.
        fn samples(&mut self, count: usize) -> String {
            let mut all = Vec::new();
            for _ in 0..count {
                self.wait_ms(33);
                self.q.poll(self.ns);
                let s = self.q.sample();
                all.push(match s.state {
                    FingerState::None => "-".to_string(),
                    FingerState::Start => format!("S{}", s.x),
                    FingerState::Held => format!("H{}", s.x),
                    FingerState::End => format!("{}{}", if s.click { 'E' } else { 'e' }, s.x),
                });
            }
            all.join(" ")
        }
        fn expect(&mut self, want: &str) {
            let got = self.samples(want.split(' ').count());
            assert_eq!(got, want);
        }
        fn end(&mut self) {
            self.q.end(self.ns);
        }
        fn tap(&mut self, x: i32) {
            self.q.tap(x, 0, self.ns);
        }
    }

    #[test]
    fn touches() {
        let mut r = Run::new();
        r.expect("- -");
        assert!(!r.q.poll(r.ns));
        r.q.begin(1, 0);
        r.expect("S1 H1 H1");
        r.end();
        r.expect("E1 - -");
        assert!(!r.q.poll(r.ns));

        r.q.begin(1, 0); // a whole tap between two samples
        r.end();
        r.expect("S1 E1 -");

        r.q.begin(1, 0); // only moves merge: the start stays where it was
        r.q.move_to(2, 0, false);
        r.q.move_to(3, 0, true);
        r.expect("S1 H3 H3");
        r.q.move_to(4, 0, false); // once a drag, always one
        r.end();
        r.expect("H4 e4 -");

        r.q.begin(1, 0); // a click's small moves do not make it longer
        r.q.move_to(2, 0, false);
        r.end();
        r.expect("S1 E2 -");

        r.end();
        r.q.cancel();
        r.q.move_to(5, 0, true); // of no touch
        r.expect("- -");
    }

    #[test]
    fn cancels() {
        let mut r = Run::new();
        r.q.begin(1, 0);
        r.expect("S1");
        r.q.move_to(2, 0, false);
        r.q.cancel();
        r.expect("- -");

        r.q.begin(1, 0); // the game never saw it
        r.q.move_to(2, 0, false);
        r.q.cancel();
        assert!(!r.q.poll(r.ns));
        r.expect("-");

        r.q.begin(1, 0); // one finger at a time: a second start cancels the first
        r.expect("S1");
        r.q.begin(2, 0);
        r.expect("- S2 H2");
        r.end();
        r.expect("E2 -");
    }

    #[test]
    fn two_thumbs() {
        // (a) the left one's tap, and the right one down before the next sample
        let mut r = Run::new();
        r.tap(1);
        r.q.begin(2, 0);
        r.expect("S1 E1 S2 H2");
        r.end();
        r.expect("E2 -");

        // (b) a sample later
        let mut r = Run::new();
        r.tap(1);
        r.expect("S1");
        r.q.begin(2, 0);
        r.expect("E1 S2");
        r.end();
        r.expect("E2 -");

        // (c) the right one down before the left one lifts: the left tap first, then the right one's touch again
        let mut r = Run::new();
        r.q.begin(2, 0);
        r.expect("S2 H2");
        r.tap(1);
        r.expect("- S1 E1 S2 H2");
        r.end();
        r.expect("E2 -");
        r.q.begin(2, 0); // the game had not seen it yet
        r.tap(1);
        r.end();
        r.expect("S1 E1 S2 E2 -");

        // a drag is not cut, and a tap during it is none, also after a long one or a cancel
        let mut r = Run::new();
        for frames in [2, 60] {
            r.q.begin(2, 0);
            r.q.move_to(3, 0, true);
            r.expect("S2 H3");
            r.tap(1);
            r.samples(frames);
            r.q.move_to(2, 0, false); // back where it was: still one
            r.tap(1);
            r.end();
            r.expect("H2 e2 - -");
        }
        r.q.begin(2, 0);
        r.q.move_to(3, 0, true);
        r.expect("S2 H3");
        r.tap(1);
        r.q.cancel();
        r.expect("- - -");
        r.tap(1); // the next one is not lost
        r.expect("S1 E1 -");

        // a finger that only rests is no drag, however long
        let mut r = Run::new();
        r.q.begin(2, 0);
        r.samples(90);
        r.q.move_to(3, 0, false);
        r.tap(1);
        r.expect("- S1 E1 S3 H3");
        r.end();
        r.expect("E3 -");

        // (d) cancelled, and a new one before the next sample: the game sees the first go
        let mut r = Run::new();
        r.q.begin(1, 0);
        r.expect("S1");
        r.q.cancel();
        r.q.begin(2, 0);
        r.expect("- S2 H2");
        r.end();
        r.expect("E2 -");
    }

    #[test]
    fn full_and_clear() {
        for held in [false, true] {
            // more than fits, unsampled: the game's touch is cancelled, the newest one stays
            let mut r = Run::new();
            if held {
                r.q.begin(1, 0);
                r.expect("S1");
                r.q.move_to(2, 0, true);
                r.end();
            }
            for _ in 0..(FingerQueue::MAX / 2 - usize::from(held)) {
                r.tap(5);
            }
            r.q.begin(9, 0);
            if held {
                r.expect("-");
            }
            r.expect("S9 H9");
            r.end();
            r.expect("E9 - -");
        }
        let mut r = Run::new();
        r.q.begin(1, 0);
        r.expect("S1");
        r.q.clear(); // the game's touch is cancelled
        r.expect("- -");
        assert!(!r.q.poll(r.ns));
    }

    #[test]
    fn a_stall_drops_old_touches() {
        // Taps that ended long before the game sampled again: only the newest is left after the stall.
        let mut r = Run::new();
        r.tap(1);
        r.tap(2);
        r.wait_ms(400);
        r.tap(3);
        r.wait_ms(200); // a stall: the first two are over 500 ms old now
        r.expect("S3 E3 -");

        // A touch still down is kept, however long.
        let mut r = Run::new();
        r.q.begin(4, 0);
        r.wait_ms(5_000);
        r.expect("S4 H4");
    }
}
