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
