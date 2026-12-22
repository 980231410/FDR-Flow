//! Explicit opt-in only. Reuses the current idle host without claiming default audio devices.
use flow_contracts::Profile;
use flow_win::{audio::Audio, hub::Hub, instance::Instance};
use std::{
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

#[test]
#[ignore = "physical endpoint lifecycle (set FLOW_HARDWARE_ROOT)"]
fn supplied_host_switches_stable_ids() {
    exercise_layout(13);
}

/// Matches the retained-host baseline: six application buses and two mixes enabled.
#[test]
#[ignore = "physical endpoint lifecycle (set FLOW_HARDWARE_ROOT)"]
fn supplied_host_reopens_with_eight_active_endpoints() {
    exercise_layout(8);
}

fn exercise_layout(active: usize) {
    let root = PathBuf::from(std::env::var_os("FLOW_HARDWARE_ROOT").expect("opt-in required"));
    let _gate = Instance::claim().unwrap().expect("mixer busy");
    let audio = Audio::new(false).unwrap();
    let roles = || [false, true].map(|input| [0, 1, 2].map(|role| audio.default(input, role)));
    let start = roles();
    let items = audio.scan(true).unwrap();
    let mut plan = Profile::setup();
    plan.monitor.clear();
    let mut expected: [String; 13] = Default::default();
    for d in &items {
        if let Some(i) = d.slot() {
            assert_eq!(audio.enabled(&d.id).unwrap(), Some(false));
            assert!(expected[i].is_empty());
            expected[i] = d.id.clone();
            if i < 8 {
                let s = plan.speaker_mut(i);
                s.alias = d.name.clone();
                s.enabled = active == 13 || i < 6;
                if i > 5 {
                    s.device = "virtual-test-no-capture".to_owned();
                }
            } else {
                plan.mixes[i - 8].alias = d.name.clone();
                plan.mixes[i - 8].enabled = active == 13 || i < 10;
            }
        }
    }
    assert!(expected.iter().all(|v| !v.is_empty()));
    let layout = plan.device_layout();
    assert_eq!(layout.iter().filter(|d| d.enabled).count(), active + 1);
    let mut pid = 0;
    let count = std::env::var("FLOW_CYCLES")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, 30);
    for iteration in 1..=count {
        let now = Instant::now();
        let (mut hub, io) = Hub::start(&root, Arc::new(plan.clone()), false).unwrap();
        let mut readiness = false;
        while now.elapsed() < Duration::from_secs(14) {
            let s = hub.snapshot();
            if s.ready()
                && s.ports
                    .iter()
                    .zip(&layout)
                    .all(|(p, requested)| p.enabled == requested.enabled)
            {
                readiness = true;
                break;
            }
            thread::sleep(Duration::from_millis(8));
        }
        let open_ms = now.elapsed().as_millis();
        let snapshot = hub.snapshot();
        let handshake = hub.controller.connected();
        let active_ids: std::collections::HashSet<_> = audio
            .scan(false)
            .unwrap()
            .iter()
            .filter(|d| d.slot().is_some())
            .map(|d| d.id.clone())
            .collect();
        let actual = active_ids.len();
        let current_roles = roles();
        drop(io);
        let release = Instant::now();
        let result = hub.finish().unwrap();
        println!(
            "cycle={iteration} open_ms={open_ms} release_ms={} pid={} active={actual} disabled={}",
            release.elapsed().as_millis(),
            result.pid,
            result.disabled
        );
        assert!(
            readiness,
            "{} {:?}",
            snapshot.error,
            snapshot
                .ports
                .iter()
                .filter(|p| p.busy || !p.error.is_empty())
                .map(|p| (&p.key, &p.error))
                .collect::<Vec<_>>()
        );
        assert!(handshake);
        assert_eq!(actual, active);
        assert_eq!(result.disabled, 14);
        assert!(result.retained && result.error.is_empty());
        if pid == 0 {
            pid = result.pid;
        }
        assert_eq!(pid, result.pid);
        assert_eq!(current_roles, start);
        assert_eq!(roles(), start);
        for (i, port) in snapshot.ports.iter().enumerate() {
            assert_eq!(port.id, expected[i]);
            assert_eq!(active_ids.contains(&port.id), layout[i].enabled);
            assert_eq!(port.name, layout[i].name);
            assert_eq!(audio.enabled(&port.id).unwrap(), Some(false));
        }
        thread::sleep(Duration::from_millis(120));
    }
}
