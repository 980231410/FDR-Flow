//! Render preferences only. The host separately owns system-wide defaults.
//! Each operation reads both roles, journals intent, verifies writes and compensates on failure.
use crate::{
    catalog::{basename, same, Catalog, Session},
    store::{atomic_file, read_bounded},
};
use anyhow::{anyhow, ensure, Context, Result};
use flow_contracts::{Device, PortStatus, Profile};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
};
pub const PREFIX: &str = r"\\?\SWD#MMDEVAPI#";
pub const SUFFIX: &str = "#{e6327cad-dcec-4949-ae8a-991e976a79d2}";
pub fn endpoint_id(id: &str) -> String {
    format!("{PREFIX}{id}{SUFFIX}")
}
pub fn unpack_endpoint(id: &str) -> Option<&str> {
    id.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)
}
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct StoredOutput {
    pub device: Option<String>,
    pub container: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Change {
    pub path: String,
    pub role: usize,
    pub before: String,
    pub applied: String,
    #[serde(default)]
    pub previous: Option<String>,
    #[serde(default)]
    pub original: Option<StoredOutput>,
    #[serde(default)]
    pub app_id: Option<String>,
}
impl Change {
    pub fn key(&self) -> String {
        owner(&self.path, self.app_id.as_deref())
    }
    pub fn owns(&self, current: &str) -> bool {
        same(&self.applied, current) || self.previous.as_deref().is_some_and(|p| same(p, current))
    }
    pub fn closed_recoverable(&self) -> bool {
        self.role < 2
            && self
                .original
                .as_ref()
                .is_some_and(|o| same(o.device.as_deref().unwrap_or_default(), &self.before))
            && unpack_endpoint(&self.applied).is_some_and(|v| v.starts_with("{0.0.0."))
    }
}
fn owner(path: &str, app: Option<&str>) -> String {
    app.filter(|id| !id.is_empty())
        .map(|id| format!("pkg:{}", id.to_lowercase()))
        .unwrap_or_else(|| path.to_lowercase())
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Client {
    pub path: String,
    pub app_id: Option<String>,
    pub pid: u32,
    pub started: u64,
}
impl Client {
    pub fn key(&self) -> String {
        owner(&self.path, self.app_id.as_deref())
    }
    pub fn session(&self, hint: String) -> Session {
        Session {
            pid: self.pid,
            name: basename(&self.path).into(),
            path: Some(self.path.clone()),
            app_id: self.app_id.clone(),
            started: self.started,
            hint,
            ..Default::default()
        }
    }
}
#[derive(Debug)]
pub struct RouteError(pub u32);
impl std::error::Error for RouteError {}
impl std::fmt::Display for RouteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let description = match self.0 {
            0x80070005 => "Windows 拒绝访问",
            0x80070057 => "音频进程已变化或不接受分流",
            0x80070002 => "目标或记录不可用",
            _ => "Windows 音频策略不可用",
        };
        write!(f, "{description} (0x{:08X})", self.0)
    }
}
/// A live backend revalidates the process identity on every write. Read failures must not
/// be converted into an unset preference except the two specific getter return codes.
pub trait Playback {
    fn read(&mut self, client: &Client, role: usize) -> Result<String>;
    fn write(&mut self, client: &Client, role: usize, value: &str) -> Result<()>;
    fn stored(&mut self, _client: &Client, _role: usize) -> Result<Option<StoredOutput>> {
        Ok(None)
    }
    fn restore_closed(&mut self, _change: &Change) -> Result<()> {
        Ok(())
    }
    fn instances(&mut self, c: &Change, recovery: bool) -> Result<Vec<Client>>;
    // Lack of access is not evidence of exit. Only release an external override
    // when its original process has demonstrably retired.
    fn owner_exited(&self, _client: &Client) -> bool {
        false
    }
    fn is_ours(&self, _app: Option<&str>) -> bool {
        false
    }
    /// True only for a deleted endpoint. Offline, disabled and unknown are not deleted.
    fn endpoint_removed(&self, _id: &str) -> bool {
        false
    }
    fn endpoint_active(&self, _id: &str) -> bool {
        true
    }
}
#[derive(Clone)]
struct Observation {
    target: String,
    device: String,
    started: u64,
    stream: u64,
    since: u64,
    last: u64,
    logged: bool,
}
#[derive(Default)]
pub struct Bypass {
    seen: HashMap<u32, Observation>,
}
impl Bypass {
    fn check(
        &mut self,
        pid: u32,
        streams: &[&Session],
        endpoint: Option<&str>,
        catalog: &Catalog,
        now: u64,
    ) -> bool {
        let target = endpoint.unwrap_or_default();
        if target.is_empty()
            || !streams.iter().any(|s| s.audible)
            || streams
                .iter()
                .any(|s| catalog.monitor(&s.name) || (s.audible && same(&s.device, target)))
        {
            self.seen.remove(&pid);
            return false;
        }
        let Some(source) = streams.iter().find(|s| s.pid == pid && s.audible) else {
            self.seen.remove(&pid);
            return false;
        };
        let attempt = self.seen.entry(pid).or_insert_with(|| Observation {
            target: target.to_owned(),
            device: source.device.clone(),
            started: source.started,
            stream: source.stream,
            since: now,
            last: now,
            logged: false,
        });
        if attempt.target != target
            || attempt.started != source.started
            || attempt.stream != source.stream
            || attempt.device != source.device
            || now.saturating_sub(attempt.last) >= 1000
        {
            attempt.since = now;
            attempt.logged = false;
            attempt.started = source.started;
            attempt.stream = source.stream;
            attempt.device = source.device.clone();
            attempt.target = target.to_owned()
        }
        attempt.last = now;
        now.saturating_sub(attempt.since) >= 2400
    }
}
pub fn destination<'a>(
    p: &Profile,
    dev: &'a [Device],
    ports: &'a [PortStatus],
    cat: &Catalog,
    s: &Session,
) -> Option<&'a str> {
    let route = cat.route_session(p, s);
    let target = route.target.as_str();
    if target == "smart" || target == p.fallback.as_str() {
        return p.direct(target, dev).map(|d| d.id.as_str());
    }
    let row = p.speakers[..6]
        .iter()
        .find(|r| r.id == target && r.active())?;
    // On a managed host each app keeps one Windows endpoint. Logical moves
    // between the six stems never request a new application playback device.
    if let Some(input) = ports
        .iter()
        .find(|p| p.key == "input:managed" && p.wanted != Some(false))
    {
        return dev
            .iter()
            .find(|d| {
                input.enabled
                    && !input.busy
                    && input.error.is_empty()
                    && d.r#virtual
                    && !d.input
                    && same(&d.id, &input.id)
            })
            .map(|d| d.id.as_str());
    }
    let port = ports.iter().find(|d| {
        d.enabled
            && !d.busy
            && d.key.strip_prefix("speaker:") == Some(row.id.as_str())
            && !d.id.is_empty()
    })?;
    dev.iter()
        .find(|d| !d.input && d.r#virtual && same(&d.id, &port.id))
        .map(|d| d.id.as_str())
}
// Bound attempts to a specific stream, source and destination. The short wait
// between changes lets a client receive the default-device notifications.
// Both phases use the normal journal so closing mid-rebind is recoverable.
struct Rebind {
    pid: u32,
    started: u64,
    stream: u64,
    source: String,
    attempts: u8,
    target: String,
    resume: u64,
}
impl Rebind {
    fn same_flow(&self, app: &Session, goal: &str) -> bool {
        self.pid == app.pid
            && self.started == app.started
            && self.stream == app.stream
            && same(&self.source, &app.device)
            && same(&self.target, goal)
    }
}
#[derive(Clone)]
struct External {
    goal: String,
    client: Client,
}
pub struct Policy<B> {
    pub backend: B,
    journal: PathBuf,
    changes: Vec<Change>,
    loaded: bool,
    restored: bool,
    external: HashMap<(String, usize), External>,
    settling: HashMap<(String, usize), (u32, u64)>,
    last_owner: HashMap<String, u32>,
    hints: HashMap<String, String>,
    deferred: HashSet<String>,
    // A stale process can outlive its last WASAPI session. Park only the
    // unsuccessful background operation; never discard its restore journal.
    idle_retry: HashMap<String, u64>,
    idle_stream: HashMap<String, (u32, u64, u64)>,
    bypass: Bypass,
    rebinds: HashMap<String, Rebind>,
    pub mismatches: HashSet<String>,
    pub actual: HashMap<String, String>,
    pub events: Vec<String>,
}
impl<B: Playback> Policy<B> {
    pub fn new(backend: B, journal: PathBuf) -> Self {
        Self {
            backend,
            journal,
            changes: Vec::new(),
            loaded: false,
            restored: false,
            external: HashMap::new(),
            settling: HashMap::new(),
            last_owner: HashMap::new(),
            hints: HashMap::new(),
            deferred: HashSet::new(),
            idle_retry: HashMap::new(),
            idle_stream: HashMap::new(),
            bypass: Bypass::default(),
            rebinds: HashMap::new(),
            mismatches: HashSet::new(),
            actual: Default::default(),
            events: Vec::new(),
        }
    }
    pub fn pending(&self) -> bool {
        !self.changes.is_empty()
    }
    pub fn checking(&self) -> bool {
        !self.bypass.seen.is_empty()
    }
    pub fn next_rebind(&self, now: u64) -> Option<u64> {
        self.rebinds
            .values()
            .map(|r| r.resume)
            .filter(|t| *t > now)
            .min()
    }
    fn holding(&self, key: &str, goal: Option<&str>, now: u64) -> bool {
        self.rebinds
            .get(key)
            .is_some_and(|r| now < r.resume && goal == Some(&r.target))
    }
    fn deleted_output(&self, value: &str) -> bool {
        unpack_endpoint(value).is_some_and(|id| self.backend.endpoint_removed(id))
    }
    pub fn recover_deferred(&self) -> bool {
        !self.deferred.is_empty()
    }
    fn load(&mut self) -> Result<()> {
        if self.loaded {
            return Ok(());
        }
        if self.journal.try_exists()? {
            let rows: Vec<Change> = serde_json::from_slice(&read_bounded(&self.journal)?)
                .context("无法读取应用恢复记录")?;
            let mut seen = HashSet::new();
            for c in &rows {
                ensure!(
                    c.role < 2 && !c.path.is_empty() && seen.insert((c.key(), c.role)),
                    "应用恢复记录异常"
                );
            }
            self.changes = rows;
        }
        self.loaded = true;
        Ok(())
    }
    fn persist(&self, rows: &[Change]) -> Result<()> {
        atomic_file(&self.journal, &serde_json::to_vec(rows)?).context("保存播放偏好失败")
    }
    fn pair(&mut self, candidates: &[Client]) -> Result<(Client, [String; 2])> {
        for (i, c) in candidates.iter().enumerate() {
            let read =
                (|| -> Result<_> { Ok([self.backend.read(c, 0)?, self.backend.read(c, 1)?]) })();
            match read {
                Ok(pair) => return Ok((c.clone(), pair)),
                Err(e)
                    if i + 1 < candidates.len()
                        && e.downcast_ref::<RouteError>()
                            .is_some_and(|x| x.0 == 0x80070057) =>
                {
                    continue
                }
                Err(e) => return Err(e).context("读取播放偏好失败"),
            }
        }
        Err(anyhow!("找不到可用音频进程"))
    }
    fn commit(&mut self, c: &Client, role: usize, target: &str) -> Result<()> {
        self.backend.write(c, role, target)?;
        ensure!(
            same(&self.backend.read(c, role)?, target),
            "Windows 未确认输出设备"
        );
        Ok(())
    }
    pub fn switch(
        &mut self,
        candidates: &[Client],
        endpoint: Option<&str>,
        now: u64,
    ) -> Result<()> {
        self.switch_from(candidates, endpoint, now, None)
    }
    fn switch_from(
        &mut self,
        candidates: &[Client],
        endpoint: Option<&str>,
        now: u64,
        expected: Option<&str>,
    ) -> Result<()> {
        self.load()?;
        let key = candidates.first().context("应用已退出")?.key();
        ensure!(candidates.iter().all(|c| c.key() == key), "应用身份不一致");
        if endpoint.is_none() && !self.changes.iter().any(|c| c.key() == key) {
            return Ok(());
        }
        let next = endpoint.map(endpoint_id);
        let (client, mut pair) = self.pair(candidates)?;
        if pair.iter().any(String::is_empty) {
            // A freshly enabled endpoint or a helper process may return "unset"
            // while the persisted preference is still ours. Reconcile this before
            // classifying an external change, including during the bounded rebind.
            // Never turn a genuine clear or another device into a Flow preference.
            for e in self
                .changes
                .iter()
                .filter(|c| c.key() == key && pair[c.role].is_empty())
                .cloned()
                .collect::<Vec<_>>()
            {
                if let Some(value) = self.backend.stored(&client, e.role)?.and_then(|s| s.device) {
                    if !value.is_empty() && e.owns(&value) {
                        pair[e.role] = value;
                    }
                }
            }
        }
        if let Some(expected) = expected {
            let full = endpoint_id(expected);
            ensure!(
                pair.iter().all(|r| same(r, &full)),
                "应用输出已被修改，取消重新分流"
            );
        }
        self.last_owner.insert(key.clone(), client.pid);
        if let Some(want) = next.as_ref() {
            for role in 0..2 {
                if same(&pair[role], want) {
                    self.external.remove(&(key.clone(), role));
                }
            }
        }
        if next.as_ref().is_some_and(|v| {
            pair.iter().all(|r| same(r, v))
                && !self
                    .changes
                    .iter()
                    .any(|c| c.key() == key && (!same(&c.applied, v) || c.previous.is_some()))
        }) {
            return Ok(());
        }
        let mut staged = self.changes.clone();
        let mut writes: [Option<String>; 2] = [None, None];
        let mut external = self.external.clone();
        let mut settle = self.settling.clone();
        for role in 0..2 {
            let rk = (key.clone(), role);
            let existing = staged.iter().position(|c| c.role == role && c.key() == key);
            let current = &pair[role];
            let entry = existing.map(|i| staged[i].clone());
            if let Some(e) = &entry {
                if !e.owns(current) {
                    if settle
                        .remove(&rk)
                        .is_some_and(|(pid, until)| pid == client.pid && now <= until)
                        && current.is_empty()
                        && e.before.is_empty()
                        && next.as_ref().is_some_and(|v| same(v, &e.applied))
                        && same(&pair[1 - role], &e.applied)
                    {
                        writes[role] = Some(e.applied.clone());
                        continue;
                    }
                    staged.remove(existing.unwrap());
                    if let Some(goal) = &next {
                        external.insert(
                            rk,
                            External {
                                goal: goal.clone(),
                                client: client.clone(),
                            },
                        );
                    } else {
                        external.remove(&rk);
                    }
                    continue;
                }
            }
            let Some(want) = &next else {
                if let Some(e) = entry {
                    let restore = if self.deleted_output(&e.before) {
                        String::new()
                    } else {
                        e.before
                    };
                    if !same(&restore, current) {
                        writes[role] = Some(restore)
                    }
                }
                continue;
            };
            if let Some(ignore) = external.get(&rk) {
                if same(&ignore.goal, want) {
                    continue;
                }
                external.remove(&rk);
            }
            if same(current, want) {
                continue;
            }
            let original = match &entry {
                Some(e) => e.original.clone(),
                None => self.backend.stored(&client, role)?,
            };
            let before = entry.as_ref().map(|e| e.before.clone()).unwrap_or_else(|| {
                if current.is_empty() {
                    original
                        .as_ref()
                        .and_then(|s| s.device.clone())
                        .unwrap_or_default()
                } else {
                    current.clone()
                }
            });
            if let Some(i) = existing {
                staged.remove(i);
            }
            staged.push(Change {
                path: client.path.clone(),
                role,
                before,
                applied: want.clone(),
                previous: Some(current.clone()),
                original,
                app_id: client.app_id.clone(),
            });
            writes[role] = Some(want.clone());
        }
        if staged != self.changes {
            self.persist(&staged)?;
        }
        let mut attempted = 0;
        let mut finished = staged.clone();
        let result = (|| -> Result<()> {
            for (role, proposed) in writes.iter().enumerate() {
                if let Some(v) = proposed {
                    attempted = role + 1;
                    self.commit(&client, role, v)
                        .context(match (next.is_some(), role) {
                            (false, _) => "恢复输出失败",
                            (true, 0) => "切换普通输出失败",
                            _ => "切换多媒体输出失败",
                        })?;
                }
            }
            if next.is_none() {
                finished.retain(|c| c.key() != key);
            } else {
                for e in finished.iter_mut().filter(|e| e.key() == key) {
                    if e.previous.is_some() || writes[e.role].is_some() {
                        settle.insert((key.clone(), e.role), (client.pid, now + 1400));
                        e.previous = None
                    }
                }
            }
            if finished != staged {
                self.persist(&finished)?
            }
            Ok(())
        })();
        if let Err(err) = result {
            let rollback = (|| -> Result<()> {
                for r in (0..attempted).rev() {
                    if let Some(want) = &writes[r] {
                        if same(&self.backend.read(&client, r)?, want) {
                            self.commit(&client, r, &pair[r])?;
                        }
                    }
                }
                if staged != self.changes {
                    self.persist(&self.changes)?
                }
                Ok(())
            })();
            if let Err(failure) = rollback {
                self.changes = staged;
                return Err(anyhow!("{err:#}，回退待重试 · {failure:#}"));
            }
            return Err(err);
        }
        self.changes = finished;
        self.external = external;
        self.settling = settle;
        Ok(())
    }
    fn groups(&self) -> BTreeMap<String, Vec<Change>> {
        let mut groups: BTreeMap<String, Vec<Change>> = BTreeMap::new();
        for c in &self.changes {
            groups.entry(c.key()).or_default().push(c.clone());
        }
        groups
    }
    fn instances(&mut self, c: &Change, recovery: bool) -> Result<Vec<Client>> {
        let mut live = self.backend.instances(c, recovery)?;
        let key = c.key();
        live.retain(|app| app.key() == key);
        if let Some(pid) = self.last_owner.get(&key) {
            live.sort_by_key(|a| a.pid != *pid)
        }
        Ok(live)
    }
    fn idle_error(&mut self, key: &str, name: &str, now: u64, e: &anyhow::Error) -> bool {
        // Do not swallow journal/rollback/identity failures or match error text.
        let Some(RouteError(code)) = e.downcast_ref::<RouteError>() else {
            return false;
        };
        if !matches!(*code, 0x80070057 | 0x80070002 | 0x80070490 | 0x80070005) {
            return false;
        }
        if !self.idle_retry.contains_key(key) {
            self.events
                .push(format!("{name} · 暂无可用播放会话，稍后重试 · {e:#}"));
        }
        self.idle_retry
            .insert(key.to_owned(), now.saturating_add(30_000));
        true
    }
    pub fn restore(&mut self, now: u64) -> Result<Vec<String>> {
        self.restore_internal(now, false)
    }
    fn restore_internal(&mut self, now: u64, startup: bool) -> Result<Vec<String>> {
        self.load()?;
        let mut errors = Vec::new();
        for (key, entries) in self.groups() {
            let first = &entries[0];
            let result = (|| -> Result<()> {
                let live = self.instances(first, true)?;
                if live.is_empty() {
                    for c in &entries {
                        if c.closed_recoverable() {
                            if self.deleted_output(&c.before) {
                                let mut fallback = c.clone();
                                fallback.before.clear();
                                fallback.original = Some(StoredOutput::default());
                                self.backend.restore_closed(&fallback)?
                            } else {
                                self.backend.restore_closed(c)?
                            }
                        }
                    }
                    // Keep inactive applications until the live Windows policy cache can be verified.
                    return Ok(());
                }
                if first.app_id.is_some() {
                    let (_, prefs) = self.pair(&live)?;
                    if entries.iter().any(|e| {
                        prefs[e.role].is_empty()
                            && unpack_endpoint(&e.applied)
                                .is_some_and(|id| !self.backend.endpoint_active(id))
                    }) {
                        self.deferred.insert(key.clone());
                        return Ok(());
                    }
                }
                self.deferred.remove(&key);
                self.switch(&live, None, now)
            })();
            if let Err(e) = result {
                // Startup immediately reconciles live sessions using the actual
                // audio owner rather than an arbitrary idle helper PID.
                if !startup || !self.idle_error(&key, basename(&first.path), now, &e) {
                    errors.push(format!("{} · 恢复输出失败，{e:#}", basename(&first.path)))
                }
            }
        }
        self.restored = true;
        Ok(errors)
    }
    fn should_rebind(
        &self,
        key: &str,
        app: &Session,
        streams: &[&Session],
        goal: &str,
        devices: &[Device],
        now: u64,
    ) -> bool {
        // Only request the endpoint which already carries the live stream.
        // Never use a third bus or Windows' global default as a stepping stone.
        if !self.bypass.seen.get(&app.pid).is_some_and(|o| {
            o.last == now && now.saturating_sub(o.since) >= 800 && o.target == goal
        }) || self.rebinds.get(key).is_some_and(|r| {
            same(&r.target, goal)
                && (if r.same_flow(app, goal) {
                    r.attempts >= 2 || now < r.resume.saturating_add(1400)
                } else {
                    now < r.resume.saturating_add(600)
                })
        }) || self.external.keys().any(|(owner, _)| owner == key)
            || self.last_owner.get(key) != Some(&app.pid)
            || streams
                .iter()
                .any(|s| s.audible && !same(&s.device, &app.device))
        {
            return false;
        }
        let output = |id: &str| devices.iter().find(|d| !d.input && same(&d.id, id));
        let (Some(from), Some(to)) = (output(&app.device), output(goal)) else {
            return false;
        };
        (from.r#virtual || to.r#virtual)
            && !same(goal, &app.device)
            && self.backend.endpoint_active(goal)
            && self.backend.endpoint_active(&app.device)
    }
    pub fn reconcile(
        &mut self,
        catalog: &Catalog,
        p: &Profile,
        devices: &[Device],
        ports: &[PortStatus],
        apps: &[Session],
        now: u64,
    ) -> Result<Vec<String>> {
        let mut errors = Vec::new();
        self.mismatches.clear();
        self.actual.clear();
        self.events.clear();
        if !self.restored {
            errors.extend(self.restore_internal(now, true)?)
        }
        self.settling.retain(|_, (_, until)| *until >= now);
        self.external
            .retain(|_, hold| !self.backend.owner_exited(&hold.client));
        self.bypass
            .seen
            .retain(|pid, _| apps.iter().any(|a| a.pid == *pid));
        let target = |app: &Session| destination(p, devices, ports, catalog, app);
        let mut groups: BTreeMap<String, Vec<&Session>> = BTreeMap::new();
        for app in apps {
            if app.pid == 0
                || app.pid == std::process::id()
                || self.backend.is_ours(app.app_id.as_deref())
            {
                continue;
            }
            if let Some(path) = app.path.as_ref().filter(|v| same(basename(v), &app.name)) {
                groups
                    .entry(owner(path, app.app_id.as_deref()))
                    .or_default()
                    .push(app);
            } else {
                let list: Vec<_> = apps.iter().filter(|s| s.pid == app.pid).collect();
                if self.bypass.check(app.pid, &list, target(app), catalog, now)
                    && self.mismatches.insert(app.key())
                {
                    errors.push(format!(
                        "{} · 无法核实程序路径，请在应用内选择目标设备",
                        app.name
                    ))
                }
            }
        }
        let mut active = HashSet::new();
        for (key, mut streams) in groups {
            active.insert(key.clone());
            streams.sort_by_key(|s| !s.audible);
            let app = streams[0];
            let audible = streams.iter().any(|s| s.audible);
            // A Chromium helper may reject policy calls until the real renderer
            // exists. Its cooldown must not apply to a newly opened audio session.
            let identity = (app.pid, app.started, app.stream);
            if audible || (!app.device.is_empty() && self.idle_stream.get(&key) != Some(&identity))
            {
                self.idle_retry.remove(&key);
                self.idle_stream.remove(&key);
            } else if self.idle_retry.get(&key).is_some_and(|until| now < *until) {
                continue;
            }
            if self.deferred.contains(&key) {
                if self.changes.iter().filter(|c| c.key() == key).any(|e| {
                    unpack_endpoint(&e.applied)
                        .is_some_and(|id| !devices.iter().any(|d| same(&d.id, id)))
                }) {
                    continue;
                }
                let pending = self.changes.iter().find(|e| e.key() == key).cloned();
                if let Some(c) = pending {
                    let mut live = self.instances(&c, true)?;
                    live.sort_by_key(|c| c.pid != app.pid);
                    if !live.is_empty() {
                        if let Err(e) = self.switch(&live, None, now) {
                            if audible || !self.idle_error(&key, &app.name, now, &e) {
                                errors.push(format!("{} · 恢复输出失败，{e:#}", app.name));
                                if audible {
                                    self.mismatches.insert(app.key());
                                }
                            }
                            continue;
                        }
                    }
                }
                self.deferred.remove(&key);
            }
            let mut used = HashSet::new();
            let ids: Vec<_> = streams
                .iter()
                .filter(|s| used.insert(s.pid))
                .map(|s| Client {
                    pid: s.pid,
                    path: s.path.clone().unwrap(),
                    app_id: s.app_id.clone(),
                    started: s.started,
                })
                .collect();
            if !app.hint.is_empty() {
                self.hints.insert(key.clone(), app.hint.clone());
            }
            let goal = target(app);
            // A candidate with no open session is best effort. Its first real
            // session will be verified and reported normally.
            if !audible && streams.iter().all(|s| s.device.is_empty()) {
                let Some(want) = goal.map(endpoint_id) else {
                    continue;
                };
                // Process discovery cannot distinguish the audio owner from a
                // chromium utility PID. Prime new assignments, never undo an
                // already verified pair from a sessionless sibling's empty read.
                if (0..2).all(|r| {
                    self.changes.iter().any(|e| {
                        e.role == r
                            && e.key() == key
                            && e.previous.is_none()
                            && same(&e.applied, &want)
                    })
                }) {
                    continue;
                }
            }
            if self.holding(&key, goal, now) {
                continue;
            }
            match self.switch(&ids, goal, now) {
                Err(e) => {
                    self.bypass.seen.remove(&app.pid);
                    if !audible && self.idle_error(&key, &app.name, now, &e) {
                        self.idle_stream.insert(key.clone(), identity);
                        continue;
                    }
                    if audible {
                        self.mismatches.insert(app.key());
                    }
                    errors.push(format!("{} · {e:#}", app.name))
                }
                Ok(()) => {
                    self.idle_retry.remove(&key);
                    let warning = self.bypass.check(app.pid, &streams, goal, catalog, now);
                    // Verified signal on the requested endpoint closes this episode even if
                    // the player later reuses the same PID and audio-session identifier.
                    if let Some(want) = goal {
                        if streams.iter().any(|s| s.audible && same(&s.device, want))
                            && !streams.iter().any(|s| s.audible && !same(&s.device, want))
                        {
                            if let Some(r) = self.rebinds.remove(&key) {
                                self.events.push(format!(
                                    "{} pid={} stream={} confirmed={} attempts={}",
                                    app.name, app.pid, app.stream, want, r.attempts
                                ));
                            }
                        } else if self
                            .rebinds
                            .get(&key)
                            .is_some_and(|r| !same(&r.target, want))
                        {
                            self.rebinds.remove(&key);
                        }
                    }
                    if let Some(want) = goal
                        .filter(|want| self.should_rebind(&key, app, &streams, want, devices, now))
                    {
                        // Replay only the device already producing the sound, never
                        // a different mix bus. Re-check both roles before writing.
                        let attempts = self
                            .rebinds
                            .get(&key)
                            .filter(|r| r.same_flow(app, want))
                            .map_or(1, |r| r.attempts + 1);
                        let result =
                            self.switch_from(&ids[..1], Some(&app.device), now, Some(want));
                        self.rebinds.insert(
                            key.clone(),
                            Rebind {
                                pid: app.pid,
                                started: app.started,
                                target: want.to_owned(),
                                stream: app.stream,
                                source: app.device.clone(),
                                attempts,
                                resume: if result.is_ok() {
                                    now + if attempts == 1 { 160 } else { 480 }
                                } else {
                                    now
                                },
                            },
                        );
                        self.events.push(format!(
                            "{} pid={} stream={} actual={} target={} retry={attempts} accepted={}",
                            app.name,
                            app.pid,
                            app.stream,
                            app.device,
                            want,
                            result.is_ok()
                        ));
                        if let Err(e) = result {
                            errors.push(format!("{} · 重新分流失败，{e:#}", app.name));
                        } else {
                            self.bypass.seen.remove(&app.pid);
                        }
                        continue;
                    }
                    if warning {
                        let held = self.external.keys().any(|(owner, _)| owner == &key);
                        let reason = if held {
                            "manual"
                        } else if self.last_owner.get(&key) != Some(&app.pid) {
                            "owner"
                        } else if streams
                            .iter()
                            .any(|s| s.audible && !same(&s.device, &app.device))
                        {
                            "multiple"
                        } else if self.rebinds.get(&key).is_some_and(|v| v.attempts >= 2) {
                            "stream-pinned"
                        } else {
                            "endpoint"
                        };
                        if self.bypass.seen.get(&app.pid).is_some_and(|v| !v.logged) {
                            if let Some(v) = self.bypass.seen.get_mut(&app.pid) {
                                v.logged = true;
                            }
                            self.events.push(format!(
                                "{} pid={} stream={} mismatch={} attempts={}",
                                app.name,
                                app.pid,
                                app.stream,
                                reason,
                                self.rebinds.get(&key).map_or(0, |r| r.attempts)
                            ));
                        }
                        self.mismatches.insert(app.key());
                        let label = |id: &str| {
                            devices
                                .iter()
                                .find(|d| !d.input && same(&d.id, id))
                                .map_or("未知设备", |d| d.name.as_str())
                        };
                        let actual = devices
                            .iter()
                            .find(|d| !d.input && same(&d.id, &app.device));
                        if streams
                            .iter()
                            .all(|s| !s.audible || same(&s.device, &app.device))
                        {
                            if let Some(d) = actual {
                                let channel = if d.r#virtual {
                                    ports
                                        .iter()
                                        .find(|p| p.enabled && same(&p.id, &d.id))
                                        .and_then(|p| p.key.strip_prefix("speaker:"))
                                } else {
                                    Some("unassigned")
                                };
                                if let Some(channel) = channel {
                                    self.actual.insert(app.key(), channel.to_owned());
                                }
                            }
                        }
                        errors.push(format!(
                            "{} 仍从「{}」播放，未切到「{}」。请在应用内选默认输出并重新开始播放。",
                            app.name,
                            label(&app.device),
                            label(goal.unwrap_or_default())
                        ))
                    }
                }
            }
        }
        for (key, entries) in self.groups() {
            if active.contains(&key)
                || self.deferred.contains(&key)
                || self.idle_retry.get(&key).is_some_and(|until| now < *until)
            {
                continue;
            }
            let c = &entries[0];
            let dummy = Client {
                path: c.path.clone(),
                app_id: c.app_id.clone(),
                pid: 0,
                started: 0,
            };
            let paused = dummy.session(self.hints.get(&key).cloned().unwrap_or_default());
            let goal = if self.backend.is_ours(c.app_id.as_deref()) {
                None
            } else {
                target(&paused)
            };
            if self.holding(&key, goal, now) {
                continue;
            }
            if goal.is_some_and(|id| entries.iter().all(|e| same(&e.applied, &endpoint_id(id)))) {
                continue;
            }
            let live = self.instances(c, false)?;
            if !live.is_empty() {
                match self.switch(&live, goal, now) {
                    Err(err) if !self.idle_error(&key, &paused.name, now, &err) => {
                        errors.push(format!("{} · {err:#}", paused.name))
                    }
                    Ok(()) => {
                        self.idle_retry.remove(&key);
                    }
                    _ => {}
                }
            }
        }
        for e in &self.changes {
            active.insert(e.key());
        }
        self.rebinds
            .retain(|key, r| active.contains(key) || now < r.resume + 5000);
        self.idle_retry.retain(|k, _| active.contains(k));
        self.idle_stream
            .retain(|k, _| self.idle_retry.contains_key(k));
        self.hints.retain(|k, _| active.contains(k));
        self.last_owner.retain(|k, _| active.contains(k));
        Ok(errors)
    }
}
