//! Two independent mic workers. Commands carry PCM copies and a bounded future sequence.
//! Nothing in the clock waits for inference, config loading or worker shutdown.
use crate::{
    runtime::{InputPort, VoiceRequest},
    Block, Fx, Source, SAMPLES,
};
use anyhow::Result;
use crossbeam_channel::{bounded, Receiver, Sender, TrySendError};
use flow_rt::{PcmReader, Priority};
use flow_voice::{Assets, Processor};
use std::{
    sync::{
        atomic::{AtomicU64, Ordering::*},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
const WINDOW: usize = 6;
struct Frame {
    audio: Block,
    fx: Fx,
    deadline: Instant,
    sequence: u64,
    route: u64,
    epoch: u64,
    source: Source,
    started: Instant,
}
impl Frame {
    fn blank() -> Box<Self> {
        Box::new(Self {
            audio: [0.; SAMPLES],
            fx: Fx::default(),
            deadline: Instant::now(),
            sequence: 0,
            route: 0,
            epoch: 0,
            source: Source::default(),
            started: Instant::now(),
        })
    }
}
#[derive(Default)]
struct Counters {
    expired: AtomicU64,
    prepared: AtomicU64,
    completed: AtomicU64,
    skipped: AtomicU64,
    delayed: AtomicU64,
    epoch: AtomicU64,
    peak: AtomicU64,
    peak_dispatch: AtomicU64,
    warning: Mutex<Option<Arc<str>>>,
    tid: AtomicU64,
    task: AtomicU64,
}
#[derive(Clone, Default)]
pub struct WorkerInfo(Arc<Counters>);
#[derive(Default, Clone, Debug)]
pub struct WorkerStats {
    pub prepared: u64,
    pub completed: u64,
    pub expired: u64,
    pub skipped: u64,
    pub delayed: u64,
    pub peak_us: u64,
    pub dispatch_us: u64,
    pub tid: u64,
    pub task: u64,
    pub warning: Option<Arc<str>>,
}
impl WorkerInfo {
    pub fn stats(&self) -> WorkerStats {
        let c = &self.0;
        WorkerStats {
            expired: c.expired.load(Relaxed),
            completed: c.completed.load(Relaxed),
            prepared: c.prepared.load(Relaxed),
            skipped: c.skipped.load(Relaxed),
            delayed: c.delayed.load(Relaxed),
            peak_us: c.peak.swap(0, Relaxed),
            dispatch_us: c.peak_dispatch.swap(0, Relaxed),
            warning: c.warning.lock().unwrap().clone(),
            tid: c.tid.load(Relaxed),
            task: c.task.load(Relaxed),
        }
    }
}
pub struct Microphone {
    reader: PcmReader,
    capture_ms: u32,
    echo_us: Option<Arc<AtomicU64>>,
    send: Option<Sender<Box<Frame>>>,
    receive: Receiver<Box<Frame>>,
    free: [Option<Box<Frame>>; WINDOW],
    ahead: Option<Box<Frame>>,
    epoch: u64,
    first: u64,
    route: u64,
    depth: u8,
    info: WorkerInfo,
    done: Receiver<()>,
    lead: u64,
}
impl Microphone {
    pub fn new(reader: PcmReader, ms: u32, mono: bool, assets: Arc<Assets>) -> Result<Self> {
        Self::open(reader, ms, mono, assets, Duration::ZERO)
    }
    fn open(
        reader: PcmReader,
        ms: u32,
        mono: bool,
        assets: Arc<Assets>,
        test_delay: Duration,
    ) -> Result<Self> {
        let (send, jobs) = bounded::<Box<Frame>>(WINDOW);
        let (tx, receive) = bounded(WINDOW);
        let (fin, done) = bounded(1);
        let info = WorkerInfo::default();
        let counters = info.0.clone();
        thread::Builder::new()
            .name("Flow voice".into())
            .stack_size(4 * 1024 * 1024)
            .spawn(move || {
                let mut last_epoch = 0;
                let mut processor = Processor::new(assets.clone(), mono);
                let priority = Priority::register(|tid, task| {
                    counters.tid.store(tid, Relaxed);
                    counters.task.store(task, Relaxed);
                });
                let mut failure: Option<(bool, bool, bool, bool)> = None;
                let mut had_warning = false;
                while let Ok(mut frame) = jobs.recv() {
                    let key = (
                        frame.fx.ai,
                        frame.fx.strength > 0,
                        frame.fx.quality,
                        frame.fx.echo,
                    );
                    if last_epoch != frame.epoch {
                        failure = None;
                        last_epoch = frame.epoch;
                        processor = Processor::new(assets.clone(), mono);
                        if had_warning || failure.is_some() {
                            *counters.warning.lock().unwrap() = None;
                        }
                        had_warning = false;
                    }
                    counters
                        .peak_dispatch
                        .fetch_max(frame.started.elapsed().as_micros() as u64, Relaxed);
                    let started = Instant::now();
                    if counters.epoch.load(Acquire) != frame.epoch || started > frame.deadline {
                        frame.source.late = true;
                    } else if failure == Some(key) {
                        frame.source.fault = true;
                    } else {
                        if !test_delay.is_zero() {
                            thread::sleep(test_delay)
                        }
                        // Cold creation may exceed a frame. Do not feed expired speech to the model.
                        let result = processor.prepare(&frame.fx).and_then(|_| {
                            if Instant::now() > frame.deadline
                                || counters.epoch.load(Acquire) != frame.epoch
                            {
                                return Ok(None);
                            }
                            processor.process(&frame.fx, &mut frame.audio).map(Some)
                        });
                        match result {
                            Ok(Some(processed)) => {
                                frame.source.effects = processed.times;
                                frame.source.model = processed.delay;
                                frame.source.threshold = processed.threshold;
                                frame.source.processed = true;
                                let warning = processor.warning();
                                if failure.is_some() || warning.is_some() || had_warning {
                                    had_warning = warning.is_some();
                                    *counters.warning.lock().unwrap() = warning;
                                }
                                failure = None;
                            }
                            Ok(None) => frame.source.late = true,
                            Err(e) => {
                                frame.source.fault = true;
                                failure = Some(key);
                                had_warning = true;
                                *counters.warning.lock().unwrap() =
                                    Some(format!("音效处理失败 · {e:#}").into());
                            }
                        }
                    }
                    if Instant::now() > frame.deadline {
                        frame.source.late = true;
                    }
                    if frame.source.fault || frame.source.late {
                        frame.audio.fill(0.)
                    }
                    let total = started.elapsed();
                    counters.peak.fetch_max(total.as_micros() as u64, Relaxed);
                    counters.completed.fetch_add(1, Relaxed);
                    frame.source.other +=
                        (total.as_secs_f64() * 1000. - frame.source.effects.total()).max(0.);
                    if tx.try_send(frame).is_err() {
                        break;
                    }
                }
                drop(priority);
                drop(processor);
                let _ = fin.try_send(());
            })?;
        let mut lane = Self {
            reader,
            capture_ms: ms,
            echo_us: None,
            send: Some(send),
            receive,
            free: std::array::from_fn(|_| Some(Frame::blank())),
            ahead: None,
            epoch: 0,
            first: 0,
            route: 0,
            depth: 0,
            info,
            done,
            lead: 0,
        };
        lane.invalidate();
        Ok(lane)
    }
    pub fn bind_echo_time(&mut self, elapsed: Arc<AtomicU64>) {
        self.echo_us = Some(elapsed)
    }
    fn echo_ms(&self) -> f64 {
        self.echo_us
            .as_ref()
            .map_or(0., |v| v.load(Relaxed) as f64 / 1000.)
    }
    pub fn observer(&self) -> WorkerInfo {
        self.info.clone()
    }
    fn put(&mut self, frame: Box<Frame>) {
        // Fixed pool. A returned frame must have been taken earlier.
        *self
            .free
            .iter_mut()
            .find(|v| v.is_none())
            .expect("invalid mic pool ownership") = Some(frame)
    }
    fn invalidate(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.info.0.epoch.store(self.epoch, Release);
        self.first = 0;
        self.depth = 0;
        self.route = 0;
        if let Some(f) = self.ahead.take() {
            self.put(f)
        }
        while let Ok(f) = self.receive.try_recv() {
            self.put(f)
        }
    }
    fn collect(&mut self, seq: u64) -> Option<Box<Frame>> {
        while let Some(f) = self.ahead.take().or_else(|| self.receive.try_recv().ok()) {
            if f.epoch != self.epoch || f.route != self.route || f.sequence < seq {
                self.info.0.expired.fetch_add(1, Relaxed);
                self.put(f);
                continue;
            }
            if f.sequence == seq {
                return Some(f);
            }
            self.ahead = Some(f);
            break;
        }
        None
    }
}
impl InputPort for Microphone {
    fn queued(&self) -> usize {
        self.reader.queued()
    }
    fn reset(&mut self) {
        self.invalidate();
        self.reader.clear()
    }
    fn prepare(&mut self, r: &VoiceRequest<'_>) {
        let depth = r.depth.min(3);
        if self.first == 0 || self.route != r.route || self.depth != depth {
            self.invalidate();
            self.first = r.sequence + depth as u64;
            self.route = r.route;
            self.depth = depth;
        }
        self.lead = r.lead;
        let Some(mut frame) = self.free.iter_mut().find_map(Option::take) else {
            self.info.0.skipped.fetch_add(1, Relaxed);
            return;
        };
        frame.started = Instant::now();
        frame.epoch = self.epoch;
        frame.route = r.route;
        frame.fx = *r.fx;
        frame.deadline = r.deadline + Duration::from_millis(depth as u64 * 10);
        frame.sequence = r.sequence + depth as u64;
        let transfer = self
            .reader
            .pull(&mut frame.audio, r.mode, unsafe { GetTickCount64() });
        frame.source = Source {
            transfer,
            port: self.reader.info(r.mode),
            capture: self.capture_ms,
            frame: (r.lead + depth as u64 * 10) as f64,
            ..Default::default()
        };
        match self.send.as_ref().unwrap().try_send(frame) {
            Ok(()) => {
                self.info.0.prepared.fetch_add(1, Relaxed);
            }
            Err(TrySendError::Disconnected(f) | TrySendError::Full(f)) => {
                self.put(f);
                self.info.0.skipped.fetch_add(1, Relaxed);
            }
        }
    }
    fn pull(
        &mut self,
        block: &mut Block,
        sequence: u64,
        route: u64,
        params: &Fx,
        mode: i32,
        now: u64,
    ) -> Source {
        if !params.worker() {
            let t = self.reader.pull(block, mode, now);
            return Source {
                effects: flow_voice::EffectTimes {
                    web: self.echo_ms(),
                    ..Default::default()
                },
                transfer: t,
                port: self.reader.info(mode),
                capture: self.capture_ms,
                ..Default::default()
            };
        }
        block.fill(0.);
        if self.route == route && self.first != 0 && sequence >= self.first {
            if let Some(f) = self.collect(sequence) {
                if !f.source.late && !f.source.fault {
                    block.copy_from_slice(&f.audio)
                }
                let mut source = f.source;
                source.effects.web = self.echo_ms();
                self.put(f);
                return source;
            }
            self.info.0.delayed.fetch_add(1, Relaxed);
            return Source {
                late: true,
                frame: (self.lead + self.depth as u64 * 10) as f64,
                ..Default::default()
            };
        }
        Source {
            processed: true,
            frame: (self.lead + self.depth as u64 * 10) as f64,
            ..Default::default()
        }
    }
}
impl Drop for Microphone {
    fn drop(&mut self) {
        self.info.0.epoch.fetch_add(1, Release);
        self.send.take();
        let _ = self.done.recv_timeout(Duration::from_millis(750));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expired_voice_does_not_wait_or_leak() {
        let (mut tx, reader) = flow_rt::pcm_pair();
        let mut m = Microphone::open(
            reader,
            10,
            false,
            Arc::new(Assets::new("missing".into())),
            Duration::from_millis(80),
        )
        .unwrap();
        let fx = Fx {
            mic: true,
            on: true,
            ai: true,
            ..Default::default()
        };
        let mut output = [1.; SAMPLES];
        tx.write(&[0.3; 2880]);
        let begin = Instant::now();
        m.prepare(&VoiceRequest {
            sequence: 1,
            route: 1,
            deadline: begin + Duration::from_millis(50),
            fx: &fx,
            mode: -10,
            depth: 0,
            lead: 5,
        });
        let result = m.pull(&mut output, 1, 1, &fx, -10, 0);
        assert!(begin.elapsed() < Duration::from_millis(40));
        assert!(result.late);
        assert_eq!(output, [0.; SAMPLES]);
        m.reset();
        thread::sleep(Duration::from_millis(105));
        assert_eq!(m.reader.queued(), 0);
        let old = m.pull(&mut output, 2, 2, &fx, -10, 100);
        assert!(!old.late);
        assert_eq!(output, [0.; SAMPLES]);
    }
}
