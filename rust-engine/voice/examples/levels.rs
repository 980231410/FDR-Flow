//! Offline 48 kHz mono float input. Reports only aggregate levels, no microphone access.
use flow_voice::{Assets, Block, Fx, Processor, FRAMES};
use std::{env, fs, path::PathBuf, sync::Arc};
fn rms(s: &[f32]) -> f32 {
    (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt()
}
fn peak(s: &[f32]) -> f32 {
    s.iter().map(|x| x.abs()).fold(0., f32::max)
}
fn db(x: f32) -> f32 {
    20. * x.max(1e-8).log10()
}
fn main() -> anyhow::Result<()> {
    let root = PathBuf::from(env::var_os("FLOW_TEST_PACKAGE").unwrap());
    let a = Arc::new(Assets::new(root));
    let raw: Vec<f32> = fs::read(env::args_os().nth(1).unwrap())?
        .chunks_exact(4)
        .map(|s| f32::from_le_bytes(s.try_into().unwrap()))
        .collect();
    anyhow::ensure!(raw.len() >= 48000 && peak(&raw) > 0.);
    for quality in [false, true] {
        for (level, gate, auto) in [
            (0.99, false, false),
            (0.99, true, true),
            (0.10, false, false),
            (0.008, false, false),
            (0.008, true, false),
        ] {
            let mut p = Processor::new(a.clone(), true);
            let f = Fx {
                on: true,
                mic: true,
                ai: true,
                quality,
                gate,
                auto,
                strength: 100,
                threshold: -36,
                ..Fx::default()
            };
            let scale = level / peak(&raw);
            let mut guard = flow_voice::PeakGuard::default();
            let mut wet = vec![];
            let mut dry = vec![];
            for frame in raw.chunks_exact(FRAMES).take(800) {
                let mut b: Block = std::array::from_fn(|i| frame[i / 2] * scale);
                dry.extend(b.iter().step_by(2).copied());
                p.process(&f, &mut b)?;
                guard.apply(&mut b);
                wet.extend(b.iter().step_by(2).copied());
            }
            let lag = if quality { 1440 } else { 960 };
            let mut boosted = 0;
            let mut max = 0.0f32;
            for (s, o) in dry.chunks_exact(480).zip(wet[lag..].chunks_exact(480)) {
                if rms(s) > level * 0.05 {
                    let gain = db(rms(o) / rms(s));
                    if gain > 1. {
                        boosted += 1;
                    }
                    max = max.max(gain);
                }
            }
            println!("quality={quality} gate={gate} auto={auto} inputPeak={level:.3} outputPeak={:.4} rmsGain={:.2}dB boostedFrames={boosted} maxGain={max:.2}dB overFullScale={}",peak(&wet),db(rms(&wet)/rms(&dry)),wet.iter().filter(|s|s.abs()>1.).count());
        }
    }
    Ok(())
}
