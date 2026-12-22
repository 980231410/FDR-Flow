//! Managed process routing. Each source has exactly one target per audio block.
//! The driver mix is drained separately and never added to these rows.
use crate::{Block, Matrix, Source, SAMPLES};
pub const CAPACITY: usize = 32;
use flow_rt::PcmReader;
use std::sync::{
    atomic::{AtomicU8, Ordering},
    Arc,
};

const DISCONNECTED: u8 = u8::MAX;
#[derive(Clone)]
pub struct Destination(Arc<AtomicU8>);
impl Destination {
    pub fn set(&self, bus: Option<usize>) -> bool {
        let index = match bus {
            None => DISCONNECTED,
            Some(i) if i < 6 => i as u8,
            Some(_) => return false,
        };
        self.0.store(index, Ordering::Release);
        true
    }
    pub fn get(&self) -> Option<usize> {
        let i = self.0.load(Ordering::Acquire);
        (i < 6).then_some(i as usize)
    }
}

pub struct ManagedInput {
    reader: PcmReader,
    destination: Destination,
    pub shortages: u64,
}
impl ManagedInput {
    pub fn new(reader: PcmReader) -> (Self, Destination) {
        let destination = Destination(Arc::new(AtomicU8::new(DISCONNECTED)));
        (
            Self {
                reader,
                destination: destination.clone(),
                shortages: 0,
            },
            destination,
        )
    }
    pub fn dropped(&self) -> u64 {
        self.reader.dropped()
    }
    /// Call once between Matrix::begin and Matrix::render, even when disconnected.
    /// Never queue stale audio behind a disconnected or muted fader.
    pub fn mix(&mut self, matrix: &mut Matrix, scratch: &mut Block, now: u64) -> Option<usize> {
        let target = self.destination.get();
        let t = self.reader.pull(scratch, -20, now);
        if let Some(i) = target {
            let source = Source {
                transfer: t,
                port: self.reader.info(-20),
                capture: 10,
                ..Default::default()
            };
            matrix.merge_input(i, source);
        }
        if t.ready && t.received < SAMPLES {
            self.shortages += 1;
        }
        if let Some(i) = target {
            for (out, x) in matrix.rows[i].iter_mut().zip(scratch.iter()) {
                *out += *x;
            }
        }
        target
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn source(value: f32) -> (ManagedInput, Destination) {
        let (mut tx, rx) = flow_rt::pcm_pair();
        for _ in 0..7 {
            assert!(tx.write(&[value; SAMPLES]));
        }
        ManagedInput::new(rx)
    }
    #[test]
    fn move_one_leave_other_and_drain_detached() {
        let (mut a, ctl) = source(0.25);
        let (mut b, fixed) = source(0.125);
        let mut m = Matrix::default();
        let mut tmp = [0.; SAMPLES];
        fixed.set(Some(1));
        for (i, dest) in [Some(1), Some(2), None, Some(1)].into_iter().enumerate() {
            m.begin();
            assert!(ctl.set(dest));
            assert!(!ctl.set(Some(6)));
            assert_eq!(a.mix(&mut m, &mut tmp, 10 * i as u64), dest);
            b.mix(&mut m, &mut tmp, 10 * i as u64);
            assert_eq!(
                m.rows[1][SAMPLES - 1],
                if dest == Some(1) { 0.375 } else { 0.125 }
            );
            assert_eq!(
                m.rows[2][SAMPLES - 1],
                if dest == Some(2) { 0.25 } else { 0. }
            );
        }
    }
}
