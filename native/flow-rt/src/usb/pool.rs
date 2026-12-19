use super::protocol::MAX;
pub const LIMIT: usize = 64;
const SMALL: usize = 2304;
pub struct Pool {
    small: Vec<Vec<u8>>,
    big: Vec<Vec<u8>>,
}
impl Pool {
    #[cfg(test)]
    pub fn new() -> Self {
        Self::with_mode(true)
    }
    fn with_mode(warm: bool) -> Self {
        // Standby retains capacity for every legal request but does not dirty
        // all the pages. resize() initializes only the bytes actually sent.
        let allocate = |n| {
            if warm {
                vec![0; n]
            } else {
                Vec::with_capacity(n)
            }
        };
        Self {
            small: (0..LIMIT).map(|_| allocate(SMALL)).collect(),
            big: (0..4).map(|_| allocate(MAX)).collect(),
        }
    }
    pub fn take(&mut self, n: usize) -> Option<Vec<u8>> {
        let mut b = if n <= SMALL {
            self.small.pop()?
        } else if n > MAX {
            return None;
        } else {
            self.big.pop()?
        };
        b.clear();
        b.resize(n, 0);
        Some(b)
    }
    pub fn give(&mut self, mut b: Vec<u8>) {
        b.clear();
        if b.capacity() > SMALL {
            self.big.push(b)
        } else {
            self.small.push(b)
        }
    }
}
#[test]
fn bounded() {
    let mut p = Pool::new();
    for _ in 0..1000 {
        let v: Vec<_> = (0..4).map(|_| p.take(MAX).unwrap()).collect();
        assert!(p.take(MAX).is_none());
        for b in v {
            p.give(b)
        }
    }
}

use super::io::Handle;
use std::sync::{
    atomic::{
        AtomicBool,
        Ordering::{Acquire, Release},
    },
    Mutex,
};

pub struct Storage {
    pub pool: Pool,
    pub buf: Vec<u8>,
    pub warm: bool,
}
impl Storage {
    pub fn new(warm: bool) -> Self {
        Self {
            pool: Pool::with_mode(warm),
            buf: if warm {
                vec![0; MAX]
            } else {
                Vec::with_capacity(MAX)
            },
            warm,
        }
    }
}

// Single producer (control thread), one port worker. Retired storage is
// reclaimed on the producer only. No waiting or allocation on the data path.
pub struct Switch {
    pub event: Handle,
    pending: AtomicBool,
    slot: Mutex<Option<Storage>>,
    current: AtomicBool,
}
impl Switch {
    pub fn new(warm: bool) -> std::io::Result<Self> {
        Ok(Self {
            event: Handle::auto_event()?,
            pending: AtomicBool::new(false),
            current: AtomicBool::new(warm),
            slot: Mutex::new(None),
        })
    }
    pub fn warm(&self) -> bool {
        self.current.load(Acquire)
    }
    pub fn request(&self, warm: bool) -> bool {
        let mut slot = self.slot.lock().unwrap();
        if self.current.load(Acquire) == warm {
            self.pending.store(false, Release);
            slot.take();
            return true;
        }
        if !self.pending.load(Acquire) {
            *slot = Some(Storage::new(warm));
            self.pending.store(true, Release);
        }
        drop(slot);
        self.event.set();
        false
    }
    pub fn apply(&self, storage: &mut Storage, quiet: bool) -> bool {
        if !self.pending.load(Acquire) || !quiet {
            return false;
        }
        let Ok(mut slot) = self.slot.try_lock() else {
            self.event.set();
            return false;
        };
        if !self.pending.load(Acquire) {
            return false;
        }
        if let Some(next) = slot.as_mut() {
            std::mem::swap(storage, next);
            self.current.store(storage.warm, Release);
            self.pending.store(false, Release);
            return true;
        }
        false
    }
}

#[test]
fn idle_control_and_quiescent_switch() {
    let s = Switch::new(false).unwrap();
    let mut idle = Storage::new(false);
    let mut packets: Vec<_> = (0..4).map(|_| idle.pool.take(MAX).unwrap()).collect();
    packets[0][0] = 42;
    assert!(!s.request(true));
    assert!(!s.apply(&mut idle, false));
    assert_eq!(packets[0][0], 42);
    for p in packets {
        idle.pool.give(p)
    }
    assert!(s.apply(&mut idle, true));
    assert!(s.request(true));
    assert!(!s.request(false));
    assert!(s.request(true)); // supersede a late disable
    assert!(!s.apply(&mut idle, true));
    assert!(!s.request(false));
    assert!(s.apply(&mut idle, true));
    assert!(s.request(false));
    assert_eq!(idle.pool.take(MAX).unwrap(), vec![0; MAX]);
}
