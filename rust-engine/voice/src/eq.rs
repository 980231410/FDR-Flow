use crate::{Block, Fx, FRAMES};
use flow_contracts::{equalizer::Coefficients, Band, MAX_BANDS};

#[derive(Clone, Copy, Default)]
struct Section {
    coeff: Option<Coefficients>,
    state: [[f64; 2]; 2],
}
impl Section {
    fn run(&mut self, ch: usize, signal: &mut [f32]) {
        let Some(c) = self.coeff else { return };
        let [mut z1, mut z2] = self.state[ch];
        for v in signal {
            let x = *v as f64;
            let y = c.b0 * x + z1;
            z1 = c.b1 * x - c.a1 * y + z2;
            z2 = c.b2 * x - c.a2 * y;
            *v = y as f32;
        }
        self.state[ch] = [z1, z2];
    }
}
#[derive(Default)]
pub struct Equalizer {
    filters: [Section; MAX_BANDS],
    spare: [Section; MAX_BANDS],
    last: [Band; MAX_BANDS],
    count: usize,
    scale: f64,
    intensity: u8,
    active: bool,
}
impl Equalizer {
    pub fn active(&self) -> bool {
        self.active
    }
    pub fn reset(&mut self) {
        self.active = false;
        self.count = 0;
        self.scale = 1.;
    }
    fn run(stages: &mut [Section], ch: usize, signal: &mut [f32], scale: f64) {
        if scale != 1. {
            for v in &mut *signal {
                *v = (*v as f64 * scale) as f32;
            }
        }
        for section in stages {
            section.run(ch, signal)
        }
    }
    pub fn process(&mut self, block: &mut Block, fx: &Fx) {
        let enabled = fx.on && fx.eq;
        let count = fx.band_count.min(MAX_BANDS);
        let bands = &fx.bands[..count];
        let changed = enabled
            && (!self.active
                || count != self.count
                || self.last[..count] != *bands
                || self.intensity != fx.intensity
                || self.scale != fx.eq_scale);
        // Preserve the existing single-peaking-band retune behaviour. Structural
        // changes, bypass and gain compensation use separate 5 ms transitions.
        let fade = enabled != self.active
            || changed
                && (count != self.count
                    || self.intensity != fx.intensity
                    || self.scale != fx.eq_scale
                    || bands.iter().zip(self.last.iter()).any(|(a, b)| {
                        a.kind != b.kind
                            || a.enabled != b.enabled
                            || (a.kind.gain() && (a.gain == 0.) != (b.gain == 0.))
                    })
                    || bands
                        .iter()
                        .zip(self.last.iter())
                        .filter(|(a, b)| a != b)
                        .take(2)
                        .count()
                        > 1);
        if changed {
            if fade && self.active {
                self.spare = self.filters;
            }
            for (i, b) in bands.iter().enumerate() {
                if !self.active || i >= self.count || self.last[i] != *b || fade {
                    let reset = !self.active
                        || i >= self.count
                        || self.last[i].kind != b.kind
                        || self.last[i].enabled != b.enabled
                        || (fade && (self.scale == fx.eq_scale || self.count != count));
                    if reset {
                        self.filters[i].state = Default::default();
                    }
                    self.filters[i].coeff = Coefficients::for_strength(*b, fx.intensity);
                }
            }
        }
        for ch in 0..2 {
            let mut signal: [f32; FRAMES] = std::array::from_fn(|i| block[i * 2 + ch]);
            let mut old = [0.; 240];
            if fade {
                old.copy_from_slice(&signal[..240]);
                if self.active {
                    let previous = if enabled {
                        &mut self.spare
                    } else {
                        &mut self.filters
                    };
                    Self::run(&mut previous[..self.count], ch, &mut old, self.scale);
                }
            }
            if enabled {
                Self::run(&mut self.filters[..count], ch, &mut signal, fx.eq_scale)
            }
            if fade {
                for (i, x) in old.iter().enumerate() {
                    signal[i] = *x + (signal[i] - *x) * ((i + 1) as f32 / 240.);
                }
            }
            for (i, x) in signal.iter().enumerate() {
                block[i * 2 + ch] = *x
            }
        }
        if enabled {
            if changed {
                self.last = fx.bands;
                self.count = count;
                self.scale = fx.eq_scale;
                self.intensity = fx.intensity;
            }
            self.active = true;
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
    pub(crate) fn closed() -> Self {
        Self {
            gain: 0.,
            ..Self::default()
        }
    }
    pub(crate) fn process_input(&mut self, block: &mut Block, p: &Fx) {
        self.expand(block, p, true)
    }
    pub fn process(&mut self, block: &mut Block, p: &Fx) {
        self.expand(block, p, false)
    }
    fn expand(&mut self, block: &mut Block, p: &Fx, input: bool) {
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
        // A gentler pre-stage and a fast attack preserve the first consonant.
        let slope = if input { 1.0 } else { 2.0 };
        let target = 10f64.powf((slope * (level - self.threshold as f64)).clamp(-65., 0.) / 20.);
        let slew = if target > self.gain {
            if input {
                0.026
            } else {
                0.007
            }
        } else {
            0.00026
        };
        for pair in block.as_chunks_mut::<2>().0 {
            self.gain += (target - self.gain) * slew;
            for x in pair {
                *x *= self.gain as f32
            }
        }
    }
}
