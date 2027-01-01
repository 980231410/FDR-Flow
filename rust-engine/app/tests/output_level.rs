//! Virtual loop only. No physical audio, preference changes or recorded files.
use anyhow::{ensure, Context, Result};
use flow_contracts::{Profile, SendLevel};
use flow_mix::{managed::ManagedInput, Clock, Graph, Patch, Swap};
use flow_win::{
    audio::Audio,
    hub::Hub,
    instance::Instance,
    stream::{Mirror, Recorder},
};
use std::{
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

#[test]
#[ignore = "uses standby Flow devices and isolated synthetic PCM"]
fn virtual_unity_and_attenuation() -> Result<()> {
    let root = PathBuf::from(std::env::var_os("FLOW_HARDWARE_ROOT").context("opt-in required")?);
    let _gate = Instance::claim()?.context("mixer busy")?;
    let audio = Audio::new(false)?;
    let defaults = || [false, true].map(|i| [0, 1, 2].map(|r| audio.default(i, r)));
    let before = defaults();
    let mut p = Profile::setup();
    let mut seen = [false; 13];
    for d in audio.scan(true)? {
        if let Some(i) = d.slot() {
            ensure!(
                audio.enabled(&d.id)? == Some(false),
                "standby host required"
            );
            seen[i] = true;
            if i < 8 {
                p.speaker_mut(i).alias = d.name;
            } else {
                p.mixes[i - 8].alias = d.name;
            }
        }
    }
    ensure!(seen.iter().all(|x| *x), "missing ports");
    p.monitor.clear();
    p.listen = "off".into();
    p.speaker_mut(0).enabled = true;
    p.mixes[0].enabled = true;
    p.mixes[1].enabled = true;
    let mic = p.speaker_mut(6);
    mic.device = "test-pcm-only".into();
    mic.enabled = true;
    mic.mirror = true;
    mic.sends.clear();
    mic.sends.insert("stream".into(), SendLevel::default());
    let (mut hub, io) = Hub::start(&root, Arc::new(p.clone()), false)?;
    let outcome = (|| -> Result<()> {
        let start = Instant::now();
        while !hub.snapshot().ready() {
            ensure!(
                start.elapsed() < Duration::from_secs(12),
                "endpoint startup timeout"
            );
            thread::sleep(Duration::from_millis(25));
        }
        let snap = hub.snapshot();
        let ready = Graph::ready(&snap.ports);
        ensure!(
            ready[0] && ready[8] && ready[6] && ready[9],
            "output not ready"
        );
        let mut clock = Clock::start(io)?;
        let mirror = Mirror::open_bus(snap.ports[0].id.clone())?;
        let mut playback = Recorder::open(&snap.ports[0].id, 30, false, true)?;
        let mut capture = Recorder::open(&snap.ports[8].id, 30, false, false)?;
        let mut mic_playback = Recorder::open(&snap.ports[6].id, 30, false, true)?;
        let mut mic_capture = Recorder::open(&snap.ports[9].id, 30, false, false)?;
        let mic_mirror = Mirror::open(snap.ports[6].id.clone())?;
        let (mut mic_tx, mic_rx) = flow_rt::pcm_pair();
        let (mut tx, rx) = flow_rt::pcm_pair();
        let (input, bus) = ManagedInput::new(rx);
        bus.set(Some(0));
        let mut first = Patch {
            managed: true,
            graph: Graph::compile(&p, ready, [1; 8], 0, 1),
            ..Default::default()
        };
        first.sessions[0] = Swap::Set(Some(input));
        first.buses[0] = Swap::Set(Some(mirror.writer));
        first.inputs[0] = Swap::Set(Some(Box::new(flow_mix::Microphone::new(
            mic_rx,
            10,
            true,
            Arc::new(flow_voice::Assets::new(root.clone())),
        )?)));
        first.mirrors[0] = Swap::Set(Some(mic_mirror.writer));
        clock.publish(Box::new(first))?;
        mic_playback.client.start()?;
        mic_capture.client.start()?;
        capture.client.start()?;
        playback.client.start()?;
        let amp = 0.032f64;
        let tone: [f32; 960] = std::array::from_fn(|i| {
            (amp * (std::f64::consts::TAU * (i / 2) as f64 / 48.).sin()) as f32
        });
        let mut sums = [[[0f64; 2]; 4]; 6];
        let mut counts = [[0usize; 4]; 6];
        let mut phase = 0;
        let begin = Instant::now();
        let mut next = begin;
        for _ in 0..3 {
            tx.write(&tone);
            mic_tx.write(&tone);
        }
        while begin.elapsed() < Duration::from_secs(6) {
            let ms = begin.elapsed().as_millis() as usize;
            let i = (ms / 1000).min(5);
            if phase != i && clock.ready() {
                for (index, target) in [(0, "personal"), (6, "stream")] {
                    let r = p.speaker_mut(index);
                    r.volume = [100, 50, 100, 0, 100, 100][i];
                    r.fx = i == 5;
                    r.eq = i == 5;
                    r.rack.set_step(3, 5);
                    r.sends.insert(
                        target.to_string(),
                        SendLevel {
                            volume: if i == 2 { 50 } else { 100 },
                            right: if i == 2 { 50 } else { 100 },
                            ..Default::default()
                        },
                    );
                }
                clock.publish(Box::new(Patch {
                    managed: true,
                    graph: Graph::compile(&p, ready, [1; 8], 0, 1),
                    ..Default::default()
                }))?;
                phase = i;
            }
            if Instant::now() >= next {
                tx.write(&tone);
                mic_tx.write(&tone);
                next += Duration::from_millis(10);
            }
            for (ch, rec) in [
                &mut playback,
                &mut capture,
                &mut mic_playback,
                &mut mic_capture,
            ]
            .into_iter()
            .enumerate()
            {
                rec.drain(|data, _| {
                    if !(400..930).contains(&(ms % 1000)) {
                        return;
                    }
                    for pair in data.chunks_exact(2) {
                        for side in 0..2 {
                            sums[phase][ch][side] += f64::from(pair[side]).powi(2);
                        }
                        counts[phase][ch] += 1;
                    }
                })?;
            }
            thread::sleep(Duration::from_millis(2));
        }
        clock.shutdown()?;
        mirror.worker.close();
        mic_mirror.worker.close();
        let levels = sums
            .into_iter()
            .enumerate()
            .map(|(i, block)| {
                std::array::from_fn::<_, 4, _>(|ch| {
                    block[ch].map(|v| {
                        (v / counts[i][ch].max(1) as f64).sqrt() * std::f64::consts::SQRT_2 / amp
                    })
                })
            })
            .collect::<Vec<_>>();
        for (i, arr) in levels.iter().enumerate() {
            println!(
                "step {i} game={:?} personal={:?} mic1={:?} stream={:?} frames={:?}",
                arr[0], arr[1], arr[2], arr[3], counts[i]
            );
        }
        for path in 0..4 {
            let base = levels[0][path][0];
            // Run with virtual endpoint sliders already at 100%. Never set
            // endpoint or application volume from the test itself.
            ensure!(
                (base - 1.).abs() < 0.03,
                "unexpected Windows gain on path {path}: {base}"
            );
            for (i, row) in levels.iter().enumerate() {
                let desired = match i {
                    1 => [0.5, 0.5],
                    2 if path % 2 == 1 => [0.5, 0.25],
                    3 => [0., 0.],
                    5 => [10f64.powf(10. / 20.); 2],
                    _ => [1., 1.],
                };
                for (v, d) in row[path].into_iter().zip(desired) {
                    ensure!(
                        (v / base - d).abs() < 0.045,
                        "incorrect attenuation at {i} path {path}"
                    );
                }
            }
        }
        Ok(())
    })();
    let exit = hub.finish()?;
    println!("disabled={} retained={}", exit.disabled, exit.retained);
    ensure!(
        exit.disabled == 14 && exit.retained && exit.error.is_empty(),
        "host release"
    );
    ensure!(defaults() == before, "Windows defaults changed");
    outcome
}
