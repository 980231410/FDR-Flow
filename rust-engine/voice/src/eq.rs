use crate::{Band, Block, Fx, FRAMES};
#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a2: f64,
    z1: f64,
    z2: f64,
    last: Option<Band>,
}
impl Biquad {
    fn process(&mut self, signal: &mut [f32], p: Band) {
        if self.last != Some(p) {
            let a = 10f64.powf(p.gain / 40.);
            let w = std::f64::consts::TAU * p.freq / 48000.;
            let alpha = w.sin() / (2. * p.q);
            let a0 = 1. + alpha / a;
            self.b0 = (1. + alpha * a) / a0;
            self.b1 = -2. * w.cos() / a0;
            self.b2 = (1. - alpha * a) / a0;
            self.a2 = (1. - alpha / a) / a0;
            self.last = Some(p)
        }
        for sample in signal {
            let x = *sample as f64;
            let y = self.b0 * x + self.z1;
            self.z1 = self.b1 * x - self.b1 * y + self.z2;
            self.z2 = self.b2 * x - self.a2 * y;
            *sample = y as f32
        }
    }
}
#[derive(Default)]
pub struct Equalizer {
    filters: [[Biquad; 10]; 2],
    spare: [[Biquad; 10]; 2],
    last: [Band; 10],
    active: bool,
}
impl Equalizer {
    pub fn active(&self) -> bool {
        self.active
    }
    pub fn reset(&mut self) {
        if self.active {
            self.filters = Default::default();
            self.active = false
        }
    }
    fn run(bank: &mut [Biquad; 10], buf: &mut [f32], bands: &[Band; 10]) {
        for (filter, p) in bank.iter_mut().zip(bands) {
            filter.process(buf, *p)
        }
    }
    pub fn process(&mut self, block: &mut Block, fx: &Fx) {
        let enable = fx.eq && fx.on;
        let fade = enable != self.active
            || enable
                && self
                    .last
                    .iter()
                    .zip(&fx.bands)
                    .filter(|(a, b)| a != b)
                    .take(2)
                    .count()
                    > 1;
        if fade && enable {
            std::mem::swap(&mut self.filters, &mut self.spare);
            self.filters = Default::default()
        }
        for ch in 0..2 {
            let mut signal: [f32; FRAMES] = std::array::from_fn(|i| block[i * 2 + ch]);
            let mut transition = [0.; 240];
            if fade {
                transition.copy_from_slice(&signal[..240]);
                if self.active {
                    let old = if enable {
                        &mut self.spare
                    } else {
                        &mut self.filters
                    };
                    Self::run(&mut old[ch], &mut transition, &self.last)
                }
            }
            if enable {
                Self::run(&mut self.filters[ch], &mut signal, &fx.bands)
            }
            if fade {
                for (i, x) in transition.iter().enumerate() {
                    signal[i] = *x + (signal[i] - *x) * ((i + 1) as f32 / 240.)
                }
            }
            for (i, x) in signal.iter().enumerate() {
                block[i * 2 + ch] = *x
            }
        }
        if enable {
            self.last = fx.bands;
            self.active = true
        } else {
            self.reset()
        }
    }
}
pub struct Gate {
    noise: f64,
    gain: f64,
    pub threshold: i32,
}
impl Default for Gate {
    fn default() -> Self {
        Self {
            noise: -52.,
            gain: 1.,
            threshold: -36,
        }
    }
}
impl Gate {
    pub fn process(&mut self, block: &mut Block, p: &Fx) {
        if !p.gate && !p.auto {
            self.gain = 1.;
            self.threshold = p.threshold;
            return;
        }
        let mut power = 0f64;
        for v in block.as_chunks::<2>().0 {
            power += (v[0] * v[0] + v[1] * v[1]) as f64
        }
        let level = 10. * (power / block.len() as f64).max(1e-10).log10();
        if level > -90. {
            self.noise += (level - self.noise) * if level < self.noise { 0.075 } else { 0.0015 }
        }
        self.threshold = if p.auto {
            (self.noise + 10.).round_ties_even().clamp(-60., -10.) as i32
        } else {
            p.threshold
        };
        if !p.gate {
            self.gain = 1.;
            return;
        }
        let target = 10f64.powf((2. * (level - self.threshold as f64)).clamp(-65., 0.) / 20.);
        let slew = if target > self.gain { 0.007 } else { 0.00026 };
        for pair in block.as_chunks_mut::<2>().0 {
            self.gain += (target - self.gain) * slew;
            for x in pair {
                *x *= self.gain as f32
            }
        }
    }
}
