//! Opt-in live regression. Only a silent, short-lived test stream is opened.
//! No device, application preference or volume is changed.
use flow_control::catalog::Catalog;
use flow_win::{audio::Audio, now, sessions::Sampler, stream::Renderer};
use std::{
    path::Path,
    process::Command,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

#[test]
#[ignore = "only called by detects_silent_session"]
fn silent_session_child() {
    let Some(output) = std::env::var_os("FLOW_TEST_SILENT_OUTPUT") else {
        return;
    };
    let _com = Audio::new(false).unwrap();
    let player = Renderer::open(&output.to_string_lossy(), 30).unwrap();
    player.fill(|_| false).unwrap();
    player.client.start().unwrap();
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(1400) {
        player.client.wait(40).unwrap();
        player.fill(|_| false).unwrap();
    }
}

#[test]
#[ignore = "opens a silent shared render stream on the default output"]
fn detects_silent_session() {
    let cat =
        Catalog::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/audio/Catalog"))
            .unwrap();
    let mut s = Sampler::new(Arc::new(cat), None).unwrap();
    s.refresh(true).unwrap();
    let device = s
        .devices
        .iter()
        .find(|d| !d.input && d.default)
        .unwrap()
        .id
        .clone();
    let ready = Instant::now();
    while s.discovered() != s.readers() {
        assert!(
            ready.elapsed() < Duration::from_secs(5),
            "reader initialization timed out"
        );
        thread::sleep(Duration::from_millis(15));
    }
    let t = Instant::now();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "silent_session_child", "--ignored"])
        .env("FLOW_TEST_SILENT_OUTPUT", &device)
        .spawn()
        .unwrap();
    let mut sessions = Vec::new();
    let mut found = None;
    let mut stable = true;
    while child.try_wait().unwrap().is_none() {
        s.sample(now(), &mut sessions);
        if let Some(app) = sessions
            .iter()
            .find(|a| a.pid == child.id() && a.device == device)
        {
            if let Some((stream, _)) = found {
                stable &= stream == app.stream;
            } else {
                found = Some((app.stream, t.elapsed()));
                s.refresh(true).unwrap();
            }
        }
        thread::sleep(Duration::from_millis(15));
    }
    assert!(child.wait().unwrap().success());
    let (_, delay) = found.expect("no session-created notification before the 2s fallback scan");
    println!("new session detected in {delay:?}");
    assert!(stable, "a forced refresh changed the stream identity");
    assert!(delay < Duration::from_millis(1300));
}
