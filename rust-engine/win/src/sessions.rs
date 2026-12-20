//! One MTA reader per playback device. Endpoint stalls never block the render clock.
use crate::{
    audio::{owned, Audio},
    now, process,
};
use anyhow::Result;
use crossbeam_channel::{bounded, Receiver, Sender};
use flow_contracts::Device;
use flow_control::{
    catalog::{basename, same, Catalog, History, Session},
    policy::Client,
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, Ordering::*},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};
use windows::{
    core::{implement, Interface, Ref},
    Win32::{
        Media::Audio::{Endpoints::IAudioMeterInformation, *},
        System::Com::CLSCTX_ALL,
    },
};
#[implement(IAudioSessionNotification)]
struct Notice(Sender<()>);
impl IAudioSessionNotification_Impl for Notice_Impl {
    fn OnSessionCreated(&self, _: Ref<IAudioSessionControl>) -> windows::core::Result<()> {
        let _ = self.0.try_send(());
        Ok(())
    }
}
struct Watch {
    manager: IAudioSessionManager2,
    notice: Option<IAudioSessionNotification>,
}
impl Watch {
    fn open(audio: &Audio, id: &str, tx: Option<Sender<()>>) -> windows::core::Result<Self> {
        unsafe {
            let manager: IAudioSessionManager2 = audio.device(id)?.Activate(CLSCTX_ALL, None)?;
            let notice = tx.and_then(|t| {
                let n: IAudioSessionNotification = Notice(t).into();
                manager.RegisterSessionNotification(&n).ok().map(|_| n)
            });
            Ok(Self { manager, notice })
        }
    }
    fn visit(&self, mut f: impl FnMut(IAudioSessionControl2, u32)) -> windows::core::Result<()> {
        unsafe {
            let list = self.manager.GetSessionEnumerator()?;
            for i in 0..list.GetCount()? {
                let Ok(control) = list
                    .GetSession(i)
                    .and_then(|v| v.cast::<IAudioSessionControl2>())
                else {
                    continue;
                };
                let Ok(pid) = control.GetProcessId() else {
                    continue;
                };
                if pid == 0
                    || pid == std::process::id()
                    || control.GetState().ok() == Some(AudioSessionStateExpired)
                {
                    continue;
                }
                f(control, pid);
            }
            Ok(())
        }
    }
}
impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(n) = &self.notice {
            unsafe {
                let _ = self.manager.UnregisterSessionNotification(n);
            }
        }
    }
}
/// When a protected process cannot be opened, accept only an exact, live same-session match.
pub(crate) fn verified_identity(c: &Client, session: u32) -> bool {
    if c.pid == 0 || c.pid == std::process::id() || process::session(c.pid) != Some(session) {
        return false;
    }
    let name = basename(&c.path);
    if !process::list().is_ok_and(|list| list.iter().any(|(pid, n)| *pid == c.pid && same(n, name)))
    {
        return false;
    }
    let Ok(audio) = Audio::new(false) else {
        return false;
    };
    let Ok(devices) = audio.scan(false) else {
        return false;
    };
    for d in devices.iter().filter(|d| !d.input) {
        let Ok(watch) = Watch::open(&audio, &d.id, None) else {
            continue;
        };
        let mut found = false;
        let _ = watch.visit(|ctl, pid| {
            if pid == c.pid {
                if let Ok(id) = unsafe { ctl.GetSessionIdentifier() } {
                    found |=
                        process::session_path(&owned(id), name).is_some_and(|s| same(&s, &c.path));
                }
            }
        });
        if found {
            return true;
        }
    }
    false
}
struct Meter {
    control: IAudioSessionControl2,
    meter: IAudioMeterInformation,
    info: Session,
}
#[derive(Default)]
struct Sample {
    apps: Vec<Session>,
    updated: u64,
    hits: HashMap<u32, (Session, u64)>,
}
struct Reader {
    stop: Arc<AtomicBool>,
    tx: Sender<()>,
    data: Arc<Mutex<Sample>>,
    done: Receiver<()>,
}
fn describe(
    catalog: &Catalog,
    ctl: &IAudioSessionControl2,
    pid: u32,
    device: &str,
) -> Option<Session> {
    let process = process::Process::open(pid).ok();
    let path = process.as_ref().and_then(|p| p.path().ok());
    let name = if let Some(p) = &path {
        basename(p).to_owned()
    } else {
        process::list().ok()?.into_iter().find(|x| x.0 == pid)?.1
    };
    if matches!(
        name.to_ascii_lowercase().as_str(),
        "audiodg.exe"
            | "steelseriessonar.exe"
            | "fd mixer.exe"
            | "fdr flow.exe"
            | "flowui.exe"
            | "fddevicehost.exe"
            | "flow-app.exe"
    ) {
        return None;
    }
    let path = path.or_else(|| {
        process::session_path(&owned(unsafe { ctl.GetSessionIdentifier().ok()? }), &name)
    });
    let mut id = catalog.predict(&name, path.as_deref().unwrap_or_default());
    if let Some(path) = &path {
        if id.category.is_empty()
            || id.category == "game"
                && name
                    .to_lowercase()
                    .strip_suffix(".exe")
                    .is_some_and(|v| same(v, &id.label))
        {
            if let Some(t) = process::product(path).filter(|t| {
                t.encode_utf16().count() <= 65
                    && !t.contains("Microsoft® Windows")
                    && !t.contains("Electron")
                    && !t.contains("Unity Player")
            }) {
                id.label = t
            }
            if name.eq_ignore_ascii_case("Client-Win64-Shipping.exe")
                && path
                    .to_lowercase()
                    .replace(' ', "")
                    .contains("wutheringwaves")
            {
                id.label = "鸣潮".into()
            }
        }
    }
    Some(Session {
        pid,
        name,
        device: device.into(),
        label: id.label,
        hint: id.category,
        audible: false,
        path,
        app_id: process.as_ref().and_then(|p| p.app_id()),
        started: process.as_ref().map_or(0, |p| p.started()),
    })
}
impl Reader {
    fn start(id: String, catalog: Arc<Catalog>, scope: Option<u32>) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let data = Arc::new(Mutex::new(Sample::default()));
        let (tx, rx) = bounded(1);
        let (finish, done) = bounded(1);
        let (flag, result, notify) = (stop.clone(), data.clone(), tx.clone());
        thread::Builder::new()
            .name("Flow sessions".into())
            .spawn(move || {
                let run = || -> Result<()> {
                    let audio = Audio::new(false)?;
                    let watch = Watch::open(&audio, &id, Some(notify.clone()))?;
                    let mut meters = BTreeMap::<String, Meter>::new();
                    let mut next = 0u64;
                    let mut delay = 32u64;
                    while !flag.load(Acquire) {
                        let time = now();
                        if time >= next {
                            let mut seen = HashSet::new();
                            watch.visit(|ctl, pid| {
                                if scope.is_some_and(|p| p != pid) {
                                    return;
                                }
                                let Ok(name) = (unsafe { ctl.GetSessionInstanceIdentifier() })
                                else {
                                    return;
                                };
                                let name = owned(name);
                                if name.is_empty()
                                    || !seen.insert(name.clone())
                                    || meters.contains_key(&name)
                                {
                                    return;
                                }
                                let Ok(meter) = ctl.cast::<IAudioMeterInformation>() else {
                                    return;
                                };
                                let Some(info) = describe(&catalog, &ctl, pid, &id) else {
                                    return;
                                };
                                meters.insert(
                                    name,
                                    Meter {
                                        control: ctl,
                                        meter,
                                        info,
                                    },
                                );
                            })?;
                            meters.retain(|k, _| seen.contains(k));
                            next = time + if watch.notice.is_some() { 2000 } else { 130 };
                        }
                        let mut active = Vec::new();
                        for m in meters.values() {
                            if unsafe { m.control.GetState()? } != AudioSessionStateActive {
                                continue;
                            }
                            if !active.iter().any(|s: &&Session| s.pid == m.info.pid) {
                                active.push(&m.info)
                            }
                            if unsafe { m.meter.GetPeakValue()? } > 0.00001 {
                                let mut latest = result.lock().unwrap();
                                let hit = latest
                                    .hits
                                    .entry(m.info.pid)
                                    .or_insert_with(|| (m.info.clone(), time));
                                hit.1 = time;
                            }
                        }
                        {
                            let mut latest = result.lock().unwrap();
                            if !latest.apps.iter().eq(active.iter().copied()) {
                                latest.apps = active.iter().copied().cloned().collect()
                            }
                            latest.updated = now();
                        }
                        delay = if active.is_empty() {
                            (delay + 32).min(130)
                        } else {
                            32
                        };
                        active.clear();
                        if rx.recv_timeout(Duration::from_millis(delay)).is_ok() {
                            next = 0
                        }
                    }
                    Ok(())
                };
                while !flag.load(Acquire) {
                    if run().is_ok() {
                        break;
                    }
                    *result.lock().unwrap() = Sample::default();
                    if !flag.load(Acquire) {
                        let _ = rx.recv_timeout(Duration::from_millis(250));
                    }
                }
                let _ = finish.try_send(());
            })?;
        Ok(Self {
            stop,
            tx,
            data,
            done,
        })
    }
    fn cancel(&self) {
        self.stop.store(true, Release);
        let _ = self.tx.try_send(());
    }
}
impl Drop for Reader {
    fn drop(&mut self) {
        self.cancel()
    }
}
pub struct Sampler {
    pub catalog: Arc<Catalog>,
    pub devices: Vec<Device>,
    pub history: History,
    readers: BTreeMap<String, Reader>,
    audio: Audio,
    signal: HashMap<(u32, String), u64>,
    next: u64,
    scope: Option<u32>,
}
impl Sampler {
    pub fn new(catalog: Arc<Catalog>, scope: Option<u32>) -> Result<Self> {
        Ok(Self {
            catalog,
            scope,
            devices: Vec::new(),
            history: History::default(),
            readers: BTreeMap::new(),
            signal: HashMap::new(),
            audio: Audio::new(true)?,
            next: 0,
        })
    }
    pub fn refresh(&mut self, force: bool) -> Result<bool> {
        let changed = self.audio.changed();
        if !force && !changed && now() < self.next {
            return Ok(false);
        }
        let outputs = [self.audio.default(false, 1), self.audio.default(true, 1)];
        let devices: Vec<_> = self
            .audio
            .scan(false)?
            .into_iter()
            .map(|d| Device {
                r#virtual: d.virtual_device(),
                default: outputs[d.input as usize].as_ref() == Some(&d.id),
                name: self
                    .audio
                    .friendly_name(&d.id)
                    .ok()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(d.name),
                id: d.id,
                input: d.input,
            })
            .collect();
        self.readers
            .retain(|id, _| devices.iter().any(|d| !d.input && d.id == *id));
        self.signal
            .retain(|(_, id), _| self.readers.contains_key(id));
        for d in devices.iter().filter(|d| !d.input) {
            if let Some(r) = self.readers.get(&d.id) {
                if force || changed {
                    let _ = r.tx.try_send(());
                }
                continue;
            }
            self.readers.insert(
                d.id.clone(),
                Reader::start(d.id.clone(), self.catalog.clone(), self.scope)?,
            );
        }
        let different = self.devices != devices;
        if different {
            self.devices = devices;
        }
        self.next = now()
            + if self.audio.fallback_ms() < 3000 {
                400
            } else {
                3000
            };
        Ok(different)
    }
    pub fn sample(&mut self, now: u64, apps: &mut Vec<Session>) {
        apps.clear();
        self.signal.retain(|_, t| now.saturating_sub(*t) < 350);
        for reader in self.readers.values() {
            let mut data = reader.data.lock().unwrap();
            for (pid, (s, time)) in data.hits.drain() {
                self.signal.insert((pid, s.device.clone()), time);
                self.history.observe(&s, time)
            }
            if now.saturating_sub(data.updated) < 2000 {
                for app in &data.apps {
                    let mut session = app.clone();
                    session.audible = self.signal.contains_key(&(app.pid, app.device.clone()));
                    apps.push(session)
                }
            }
        }
        self.history.expire(now);
    }
    pub fn readers(&self) -> usize {
        self.readers.len()
    }
    pub fn discovered(&self) -> usize {
        self.readers
            .values()
            .filter(|r| r.data.lock().unwrap().updated > 0)
            .count()
    }
}
impl Drop for Sampler {
    fn drop(&mut self) {
        for r in self.readers.values() {
            r.cancel()
        }
        let deadline = std::time::Instant::now() + Duration::from_millis(750);
        for r in self.readers.values() {
            let _ = r.done.recv_deadline(deadline);
        }
    }
}
