//! Independent voice workers for microphones and software channels. Commands carry PCM copies and a bounded future sequence.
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
    reader: Option<PcmReader>,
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
        Self::open(Some(reader), ms, mono, assets, Duration::ZERO)
    }
    pub fn software(assets: Arc<Assets>) -> Result<Self> {
        Self::open(None, 0, false, assets, Duration::ZERO)
    }
    fn open(
        reader: Option<PcmReader>,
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
                loop {
                    let mut frame = match jobs.recv_timeout(Duration::from_secs(1)) {
                        Ok(f) => f,
                        Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                        Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                            // Bypassing the worker stops new jobs. Release its model Arc
                            // even if the physical capture itself remains connected.
                            if last_epoch != counters.epoch.load(Acquire) {
                                processor = Processor::new(assets.clone(), mono);
                                last_epoch = counters.epoch.load(Acquire);
                                failure = None;
                                had_warning = false;
                                *counters.warning.lock().unwrap() = None;
                            }
                            continue;
                        }
                    };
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
impl Microphone {
    pub(crate) fn process_software(
        &mut self,
        block: &mut Block,
        source: Source,
        r: &VoiceRequest<'_>,
        now: u64,
    ) -> Source {
        self.submit(r, Some((block, source)));
        self.pull(block, r.sequence, r.route, r.fx, r.mode, now)
    }
    fn submit(&mut self, r: &VoiceRequest<'_>, software: Option<(&Block, Source)>) {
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
        if let Some((data, source)) = software {
            frame.audio.copy_from_slice(data);
            frame.source = Source {
                frame: source.frame.max(5.) + depth as f64 * 10.,
                ..source
            };
        } else {
            let reader = self.reader.as_mut().expect("capture input");
            let transfer = reader.pull(&mut frame.audio, r.mode, unsafe { GetTickCount64() });
            frame.source = Source {
                transfer,
                port: reader.info(r.mode),
                capture: self.capture_ms,
                frame: (r.lead + depth as u64 * 10) as f64,
                ..Default::default()
            };
        }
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
}
impl InputPort for Microphone {
    fn queued(&self) -> usize {
        self.reader.as_ref().map_or(0, |r| r.queued())
    }
    fn reset(&mut self) {
        self.invalidate();
        if let Some(r) = &mut self.reader {
            r.clear()
        }
    }
    fn prepare(&mut self, r: &VoiceRequest<'_>) {
        self.submit(r, None)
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
            let web = self.echo_ms();
            let reader = self.reader.as_mut().expect("capture input");
            let t = reader.pull(block, mode, now);
            return Source {
                effects: flow_voice::EffectTimes {
                    web,
                    ..Default::default()
                },
                transfer: t,
                port: reader.info(mode),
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
            Some(reader),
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
        assert_eq!(m.queued(), 0);
        let old = m.pull(&mut output, 2, 2, &fx, -10, 100);
        assert!(!old.late);
        assert_eq!(output, [0.; SAMPLES]);
    }
}

#[cfg(test)]
mod full_rack {
    use super::*;
    use crate::{Graph, Matrix};
    use flow_contracts::{Profile, SendLevel, MIXES};
    #[test]
    #[ignore = "real voice models, generated PCM, no audio devices"]
    fn combined_eight_channel_rack() {
        // Run on the normal render stack size. This exercises the two real
        // capture queues and six application frame queues without a device.
        thread::Builder::new()
            .stack_size(6 * 1024 * 1024)
            .spawn(|| {
                let assets = Arc::new(Assets::new(
                    std::env::var_os("FLOW_TEST_PACKAGE").unwrap().into(),
                ));
                let mut p = Profile::default();
                for m in &mut p.mixes {
                    m.enabled = true;
                }
                for i in 0..8 {
                    let row = p.speaker_mut(i);
                    row.enabled = true;
                    row.fx = true;
                    row.ai = true;
                    row.gate = true;
                    row.strength = 65;
                    row.threshold = -55;
                    row.eq = true;
                    row.smart_volume = true;
                    row.smart_strength = 15;
                    row.denoise_mode = if i % 2 == 0 { "performance" } else { "quality" }.into();
                    row.device = if i >= 6 {
                        format!("mic{i}")
                    } else {
                        String::new()
                    };
                    row.rack.intensity = 7;
                    for k in 0..5 {
                        row.rack.set_step(k, 3);
                    }
                    row.sends.clear();
                    for id in MIXES {
                        row.sends.insert(id.into(), SendLevel::default());
                    }
                }
                let g = Graph::offline(&p);
                let mut matrix = Matrix::default();
                matrix.transition(&g);
                let mut workers = Vec::new();
                let mut feeds = Vec::new();
                for (i, row) in g.rows.iter().enumerate() {
                    assert!(
                        row.needed()
                            && row.fx.worker()
                            && row.fx.gate
                            && row.fx.smart_strength == 15
                            && row.fx.effects.iter().all(|&v| v > 0)
                    );
                    assets.prewarm(&row.fx).unwrap();
                    let w = if i < 6 {
                        Microphone::software(assets.clone()).unwrap()
                    } else {
                        let (mut tx, rx) = flow_rt::pcm_pair();
                        for _ in 0..4 {
                            tx.write(&[0.03; SAMPLES]);
                        }
                        feeds.push(tx);
                        Microphone::new(rx, 10, true, assets.clone()).unwrap()
                    };
                    workers.push(w);
                }
                let mut active = [0; 8];
                let mut late = [0; 8];
                let mut observed = [false; 8];
                let mut timer = Instant::now();
                for k in 0..320 {
                    matrix.begin();
                    for i in 0..8 {
                        let fx = &g.rows[i].fx;
                        let r = VoiceRequest {
                            fx,
                            sequence: matrix.meter.sequence,
                            route: g.rows[i].generation,
                            deadline: Instant::now(),
                            depth: 2,
                            mode: -10,
                            lead: 5,
                        };
                        let mut b = std::array::from_fn(|j| {
                            let ch = if j % 2 == 0 { 1. } else { 0.78 };
                            ((k * 480 + j / 2) as f32 * (0.029 + i as f32 * 0.013)).sin()
                                * 0.12
                                * ch
                        });
                        let src = if i < 6 {
                            workers[i].process_software(
                                &mut b,
                                Source::default(),
                                &r,
                                k as u64 * 10,
                            )
                        } else {
                            feeds[i - 6].write(&b);
                            workers[i].prepare(&r);
                            workers[i].pull(&mut b, r.sequence, r.route, fx, r.mode, k as u64 * 10)
                        };
                        if k > 35 {
                            assert!(!src.fault, "worker {i} fault");
                            if src.late {
                                late[i] += 1;
                            }
                            if src.effects.denoise > 0.
                                && src.effects.gate > 0.
                                && src.effects.eq > 0.
                            {
                                observed[i] = true;
                            }
                        }
                        matrix.rows[i] = b;
                        matrix.input(i, src);
                    }
                    matrix.render(&g, k as u64 * 10);
                    for (i, buf) in matrix.rows.iter().enumerate() {
                        assert!(buf.iter().all(|x| x.is_finite() && x.abs() < 0.892));
                        if buf.iter().any(|x| x.abs() > 0.000001) {
                            active[i] += 1;
                        }
                    }
                    assert!(matrix
                        .outputs
                        .iter()
                        .all(|b| b.iter().all(|x| x.is_finite() && x.abs() < 0.892)));
                    timer += Duration::from_millis(10);
                    thread::sleep(timer.saturating_duration_since(Instant::now()));
                }
                println!(
                    "8 channels nonzero={active:?} lateAfterWarmup={late:?} stages={observed:?}"
                );
                assert!(active.iter().all(|n| *n > 200) && observed.iter().all(|x| *x));
                assert!(late.iter().all(|n| *n < 8));
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
