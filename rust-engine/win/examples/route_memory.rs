//! Read-only regression probe for repeated Windows audio session scans.
//! No playback preference writes, microphone capture, or application metadata output.
use anyhow::{ensure, Result};
use flow_control::catalog::Catalog;
use flow_win::{now, sessions::Sampler};
use std::{path::PathBuf, sync::Arc, thread, time::Duration};
fn report(n: usize, active: usize) -> Result<()> {
    let (private, ws) = flow_win::process::memory_bytes()
        .ok_or_else(|| anyhow::anyhow!("process memory counters unavailable"))?;
    println!(
        "scan={n} active={active} privateKiB={} workingSetKiB={}",
        private / 1024,
        ws / 1024
    );
    Ok(())
}
fn main() -> Result<()> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/audio/Catalog");
    let n = std::env::args()
        .nth(1)
        .map(|s| s.parse::<usize>())
        .transpose()?
        .unwrap_or(1000);
    ensure!((1..=50000).contains(&n), "expected 1..50000 scans");
    let mut s = Sampler::new(Arc::new(Catalog::load(&dir)?), None)?;
    let mut sessions = vec![];
    s.refresh(true)?;
    thread::sleep(Duration::from_millis(650));
    s.sample(now(), &mut sessions);
    report(0, sessions.len())?;
    for i in 1..=n {
        s.refresh(true)?;
        s.sample(now(), &mut sessions);
        if i % (n / 5).max(1) == 0 || i == n {
            report(i, sessions.len())?;
        }
    }
    Ok(())
}
