//! No monitoring, app routing, recording or sample persistence. Only count live frames.
use anyhow::{ensure, Context, Result};
use flow_app::{
    engine::{Engine, Launch},
    log::Journal,
};
use flow_contracts::{Profile, SendLevel};
use flow_control::catalog::Catalog;
use flow_win::{audio::Audio, instance::Instance};
use std::{
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
#[test]
#[ignore = "requires two physical microphones and disabled, connected Flow devices"]
fn both_microphones_and_independent_mirrors() -> Result<()> {
    let root = PathBuf::from(std::env::var_os("FLOW_HARDWARE_ROOT").context("opt-in required")?);
    let temp =
        PathBuf::from(std::env::var_os("FLOW_CHECK_DIR").context("isolated test output required")?);
    let _gate = Instance::claim()?.context("mixer busy")?;
    let audio = Audio::new(false)?;
    let roles = || [false, true].map(|input| [0, 1, 2].map(|r| audio.default(input, r)));
    let initial = roles();
    let mut p = Profile::setup();
    p.monitor.clear();
    let items = audio.scan(true)?;
    let mut ids = vec![];
    for d in &items {
        if let Some(i) = d.slot() {
            ensure!(
                audio.enabled(&d.id)? == Some(false),
                "requires standby host"
            );
            if i < 8 {
                p.speaker_mut(i).alias = d.name.clone()
            } else {
                p.mixes[i - 8].alias = d.name.clone()
            }
        } else if d.input && !d.virtual_device() && audio.enabled(&d.id)? == Some(true) {
            ids.push(d.id.clone())
        }
    }
    ids.sort_by_key(|id| Some(id) != initial[1][1].as_ref());
    ensure!(ids.len() >= 2, "two microphones required");
    for (i, id) in ids.iter().take(2).enumerate() {
        let r = p.speaker_mut(i + 6);
        r.device = id.clone();
        // This fixture disables monitoring; select a real render reference
        // explicitly instead of following the intentionally empty monitor.
        r.echo_device = "default".into();
        r.device_name = format!("Mic{}",i+1);
        r.enabled = true;
        r.sends
            .insert(["personal", "stream"][i].into(), SendLevel::default());
        r.fx = true;
        r.ai = true;
        r.gate = true;
        r.eq = true;
        r.smart_volume = true;
        r.smart_strength = 20;
        r.rack.intensity = 8;
        r.rack.set_step(0,2);
        r.denoise_mode = if i == 0 { "quality" } else { "performance" }.into();
        p.mixes[i].enabled = true;
    }
    let log = Journal::open(&temp, "dual");
    let mut engine = Engine::start(Launch {
        root: root.clone(),
        folder: temp,
        scope: Some(0),
        state: Arc::new(p.clone()),
        catalog: Arc::new(Catalog::load(&root.join("Rules"))?),
        log: log.logger.clone(),
        visible: false,
    })?;
    let result = (|| -> Result<()> {
        let limit = Instant::now() + Duration::from_secs(20);
        loop {
            let v = engine.view();
            if v.meter.blocks[6].real > 480 * 50 && v.meter.blocks[7].real > 480 * 50 {
                break;
            }
            ensure!(
                Instant::now() < limit,
                "双麦未同时工作 · {} · {:?}",
                v.error,
                &v.meter.blocks[6..]
            );
            thread::sleep(Duration::from_millis(75));
        }
        let mut previous = engine.view().meter;
        for (n, (left, right, echo)) in [
            (true, false, false),
            (true, true, false),
            (false, true, true),
            (false, false, false),
        ]
        .into_iter()
        .enumerate()
        {
            p.speaker_mut(6).mirror = left;
            p.speaker_mut(7).mirror = right;
            p.speaker_mut(7).echo = echo;
            if n == 1 {
                p.speaker_mut(6).denoise_mode = "performance".into();
                p.speaker_mut(7).denoise_mode = "quality".into();
            }
            p.profile_revision += 1;
            engine.set(Arc::new(p.clone()));
            thread::sleep(Duration::from_millis(1500));
            let view = engine.view();
            let m = view.meter;
            println!(
                "step {n} generation={} seq={} alloc={} free={} state={:?} error={}",
                m.generation,
                m.sequence,
                m.allocations,
                m.frees,
                &m.blocks[6..],
                view.error
            );
            ensure!(
                m.sequence > previous.sequence + 70 && m.faults == 0,
                "voice thread failure"
            );
            ensure!(
                m.blocks[6].real > 480 * 40 && m.blocks[7].real > 480 * 40,
                "mic not producing"
            );
            ensure!(view.error.is_empty(), "{}", view.error);
            previous = m;
        }
        Ok(())
    })();
    let shutdown = engine.finish();
    drop(engine);
    log.finish();
    shutdown?;
    ensure!(roles() == initial, "system role changed");
    result
}
