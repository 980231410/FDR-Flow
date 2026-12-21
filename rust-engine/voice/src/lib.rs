//! A channel is evaluated once; sends and mirrors consume the processed block.
use flow_contracts::{equalizer::Response, Band, Speaker, FREQUENCIES, MAX_BANDS};
use serde::Serialize;
use std::time::Instant;
mod enhance;
mod eq;
mod volume;
pub use enhance::Plate;
pub use eq::{Equalizer, Gate};
pub use volume::{PlaybackVolume, SmartVolume};

pub const RATE: usize = 48_000;
pub const FRAMES: usize = 480;
pub const SAMPLES: usize = FRAMES * 2;
pub type Block = [f32; SAMPLES];
fn flat_array() -> [Band; MAX_BANDS] {
    let mut out = [Band::default(); MAX_BANDS];
    for (slot, frequency) in out.iter_mut().zip(FREQUENCIES) {
        slot.freq = frequency as f64;
    }
    out
}
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct EffectTimes {
    pub web: f64,
    #[serde(rename = "highPass")]
    pub high_pass: f64,
    pub denoise: f64,
    pub eq: f64,
    pub gate: f64,
    #[serde(rename = "smartVolume")]
    pub smart_volume: f64,
    #[serde(rename = "enhancement")]
    pub enhancement: f64,
}
impl EffectTimes {
    pub fn total(&self) -> f64 {
        self.web
            + self.high_pass
            + self.denoise
            + self.eq
            + self.gate
            + self.smart_volume
            + self.enhancement
    }
    pub fn smoothed(self, last: Self) -> Self {
        let smooth = |a: f64, b: f64| {
            if a == 0. || b == 0. {
                b
            } else {
                a + (b - a) * 0.1
            }
        };
        Self {
            web: smooth(last.web, self.web),
            high_pass: smooth(last.high_pass, self.high_pass),
            denoise: smooth(last.denoise, self.denoise),
            eq: smooth(last.eq, self.eq),
            gate: smooth(last.gate, self.gate),
            smart_volume: smooth(last.smart_volume, self.smart_volume),
            enhancement: smooth(last.enhancement, self.enhancement),
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fx {
    pub on: bool,
    pub eq: bool,
    pub mic: bool,
    pub ai: bool,
    pub echo: bool,
    pub gate: bool,
    pub auto: bool,
    pub strength: u8,
    pub threshold: i32,
    pub quality: bool,
    pub bands: [Band; MAX_BANDS],
    pub band_count: usize,
    pub eq_scale: f64,
    pub intensity: u8,
    pub effects: [u8; 5],
    pub smart_strength: u8,
}
impl Default for Fx {
    fn default() -> Self {
        Self {
            on: false,
            eq: false,
            mic: false,
            ai: false,
            echo: false,
            gate: false,
            auto: false,
            strength: 75,
            threshold: -36,
            quality: false,
            bands: flat_array(),
            band_count: 10,
            eq_scale: 1.,
            intensity: 10,
            effects: [0; 5],
            smart_strength: 0,
        }
    }
}
impl From<&Speaker> for Fx {
    fn from(s: &Speaker) -> Self {
        let mic = s.physical();
        Self {
            on: s.fx,
            eq: s.eq,
            intensity: if !s.mic() {
                s.rack.intensity.clamp(1, 10)
            } else {
                10
            },
            effects: if s.fx && !s.mic() {
                s.rack.effective()
            } else {
                [0; 5]
            },
            smart_strength: if !s.mic() && s.fx && s.smart_volume {
                s.smart_strength.clamp(0, 100) as u8
            } else {
                0
            },
            mic,
            ai: mic && s.ai,
            echo: mic && s.echo,
            gate: mic && s.gate,
            auto: mic && s.auto,
            strength: s.strength.clamp(0, 100) as u8,
            threshold: s.threshold,
            quality: s.denoise_mode == "quality",
            bands: {
                let mut b = [Band::default(); MAX_BANDS];
                for (i, x) in s.bands.iter().take(MAX_BANDS).enumerate() {
                    b[i] = *x;
                }
                b
            },
            band_count: s.bands.len().min(MAX_BANDS),
            // Calculated once on the control side. Never scan a response on the audio thread.
            eq_scale: if s.eq && s.fx && s.auto_gain {
                10f64.powf(
                    Response::with_strength(&s.bands, if s.mic() { 10 } else { s.rack.intensity })
                        .compensation(&s.bands)
                        / 20.,
                )
            } else {
                1.
            },
        }
    }
}
impl Fx {
    pub fn worker(self) -> bool {
        self.on && self.mic && self.ai
    }
    pub fn enabled(self) -> bool {
        self.on
            && (self.eq
                || self.mic && (self.gate || self.echo || self.ai)
                || !self.mic && (self.effects != [0; 5] || self.smart_strength != 0))
    }
}
pub fn ms(s: Instant) -> f64 {
    s.elapsed().as_secs_f64() * 1000.
}
#[derive(Default)]
pub struct Simple {
    equalizer: Equalizer,
    gate: Gate,
    idle: u16,
}
impl Simple {
    pub fn reset(&mut self) {
        self.equalizer.reset();
        self.gate = Gate::default();
        self.idle = 0;
    }
    pub fn process_row(&mut self, block: &mut Block, fx: &Fx) -> (EffectTimes, i32) {
        if !fx.on || (!fx.enabled() && !self.equalizer.active()) {
            self.reset();
            return (EffectTimes::default(), fx.threshold);
        }
        self.apply(block, fx)
    }
    pub fn apply(&mut self, block: &mut Block, fx: &Fx) -> (EffectTimes, i32) {
        let mut times = EffectTimes::default();
        if !fx.on || !fx.enabled() && !self.equalizer.active() {
            self.equalizer.reset();
            self.idle = 0;
            return (
                times,
                if fx.auto {
                    self.gate.threshold
                } else {
                    fx.threshold
                },
            );
        }
        if !fx.eq && self.idle > 45 {
            self.equalizer.reset()
        }
        if block.iter().any(|v| *v != 0.) {
            self.idle = 0
        } else {
            self.idle = self.idle.saturating_add(1)
        }
        if self.idle > 45 {
            return (
                times,
                if fx.auto {
                    self.gate.threshold
                } else {
                    fx.threshold
                },
            );
        }
        if fx.eq || self.equalizer.active() {
            let start = Instant::now();
            self.equalizer.process(block, fx);
            if fx.eq {
                times.eq = ms(start)
            }
        }
        if !fx.mic {
            return (times, fx.threshold);
        }
        let start = Instant::now();
        self.gate.process(block, fx);
        if fx.gate {
            times.gate = ms(start)
        }
        (times, self.gate.threshold)
    }
}
mod deep;
mod echo;
pub use echo::EchoCanceller;
mod native;
pub use native::Assets;
mod processor;
pub use processor::{Processed, Processor};
