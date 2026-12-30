//! Smart Volume uses Rodio's AGC only. The following five effects are independent.
use crate::{
    enhance::{Enhance, Plate},
    ms, Block, EffectTimes, Fx, RATE,
};
use rodio::{
    math::db_to_linear,
    source::{AutomaticGainControl, AutomaticGainControlSettings},
    ChannelCount, SampleRate, Source,
};
use std::time::{Duration, Instant};

const FADE: Duration = Duration::from_millis(5);

// One mono control sample per stereo frame. Processing the louder side once, then
// applying its gain to both samples keeps L/R timing and panning intact, including
// anti-phase content. Do not sum stereo down to mono in the actual audio path.
struct Level(f64);
impl Iterator for Level {
    type Item = f64;
    #[inline]
    fn next(&mut self) -> Option<f64> {
        Some(self.0)
    }
}
impl Source for Level {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> ChannelCount {
        ChannelCount::MIN
    }
    fn sample_rate(&self) -> SampleRate {
        SampleRate::new(RATE as u32).unwrap()
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

/// Rodio's 8192-sample RMS history is allocated on the control thread. The
/// audio thread swaps whole states, never clones them or frees the history.
pub struct SmartVolume {
    agc: AutomaticGainControl<Level>,
    wet: f64,
}
impl Default for SmartVolume {
    fn default() -> Self {
        // Product tuning: -6 dBFS detector target and +12 dB maximum lift.
        // Keep Rodio's default 4-second upward and immediate downward response.
        let settings = AutomaticGainControlSettings {
            target_level: db_to_linear(-6.0),
            absolute_max_gain: db_to_linear(12.0),
            ..Default::default()
        };
        Self {
            agc: Level(0.).automatic_gain_control(settings),
            wet: 0.,
        }
    }
}

pub struct PlaybackVolume {
    pub smart: Option<SmartVolume>,
    pub plate: Option<Plate>,
    enhance: Enhance,
    last_smart_gain: f64,
    silent: bool,
}
impl Default for PlaybackVolume {
    fn default() -> Self {
        Self {
            smart: None,
            plate: None,
            enhance: Enhance::default(),
            last_smart_gain: 1.,
            silent: true,
        }
    }
}
impl PlaybackVolume {
    pub fn reset(&mut self) {
        self.enhance = Enhance::default();
        self.last_smart_gain = 1.;
        self.silent = true;
    }
    pub fn process(&mut self, block: &mut Block, fx: &Fx, times: &mut EffectTimes) {
        if !fx.on {
            self.reset();
            return;
        }
        // EQ is the master switch for the five enhancements, not Smart Volume.
        // Drop the previous envelopes immediately instead of rendering a last
        // enhanced block on the dry route. The graph retires the plate separately.
        if !fx.eq && self.enhance.active() {
            self.enhance = Enhance::default();
        }
        let smart = fx.smart_strength > 0 && self.smart.is_some();
        let enhance = fx.eq && (fx.effects != [0; 5] || self.enhance.active());
        if !enhance && !smart && self.last_smart_gain == 1. {
            return;
        }
        // Do not let long digital silence wind up an automatic gain controller.
        let silent = block.iter().all(|s| *s == 0.);
        if silent {
            if !smart {
                self.last_smart_gain = 1.;
            }
        } else if let Some(state) = self.smart.as_mut().filter(|_| smart) {
            // The slider mixes dry and levelled signals. Both refer to this same frame.
            let start = Instant::now();
            let wet = f64::from(fx.smart_strength) / 100.;
            let mut ramp = Level(1.).linear_gain_ramp(FADE, state.wet, wet, true);
            for frame in block.as_chunks_mut::<2>().0 {
                let peak = frame_peak(frame);
                state.agc.inner_mut().0 = peak;
                let leveled = state.agc.next().unwrap();
                let mix = if state.wet == wet {
                    wet
                } else {
                    ramp.next().unwrap()
                };
                if peak > 0. {
                    self.last_smart_gain = 1. + mix * (leveled / peak - 1.);
                    apply(frame, self.last_smart_gain);
                }
            }
            state.wet = wet;
            times.smart_volume = ms(start);
        } else if self.last_smart_gain != 1. {
            if !self.silent {
                let ramp = Level(1.).linear_gain_ramp(FADE, self.last_smart_gain, 1., true);
                for (frame, gain) in block.as_chunks_mut::<2>().0.iter_mut().zip(ramp) {
                    apply(frame, gain);
                }
            }
            self.last_smart_gain = 1.;
        }
        if enhance {
            let start = Instant::now();
            self.enhance
                .render(block, fx.effects, self.plate.as_mut(), silent);
            times.enhancement = ms(start);
        }
        self.silent = silent;
    }
}

#[inline]
fn frame_peak(frame: &mut [f32; 2]) -> f64 {
    for sample in frame.iter_mut() {
        if !sample.is_finite() {
            *sample = 0.;
        }
    }
    frame[0].abs().max(frame[1].abs()) as f64
}
#[inline]
fn apply(frame: &mut [f32; 2], gain: f64) {
    for s in frame {
        *s = (*s as f64 * gain) as f32;
    }
}

/// Linked, downward-only sample peak protection. Use the remainder of the
/// existing 10 ms block for attack; no future block or extra latency.
#[derive(Clone, Copy)]
pub struct PeakGuard {
    gain: f32,
}
impl Default for PeakGuard {
    fn default() -> Self {
        Self { gain: 1. }
    }
}
impl PeakGuard {
    pub fn apply(&mut self, block: &mut Block) {
        const CEILING: f32 = 0.8912509; // -1 dBFS
        const RELEASE: f32 = 0.00020831; // 100 ms at 48 kHz
        let mut envelope = [1.0f32; crate::FRAMES];
        let mut allowed = 1.0f32;
        for (pair, g) in block
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(&mut envelope)
            .rev()
        {
            for x in &mut *pair {
                if !x.is_finite() {
                    *x = 0.;
                }
            }
            let peak = pair[0].abs().max(pair[1].abs());
            allowed = (allowed + 1. / 144.).min(1.);
            if peak > CEILING {
                allowed = allowed.min(CEILING / peak);
            }
            *g = allowed;
        }
        if self.gain == 1. && allowed == 1. && envelope.iter().all(|g| *g == 1.) {
            return;
        }
        for (pair, g) in block.as_chunks_mut::<2>().0.iter_mut().zip(envelope) {
            self.gain = (self.gain + (1. - self.gain) * RELEASE).min(g);
            if self.gain > 0.99985 && g == 1. {
                self.gain = 1.;
            }
            for x in pair {
                *x *= self.gain;
            }
        }
    }
}
#[cfg(test)]
mod guard_tests {
    use super::*;
    #[test]
    fn clean_audio_is_untouched_and_stereo_spikes_keep_balance() {
        let mut guard = PeakGuard::default();
        let mut b = [0.03; crate::SAMPLES];
        guard.apply(&mut b);
        assert_eq!(b, [0.03; crate::SAMPLES]);
        for at in [0, 224, 479] {
            let mut b = [0.; crate::SAMPLES];
            b[2 * at] = 2.5;
            b[2 * at + 1] = -1.25;
            guard.apply(&mut b);
            assert!(b[2 * at] > 0. && b[2 * at] <= 0.89126);
            assert_eq!(b[2 * at + 1], -0.5 * b[2 * at]);
        }
        for _ in 0..130 {
            guard.apply(&mut [0.; crate::SAMPLES]);
        }
        let mut b = [0.02; crate::SAMPLES];
        guard.apply(&mut b);
        assert_eq!(b, [0.02; crate::SAMPLES]);
    }
}
