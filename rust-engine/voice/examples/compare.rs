//! Optional local numerical check. Four equal mono f32le inputs, 48 kHz.
//! Only prints aggregate diagnostics. Never dumps recorded or processed speech.
use anyhow::{ensure, Result};
use flow_voice::{Assets, Block, EchoCanceller, Fx, Processor, FRAMES};
use std::{env, fs, path::PathBuf, sync::Arc, time::Instant};

fn power(signal: &[f32]) -> f64 {
    signal.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / signal.len() as f64
}
fn db(r: f64) -> f64 {
    10. * r.max(1e-15).log10()
}
fn sisdr(clean: &[f32], mix: &[f32]) -> f64 {
    let cross = clean
        .iter()
        .zip(mix)
        .map(|(a, b)| *a as f64 * *b as f64)
        .sum::<f64>()
        / clean.len() as f64;
    let p = cross * cross / power(clean).max(1e-15);
    db(p / (power(mix) - p).max(1e-15))
}
fn block(s: &[f32], index: usize) -> Block {
    std::array::from_fn(|i| s[index + i / 2])
}
fn main() -> Result<()> {
    let assets = Arc::new(Assets::new(PathBuf::from(
        env::var_os("FLOW_TEST_PACKAGE").expect("point to local files"),
    )));
    let path = PathBuf::from(env::args_os().nth(1).expect("provide test data directory"));
    let read = |name: &str| -> Result<Vec<f32>> {
        let file = path.join(format!("{name}.pcm"));
        ensure!(file.metadata()?.len() < 48000 * 4 * 90, "input length");
        let data = fs::read(file)?;
        Ok(data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect())
    };
    let (mic, far, near, noise) = (read("mic")?, read("far")?, read("near")?, read("noise")?);
    let n = mic.len();
    ensure!(
        n >= 48000 * 7 && [far.len(), near.len(), noise.len()] == [n; 3] && n % FRAMES == 0,
        "invalid sample duration"
    );
    let start = 4 * 48000;
    let end = n - 48000;
    let mut aec = EchoCanceller::new(&assets)?;
    let mut residual = Vec::with_capacity(n);
    let mut shifts = vec![];
    let mut us = vec![];
    for k in (0..n).step_by(FRAMES) {
        let mut b = block(&mic, k);
        let r = block(&far, k);
        let t = Instant::now();
        aec.process(&mut b, &r)?;
        us.push(t.elapsed().as_micros());
        residual.extend(b.iter().step_by(2).copied());
        if k % 48000 == 0 {
            shifts.push((aec.delay_ms(), aec.shift_ms()));
        }
    }
    us.sort_unstable();
    let input = power(&mic[start..end]);
    println!(
        "aec gain={:.2}dB in={:.2}dBFS out={:.2}dBFS p99={}us lag/shift={:?}",
        db(input / power(&residual[start..end])),
        db(input),
        db(power(&residual[start..end])),
        us[us.len() * 99 / 100],
        shifts
    );
    // Keep the acoustic signal and the injected near-end aligned in both tests.
    // Measure near-speech retention relative to AEC output with playback muted.
    let mut pairs: [Vec<f32>; 2] = [Vec::with_capacity(n), Vec::with_capacity(n)];
    for (i, track) in pairs.iter_mut().enumerate() {
        let mut aec = EchoCanceller::new(&assets)?;
        for k in (0..n).step_by(FRAMES) {
            let mut b = if k < start - 48000 {
                [0.; 960]
            } else {
                block(&near, k)
            };
            let mut render = [0.; 960];
            if i == 1 {
                for (s, v) in b.iter_mut().zip(block(&mic, k)) {
                    *s += v;
                }
                render = block(&far, k);
            }
            aec.process(&mut b, &render)?;
            track.extend(b.iter().step_by(2).copied());
        }
    }
    for strength in [50, 75, 100] {
        let fx = Fx {
            mic: true,
            on: true,
            ai: true,
            strength,
            ..Default::default()
        };
        let mut results = [Vec::with_capacity(n), Vec::with_capacity(n)];
        for (source, out) in pairs.iter().zip(&mut results) {
            let mut proc = Processor::new(assets.clone(), true);
            for k in (0..n).step_by(FRAMES) {
                let mut b = block(source, k);
                proc.process(&fx, &mut b)?;
                out.extend(b.iter().step_by(2).copied());
            }
        }
        let range = start + 960..end + 960;
        let a = &results[0][range.clone()];
        let b = &results[1][range];
        let voiced = a.chunks_exact(960).filter(|s| power(s) > 1e-5).count();
        let lost = a
            .chunks_exact(960)
            .zip(b.chunks_exact(960))
            .filter(|(x, y)| power(x) > 1e-5 && power(y) < power(x) * 0.01)
            .count();
        println!("synthetic double-talk strength={strength} speech-only={:.2}dBFS mixed={:.2}dBFS active20ms={voiced} lost20ms={lost} similarity={:.2}dB",db(power(a)),db(power(b)),sisdr(a,b));
    }
    let clean = &near[start..end];
    let noisy: Vec<_> = near.iter().zip(&noise).map(|(&x, &y)| x + y).collect();
    let baseline = sisdr(clean, &noisy[start..end]);
    println!("synthetic mix input SI-SDR {baseline:.2}dB");
    for quality in [false, true] {
        for (title, source) in [("speech", &noisy), ("noise", &noise), ("echo", &residual)] {
            let fx = Fx {
                mic: true,
                on: true,
                ai: true,
                quality,
                strength: 100,
                ..Default::default()
            };
            assets.prewarm(&fx)?;
            let mut proc = Processor::new(assets.clone(), true);
            proc.prepare(&fx)?;
            let mut out = Vec::with_capacity(n);
            let mut model = 0.;
            let mut elapsed = Vec::with_capacity(n / FRAMES);
            for k in (0..n).step_by(FRAMES) {
                let mut b = block(source, k);
                let t = Instant::now();
                let result = proc.process(&fx, &mut b)?;
                elapsed.push(t.elapsed().as_micros());
                model = result.delay;
                out.extend(b.iter().step_by(2).copied());
            }
            elapsed.sort_unstable();
            let avg = elapsed.iter().sum::<u128>() as f64 / elapsed.len() as f64;
            print!(
                "{} {title} delay={model}ms avg={avg:.0}us p95={}us p99={}us max={}us",
                if quality { "std" } else { "rnnoise-little" },
                elapsed[elapsed.len() * 95 / 100],
                elapsed[elapsed.len() * 99 / 100],
                elapsed.last().unwrap()
            );
            let d = model as usize * 48;
            for strength in [25, 50, 75, 85, 95, 100] {
                let a = strength as f32 / 100.;
                let mix: Vec<_> = (start..end)
                    .map(|i| out[i + d] * a + source[i] * (1. - a))
                    .collect();
                let value = match title {
                    "speech" => sisdr(clean, &mix),
                    "noise" => db(power(&noise[start..end]) / power(&mix)),
                    _ => db(input / power(&mix)),
                };
                print!(" {strength}%={value:.2}");
            }
            println!();
        }
    }
    Ok(())
}
