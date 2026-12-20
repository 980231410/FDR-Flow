//! Echo reference alignment is independent of the downstream denoiser and monitor queue.
//! All delay estimates refer to the two streams at the capture boundary, in 48 kHz frames.
use crate::{native::Apm, Assets, Block, FRAMES, SAMPLES};
use anyhow::{ensure, Result};
use realfft::{num_complex::Complex32 as C, ComplexToReal, RealFftPlanner, RealToComplex};
use std::sync::Arc;

const DEC: usize = 8;
const N: usize = 4096;
const BINS: usize = N / 2 + 1;
const SEARCH: usize = 400 * 48 / DEC;
const WINDOW: usize = 200 * 48 / DEC;
const PERIOD: usize = 20;
const HISTORY: usize = 48; // ten-millisecond stereo blocks

struct Alignment {
    fft: Arc<dyn RealToComplex<f32>>,
    inv: Arc<dyn ComplexToReal<f32>>,
    scratch: Vec<C>,
    time: Vec<f32>,
    x: Vec<C>,
    y: Vec<C>,
    far: Vec<f32>,
    mic: Vec<f32>,
    since: usize,
    last: Option<usize>,
    target: Option<usize>,
    previous: [f32; 2],
    index: usize,
}

impl Alignment {
    fn new() -> Self {
        let mut fft = RealFftPlanner::new();
        let f = fft.plan_fft_forward(N);
        let inv = fft.plan_fft_inverse(N);
        Self {
            scratch: vec![C::default(); f.get_scratch_len().max(inv.get_scratch_len())],
            fft: f,
            inv,
            time: vec![0.; N],
            x: vec![C::default(); BINS],
            y: vec![C::default(); BINS],
            far: vec![0.; N],
            mic: vec![0.; N],
            since: 0,
            last: None,
            target: None,
            previous: [0.; 2],
            index: 0,
        }
    }
    fn reset(&mut self) {
        self.mic.fill(0.);
        self.far.fill(0.);
        self.since = 0;
        self.last = None;
        self.target = None;
        self.previous = [0.; 2];
        self.index = 0;
    }
    fn track(&mut self, render: &Block, near: &Block) {
        // Pre-emphasis and decimation suppress HVAC rumble. These samples are used only
        // for timing. The full-band unmodified render stream feeds the WebRTC reverse API.
        for (f, m) in render.chunks_exact(2 * DEC).zip(near.chunks_exact(2 * DEC)) {
            let a = f.iter().sum::<f32>() / (2 * DEC) as f32;
            let b = m.iter().sum::<f32>() / (2 * DEC) as f32;
            self.far[self.index] = a - self.previous[0];
            self.mic[self.index] = b - self.previous[1];
            self.previous = [a, b];
            self.index = (self.index + 1) % N;
        }
        self.since += 1;
        if self.since < PERIOD {
            return;
        }
        self.since = 0;
        let observed = self.estimate();
        if let (Some(lag), Some(last)) = (observed, self.last) {
            // Two independent observations. Hold the current delay through speech,
            // silence and unrelated playback rather than chasing random peaks.
            if lag.abs_diff(last) <= 6
                && self.target.is_none_or(|current| current.abs_diff(lag) > 28)
            {
                self.target = Some((lag + last) / 2);
            }
        }
        self.last = observed;
    }
    fn estimate(&mut self) -> Option<usize> {
        let start = (self.index + N - WINDOW - SEARCH) % N;
        let mut nf = 0.;
        let mut nm = 0.;
        self.time.fill(0.);
        for i in 0..WINDOW + SEARCH {
            let v = self.far[(start + i) % N];
            self.time[i] = v;
            nf += v * v;
        }
        if nf < 1e-5 {
            return None;
        }
        self.fft
            .process_with_scratch(&mut self.time, &mut self.x, &mut self.scratch)
            .ok()?;
        self.time.fill(0.);
        for i in 0..WINDOW {
            let v = self.mic[(start + SEARCH + i) % N];
            self.time[i] = v;
            nm += v * v;
        }
        if nm < 1e-7 {
            return None;
        }
        self.fft
            .process_with_scratch(&mut self.time, &mut self.y, &mut self.scratch)
            .ok()?;
        for (x, y) in self.x.iter_mut().zip(&self.y) {
            *x *= y.conj()
        }
        self.inv
            .process_with_scratch(&mut self.x, &mut self.time, &mut self.scratch)
            .ok()?;
        let far = |i: usize| self.far[(start + i) % N].powi(2);
        let mut energy: f32 = (0..WINDOW).map(far).sum();
        let mut best = (0., 0);
        for i in 0..=SEARCH {
            if i > 0 {
                energy += far(i + WINDOW - 1) - far(i - 1)
            }
            if energy < 1e-5 {
                continue;
            }
            let score = self.time[i].abs() / (N as f32 * (energy * nm).sqrt());
            if score > best.0 {
                best = (score, i)
            }
        }
        if best.0 < 0.16 {
            return None;
        }
        // Reject periodic signals with multiple equally plausible paths.
        let possible = self.time[..=SEARCH]
            .iter()
            .enumerate()
            .filter(|(i, _)| i.abs_diff(best.1) > 18)
            .map(|(_, v)| v.abs())
            .fold(0f32, f32::max);
        if possible > self.time[best.1].abs() * 0.9 {
            return None;
        }
        Some(((SEARCH - best.1) * DEC + 24) / 48)
    }
}
/// One persistent AEC3 instance per physical microphone. Never run inference here.
pub struct EchoCanceller {
    apm: Apm,
    tracker: Alignment,
    frames: Vec<Block>,
    cursor: usize,
    shift: usize,
}
impl EchoCanceller {
    pub fn new(assets: &Assets) -> Result<Self> {
        Ok(Self {
            apm: Apm::new(assets)?,
            tracker: Alignment::new(),
            frames: vec![[0.; SAMPLES]; HISTORY],
            cursor: 0,
            shift: 0,
        })
    }
    pub fn delay_ms(&self) -> Option<usize> {
        self.tracker.target
    }
    pub fn shift_ms(&self) -> usize {
        self.shift * 10
    }
    pub fn reset_reference(&mut self) {
        self.frames.fill([0.; SAMPLES]);
        self.tracker.reset();
        self.cursor = 0;
        self.shift = 0;
    }
    pub fn process(&mut self, mic: &mut Block, render: &Block) -> Result<()> {
        self.tracker.track(render, mic);
        // Large Bluetooth delays can exceed the reliable search range of AEC3.
        // Delay the reference only. Keep a margin for the adaptive filter and
        // never park the microphone in a buffer waiting for future audio.
        if let Some(ms) = self.tracker.target {
            self.shift = if ms > 105 {
                ((ms - 60) / 10).min(HISTORY - 1)
            } else {
                0
            };
        }
        self.frames[self.cursor].copy_from_slice(render);
        let far = &self.frames[(self.cursor + HISTORY - self.shift) % HISTORY];
        self.cursor = (self.cursor + 1) % HISTORY;
        let mut planes: [[f32; FRAMES]; 2] =
            std::array::from_fn(|c| std::array::from_fn(|i| mic[2 * i + c]));
        self.apm.run(
            &mut planes,
            far,
            self.tracker
                .target
                .map_or(-1, |ms| ms.saturating_sub(self.shift * 10) as i32),
        )?;
        for (i, x) in mic.chunks_exact_mut(2).enumerate() {
            x[0] = planes[0][i];
            x[1] = planes[1][i]
        }
        ensure!(mic.iter().all(|x| x.is_finite()), "回声消除输出异常");
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn discovers_acoustic_path_and_ignores_unrelated_streams() {
        let mut seed = 42u32;
        let mut random = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed as i32 as f32) / 2147483648.
        };
        let mut align = Alignment::new();
        for delay in [0, 7, 73, 187, 321, 395] {
            align.reset();
            let mut data = vec![0.; 48000 * 2];
            for v in &mut data {
                *v = random()
            }
            for i in 0..150 {
                let far = std::array::from_fn(|k| data[i * 480 + k / 2]);
                let mic = std::array::from_fn(|k| {
                    (i * 480 + k / 2)
                        .checked_sub(delay * 48)
                        .map_or(0., |j| 0.1 * data[j])
                        + random() * 0.015
                });
                align.track(&far, &mic);
            }
            assert_eq!(align.target, Some(delay));
        }
        align.reset();
        for _ in 0..100 {
            align.track(
                &std::array::from_fn(|_| random()),
                &std::array::from_fn(|_| random()),
            );
        }
        assert!(align.target.is_none());
    }
}
