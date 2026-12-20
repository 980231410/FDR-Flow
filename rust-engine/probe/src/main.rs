//! Test tool, never included in the software package.
mod audio;
mod isolated;
mod load;
use anyhow::{bail, ensure, Result};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
pub fn utc() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
pub struct Epoch(Instant, u64);
impl Epoch {
    pub fn new() -> Self {
        Self(Instant::now(), utc())
    }
    pub fn now(&self) -> u64 {
        self.1 + self.0.elapsed().as_millis() as u64
    }
}

impl Default for Epoch {
    fn default() -> Self {
        Self::new()
    }
}
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [verb] if verb == "selftest" => audio::selftest(),
        [verb, sec, target] if verb == "load" => {
            let seconds = sec.parse::<u64>()?;
            let target = target.parse::<u32>()?;
            ensure!(
                (1..=1800).contains(&seconds) && (target == 0 || (95..=100).contains(&target)),
                "expected seconds 1..1800, CPU target 0 or 95..100"
            );
            load::run(seconds, target)
        }
        [verb, pid, id, limit] if verb == "monitor" => {
            let seconds = limit.parse::<u64>()?;
            ensure!((1..=1920).contains(&seconds), "duration");
            audio::run(false, id, 3, seconds, Some(pid.parse()?))
        }
        [verb, lane, id, limit] if verb == "send" || verb == "read" => {
            let key = lane.parse::<usize>()?;
            let sec = limit.parse::<u64>()?;
            ensure!(key <= 7 && (1..=1920).contains(&sec), "probe arguments");
            audio::run(verb == "send", id, key, sec, None)
        }
        _ => bail!(
            "Use selftest, read/send <lane> <device-id> <seconds> or load <seconds> <0|95..100>"
        ),
    }
}
