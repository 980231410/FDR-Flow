//! Uninstaller only. Paths, endpoint IDs and serials are never accepted from the command line.
use crate::{
    instance::Instance,
    process,
    registry::{Key, MACHINE},
    wide,
};
use anyhow::{ensure, Context, Result};
use std::{
    mem::size_of,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Devices::DeviceAndDriverInstallation::*, Foundation::*, System::Registry::RegDeleteTreeW,
    UI::Shell::IsUserAnAdmin,
};
const ENUM: &str = r"SYSTEM\CurrentControlSet\Enum";
const MM: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio";
const PARENT: &str = "{b3f8fa53-0004-438e-9003-51a46e139bfc},2";
const MODEL: &str = "{b3f8fa53-0004-438e-9003-51a46e139bfc},6";
fn guid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 38
        && b[0] == b'{'
        && b[37] == b'}'
        && (1..37).all(|i| {
            if matches!(i, 9 | 14 | 19 | 24) {
                b[i] == b'-'
            } else {
                b[i].is_ascii_hexdigit()
            }
        })
        && b.iter().any(|x| x.is_ascii_hexdigit() && *x != b'0')
}
struct DeviceSet(HDEVINFO);
impl Drop for DeviceSet {
    fn drop(&mut self) {
        unsafe {
            SetupDiDestroyDeviceInfoList(self.0);
        }
    }
}
fn gone(code: u32) -> bool {
    matches!(
        code,
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | 0xe000020b
    )
}
fn removed(id: &str) -> Result<bool> {
    Ok(Key::open(MACHINE, &format!(r"{ENUM}\{id}"), false)?.is_none())
}
fn remove_instance(id: &str) -> Result<bool> {
    if Key::open(MACHINE, &format!(r"{ENUM}\{id}"), false)?.is_none() {
        return Ok(false);
    }
    unsafe {
        let raw = SetupDiCreateDeviceInfoList(null(), null_mut());
        if raw == -1 {
            return Err(std::io::Error::last_os_error().into());
        }
        let set = DeviceSet(raw);
        let mut data = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as _,
            ..Default::default()
        };
        if SetupDiOpenDeviceInfoW(set.0, wide(id).as_ptr(), null_mut(), 0, &mut data) == 0 {
            let e = GetLastError();
            if gone(e) {
                return Ok(false);
            }
            return Err(std::io::Error::from_raw_os_error(e as i32).into());
        }
        let mut reboot = 0;
        if DiUninstallDevice(null_mut(), set.0, &data, 0, &mut reboot) == 0 {
            let rc = GetLastError();
            if !gone(rc) {
                return Err(std::io::Error::from_raw_os_error(rc as i32).into());
            }
        }
        Ok(reboot != 0)
    }
}
#[derive(Debug)]
struct Plan {
    root: String,
    model: String,
    interface_ids: Vec<String>,
    nodes: Vec<String>,
    flow: &'static str,
    prefix: &'static str,
    present: bool,
}
impl Plan {
    fn new(n: u8) -> Result<Self> {
        ensure!((1..=14).contains(&n), "设备序号越界");
        let base = format!(r"USB\VID_FFFF&PID_FD{n:02X}");
        let root = format!(r"{base}\FDMIXER-{n:02}");
        let interface = format!("{base}&MI_00");
        let model = format!("FD Mixer {n:02} ");
        let root_key = Key::open(MACHINE, &format!(r"{ENUM}\{root}"), false)?;
        let group = match &root_key {
            None => None,
            Some(k) => Some(
                k.string("ContainerID")?
                    .filter(|s| guid(s))
                    .context("设备容器无效")?,
            ),
        };
        let mut ids = Vec::new();
        if let Some(k) = Key::open(MACHINE, &format!(r"{ENUM}\{interface}"), false)? {
            for instance in k.names()? {
                let Some(key) = k.child(&instance, false)? else {
                    continue;
                };
                let Some(container) = key.string("ContainerID")?.filter(|s| guid(s)) else {
                    continue;
                };
                if group
                    .as_ref()
                    .is_some_and(|id| !id.eq_ignore_ascii_case(&container))
                {
                    continue;
                }
                if !key
                    .string("FriendlyName")?
                    .is_some_and(|name| name.starts_with(&model))
                {
                    continue;
                }
                ensure!(group.is_some(), "缺少主设备，无法验证关联接口");
                ids.push(format!(r"{interface}\{instance}"))
            }
        }
        let (flow, prefix) = if n <= 8 || n == 14 {
            ("Render", "{0.0.0.00000000}.")
        } else {
            ("Capture", "{0.0.1.00000000}.")
        };
        let mut plan = Self {
            root,
            model,
            interface_ids: ids,
            nodes: vec![],
            flow,
            prefix,
            present: group.is_some(),
        };
        if let Some(key) = Key::open(MACHINE, &format!(r"{MM}\{flow}"), false)? {
            for id in key.names()?.into_iter().filter(|s| guid(s)) {
                if let Some(properties) = key.child(&format!(r"{id}\Properties"), false)? {
                    if plan.matches(&properties).unwrap_or(false) {
                        plan.nodes.push(id)
                    }
                }
            }
        }
        Ok(plan)
    }
    fn matches(&self, k: &Key) -> Result<bool> {
        Ok(k.string(MODEL)?.is_some_and(|s| s.starts_with(&self.model))
            && k.string(PARENT)?.is_some_and(|p| {
                p.strip_prefix("{1}.").is_some_and(|tail| {
                    self.interface_ids
                        .iter()
                        .any(|id| id.eq_ignore_ascii_case(tail))
                })
            }))
    }
    fn execute(&self) -> Result<&'static str> {
        if !self.present {
            return Ok("absent");
        }
        // Retain the verified instance list while PnP removes the parent tree.
        // A fresh enumeration after removing the parent can no longer prove ownership.
        let ids: Vec<_> = self
            .nodes
            .iter()
            .map(|k| format!(r"SWD\MMDEVAPI\{}{k}", self.prefix))
            .chain(self.interface_ids.iter().cloned())
            .chain(std::iter::once(self.root.clone()))
            .collect();
        let mut pending = ids.clone();
        let mut restart = false;
        let mut failures = Vec::new();
        for delay in [0, 80, 220, 500] {
            if delay != 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            failures.clear();
            for id in &pending {
                match remove_instance(id) {
                    Ok(reboot) => restart |= reboot,
                    Err(e) => failures.push(format!("{id}: {e:#}")),
                }
            }
            pending.clear();
            for id in &ids {
                if !removed(id)? {
                    pending.push(id.clone());
                }
            }
            if pending.is_empty() {
                break;
            }
            if restart && failures.is_empty() {
                return Ok("restart");
            }
        }
        ensure!(
            pending.is_empty(),
            "设备实例仍在使用 {:?} {}",
            pending,
            failures.join(" / ")
        );
        // MMDevices is an OS-owned history. Never take ownership or rewrite its ACL.
        // Only a confirmed disconnected cache may survive an access-denied response.
        let mut history = false;
        for k in &self.nodes {
            let path = format!(r"{MM}\{}\{k}", self.flow);
            let Some(props) = Key::open(MACHINE, &format!(r"{path}\Properties"), false)? else {
                continue;
            };
            ensure!(self.matches(&props)?, "设备归属已改变");
            drop(props);
            let mut state = None;
            for delay in [0, 50, 150, 300] {
                if delay > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(delay));
                }
                let Some(key) = Key::open(MACHINE, &path, false)? else {
                    state = None;
                    break;
                };
                state = key.dword("DeviceState")?;
                if disconnected(state) {
                    break;
                }
            }
            if Key::open(MACHINE, &path, false)?.is_none() {
                continue;
            }
            ensure!(
                disconnected(state),
                "音频端点仍在线或未确认移除 {k} {state:?}"
            );
            let Some(props) = Key::open(MACHINE, &format!(r"{path}\Properties"), false)? else {
                continue;
            };
            ensure!(
                self.matches(&props)?
                    && removed(&self.root)?
                    && removed(&format!(r"SWD\MMDEVAPI\{}{k}", self.prefix))?,
                "设备已重新连接或归属已变"
            );
            drop(props);
            let rc = unsafe { RegDeleteTreeW(MACHINE, wide(&path).as_ptr()) };
            if rc == ERROR_ACCESS_DENIED {
                if let Some(remnant) = Key::open(MACHINE, &path, false)? {
                    ensure!(
                        disconnected(remnant.dword("DeviceState")?) && removed(&self.root)?,
                        "设备仍在线"
                    );
                    history = true;
                }
            } else if rc != 0 && !gone(rc) {
                return Err(std::io::Error::from_raw_os_error(rc as i32).into());
            }
        }
        Ok(if restart {
            "restart"
        } else if history {
            "removed-os-cache"
        } else {
            "removed"
        })
    }
}
fn disconnected(state: Option<u32>) -> bool {
    // DEVICE_STATE_NOTPRESENT. Neither disabled nor unplugged is proof of removal.
    state.is_some_and(|v| v & 0xf == 4)
}
#[test]
fn retained_history_is_not_a_live_device() {
    assert!(disconnected(Some(4)));
    for s in [None, Some(0), Some(1), Some(2), Some(8), Some(5)] {
        assert!(!disconnected(s));
    }
    assert!(!gone(ERROR_ACCESS_DENIED));
}
pub fn uninstall(mut log: impl FnMut(u8, &str, &str)) -> Result<i32> {
    if unsafe { IsUserAnAdmin() } == 0 {
        return Ok(5);
    }
    let Some(_gate) = Instance::claim()? else {
        return Ok(3);
    };
    if process::list()?
        .iter()
        .any(|(_, n)| n.eq_ignore_ascii_case("FDDeviceHost.exe"))
    {
        return Ok(3);
    }
    let mut exit = 0;
    for n in 1..=14 {
        match Plan::new(n).and_then(|plan| plan.execute()) {
            Ok(s) => {
                log(
                    n,
                    s,
                    if s == "removed-os-cache" {
                        "设备实例已移除，Windows 保留受保护的非在场端点历史"
                    } else {
                        ""
                    },
                );
                if s == "restart" && exit == 0 {
                    exit = 3010
                }
            }
            Err(e) => {
                log(n, "failed", &format!("{e:#}"));
                exit = 8
            }
        }
    }
    Ok(exit)
}
#[test]
fn reject_unknown_instances() {
    assert!(!guid(""));
    assert!(!guid("{00000000-0000-0000-0000-000000000000}"));
    assert!(guid("{b3f8fa53-0004-438e-9003-51a46e139bfc}"));
    assert!(!guid(r"{b3f8fa53-0004-438e-9003-51a46e139bfc}\Else"));
    assert!(Plan::new(0).is_err() && Plan::new(15).is_err())
}
#[test]
#[ignore = "read-only ownership audit, does not call SetupAPI removal"]
fn ownership_is_exact() {
    let mut owned = 0;
    for n in 1..=14 {
        let plan = Plan::new(n).unwrap();
        println!(
            "port {n}: present={} interfaces={} registrations={}",
            plan.present,
            plan.interface_ids.len(),
            plan.nodes.len()
        );
        if plan.present {
            assert!(!plan.interface_ids.is_empty() && !plan.nodes.is_empty());
            owned += 1
        }
    }
    assert_eq!(owned, 14)
}
