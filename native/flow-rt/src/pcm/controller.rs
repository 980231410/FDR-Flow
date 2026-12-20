//! Engine side of the v2 stream. The control thread can observe metadata and
//! change policies. Only the unique EngineIo can read / write audio samples.
use super::{
    bridge::{Bridge, MappingHandle},
    layout::*,
    ring::{write, Reader},
};
use std::{
    io,
    sync::{atomic::Ordering::*, Arc},
};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Transfer {
    pub received: usize,
    pub adjustment: i32,
    pub ready: bool,
}
#[derive(Clone, Copy, Default, Debug)]
pub struct PortInfo {
    pub buffered: usize,
    pub position: i64,
    pub reader: i64,
    pub start: i32,
    pub target: i32,
    pub phase: i32,
    pub previous: i32,
    pub reason: i32,
    pub changed: u64,
    pub recovery_frames: i64,
    pub slew: i64,
}
#[derive(Clone, Copy, Default, Debug)]
pub struct PortHealth {
    pub lost: i64,
    pub shortages: i64,
    pub dropped: i64,
    pub trimmed: i64,
    pub longest: i64,
    pub usb_late_us: i64,
    pub incident: i64,
    pub recovered: i64,
    pub read_after: i64,
    pub minimum: i64,
    pub resumed: bool,
}
struct Shared {
    b: Bridge,
    _handle: MappingHandle,
    name: String,
}
#[derive(Clone)]
pub struct Controller(Arc<Shared>);
pub struct EngineIo {
    ctrl: Controller,
    readers: [Reader; 6],
}
impl Controller {
    pub fn create() -> io::Result<(Self, EngineIo)> {
        #[link(name = "ole32")]
        extern "system" {
            fn CoCreateGuid(id: *mut u128) -> i32;
        }
        let mut id = 0u128;
        if unsafe { CoCreateGuid(&mut id) } < 0 {
            return Err(io::Error::other("Unable to obtain a PCM session id"));
        }
        let name = format!(r"Local\FD.PCM.{id:032x}");
        let (b, h) = Bridge::create(&name)?;
        let ctl = Controller(Arc::new(Shared {
            b,
            _handle: h,
            name,
        }));
        ctl.configure(-10, -20);
        ctl.reoffer();
        Ok((
            ctl.clone(),
            EngineIo {
                ctrl: ctl,
                readers: std::array::from_fn(|_| Reader::default()),
            },
        ))
    }
    pub fn name(&self) -> &str {
        &self.0.name
    }
    pub fn configure(&self, input: i32, record: i32) {
        for i in 0..PORTS {
            let mode = if i < 8 { input } else { record };
            self.0.b.h(i, 3).store(i64::from(mode), Release)
        }
    }
    /// Called only once the previous USB mapping has detached. The DSP will
    /// not publish recording buffers until every metadata token is accepted.
    pub fn reoffer(&self) {
        let b = &self.0.b;
        for i in 0..PORTS {
            b.meta(i, 0).store(OFFER, Release);
            if i >= 8 {
                b.meta(i, 1).store(0, Release);
                b.meta(i, 2).store(0, Release);
            }
        }
    }
    pub fn connected(&self) -> bool {
        (0..PORTS).all(|i| self.accepted(i))
    }
    fn accepted(&self, i: usize) -> bool {
        let b = &self.0.b;
        b.meta(i, 0).load(Acquire) == ACCEPT && b.h(i, 7).load(Acquire) == 1
    }
    pub fn buffered(&self, i: usize) -> usize {
        let b = &self.0.b;
        let start = b.h(i, 1).load(Acquire).max(b.h(i, 2).load(Acquire));
        b.h(i, 0)
            .load(Acquire)
            .saturating_sub(start)
            .clamp(0, WIDE as i64) as usize
    }
    pub fn info(&self, i: usize) -> PortInfo {
        let b = &self.0.b;
        let m = |n| b.meta(i, n).load(Acquire);
        let packed = m(13);
        PortInfo {
            buffered: self.buffered(i),
            position: b.h(i, 1).load(Acquire),
            reader: m(2),
            start: b.h(i, 3).load(Acquire).unsigned_abs() as i32,
            target: m(10) as _,
            phase: (packed & 255) as _,
            previous: ((packed >> 8) & 255) as _,
            reason: ((packed >> 16) & 255) as _,
            changed: m(14) as _,
            recovery_frames: packed >> 24,
            slew: m(15),
        }
    }
    /// Snapshot and reset only per-window counters; cumulative positions remain intact.
    pub fn health(&self, i: usize) -> PortHealth {
        let b = &self.0.b;
        let take = |k| b.meta(i, k).swap(0, AcqRel);
        let get = |k| b.meta(i, k).load(Acquire);
        PortHealth {
            lost: take(3),
            shortages: take(4),
            dropped: b.h(i, 5).swap(0, AcqRel),
            trimmed: take(5),
            longest: take(6),
            usb_late_us: b.h(i, 6).swap(0, AcqRel),
            incident: get(7),
            recovered: get(8),
            read_after: get(9),
            minimum: take(12) - 1,
            resumed: take(11) != 0,
        }
    }
}
impl EngineIo {
    pub fn control(&self) -> &Controller {
        &self.ctrl
    }
    pub fn clear(&mut self, i: usize) {
        self.ctrl.0.b.clear(i)
    }
    pub fn pull(&mut self, i: usize, out: &mut [f32; 960]) -> Transfer {
        out.fill(0.0);
        if i >= 6 || !self.ctrl.accepted(i) {
            return Transfer::default();
        }
        let reader = &mut self.readers[i];
        reader.read(&self.ctrl.0.b, i, 1, out);
        Transfer {
            received: reader.received,
            adjustment: reader.adjustment,
            ready: reader.ready,
        }
    }
    pub fn send(&mut self, bus: usize, block: &[f32; 960]) {
        if bus >= 5 || !self.ctrl.accepted(bus + 8) {
            return;
        }
        let b = &self.ctrl.0.b;
        if b.meta(bus + 8, 2).load(Acquire) >= 0 {
            write(b, bus + 8, block)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::Mapping;
    #[test]
    fn handshake_all_and_reoffer() {
        let (ctl, mut io) = Controller::create().unwrap();
        let name = ctl.name().to_owned();
        assert_eq!(name.len(), 45);
        let mut block = [0.33; 960];
        assert!(!ctl.connected());
        assert_eq!(io.pull(0, &mut block).received, 0);
        assert!(block.iter().all(|x| *x == 0.));
        let host = Mapping::open(&name).unwrap();
        assert!(ctl.connected());
        drop(host);
        ctl.reoffer();
        assert!(!ctl.connected());
        let h = Mapping::open(&name).unwrap();
        assert!(ctl.connected());
        drop(ctl);
        io.send(0, &[0.42; 960]);
        assert_eq!(io.control().buffered(8), 960);
        drop(io);
        drop(h);
        assert!(Mapping::open(&name).is_none());
    }
    #[test]
    fn recording_ownership_and_discard() {
        let (ctl, mut io) = Controller::create().unwrap();
        let _h = Mapping::open(ctl.name()).unwrap();
        let b = &ctl.0.b;
        let mut read = Reader::default();
        let mut out = [0.0; 960];
        let x = [0.4; 960];
        b.stream(9, false);
        io.send(1, &x);
        assert_eq!(ctl.buffered(9), 0);
        b.stream(9, true);
        for _ in 0..3 {
            io.send(1, &x)
        }
        read.read(b, 9, 1, &mut out);
        assert_eq!(out, x);
        assert_eq!(ctl.buffered(9), 1920);
        io.clear(9);
        assert_eq!(ctl.buffered(9), 0);
        for _ in 0..26 {
            io.send(1, &x)
        }
        assert_eq!(ctl.buffered(9), WIDE);
        assert_eq!(ctl.health(9).dropped, 960);
        assert_eq!(ctl.health(9).dropped, 0);
    }
    #[test]
    fn stereo_application_inputs_do_not_cross() {
        let (ctl, mut io) = Controller::create().unwrap();
        let _h = Mapping::open(ctl.name()).unwrap();
        let b = &ctl.0.b;
        let mut out = [0.0; 960];
        for i in 0..6 {
            for _ in 0..4 {
                write(b, i, &[i as f32 + 0.125; 960]);
            }
        }
        for i in 0..6 {
            assert_eq!(io.pull(i, &mut out).received, 960);
            assert!(out.iter().all(|v| *v == i as f32 + 0.125));
        }
        io.clear(0);
        assert_eq!(io.pull(0, &mut out).received, 0);
        write(b, 0, &[1.; 960]);
        assert_eq!(io.pull(0, &mut out).received, 0);
        write(b, 0, &[1.; 960]);
        assert_eq!(io.pull(0, &mut out).received, 960);
        assert_eq!(ctl.buffered(0), 960);
        io.pull(0, &mut out);
        let loss = io.pull(0, &mut out);
        assert!(loss.ready && loss.received == 0);
        assert_eq!(ctl.health(0).lost, 960)
    }
    #[test]
    fn fast_reserve_is_only_for_stable_application_mode() {
        use super::super::queue::Queue;
        fn delta(mode: i64, app: bool) -> i64 {
            let mut q = Queue::default();
            let mut out = [0.; 960];
            assert_eq!(q.take(3840, 960, mode, 0, 24000), 960);
            q.mix_input(|_| 0.4, 3840, &mut out, app);
            for t in 1..=10 {
                let size = if t == 1 { 980 } else { 990 };
                q.take(size, 960, mode, t * 10, 24000);
                q.mix_input(
                    |i| if i % 2 == 0 { 0.25 } else { -0.25 },
                    size,
                    &mut out,
                    app,
                );
                assert!(out.chunks_exact(2).all(|s| s[0] == -s[1]));
            }
            q.slew
        }
        assert!(delta(-30, true) < delta(-30, false));
        assert_eq!(delta(-20, true), delta(-20, false));
    }
}

#[cfg(test)]
mod process_fixture {
    use super::*;
    use std::{
        env,
        io::{BufRead, Write},
        process::{Command, Stdio},
    };
    const KEY: &str = "FDR_TEST_ISOLATED_PCM_MAP";

    #[test]
    fn peer_process() {
        let Ok(name) = env::var(KEY) else { return };
        let b = Bridge::open(&name.encode_utf16().chain([0]).collect::<Vec<_>>())
            .expect("shared mapping");
        let mut rows = std::io::stdin().lock().lines();
        let mut out = std::io::stdout().lock();
        let mut readers: [Reader; 5] = std::array::from_fn(|_| Reader::default());
        for n in 0..96 {
            assert_eq!(rows.next().unwrap().unwrap(), format!("step {n}"));
            for i in 0..6 {
                let marker = 0.1 * (i + 1) as f32;
                let data =
                    std::array::from_fn::<_, 960, _>(|k| if k % 2 == 0 { marker } else { -marker });
                write(&b, i, &data);
            }
            if n > 2 {
                for (j, reader) in readers.iter_mut().enumerate() {
                    let mut block = [0.; 960];
                    reader.read(&b, j + 8, 1, &mut block);
                    assert!(block.iter().all(|v| *v == (j + 1) as f32 / 8.));
                }
            }
            writeln!(out, "ACK={n}").unwrap();
            out.flush().unwrap();
        }
    }
    #[test]
    fn independent_process_bidirectional_ring_wrap() {
        use std::{
            thread,
            time::{Duration, Instant},
        };
        let (ctrl, mut io) = Controller::create().unwrap();
        let mut child = Command::new(env::current_exe().unwrap())
            .env(KEY, ctrl.name())
            .args([
                "--exact",
                "pcm::controller::process_fixture::peer_process",
                "--nocapture",
                "--test-threads=1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let stdout = child.stdout.take().unwrap();
        let pump = thread::spawn(move || {
            for row in std::io::BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
            {
                if let Some((_, v)) = row.split_once("ACK=") {
                    let _ = tx.send(v.parse::<usize>().unwrap());
                }
            }
        });
        let until = Instant::now() + Duration::from_secs(8);
        while !ctrl.connected() && Instant::now() < until {
            thread::sleep(Duration::from_millis(5))
        }
        if !ctrl.connected() {
            let _ = child.kill();
            let _ = child.wait();
            panic!("handshake timed out")
        }
        for n in 0..96 {
            for j in 0..5 {
                io.send(j, &[(j + 1) as f32 / 8.; 960]);
            }
            writeln!(child.stdin.as_mut().unwrap(), "step {n}").unwrap();
            assert_eq!(rx.recv_timeout(Duration::from_secs(4)).unwrap(), n);
            for i in 0..6 {
                let mut dst = [0.; 960];
                let t = io.pull(i, &mut dst);
                if n > 0 {
                    assert_eq!(t.received, 960);
                    let marker = 0.1 * (i + 1) as f32;
                    assert!(dst
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .all(|pair| *pair == [marker, -marker]));
                } else {
                    assert_eq!(t.received, 0);
                }
            }
        }
        assert!(child.wait().unwrap().success());
        pump.join().unwrap();
        for i in 0..13 {
            let h = ctrl.health(i);
            assert_eq!((h.lost, h.dropped, h.shortages), (0, 0, 0));
        }
    }
}
