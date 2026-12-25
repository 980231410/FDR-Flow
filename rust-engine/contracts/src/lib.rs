//! Message and profile types shared by the control plane and the audio graph.
//! This crate performs no device, file or registry I/O.
pub mod equalizer;
pub mod shortcut;
mod protocol;
mod state;
pub use protocol::*;
pub use state::*;

/// Ephemeral monitor command. It is deliberately absent from the persisted profile.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Audition {
    pub input: usize,
    pub frequency_millihz: u32,
    pub q_milli: u32,
}
impl Audition {
    pub fn new(input: usize, freq: f64, q: f64) -> Option<Self> {
        if input >= INPUTS.len() || !(20.0..=20000.0).contains(&freq) || !(0.1..=12.0).contains(&q)
        {
            return None;
        }
        Some(Self {
            input,
            frequency_millihz: (freq * 1000.).round() as u32,
            q_milli: (q * 1000.).round() as u32,
        })
    }
    pub fn freq(self) -> f64 {
        self.frequency_millihz as f64 / 1000.
    }
    pub fn q(self) -> f64 {
        self.q_milli as f64 / 1000.
    }
}
