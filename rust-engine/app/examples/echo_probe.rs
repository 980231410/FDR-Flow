//! Opt-in acoustic check. Requires uniquely matching physical endpoints and a local
//! test signal. Reports numbers only. Does not touch system volume or audio policy.
use anyhow::{ensure, Context, Result};
use flow_app::echo::{EchoStats, EndpointEcho};
use flow_voice::{Assets, Block, Fx, Processor};
use flow_win::{
    audio::Audio,
    stream::{Capture, CaptureEffect, Renderer},
};
use std::{
    env, fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        Arc,
    },
    time::Instant,
};

#[derive(Default)]
struct Power {
    before: AtomicU64,
    after: AtomicU64,
    n: AtomicU64,
}
struct Meter(EndpointEcho, Arc<Power>);
fn energy(b: &[f32]) -> f64 {
    b.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / b.len() as f64
}
impl CaptureEffect for Meter {
    fn process(&mut self, b: &mut Block, time: u64, gap: bool) -> Result<()> {
        let before = energy(b);
        self.0.apply(b, time, gap)?;
        let k = self.1.n.fetch_add(1, Relaxed);
        if k >= 280 {
            self.1.before.fetch_add((before * 1e14) as u64, Relaxed);
            self.1.after.fetch_add((energy(b) * 1e14) as u64, Relaxed);
        }
        Ok(())
    }
}
fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    ensure!(
        args.len() == 4 && args[0] == "--live" && args[1].len() > 3 && args[2].len() > 3,
        "use --live <mic name substring> <speaker name substring> <48 kHz mono f32le>"
    );
    let backend = Audio::new(false)?;
    let items = backend.scan(false)?;
    let find = |input: bool, pattern: &str| -> Result<String> {
        let d: Vec<_> = items
            .iter()
            .filter(|d| {
                d.input == input
                    && !d.virtual_device()
                    && format!("{} {}", d.name, d.model).contains(pattern)
            })
            .collect();
        ensure!(
            d.len() == 1,
            "expected one active matching endpoint, got {}",
            d.len()
        );
        Ok(d[0].id.clone())
    };
    let mic = find(true, &args[1])?;
    let speaker = find(false, &args[2])?;
    let test = fs::read(&args[3])?;
    ensure!(
        test.len() >= 48000 * 4 && test.len() <= 48000 * 4 * 60,
        "test duration"
    );
    let pcm: Vec<_> = test
        .as_chunks::<4>()
        .0
        .iter()
        .map(|v| f32::from_le_bytes(*v))
        .collect();
    ensure!(
        pcm.iter().all(|v| v.is_finite() && v.abs() <= 0.065),
        "unsafe test amplitude"
    );
    let assets = Arc::new(Assets::new(PathBuf::from(
        env::var_os("FLOW_TEST_PACKAGE").context("set FLOW_TEST_PACKAGE")?,
    )));
    let mut fx = Fx {
        on: true,
        ai: true,
        echo: true,
        mic: true,
        strength: 75,
        ..Default::default()
    };
    for quality in [true, false] {
        fx.quality = quality;
        assets.prewarm(&fx)?
    }
    let mut proc = Processor::new(assets.clone(), false);
    proc.prepare(&fx)?;
    let player = Renderer::open(&speaker, 60)?;
    player.fill(|_| false)?;
    let stats = EchoStats::default();
    let watch = stats.clone();
    let energy_stat = Arc::new(Power::default());
    let levels = energy_stat.clone();
    // Starting a Bluetooth render endpoint may block for hundreds of ms. Prime it
    // before capture so the probe cannot overflow a live microphone queue at startup.
    player.client.start()?;
    let mut cap = Capture::open_processed(mic, 10, true, move || {
        let echo = EndpointEcho::open(&speaker, &assets, stats)?;
        Ok(Some(Box::new(Meter(echo, levels))))
    })?;
    let t = Instant::now();
    let mut phase = 0usize;
    let mut calls = [0usize; 2];
    let mut timing = [Vec::new(), Vec::new()];
    let mut faults = 0;
    let mut power = [0.; 2];
    let mut last = 0;
    while t.elapsed().as_millis() < 13500 {
        ensure!(
            !cap.worker.observer().stopped(),
            "capture exited {:?}",
            cap.worker.observer().error()
        );
        if player.client.wait(4)? {
            player.fill(|s| {
                for pair in s.chunks_exact_mut(2) {
                    pair.fill(pcm[phase % pcm.len()]);
                    phase += 1;
                }
                true
            })?;
        }
        while cap.reader.queued() >= 1920 {
            let mut b = [0.; 960];
            let tr = cap.reader.pull(&mut b, 10, flow_win::now());
            if tr.received == 0 {
                break;
            }
            fx.quality = t.elapsed().as_millis() >= 6700;
            let tick = Instant::now();
            let result = proc.process(&fx, &mut b)?;
            let step = tick.elapsed().as_micros();
            if result.quality == fx.quality && t.elapsed().as_secs() >= 3 {
                let i = fx.quality as usize;
                timing[i].push(step);
                power[i] += energy(&b);
                calls[i] += 1;
            }
            if step >= 10000 {
                faults += 1
            }
        }
        if t.elapsed().as_secs() != last {
            last = t.elapsed().as_secs();
            println!(
                "second={last} mic={} ref={} gap={} lag={} shift={} received={} pkt={} qpc_skew_ms={:.1}",
                watch.frames.load(Relaxed),
                watch.reference_frames.load(Relaxed),
                watch.gaps.load(Relaxed),
                watch.lag_ms.load(Relaxed),
                watch.shift_ms.load(Relaxed), watch.received.load(Relaxed),watch.packet_frames.load(Relaxed),watch.skew_hns.load(Relaxed) as f64 / 10_000.
            );
        }
    }
    let cs = cap.worker.observer().stats();
    ensure!(cap.worker.close(), "capture shutdown");
    let n = energy_stat.n.load(Relaxed).saturating_sub(280) as f64;
    let a = energy_stat.before.load(Relaxed) as f64 / (n * 1e14);
    let b = energy_stat.after.load(Relaxed) as f64 / (n * 1e14);
    println!("acoustic level pre={:.2}dBFS post={:.2}dBFS attenuation={:.2}dB gaps={} dropped={} discont={} ai_over10ms={faults}",
        10.*a.log10(),10.*b.log10(),10.*(a/b).log10(),watch.gaps.load(Relaxed),cs.dropped,cs.discontinuities);
    for i in 0..2 {
        let v = &mut timing[i];
        v.sort_unstable();
        ensure!(v.len() > 200, "insufficient samples");
        println!(
            "quality={} blocks={} post level={:.2}dBFS avg={}us p95={}us p99={}us",
            i == 1,
            calls[i],
            10. * (power[i] / calls[i] as f64).log10(),
            v.iter().sum::<u128>() / v.len() as u128,
            v[v.len() * 95 / 100],
            v[v.len() * 99 / 100]
        );
    }
    ensure!(
        a > 1e-9 && b < a && watch.reference_frames.load(Relaxed) > 1000,
        "acoustic signal or reference missing"
    );
    Ok(())
}
