use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU64, Ordering::*};
pub const CAP: usize = 24000;
pub struct Pipe {
    data: UnsafeCell<[f32; CAP]>,
    read: AtomicU64,
    write: AtomicU64,
    // A release-published cut belongs to the mixer, only the reader moves read.
    cut: AtomicU64,
    pub generation: AtomicU64,
}
// SAFETY: sole producer writes only released slots; the WASAPI thread is the
// sole reader. Neither side keeps a reference across publication.
unsafe impl Sync for Pipe {}
impl Pipe {
    pub fn new() -> Self {
        Self {
            data: UnsafeCell::new([0.; CAP]),
            read: 0.into(),
            write: 0.into(),
            cut: 0.into(),
            generation: 0.into(),
        }
    }
    pub fn clear(&self) {
        self.cut.store(self.write.load(Relaxed), Release);
        self.generation.fetch_add(1, Release);
    }
    pub fn len(&self) -> usize {
        let r = self.read.load(Acquire).max(self.cut.load(Acquire));
        self.write.load(Acquire).saturating_sub(r).min(CAP as u64) as usize
    }
    pub unsafe fn push(&self, x: &[f32]) -> bool {
        let w = self.write.load(Relaxed);
        let pos = w as usize % CAP;
        if x.len() > CAP - (w - self.read.load(Acquire)) as usize {
            return false;
        }
        let n = x.len().min(CAP - pos);
        let p = self.data.get().cast::<f32>();
        std::ptr::copy_nonoverlapping(x.as_ptr(), p.add(pos), n);
        std::ptr::copy_nonoverlapping(x.as_ptr().add(n), p, x.len() - n);
        self.write.store(w + x.len() as u64, Release);
        true
    }
    pub unsafe fn drain(&self, f: impl FnOnce(usize, &dyn Fn(usize) -> f32) -> usize) {
        let r = self.read.load(Relaxed).max(self.cut.load(Acquire));
        let n = (self.write.load(Acquire) - r) as usize;
        let used = f(n, &|i| {
            assert!(i < n);
            *self.data.get().cast::<f32>().add((r as usize + i) % CAP)
        });
        assert!(used <= n);
        self.read.store(r + used as u64, Release);
    }
}
#[test]
fn wrap_cut_overflow() {
    unsafe {
        let q = Pipe::new();
        assert!(q.push(&[1.; CAP]));
        assert!(!q.push(&[2.; 2]));
        q.drain(|n, _| n - 2);
        assert!(q.push(&[3.; 20]));
        q.drain(|n, get| {
            assert_eq!((n, get(1), get(2)), (22, 1., 3.));
            0
        });
        q.clear();
        assert!(q.push(&[4.; 10]));
        q.drain(|n, get| {
            assert_eq!((n, get(0)), (10, 4.));
            n
        });
        assert_eq!(q.len(), 0)
    }
}
