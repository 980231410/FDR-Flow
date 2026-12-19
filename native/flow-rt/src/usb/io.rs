use crate::abi::Port;
use std::{
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    os::windows::io::AsRawSocket,
    time::{Duration, Instant},
};
type H = isize;
#[link(name = "kernel32")]
extern "system" {
    fn CreateEventW(a: usize, manual: i32, state: i32, name: usize) -> H;
    fn SetEvent(h: H) -> i32;
    fn CreateWaitableTimerExW(a: usize, n: usize, flags: u32, access: u32) -> H;
    fn SetWaitableTimer(h: H, t: *const i64, p: i32, f: usize, a: usize, r: i32) -> i32;
    fn CloseHandle(h: H) -> i32;
    fn WaitForMultipleObjects(n: u32, s: *const H, all: i32, timeout: u32) -> u32;
    fn GetCurrentThreadId() -> u32;
}
#[link(name = "ws2_32")]
extern "system" {
    fn WSAEventSelect(s: usize, event: H, mask: i32) -> i32;
    fn WSAEnumNetworkEvents(s: usize, event: H, events: *mut i32) -> i32;
}
#[link(name = "avrt")]
extern "system" {
    fn AvSetMmThreadCharacteristicsW(task: *const u16, index: *mut u32) -> H;
    fn AvRevertMmThreadCharacteristics(h: H) -> i32;
}
pub struct Handle(pub H);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
fn checked(h: H) -> io::Result<Handle> {
    if h == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(Handle(h))
    }
}
impl Handle {
    pub fn auto_event() -> io::Result<Self> {
        unsafe { checked(CreateEventW(0, 0, 0, 0)) }
    }
    pub fn event() -> io::Result<Self> {
        unsafe { checked(CreateEventW(0, 1, 0, 0)) }
    }
    pub fn set(&self) {
        unsafe {
            SetEvent(self.0);
        }
    }
}
pub struct Priority(H);
impl Priority {
    pub fn enter(p: &Port) -> Self {
        Self::register(|tid, task| {
            p.set(16, tid);
            p.set(17, task)
        })
    }
    pub fn register(report: impl Fn(u64, u64)) -> Self {
        unsafe {
            let tid = GetCurrentThreadId() as u64;
            report(tid, 0);
            for (i, name) in ["Pro Audio", "Audio"].iter().enumerate() {
                let mut task = [0u16; 10];
                for (dst, src) in task.iter_mut().zip(name.encode_utf16()) {
                    *dst = src;
                }
                let h = AvSetMmThreadCharacteristicsW(task.as_ptr(), &mut 0);
                if h != 0 {
                    report(tid, 1 + i as u64);
                    return Self(h);
                }
            }
            Self(0)
        }
    }
}
impl Drop for Priority {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                AvRevertMmThreadCharacteristics(self.0);
            }
        }
    }
}
pub struct Wake {
    net: Handle,
    timer: Handle,
}
impl Wake {
    pub fn new() -> io::Result<Self> {
        let timer = unsafe {
            checked(CreateWaitableTimerExW(0, 0, 2, 0x1f0003))
                .or_else(|_| checked(CreateWaitableTimerExW(0, 0, 0, 0x1f0003)))?
        };
        Ok(Self {
            net: Handle::event()?,
            timer,
        })
    }
    pub fn arm(&self, s: &impl AsRawSocket, listener: bool) -> io::Result<()> {
        if unsafe {
            WSAEventSelect(
                s.as_raw_socket() as usize,
                self.net.0,
                if listener { 8 } else { 1 | 2 | 32 },
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    pub fn wait(&self, s: &impl AsRawSocket, p: &Port, us: Option<u64>) -> io::Result<()> {
        let handles = [p.stop.0, self.net.0, p.storage.event.0, self.timer.0];
        unsafe {
            if let Some(t) = us {
                let due = -((t.clamp(1, 310_000_000) * 10) as i64);
                if SetWaitableTimer(self.timer.0, &due, 0, 0, 0, 0) == 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            match WaitForMultipleObjects(
                if us.is_some() { 4 } else { 3 },
                handles.as_ptr(),
                0,
                u32::MAX,
            ) {
                0 => Err(io::ErrorKind::ConnectionAborted.into()),
                1 => {
                    let mut ev = [0; 11];
                    if WSAEnumNetworkEvents(s.as_raw_socket() as usize, self.net.0, ev.as_mut_ptr())
                        != 0
                    {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                }
                2 | 3 => Ok(()),
                _ => Err(io::Error::last_os_error()),
            }
        }
    }
}
pub fn accept(l: TcpListener, p: &Port) -> io::Result<(TcpStream, Wake)> {
    let w = Wake::new()?;
    w.arm(&l, true)?;
    let start = Instant::now();
    while !p.stopped() && start.elapsed() < Duration::from_millis(p.timeout as u64) {
        let (mut s, _) = match l.accept() {
            Ok(x) => x,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                w.wait(&l, p, Some(500_000))?;
                continue;
            }
            Err(e) => return Err(e),
        };
        let io = Wake::new()?;
        io.arm(&s, false)?;
        s.set_nodelay(true)?;
        let mut h = [0; 40];
        let mut read = 0;
        let begin = Instant::now();
        while read < 40 && !p.stopped() && begin.elapsed() < Duration::from_millis(2500) {
            match s.read(&mut h[read..]) {
                Ok(0) => break,
                Ok(n) => read += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => io.wait(&s, p, Some(100_000))?,
                Err(_) => break,
            }
        }
        if read != 40 || h[..4] != [1, 17, 128, 3] || h[8..] != p.info[264..296] {
            continue;
        }
        drop(l);
        let mut at = 0;
        while at < 320 && !p.stopped() {
            match s.write(&p.info[at..]) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => at += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => io.wait(&s, p, Some(100_000))?,
                Err(e) => return Err(e),
            }
        }
        return Ok((s, io));
    }
    Err(io::ErrorKind::TimedOut.into())
}
