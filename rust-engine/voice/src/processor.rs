//! Private recurrent history per microphone and channel. Expensive bank switches
//! are loaded off the input worker and aligned to the slower algorithm before fading.
use crate::{
    deep::Deep,
    ms,
    native::{Assets, Rn},
    Block, EffectTimes, Fx, Simple, FRAMES,
};
use anyhow::{ensure, Context, Result};
use crossbeam_channel::{bounded, Receiver, TryRecvError};
use std::{sync::Arc, thread, time::Instant};
type Plane = [[f32; FRAMES]; 2];

#[derive(Default)]
struct HighPass {
    z: [[f64; 2]; 2],
}
impl HighPass {
    // 2-pole Butterworth at 80 Hz/48 kHz. Double precision avoids DC drift.
    fn apply(&mut self, block: &mut Plane) {
        let k = (std::f64::consts::PI * 80. / 48000.).tan();
        let q = std::f64::consts::SQRT_2 * k;
        let b = 1. / (1. + q + k * k);
        let a1 = 2. * (k * k - 1.) * b;
        let a2 = (1. - q + k * k) * b;
        for (x, z) in block.iter_mut().zip(&mut self.z) {
            for v in x {
                let input = *v as f64 * b;
                let y = input + z[0];
                z[0] = z[1] - 2. * input - a1 * y;
                z[1] = input - a2 * y;
                *v = y as f32;
            }
        }
    }
}
fn delay(quality: bool) -> usize {
    FRAMES * if quality { 3 } else { 2 }
}
enum Filter {
    Little(Box<Rn>),
    Standard(Box<Deep>),
}
impl Filter {
    fn new(assets: &Assets, quality: bool) -> Result<Self> {
        if quality {
            Ok(Self::Standard(Box::new(Deep::new(assets)?)))
        } else {
            Ok(Self::Little(Box::new(Rn::new(assets)?)))
        }
    }
    fn process(&mut self, samples: &mut [f32; FRAMES], strength: f32) -> Result<()> {
        match self {
            Self::Little(f) => {
                f.process(samples, strength);
                Ok(())
            }
            Self::Standard(f) => f.process(samples, strength),
        }
    }
    fn runs(&self) -> u64 {
        match self {
            Self::Little(f) => f.runs(),
            Self::Standard(f) => f.runs(),
        }
    }
}
struct Bank {
    quality: bool,
    filters: Vec<Filter>,
    linked: bool,
    samples: Box<Plane>,
    history: Box<[[f32; 4096]; 2]>,
    cursor: usize,
}
impl Bank {
    fn open(assets: &Assets, quality: bool, mono: bool) -> Result<Self> {
        let filters = (0..if mono { 1 } else { 2 })
            .map(|_| Filter::new(assets, quality))
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            quality,
            filters,
            // The RNNoise state is opaque. Keep both channels warm for stereo capture.
            linked: mono || quality,
            samples: Box::new([[0.; FRAMES]; 2]),
            history: Box::new([[0.; 4096]; 2]),
            cursor: 0,
        })
    }
    fn push(&mut self, signal: &Plane, strength: f32) -> Result<()> {
        if self.linked && self.filters.len() == 2 && signal[0] != signal[1] {
            let (left, right) = self.filters.split_at_mut(1);
            if let (Filter::Standard(next), Filter::Standard(prior)) = (&mut right[0], &left[0]) {
                next.follow(prior);
            }
            let (left, right) = self.history.split_at_mut(1);
            right[0].copy_from_slice(&left[0]);
            self.linked = false;
        }
        let count = if self.linked { 1 } else { 2 };
        for (ch, f) in self.filters.iter_mut().take(count).enumerate() {
            self.samples[ch].copy_from_slice(&signal[ch]);
            f.process(&mut self.samples[ch], strength)?;
            for (k, x) in self.samples[ch].iter().enumerate() {
                self.history[ch][(self.cursor + k) & 4095] = *x;
            }
        }
        self.cursor = (self.cursor + FRAMES) & 4095;
        Ok(())
    }
    fn copy(&self, dst: &mut Plane) {
        dst[0].copy_from_slice(&self.samples[0]);
        dst[1].copy_from_slice(&self.samples[usize::from(!self.linked)])
    }
    fn delay(&self) -> usize {
        delay(self.quality)
    }
    fn at(&self, ch: usize, i: usize, extra: f32) -> f32 {
        let p = (self.cursor + 4096 - FRAMES + i - extra as usize) & 4095;
        let h = &self.history[if self.linked { 0 } else { ch }];
        h[p] + (h[(p + 4095) & 4095] - h[p]) * (extra - extra.trunc())
    }
    fn runs(&self) -> u64 {
        self.filters.iter().map(Filter::runs).sum()
    }
}
struct Switch {
    active: Bank,
    incoming: Option<Bank>,
    loading: Option<(u64, Receiver<Result<Bank>>)>,
    mono: bool,
    requested: bool,
    generation: u64,
    failed: bool,
    phase: usize,
    delay: f64,
    error: Option<Arc<str>>,
}
impl Switch {
    fn new(assets: &Assets, quality: bool, mono: bool) -> Result<Self> {
        let active = Bank::open(assets, quality, mono)?;
        Ok(Self {
            delay: active.delay() as f64 / 48.,
            active,
            incoming: None,
            loading: None,
            mono,
            requested: quality,
            generation: 0,
            failed: false,
            phase: 0,
            error: None,
        })
    }
    fn fail(&mut self, error: anyhow::Error) {
        self.error = Some(
            format!(
                "降噪切档失败，保留{}档，重新选档可重试 · {error:#}",
                if self.active.quality {
                    "质量"
                } else {
                    "性能"
                }
            )
            .into(),
        );
        self.incoming = None;
        self.failed = true;
    }
    fn pending(&self, quality: bool) -> bool {
        self.requested != quality || self.incoming.is_some() || self.loading.is_some()
    }
    fn process(
        &mut self,
        a: &Arc<Assets>,
        signal: &mut Plane,
        quality: bool,
        strength: f32,
    ) -> Result<()> {
        if quality != self.requested {
            self.requested = quality;
            self.failed = false;
            self.generation = self.generation.wrapping_add(1);
            self.error = None;
            self.incoming = None;
        }
        if let Some((generation, channel)) = &self.loading {
            let latest = *generation == self.generation;
            let value = match channel.try_recv() {
                Ok(v) => Some(v),
                Err(TryRecvError::Disconnected) => Some(Err(anyhow::anyhow!("模型工作线程异常"))),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(v) = value {
                self.loading = None;
                if latest {
                    match v {
                        Ok(next) => {
                            self.incoming = Some(next);
                            self.phase = 0
                        }
                        Err(err) => self.fail(err),
                    }
                }
            }
        }
        if self.active.quality != quality
            && !self.failed
            && self.incoming.is_none()
            && self.loading.is_none()
        {
            let mono = self.mono;
            let a = a.clone();
            let (tx, rx) = bounded(1);
            match thread::Builder::new()
                .name("Flow model warmup".into())
                .spawn(move || {
                    let _ = tx.try_send(Bank::open(&a, quality, mono));
                }) {
                Ok(_) => self.loading = Some((self.generation, rx)),
                Err(e) => self.fail(e.into()),
            }
        }
        self.active.push(signal, strength)?;
        self.delay = self.active.delay() as f64 / 48.;
        if let Some(incoming) = self.incoming.as_mut() {
            if let Err(e) = incoming.push(signal, strength) {
                self.fail(e)
            }
        }
        let Some(next) = &self.incoming else {
            self.active.copy(signal);
            return Ok(());
        };
        self.phase += 1;
        if self.phase <= 6 {
            self.active.copy(signal);
            return Ok(());
        }
        let a = self.active.delay();
        let b = next.delay();
        let common = a.max(b);
        const RAMP: usize = 24 * FRAMES;
        const FADE: usize = 4 * FRAMES;
        let lead = if a < b { RAMP } else { 0 };
        let tail = if b < a { RAMP } else { 0 };
        let start = (self.phase - 7) * FRAMES;
        for i in 0..FRAMES {
            let n = start + i + 1;
            let old = (common - a) as f32 * (n as f32 / RAMP as f32).min(1.);
            let new = (common - b) as f32
                * (1. - (n as f32 - (lead + FADE) as f32) / RAMP as f32).clamp(0., 1.);
            let f = ((n as f32 - lead as f32) / FADE as f32).clamp(0., 1.);
            let f = f * f * (3. - 2. * f);
            for (c, block) in signal.iter_mut().enumerate() {
                block[i] = self.active.at(c, i, old) * (1. - f) + next.at(c, i, new) * f;
            }
            if i == FRAMES - 1 {
                self.delay = ((a as f32 + old) * (1. - f) + (b as f32 + new) * f) as f64 / 48.
            }
        }
        if start + FRAMES >= lead + FADE + tail {
            self.active = self.incoming.take().unwrap()
        }
        Ok(())
    }
}
#[derive(Default, Debug, Clone, Copy)]
pub struct Processed {
    pub times: EffectTimes,
    pub delay: f64,
    pub threshold: i32,
    pub runs: u64,
    pub quality: bool,
}
/// Construct and use on one isolated worker. No model is touched by a dry path.
pub struct Processor {
    assets: Arc<Assets>,
    mono: bool,
    high_pass: HighPass,
    pre_gate: crate::Gate,
    bank: Option<Switch>,
    simple: Simple,
    idle: u16,
    last: Processed,
}
impl Processor {
    pub fn new(assets: Arc<Assets>, mono: bool) -> Self {
        Self {
            assets,
            mono,
            high_pass: HighPass::default(),
            pre_gate: crate::Gate::closed(),
            bank: None,
            simple: Default::default(),
            idle: 0,
            last: Default::default(),
        }
    }
    pub fn warning(&self) -> Option<Arc<str>> {
        self.bank.as_ref().and_then(|b| b.error.clone())
    }
    pub fn prepare(&mut self, p: &Fx) -> Result<()> {
        let high = p.worker();
        if !high || !p.gate {
            self.pre_gate = crate::Gate::closed();
        }
        if !high {
            self.high_pass = HighPass::default();
        }
        if high && p.strength > 0 {
            if self.bank.is_none() {
                self.bank = Some(
                    Switch::new(&self.assets, p.quality, self.mono).context("AI 降噪加载失败")?,
                )
            }
        } else {
            self.bank = None
        }
        Ok(())
    }
    pub fn process(&mut self, p: &Fx, audio: &mut Block) -> Result<Processed> {
        self.prepare(p)?;
        if audio.iter().all(|x| *x == 0.) {
            self.idle = self.idle.saturating_add(1)
        } else {
            self.idle = 0
        }
        if self.idle > 45 && self.bank.as_ref().is_none_or(|b| !b.pending(p.quality)) {
            if !p.eq {
                self.simple.reset()
            }
            return Ok(Processed {
                times: EffectTimes::default(),
                ..self.last
            });
        }
        let mut result = Processed {
            threshold: p.threshold,
            ..Default::default()
        };
        // AEC runs in capture. The first detector sees the original level,
        // before the denoiser or EQ can change the relative speech level.
        if p.worker() && p.gate {
            let t = Instant::now();
            self.pre_gate.process_input(audio, p);
            result.times.gate = ms(t);
        }
        let mut signal: Plane =
            std::array::from_fn(|ch| std::array::from_fn(|i| audio[2 * i + ch]));
        if p.worker() {
            let now = Instant::now();
            self.high_pass.apply(&mut signal);
            result.times.high_pass = ms(now);
        }
        if let Some(bank) = &mut self.bank {
            let now = Instant::now();
            bank.process(
                &self.assets,
                &mut signal,
                p.quality,
                p.strength as f32 / 100.,
            )?;
            result.times.denoise = ms(now);
            result.delay = bank.delay;
            result.runs = bank.active.runs();
            result.quality = bank.active.quality;
        }
        for (i, pair) in audio.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            pair[0] = signal[0][i];
            pair[1] = signal[1][i]
        }
        let (t, threshold) = self.simple.apply(audio, p);
        result.times.eq = t.eq;
        result.times.gate += t.gate;
        result.threshold = if p.worker() && p.gate {
            self.pre_gate.threshold
        } else {
            threshold
        };
        ensure!(
            audio.iter().all(|x| x.is_finite()),
            "音效输出出现非有限数值"
        );
        self.last = result;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::PathBuf, time::Duration};
    fn package() -> PathBuf {
        PathBuf::from(
            std::env::var_os("FLOW_TEST_PACKAGE").expect("provide verified local voice assets"),
        )
    }
    #[test]
    #[ignore = "uses fixed production DLLs"]
    fn dry_alignment_and_exact_runs_over_fifteen_seconds() {
        let a = Assets::new(package());
        for quality in [false, true] {
            let mut f = Filter::new(&a, quality).unwrap();
            let delay = delay(quality);
            let mut impulse = (0, 0f32);
            for t in 0..16 {
                let mut block = [0.; 480];
                if t == 0 {
                    block[0] = 0.9
                }
                f.process(&mut block, 1.).unwrap();
                for (i, x) in block.iter().enumerate() {
                    if x.abs() > impulse.1 {
                        impulse = (480 * t + i, x.abs())
                    }
                }
            }
            assert_eq!(impulse.0, delay);
            assert!(impulse.1 > 0.);
            for t in 0..1500 {
                let waveform = |i: usize| (i % 191) as f32 / 200.;
                let mut block = std::array::from_fn(|i| waveform(480 * t + i));
                f.process(&mut block, 0.).unwrap();
                for (i, &x) in block.iter().enumerate() {
                    if 480 * t + i >= delay {
                        assert_eq!(x, waveform(t * 480 + i - delay))
                    }
                }
            }
            assert_eq!(f.runs(), 1516);
        }
    }
    #[test]
    #[ignore = "uses synthetic data and a private copy of the voice assets"]
    fn unavailable_second_bank_preserves_first_and_can_retry() {
        let input = package();
        let root = std::env::temp_dir().join(format!(
            "FDR-voice-check-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        for d in ["Effects", "Runtime", "Models"] {
            fs::create_dir(root.join(d)).unwrap()
        }
        for f in [
            "Effects/rnnoise.dll",
            "Effects/webrtc-apm.dll",
            "Runtime/onnxruntime.dll",
            "Runtime/onnxruntime_providers_shared.dll",
        ] {
            fs::copy(input.join(f), root.join(f)).unwrap();
        }
        let mut cfg = Fx {
            on: true,
            mic: true,
            ai: true,
            strength: 10,
            ..Default::default()
        };
        let assets = Arc::new(Assets::new(root.clone()));
        let mut proc = Processor::new(assets.clone(), true);
        let tick = |p: &mut Processor, fx: &Fx| {
            // A DC test would be removed by the actual high-pass filter. Use exactly four 400 Hz periods.
            let mut v: Block = std::array::from_fn(|i| {
                0.20 * ((i / 2) as f32 * std::f32::consts::TAU / 120.).sin()
            });
            let r = p.process(fx, &mut v).unwrap();
            assert!(v.iter().all(|x| x.is_finite()));
            (r, (v.iter().map(|x| x * x).sum::<f32>() / 960.).sqrt())
        };
        for _ in 0..12 {
            tick(&mut proc, &cfg);
        }
        cfg.quality = true;
        for _ in 0..1000 {
            let (r, rms) = tick(&mut proc, &cfg);
            assert!(!r.quality && rms > 0.05);
            if proc.warning().is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        assert!(proc.warning().is_some());
        cfg.quality = false;
        tick(&mut proc, &cfg);
        assert!(proc.warning().is_none());
        let target = root.join("Models/DeepFilterNet3.onnx");
        fs::copy(input.join("Models/DeepFilterNet3.onnx"), target).unwrap();
        for i in 0..19 {
            cfg.quality = i % 2 == 0;
            tick(&mut proc, &cfg);
        }
        for quality in [true, false] {
            cfg.quality = quality;
            let mut finished = false;
            for _ in 0..1000 {
                let (r, rms) = tick(&mut proc, &cfg);
                assert!(rms > 0.05);
                if r.quality == quality
                    && proc.warning().is_none()
                    && proc.bank.as_ref().is_some_and(|b| !b.pending(quality))
                {
                    finished = true;
                    break;
                }
                thread::sleep(Duration::from_millis(1));
            }
            assert!(finished);
        }
        drop(proc);
        drop(assets);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    #[ignore = "uses pinned DLLs and private corrupt content"]
    fn malformed_native_code_and_missing_model_are_rejected() {
        let root = std::env::temp_dir().join(format!(
            "FDR-voice-invalid-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("Effects")).unwrap();
        let assets = Assets::new(root.clone());
        assert!(Filter::new(&assets, false).is_err());
        fs::write(root.join("Effects/rnnoise.dll"), b"MZ\0\0").unwrap();
        assert!(Filter::new(&assets, false).is_err());
        assert!(Filter::new(&assets, true).is_err());
        assert_eq!(assets.loaded(), [false; 3]);
        fs::remove_dir_all(root).unwrap();
    }
}
