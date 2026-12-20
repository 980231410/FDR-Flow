//! Bounded, explicit burn-in. Target zero only observes the PC; it creates no workers.
use crate::utc;
use anyhow::{bail, ensure, Result};
use serde_json::json;
use std::{
    io::{self, Write},
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::*},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::FILETIME,
    System::{Power::*, Threading::*},
};
fn cpu() -> io::Result<(u64, u64)> {
    let (mut idle, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let val = |v: FILETIME| ((v.dwHighDateTime as u64) << 32) | v.dwLowDateTime as u64;
    Ok((val(idle), val(kernel) + val(user)))
}
fn say(v: serde_json::Value) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{v}")?;
    out.flush()
}
struct Load {
    stop: Arc<AtomicBool>,
    pinned: Arc<AtomicUsize>,
    joins: Vec<thread::JoinHandle<()>>,
    deadline: Instant,
}
impl Drop for Load {
    fn drop(&mut self) {
        self.stop.store(true, Release);
        for t in self.joins.drain(..) {
            let _ = t.join();
        }
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
}
impl Load {
    fn spawn(&mut self, pin: Option<usize>) -> Result<()> {
        let (stop, pinned, deadline) = (self.stop.clone(), self.pinned.clone(), self.deadline);
        let idx = self.joins.len();
        self.joins.push(
            thread::Builder::new()
                .name(format!("Flow stress {idx}"))
                .spawn(move || {
                    if let Some(core) = pin {
                        if unsafe { SetThreadAffinityMask(GetCurrentThread(), 1usize << core) } != 0
                        {
                            pinned.fetch_add(1, Release);
                        }
                    }
                    let mut v = 1f64 + 0.001 * idx as f64;
                    while !stop.load(Acquire) && Instant::now() < deadline {
                        for _ in 0..32768 {
                            v = (1.001 + v).sqrt()
                        }
                        std::hint::black_box(v);
                    }
                })?,
        );
        Ok(())
    }
}
fn percent(from: (u64, u64), to: (u64, u64)) -> Result<f64> {
    ensure!(
        to.1 > from.1 && to.0 >= from.0,
        "invalid CPU counter interval"
    );
    Ok((100. * (1. - (to.0 - from.0) as f64 / (to.1 - from.1) as f64)).clamp(0., 100.))
}
pub fn run(seconds: u64, target: u32) -> Result<()> {
    let mut mask = 0usize;
    let mut system = 0usize;
    ensure!(
        unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut mask, &mut system) } != 0,
        "cannot get processor affinity"
    );
    let cores: Vec<_> = (0..usize::BITS as usize)
        .filter(|n| mask & (1 << n) != 0)
        .collect();
    ensure!(
        !cores.is_empty() && cores.len() <= 64,
        "unsupported CPU topology"
    );
    let start = Instant::now();
    let mut load = Load {
        stop: Arc::new(false.into()),
        pinned: Arc::new(0.into()),
        joins: vec![],
        deadline: start + Duration::from_secs(seconds + 45),
    };
    unsafe {
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
        SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
    }
    if target > 0 {
        for core in &cores {
            load.spawn(Some(*core))?
        }
    }
    let mut sub = [0f64; 4];
    let mut step = 0u64;
    let mut prev = cpu()?;
    let mut first = prev;
    let mut ready = 0;
    let mut idx = 0u64;
    let mut begin = None;
    let sw = Instant::now();
    let mut last = 0;
    loop {
        if Path::new("STOP.txt").exists() {
            say(json!({"stopped":utc()}))?;
            bail!("test cancelled")
        }
        let tick = sw + Duration::from_millis((step + 1) * 250);
        if let Some(delay) = tick.checked_duration_since(Instant::now()) {
            thread::sleep(delay)
        }
        let data = cpu()?;
        let m = sw.elapsed().as_millis() as u64;
        let v = percent(prev, data)?;
        say(
            json!({"sample":utc(),"interval":m-last,"run":begin.is_some(),"idle":data.0-prev.0,"total":data.1-prev.1}),
        )?;
        sub[step as usize % 4] = v;
        step += 1;
        last = m;
        prev = data;
        if !step.is_multiple_of(4) {
            continue;
        }
        let pct = percent(first, data)?;
        let min = sub.into_iter().fold(100f64, f64::min);
        if target > 0 && min < target as f64 && load.joins.len() < 2 * cores.len() {
            load.spawn(None)?
        }
        let pinned = load.pinned.load(Acquire);
        let workers = load.joins.len();
        let stamp = utc();
        if let Some(begin) = begin {
            idx += 1;
            say(
                json!({"idx":idx,"unix":stamp,"elapsed":m-begin,"workers":workers,"pinned":pinned,"pct":pct,"sub":sub,"idle":data.0-first.0,"total":data.1-first.1}),
            )?;
            if idx == seconds {
                load.stop.store(true, Release);
                say(json!({"finish":stamp,"duration":m-begin,"idx":idx}))?;
                return Ok(());
            }
        } else {
            say(json!({"ramp":stamp,"pct":pct,"sub":sub,"pinned":pinned,"workers":workers}))?;
            if target == 0 || pct >= target as f64 && min >= target as f64 && pinned == cores.len()
            {
                ready += 1
            } else {
                ready = 0
            }
            ensure!(
                start.elapsed() < Duration::from_secs(35),
                "sustained load target was not met"
            );
            if ready >= 3 {
                begin = Some(m);
                say(json!({"start":stamp,"end":stamp+seconds*1000,"pinned":pinned}))?;
            }
        }
        first = data;
    }
}
#[test]
fn sample_intervals() {
    assert_eq!(percent((0, 100), (10, 200)).unwrap(), 90.);
    assert!(percent((30, 100), (30, 100)).is_err());
    assert_eq!(percent((10, 90), (10, 100)).unwrap(), 100.);
}
