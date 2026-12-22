//! Allow only the separately started test player or isolated MPV copy. No application selected by display name.
use anyhow::{ensure, Context, Result};
use flow_app::{
    engine::{Engine, Launch},
    log::Journal,
};
use flow_contracts::Profile;
use flow_control::{
    catalog::{Catalog, Session},
    policy::{endpoint_id, Client, Playback},
};
use flow_win::{audio::Audio, instance::Instance, process::Process, routes::WindowsPlayback};
use std::{
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
#[test]
#[ignore = "temporary preferences for the explicit FlowRouteSignal.exe test process"]
fn preference_and_real_signal() -> Result<()> {
    let root = PathBuf::from(std::env::var_os("FLOW_HARDWARE_ROOT").context("opt-in required")?);
    let folder =
        PathBuf::from(std::env::var_os("FLOW_CHECK_DIR").context("private output directory")?);
    let log = std::fs::read_to_string(folder.join("player.log"))?;
    let pid: u32 = log
        .lines()
        .next()
        .context("player absent")?
        .strip_prefix("pid=")
        .context("test player")?
        .parse()?;
    let mpv = folder.join("mpv-test.signal").is_file();
    let exe = if mpv {
        "Yaoplayer.exe"
    } else {
        "FlowRouteSignal.exe"
    };
    let proc = Process::open(pid)?;
    let path = proc.path()?;
    ensure!(
        flow_win::process_path_same(&folder.join(exe), std::path::Path::new(&path)),
        "not the isolated signal app"
    );
    let id = proc.app_id();
    ensure!(
        id.is_none(),
        "use an unpackaged child process for this test"
    );
    let c = Client {
        path,
        pid,
        app_id: None,
        started: proc.started(),
    };
    let _gate = Instance::claim()?.context("app busy")?;
    let a = Audio::new(false)?;
    let defaults = || [false, true].map(|input| [0, 1, 2].map(|r| a.default(input, r)));
    let before = defaults();
    let mut backend = WindowsPlayback::new()?;
    ensure!(
        backend.endpoint_removed("{0.0.0.00000000}.{8e4731b6-8eaa-4326-90c7-fa28c0393d88}"),
        "a nonexistent playback device must not be restored"
    );
    let original = [backend.read(&c, 0)?, backend.read(&c, 1)?];
    ensure!(
        original.iter().all(|r| r.is_empty()),
        "test executable has pre-existing preference"
    );
    let mut profile = Profile::setup();
    profile.monitor.clear();
    profile.listen = "off".into();
    for d in a.scan(true)? {
        if let Some(i) = d.slot() {
            ensure!(a.enabled(&d.id)? == Some(false), "requires idle host");
            if i < 8 {
                profile.speaker_mut(i).alias = d.name
            } else {
                profile.mixes[i - 8].alias = d.name
            }
        }
    }
    profile.mixes[0].enabled = true;
    profile.speaker_mut(0).enabled = true;
    profile.speaker_mut(2).enabled = true;
    profile.speaker_mut(1).enabled = true;
    let session = Session {
        path: Some(c.path.clone()),
        name: exe.to_lowercase(),
        ..Default::default()
    };
    let key = session.key();
    Arc::make_mut(&mut profile.rule_edits).insert(key.clone(), "media".into());
    let journal = Journal::open(&folder, "route");
    let mut engine = Engine::start(Launch {
        log: journal.logger.clone(),
        catalog: Arc::new(Catalog::load(&root.join("Rules"))?),
        root,
        folder: folder.clone(),
        state: Arc::new(profile.clone()),
        visible: true,
        scope: Some(pid),
    })?;
    let result = (|| -> Result<()> {
        for (round, (index, goal)) in [(2, "media"), (1, "chat"), (0, "game"), (2, "media")]
            .into_iter()
            .enumerate()
        {
            if round > 0 && folder.join("miss-first.signal").is_file() {
                let signal = folder.join("miss-next.signal");
                std::fs::write(&signal, if round == 2 { "2" } else { "1" })?;
                let start = Instant::now();
                while signal.exists() {
                    ensure!(start.elapsed() < Duration::from_secs(2), "player not armed");
                    thread::sleep(Duration::from_millis(10))
                }
            }
            if goal != "media" || profile.profile_revision > 0 {
                Arc::make_mut(&mut profile.rule_edits).insert(key.clone(), goal.into());
                profile.profile_revision += 1;
                engine.set(Arc::new(profile.clone()));
            }
            let start = Instant::now();
            loop {
                let v = engine.view();
                if let Some(port) = v
                    .scan
                    .ports
                    .get(index)
                    .filter(|s| s.enabled && !s.id.is_empty())
                {
                    let want = endpoint_id(&port.id);
                    if v.meter.peaks[index * 2] > 0.0001
                        && v.scan
                            .apps
                            .iter()
                            .any(|c| c.name == key && c.target == goal && !c.mismatch)
                        && backend.read(&c, 0)? == want
                        && backend.read(&c, 1)? == want
                    {
                        println!(
                            "verified {goal}, {} ms, real={} peak={}",
                            start.elapsed().as_millis(),
                            v.meter.blocks[index].real,
                            v.meter.peaks[index * 2]
                        );
                        break;
                    }
                }
                ensure!(
                    start.elapsed() < Duration::from_secs(9),
                    "timeout {goal} · {} · {} apps · real={}",
                    v.error,
                    v.scan.apps.len(),
                    v.meter.blocks[index].real
                );
                thread::sleep(Duration::from_millis(50))
            }
            thread::sleep(Duration::from_millis(250));
        }
        Ok(())
    })();
    let stopped = engine.finish();
    drop(engine);
    journal.finish();
    stopped?;
    thread::sleep(Duration::from_millis(400));
    ensure!(before == defaults(), "default role changed");
    ensure!(
        [backend.read(&c, 0)?, backend.read(&c, 1)?] == original,
        "original pair not restored"
    );
    if mpv {
        result?;
        println!("verified isolated MPV signal on all four moves, original preferences and default roles");
        return Ok(());
    }
    let text = std::fs::read_to_string(folder.join("player.log"))?;
    ensure!(!text.contains("volume-change"), "session volume changed");
    ensure!(
        text.lines().nth(1) == text.lines().last(),
        "signal did not return to its original output"
    );
    result?;
    if folder.join("miss-first.signal").is_file() {
        ensure!(
            text.contains("rebind=5"),
            "not all five missed changes were exercised"
        );
        ensure!(
            folder.join("missed.signal").exists() && folder.join("rebound.signal").exists(),
            "test did not exercise the missed notification and real rebind"
        );
        println!("verified missed first switch, rebind, real signal, default roles, session volume and restoration");
    }
    Ok(())
}
