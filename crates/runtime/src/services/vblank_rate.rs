//! The display's vblanks as ticks of 60 Hz, ported from upstream's `vblank_rate.h` (575dec5).
//!
//! No OS calls here: `fonts_vi.rs` uses these decisions and the tests below cover them.

/// How many vblanks, `period` ns apart, make a 60 Hz tick: 1 to 4, or 0 when the display's rate is no multiple of 60 Hz.
pub(crate) fn vblanks_per_tick(period: f64) -> i32 {
    if period <= 0.0 {
        return 0;
    }
    let r = 16_666_667.0 / period;
    let k = r.round();
    if !(1.0..=4.0).contains(&k) || (r - k).abs() > 0.03 * k {
        0
    } else {
        k as i32
    }
}

/// The ticks while the display stays the same: one every `per_tick` vblanks, and their period, averaged.
pub(crate) struct VblankTicks {
    measured: f64,
    period: f64,
    per_tick: i32,
    prev: u64,
    n: u64,
}

impl VblankTicks {
    pub(crate) fn new(period: f64, per_tick: i32, last: u64) -> Self {
        Self {
            measured: period,
            period,
            per_tick,
            prev: last,
            n: 0,
        }
    }

    /// `true`: a tick.
    pub(crate) fn vblank(&mut self, now: u64) -> bool {
        let d = now.saturating_sub(self.prev) as f64;
        self.prev = now;
        if d > 0.5 * self.measured && d < 1.5 * self.measured {
            self.period = self.period * 0.99 + d * 0.01;
        }
        self.n += 1;
        self.n.is_multiple_of(self.per_tick as u64)
    }

    pub(crate) fn tick_period(&self) -> u64 {
        (self.period * self.per_tick as f64) as u64
    }
}

/// The vblanks' rate after the display changed. A waiting thread wakes up late, or misses some when the CPU is busy:
/// over 30 waits the time is divided by the vblanks it holds (each wait by the median one, rounded), where only the
/// first and the last wake-up count. Taken only if it is the display's reported rate, or four times in a row the one
/// from before (the display did not really change): with FreeSync or G-Sync the vblanks follow the game's presents.
pub(crate) struct VblankMeasure {
    reported: f64,
    before: f64,
    period: f64,
    times: [f64; Self::TIMES],
    prev: u64,
    n: usize,
    as_before: i32,
}

impl VblankMeasure {
    const TIMES: usize = 30;

    pub(crate) fn new(reported_hz: i32, period_before: f64) -> Self {
        Self {
            reported: if reported_hz > 0 {
                1e9 / reported_hz as f64
            } else {
                0.0
            },
            before: period_before,
            period: 0.0,
            times: [0.0; Self::TIMES],
            prev: 0,
            n: 0,
            as_before: 0,
        }
    }

    /// `true`: the rate is known.
    pub(crate) fn vblank(&mut self, now: u64) -> bool {
        if self.prev != 0 {
            self.times[self.n] = now.saturating_sub(self.prev) as f64;
            self.n += 1;
        }
        self.prev = now;
        if self.n < Self::TIMES {
            return false;
        }
        self.n = 0;
        let mut sorted = self.times;
        sorted.sort_by(f64::total_cmp);
        let median = sorted[Self::TIMES / 2];
        if median <= 0.0 {
            return false;
        }
        let mut sum = 0.0;
        let mut vblanks: i64 = 0;
        for t in self.times {
            sum += t;
            vblanks += (t / median).min(1e6).round() as i64;
        }
        self.period = sum / vblanks.max(1) as f64;
        self.as_before = if self.same(self.before) {
            self.as_before + 1
        } else {
            0
        };
        self.same(self.reported) || self.as_before == 4
    }

    /// Of the last 30 waits, ns; 0: not yet.
    pub(crate) fn period(&self) -> f64 {
        self.period
    }

    fn same(&self, period: f64) -> bool {
        period > 0.0 && (self.period / period - 1.0).abs() <= 0.025
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICK: f64 = 16_666_667.0;

    /// The wake-ups of a thread that waits for each vblank: `late` ms after it on average (exponential), and none for
    /// those that passed meanwhile, as with WaitForVBlank.
    struct Display {
        at: f64,
        hz: f64,
        seed: u32,
    }

    impl Display {
        fn new(hz: f64, seed: u32) -> Self {
            Self { at: 1e9, hz, seed }
        }

        fn wait(&mut self, late: f64) -> u64 {
            let p = 1e9 / self.hz;
            let wake = self.at
                + p
                + if late > 0.0 {
                    self.exponential(late) * 1e6
                } else {
                    0.0
                };
            self.at += p * ((wake - self.at) / p).floor().max(1.0);
            wake as u64
        }

        fn unit(&mut self) -> f64 {
            self.seed = self
                .seed
                .wrapping_mul(1_664_525)
                .wrapping_add(1_013_904_223);
            f64::from(self.seed >> 8) / f64::from(1u32 << 24)
        }

        fn exponential(&mut self, mean: f64) -> f64 {
            -mean * (1.0 - self.unit()).ln()
        }
    }

    /// The display changed. The vblanks until its rate is taken, 0: not in 10 s; `period` as measured then.
    fn measured(d: &mut Display, reported: i32, before: f64, late: f64) -> (i32, f64) {
        let mut m = VblankMeasure::new(reported, before);
        let until = d.at + 10e9;
        let mut n = 0;
        while d.at < until {
            n += 1;
            if m.vblank(d.wait(late)) {
                return (n, m.period());
            }
        }
        (0, m.period())
    }

    /// The loop of real_vsync before these changes, word for word.
    struct Reference {
        p: f64,
        period: f64,
        k: u64,
        prev: u64,
        n: u64,
    }

    impl Reference {
        fn vblank(&mut self, now: u64) -> bool {
            let d = now.saturating_sub(self.prev) as f64;
            self.prev = now;
            if d > 0.5 * self.p && d < 1.5 * self.p {
                self.period = self.period * 0.99 + d * 0.01;
            }
            self.n += 1;
            self.n.is_multiple_of(self.k)
        }
    }

    #[test]
    fn rate_is_a_multiple_of_60_or_the_timed_tick() {
        assert_eq!(vblanks_per_tick(1e9 / 60.0), 1);
        assert_eq!(vblanks_per_tick(1e9 / 59.94), 1);
        assert_eq!(vblanks_per_tick(1e9 / 120.0), 2);
        assert_eq!(vblanks_per_tick(1e9 / 240.0), 4);
        assert_eq!(vblanks_per_tick(1e9 / 75.0), 0);
        assert_eq!(vblanks_per_tick(1e9 / 144.0), 0);
        assert_eq!(vblanks_per_tick(1e9 / 90.0), 0);
        assert_eq!(vblanks_per_tick(0.0), 0);
    }

    #[test]
    fn steady_60_and_120_are_measured() {
        for (hz, per_tick) in [(60.0, 1), (120.0, 2)] {
            let mut d = Display::new(hz, 5);
            let (n, period) = measured(&mut d, hz as i32, 0.0, 0.0);
            assert_eq!(n, 31, "{hz} Hz");
            assert_eq!(vblanks_per_tick(period), per_tick, "{hz} Hz");
        }
    }

    #[test]
    fn a_move_from_240_to_60_gives_60() {
        let mut d = Display::new(60.0, 1);
        let (n, period) = measured(&mut d, 60, 1e9 / 240.0, 0.5);
        assert!(n > 0 && n <= 6 * 60, "{n}");
        assert_eq!(vblanks_per_tick(period), 1);
    }

    #[test]
    fn not_a_multiple_of_60_gives_the_timed_tick() {
        for hz in [75.0, 90.0, 144.0, 165.0] {
            let mut d = Display::new(hz, 9);
            let (n, period) = measured(&mut d, hz as i32, 1e9 / 60.0, 0.2);
            assert!(n > 0 && n <= (6.0 * hz) as i32, "{hz} Hz: {n}");
            assert_eq!(vblanks_per_tick(period), 0, "{hz} Hz");
        }
    }

    #[test]
    fn late_wake_ups_never_turn_the_real_vblanks_off() {
        for seed in 1..=200 {
            let mut d = Display::new(60.0, seed);
            let mut m = VblankMeasure::new(60, 1e9 / 60.0);
            let mut known = false;
            for _ in 0..1200 {
                if m.vblank(d.wait(0.5)) {
                    known = true;
                    assert_eq!(vblanks_per_tick(m.period()), 1, "seed {seed}");
                }
            }
            assert!(
                known,
                "seed {seed}: the real vblanks were given up for good"
            );
        }
    }

    #[test]
    fn variable_refresh_rate_is_not_taken() {
        let mut m = VblankMeasure::new(144, 1e9 / 144.0);
        let mut d = Display::new(72.0, 3);
        let mut at = 1e9;
        let mut known = false;
        for _ in 0..3000 {
            let u = d.unit();
            at += 1e9 / (48.0 + 52.0 * u);
            known |= m.vblank(at as u64);
        }
        assert!(!known);
    }

    #[test]
    fn ticks_while_the_display_stays_the_same_match_the_old_loop() {
        for hz in [
            59.94, 60.0, 75.0, 119.88, 120.0, 143.9, 144.0, 164.8, 165.0, 179.95, 239.76, 240.0,
        ] {
            for late in [0.0, 0.2, 0.5, 1.0, 2.0] {
                let mut d = Display::new(hz, 7);
                let t0 = d.wait(late);
                let mut t = t0;
                for _ in 0..30 {
                    t = d.wait(late);
                }
                let p = (t - t0) as f64 / 30.0;
                let r = TICK / p;
                let k = r.round();
                let per_tick = if !(1.0..=4.0).contains(&k) || (r - k).abs() > 0.03 * k {
                    0
                } else {
                    k as i32
                };
                assert_eq!(vblanks_per_tick(p), per_tick, "{hz} Hz");
                if per_tick == 0 {
                    continue;
                }
                let mut before = Reference {
                    p,
                    period: p,
                    k: per_tick as u64,
                    prev: t,
                    n: 0,
                };
                let mut now = VblankTicks::new(p, per_tick, t);
                for i in 0..20000 {
                    if i == 10000 {
                        d.at += 3600e9;
                    }
                    let t = d.wait(late);
                    assert_eq!(before.vblank(t), now.vblank(t), "{hz} Hz, {late} ms");
                    assert_eq!((before.period * before.k as f64) as u64, now.tick_period());
                }
            }
        }
    }
}
