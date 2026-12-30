//! Control side only. Application preferences are restored while the audio clock and
//! device lease are still valid. The UI can disconnect at any time.
use crate::{devices::Ports, log::Log};
use anyhow::{ensure, Context, Result};
use crossbeam_channel::{bounded, Receiver, Sender};
use flow_contracts::{port_key, Profile, Scan};
use flow_control::{catalog::Catalog, policy::Policy};
use flow_mix::{Blocks, Clock, Meter};
use flow_win::{hub::Hub, now, routes::WindowsPlayback, sessions::Sampler};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering::*},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

#[derive(Default, Clone)]
pub struct View {
    pub meter: Meter,
    pub scan: Arc<Scan>,
    pub error: Arc<str>,
    pub revision: u64,
}
#[derive(Default)]
struct Request {
    state: Arc<Profile>,
    visible: bool,
    retries: Vec<String>,
    solo: Option<(flow_contracts::Audition, u64)>,
}
struct Shared {
    request: Mutex<Request>,
    view: Mutex<View>,
    wake: Sender<()>,
    stop: AtomicBool,
}
pub struct Engine {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<Result<()>>>,
}
#[derive(Clone)]
pub struct Launch {
    pub root: PathBuf,
    pub folder: PathBuf,
    pub state: Arc<Profile>,
    pub visible: bool,
    /// Some(0) observes no other process. For hardware probes only.
    pub scope: Option<u32>,
    pub log: Log,
    pub catalog: Arc<Catalog>,
}
impl Engine {
    pub fn start(config: Launch) -> Result<Self> {
        let (tx, rx) = bounded(1);
        let shared = Arc::new(Shared {
            request: Mutex::new(Request {
                state: config.state.clone(),
                visible: config.visible,
                retries: vec![],
                solo: None,
            }),
            view: Default::default(),
            wake: tx,
            stop: AtomicBool::new(false),
        });
        let thread = shared.clone();
        let worker = thread::Builder::new()
            .name("Flow control".into())
            .stack_size(4 * 1024 * 1024)
            .spawn(move || run(thread, rx, config))?;
        Ok(Self {
            shared,
            worker: Some(worker),
        })
    }
    pub fn view(&self) -> View {
        self.shared.view.lock().unwrap().clone()
    }
    pub fn set(&self, state: Arc<Profile>) {
        self.shared.request.lock().unwrap().state = state;
        let _ = self.shared.wake.try_send(());
    }
    pub fn visible(&self, visible: bool) {
        let mut r = self.shared.request.lock().unwrap();
        r.visible = visible;
        if !visible {
            r.solo = None;
        }
        let _ = self.shared.wake.try_send(());
    }
    pub fn audition(&self, target: Option<flow_contracts::Audition>) {
        let mut r = self.shared.request.lock().unwrap();
        // A stalled or lost UI cannot leave a live monitor in solo.
        r.solo = target.filter(|_| r.visible).map(|a| (a, now() + 800));
        let _ = self.shared.wake.try_send(());
    }
    pub fn retry(&self, key: &str) {
        let mut r = self.shared.request.lock().unwrap();
        if r.retries.len() < 14 && !r.retries.iter().any(|k| k == key) {
            r.retries.push(key.to_string());
            let _ = self.shared.wake.try_send(());
        }
    }
    pub fn request_stop(&self) {
        self.shared.stop.store(true, Release);
        let _ = self.shared.wake.try_send(());
    }
    pub fn finished(&self) -> bool {
        self.worker.as_ref().is_none_or(|t| t.is_finished())
    }
    pub fn finish(&mut self) -> Result<()> {
        self.request_stop();
        if let Some(w) = self.worker.take() {
            w.join()
                .map_err(|_| anyhow::anyhow!("控制线程意外退出"))??
        }
        Ok(())
    }
}
impl Drop for Engine {
    fn drop(&mut self) {
        self.request_stop()
    }
}
#[derive(Default)]
struct Stats {
    seq: i64,
    monitor: u64,
    missed: i64,
    callback_late: i64,
    dropped: i64,
    dsp_late: u64,
    blocks: [Blocks; 8],
    generation: u64,
    work: u64,
    wake: u64,
    worker_late: [u64; 2],
    errors: Vec<String>,
}
impl Stats {
    fn report(&mut self, log: &Log, hub: &Hub, ports: &Ports, m: &Meter) {
        let overdue = m.late.saturating_sub(self.dsp_late);
        if overdue != 0 {
            log.event("render", "late", "", format!("ticks={overdue}"))
        }
        if overdue != 0 || log.trace || self.work > 5000 || self.wake > 5000 {
            log.audio(
                "dsp",
                format!(
                    "wakeUs={} workUs={} allocations={} frees={} ticks={} tid={} mmcss={}",
                    self.wake, self.work, m.allocations, m.frees, m.sequence, m.clock_tid, m.task
                ),
            )
        }
        self.wake = 0;
        self.work = 0;
        self.dsp_late = m.late;
        if m.generation != self.generation {
            self.generation = m.generation;
            self.blocks = Default::default()
        }
        for (i, a) in m.blocks.iter().enumerate() {
            let b = self.blocks[i];
            if a.late != b.late
                || a.missing != b.missing
                || a.state != b.state
                || a.rate_delta != b.rate_delta
            {
                log.audio("block",format!("route={} source={i} seq={}..{} state={} real={} missing={} silence={} correction={} muted={} lateBlocks={} addedMs=0",self.generation,b.sequence+1,a.sequence,a.state,a.real.saturating_sub(b.real),a.missing.saturating_sub(b.missing),a.silence.saturating_sub(b.silence),a.rate_delta-b.rate_delta,a.muted.saturating_sub(b.muted),a.late.saturating_sub(b.late)))
            }
            self.blocks[i] = *a;
        }
        for i in 0..13 {
            let h = hub.controller.health(i);
            if h.lost != 0 || h.dropped != 0 || h.usb_late_us > 5000 || h.resumed || h.trimmed != 0
            {
                let v = hub.controller.info(i);
                log.event("audio","transport",&port_key(i),format!("minQueueMs={} usbLateUs={} missingSamples={} shortages={} overflowSamples={} trimSamples={} reserveMs={} capacityMs=250 readAfterMs={} longestSamples={} shortageAt={} restoredAt={} reader={} startMs={} priorMs={} cause={} changedAt={} phase={} recoveryFrames={} slewFrames={}",
       h.minimum,h.usb_late_us,h.lost,h.shortages,h.dropped,h.trimmed,v.target,h.read_after,h.longest,h.incident,h.recovered,v.reader,v.start,v.previous,v.reason,v.changed,v.phase,v.recovery_frames,v.slew))
            }
        }
        self.errors.clear();
        self.errors.extend(ports.app_voice_warnings());
        for (i, lane, w) in ports.microphones() {
            let stat = lane.stats();
            let cap = w.observer().stats();
            if let Some(warning) = stat.warning {
                self.errors.push(format!("Mic{} · {warning}", i + 1))
            }
            if log.trace || stat.delayed != self.worker_late[i] {
                log.event("audio","voice",&port_key(6+i),format!("workUs={} dispatchUs={} expired={} delayed={} queued={} done={} busy={} tid={} mmcss={} captureFrames={} discontinuities={} dropped={}",stat.peak_us,stat.dispatch_us,stat.expired,stat.delayed,stat.prepared,stat.completed,stat.skipped,stat.tid,stat.task,cap.frames,cap.discontinuities,cap.dropped))
            }
            self.worker_late[i] = stat.delayed;
        }
        if let Some((generation, o)) = ports.monitor() {
            if generation != self.monitor {
                self.monitor = generation;
                self.seq = 0;
                self.missed = 0;
                self.dropped = 0;
                self.callback_late = 0;
            }
            let v = o.stats();
            if self.seq == 0
                || v[10] != self.callback_late
                || v[13] != self.missed
                || v[9] != self.dropped
                || log.wasapi
                || v[3] != 0
            {
                log.audio("monitor",format!("backend=wasapi generation={generation} tid={} mmcss={} hr=0x{:08X} lowHr=0x{:08X} deviceRate={} channels={} periodFrames={} capacityFrames={} playbackMs={} queuedMs={} paddingSamples={} afterFrames={} late={} missingSamples={} droppedTotal={} peakGapMs={} clockHz={} qpcHz={} event={}",
      v[23],v[24],v[3]as u32,v[26]as u32,v[27],v[28],v[6],v[5],v[7]as f64/48.,v[4]as f64/96.,v[2]*2,v[31],v[10]-self.callback_late,(v[13]-self.missed)*2,v[9]*2,v[12],v[25],v[29],v[22]));
            }
            if log.wasapi {
                for seq in (self.seq + 1).max(v[22] - 1023)..=v[22] {
                    if let Some(r) = o.event(seq) {
                        log.audio("wasapi",format!("gen={generation} seq={seq} wake={} begin={} end={} padding={} available={} frames={} valid={} clock={} after={}",r[1],r[2],r[3],r[4],r[5],r[6],r[7],r[8],r[9]))
                    }
                }
            }
            self.seq = v[22];
            self.callback_late = v[10];
            self.missed = v[13];
            self.dropped = v[9];
        }
    }
}
fn run(shared: Arc<Shared>, rx: Receiver<()>, init: Launch) -> Result<()> {
    let log = &init.log;
    let mut sampler = Sampler::new(init.catalog.clone(), init.scope)?;
    let mut policy = Policy::new(
        WindowsPlayback::new()?,
        init.folder.join("playback-restore.json"),
    );
    let (mut hub, io) = Hub::start(&init.root, init.state.clone(), false)?;
    let mut clock = Clock::start(io)?;
    let mut ports = Ports::new(&init.root);
    let mut errors = vec![];
    let result = (|| -> Result<()> {
        let mut state = init.state.clone();
        let mut prior = None;
        let mut previous_apps = vec![];
        let mut samples = vec![];
        let mut next_report = now() + 1000;
        let mut next_memory = now() + 10_000;
        let mut next_route = 0;
        let mut next_scan = 0;
        let mut first_ready = None;
        let mut meter = Meter::default();
        let mut stats = Stats::default();
        let mut dirty = true;
        let mut update = true;
        let mut need_route = true;
        let mut notices = vec![];
        let mut last_error = String::new();

        let mut visible = init.visible;
        let mut solo = None;
        let mut last_scan = Arc::new(Scan::default());
        let mut view_version = 0;
        loop {
            let time = now();
            {
                let mut r = shared.request.lock().unwrap();
                if !Arc::ptr_eq(&r.state, &state) {
                    let other = &r.state;
                    need_route |= state.fallback != other.fallback
                        || state.monitor != other.monitor
                        || state.priority != other.priority
                        || state.rule_edits != other.rule_edits
                        || state.rules != other.rules
                        || state
                            .speakers
                            .iter()
                            .zip(&other.speakers)
                            .any(|(a, b)| a.active() != b.active());
                    if state.windows_input != other.windows_input
                        || state.windows_output != other.windows_output
                        || state.default_revision != other.default_revision
                        || state.fast_start != other.fast_start
                        || state.priority != other.priority
                        || state.monitor != other.monitor
                        || state.device_layout() != other.device_layout()
                        || state.buffers != other.buffers
                    {
                        hub.update(other.clone());
                    }
                    state = r.state.clone();
                    dirty = true;
                    update = true;
                }
                let requested = r
                    .solo
                    .filter(|(a, until)| {
                        r.visible && time < *until && state.speakers[a.input].active()
                    })
                    .map(|(a, _)| a);
                if solo != requested {
                    solo = requested;
                    ports.audition = solo;
                    dirty = true;
                }
                for retry in r.retries.drain(..) {
                    hub.retry(&retry)
                }
                if visible != r.visible {
                    visible = r.visible;
                    update = true;
                }
            }
            if shared.stop.load(Acquire) {
                break;
            }
            ensure!(
                !clock.stopped() && !hub.done(),
                "音频时钟或设备管理线程已停止"
            );
            let snapshot = hub.snapshot();
            let host_change = prior
                .as_ref()
                .is_none_or(|old| !Arc::ptr_eq(old, &snapshot));
            if host_change {
                dirty = true;
                need_route = true;
                update = true;
                prior = Some(snapshot.clone())
            }
            if snapshot.connected && first_ready.is_none() {
                first_ready = Some(time)
            }
            if let Some(m) = clock.latest() {
                stats.work = stats.work.max(m.cpu_us);
                stats.wake = stats.wake.max(m.wake_us);
                meter = m;
                shared.view.lock().unwrap().meter = m;
            }
            let device_error;
            match sampler.refresh(host_change) {
                Ok(changed) => {
                    if changed {
                        dirty = true;
                        need_route = true;
                        update = true
                    }
                    device_error = None;
                }
                Err(e) => {
                    device_error = Some(format!("音频设备扫描失败 · {e:#}"));
                    update = true
                }
            }
            sampler.sample(time, &mut samples);
            if samples != previous_apps {
                std::mem::swap(&mut previous_apps, &mut samples);
                dirty = true;
                need_route = true;
                update = true;
            }
            if ports.sync(
                &mut clock,
                &state,
                &sampler.devices,
                &snapshot.ports,
                snapshot.pid,
                dirty,
                &init.catalog,
                &previous_apps,
            )? {
                dirty = false
            }
            if time >= next_route {
                need_route = true
            }
            // Hold the initial assignment until enumeration has settled. A missing
            // virtual target is never treated as a request to reroute to a different bus.
            if need_route
                && init.scope != Some(0)
                && snapshot.connected
                && first_ready.is_some_and(|first| snapshot.ready() || time >= first + 700)
            {
                let live_count = previous_apps.len();
                sampler.prime(&state, &mut previous_apps, time);
                notices = match policy.reconcile(
                    &init.catalog,
                    &state,
                    &sampler.devices,
                    &snapshot.ports,
                    &previous_apps,
                    time,
                ) {
                    Ok(v) => v,
                    Err(e) => vec![format!("应用分流暂停 · {e:#}")],
                };
                update = true;
                previous_apps.truncate(live_count);
                need_route = false;
                next_route = time
                    + if policy.checking() || !notices.is_empty() {
                        400
                    } else {
                        3000
                    };
                for event in policy.events.drain(..) {
                    log.event("routing", "stream", "", &event);
                }
                if let Some(deadline) = policy.next_rebind(time) {
                    next_route = next_route.min(deadline);
                }
            }
            // Control-thread diagnostics only. Keep no history in the audio engine.
            if time >= next_memory {
                next_memory = time + 15 * 60 * 1000;
                if let Some((private, ws)) = flow_win::process::memory_bytes() {
                    log.event(
                        "memory",
                        "sample",
                        "",
                        format!(
                            "privateKiB={} workingSetKiB={} readers={} sessions={} audible={}",
                            private / 1024,
                            ws / 1024,
                            sampler.readers(),
                            previous_apps.len(),
                            previous_apps.iter().filter(|a| a.audible).count()
                        ),
                    );
                }
            }
            if time >= next_report {
                ports.maintain_voice();
                stats.report(log, &hub, &ports, &meter);
                next_report = time + 1000;
                update = true;
            }
            if update || time >= next_scan {
                let mut cards = if visible {
                    sampler
                        .history
                        .cards(&init.catalog, &state, time, &policy.mismatches)
                } else {
                    vec![]
                };
                for card in &mut cards {
                    if let Some(actual) = policy.actual.get(&card.name) {
                        card.actual.clone_from(actual);
                    }
                }
                let mut problems = Vec::new();
                if let Some(e) = &device_error {
                    problems.push(e.clone())
                }
                if !snapshot.error.is_empty() {
                    problems.push(snapshot.error.clone())
                }
                for port in &snapshot.ports {
                    if !port.error.is_empty() && !problems.contains(&port.error) {
                        problems.push(format!("{} · {}", port.name, port.error))
                    }
                }
                problems.extend(ports.errors.iter().cloned());
                problems.extend(notices.iter().cloned());
                problems.extend(stats.errors.iter().cloned());
                let error = problems.join(" / ");
                if last_error != error {
                    log.event(
                        "routing",
                        if error.is_empty() {
                            "recovered"
                        } else {
                            "failed"
                        },
                        "",
                        &error,
                    )
                }
                if last_scan.ports != snapshot.ports
                    || last_scan.devices != sampler.devices
                    || last_scan.apps != cards
                    || last_error != error
                    || view_version == 0
                {
                    last_scan = Arc::new(Scan {
                        devices: sampler.devices.clone(),
                        ports: snapshot.ports.clone(),
                        apps: cards,
                    });
                    last_error = error;
                    view_version += 1;
                    let mut v = shared.view.lock().unwrap();
                    v.scan = last_scan.clone();
                    v.error = last_error.as_str().into();
                    v.revision = view_version;
                }
                update = false;
                next_scan = time + if visible { 125 } else { 1000 };
            }
            let _ = rx.recv_timeout(Duration::from_millis(if dirty || ports.pending() {
                10
            } else {
                32
            }));
        }
        Ok(())
    })();
    if let Err(e) = result {
        errors.push(format!("{e:#}"))
    }
    // Do not release the endpoint lease until per-app preferences and all readers are finished.
    if init.scope != Some(0) {
        for retry in 0..2 {
            let restored = policy
                .restore(now())
                .unwrap_or_else(|e| vec![format!("{e:#}")]);
            if restored.is_empty() {
                break;
            }
            if retry == 1 {
                errors.extend(restored)
            }
        }
    }
    if let Err(e) = clock.shutdown() {
        errors.push(format!("{e:#}"))
    }
    drop(ports);
    let end = hub.finish().context("释放音频设备")?;
    log.event(
        "shutdown",
        "release",
        "",
        format!(
            "pid={} disabled={} retained={}",
            end.pid, end.disabled, end.retained
        ),
    );
    if !end.error.is_empty() {
        errors.push(end.error)
    }
    if !errors.is_empty() {
        let msg = errors.join(" / ");
        log.event("restore", "failed", "", &msg);
        anyhow::bail!(msg)
    }
    Ok(())
}
