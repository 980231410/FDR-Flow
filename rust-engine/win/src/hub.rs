//! One control thread owns the device lease. It never reads or writes PCM samples.
use crate::{
    driver,
    pipe::Pipe,
    process::{self, Process},
};
use anyhow::{ensure, Context, Result};
use crossbeam_channel::{bounded, Receiver, Sender};
use flow_contracts::{Command, DeviceRequest, HostReply, PortStatus, Preferences, Profile};
use flow_rt::{Controller, EngineIo};
use std::{
    collections::HashSet,
    io,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command as ProcessCommand, Stdio},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
const PIPE: &str = "FD.Device.v1";
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub pid: u32,
    pub generation: i64,
    pub ports: Vec<PortStatus>,
    pub error: String,
    pub connected: bool,
}
impl Snapshot {
    pub fn ready(&self) -> bool {
        self.connected
            && self.ports.len() >= 13
            && self.ports.len() <= 14
            && self.ports.iter().all(|p| {
                !p.busy
                    && !p.id.is_empty()
                    && p.error.is_empty()
                    && p.wanted.is_none_or(|x| x == p.enabled)
            })
    }
    pub fn disabled(&self) -> usize {
        self.ports
            .iter()
            .filter(|p| !p.busy && !p.enabled && p.error.is_empty() && !p.id.is_empty())
            .map(|p| &p.id)
            .collect::<HashSet<_>>()
            .len()
    }
}
#[derive(Clone, Default, Debug)]
pub struct Exit {
    pub pid: u32,
    pub disabled: usize,
    pub retained: bool,
    pub error: String,
}
fn host_path(root: &Path) -> PathBuf {
    root.join("Devices/FDDeviceHost.exe")
}
fn spawn_host(root: &Path) -> Result<()> {
    let exe = host_path(root);
    ensure!(exe.is_file(), "缺少 Devices 下的 FDDeviceHost.exe");
    ProcessCommand::new(&exe)
        .creation_flags(0x08000000)
        .current_dir(exe.parent().unwrap())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}
fn connect(root: &Path) -> Result<(Pipe, u32)> {
    match Pipe::connect(PIPE, Duration::from_millis(25)) {
        Ok(v) => Ok(v),
        Err(e) if e.kind() == io::ErrorKind::TimedOut => {
            spawn_host(root)?;
            Ok(Pipe::connect(PIPE, Duration::from_secs(8))?)
        }
        Err(e) => Err(e.into()),
    }
}
fn await_exit(pid: u32, limit: Duration) -> bool {
    let Ok(p) = Process::open(pid) else {
        return true;
    };
    let until = Instant::now() + limit;
    while p.alive() {
        if Instant::now() >= until {
            return false;
        }
        thread::sleep(Duration::from_millis(35))
    }
    true
}
pub fn stop(only_root: Option<&Path>) -> Result<i32> {
    let (mut pipe, pid) = match Pipe::connect(PIPE, Duration::from_millis(900)) {
        Ok(p) => p,
        Err(e) if e.kind() == io::ErrorKind::TimedOut => return Ok(2),
        Err(e) => return Err(e.into()),
    };
    if let Some(root) = only_root {
        let actual = Process::open(pid)?.path()?;
        if !crate::process_path_same(Path::new(&actual), &host_path(root)) {
            return Ok(2);
        }
    }
    let response = pipe.exchange(
        &Command {
            action: "stop",
            ..Default::default()
        },
        3000,
    )?;
    ensure!(response.trim_ascii() == b"ok", "宿主未确认退出");
    drop(pipe);
    ensure!(await_exit(pid, Duration::from_secs(14)), "设备宿主尚未退出");
    Ok(0)
}
pub fn stop_for_setup(root: &Path, shared: bool) -> Result<i32> {
    let session = process::current_session()?;
    for (pid, name) in process::list()? {
        if !name.eq_ignore_ascii_case("FDDeviceHost.exe") {
            continue;
        }
        if process::session(pid) != Some(session) {
            if shared {
                return Ok(3);
            }
            continue;
        }
        let Ok(p) = Process::open(pid) else { continue };
        let path = p.path()?;
        if shared || crate::process_path_same(Path::new(&path), &host_path(root)) {
            let status = stop(if shared { None } else { Some(root) })?;
            ensure!(status == 0 || !p.alive(), "无法释放运行中的宿主")
        }
    }
    Ok(0)
}
#[derive(Default)]
struct Request {
    profile: Arc<Profile>,
    retry: HashSet<String>,
    stop: bool,
}
struct Shared {
    request: Mutex<Request>,
    snapshot: Mutex<Arc<Snapshot>>,
    wake: Sender<()>,
}
pub struct Hub {
    shared: Arc<Shared>,
    pub controller: Controller,
    worker: Option<JoinHandle<Result<Exit>>>,
}
impl Hub {
    pub fn start(root: &Path, state: Arc<Profile>, prepare: bool) -> Result<(Self, EngineIo)> {
        let (controller, io) = Controller::create()?;
        controller.configure(state.buffers.input_mode(), state.buffers.recording.mode(20));
        let (tx, rx) = bounded(1);
        let shared = Arc::new(Shared {
            request: Mutex::new(Request {
                profile: state,
                ..Default::default()
            }),
            snapshot: Default::default(),
            wake: tx,
        });
        let wm = shared.clone();
        let ctl = controller.clone();
        let dir = root.to_owned();
        let worker = thread::Builder::new()
            .name("Flow endpoint control".into())
            .spawn(move || manage(&dir, &wm, &ctl, rx, prepare))?;
        Ok((
            Self {
                shared,
                controller,
                worker: Some(worker),
            },
            io,
        ))
    }
    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.shared.snapshot.lock().unwrap().clone()
    }
    pub fn update(&self, p: Arc<Profile>) {
        self.controller
            .configure(p.buffers.input_mode(), p.buffers.recording.mode(20));
        self.shared.request.lock().unwrap().profile = p;
        let _ = self.shared.wake.try_send(());
    }
    pub fn retry(&self, key: &str) {
        if self
            .snapshot()
            .ports
            .iter()
            .any(|p| p.key == key && p.retryable && !p.busy)
        {
            self.shared.request.lock().unwrap().retry.insert(key.into());
            let _ = self.shared.wake.try_send(());
        }
    }
    pub fn request_stop(&self) {
        self.shared.request.lock().unwrap().stop = true;
        let _ = self.shared.wake.try_send(());
    }
    pub fn done(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }
    pub fn finish(&mut self) -> Result<Exit> {
        self.request_stop();
        self.worker
            .take()
            .context("设备已释放")?
            .join()
            .map_err(|_| anyhow::anyhow!("设备连接线程异常"))?
    }
}
impl Drop for Hub {
    fn drop(&mut self) {
        self.request_stop()
    }
}
fn manage(
    root: &Path,
    shared: &Shared,
    ctl: &Controller,
    rx: Receiver<()>,
    prepare: bool,
) -> Result<Exit> {
    loop {
        if shared.request.lock().unwrap().stop {
            return Ok(Exit::default());
        }
        match session(root, shared, ctl, &rx, prepare) {
            Ok(v) => return Ok(v),
            Err(err) => {
                if shared.request.lock().unwrap().stop {
                    return Err(err);
                }
                driver::invalidate();
                let error = format!("{err:#}，正在重连");
                let port = PortStatus {
                    key: "speaker:game".into(),
                    name: "Game".into(),
                    error: error.clone(),
                    ..Default::default()
                };
                *shared.snapshot.lock().unwrap() = Arc::new(Snapshot {
                    error,
                    ports: vec![port],
                    ..Default::default()
                });
                let _ = rx.recv_timeout(Duration::from_millis(1600));
            }
        }
    }
}
fn session(
    root: &Path,
    shared: &Shared,
    ctl: &Controller,
    rx: &Receiver<()>,
    prepare: bool,
) -> Result<Exit> {
    let driver = driver::inspect(3500);
    ensure!(driver == driver::Status::Ready, "{}", driver.message());
    if shared.request.lock().unwrap().stop {
        return Ok(Exit::default());
    }
    let (mut pipe, pid) = connect(root)?;
    ctl.reoffer();
    let mut previous: Option<[DeviceRequest; 14]> = None;
    let mut last_preferences: Option<Preferences> = None;
    let mut last_request: Option<Arc<Profile>> = None;
    let mut last_generation = -1;
    loop {
        let (state, retry, stop) = {
            let mut r = shared.request.lock().unwrap();
            (r.profile.clone(), std::mem::take(&mut r.retry), r.stop)
        };
        if stop && last_request.is_some() {
            let command = Command {
                action: "release",
                keep_alive: Some(state.fast_start),
                defaults: (!prepare).then(|| state.exit_defaults()),
                ..Default::default()
            };
            let line = pipe.exchange(&command, 8000)?;
            let r: HostReply = serde_json::from_slice(&line)?;
            ensure!(r.pid == pid, "宿主身份不一致");
            let exit = Exit {
                pid,
                disabled: r.disabled,
                retained: r.retained.unwrap_or(state.fast_start),
                error: r.error.unwrap_or_default(),
            };
            drop(pipe);
            if !state.fast_start {
                if exit.retained {
                    let _ = self::stop(None)?;
                }
                ensure!(await_exit(pid, Duration::from_secs(14)), "设备宿主尚未退出");
            }
            return Ok(exit);
        }
        let first = last_request.is_none();
        let mut update = false;
        let mut pref = None;
        if !last_request
            .as_ref()
            .is_some_and(|p| Arc::ptr_eq(p, &state))
        {
            let mut layout = state.device_layout();
            layout[13].enabled &= crate::managed::supported();
            if previous.as_ref() != Some(&layout) {
                update = true;
                previous = Some(layout)
            }
            let retry = last_request
                .as_ref()
                .is_some_and(|old| old.default_revision != state.default_revision);
            let defaults = state.defaults(false);
            if retry || last_preferences.as_ref() != Some(&defaults) {
                pref = Some(state.defaults(retry));
                last_preferences = Some(defaults);
            }
        }
        let mut exchange = |c: Command| -> Result<()> {
            let line = pipe.exchange(&c, 12000)?;
            if line.trim_ascii() == b"." {
                return Ok(());
            }
            let reply: HostReply = serde_json::from_slice(&line)?;
            ensure!(reply.pid == pid, "设备宿主身份不一致");
            if reply.generation < last_generation {
                return Ok(());
            }
            ensure!(ctl.connected(), "PCM 共享内存未完成握手");
            let ports = reply.ports.unwrap_or_default();
            ensure!(
                ports.len() <= 14
                    && ports
                        .iter()
                        .enumerate()
                        .all(|(i, s)| s.key.is_empty() || s.key == flow_contracts::port_key(i)),
                "设备列表与端口不匹配"
            );
            last_generation = reply.generation;
            *shared.snapshot.lock().unwrap() = Arc::new(Snapshot {
                pid,
                generation: last_generation,
                ports,
                error: reply.error.unwrap_or_default(),
                connected: true,
            });
            Ok(())
        };
        exchange(Command {
            action: if first { "open" } else { "poll" },
            buffer: first.then(|| ctl.name()),
            layout: if update { previous.as_ref() } else { None },
            keep_alive: Some(state.fast_start),
            defaults: pref,
            prepare_only: prepare && first,
            retry_key: None,
        })?;
        for k in &retry {
            exchange(Command {
                action: "poll",
                retry_key: Some(k),
                ..Default::default()
            })?;
        }
        last_request = Some(state);
        if stop {
            continue;
        }
        let busy = shared.snapshot.lock().unwrap().ports.iter().any(|p| p.busy);
        let _ = rx.recv_timeout(Duration::from_millis(if busy { 50 } else { 500 }));
    }
}
pub fn prepare(root: &Path, mut progress: impl FnMut(usize)) -> Result<i32> {
    if !driver::path().is_file() {
        return Ok(4);
    }
    let (mut hub, _io) = Hub::start(root, Arc::new(Profile::setup()), true)?;
    let start = Instant::now();
    let mut last = None;
    let success = loop {
        let snapshot = hub.snapshot();
        let n = snapshot.disabled();
        if last != Some(n) {
            progress(n);
            last = Some(n)
        }
        if n == 14 {
            break true;
        }
        if start.elapsed().as_secs() >= 480
            || start.elapsed().as_secs() >= 20
                && snapshot.ports.iter().any(|p| !p.error.is_empty())
                && !snapshot.ports.iter().any(|p| p.busy)
        {
            break false;
        }
        thread::sleep(Duration::from_millis(120));
    };
    let end = hub.finish()?;
    Ok(if !success {
        5
    } else if end.disabled == 14 && end.error.is_empty() {
        0
    } else {
        6
    })
}
