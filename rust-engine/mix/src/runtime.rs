//! A single outstanding patch is handed back to the control thread for destruction.
//! No Arc finalizers, device opens, model loading or file I/O run on the mix clock.
use crate::{
    clock::{Schedule, Timer, PERIOD},
    *,
};
use anyhow::Result;
use crossbeam_channel::{bounded, Receiver, Sender, TrySendError};
use flow_rt::{AllocationWatch, EngineIo, PcmWriter, Playback, Priority};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering::*},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
pub trait InputPort: Send {
    fn queued(&self) -> usize;
    fn reset(&mut self);
    fn prepare(&mut self, _request: &VoiceRequest<'_>) {}
    fn pull(
        &mut self,
        block: &mut Block,
        sequence: u64,
        route: u64,
        params: &Fx,
        mode: i32,
        now: u64,
    ) -> Source;
}
pub struct VoiceRequest<'a> {
    pub sequence: u64,
    pub route: u64,
    pub deadline: Instant,
    pub fx: &'a Fx,
    pub mode: i32,
    pub depth: u8,
    pub lead: u64,
}
#[derive(Default)]
pub enum Swap<T> {
    #[default]
    Keep,
    Set(Option<T>),
}
impl<T> Swap<T> {
    pub(crate) fn apply(&mut self, slot: &mut Option<T>) -> bool {
        if let Self::Set(next) = self {
            std::mem::swap(slot, next);
            true
        } else {
            false
        }
    }
}
#[derive(Default)]
pub struct Patch {
    pub graph: Graph,
    pub smart: [Swap<flow_voice::SmartVolume>; 8],
    pub plates: [Swap<flow_voice::Plate>; 8],
    pub output: Swap<Playback>,
    pub inputs: [Swap<Box<dyn InputPort>>; 2],
    pub software: [Swap<Box<Microphone>>; 6],
    pub mirrors: [Swap<PcmWriter>; 2],
    pub managed: bool,
    pub sessions: [Swap<managed::ManagedInput>; managed::CAPACITY],
    pub buses: [Swap<PcmWriter>; 6],
}
pub struct Clock {
    tx: Sender<Box<Patch>>,
    retired: Receiver<Box<Patch>>,
    events: Receiver<Meter>,
    worker: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    outstanding: bool,
    smart_sources: [Option<u64>; 8],
    plate_sources: [Option<u64>; 8],
}
impl Clock {
    pub fn start(io: EngineIo) -> Result<Self> {
        let (tx, rx) = bounded(1);
        let (release, retired) = bounded(1);
        let (report, events) = bounded(4);
        let stop = Arc::new(AtomicBool::new(false));
        let token = stop.clone();
        let worker = thread::Builder::new()
            .name("Flow DSP".into())
            .stack_size(4 * 1024 * 1024)
            .spawn(move || {
                let mut core = Render::new(io);
                core.run(token, rx, release, report);
            })?;
        Ok(Self {
            tx,
            retired,
            events,
            worker: Some(worker),
            stop,
            outstanding: false,
            smart_sources: [None; 8],
            plate_sources: [None; 8],
        })
    }
    pub fn ready(&mut self) -> bool {
        if self.outstanding && self.retired.try_recv().is_ok() {
            self.outstanding = false
        }
        !self.outstanding
    }
    pub fn publish(&mut self, mut p: Box<Patch>) -> Result<()> {
        anyhow::ensure!(self.ready(), "音频图更新尚未完成");
        let sources = p.graph.smart_sources();
        p.smart = Matrix::prepare_states(self.smart_sources, sources);
        let plates = p.graph.plate_sources();
        p.plates = Matrix::prepare_states(self.plate_sources, plates);
        self.tx
            .try_send(p)
            .map_err(|_| anyhow::anyhow!("音频时钟已停止"))?;
        self.smart_sources = sources;
        self.plate_sources = plates;
        self.outstanding = true;
        Ok(())
    }
    pub fn latest(&self) -> Option<Meter> {
        self.events.try_iter().last()
    }
    pub fn stopped(&self) -> bool {
        self.worker.as_ref().is_none_or(|w| w.is_finished())
    }
    pub fn shutdown(&mut self) -> Result<()> {
        self.stop.store(true, Release);
        if let Some(w) = self.worker.take() {
            w.join().map_err(|_| anyhow::anyhow!("混音线程异常退出"))?;
        }
        while self.retired.try_recv().is_ok() {}
        Ok(())
    }
}
impl Drop for Clock {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}
struct Render {
    io: EngineIo,
    matrix: Matrix,
    graph: Graph,
    monitor: Option<Playback>,
    inputs: [Option<Box<dyn InputPort>>; 2],
    software: [Option<Box<Microphone>>; 6],
    mirrors: [Option<PcmWriter>; 2],
    managed: bool,
    sessions: [Option<managed::ManagedInput>; managed::CAPACITY],
    buses: [Option<PcmWriter>; 6],
}
impl Render {
    fn new(io: EngineIo) -> Self {
        Self {
            io,
            matrix: Matrix::default(),
            graph: Graph::default(),
            monitor: None,
            inputs: Default::default(),
            software: Default::default(),
            mirrors: Default::default(),
            managed: false,
            sessions: Default::default(),
            buses: Default::default(),
        }
    }
    fn apply(&mut self, patch: &mut Patch) {
        let g = &patch.graph;
        let prior = &self.graph;
        self.managed = patch.managed;
        for (change, slot) in patch.sessions.iter_mut().zip(&mut self.sessions) {
            change.apply(slot);
        }
        for (change, slot) in patch.buses.iter_mut().zip(&mut self.buses) {
            change.apply(slot);
        }
        let changed = patch.output.apply(&mut self.monitor);
        if let Some(output) = &mut self.monitor {
            if prior.listen != g.listen
                || changed
                || prior.solo.map(|a| a.input) != g.solo.map(|a| a.input)
            {
                output.clear()
            }
            if changed || prior.monitor_queue != g.monitor_queue || prior.playback != g.playback {
                output.control(g.monitor_queue, g.playback)
            }
        }
        for i in 0..6 {
            patch.software[i].apply(&mut self.software[i]);
            if prior.rows[i].active != g.rows[i].active
                || prior.rows[i].generation != g.rows[i].generation
            {
                self.io.clear(i)
            }
        }
        for j in 0..5 {
            if prior.virtual_out[j] != g.virtual_out[j] {
                self.io.clear(j + 8)
            }
        }
        for i in 0..2 {
            let old = &prior.rows[i + 6];
            let new = &g.rows[i + 6];
            let swapped = patch.inputs[i].apply(&mut self.inputs[i]);
            if let Some(input) = &mut self.inputs[i] {
                if swapped
                    || old.needed() != new.needed()
                    || old.fx.worker() != new.fx.worker()
                    || old.fx.echo != new.fx.echo
                {
                    input.reset()
                }
            }
            let swapped = patch.mirrors[i].apply(&mut self.mirrors[i]);
            if swapped || old.mirror != new.mirror {
                if let Some(tx) = &mut self.mirrors[i] {
                    tx.clear()
                }
            }
        }
        self.matrix
            .transition_prepared(g, &mut patch.smart, &mut patch.plates);
        self.graph = *g;
    }
    fn runway(&self) -> bool {
        self.graph.rows.iter().enumerate().any(|(i, r)| {
            r.needed()
                && if i < 6 {
                    self.io.control().buffered(i) >= 2880
                } else {
                    self.inputs[i - 6]
                        .as_ref()
                        .is_some_and(|p| p.queued() >= 2880)
                }
        })
    }
    fn prepare(&mut self, timer: &Timer, due: Instant) {
        let mut has_voice = false;
        let mut lead = 9;
        for (i, src) in self.inputs.iter().enumerate() {
            let r = &self.graph.rows[i + 6];
            if !r.needed() || !r.fx.worker() {
                continue;
            }
            if let Some(p) = src {
                has_voice = true;
                if p.queued() < 960 {
                    lead = 5
                }
            }
        }
        if !has_voice {
            return;
        }
        timer.until(due - Duration::from_millis(lead));
        for (i, src) in self.inputs.iter_mut().enumerate() {
            let r = &self.graph.rows[i + 6];
            if r.needed() && r.fx.worker() {
                if let Some(input) = src {
                    input.prepare(&VoiceRequest {
                        sequence: self.matrix.meter.sequence + 1,
                        route: r.generation,
                        deadline: due,
                        fx: &r.fx,
                        mode: self.graph.mic_queue,
                        depth: self.graph.worker_depth,
                        lead,
                    })
                }
            }
        }
    }
    fn tick(&mut self, now: u64) {
        let g = &self.graph;
        self.matrix.begin();
        if self.managed {
            let mut scratch = [0.; SAMPLES];
            for input in self.sessions.iter_mut().flatten() {
                input.mix(&mut self.matrix, &mut scratch, now);
            }
        }
        for (i, r) in g.rows.iter().enumerate() {
            if !r.active || (self.managed && i < 6) {
                continue;
            }
            let start = Instant::now();
            let mut source = if i < 6 {
                let transfer = self.io.pull(i, &mut self.matrix.rows[i]);
                Source {
                    transfer,
                    port: self.io.control().info(i),
                    ..Default::default()
                }
            } else if let Some(port) = &mut self.inputs[i - 6] {
                port.pull(
                    &mut self.matrix.rows[i],
                    self.matrix.meter.sequence,
                    r.generation,
                    &r.fx,
                    g.mic_queue,
                    now,
                )
            } else {
                Source::default()
            };
            source.other += flow_voice::ms(start);
            self.matrix.input(i, source);
        }
        // The bus is already mixed from its process streams. Submit it once;
        // all sends and OS mirrors share the same completed frame.
        for (i, lane) in self.software.iter_mut().enumerate() {
            let row = &g.rows[i];
            if !row.needed() || !row.fx.worker() {
                continue;
            }
            if let Some(lane) = lane {
                let req = VoiceRequest {
                    sequence: self.matrix.meter.sequence,
                    route: row.generation,
                    deadline: Instant::now(),
                    fx: &row.fx,
                    mode: 0,
                    depth: g.worker_depth.max(1),
                    lead: 5,
                };
                let source = lane.process_software(
                    &mut self.matrix.rows[i],
                    self.matrix.source[i],
                    &req,
                    now,
                );
                self.matrix.input(i, source);
            }
        }
        self.matrix.render(g, now);
        if self.managed {
            for (i, sink) in self.buses.iter_mut().enumerate() {
                if let Some(sink) = sink {
                    sink.write(&self.matrix.rows[i]);
                }
            }
        }
        if self.matrix.telemetry_due() {
            let out = std::array::from_fn(|j| self.io.control().info(8 + j));
            let stats = self.monitor.as_ref().map(Playback::stats);
            self.matrix.latency(g, now, out, stats.as_ref())
        }
        for j in 0..5 {
            if g.virtual_out[j] {
                self.io.send(j, &self.matrix.outputs[j]);
            }
        }
        for i in 0..2 {
            if g.rows[i + 6].mirror {
                if let Some(tx) = &mut self.mirrors[i] {
                    tx.write(&self.matrix.rows[i + 6]);
                }
            }
        }
        if let Some(p) = &mut self.monitor {
            if g.listen.is_some() || g.solo.is_some() {
                p.write(&self.matrix.last_playback)
            }
        }
    }
    fn run(
        &mut self,
        stop: Arc<AtomicBool>,
        rx: Receiver<Box<Patch>>,
        tx: Sender<Box<Patch>>,
        report: Sender<Meter>,
    ) {
        let timer = Timer::open();
        let info = std::cell::Cell::new((0u64, 0u64));
        let _priority = Priority::register(|tid, task| info.set((tid, task)));
        let scheduling = info.get();
        self.matrix.meter.clock_tid = scheduling.0;
        self.matrix.meter.task = scheduling.1;
        let mut clock = Schedule::new(Instant::now() + PERIOD);
        let mut watch = AllocationWatch::start();
        let mut high = 0;
        let mut work = 0;
        while !stop.load(Acquire) {
            if let Ok(mut patch) = rx.try_recv() {
                self.apply(&mut patch);
                if let Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) =
                    tx.try_send(patch)
                {
                    break;
                }
            }
            self.prepare(&timer, clock.due);
            timer.until(clock.due);
            if stop.load(Acquire) {
                break;
            }
            let start = Instant::now();
            let late = start.saturating_duration_since(clock.due) >= PERIOD;
            let gap = clock.step(
                start,
                late && self.runway(),
                self.monitor.as_ref().is_none_or(|p| p.queued() < 3840),
            );
            if late {
                self.matrix.meter.late += 1;
            }
            high = high.max(gap.as_micros() as u64);
            self.tick(unsafe { GetTickCount64() });
            work = work.max(start.elapsed().as_micros() as u64);
            let m = &mut self.matrix.meter;
            if m.sequence.is_multiple_of(5) {
                m.cpu_us = work;
                m.wake_us = high;
                (m.allocations, m.frees) = watch.sample();
                if report.try_send(*m).is_ok() {
                    work = 0;
                    high = 0
                }
            }
        }
    }
}
