use crate::EffectTimes;
use flow_rt::{PortInfo, Transfer};
use serde::Serialize;
#[derive(Clone, Copy, Default, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reserve {
    pub start: i32,
    pub target: i32,
    pub phase: i32,
    pub previous: i32,
    pub reason: i32,
    pub changed_at: u64,
    pub recovery_frames: i64,
    pub slew_frames: i64,
}
impl From<PortInfo> for Reserve {
    fn from(q: PortInfo) -> Self {
        Self {
            start: q.start,
            target: q.target,
            phase: q.phase,
            previous: q.previous,
            reason: q.reason,
            changed_at: q.changed,
            recovery_frames: q.recovery_frames,
            slew_frames: q.slew,
        }
    }
}
impl Reserve {
    pub fn monitor(v: &[i64; 40]) -> Self {
        Self {
            start: v[1].abs() as _,
            target: v[14] as _,
            phase: v[15] as _,
            previous: v[16] as _,
            reason: v[17] as _,
            changed_at: v[18] as _,
            recovery_frames: v[19],
            slew_frames: v[20],
        }
    }
}
#[derive(Default, Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Blocks {
    pub state: u8,
    pub sequence: u64,
    pub real: u64,
    pub missing: u64,
    pub silence: u64,
    pub rate_delta: i64,
    pub muted: u64,
    pub late: u64,
}
impl Blocks {
    pub fn count(&mut self, sequence: u64, t: Transfer) {
        self.sequence = sequence;
        let frames = (t.received / 2).min(480) as u64;
        let missing = if t.ready { 480 - frames } else { 0 };
        self.state = if !t.ready {
            1
        } else if missing == 0 {
            2
        } else {
            4
        };
        self.real += frames;
        self.missing += missing;
        self.silence += missing;
        self.rate_delta += (t.adjustment / 2) as i64;
    }
    pub fn mute(&mut self, sequence: u64) {
        self.state = 3;
        self.sequence = sequence;
        self.muted += 480
    }
    pub fn late(&mut self, sequence: u64) {
        self.state = 5;
        self.sequence = sequence;
        self.late += 1
    }
}
#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Input {
    pub capture: f64,
    pub queue: f64,
    pub frame: f64,
    pub model: f64,
    pub effects: EffectTimes,
    pub other: f64,
    pub missed: u64,
    pub reserve: Reserve,
    pub level: f64,
    pub blocks: Blocks,
}
#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Output {
    pub mix: f64,
    pub queue: f64,
    pub render: f64,
    pub padding: f64,
    pub underruns: i64,
    pub dropped: i64,
    pub reason: i32,
    pub reserve: Reserve,
    pub level: f64,
    pub device_frames: i64,
    pub period_frames: i64,
    pub capacity_frames: i64,
    pub after_frames: i64,
}
#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Details {
    pub revision: u64,
    pub inputs: [Option<Input>; 8],
    pub outputs: [Option<Output>; 6],
    pub sample_ms: u64,
    pub route: u64,
    pub unit: &'static str,
}
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Levels {
    pub thresholds: [i32; 8],
    pub details: Details,
}
#[derive(Default, Debug, Clone, Copy)]
pub struct Meter {
    pub peaks: [f32; 16],
    pub levels: Levels,
    pub blocks: [Blocks; 8],
    pub sequence: u64,
    pub generation: u64,
    pub cpu_us: u64,
    pub allocations: u64,
    pub frees: u64,
    pub wake_us: u64,
    pub late: u64,
    pub faults: u32,
    pub clock_tid: u64,
    pub task: u64,
}
#[derive(Default, Debug, Clone, Copy)]
pub struct Source {
    pub transfer: Transfer,
    pub port: PortInfo,
    pub capture: u32,
    pub effects: EffectTimes,
    pub model: f64,
    pub frame: f64,
    pub other: f64,
    pub threshold: i32,
    pub processed: bool,
    pub late: bool,
    pub fault: bool,
}
#[derive(Clone, Copy, Default)]
pub(crate) struct Envelope {
    until: u64,
    last: u64,
    value: f32,
}
impl Envelope {
    pub fn step(&mut self, peak: f32, reset: bool, now: u64) -> f32 {
        if reset {
            *self = Self::default();
            return 0.;
        }
        if peak >= self.value {
            self.value = peak;
            self.until = now + 60
        } else if now > self.until {
            self.value = peak.max(
                self.value
                    * 0.91f32.powf(now.saturating_sub(self.last.max(self.until)) as f32 / 10.),
            )
        }
        self.last = now;
        if self.value < 0.001 {
            0.
        } else {
            self.value
        }
    }
}
