//! FDR's independent stereo implementation of the public controls described at
//! https://github.com/fxsound2/fxsound-app/blob/main/docs/DSP_TUTORIAL.md
//! No FxSound engine code or proprietary tables. 48 kHz; one pass per input,
//! before sends. No callback waits, heap traffic or extra queued samples.
use crate::{Block, FRAMES, RATE};
use flow_contracts::{equalizer::Coefficients, Band, Kind};

const RAMP: usize = 240;
const CEILING: f32 = 0.96605086; // -0.3 dBFS sample peak
#[inline]
fn lerp(from: f32, to: f32, i: usize) -> f32 {
    if i >= RAMP {
        to
    } else {
        from + (to - from) * ((i + 1) as f32 / RAMP as f32)
    }
}
#[inline]
fn clean(x: f32) -> f32 {
    if x.is_finite() && x.abs() > 1e-20 {
        x
    } else {
        0.
    }
}

#[derive(Default)]
struct Filter {
    z: [[f64; 2]; 2],
}
impl Filter {
    #[inline]
    fn tick(&mut self, c: Coefficients, ch: usize, x: f32) -> f32 {
        let z = &mut self.z[ch];
        let x = x as f64;
        let y = x * c.b0 + z[0];
        z[0] = x * c.b1 + z[1] - y * c.a1;
        z[1] = x * c.b2 - y * c.a2;
        if !y.is_finite() {
            *z = [0.; 2];
            return 0.;
        }
        y as f32
    }
}
struct Line {
    ring: Box<[f32]>,
    pos: usize,
}
impl Line {
    fn new(n: usize) -> Self {
        Self {
            ring: vec![0.; n].into_boxed_slice(),
            pos: 0,
        }
    }
    #[inline]
    fn push(&mut self, s: f32) -> f32 {
        let delayed = self.ring[self.pos];
        self.ring[self.pos] = clean(s);
        self.pos += 1;
        if self.pos == self.ring.len() {
            self.pos = 0;
        }
        delayed
    }
    #[inline]
    fn scatter(&mut self, x: f32, k: f32) -> f32 {
        let out = self.ring[self.pos] - k * x;
        self.push(x + k * out);
        out
    }
}
/// A small stereo plate. Two independent all-pass input diffusers feed four
/// damped feedback lines with an orthogonal Hadamard mix. Delay lengths and
/// return taps are our own 48 kHz tuning, not a copy of another reverb.
pub struct Plate {
    diffuse: [Line; 4],
    tank: [Line; 4],
    damped: [f32; 4],
}
impl Default for Plate {
    fn default() -> Self {
        Self {
            diffuse: [149, 233, 307, 419].map(Line::new),
            tank: [1229, 1597, 1873, 2089].map(Line::new),
            damped: [0.; 4],
        }
    }
}
impl Plate {
    #[inline]
    fn tick(&mut self, l: f32, r: f32, decay: f32) -> [f32; 2] {
        let a = self.diffuse[0].scatter(l, 0.68);
        let b = self.diffuse[1].scatter(r, -0.63);
        let a = self.diffuse[2].scatter(a, 0.56);
        let b = self.diffuse[3].scatter(b, -0.6);
        let [x, y, z, w] = self.damped;
        let d = decay * 0.5;
        let u = [
            a + d * (x + y + z + w),
            b + d * (x - y + z - w),
            -a + d * (x + y - z - w),
            b + d * (x - y - z + w),
        ];
        for (j, delay) in self.tank.iter_mut().enumerate() {
            let v = delay.push(u[j]);
            self.damped[j] = clean(self.damped[j] * 0.35 + v * 0.65);
        }
        [(x + y - z + w) * 0.5, (x - y + z + w) * 0.5]
    }
}

#[derive(Default)]
struct Maximizer {
    reduction: f32,
    loudness: f32,
}
impl Maximizer {
    fn amount(n: u8) -> f32 {
        // Published control points. Interpolate at the original FAC MIDI resolution.
        const DB: [f32; 7] = [0., 1.6, 3.1, 4.7, 6.6, 10., 11.6];
        const MIDI: [u8; 7] = [0, 13, 25, 38, 51, 64, 76];
        let n = n.min(76);
        let j = (MIDI.partition_point(|&p| p < n).saturating_sub(1)).min(5);
        let f = (n - MIDI[j]) as f32 / (MIDI[j + 1] - MIDI[j]) as f32;
        10f32.powf((DB[j] + f * (DB[j + 1] - DB[j])) / 20.)
    }
    fn run(&mut self, b: &mut Block, from: u8, to: u8) {
        let frames = b.as_chunks_mut::<2>().0;
        let gain0 = Self::amount(from);
        let gain1 = Self::amount(to);
        let mut requested = [0f32; FRAMES];
        // Use both channels for detection. No extra look-ahead buffer: inspect
        // only frames already supplied by this render call. Never read past it.
        for (i, pair) in frames.iter_mut().enumerate() {
            let p = pair[0].abs().max(pair[1].abs());
            self.loudness = clean(
                self.loudness
                    + (p - self.loudness) * if p > self.loudness { 0.002 } else { 0.00012 },
            );
            let boost = lerp(gain0, gain1, i);
            let headroom = (0.55 / self.loudness.max(0.001)).max(1.05925);
            let g = boost.min(headroom);
            pair[0] *= g;
            pair[1] *= g;
            let peak = p * g;
            requested[i] = if peak > CEILING {
                1. - CEILING / peak
            } else {
                0.
            };
        }
        // Back-propagate the required attenuation at up to 0.75 ms across
        // this block. A peak at the next block's first sample is caught there.
        let mut ahead = 0f32;
        for reduction in requested.iter_mut().rev() {
            ahead = (*reduction).max(ahead - 1. / 36.);
            *reduction = ahead;
        }
        for (i, pair) in frames.iter_mut().enumerate() {
            self.reduction = clean((self.reduction * 0.99965).max(requested[i]));
            let g = 1. - self.reduction;
            for x in pair {
                *x = (*x * g).clamp(-CEILING, CEILING);
            }
        }
        if to == 0 {
            *self = Self::default();
        }
    }
}

#[derive(Default)]
pub(crate) struct Enhance {
    high: Filter,
    bass: Filter,
    max: Maximizer,
    previous: [u8; 5],
    silent: usize,
}
impl Enhance {
    pub fn active(&self) -> bool {
        self.previous != [0; 5]
    }
    pub fn render(
        &mut self,
        block: &mut Block,
        v: [u8; 5],
        mut plate: Option<&mut Plate>,
        silent: bool,
    ) {
        let old = self.previous;
        if old == [0; 5] && v == [0; 5] {
            return;
        }
        self.previous = v;
        self.silent = if silent {
            self.silent.saturating_add(FRAMES)
        } else {
            0
        };
        if self.silent > RATE * 6 || (self.silent > RATE / 2 && v[1] == 0) {
            if self.silent == RATE * 6 + FRAMES || self.silent == RATE / 2 + FRAMES {
                self.max = Default::default();
                self.high = Default::default();
                self.bass = Default::default();
                if let Some(p) = plate.as_deref_mut() {
                    p.clear();
                }
            }
            return;
        }
        let pair = |i: usize| (old[i] as f32 / 127., v[i] as f32 / 127.);
        let (c0, c) = pair(0);
        let (a0, a) = pair(1);
        let (w0, w) = pair(2);
        let (b0, b) = pair(4);
        let hp = Coefficients::for_band(Band {
            freq: 1700.,
            q: std::f64::consts::FRAC_1_SQRT_2,
            kind: Kind::HighPass,
            ..Band::default()
        })
        .unwrap();
        let decay = 0.095 * 10f32.powf(a);
        let wet = |x: f32| {
            if x == 0. {
                0.
            } else {
                0.062 * (x - 38. / 127.)
            }
        };
        let (mix0, mix) = (wet(a0), wet(a));
        // Two half-gain peak sections would change the skirt. Use one 90 Hz
        // section instead, independent of the user's maximum 31 EQ bands.
        let peak = if b > 0. || b0 > 0. {
            Some(bass_coeff(if b > 0. { b } else { b0 }))
        } else {
            None
        };
        let prev_peak = if b0 > 0. && b > 0. && b0 != b {
            Some(bass_coeff(b0))
        } else {
            None
        };
        if c0 == 0. {
            self.high = Filter::default();
        }
        if b0 == 0. {
            self.bass = Filter::default();
        }
        for (i, frame) in block.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            for x in frame.iter_mut() {
                *x = if x.is_finite() {
                    x.clamp(-64., 64.)
                } else {
                    0.
                };
            }
            if c > 0. || c0 > 0. {
                let drive = lerp(c0, c, i) * 3.39;
                for (ch, x) in frame.iter_mut().enumerate() {
                    let treble = self.high.tick(hp, ch, *x);
                    *x += 0.27
                        * (treble * drive)
                            .clamp(-std::f32::consts::FRAC_PI_2, std::f32::consts::FRAC_PI_2)
                            .sin();
                }
            }
            if a > 0. {
                if let Some(tank) = plate.as_deref_mut() {
                    let tail = tank.tick(frame[0], frame[1], decay);
                    let amount = lerp(mix0, mix, i);
                    for ch in 0..2 {
                        frame[ch] += amount * (tail[ch] - frame[ch]);
                    }
                }
            }
            if w > 0. || w0 > 0. {
                let t = lerp(w0, w, i);
                let mid = (frame[0] + frame[1]) * 0.5 * (1. - 0.21 * t);
                let side = (frame[0] - frame[1]) * 0.5 * (1. + 2.1 * t);
                *frame = [mid + side, mid - side];
            }
            if let Some(mut coeff) = peak {
                if let Some(start) = prev_peak {
                    if i < RAMP {
                        let t = (i + 1) as f64 / RAMP as f64;
                        let interp = |a: f64, b: f64| a + (b - a) * t;
                        coeff = Coefficients {
                            b0: interp(start.b0, coeff.b0),
                            b1: interp(start.b1, coeff.b1),
                            b2: interp(start.b2, coeff.b2),
                            a1: interp(start.a1, coeff.a1),
                            a2: interp(start.a2, coeff.a2),
                        };
                    }
                }
                let wet = lerp((b0 > 0.) as u8 as f32, (b > 0.) as u8 as f32, i);
                for (ch, x) in frame.iter_mut().enumerate() {
                    *x += wet * (self.bass.tick(coeff, ch, *x) - *x);
                }
            }
        }
        if v[3] != 0 || old[3] != 0 {
            self.max.run(block, old[3], v[3]);
        }
    }
}
impl Plate {
    fn clear(&mut self) {
        for line in self.diffuse.iter_mut().chain(self.tank.iter_mut()) {
            line.ring.fill(0.);
        }
        self.damped.fill(0.);
    }
}
fn bass_coeff(amount: f32) -> Coefficients {
    // RBJ peaking EQ, 90 Hz, Q=2.5, up to +15 dB. This dedicated stage
    // deliberately exceeds the editable EQ's +12 dB bound.
    let (sin, cos) = (std::f64::consts::TAU * 90. / RATE as f64).sin_cos();
    let alpha = sin / 5.;
    let amp = 10f64.powf(15. * amount as f64 / 40.);
    let inv = 1. / (1. + alpha / amp);
    Coefficients {
        b0: (1. + alpha * amp) * inv,
        b1: -2. * cos * inv,
        b2: (1. - alpha * amp) * inv,
        a1: -2. * cos * inv,
        a2: (1. - alpha / amp) * inv,
    }
}
