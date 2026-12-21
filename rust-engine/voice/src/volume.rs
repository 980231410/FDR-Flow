//! Playback-only adapters for RustAudio/rodio v0.22.2 (a352fb53846b47523d828b276b6d625f251aabb2).
//! Rodio's agc.rs, amplify.rs, limit.rs and linear_ramp.rs run unmodified. No audio
//! device, queue, file decoder, resampler or second clock is created by these adapters.
use crate::{ms, Block, EffectTimes, Fx, RATE};
use rodio::{
    math::db_to_linear,
    source::{Amplify, AutomaticGainControl, AutomaticGainControlSettings, Limit, LimitSettings},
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

fn limiter() -> Limit<Amplify<Level>> {
    // Rodio default soft knee, -1 dBFS threshold and 100 ms recovery. Instant
    // attack handles the first loud sample without delaying any program audio.
    Level(0.)
        .amplify_decibel(0.)
        .limit(LimitSettings::default().with_attack(Duration::ZERO))
}
pub struct PlaybackVolume {
    pub smart: Option<SmartVolume>,
    boost: Limit<Amplify<Level>>,
    db: u8,
    last_smart_gain: f64,
    silent: bool,
}
impl Default for PlaybackVolume {
    fn default() -> Self {
        Self {
            smart: None,
            boost: limiter(),
            db: 0,
            last_smart_gain: 1.,
            silent: true,
        }
    }
}
impl PlaybackVolume {
    pub fn reset(&mut self) {
        self.db = 0;
        self.last_smart_gain = 1.;
        self.silent = true;
    }
    pub fn process(&mut self, block: &mut Block, fx: &Fx, times: &mut EffectTimes) {
        if !fx.on || fx.mic {
            self.reset();
            return;
        }
        let smart = fx.smart_strength > 0 && self.smart.is_some();
        if fx.boost_db == 0 && self.db == 0 && !smart && self.last_smart_gain == 1. {
            return;
        }
        // Do not let long digital silence wind up an automatic gain controller.
        if block.iter().all(|s| *s == 0.) {
            self.silent = true;
            // No stale ramp from a setting disabled while this track was paused.
            if fx.boost_db == 0 {
                self.db = 0;
            }
            if !smart {
                self.last_smart_gain = 1.;
            }
            return;
        }
        if let Some(state) = self.smart.as_mut().filter(|_| smart) {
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
        if fx.boost_db != 0 || self.db != 0 {
            let start = Instant::now();
            if self.db == 0 || self.silent {
                self.boost = limiter();
            }
            let changed = fx.boost_db != self.db;
            let target = f64::from(fx.boost_db);
            let mut ramp = Level(1.).linear_gain_ramp(
                FADE,
                db_to_linear(f64::from(self.db)),
                db_to_linear(target),
                true,
            );
            if !changed {
                self.boost.inner_mut().set_log_factor(target);
            }
            for frame in block.as_chunks_mut::<2>().0 {
                let peak = frame_peak(frame);
                let amp = self.boost.inner_mut();
                if changed {
                    amp.set_factor(ramp.next().unwrap());
                }
                amp.inner_mut().0 = peak;
                let limited = self.boost.next().unwrap();
                if peak > 0. {
                    apply(frame, limited / peak);
                }
            }
            self.db = fx.boost_db;
            times.volume_boost = ms(start);
        }
        self.silent = false;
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
