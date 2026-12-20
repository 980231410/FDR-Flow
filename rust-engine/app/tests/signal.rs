//! The probe opens explicitly selected endpoints. It never changes the default or any app route.
use anyhow::{ensure, Context, Result};
use flow_contracts::{Profile, SendLevel};
use flow_mix::{Clock, Graph, Patch, Swap};
use flow_rt::Playback;
use flow_win::{
    audio::Audio,
    hub::Hub,
    instance::Instance,
    stream::{Recorder, Renderer},
};
use std::{
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

fn test(root: PathBuf) -> Result<()> {
    let _gate = Instance::claim()?.context("close mixer first")?;
    let audio = Audio::new(false)?;
    let roles = || [false, true].map(|input| [0, 1, 2].map(|r| audio.default(input, r)));
    let initial = roles();
    let monitor = initial[0][1].clone().context("physical monitor missing")?;
    let device = audio
        .scan(false)?
        .into_iter()
        .find(|d| d.id == monitor && !d.input && !d.virtual_device())
        .context("choose a physical default output")?;
    let mut p = Profile::setup();
    p.monitor.clear();
    p.listen = "personal".to_owned();
    let mut seen = [false; 13];
    for d in audio.scan(true)? {
        if let Some(i) = d.slot() {
            ensure!(
                audio.enabled(&d.id)? == Some(false),
                "test requires a standby host"
            );
            seen[i] = true;
            if i < 8 {
                p.speaker_mut(i).alias = d.name;
            } else {
                p.mixes[i - 8].alias = d.name;
            }
        }
    }
    ensure!(seen.iter().all(|v| *v), "expected 13 ports");
    p.speaker_mut(0).enabled = true;
    p.mixes[0].enabled = true;
    let (mut hub, io) = Hub::start(&root, Arc::new(p.clone()), false)?;
    let result = (|| -> Result<()> {
        let until = Instant::now() + Duration::from_secs(20);
        while !hub.snapshot().ready() {
            ensure!(
                Instant::now() < until,
                "endpoint timeout: {}",
                hub.snapshot().error
            );
            thread::sleep(Duration::from_millis(25))
        }
        let s = hub.snapshot();
        ensure!(
            s.ports[0].enabled && s.ports[8].enabled,
            "missing game or personal"
        );
        let ready = Graph::ready(&s.ports);
        let mut clock = Clock::start(io)?;
        let player = Playback::open(&device.id, -5)
            .map_err(|e| anyhow::anyhow!("monitor open 0x{e:08X}"))?;
        let watch = player.observer();
        clock.publish(Box::new(Patch {
            graph: Graph::compile(&p, ready, [1; 8], 1, 1),
            output: Swap::Set(Some(player)),
            ..Default::default()
        }))?;
        let capture = Recorder::open(&s.ports[8].id, 30, false, false)?;
        let feed = Renderer::open(&s.ports[0].id, 30)?;
        feed.fill(|_| false)?;
        capture.client.start()?;
        feed.client.start()?;
        let start = Instant::now();
        let mut serial = 0;
        let mut phase = 0;
        let mut sums = [[0f64; 2]; 4];
        let mut n = [0u64; 4];
        let mut max_alloc = 0;
        let mut max_release = 0;
        let mut meter = 0.0f32;
        while start.elapsed() < Duration::from_secs(4) {
            let time = start.elapsed().as_millis() as usize;
            let part = (time / 1000).min(3);
            if part != phase && clock.ready() {
                let r = p.speaker_mut(0);
                r.mute = part == 2;
                r.sends.insert(
                    "personal".into(),
                    SendLevel {
                        right: if part == 1 { 0 } else { 100 },
                        ..Default::default()
                    },
                );
                phase = part;
                clock.publish(Box::new(Patch {
                    graph: Graph::compile(&p, ready, [1; 8], 1, 1),
                    ..Default::default()
                }))?;
            }
            if feed.client.wait(15)? {
                feed.fill(|data| {
                    for pair in data.as_chunks_mut::<2>().0 {
                        let x = (serial as f64 * std::f64::consts::TAU * 997.0 / 48000.).sin()
                            as f32
                            * 0.002;
                        pair[0] = x;
                        pair[1] = -x;
                        serial += 1;
                    }
                    true
                })?;
            }
            capture.drain(|data, _| {
                if !(450..925).contains(&(time % 1000)) {
                    return;
                }
                for pair in data.as_chunks::<2>().0 {
                    for side in 0..2 {
                        sums[phase][side] += (pair[side] as f64).powi(2)
                    }
                    n[phase] += 1
                }
            })?;
            if let Some(m) = clock.latest() {
                max_alloc = max_alloc.max(m.allocations);
                max_release = max_release.max(m.frees);
                meter = meter.max(m.peaks[0])
            }
        }
        let rms: [[f64; 2]; 4] =
            std::array::from_fn(|i| sums[i].map(|v| (v / n[i].max(1) as f64).sqrt()));
        let stats = watch.stats();
        println!("RMS {rms:?}, n={n:?}, input peak={meter:.6}, allocations={max_alloc}, frees={max_release}, WASAPI events={} short={} lost={} hr={} task={}",stats[22],stats[8],stats[9],stats[3],stats[24]);
        drop(feed);
        drop(capture);
        clock.shutdown()?;
        ensure!(
            stats[3] == 0 && stats[22] > 100,
            "native monitor did not consume"
        );
        ensure!(n.iter().all(|n| *n > 8000), "too few samples");
        for (i, pair) in rms.iter().enumerate() {
            for (k, &value) in pair.iter().enumerate() {
                let audible = i != 2 && (i != 1 || k == 0);
                ensure!(
                    if audible {
                        value > 0.0002
                    } else {
                        value < 0.00005
                    },
                    "incorrect channel {k} in step {i}"
                )
            }
        }
        ensure!(meter > 0.0001, "meter silent");
        Ok(())
    })();
    let exit = hub.finish()?;
    println!(
        "host disabled={} retained={} errors={}",
        exit.disabled, exit.retained, exit.error
    );
    ensure!(
        exit.disabled == 13 && exit.retained && exit.error.is_empty(),
        "release failed"
    );
    ensure!(initial == roles(), "defaults changed");
    result
}
#[test]
#[ignore = "explicit opt-in with standby host, four seconds of quiet tone"]
fn game_personal_mute_lr_and_recovery() -> Result<()> {
    test(PathBuf::from(
        std::env::var_os("FLOW_HARDWARE_ROOT").context("FLOW_HARDWARE_ROOT")?,
    ))
}
