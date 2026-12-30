//! A single named pipe owns the layout. Attach & visibility workers never
//! own an audio mapping and only return results to the control thread.
use crate::{
    audio::{self, Audio},
    defaults::Defaults,
    imports::Imports,
    pipe::{Pipe, Server},
    usb::{Launch, Unit},
    *,
};
use flow_rt::Mapping;
use std::{
    sync::{
        atomic::{AtomicU8, Ordering::*},
        Arc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod};
type Task<T> = JoinHandle<Result<T>>;
fn spawn<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<Task<T>> {
    Ok(thread::Builder::new().stack_size(512 * 1024).spawn(f)?)
}
fn join<T>(job: Task<T>) -> Result<T> {
    job.join().map_err(|_| "设备操作线程异常退出")?
}
#[derive(Default)]
struct Slot {
    unit: Option<Unit>,
    attaching: Option<Task<Unit>>,
    confirming: Option<Task<bool>>,
    stage: Arc<AtomicU8>,
    check: bool,
    cooling: bool,
    attempts: u8,
    retry: u64,
}
impl Slot {
    fn pending(&self) -> bool {
        self.attaching.is_some() || self.confirming.is_some()
    }
}
struct Timer(bool);
impl Timer {
    fn begin() -> Self {
        Self(unsafe { timeBeginPeriod(1) } == 0)
    }
}
impl Drop for Timer {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                timeEndPeriod(1);
            }
        }
    }
}
// Each visibility operation waits on a control-thread permit. Hand off
// directly to the next waiter instead of waiting for the next mixer poll.
#[derive(Default)]
struct Confirmations {
    busy: Mutex<usize>,
    available: std::sync::Condvar,
}
struct Ticket<'a>(&'a Confirmations);
impl Confirmations {
    fn acquire(&self) -> Ticket<'_> {
        let mut count = self
            .available
            .wait_while(self.busy.lock().unwrap(), |n| *n >= 4)
            .unwrap();
        *count += 1;
        Ticket(self)
    }
}
impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        *self.0.busy.lock().unwrap() -= 1;
        self.0.available.notify_one();
    }
}
struct Host {
    confirmations: Arc<Confirmations>,
    launch: Arc<Launch>,
    imports: Arc<Imports>,
    recovered: bool,
    slots: [Slot; N],
    status: [Status; N],
    layout: [DeviceRequest; N],
    audio: Option<Audio>,
    defaults: Option<[Defaults; 2]>,
    map: Option<Mapping>,
    timer: Option<Timer>,
    priority: Vec<String>,
    prepare: bool,
    retain: bool,
    generation: u64,
    guard: u64,
    next_guard: u64,
    next_default: u64,
    next_report: u64,
    issue: String,
}
impl Host {
    fn new(session: u32) -> Self {
        Self {
            launch: Arc::default(),
            confirmations: Arc::default(),
            imports: Arc::new(Imports::new(session)),
            recovered: false,
            slots: Default::default(),
            status: Default::default(),
            layout: Default::default(),
            audio: None,
            defaults: None,
            map: None,
            timer: None,
            priority: vec![],
            prepare: false,
            retain: true,
            generation: 0,
            guard: 0,
            next_guard: 0,
            next_default: 0,
            next_report: 0,
            issue: String::new(),
        }
    }
    fn open(&mut self, name: &str, prepare: bool) -> Result<()> {
        let map = Mapping::open(name).ok_or("PCM 映射名称、大小或版本不兼容")?;
        if !self.recovered {
            self.imports.recover()?;
            self.recovered = true;
        }
        let a = Audio::new(!prepare)?;
        let mut defaults = [Defaults::new(&a, false), Defaults::new(&a, true)];
        if !prepare {
            for d in &mut defaults {
                if let Err(e) = d.restore(&a, None) {
                    log("defaults", "restore-failed", "", e.to_string(), None)
                }
            }
        }
        self.audio = Some(a);
        self.defaults = Some(defaults);
        self.prepare = prepare;
        self.priority.clear();
        self.issue.clear();
        self.next_default = 0;
        for (i, s) in self.slots.iter_mut().enumerate() {
            s.check = true;
            s.attempts = 0;
            s.retry = 0;
            if i < 13 {
                map.clear(i as u32);
            }
        }
        self.map = Some(map);
        self.timer = Some(Timer::begin());
        self.generation += 1;
        log("pcm", "open", "", "rust-pcm-v2", None);
        Ok(())
    }
    fn step(&mut self, i: usize) -> Result<()> {
        let a = self.audio.as_ref().unwrap();
        let req = &self.layout[i];
        let active = self.map.is_some();
        let enable = active && req.enabled && !self.prepare;
        let slot = &mut self.slots[i];
        let st = &mut self.status[i];
        st.wanted = enable;
        if let Some(job) = &slot.attaching {
            if !job.is_finished() {
                st.stage = ["waiting", "release", "connect", "enumerate"]
                    [slot.stage.load(Acquire) as usize]
                    .into();
                return Ok(());
            }
            slot.unit = Some(join(slot.attaching.take().unwrap())?);
            slot.check = true;
        }
        if let Some(job) = &slot.confirming {
            if !job.is_finished() {
                return Ok(());
            }
            let confirmed = join(slot.confirming.take().unwrap())?;
            slot.check = confirmed != enable;
            if let Some(u) = slot.unit.as_mut() {
                u.enabled = confirmed
            }
        }
        if slot.unit.as_ref().is_some_and(Unit::dead) {
            slot.unit.take();
            slot.check = true;
            st.id.clear();
        }
        if slot.unit.is_none() {
            if !active {
                return Ok(());
            }
            let launch = self.launch.clone();
            let imports = self.imports.clone();
            let stage = slot.stage.clone();
            stage.store(0, Release);
            let name = req.name.clone();
            slot.attaching = Some(spawn(move || {
                Unit::attach(i, &name, enable, &imports, &launch, &stage)
            })?);
            *st = Status {
                key: req.key.clone(),
                name: req.name.clone(),
                busy: true,
                stage: "waiting".into(),
                wanted: enable,
                ..Default::default()
            };
            return Ok(());
        }
        let u = slot.unit.as_mut().unwrap();
        let fresh = st.id != u.id;
        if fresh {
            if matches!(i, 6 | 7) {
                // Cosmetic migration must never take down a working audio device.
                if let Err(e) = a.migrate_mic_model(&u.id, i) {
                    log("endpoint", "model-name", &u.id, format!("{e}"), None);
                }
            }
            st.id = u.id.clone();
            slot.check = true;
        }
        if fresh || st.name != req.name || slot.attempts > 0 || slot.check && !st.busy {
            if a.name(&u.id).as_deref() != Ok(&req.name) {
                audio::rename(&u.id, &req.name)?;
            }
            st.name = req.name.clone();
            st.key = req.key.clone();
        }
        if slot.check && !enable && a.enabled(&u.id)? == Some(false) {
            slot.check = false;
            u.enabled = false;
            st.busy = true;
        }
        if slot.check || u.enabled != enable {
            st.busy = true;
            st.stage = "confirm".into();
            st.error.clear();
            st.retryable = false;
            if !enable {
                u.bind(None)?;
                if let Some(map) = &self.map {
                    map.clear(i as u32)
                }
            } else {
                slot.cooling = false;
                if !u.storage(true) {
                    return Ok(());
                }
            }
            let gate = self.confirmations.clone();
            let id = u.id.clone();
            slot.confirming = Some(spawn(move || {
                let _ticket = gate.acquire();
                let a = Audio::new(false)?;
                if a.enabled(&id)? != Some(enable) {
                    a.visibility(&id, enable)?;
                    let start = now();
                    while a.enabled(&id)? != Some(enable) {
                        if now() - start > 1800 {
                            return Err("Windows 未完成设备状态切换".into());
                        }
                        thread::sleep(Duration::from_millis(30));
                    }
                }
                Ok(enable)
            })?);
            self.guard = now() + 2500;
            return Ok(());
        }
        if !enable && (st.busy || slot.cooling) {
            slot.cooling = !u.storage(false);
        }
        if enable {
            // Process-loopback mode: application speakers are write-only. Never feed
            // their OBS mirror back into the shared mixer.
            let bus_only = i < 6 && self.layout[13].enabled;
            u.bind(self.map.as_ref().filter(|_| !bus_only))?;
        }
        if st.busy {
            if fresh || st.enabled != enable || std::env::var_os("FD_STARTUP_TRACE").is_some() {
                log("endpoint", "ready", &st.key, &u.id, None);
            }
            self.guard = now() + 2500;
        }
        slot.attempts = 0;
        slot.retry = 0;
        st.enabled = enable;
        st.busy = false;
        st.error.clear();
        st.stage.clear();
        st.retryable = false;
        Ok(())
    }
    fn refresh(&mut self) {
        if self.audio.is_none() {
            return;
        }
        let before = self.generation;
        for desired in [true, false] {
            for i in 0..N {
                let enable = self.map.is_some() && !self.prepare && self.layout[i].enabled;
                if enable != desired {
                    continue;
                }
                let s = &self.slots[i];
                let old = &self.status[i];
                if !s.pending() && old.wanted == enable && old.name == self.layout[i].name {
                    if now() < s.retry {
                        continue;
                    }
                    if !s.cooling
                        && !s.check
                        && !old.busy
                        && old.error.is_empty()
                        && old.enabled == enable
                        && s.unit.as_ref().is_some_and(|u| !u.dead())
                    {
                        continue;
                    }
                }
                if self.map.is_none() && !s.pending() && s.unit.is_none() {
                    continue;
                }
                let old = self.status[i].clone();
                if let Err(e) = self.step(i) {
                    let s = &mut self.slots[i];
                    let st = &mut self.status[i];
                    s.attempts = s.attempts.saturating_add(1);
                    s.retry = if s.attempts > 2 {
                        u64::MAX
                    } else {
                        now() + 3000
                    };
                    st.busy = false;
                    st.retryable = s.attempts > 2;
                    st.wanted = enable;
                    st.name = self.layout[i].name.clone();
                    st.stage = if st.retryable { "failed" } else { "backoff" }.into();
                    st.error = e.to_string();
                    if s.unit.is_none() {
                        st.enabled = false;
                    }
                    log("connect", "failed", &st.key, &st.error, None);
                }
                if self.status[i] != old {
                    self.generation += 1
                }
            }
        }
        let a = self.audio.as_ref().unwrap();
        let defaults = self.defaults.as_mut().unwrap();
        let changed = before != self.generation;
        if now() < self.guard && (changed || now() >= self.next_guard) {
            for d in defaults.iter_mut() {
                d.guard(a, &self.status)
            }
            self.next_guard = now() + 200;
        }
        if self.map.is_none() || self.prepare {
            return;
        }
        if now() >= self.next_report {
            for u in self.slots.iter().filter_map(|s| s.unit.as_ref()) {
                u.report()
            }
            self.next_report = now() + 1000;
        }
        if (a.changed() || changed || now() >= self.next_default)
            && defaults.iter().any(Defaults::active)
        {
            let mut errors = vec![];
            match a.scan(false) {
                Ok(devices) => {
                    for d in defaults.iter_mut().filter(|d| d.active()) {
                        if let Err(e) = d.sync(a, &devices, &self.status, &self.priority, false) {
                            errors.push(e.to_string())
                        }
                    }
                }
                Err(e) => errors.push(e.to_string()),
            }
            let issue = errors.join(" / ");
            if issue != self.issue {
                self.issue = issue;
                self.generation += 1
            }
            self.next_default = now()
                + if self.issue.is_empty() {
                    a.fallback_ms()
                } else {
                    1000
                };
        }
    }
    fn reply(&self, count: usize) -> String {
        serde_json::json!({"Pid":std::process::id(),"Generation":self.generation,"Ports":self.status,
            "Disabled":count,"Error":self.issue,"Retained":self.retain,"Pcm":"rust-pcm-v2"}).to_string()
    }
    fn release(&mut self, monitor: Option<&Preferences>) -> String {
        let Some(map) = self.map.take() else {
            return self.reply(0);
        };
        let a = self.audio.as_ref().unwrap();
        let mut errors = vec![];
        if !self.prepare {
            let [output, input] = self.defaults.as_mut().unwrap();
            if let Err(e) = input.restore(a, None) {
                errors.push(e.to_string())
            }
            if let Err(e) = output.restore(a, monitor) {
                errors.push(e.to_string());
                if monitor.is_some() {
                    let _ = output.restore(a, None);
                }
            }
        }
        for s in &mut self.slots {
            if let Some(u) = &mut s.unit {
                if let Err(e) = u.bind(None) {
                    errors.push(e.to_string())
                }
            }
            s.check = true;
            s.attempts = 0;
            s.retry = 0;
        }
        log(
            "pcm",
            "release",
            "",
            format!("backend=rust-pcm-v2 refs={}", map.refs()),
            None,
        );
        drop(map);
        self.timer.take();
        let deadline = now() + 4500;
        loop {
            self.refresh();
            if now() >= deadline
                || !self
                    .slots
                    .iter()
                    .any(|s| s.unit.is_some() && (s.check || s.pending() || s.cooling))
            {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        let mut disabled = 0;
        for (i, s) in self.slots.iter().enumerate() {
            if let Some(u) = &s.unit {
                if !s.pending()
                    && self.audio.as_ref().unwrap().enabled(&u.id).ok() == Some(Some(false))
                {
                    disabled += 1;
                } else {
                    errors.push(format!("{} · 未确认禁用", self.layout[i].name))
                }
            }
        }
        self.issue = errors.join(" / ");
        self.generation += 1;
        if !self.issue.is_empty() {
            log("release", "failed", "", &self.issue, None)
        }
        self.reply(disabled)
    }
    fn session(&mut self, pipe: &mut Pipe) -> Result<bool> {
        let mut sent = None;
        loop {
            let cmd: Command = pipe.read()?;
            match cmd.action.as_str() {
                "stop" if self.map.is_none() => {
                    pipe.send("ok")?;
                    return Ok(false);
                }
                "release" if self.map.is_some() => {
                    self.retain = cmd.keep_alive.unwrap_or(self.retain);
                    pipe.send(&self.release(cmd.defaults.as_ref()))?;
                    return Ok(self.retain);
                }
                "open" if self.map.is_none() && cmd.layout.is_some() => self.open(
                    cmd.buffer.as_deref().ok_or("缺少共享缓冲区")?,
                    cmd.prepare_only,
                )?,
                "poll" if self.map.is_some() => (),
                _ => return Err("无效的设备命令".into()),
            }
            self.retain = cmd.keep_alive.unwrap_or(self.retain);
            if let Some(layout) = cmd.layout {
                if layout.iter().any(|r| {
                    r.key.is_empty()
                        || r.name.is_empty()
                        || r.name.contains('\0')
                        || r.name.len() > 4096
                }) {
                    return Err("无效的设备名称".into());
                }
                self.layout = layout;
                // Dispatch warmups in parallel with COM state reconciliation.
                // Actual visibility is only requested after the worker ACK.
                if !self.prepare {
                    for (slot, request) in self.slots.iter().zip(&self.layout) {
                        if request.enabled {
                            if let Some(u) = &slot.unit {
                                u.storage(true);
                            }
                        }
                    }
                }
                let input = &mut self.defaults.as_mut().unwrap()[1];
                if input.allowed.as_ref().is_some_and(|id| {
                    (8..13).any(|i| &self.status[i].id == id && !self.layout[i].enabled)
                }) {
                    let choice = input.allowed.clone();
                    if let Err(e) = input.restore(self.audio.as_ref().unwrap(), None) {
                        log("defaults", "failed", "", e.to_string(), None)
                    }
                    if let Some(key) = self.status.iter().find(|s| Some(&s.id) == choice.as_ref()) {
                        input.select(&Preferences {
                            input: key.key.clone(),
                            ..Default::default()
                        });
                    }
                }
            }
            if let Some(p) = cmd.defaults {
                for d in self.defaults.as_mut().unwrap() {
                    d.select(&p)
                }
                self.priority = p.priority;
                self.next_default = 0;
            }
            if let Some(key) = cmd.retry_key {
                if let Some(i) = self.status.iter().position(|s| s.key == key && s.retryable) {
                    self.slots[i].retry = 0;
                    self.slots[i].attempts = 0;
                }
            }
            self.refresh();
            if sent == Some(self.generation) {
                pipe.send(".")?
            } else {
                pipe.send(&self.reply(0))?;
                sent = Some(self.generation)
            }
        }
    }
    fn standby(&mut self) -> u32 {
        if self.audio.is_some() {
            self.refresh();
            if self.slots.iter().any(|s| {
                s.pending() || s.unit.is_some() && (s.check && s.retry != u64::MAX || s.cooling)
            }) || now() < self.guard
            {
                return 150;
            }
            self.defaults.take();
            self.audio.take();
            log(
                "standby",
                "ready",
                "",
                format!(
                    "ports={}",
                    self.slots.iter().filter(|s| s.unit.is_some()).count()
                ),
                None,
            );
        }
        u32::MAX
    }
    fn run(&mut self, server: &Server) -> Result<()> {
        let created = now();
        loop {
            let mut pipe = match server.accept(|| {
                if self.recovered {
                    self.standby()
                } else {
                    30000u64.saturating_sub(now() - created) as u32
                }
            }) {
                Ok(pipe) => pipe,
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => return Ok(()),
                Err(e) if e.raw_os_error() == Some(231) => {
                    thread::sleep(Duration::from_millis(25));
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            self.retain = true;
            match self.session(&mut pipe) {
                Ok(false) => break,
                Ok(true) => (),
                Err(e) => {
                    log("session", "failed", "", e.to_string(), None);
                    if self.map.is_some() {
                        self.release(None);
                    }
                    if !self.retain {
                        break;
                    }
                }
            }
        }
        Ok(())
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        self.launch.stop.store(true, Release);
        for s in &mut self.slots {
            if let Some(t) = s.attaching.take() {
                if let Ok(u) = join(t) {
                    s.unit = Some(u)
                }
            }
            if let Some(t) = s.confirming.take() {
                let _ = join(t);
            }
        }
        if self.slots.iter().any(|s| s.unit.is_some()) {
            thread::sleep(Duration::from_millis(500))
        }
        if let Err(e) = self.imports.retire(false, false) {
            log("imports", "unconfirmed", "", e.to_string(), None)
        }
        for s in &mut self.slots {
            s.unit.take();
        }
        if let Err(e) = self.imports.retire(true, false) {
            log("imports", "unconfirmed", "", e.to_string(), None)
        }
    }
}
pub fn serve(server: Server) -> Result<()> {
    let mut host = Host::new(server.session);
    host.run(&server)
}
