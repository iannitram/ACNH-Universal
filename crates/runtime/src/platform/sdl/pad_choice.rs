//! Which controller drives player 1 on Windows, where one does. Ported from `runtime/src/pad_choice.h`
//! and `tests/pad_choice_test.cpp`; no SDL calls here, so it builds and tests on every OS.

// Only Windows' pad scan reads this; the other hosts keep their own join rule.
#![allow(dead_code)]

/// One open controller's sample: SDL's id, its buttons without the triggers, and the triggers 0..32767.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pad {
    pub id: u32,
    pub buttons: u64,
    pub left_trigger: i32,
    pub right_trigger: i32,
}

const TOGETHER: u64 = 50; // ms
const BUSY: u64 = 2000; // ms
const TRIGGER_DOWN: i32 = 12000;
const TRIGGER_UP: i32 = 6000;
const LEFT_TRIGGER: u64 = 1 << 62;
const RIGHT_TRIGGER: u64 = 1 << 63;

#[derive(Clone, Copy, Default)]
struct Known {
    id: u32,
    /// What is down, including a trigger bit that reached its threshold.
    down: u64,
    /// When something was pressed, and what.
    pressed: u64,
    /// When something changed.
    changed: u64,
    /// Something was pressed.
    any: bool,
    /// A press at `since` the one in use has not reacted to yet.
    waits: bool,
    since: u64,
    /// Presses together with the one in use.
    together: i32,
}

/// The first of SDL's list, as long as it is connected, unless another one's button is pressed and
/// it does not react: it is one that gives no input (a receiver, another program's virtual
/// controller, an interface of the controller that stays silent). The one in use is passed on at
/// once; only the change takes [`TOGETHER`].
///
/// - Buttons already down when a controller connects do not count until they are pressed again, nor
///   do triggers make a controller take over (some rest half way), but they show that the one in use
///   reacts.
/// - Two that react to the same press, within [`TOGETHER`] of each other, are copies of one
///   controller (the real one and DS4Windows' virtual one, say): the first in SDL's list is the one
///   in use. Each such press (up to 5) also makes the other copy's next press alone not count: a
///   button the remapping leaves out.
/// - While the one in use has a button down that changed in the last [`BUSY`], it is being played
///   with; one that stays down longer may be stuck.
#[derive(Default)]
pub struct PadChoice {
    known: Vec<Known>,
    used: u32,
}

impl PadChoice {
    pub const fn new() -> Self {
        Self {
            known: Vec::new(),
            used: 0,
        }
    }

    /// Each sample: the open controllers in SDL's order. The id of the one in use, 0: none.
    pub fn choose(&mut self, pads: &[Pad], now_ms: u64) -> u32 {
        let mut known: Vec<Known> = Vec::with_capacity(pads.len());
        for p in pads {
            let old = self.known.iter().find(|k| k.id == p.id).copied();
            let mut k = old.unwrap_or_default();
            let mut down = p.buttons;
            let left = if k.down & LEFT_TRIGGER != 0 {
                TRIGGER_UP
            } else {
                TRIGGER_DOWN
            };
            let right = if k.down & RIGHT_TRIGGER != 0 {
                TRIGGER_UP
            } else {
                TRIGGER_DOWN
            };
            if p.left_trigger > left {
                down |= LEFT_TRIGGER;
            }
            if p.right_trigger > right {
                down |= RIGHT_TRIGGER;
            }
            if old.is_none() {
                k.id = p.id;
            } else if down != k.down {
                k.changed = now_ms;
                let pressed = down & !k.down;
                if pressed != 0 {
                    k.pressed = now_ms;
                    k.any = true;
                }
                if pressed & !(LEFT_TRIGGER | RIGHT_TRIGGER) != 0 && !k.waits {
                    k.waits = true;
                    k.since = now_ms;
                }
            }
            k.down = down;
            known.push(k);
        }
        self.known = known;

        let Some(used_index) = self.known.iter().position(|k| k.id == self.used) else {
            self.used = self.known.first().map(|k| k.id).unwrap_or(0);
            for k in &mut self.known {
                k.waits = false;
                k.together = 0;
            }
            return self.used;
        };
        self.known[used_index].waits = false;
        for i in 0..self.known.len() {
            if !self.known[i].waits {
                continue;
            }
            let used = self.known[used_index];
            let since = self.known[i].since;
            if used.any
                && used.pressed.wrapping_add(TOGETHER) >= since
                && used.pressed <= since.wrapping_add(TOGETHER)
            {
                self.known[i].waits = false;
                self.known[i].together = (self.known[i].together + 1).min(5);
                if i < used_index {
                    return self.use_next(used_index, i);
                }
            } else if now_ms.wrapping_sub(since) > TOGETHER {
                self.known[i].waits = false;
                let busy = (used.down & !(LEFT_TRIGGER | RIGHT_TRIGGER)) != 0
                    && now_ms.wrapping_sub(used.changed) < BUSY;
                if busy {
                    continue;
                }
                if self.known[i].together > 0 {
                    self.known[i].together -= 1;
                } else {
                    return self.use_next(used_index, i);
                }
            }
        }
        self.used
    }

    fn use_next(&mut self, used_index: usize, next_index: usize) -> u32 {
        self.known[used_index].together = self.known[next_index].together;
        self.known[next_index].together = 0;
        for k in &mut self.known {
            k.waits = false;
        }
        self.used = self.known[next_index].id;
        self.used
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: u64 = 1;
    const B: u64 = 2;

    fn pad(id: u32) -> Pad {
        Pad {
            id,
            ..Pad::default()
        }
    }

    struct Host {
        choice: PadChoice,
        pads: Vec<Pad>,
        ms: u64,
        used: u32,
        /// Of the one in use.
        changes: i32,
    }

    impl Host {
        fn new() -> Self {
            Self {
                choice: PadChoice::new(),
                pads: Vec::new(),
                ms: 1000,
                used: 0,
                changes: 0,
            }
        }

        fn pad(&mut self, id: u32) -> &mut Pad {
            self.pads
                .iter_mut()
                .find(|p| p.id == id)
                .expect("a pad with that id")
        }

        fn run(&mut self, time: u64) {
            let end = self.ms + time;
            while self.ms < end {
                let now = self.choice.choose(&self.pads, self.ms);
                if self.used != 0 && now != self.used {
                    self.changes += 1;
                }
                self.used = now;
                self.ms += 2;
            }
        }

        fn tap(&mut self, id: u32) {
            self.tap_with(id, A, 80);
        }

        fn tap_with(&mut self, id: u32, button: u64, time: u64) {
            self.pad(id).buttons |= button;
            self.run(time);
            self.pad(id).buttons &= !button;
            self.run(200);
        }

        /// One press on two copies of a controller, the second `late` ms after the first.
        fn tap_both(&mut self, first: u32, second: u32, late: u64) {
            self.pad(first).buttons |= A;
            self.run(late);
            self.pad(second).buttons |= A;
            self.run(80);
            self.pad(first).buttons &= !A;
            self.run(late);
            self.pad(second).buttons &= !A;
            self.run(100);
        }
    }

    #[test]
    fn one() {
        let mut h = Host::new();
        h.run(10);
        assert_eq!(h.used, 0);
        h.pads = vec![pad(1)];
        h.run(2);
        assert_eq!(h.used, 1); // at once, without a press
        h.tap(1);
        assert_eq!(h.used, 1);
    }

    #[test]
    fn silent_first() {
        // The first one gives no input: the press of another takes over.
        let mut h = Host::new();
        h.pads = vec![pad(1), pad(2), pad(3)];
        h.run(100);
        assert_eq!(h.used, 1);
        h.pad(2).buttons = A;
        h.run(40);
        assert_eq!(h.used, 1);
        h.run(20);
        assert_eq!(h.used, 2);
        h.pad(2).buttons = 0;
        h.run(100);
        h.tap_with(2, B, 80);
        assert!(h.used == 2 && h.changes == 1);
        h.tap_with(3, B, 10); // a short tap too
        assert_eq!(h.used, 3);
        h.tap(1);
        assert_eq!(h.used, 1);
    }

    #[test]
    fn held_when_it_connects() {
        let mut h = Host::new();
        h.pads = vec![pad(1)];
        h.tap(1);
        h.pads.push(Pad {
            id: 2,
            buttons: A | B,
            ..Pad::default()
        });
        h.run(5000);
        h.tap(1);
        assert!(h.used == 1 && h.changes == 0);
        h.pad(2).buttons = B; // let go, pressed: now it counts
        h.run(100);
        assert_eq!(h.used, 1);
        h.pad(2).buttons |= A;
        h.run(60);
        assert_eq!(h.used, 2);
        // In use, its other button stays down, stuck. The first controller takes over again all the same.
        h.pad(2).buttons = B;
        h.run(500);
        h.tap(1);
        assert_eq!(h.used, 2); // not yet: it was used half a second ago
        h.run(2000);
        h.tap(1);
        assert_eq!(h.used, 1);
        h.tap(1);
        assert!(h.used == 1 && h.changes == 2);
        let mut first = Host::new(); // the only one, held when it connects
        first.pads = vec![Pad {
            id: 1,
            buttons: A,
            ..Pad::default()
        }];
        first.run(10);
        assert_eq!(first.used, 1);
        first.run(3000);
        first.pads.push(pad(2));
        first.run(10);
        first.tap(2);
        assert_eq!(first.used, 2);
    }

    #[test]
    fn stuck_trigger() {
        let mut h = Host::new();
        h.pads = vec![pad(1)];
        h.tap(1);
        h.pads.push(Pad {
            id: 2,
            left_trigger: 16384,
            ..Pad::default()
        });
        h.run(100);
        h.pads.push(pad(3)); // reported at rest at first, half way then
        h.run(10);
        h.pad(3).right_trigger = 16384;
        h.run(100);
        for k in 0..200 {
            // noise around the threshold
            h.pad(2).left_trigger = if k % 2 != 0 { 11900 } else { 12100 };
            h.pad(3).right_trigger = if k % 2 != 0 { 12100 } else { 5000 };
            h.run(20);
        }
        assert!(h.used == 1 && h.changes == 0);
        h.tap(1);
        assert_eq!(h.used, 1);
        // The one in use has the stuck trigger: the other's press takes over.
        let mut s = Host::new();
        s.pads = vec![
            Pad {
                id: 1,
                left_trigger: 32767,
                right_trigger: 32767,
                ..Pad::default()
            },
            pad(2),
        ];
        s.run(100);
        s.tap(2);
        assert_eq!(s.used, 2);
        // Its trigger is how a remapped controller in use reacts to the other copy's button.
        let mut r = Host::new();
        r.pads = vec![pad(1), pad(2)];
        r.run(100);
        for _ in 0..10 {
            r.pad(2).buttons = A;
            r.run(6);
            r.pad(1).left_trigger = 32767;
            r.run(100);
            r.pad(2).buttons = 0;
            r.pad(1).left_trigger = 0;
            r.run(100);
        }
        assert!(r.used == 1 && r.changes == 0);
    }

    #[test]
    fn copies() {
        // Whichever comes first, the first of SDL's list is used, all the time.
        for late in [0u64, 2, 10, 30, 48] {
            for first in [1u32, 2, 0] {
                // 0: in turns
                let mut h = Host::new();
                h.pads = vec![pad(1), pad(2)];
                h.run(100);
                for k in 0..20 {
                    let a = if first != 0 {
                        first
                    } else {
                        1 + (k % 2) as u32
                    };
                    h.tap_both(a, 3 - a, late);
                }
                assert!(h.used == 1 && h.changes == 0);
                // A button the remapping leaves out, pressed now and then.
                for _ in 0..20 {
                    h.tap_with(2, B, 80);
                    h.tap_both(2, 1, late);
                }
                assert!(h.used == 1 && h.changes == 0);
                for _ in 0..6 {
                    h.tap_with(2, B, 80); // the first one no longer reacts
                }
                assert!(h.used == 2 && h.changes == 1);
                h.tap_both(2, 1, late); // it does again
                assert!(h.used == 1 && h.changes == 2);
                h.tap_with(2, B, 80);
                assert_eq!(h.used, 1);
            }
        }
    }

    #[test]
    fn removed() {
        let mut h = Host::new();
        h.pads = vec![pad(1), pad(2)];
        h.run(100);
        h.tap(2);
        assert_eq!(h.used, 2);
        h.pad(2).buttons = A; // unplugged with a button down
        h.run(20);
        h.pads = vec![pad(1)];
        h.run(2);
        assert_eq!(h.used, 1);
        h.pads = vec![
            pad(1),
            Pad {
                id: 5,
                buttons: A,
                ..Pad::default()
            },
        ]; // back with another id, its button still down
        h.run(1000);
        assert_eq!(h.used, 1);
        h.pad(5).buttons = 0;
        h.run(50);
        h.tap(5);
        assert_eq!(h.used, 5);
        h.pads = vec![];
        h.run(10);
        assert_eq!(h.used, 0);
        h.pads = vec![pad(6), pad(7)];
        h.run(2);
        assert_eq!(h.used, 6);
        h.pads = vec![pad(8), pad(6), pad(7)]; // a new one before the one in use, as the base: that one stays
        h.run(100);
        h.tap(6);
        assert_eq!(h.used, 6);
        h.tap_both(6, 8, 4); // unless it is a copy of it
        assert_eq!(h.used, 8);
    }

    #[test]
    fn busy() {
        // Being played with, a button held: another's press does not interrupt it.
        let mut h = Host::new();
        h.pads = vec![pad(1), pad(2)];
        h.run(100);
        h.pad(1).buttons = B;
        h.run(1000);
        h.tap(2);
        assert_eq!(h.used, 1);
    }
}
