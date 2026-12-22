use flow_control::catalog::Catalog;
use flow_win::{inventory, now, process, routes::WindowsPlayback, sessions::Sampler};
use std::{path::Path, sync::Arc, time::Duration};
fn catalog() -> Arc<Catalog> {
    Arc::new(
        Catalog::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/audio/Catalog"))
            .unwrap(),
    )
}
#[test]
#[ignore = "read-only Windows session and inventory check"]
fn enumerate_only() {
    let cat = catalog();
    let t = std::time::Instant::now();
    let apps = inventory::scan(&cat);
    assert!(!apps.is_empty());
    println!(
        "inventory {} applications in {} ms",
        apps.len(),
        t.elapsed().as_millis()
    );
    let mut readers = Sampler::new(cat, None).unwrap();
    readers.refresh(true).unwrap();
    let mut sessions = Vec::new();
    let n = readers.readers();
    for _ in 0..80 {
        readers.sample(now(), &mut sessions);
        if readers.discovered() == n {
            break;
        }
        std::thread::sleep(Duration::from_millis(50))
    }
    println!(
        "{} endpoints, {}/{} initialized session managers, {} active sessions",
        readers.devices.len(),
        readers.discovered(),
        n,
        sessions.len()
    );
    assert!(n > 0 && readers.discovered() == n);
    let mut playback = WindowsPlayback::new().unwrap();
    playback.probe().unwrap();
    println!(
        "Own process getters OK, session {}",
        process::current_session().unwrap()
    );
}

/// Compare the two per-app preferences to actual WASAPI sessions without
/// changing a setting. Limit all output to explicitly selected executable names.
#[test]
#[ignore = "read-only, specify FLOW_ROUTE_EXES"]
fn route_snapshot() {
    use flow_control::policy::{unpack_endpoint, Client, Playback};
    let names = std::env::var("FLOW_ROUTE_EXES")
        .unwrap()
        .to_ascii_lowercase();
    let mut readers = Sampler::new(catalog(), None).unwrap();
    readers.refresh(true).unwrap();
    let mut backend = WindowsPlayback::new().unwrap();
    let mut apps = vec![];
    for _ in 0..12 {
        readers.sample(now(), &mut apps);
        std::thread::sleep(Duration::from_millis(60));
    }
    let name = |id: &str| {
        readers
            .devices
            .iter()
            .find(|d| d.id == id)
            .map(|d| d.name.clone())
            .unwrap_or_else(|| "default/unknown".into())
    };
    for s in apps
        .iter()
        .filter(|s| names.split(',').any(|n| n.eq_ignore_ascii_case(&s.name)))
    {
        let c = Client {
            pid: s.pid,
            path: s.path.clone().unwrap(),
            app_id: s.app_id.clone(),
            started: s.started,
        };
        let roles = [0, 1].map(|i| {
            backend
                .read(&c, i)
                .map(|r| name(unpack_endpoint(&r).unwrap_or(&r)))
                .unwrap_or_else(|e| format!("{e}"))
        });
        println!(
            "{} pid={} audible={} endpoint={} preferences={roles:?}",
            s.name,
            s.pid,
            s.audible,
            name(&s.device)
        );
    }
}

/// Inspect the startup candidates for the selected applications, without
/// setting any preference or opening any device stream.
#[test]
#[ignore = "read-only startup candidates for FLOW_ROUTE_EXES and FLOW_ROUTE_PROFILE"]
fn startup_candidates() {
    let names = std::env::var("FLOW_ROUTE_EXES").unwrap();
    let bytes = std::fs::read(std::env::var_os("FLOW_ROUTE_PROFILE").unwrap()).unwrap();
    let mut profile: flow_contracts::Profile = serde_json::from_slice(&bytes).unwrap();
    Arc::make_mut(&mut profile.rule_edits).retain(|k, _| {
        names
            .split(',')
            .any(|n| n.eq_ignore_ascii_case(flow_control::catalog::basename(k)))
    });
    let mut sampler = Sampler::new(catalog(), None).unwrap();
    let mut apps = vec![];
    sampler.prime(&profile, &mut apps, now());
    for name in names.split(',') {
        let filtered: Vec<_> = apps
            .iter()
            .filter(|a| a.name.eq_ignore_ascii_case(name))
            .collect();
        for a in &filtered {
            assert!(!a.audible && a.device.is_empty() && a.started != 0);
            assert_eq!(sampler.catalog.route_session(&profile, a).source, "manual");
        }
        println!(
            "{}: {} idle candidates, target={:?}",
            name,
            filtered.len(),
            filtered
                .first()
                .map(|a| sampler.catalog.route_session(&profile, a).target)
        );
    }
}
