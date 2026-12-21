//! Shared transfer functions for the DSP, the response plot and portable presets.
//! 48 kHz RBJ peaking, shelf and pass filters, normalized to a0 = 1.
//! Reference: https://www.w3.org/TR/audio-eq-cookbook/
use crate::{Band, Kind, MAX_BANDS};
use std::f64::consts::{PI, TAU};
pub const RATE: f64 = 48000.;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Coefficients {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}
impl Coefficients {
    fn new(b: [f64; 3], a: [f64; 3]) -> Self {
        Self {
            b0: b[0] / a[0],
            b1: b[1] / a[0],
            b2: b[2] / a[0],
            a1: a[1] / a[0],
            a2: a[2] / a[0],
        }
    }
    pub fn for_band(b: Band) -> Option<Self> {
        if !b.enabled || !b.valid() || (b.kind.gain() && b.gain == 0.) {
            return None;
        }
        let (s, c) = (TAU * b.freq / RATE).sin_cos();
        let alpha = s / (2. * b.q);
        let a = 10f64.powf(b.gain / 40.);
        let common = [1. + alpha, -2. * c, 1. - alpha];
        Some(match b.kind {
            Kind::Peak => Self::new(
                [1. + alpha * a, -2. * c, 1. - alpha * a],
                [1. + alpha / a, -2. * c, 1. - alpha / a],
            ),
            Kind::HighPass => Self::new([(1. + c) / 2., -1. - c, (1. + c) / 2.], common),
            Kind::LowPass => Self::new([(1. - c) / 2., 1. - c, (1. - c) / 2.], common),
            Kind::Notch => Self::new([1., -2. * c, 1.], common),
            Kind::LowShelf | Kind::HighShelf => {
                let d = if b.kind == Kind::LowShelf { 1. } else { -1. };
                let u = a + 1.;
                let v = a - 1.;
                let x = 2. * a.sqrt() * alpha;
                Self::new(
                    [
                        a * (u - d * v * c + x),
                        2. * a * (d * v - u * c),
                        a * (u - d * v * c - x),
                    ],
                    [u + d * v * c + x, -2. * (d * v + u * c), u + d * v * c - x],
                )
            }
        })
    }
    pub fn for_strength(mut b: Band, intensity: u8) -> Option<Self> {
        let wet = intensity.clamp(1, 10) as f64 / 10.;
        if b.kind.gain() {
            b.gain *= wet;
        }
        let mut c = Self::for_band(b)?;
        // Filters without a dB control blend their transfer with unity while
        // retaining the original poles. The plot uses these exact coefficients.
        if !b.kind.gain() && intensity < 10 {
            c.b0 = 1. + (c.b0 - 1.) * wet;
            c.b1 = c.a1 + (c.b1 - c.a1) * wet;
            c.b2 = c.a2 + (c.b2 - c.a2) * wet;
        }
        Some(c)
    }
    pub fn audition(freq: f64, q: f64) -> Self {
        let (s, c) = (TAU * freq / RATE).sin_cos();
        let a = s / (2. * q);
        Self::new([a, 0., -a], [1. + a, -2. * c, 1. - a])
    }
    pub fn db_at(self, cos: f64, sin: f64) -> f64 {
        // Rotate numerator and denominator by exp(j*w) to avoid cancellation.
        let num =
            (self.b1 + (self.b0 + self.b2) * cos).powi(2) + ((self.b0 - self.b2) * sin).powi(2);
        let den = (self.a1 + (1. + self.a2) * cos).powi(2) + ((1. - self.a2) * sin).powi(2);
        10. * (num / den.max(1e-30)).max(1e-30).log10()
    }
}
/// Exact digital half-power limits for the constant-peak bandpass used by solo.
pub fn limits(freq: f64, q: f64) -> (f64, f64) {
    let center = (PI * freq / RATE).tan();
    let d = 0.5 / q;
    let w = (1. + d * d).sqrt() + d;
    (
        (center / w).atan() * RATE / PI,
        (center * w).atan() * RATE / PI,
    )
}
pub fn position(f: f64) -> f64 {
    ((f / 20.).log10() / 3.).clamp(0., 1.)
}
pub fn frequency(p: f64) -> f64 {
    20. * 10_f64.powf(3. * p.clamp(0., 1.))
}

pub struct Response {
    stages: [Coefficients; MAX_BANDS],
    n: usize,
}
impl Response {
    pub fn new(bands: &[Band]) -> Self {
        Self::with_strength(bands, 10)
    }
    pub fn with_strength(bands: &[Band], intensity: u8) -> Self {
        let mut v = Self {
            stages: [Coefficients::default(); MAX_BANDS],
            n: 0,
        };
        for c in bands
            .iter()
            .copied()
            .filter_map(|b| Coefficients::for_strength(b, intensity))
            .take(MAX_BANDS)
        {
            v.stages[v.n] = c;
            v.n += 1;
        }
        v
    }
    pub fn db(&self, hz: f64) -> f64 {
        let (s, c) = (TAU * hz / RATE).sin_cos();
        self.stages[..self.n].iter().map(|x| x.db_at(c, s)).sum()
    }
    /// Control thread only. Include DC and Nyquist, refine each local maximum
    /// (especially high-Q bands close to Nyquist) and round attenuation upwards.
    pub fn compensation(&self, bands: &[Band]) -> f64 {
        if self.n == 0 {
            return 0.;
        }
        let mut peak = self.db(0.).max(self.db(RATE * 0.5)).max(0.);
        for b in bands.iter().filter(|b| b.enabled) {
            peak = peak.max(self.db(b.freq));
        }
        const STEPS: usize = 768;
        let mut f0 = 0.;
        let mut f1 = 5.;
        let mut y0 = self.db(f0);
        let mut y1 = self.db(f1);
        for j in 1..=STEPS {
            let f2 = 5. * 4800_f64.powf(j as f64 / STEPS as f64);
            let y2 = self.db(f2);
            if y1 >= y0 && y1 > y2 && y1 >= peak - 1.5 {
                let (mut left, mut right) = (f0, f2);
                for _ in 0..13 {
                    let third = (right - left) / 3.;
                    let (p, q) = (self.db(left + third), self.db(right - third));
                    peak = peak.max(p).max(q);
                    if p < q {
                        left += third
                    } else {
                        right -= third
                    }
                }
            }
            peak = peak.max(y1).max(y2);
            (f0, f1, y0, y1) = (f1, f2, y1, y2);
        }
        if peak < 1e-6 {
            0.
        } else {
            -((peak * 100. - 1e-7).ceil() / 100.)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn band(kind: Kind) -> Band {
        Band {
            freq: 1000.,
            gain: 6.,
            q: std::f64::consts::FRAC_1_SQRT_2,
            kind,
            ..Default::default()
        }
    }
    #[test]
    fn curves_and_solo_use_digital_breakpoints() {
        for (kind, lo, mid, hi) in [
            (Kind::Peak, 0., 6., 0.),
            (Kind::LowShelf, 6., 3., 0.),
            (Kind::HighShelf, 0., 3., 6.),
            (Kind::HighPass, -300., -3.0103, 0.),
            (Kind::LowPass, 0., -3.0103, -300.),
            (Kind::Notch, 0., -300., 0.),
        ] {
            let r = Response::new(&[band(kind)]);
            for (hz, db) in [(0., lo), (1000., mid), (24000., hi)] {
                let actual = r.db(hz);
                assert!(
                    (actual - db).abs() < 0.001 || (db <= -200. && actual < -180.),
                    "{kind:?} {hz} {actual}"
                );
            }
        }
        for f in [20., 1000., 18000., 20000.] {
            for q in [0.1, 1.15, 12.] {
                let c = Coefficients::audition(f, q);
                let (l, h) = limits(f, q);
                for freq in [l, h] {
                    let (s, v) = (TAU * freq / RATE).sin_cos();
                    assert!((c.db_at(v, s) + 3.010299957).abs() < 1e-5);
                }
            }
        }
    }
    #[test]
    fn overlapping_bands_and_high_q_are_compensated() {
        let mut b = [band(Kind::Peak); 2];
        assert_eq!(Response::new(&b).compensation(&b), -12.);
        b[1].enabled = false;
        assert_eq!(Response::new(&b).compensation(&b), -6.);
        b[0].gain = -8.;
        assert_eq!(Response::new(&b).compensation(&b), 0.);
        b[0].kind = Kind::HighPass;
        b[0].freq = 19620.1;
        b[0].q = 12.;
        let r = Response::new(&b);
        let gain = r.compensation(&b);
        for f in 0..=24000 {
            assert!(r.db(f as f64) + gain <= 0.001)
        }
    }
}
