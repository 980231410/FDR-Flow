use crate::Fx;
use flow_contracts::{PortStatus, Profile, MIXES};

#[derive(Debug, Copy, Clone, Default, PartialEq)]
pub struct Row {
    pub active: bool,
    pub gain: f32,
    pub fx: Fx,
    pub sends: [[f32; 2]; 5],
    pub mirror: bool,
    pub preview: bool,
    /// Changes only on source replacement, never when a fader moves.
    pub generation: u64,
}
impl Row {
    pub fn sends_to(&self, b: usize) -> bool {
        self.sends[b] != [0., 0.]
    }
    pub fn needed(&self) -> bool {
        self.active
            && self.gain > 0.
            && (self.preview || self.mirror || self.sends.iter().any(|p| *p != [0., 0.]))
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Graph {
    pub rows: [Row; 8],
    pub virtual_out: [bool; 5],
    pub listen: Option<usize>,
    pub solo: Option<flow_contracts::Audition>,
    pub generation: u64,
    pub playback_generation: u64,
    pub revision: i64,
    pub playback: i32,
    pub monitor_queue: i32,
    pub mic_queue: i32,
    pub worker_depth: u8,
}
impl Default for Graph {
    fn default() -> Self {
        Self {
            rows: [Row::default(); 8],
            virtual_out: [false; 5],
            listen: None,
            solo: None,
            generation: 0,
            playback_generation: 0,
            revision: 0,
            playback: -5,
            monitor_queue: -20,
            mic_queue: -10,
            worker_depth: 1,
        }
    }
}
impl Graph {
    pub(crate) fn plate_sources(&self) -> [Option<u64>; 6] {
        std::array::from_fn(|i| {
            let row = &self.rows[i];
            (row.needed() && row.fx.on && row.fx.eq && row.fx.effects[1] != 0)
                .then_some(row.generation)
        })
    }
    pub(crate) fn smart_sources(&self) -> [Option<u64>; 6] {
        std::array::from_fn(|i| {
            let row = &self.rows[i];
            (row.needed() && row.fx.on && row.fx.smart_strength > 0).then_some(row.generation)
        })
    }
    pub fn compile(
        state: &Profile,
        ready: [bool; 13],
        sources: [u64; 8],
        playback_generation: u64,
        generation: u64,
    ) -> Self {
        let mut graph = Self {
            playback_generation,
            generation,
            revision: state.profile_revision,
            playback: state.buffers.playback_mode(),
            monitor_queue: state.buffers.monitor_mode(),
            mic_queue: state.buffers.mic.mode(10),
            worker_depth: if state.buffers.mic.auto {
                match state.buffers.profile.as_str() {
                    "stable" => 3,
                    "balanced" => 2,
                    _ => 1,
                }
            } else {
                1
            },
            ..Default::default()
        };
        let mut live = [false; 5];
        for s in state.speakers.iter().filter(|s| s.active()) {
            for (j, active) in live.iter_mut().enumerate() {
                *active |= state.mixes[j].enabled && s.sends.contains_key(MIXES[j])
            }
        }
        graph.virtual_out = std::array::from_fn(|j| live[j] && ready[8 + j]);
        graph.listen =
            (0..5).find(|&j| playback_generation != 0 && live[j] && state.listen == MIXES[j]);
        for (i, s) in state.speakers.iter().enumerate() {
            let mirror = i >= 6 && s.mirror && ready[i];
            let configured = mirror || (0..5).any(|j| live[j] && s.sends.contains_key(MIXES[j]));
            let row = Row {
                active: s.active() && configured && sources[i] != 0 && (i >= 6 || ready[i]),
                mirror,
                preview: false,
                generation: sources[i],
                gain: s.gain(),
                fx: Fx::from(s.as_ref()),
                sends: std::array::from_fn(|j| {
                    if graph.virtual_out[j] || graph.listen == Some(j) {
                        s.sends.get(MIXES[j]).map_or([0., 0.], |v| v.gains())
                    } else {
                        [0., 0.]
                    }
                }),
            };
            graph.rows[i] = row;
        }
        graph
    }
    // Only a physical sink can receive a solo. A disconnected input can be heard
    // here without creating a matrix connection or a virtual recording destination.
    pub fn audition(
        &mut self,
        target: Option<flow_contracts::Audition>,
        p: &Profile,
        ready: [bool; 13],
    ) {
        if self.playback_generation == 0 {
            return;
        }
        if let Some(a) = target.filter(|a| a.input < 8 && p.speakers[a.input].active()) {
            let i = a.input;
            let row = &mut self.rows[i];
            row.active = row.generation != 0 && (i >= 6 || ready[i]);
            row.preview = true;
            self.solo = Some(a);
        }
    }
    pub fn ready(ports: &[PortStatus]) -> [bool; 13] {
        std::array::from_fn(|i| {
            ports
                .get(i)
                .is_some_and(|p| p.enabled && !p.busy && !p.id.is_empty() && p.error.is_empty())
        })
    }
    pub fn offline(s: &Profile) -> Self {
        Self::compile(s, [true; 13], [1; 8], 1, 1)
    }
    pub fn monitoring(s: &Profile) -> bool {
        let Some(j) = MIXES.iter().position(|&id| id == s.listen) else {
            return false;
        };
        s.mixes[j].enabled
            && s.speakers
                .iter()
                .any(|r| r.active() && r.sends.contains_key(&s.listen))
    }
}
