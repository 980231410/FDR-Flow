//! Per-application render preferences. No master or per-session volume setters.
use crate::{
    audio::{ApplicationRoutes, Audio},
    process,
    registry::{Key, CURRENT, MACHINE},
};
use anyhow::{ensure, Context, Result};
use flow_control::{
    catalog::{basename, same},
    policy::{endpoint_id, Change, Client, Playback, RouteError, StoredOutput},
};

pub struct WindowsPlayback {
    routes: Option<ApplicationRoutes>,
    own: Option<String>,
    session: u32,
    audio: Audio,
}
fn error(e: windows::core::Error) -> anyhow::Error {
    RouteError(e.code().0 as u32).into()
}
fn preference(path: &str, app_id: Option<&str>, write: bool) -> Result<Option<Key>> {
    let Some(nt) = process::nt_path(path) else {
        return Ok(None);
    };
    let identity = app_id.unwrap_or(&nt);
    let Some(root) = Key::open(
        CURRENT,
        r"Software\Microsoft\Multimedia\Audio\DefaultEndpoint",
        false,
    )?
    else {
        return Ok(None);
    };
    for name in root.names()? {
        let Some(key) = root.child(&name, false)? else {
            continue;
        };
        if key
            .string("")?
            .as_deref()
            .is_some_and(|v| same(v, identity))
        {
            if !write {
                return Ok(Some(key));
            }
            if let Some(k) = root.child(&name, true)? {
                ensure!(
                    k.string("")?
                        .as_deref()
                        .is_some_and(|id| same(id, identity)),
                    "应用偏好已更改"
                );
                return Ok(Some(k));
            }
        }
    }
    Ok(None)
}
impl WindowsPlayback {
    pub fn new() -> Result<Self> {
        let audio = Audio::new(false)?;
        let session = process::current_session()?;
        let own = process::Process::open(std::process::id())?.app_id();
        Ok(Self {
            routes: None,
            own,
            session,
            audio,
        })
    }
    fn api(&mut self) -> Result<&ApplicationRoutes> {
        if self.routes.is_none() {
            self.routes = Some(
                ApplicationRoutes::activate()
                    .map_err(error)
                    .context("当前 Windows 无法使用应用分流接口")?,
            )
        }
        Ok(self.routes.as_ref().unwrap())
    }
    pub fn probe(&mut self) -> Result<()> {
        let api = self.api()?;
        for role in 0..2 {
            api.read(std::process::id(), role).map_err(error)?;
        }
        Ok(())
    }
    fn verify(&self, c: &Client) -> Result<Option<process::Process>> {
        match process::verify(c, self.session) {
            Ok(p) => Ok(Some(p)),
            Err(err)
                if err
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
                    && c.app_id.is_none()
                    && crate::sessions::verified_identity(c, self.session) =>
            {
                Ok(None)
            }
            Err(err) => {
                if err
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.raw_os_error() == Some(87))
                {
                    return Err(RouteError(0x80070057).into());
                }
                Err(err)
            }
        }
    }
}
impl Playback for WindowsPlayback {
    fn owner_exited(&self, client: &Client) -> bool {
        match process::Process::open(client.pid) {
            Ok(p) => {
                let started = p.started();
                p.exit_code().is_some_and(|code| code != 259)
                    || (client.started != 0 && started != 0 && started != client.started)
            }
            Err(e) => e.raw_os_error() == Some(87),
        }
    }
    fn is_ours(&self, id: Option<&str>) -> bool {
        self.own.as_deref().zip(id).is_some_and(|(a, b)| same(a, b))
    }
    fn read(&mut self, c: &Client, role: usize) -> Result<String> {
        let _hold = self.verify(c)?;
        self.api()?.read(c.pid, role).map_err(error)
    }
    fn write(&mut self, c: &Client, role: usize, value: &str) -> Result<()> {
        let _hold = self.verify(c)?;

        let full = if value.starts_with('{') {
            endpoint_id(value)
        } else {
            value.to_string()
        };
        self.api()?.write(c.pid, role, &full).map_err(error)
    }
    fn stored(&mut self, c: &Client, role: usize) -> Result<Option<StoredOutput>> {
        ensure!(role < 2, "无效播放角色");
        let Some(key) = preference(&c.path, c.app_id.as_deref(), false)? else {
            return Ok(Some(StoredOutput::default()));
        };
        let slot = format!("{role:03}_000");
        Ok(Some(StoredOutput {
            device: key.string(&slot)?,
            container: key.string(&format!("{slot}_p"))?,
        }))
    }
    fn restore_closed(&mut self, c: &Change) -> Result<()> {
        if !c.closed_recoverable() {
            return Ok(());
        }
        let Some(key) = preference(&c.path, c.app_id.as_deref(), true)? else {
            return Ok(());
        };
        let slot = format!("{:03}_000", c.role);
        let Some(v) = c.original.as_ref() else {
            return Ok(());
        };
        if key
            .string(&slot)?
            .as_deref()
            .is_some_and(|s| same(s, &c.applied))
        {
            key.put(&format!("{slot}_p"), v.container.as_deref())?;
            key.put(&slot, v.device.as_deref())?;
        }
        Ok(())
    }
    fn instances(&mut self, c: &Change, recover: bool) -> Result<Vec<Client>> {
        let mut clients = Vec::new();
        let filename = basename(&c.path);
        for (pid, exe) in process::list()? {
            if pid == 0 || pid == std::process::id() || process::session(pid) != Some(self.session)
            {
                continue;
            }
            if !same(&exe, filename) && (!recover || c.app_id.is_none()) {
                continue;
            }
            let Ok(p) = process::Process::open(pid) else {
                continue;
            };
            let id = p.app_id();
            if !same(
                id.as_deref().unwrap_or(""),
                c.app_id.as_deref().unwrap_or(""),
            ) {
                continue;
            }
            let Ok(path) = p.path() else { continue };
            if same(&path, &c.path) || (recover && id.is_some()) {
                clients.push(Client {
                    pid,
                    started: p.started(),
                    path,
                    app_id: id,
                });
            }
        }
        Ok(clients)
    }
    fn endpoint_removed(&self, id: &str) -> bool {
        // A disabled or unplugged headset remains a valid user preference. Require
        // both MMDevice not-found and absence of the registered render endpoint.
        let Some(guid) = id.strip_prefix("{0.0.0.00000000}.") else {
            return false;
        };
        if guid.len() != 38
            || !guid.starts_with('{')
            || !guid.ends_with('}')
            || !guid[1..37]
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b'-')
        {
            return false;
        }
        if !self
            .audio
            .device(id)
            .is_err_and(|e| matches!(e.code().0 as u32, 0x80070490 | 0x80070002))
        {
            return false;
        }
        let path =
            format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\{guid}");
        matches!(Key::open(MACHINE, &path, false), Ok(None))
    }
    fn endpoint_active(&self, id: &str) -> bool {
        self.audio.enabled(id).ok() == Some(Some(true))
    }
}
