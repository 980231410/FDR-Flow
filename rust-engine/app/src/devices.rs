//! Asynchronous device opening. Only complete graph snapshots reach the mix thread.
use crate::echo::{EchoStats, EndpointEcho};
use anyhow::{anyhow, Result};
use crossbeam_channel::{bounded, Receiver, TryRecvError};
use flow_contracts::{Device, PortStatus, Profile, MIXES};
use flow_mix::{Clock, Graph, Microphone, Patch, Swap, WorkerInfo};
use flow_rt::{Playback, PlaybackInfo};
use flow_voice::Assets;
use flow_win::{
    now,
    stream::{Capture, Mirror, Worker},
};
use std::{path::Path, sync::Arc, thread};

#[derive(Clone, Debug, Eq, PartialEq)]
struct Request {
    id: String,
    mode: i32,
    echo: Option<String>,
}
enum Open {
    Monitor(Playback),
    Capture(Capture, EchoStats),
    Mirror(Mirror),
}
enum Live {
    Monitor(PlaybackInfo),
    Capture(Worker, WorkerInfo),
    Mirror(Worker),
}
impl Live {
    fn failed(&self) -> bool {
        match self {
            Self::Monitor(info) => info.stopped(),
            Self::Mirror(w) | Self::Capture(w, _) => w.observer().stopped(),
        }
    }
    fn reason(&self) -> String {
        match self {
            Self::Monitor(p) => format!("WASAPI 监听已中断 (0x{:08X})", p.stats()[3] as u32),
            Self::Mirror(w) | Self::Capture(w, _) => {
                w.observer().error().unwrap_or("音频设备已中断").to_string()
            }
        }
    }
}
struct Opening {
    request: Request,
    started: u64,
    rx: Receiver<Result<Open>>,
}
#[derive(Default)]
struct Port {
    requested: Option<Request>,
    current: Option<Live>,
    opening: Option<Opening>,
    retry: u64,
    error: String,
    generation: u64,
}
impl Port {
    fn retire(&mut self, index: usize, patch: &mut Patch) {
        if self.current.take().is_some() {
            match index {
                0 => patch.output = Swap::Set(None),
                1 | 2 => patch.inputs[index - 1] = Swap::Set(None),
                3 | 4 => patch.mirrors[index - 3] = Swap::Set(None),
                _ => patch.buses[index - 5] = Swap::Set(None),
            }
            self.generation = self.generation.wrapping_add(1);
        }
    }
    fn bind(
        &mut self,
        index: usize,
        o: Open,
        patch: &mut Patch,
        assets: &Arc<Assets>,
    ) -> Result<()> {
        self.current = Some(match o {
            Open::Monitor(p) => {
                let info = p.observer();
                patch.output = Swap::Set(Some(p));
                Live::Monitor(info)
            }
            Open::Capture(c, timing) => {
                let mut lane = Microphone::new(
                    c.reader,
                    c.format.requested,
                    c.format.channels == 1,
                    assets.clone(),
                )?;
                lane.bind_echo_time(timing.cost_us);
                let info = lane.observer();
                patch.inputs[index - 1] = Swap::Set(Some(Box::new(lane)));
                Live::Capture(c.worker, info)
            }
            Open::Mirror(m) => {
                if index >= 5 {
                    patch.buses[index - 5] = Swap::Set(Some(m.writer));
                } else {
                    patch.mirrors[index - 3] = Swap::Set(Some(m.writer));
                }
                Live::Mirror(m.worker)
            }
        });
        self.generation = self.generation.wrapping_add(1);
        self.error.clear();
        Ok(())
    }
    fn update(
        &mut self,
        index: usize,
        wanted: Option<Request>,
        patch: &mut Patch,
        assets: &Arc<Assets>,
        time: u64,
        initial: flow_voice::Fx,
    ) -> bool {
        let mut dirty = false;
        if self.requested != wanted {
            let keep = matches!((&self.requested,&wanted,&self.current),(Some(a),Some(b),Some(Live::Monitor(p))) if a.id==b.id&&p.accepts(b.mode));
            if !keep {
                self.retire(index, patch)
            }
            self.opening = None;
            self.requested = wanted.clone();
            self.retry = 0;
            self.error.clear();
            dirty = true;
        }
        let Some(request) = wanted else { return dirty };
        let mut override_ms = 0i32;
        if let Some(live) = self.current.as_ref().filter(|p| p.failed()) {
            if let Live::Monitor(info) = live {
                if request.mode < 0 {
                    override_ms = info.stats()[32] as i32
                }
            }
            if override_ms == 0 {
                self.error = live.reason();
                self.retry = time + 1000
            }
            self.retire(index, patch);
            dirty = true;
        }
        if let Some(task) = &self.opening {
            let res = match task.rx.try_recv() {
                Ok(v) => Some(v),
                Err(TryRecvError::Disconnected) => Some(Err(anyhow!("设备线程意外结束"))),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = res {
                let op = self.opening.take().unwrap();
                if op.request == request {
                    if let Err(e) = result.and_then(|v| self.bind(index, v, patch, assets)) {
                        self.error = format!("音频设备打开失败 · {e:#}");
                        self.retry = time + 2000;
                    }
                    dirty = true;
                }
            } else if time.saturating_sub(task.started) > 3000 {
                self.error = "音频设备没有响应，请检查连接".into()
            }
        }
        if self.current.is_none() && self.opening.is_none() && time >= self.retry {
            let (tx, rx) = bounded(1);
            let r = request.clone();
            let warm = assets.clone();
            let op = thread::Builder::new()
                .name("Flow open device".into())
                .spawn(move || {
                    let v = match index {
                        0 => Playback::open(
                            &r.id,
                            if override_ms > 0 {
                                -override_ms
                            } else {
                                r.mode
                            },
                        )
                        .map(Open::Monitor)
                        .map_err(|hr| anyhow!("原生监听错误 0x{hr:08X}")),
                        1 | 2 => warm.prewarm(&initial).and_then(|_| {
                            let stats = EchoStats::default();
                            let observers = stats.clone();
                            let c = Capture::open_processed(
                                r.id,
                                r.mode.unsigned_abs(),
                                r.mode < 0,
                                move || {
                                    if let Some(id) = r.echo {
                                        let echo = EndpointEcho::open(&id, &warm, observers)
                                            .map_err(|e| anyhow!("无法采集所选外放设备 · {e:#}"))?;
                                        Ok(Some(Box::new(echo)))
                                    } else {
                                        Ok(None)
                                    }
                                },
                            )?;
                            Ok(Open::Capture(c, stats))
                        }),
                        3 | 4 => Mirror::open(r.id).map(Open::Mirror),
                        _ => Mirror::open_bus(r.id).map(Open::Mirror),
                    };
                    let _ = tx.send(v);
                });
            match op {
                Ok(_) => {
                    self.opening = Some(Opening {
                        request,
                        started: time,
                        rx,
                    })
                }
                Err(e) => {
                    self.error = e.to_string();
                    self.retry = time + 2000
                }
            }
        }
        dirty
    }
}
pub struct Ports {
    pub audition: Option<flow_contracts::Audition>,
    ports: [Port; 11],
    sessions: crate::managed::Sessions,
    managed: bool,
    assets: Arc<Assets>,
    software: [Option<WorkerInfo>; 6],
    next: u64,
    graph: Graph,
    configured: bool,
    ready: [bool; 13],
    pub errors: Vec<String>,
    host_pid: u32,
}
impl Ports {
    pub fn new(root: &Path) -> Self {
        Self {
            ports: Default::default(),
            sessions: Default::default(),
            managed: false,
            assets: Arc::new(Assets::new(root.to_owned())),
            software: Default::default(),
            next: 0,
            graph: Graph::default(),
            configured: false,
            ready: [false; 13],
            errors: Vec::new(),
            host_pid: 0,
            audition: None,
        }
    }
    pub fn maintain_voice(&self) {
        self.assets.retire_unused(std::time::Instant::now());
    }
    pub fn app_voice_warnings(&self) -> impl Iterator<Item = String> + '_ {
        self.software.iter().enumerate().filter_map(|(i, s)| {
            s.as_ref()?
                .stats()
                .warning
                .map(|w| format!("{} · {w}", flow_contracts::INPUTS[i]))
        })
    }
    pub fn monitor(&self) -> Option<(u64, &PlaybackInfo)> {
        match &self.ports[0].current {
            Some(Live::Monitor(p)) => Some((self.ports[0].generation, p)),
            _ => None,
        }
    }
    pub fn microphones(&self) -> impl Iterator<Item = (usize, &WorkerInfo, &Worker)> {
        self.ports[1..3].iter().enumerate().filter_map(|(i, p)| {
            if let Some(Live::Capture(w, v)) = &p.current {
                Some((i, v, w))
            } else {
                None
            }
        })
    }
    pub fn pending(&self) -> bool {
        self.ports
            .iter()
            .any(|p| p.opening.is_some() || p.retry > 0)
    }
    pub fn sync(
        &mut self,
        clock: &mut Clock,
        p: &Profile,
        devices: &[Device],
        ports: &[PortStatus],
        pid: u32,
        changed: bool,
        catalog: &flow_control::catalog::Catalog,
        apps: &[flow_control::catalog::Session],
    ) -> Result<bool> {
        if !clock.ready() {
            return Ok(false);
        }
        let time = now();
        if !changed && !self.pending() && time < self.next {
            return Ok(true);
        }
        self.next = time + 400;
        let mut update = changed || !self.configured || pid != self.host_pid;
        self.errors.clear();
        let mut wanted: [Option<Request>; 11] = Default::default();
        let mut ready = Graph::ready(ports);
        for i in 0..13 {
            if !ready[i] {
                continue;
            }
            if !devices
                .iter()
                .any(|d| d.id == ports[i].id && d.input == (i >= 8) && d.r#virtual)
            {
                ready[i] = false
            }
        }
        if Graph::monitoring(p) || self.audition.is_some() {
            if let Some(d) = p.output(devices) {
                wanted[0] = Some(Request {
                    id: d.id.clone(),
                    mode: p.buffers.playback_mode(),
                    echo: None,
                })
            } else {
                self.errors.push("监听设备已断开".into())
            }
        }
        for i in 6..8 {
            let s = &p.speakers[i];
            let send = p
                .mixes
                .iter()
                .enumerate()
                .any(|(j, b)| b.enabled && s.sends.contains_key(MIXES[j]));
            if !s.active() || !send && !s.mirror && !self.audition.is_some_and(|a| a.input == i) {
                continue;
            }
            if devices.iter().any(|d| d.id == s.device && d.physical_mic()) {
                if i == 7 && wanted[1].as_ref().is_some_and(|r| r.id == s.device) {
                    self.errors.push("两路麦克风不能选择同一设备".into());
                    continue;
                }
                let echo = p.echo_output(i, devices).map(|d| d.id.clone());
                if s.fx && s.echo && echo.is_none() {
                    self.errors.push(format!(
                        "{} · 回声消除暂停，所选外放设备已断开",
                        s.device_name
                    ));
                }
                wanted[i - 5] = Some(Request {
                    echo,
                    id: s.device.clone(),
                    mode: p.buffers.capture.mode(10),
                });
            } else {
                self.errors.push(format!("{} · 已断开", s.device_name))
            }
            if s.mirror && ready[i] {
                wanted[i - 3] = Some(Request {
                    id: ports[i].id.clone(),
                    mode: 30,
                    echo: None,
                })
            }
        }
        let mut patch = Patch::default();
        let input = ports
            .get(13)
            .filter(|d| d.key == "input:managed" && d.wanted != Some(false));
        let managed = input.is_some();
        patch.managed = managed;
        let sink = input.filter(|d| d.enabled && !d.busy && !d.id.is_empty() && d.error.is_empty());
        update |= managed != self.managed;
        if managed {
            for i in 0..6 {
                if ready[i] && p.speakers[i].active() {
                    wanted[i + 5] = Some(Request {
                        id: ports[i].id.clone(),
                        mode: 10,
                        echo: None,
                    });
                }
            }
        }
        let sessions_changed = self.sessions.sync(
            &mut patch,
            p,
            catalog,
            apps,
            sink.map(|s| s.id.as_str()),
            time,
            &mut self.errors,
        );
        update |= sessions_changed;
        let mut bindings = false;
        for (i, (slot, request)) in self.ports.iter_mut().zip(wanted).enumerate() {
            let fx = if (1..=2).contains(&i) {
                flow_voice::Fx::from(p.speakers[5 + i].as_ref())
            } else {
                flow_voice::Fx::default()
            };
            let ok = slot.update(i, request, &mut patch, &self.assets, time, fx);
            if slot.current.is_some() {
                slot.retry = 0
            }
            update |= ok;
            bindings |= ok;
            if !slot.error.is_empty() {
                self.errors.push(slot.error.clone())
            }
        }
        let observed = ready;
        update |= observed != self.ready;
        if !update {
            return Ok(true);
        }
        for i in 6..8 {
            ready[i] &= self.ports[i - 3].current.is_some();
        }
        let mut source = [u64::from(pid); 8];
        for i in 6..8 {
            let port = &self.ports[i - 5];
            source[i] = if port.current.is_some() {
                port.generation
            } else {
                0
            }
        }
        let output = if self.ports[0].current.is_some() {
            self.ports[0].generation
        } else {
            0
        };
        let mut g = Graph::compile(p, ready, source, output, self.graph.generation);
        if managed {
            for i in 0..6 {
                if ready[i] && p.speakers[i].active() {
                    g.rows[i].active = true;
                    g.rows[i].mirror = true;
                }
            }
        }
        g.audition(self.audition, p, ready);
        let topology = !self.configured
            || g.virtual_out != self.graph.virtual_out
            || g.playback_generation != self.graph.playback_generation
            || g.listen != self.graph.listen
            || g.rows.iter().zip(self.graph.rows).any(|(a, b)| {
                a.active != b.active || a.generation != b.generation || a.mirror != b.mirror
            });
        if topology {
            g.generation += 1
        }
        if !self.configured
            || g != self.graph
            || bindings
            || sessions_changed
            || managed != self.managed
        {
            let mut software = self.software.clone();
            for (i, slot) in software.iter_mut().enumerate() {
                let row = &g.rows[i];
                if row.needed() && row.fx.worker() {
                    if slot.is_none()
                        || self.graph.rows[i].generation != row.generation
                        || managed != self.managed
                    {
                        let worker = Box::new(Microphone::software(self.assets.clone())?);
                        *slot = Some(worker.observer());
                        patch.software[i] = Swap::Set(Some(worker));
                    }
                } else if slot.take().is_some() {
                    patch.software[i] = Swap::Set(None);
                }
            }
            patch.graph = g;
            clock.publish(Box::new(patch))?;
            self.managed = managed;
            self.software = software;
            self.graph = g;
            self.configured = true;
        }
        self.ready = observed;
        self.host_pid = pid;
        Ok(true)
    }
}
