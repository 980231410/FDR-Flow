//! Single-owner halves of an in-process bounded stream for capture and mirrors.
use super::{
    controller::{PortInfo, Transfer},
    queue::Queue,
    spsc::{Pipe, CAP},
};
use std::sync::{
    atomic::{AtomicU64, Ordering::*},
    Arc,
};
struct Local {
    pipe: Pipe,
    dropped: AtomicU64,
}
pub struct PcmWriter(Arc<Local>);
pub struct PcmReader {
    shared: Arc<Local>,
    queue: Queue,
    generation: u64,
}
pub fn pcm_pair() -> (PcmWriter, PcmReader) {
    let shared = Arc::new(Local {
        pipe: Pipe::new(),
        dropped: 0.into(),
    });
    (
        PcmWriter(shared.clone()),
        PcmReader {
            shared,
            queue: Queue::default(),
            generation: 0,
        },
    )
}
impl PcmWriter {
    pub fn write(&mut self, samples: &[f32]) -> bool {
        if samples.is_empty() {
            return true;
        }
        if !samples.len().is_multiple_of(2) || samples.len() > CAP {
            return false;
        }
        // SAFETY: ownership of PcmWriter is the unique producer capability.
        let ok = unsafe { self.0.pipe.push(samples) };
        if !ok {
            self.0.dropped.fetch_add(samples.len() as u64, Relaxed);
        }
        ok
    }
    pub fn clear(&mut self) {
        self.0.pipe.clear()
    }
    pub fn queued(&self) -> usize {
        self.0.pipe.len()
    }
}
impl PcmReader {
    pub fn queued(&self) -> usize {
        self.shared.pipe.len()
    }
    pub fn dropped(&self) -> u64 {
        self.shared.dropped.load(Relaxed)
    }
    pub fn clear(&mut self) {
        // Consume to the last published position; the producer can continue writing.
        unsafe { self.shared.pipe.drain(|n, _| n) }
        self.queue = Queue::default();
    }
    pub fn pull(&mut self, out: &mut [f32], mode: i32, now: u64) -> Transfer {
        out.fill(0.);
        if out.is_empty() || !out.len().is_multiple_of(2) || out.len() > CAP {
            return Transfer::default();
        }
        let mut ret = Transfer::default();
        let pipe = &self.shared.pipe;
        let gen = pipe.generation.load(Acquire);
        if gen != self.generation {
            self.generation = gen;
            self.queue = Queue::default();
        }
        let q = &mut self.queue;
        // SAFETY: this reader cannot be cloned and drain never exposes references outside the closure.
        unsafe {
            pipe.drain(|avail, at| {
                let was = q.ready;
                let n = q.take(avail, out.len(), mode.into(), now, CAP);
                let consumed = if n == 0 {
                    0
                } else {
                    q.mix(at, avail, &mut out[..n])
                };
                if was || n > 0 {
                    q.smooth(out, n)
                }
                ret = Transfer {
                    received: n,
                    adjustment: consumed as i32 - n as i32,
                    ready: was || n > 0,
                };
                consumed
            })
        }
        ret
    }
    pub fn info(&self, mode: i32) -> PortInfo {
        let q = &self.queue;
        PortInfo {
            buffered: self.queued(),
            start: mode.abs(),
            target: q.target as _,
            phase: q.phase as _,
            previous: q.previous as _,
            reason: q.reason as _,
            changed: q.changed,
            recovery_frames: q.recovered_frames as _,
            slew: q.slew,
            ..Default::default()
        }
    }
}
#[test]
fn local_stereo_discard_reprime() {
    let (mut tx, mut rx) = pcm_pair();
    let mut block = [0.; 960];
    assert!(tx.write(&[0.8; 1920]));
    assert_eq!(rx.pull(&mut block, -10, 0).received, 960);
    assert_eq!(block[21], 0.8);
    tx.clear();
    assert!(tx.write(&[0.3; 960]));
    rx.pull(&mut block, -10, 10);
    assert_eq!(block, [0.; 960]);
    assert!(tx.write(&[0.5; 960]));
    rx.pull(&mut block, -10, 20);
    assert_eq!(block, [0.3; 960]);
    rx.clear();
    assert_eq!(rx.queued(), 0);
}
