// Shared queue policy. Only live application inputs can use fast reserve recovery.
const MS: usize = 96;
#[derive(Default)]
pub struct Queue {
    mode: i32,
    pub target: usize,
    pub ready: bool,
    recovering: bool,
    high: usize,
    low: usize,
    risk: u32,
    last_miss: Option<u64>,
    cool_until: u64,
    stable: u64,
    fade: bool,
    started: bool,
    first: bool,
    credit: usize,
    fraction: usize,
    quiet_after: usize,
    previous_after: usize,
    pub slew: i64,
    pub reason: i64,
    pub previous: usize,
    pub changed: u64,
    pub phase: i64,
    pub recovered_frames: usize,
    elapsed: usize,
}
impl Queue {
    fn set_target(&mut self, next: usize, reason: i64, now: u64) {
        if self.target == next {
            return;
        }
        self.fraction = 0;
        self.previous = self.target;
        self.target = next;
        self.reason = reason;
        self.changed = now;
        self.high = 0;
        self.low = 0;
        self.credit = 0;
        self.stable = now;
    }
    pub fn take(&mut self, avail: usize, want: usize, mode: i64, now: u64, cap: usize) -> usize {
        let mode = match mode {
            -10 | -20 | -30 | 10 | 20 | 30 | 40 => mode as i32,
            _ => 30,
        };
        let start = mode.unsigned_abs() as usize;
        if self.mode != mode {
            self.high = 0;
            self.low = 0;
            self.credit = 0;
            self.fraction = 0;
            self.mode = mode;
            self.risk = 0;
            self.last_miss = None;
            self.cool_until = 0;
            self.stable = now;
            self.set_target(start, 1, now);
        }
        let ceiling = (cap.saturating_sub(want) / MS)
            .saturating_sub(1)
            .min(if mode == -30 { 60 } else { 40 });
        let floor = start.min(ceiling);
        self.set_target(self.target.clamp(floor, ceiling), 5, now);
        let avail = avail & !1;
        self.first = !self.started;
        if !self.started {
            if avail < want + self.target * MS {
                return 0;
            }
            self.started = true;
            self.stable = now;
        }
        let full = avail >= want;
        let onset = !full && !self.recovering;
        let shallow = avail < want + want.min(start * MS);
        if !full || shallow || self.recovering {
            self.stable = now;
        }
        if mode < 0 {
            self.risk = if full && shallow {
                (self.risk + 1).min(2)
            } else {
                0
            };
            let pair = onset
                && self
                    .last_miss
                    .is_some_and(|t| now.saturating_sub(t) <= 2000);
            if onset {
                self.last_miss = Some(now);
            }
            if (pair || self.risk == 2) && now >= self.cool_until && self.target < ceiling {
                self.set_target(ceiling.min(self.target + 10), if pair { 3 } else { 2 }, now);
                self.cool_until = now + 2000;
                self.risk = 0;
                self.last_miss = None;
            } else if self.target > floor
                && now.saturating_sub(self.stable) >= if mode == -30 { 30000 } else { 15000 }
            {
                self.set_target(floor.max(self.target.saturating_sub(10)), 4, now);
                self.last_miss = None;
            }
        } else {
            self.risk = 0;
        }
        if !full {
            if avail == 0 {
                self.previous_after = 0;
                self.fraction = 0;
                self.quiet_after = 0;
            }
            if onset {
                self.elapsed = 0;
            }
            self.elapsed = self.elapsed.saturating_add(want / 2).min(i32::MAX as usize);
            self.high = 0;
            self.low = 0;
            self.credit = 0;
        } else if self.recovering {
            self.recovered_frames = self.elapsed;
        }
        self.ready = full;
        self.recovering = !full;
        self.phase = if !full {
            2
        } else if avail - want < self.target.saturating_sub(5) * MS {
            3
        } else {
            1
        };
        avail.min(want) & !1
    }
    pub fn mix(&mut self, at: impl Fn(usize) -> f32, avail: usize, out: &mut [f32]) -> usize {
        self.mix_input(at, avail, out, false)
    }
    pub(super) fn mix_input(
        &mut self,
        at: impl Fn(usize) -> f32,
        avail: usize,
        out: &mut [f32],
        app: bool,
    ) -> usize {
        let n = out.len();
        let extra = avail - n;
        self.quiet_after = self.quiet_after.saturating_sub(n / MS);
        let supplied = avail > self.previous_after;
        self.previous_after = extra;
        let target = self.target * MS;
        if self.ready && supplied && extra < target.saturating_sub(5 * MS) && n >= MS {
            self.low += n;
            if self.low >= 250 * MS {
                self.low = 0;
                if (0..n).all(|k| at(k).abs() < 0.0001) {
                    let keep = n.min(target - extra) & !1;
                    self.previous_after += keep;
                    return n - keep;
                }
            }
        } else {
            self.low = 0
        }
        let mut skip = 0;
        if !self.first
            && self.ready
            && supplied
            && n >= MS
            && n.is_multiple_of(2)
            && extra < (if self.mode == -30 { 120 } else { 65 }) * MS
        {
            let mut delta = if extra < target.saturating_sub(5 * MS) {
                -1
            } else if extra > target + 5 * MS {
                1
            } else {
                0
            };
            if delta > 0 && (0..((extra - target) & !1)).all(|k| at(k).abs() < 0.0001) {
                delta = 0;
            }
            if delta == 0 {
                self.credit = 0;
            } else if n < 960 {
                self.credit += n;
                if self.credit < 960 {
                    delta = 0;
                } else {
                    self.credit -= 960;
                }
            }
            if app && self.mode == -30 && n == 960 && delta < 0 {
                if self.quiet_after == 0
                    && extra < target.saturating_sub(10 * MS)
                    && (0..n).all(|k| at(k).abs() <= 0.00005)
                {
                    self.quiet_after = 250;
                    self.previous_after += 192;
                    return n - 192;
                }
                self.fraction += if target - extra > 10 * MS { 24 } else { 12 };
                delta = -((self.fraction / 10).min(3) as i32);
                self.fraction %= 10;
            }
            if delta != 0 {
                self.slew += i64::from(delta);
                self.previous_after = (extra as i32 - 2 * delta) as usize;
                let frames = n / 2;
                for k in 0..frames {
                    let pos = (k as i32 * (frames as i32 - 1 + delta)) as f32 / (frames - 1) as f32;
                    let a = pos as usize;
                    let f = pos - a as f32;
                    for side in 0..2 {
                        let i = 2 * a + side;
                        let x = at(i);
                        out[2 * k + side] = if f == 0. { x } else { x + (at(i + 2) - x) * f };
                    }
                }
                self.high = 0;
                return (n as i32 + 2 * delta) as usize;
            }
        }
        if extra <= target + 5 * MS || n < MS || (avail | n) & 1 != 0 {
            self.high = 0
        } else {
            self.high += n;
            let excess = (extra - target) & !1;
            let limit = if self.mode == -30 { 120 } else { 65 } * MS;
            if (0..excess).all(|i| at(i).abs() < 0.0001) {
                skip = excess
            } else if extra >= limit || self.high >= 150 * MS {
                let desired = if extra >= limit {
                    excess
                } else {
                    excess.min(8 * MS)
                };
                let mut best = f32::INFINITY;
                for d in (desired - 4 * MS..=desired).rev().step_by(2) {
                    let mut score = 0.;
                    for k in (0..n.min(2 * MS)).step_by(6) {
                        let l = at(k) - at(k + d);
                        let r = at(k + 1) - at(k + 1 + d);
                        score += l * l + r * r;
                        if score >= best {
                            break;
                        }
                    }
                    if score < best {
                        best = score;
                        skip = d
                    }
                    if best == 0. {
                        break;
                    }
                }
            }
        }
        let fade = if skip == 0 {
            0
        } else {
            self.high = 0;
            n.min(4 * MS) & !1
        };
        for (i, x) in out.iter_mut().enumerate() {
            let v = at(i + skip);
            *x = if i < fade {
                let old = at(i);
                old + (v - old) * ((i & !1) as f32 / (fade - 2) as f32)
            } else {
                v
            }
        }
        self.previous_after -= skip;
        n + skip
    }
    pub fn smooth(&mut self, out: &mut [f32], n: usize) {
        if !self.started {
            return;
        }
        let ramp = n.min(192) & !1;
        if self.fade && n > 0 {
            for (i, x) in out.iter_mut().take(ramp).enumerate() {
                *x *= (i & !1) as f32 / ramp as f32
            }
            self.fade = false
        }
        if n < out.len() {
            for i in 0..ramp {
                out[n - 1 - i] *= (i & !1) as f32 / ramp as f32
            }
            self.fade = true
        }
    }
}

#[test]
fn shared_recovery_vectors() {
    let mut q = Queue::default();
    for line in include_str!("recovery.csv")
        .lines()
        .filter(|l| !l.starts_with('#'))
    {
        let t: Vec<i64> = line.split(',').map(|s| s.parse().unwrap()).collect();
        if t[0] != 0 {
            q = Queue::default();
        }
        let n = q.take(
            t[2] as usize,
            t[3] as usize,
            t[4],
            t[1] as u64,
            t[5] as usize,
        );
        assert_eq!([n as i64, q.target as i64, q.phase], t[6..], "{line}");
        if n > 0 {
            let mut samples = vec![0.; n];
            let consumed = q.mix(
                |k| {
                    assert!(k < t[2] as usize);
                    if k % 2 == 0 {
                        0.25
                    } else {
                        -0.25
                    }
                },
                t[2] as usize,
                &mut samples,
            );
            assert!(consumed <= t[2] as usize && consumed.is_multiple_of(2));
            assert!(samples
                .as_chunks::<2>()
                .0
                .iter()
                .all(|p| p[0] == -p[1] && p[0] > 0.));
        }
    }
}
