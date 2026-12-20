use super::{
    bridge::{Bridge, GetTickCount64},
    convert,
    queue::Queue,
};
use crate::abi::Port;
use std::sync::atomic::{AtomicI64, Ordering::*};
#[derive(Default)]
pub struct Reader {
    pub(super) received: usize,
    pub(super) adjustment: i32,
    pub(super) ready: bool,
    epoch: u64,
    clear: i64,
    discard: i64,
    q: Queue,
    remaining: usize,
    continuous: usize,
    incident: i64,
    recovered: i64,
}
struct InFlight<'a>(Option<&'a AtomicI64>);
impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        if let Some(v) = self.0 {
            v.store(0, Release)
        }
    }
}
pub(super) fn write(b: &Bridge, i: usize, src: &[f32]) {
    let h = |k| b.h(i, k);
    let cap = b.capacity();
    if src.len() > cap {
        return;
    }
    let pos = h(0).load(Acquire);
    let mut read = h(1).load(Acquire);
    let discard = h(2).load(Acquire);
    if b.shared && discard > read && b.meta(i, 1).compare_exchange(0, 0, SeqCst, SeqCst).is_ok() {
        read = discard
    }
    if read < 0 || pos < read || pos > i64::MAX - src.len() as i64 {
        return;
    }
    if pos - read > (cap - src.len()) as i64 {
        h(5).fetch_add(src.len() as i64, Relaxed);
        return;
    }
    let at = pos as usize % cap;
    let n = src.len().min(cap - at);
    unsafe {
        let data = b.data(i);
        std::ptr::copy_nonoverlapping(src.as_ptr(), data.add(at), n);
        std::ptr::copy_nonoverlapping(src.as_ptr().add(n), data, src.len() - n);
    }
    h(0).store(pos + src.len() as i64, Release);
}
impl Reader {
    pub(super) fn read(&mut self, b: &Bridge, i: usize, epoch: u64, out: &mut [f32]) {
        self.received = 0;
        self.adjustment = 0;
        self.ready = false;
        out.fill(0.);
        let h = |k| b.h(i, k);
        let meta = |k| b.meta(i, k);
        let _flight = InFlight(b.shared.then(|| {
            let v = meta(1);
            v.swap(1, SeqCst);
            v
        }));
        let clear = h(4).load(Acquire);
        let discard = h(2).load(Acquire);
        if self.epoch != epoch || clear != self.clear || discard != self.discard {
            *self = Self {
                epoch,
                clear,
                discard,
                ..Self::default()
            }
        }
        let pos = h(1).load(Acquire).max(discard);
        let end = h(0).load(Acquire);
        let cap = b.capacity();
        if pos < 0 || end < pos || end - pos > cap as i64 {
            return;
        }
        let avail = (end - pos) as usize;
        let now = unsafe { GetTickCount64() };
        let ready = self.q.ready;
        let n = self.q.take(avail, out.len(), h(3).load(Acquire), now, cap);
        let shortage = ready && n < out.len();
        if shortage {
            self.remaining = 96000;
            self.incident = now as i64;
            self.recovered = 0
        }
        if n == out.len() {
            self.remaining = 0
        }
        let loss = self.remaining.min(out.len() - n);
        self.remaining -= loss;
        self.continuous = if loss > 0 { self.continuous + loss } else { 0 };
        let data = b.data(i);
        let consumed = if n == 0 {
            0
        } else {
            self.q.mix_input(
                |k| {
                    assert!(k < avail);
                    unsafe { data.add((pos as usize % cap + k) % cap).read() }
                },
                avail,
                &mut out[..n],
                i < 6,
            )
        };
        self.received = n;
        self.ready = ready || n > 0;
        self.adjustment = consumed as i32 - n as i32;
        let restored = self.incident > 0 && self.recovered == 0 && consumed > 0 && n == out.len();
        if restored {
            self.recovered = now as i64
        }
        if ready || n > 0 {
            self.q.smooth(out, n)
        }
        h(1).store(pos + consumed as i64, Release);
        if b.shared {
            if loss > 0 {
                meta(3).fetch_add(loss as i64, AcqRel);
            }
            if shortage {
                meta(4).fetch_add(1, AcqRel);
            }
            if consumed > n + 2 {
                meta(5).fetch_add((consumed - n) as i64, AcqRel);
            }
            if self.continuous > 0 {
                meta(6).fetch_max(self.continuous as i64, AcqRel);
            }
            for (k, v) in [
                (7, self.incident),
                (8, self.recovered),
                (9, ((avail - consumed) / 96) as i64),
                (10, self.q.target as i64),
                (14, self.q.changed as i64),
                (15, self.q.slew),
                (
                    13,
                    ((self.q.recovered_frames as i64) << 24)
                        | (self.q.reason << 16)
                        | ((self.q.previous as i64) << 8)
                        | self.q.phase,
                ),
            ] {
                meta(k).store(v, Release)
            }
            if restored {
                meta(11).store(1, Release)
            }
            if ready {
                let min = (avail / 96 + 1) as i64;
                let _ =
                    meta(12).try_update(AcqRel, Acquire, |v| (v == 0 || v > min).then_some(min));
            }
        }
    }
    pub fn transfer(&mut self, p: &Port, epoch: u64, op: u32, bytes: &mut [u8], late: u64) {
        let i = p.number as usize - 1;
        p.mapping.access(p, epoch, |b| {
            if op >= 2 {
                b.clear(i);
                b.stream(i, op == 3);
                return;
            }
            if late > 2000 {
                b.h(i, 6).fetch_max(late as i64, AcqRel);
            }
            if op == 1 {
                b.stream(i, true)
            }
            let mut tmp = [0f32; 960];
            for chunk in bytes.chunks_mut(1920) {
                let samples = &mut tmp[..chunk.len() / 2];
                if op == 1 {
                    self.read(b, i, epoch, samples);
                    convert::encode(samples, chunk)
                } else {
                    convert::decode(chunk, samples);
                    write(b, i, samples)
                }
            }
            p.inc(25);
        });
    }
}
