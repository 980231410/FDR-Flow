//! Exercise the real model cache without opening any physical audio device.
use flow_voice::{Assets, Fx, Processor, SAMPLES};
use std::{
    env,
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
fn main() -> anyhow::Result<()> {
    let a = Arc::new(Assets::new(PathBuf::from(
        env::var_os("FLOW_TEST_PACKAGE").unwrap(),
    )));
    let mut p = Processor::new(a.clone(), true);
    let mut f = Fx {
        on: true,
        ai: true,
        mic: true,
        ..Default::default()
    };
    for q in [false, true, false] {
        f.quality = q;
        for _ in 0..300 {
            let mut audio = [0.05; SAMPLES];
            let status = p.process(&f, &mut audio)?;
            if status.quality == q && status.runs > 5 {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        println!("quality={q} loaded={:?}", a.loaded());
        thread::sleep(Duration::from_secs(2));
    }
    anyhow::ensure!(a.loaded()[2], "no quality cache");
    let start = Instant::now();
    while !a.retire_unused(Instant::now()) {
        anyhow::ensure!(
            start.elapsed() < Duration::from_secs(49),
            "quality bank retained"
        );
        let r = p.process(&f, &mut [0.03; SAMPLES])?;
        anyhow::ensure!(!r.quality, "wrong model");
        thread::sleep(Duration::from_millis(10));
    }
    println!("idle={:?} loaded={:?}", start.elapsed(), a.loaded());
    thread::sleep(Duration::from_secs(3));
    Ok(())
}
