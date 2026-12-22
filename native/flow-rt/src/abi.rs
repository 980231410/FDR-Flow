use crate::usb::{io::Handle, port};
use std::{
    net::TcpListener,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicU64, Ordering::*},
        Mutex,
    },
};
const ABI: u32 = 0x10002;
pub type Callback = unsafe extern "C" fn(u64, u64, u32, u32, *mut u8, u32, u64) -> i32;
#[repr(C)]
pub struct Init {
    size: u32,
    version: u32,
    number: u32,
    timeout: u32,
    generation: u64,
    info: *const u8,
    len: u32,
    direct: u32,
}
pub struct Port {
    pub stop: Handle,
    pub(crate) storage: crate::usb::pool::Switch,
    pub timeout: u32,
    pub info: Vec<u8>,
    pub desc: Vec<Vec<u8>>,
    pub generation: u64,
    pub number: u32,
    listener: Mutex<Option<TcpListener>>,
    pub stats: [AtomicU64; 32],
    pub mapping: crate::pcm::bridge::Binding,
    pub direct: bool,
    pub bound: AtomicU64,
    halt: AtomicU64,
}
impl Port {
    pub fn set(&self, i: usize, v: u64) {
        self.stats[i].store(v, Release)
    }
    pub fn peak(&self, i: usize, v: u64) {
        self.stats[i].fetch_max(v, Relaxed);
    }
    pub fn inc(&self, i: usize) {
        self.stats[i].fetch_add(1, Relaxed);
    }
    pub fn stopped(&self) -> bool {
        self.halt.load(Acquire) != 0
    }
}
#[no_mangle]
pub extern "C" fn flow_version() -> u32 {
    ABI
}
#[no_mangle]
pub unsafe extern "C" fn flow_create(init: *const Init, port: *mut u32) -> *mut Port {
    catch_unwind(|| {
        let i = init.as_ref()?;
        if port.is_null()
            || i.size != std::mem::size_of::<Init>() as u32
            || i.version != ABI
            || !(1..=14).contains(&i.number)
            || i.len < 320
            || i.len > 4096
            || i.info.is_null()
        {
            return None;
        }
        let b = std::slice::from_raw_parts(i.info, i.len as usize);
        let mut desc = vec![];
        let mut rest = &b[320..];
        for _ in 0..7 {
            let n = u16::from_le_bytes(rest.get(..2)?.try_into().ok()?) as usize;
            desc.push(rest.get(2..2 + n)?.to_vec());
            rest = &rest[2 + n..];
        }
        if !rest.is_empty() {
            return None;
        }
        let l = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).ok()?;
        *port = l.local_addr().ok()?.port() as u32;
        Some(Box::into_raw(Box::new(Port {
            stop: Handle::event().ok()?,
            storage: crate::usb::pool::Switch::new(true).ok()?,
            timeout: i.timeout,
            number: i.number,
            generation: i.generation,
            info: b[..320].to_vec(),
            desc,
            listener: Mutex::new(Some(l)),
            mapping: Default::default(),
            direct: i.direct == 1,
            stats: std::array::from_fn(|_| AtomicU64::new(0)),
            bound: AtomicU64::new(0),
            halt: AtomicU64::new(0),
        })))
    })
    .ok()
    .flatten()
    .unwrap_or(std::ptr::null_mut())
}
#[no_mangle]
pub unsafe extern "C" fn flow_run(p: &Port, cb: Callback) -> i32 {
    let code = catch_unwind(AssertUnwindSafe(|| {
        let Some(l) = p.listener.lock().unwrap().take() else {
            return 2;
        };
        match port::serve(p, l, cb) {
            Ok(()) => 0,
            Err(_) if p.stopped() => 0,
            Err(e) => e.raw_os_error().unwrap_or(match e.kind() {
                std::io::ErrorKind::InvalidData => 4,
                std::io::ErrorKind::OutOfMemory => 5,
                std::io::ErrorKind::TimedOut => 6,
                _ => 7,
            }),
        }
    }))
    .unwrap_or(-1);
    p.mapping.access(p, p.bound.load(Acquire), |b| {
        b.stream(p.number as usize - 1, false)
    });
    p.set(0, 0);
    p.set(1, 0);
    p.set(2, 0);
    code
}
#[no_mangle]
pub extern "C" fn flow_bind(p: &Port, epoch: u64) {
    if !p.direct {
        p.bound.store(epoch, Release)
    }
}
#[no_mangle]
pub unsafe extern "C" fn flow_stats(p: &Port, out: *mut u64, len: u32, reset: u32) -> i32 {
    if len != 32 || out.is_null() {
        return 4;
    }
    for (i, v) in p.stats.iter().enumerate() {
        *out.add(i) = if reset != 0 && (4..16).contains(&i) {
            v.swap(0, AcqRel)
        } else {
            v.load(Acquire)
        }
    }
    0
}
#[no_mangle]
pub extern "C" fn flow_stop(p: &Port) {
    p.halt.store(1, Release);
    p.stop.set()
}
#[no_mangle]
pub unsafe extern "C" fn flow_destroy(p: *mut Port) {
    if !p.is_null() {
        drop(Box::from_raw(p))
    }
}

// Safe, in-process API for the Windows host. The C ABI continues to serve the
// engine's interoperability tests without requiring a second USB implementation.
pub struct NativePort(Box<Port>);
impl NativePort {
    pub fn create(number: u32, generation: u64, info: &[u8]) -> Option<(Self, u16)> {
        if info.len() > 4096 {
            return None;
        }
        let init = Init {
            size: std::mem::size_of::<Init>() as u32,
            version: ABI,
            number,
            timeout: 310_000,
            generation,
            info: info.as_ptr(),
            len: info.len() as u32,
            direct: 1,
        };
        let mut tcp = 0;
        let raw = unsafe { flow_create(&init, &mut tcp) };
        if raw.is_null() {
            return None;
        }
        let mut port = unsafe { Box::from_raw(raw) };
        port.storage = crate::usb::pool::Switch::new(false).ok()?;
        Some((Self(port), tcp as u16))
    }
    pub fn run(&self) -> i32 {
        unsafe extern "C" fn unused(
            _: u64,
            _: u64,
            _: u32,
            _: u32,
            _: *mut u8,
            _: u32,
            _: u64,
        ) -> i32 {
            -1
        }
        unsafe { flow_run(&self.0, unused) }
    }
    pub fn stop(&self) {
        flow_stop(&self.0)
    }
    pub fn stats(&self, reset: bool) -> [u64; 32] {
        let mut out = [0; 32];
        unsafe {
            flow_stats(&self.0, out.as_mut_ptr(), 32, reset as u32);
        }
        out
    }
    pub fn prepare(&self, enabled: bool) -> bool {
        self.0.storage.request(enabled)
    }
    pub fn bind(&self, map: Option<&crate::pcm::bridge::Mapping>, epoch: u64) -> bool {
        unsafe {
            crate::pcm::bridge::flow_attach(&self.0, map.map_or(std::ptr::null(), |m| &*m.0), epoch)
                == 0
        }
    }
}
