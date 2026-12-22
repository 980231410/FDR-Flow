use super::layout::*;
use crate::abi::Port;
use std::{
    ptr::{null_mut, NonNull},
    sync::{
        atomic::{AtomicI64, AtomicPtr, AtomicU64, Ordering::*},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
#[link(name = "kernel32")]
extern "system" {
    fn CreateFileMappingW(
        h: isize,
        attrs: usize,
        prot: u32,
        hi: u32,
        lo: u32,
        name: *const u16,
    ) -> isize;
    fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> isize;
    fn MapViewOfFile(h: isize, access: u32, hi: u32, lo: u32, size: usize) -> *mut u8;
    fn UnmapViewOfFile(p: *const u8) -> i32;
    fn CloseHandle(h: isize) -> i32;
    pub fn GetTickCount64() -> u64;
}
pub struct Bridge {
    base: NonNull<u8>,
    pub size: usize,
    pub shared: bool,
}
// The view remains mapped until the last port reference is retired. Only atomic
// header accesses are shared. Slot ownership is transferred by the two cursors.
unsafe impl Send for Bridge {}
unsafe impl Sync for Bridge {}
impl Drop for Bridge {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(self.base.as_ptr());
        }
    }
}
pub(super) struct MappingHandle(pub isize);
impl Drop for MappingHandle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
impl Bridge {
    pub(super) fn create(name: &str) -> std::io::Result<(Self, MappingHandle)> {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetLastError() -> u32;
        }
        let name: Vec<_> = name.encode_utf16().chain([0]).collect();
        unsafe {
            let handle = CreateFileMappingW(-1, 0, 4, 0, SIZE as u32, name.as_ptr());
            if handle == 0 {
                return Err(std::io::Error::last_os_error());
            }
            let code = GetLastError();
            let owned = MappingHandle(handle);
            if code == 183 {
                return Err(std::io::ErrorKind::AlreadyExists.into());
            }
            let base = NonNull::new(MapViewOfFile(handle, 6, 0, 0, SIZE))
                .ok_or_else(std::io::Error::last_os_error)?;
            Ok((
                Self {
                    base,
                    size: SIZE,
                    shared: true,
                },
                owned,
            ))
        }
    }
    pub(super) fn open(name: &[u16]) -> Option<Self> {
        if name.len() != 46
            || !name.starts_with(&r"Local\FD.PCM.".encode_utf16().collect::<Vec<_>>())
            || name[45] != 0
            || !name[13..45]
                .iter()
                .all(|&x| x < 128 && (x as u8).is_ascii_hexdigit())
        {
            return None;
        }
        unsafe {
            let handle = OpenFileMappingW(6, 0, name.as_ptr());
            if handle == 0 {
                return None;
            }
            let mapped = [SIZE, META, BASE].into_iter().find_map(|size| {
                NonNull::new(MapViewOfFile(handle, 6, 0, 0, size)).map(|base| Self {
                    base,
                    size,
                    shared: false,
                })
            });
            CloseHandle(handle);
            let mut m = mapped?;
            // Windows rounds a view to pages. Zero metadata is an unextended peer.
            if m.size == SIZE {
                let token = m.meta(0, 0).load(Acquire);
                if token != 0 && token != OFFER {
                    return None;
                }
                if (0..PORTS).any(|i| m.meta(i, 0).load(Acquire) != token) {
                    return None;
                }
                m.shared = token == OFFER;
            }
            if (0..PORTS).any(|i| {
                !matches!(m.h(i, 7).load(Acquire), 0 | 1)
                    || m.size == BASE && m.h(i, 7).load(Acquire) != 0
            }) {
                return None;
            }
            for i in 0..PORTS {
                if m.size >= META {
                    m.h(i, 7).store(1, Release)
                }
                if m.shared {
                    m.meta(i, 0).store(ACCEPT, Release)
                }
            }
            Some(m)
        }
    }
    pub fn h(&self, i: usize, k: usize) -> &AtomicI64 {
        assert!(i < PORTS && k < 8);
        unsafe { &*self.base.as_ptr().add(STRIDE * i + 8 * k).cast() }
    }
    pub fn meta(&self, i: usize, k: usize) -> &AtomicI64 {
        assert!(self.size == SIZE && i < PORTS && k < FIELDS);
        unsafe { &*self.base.as_ptr().add(META + 8 * (i * FIELDS + k)).cast() }
    }
    pub fn capacity(&self) -> usize {
        if self.size == BASE {
            LEGACY
        } else {
            WIDE
        }
    }
    pub fn data(&self, i: usize) -> *mut f32 {
        assert!(i < PORTS);
        unsafe {
            self.base
                .as_ptr()
                .add(if self.size == BASE {
                    STRIDE * i + 64
                } else {
                    BASE + 4 * WIDE * i
                })
                .cast()
        }
    }
    pub fn clear(&self, i: usize) {
        self.h(i, 2).store(self.h(i, 0).load(Acquire), Release);
        self.h(i, 4).fetch_add(1, AcqRel);
    }
    pub fn stream(&self, i: usize, active: bool) {
        if self.shared && i >= 8 {
            self.meta(i, 2).store(if active { 1 } else { -1 }, Release)
        }
    }
}
pub struct Owner(Arc<Bridge>);
#[no_mangle]
pub unsafe extern "C" fn flow_open(name: *const u16, n: u32) -> *mut Owner {
    if name.is_null() || n != 46 {
        return null_mut();
    }
    std::panic::catch_unwind(|| {
        Bridge::open(std::slice::from_raw_parts(name, n as usize))
            .map(|m| Box::into_raw(Box::new(Owner(Arc::new(m)))))
    })
    .ok()
    .flatten()
    .unwrap_or(null_mut())
}
#[no_mangle]
pub unsafe extern "C" fn flow_close(owner: *mut Owner) {
    if !owner.is_null() {
        drop(Box::from_raw(owner))
    }
}
#[no_mangle]
pub extern "C" fn flow_clear(owner: &Owner, i: u32) {
    if i < 13 {
        owner.0.clear(i as usize)
    }
}
#[no_mangle]
pub extern "C" fn flow_refs(owner: &Owner) -> u32 {
    Arc::strong_count(&owner.0) as u32
}
#[derive(Default)]
pub struct Binding {
    // Control side only. No mutex acquisition or Arc drops on the audio path.
    held: Mutex<Option<Arc<Bridge>>>,
    ptr: AtomicPtr<Bridge>,
    readers: AtomicU64,
}
struct Guard<'a>(&'a AtomicU64);
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}
impl Binding {
    pub fn access(&self, p: &Port, epoch: u64, action: impl FnOnce(&Bridge)) {
        self.readers.fetch_add(1, SeqCst);
        let _guard = Guard(&self.readers);
        let ptr = self.ptr.load(SeqCst);
        if !ptr.is_null() && epoch != 0 && p.bound.load(SeqCst) == epoch {
            // Removal publishes null before checking readers. Any prior borrower
            // pins held until guard exit, including during unwind.
            action(unsafe { &*ptr });
        }
    }
}
#[no_mangle]
pub unsafe extern "C" fn flow_attach(p: &Port, owner: *const Owner, epoch: u64) -> i32 {
    if !p.direct || (!owner.is_null() && (epoch == 0 || matches!(p.number, 7 | 8 | 14))) {
        return 4;
    }
    let b = &p.mapping;
    let Ok(mut held) = b.held.lock() else {
        return -1;
    };
    p.bound.store(0, SeqCst);
    b.ptr.store(null_mut(), SeqCst);
    let start = Instant::now();
    while b.readers.load(SeqCst) != 0 {
        if start.elapsed() > Duration::from_secs(2) {
            return 2;
        }
        std::thread::yield_now();
    }
    let i = p.number as usize - 1;
    if let Some(old) = held.take() {
        old.stream(i, false);
        old.clear(i);
    }
    if let Some(o) = owner.as_ref() {
        let m = o.0.clone();
        m.stream(i, p.stats[1].load(Acquire) != 0);
        let ptr = Arc::as_ptr(&m) as *mut Bridge;
        *held = Some(m);
        b.ptr.store(ptr, SeqCst);
        p.bound.store(epoch, SeqCst);
    }
    0
}

#[test]
fn discard_during_copy_and_resume() {
    use super::ring::write;
    let b = unsafe {
        let h = CreateFileMappingW(-1, 0, 4, 0, SIZE as u32, std::ptr::null());
        assert_ne!(h, 0);
        let raw = MapViewOfFile(h, 6, 0, 0, SIZE);
        CloseHandle(h);
        Bridge {
            base: NonNull::new(raw).unwrap(),
            size: SIZE,
            shared: true,
        }
    };
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let consumer = scope.spawn(|| {
            let mut intact = true;
            for j in 1..=101 {
                barrier.wait();
                b.meta(0, 1).swap(1, SeqCst);
                let at = b.h(0, 1).load(Acquire) as usize % WIDE;
                let sample = |k: usize| unsafe { *b.data(0).add((at + k) % WIDE) };
                intact &= sample(0) == j as f32;
                barrier.wait();
                barrier.wait();
                intact &= sample(1) == -(j as f32);
                b.meta(0, 1).store(0, Release);
                barrier.wait();
            }
            intact
        });
        let mut valid = true;
        for j in 1..=101 {
            let mut v = [0.; 960];
            for pair in v.as_chunks_mut::<2>().0 {
                pair.copy_from_slice(&[j as f32, -(j as f32)]);
            }
            for _ in 0..25 {
                write(&b, 0, &v);
            }
            barrier.wait();
            barrier.wait();
            let end = b.h(0, 0).load(Acquire);
            b.clear(0);
            write(&b, 0, &[0.; 960]);
            let state = (b.h(0, 0).load(Acquire), b.h(0, 5).load(Acquire));
            barrier.wait();
            barrier.wait();
            valid &= state == (end, 960 * j);
            write(&b, 0, &v[..2]);
            valid &= b.h(0, 0).load(Acquire) == end + 2;
            b.h(0, 1).store(end + 2, Release);
        }
        assert!(consumer.join().unwrap() && valid);
    });
}

pub struct Mapping(pub(crate) Box<Owner>);
impl Mapping {
    pub fn open(name: &str) -> Option<Self> {
        let wide: Vec<_> = name.encode_utf16().chain([0]).collect();
        if wide.len() != 46 {
            return None;
        }
        let ptr = unsafe { flow_open(wide.as_ptr(), wide.len() as u32) };
        if ptr.is_null() {
            None
        } else {
            Some(Self(unsafe { Box::from_raw(ptr) }))
        }
    }
    pub fn clear(&self, i: u32) {
        flow_clear(&self.0, i)
    }
    pub fn refs(&self) -> u32 {
        flow_refs(&self.0)
    }
}
