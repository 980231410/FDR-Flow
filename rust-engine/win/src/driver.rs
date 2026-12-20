//! Controller readiness is established by "usbip port", not a service key alone.
use crate::{
    now,
    registry::{Key, MACHINE},
};
use anyhow::{Context, Result};
use std::{
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering::*},
    thread,
    time::Duration,
};
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
#[repr(i32)]
pub enum Status {
    Ready = 0,
    Missing = 4,
    Incomplete = 5,
    Waiting = 6,
    QueryFailed = 7,
    Restart = 3010,
}
impl Status {
    pub fn message(self) -> &'static str {
        match self {
            Self::Ready => "USB/IP 已就绪",
            Self::Missing => "未安装 USB/IP，请重新运行 FDR Flow 安装程序。安装完成后重试。",
            Self::Incomplete => "USB/IP 文件或服务不完整，或服务已禁用。请修复驱动。",
            Self::Waiting => "USB/IP 控制器正在启动，请稍后重试。",
            Self::QueryFailed => "无法查询 USB/IP 控制器，请检查驱动和权限。",
            Self::Restart => "请重启 Windows 完成驱动安装。",
        }
    }
}
static VALID: AtomicU64 = AtomicU64::new(0);
pub fn invalidate() {
    VALID.store(0, Release)
}
pub fn path() -> PathBuf {
    PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into()))
        .join("USBip/usbip.exe")
}
pub fn inspect(timeout_ms: u64) -> Status {
    if now() < VALID.load(Acquire) {
        return Status::Ready;
    }
    let result = probe(timeout_ms).unwrap_or(Status::QueryFailed);
    if result == Status::Ready {
        VALID.store(now() + 5000, Release)
    }
    result
}
fn probe(timeout_ms: u64) -> Result<Status> {
    let exe = path();
    let present = exe.try_exists()?;
    let service = Key::open(
        MACHINE,
        r"SYSTEM\CurrentControlSet\Services\usbip2_ude",
        false,
    )?;
    if !present && service.is_none() {
        return Ok(Status::Missing);
    }
    let Some(key) = service else {
        return Ok(Status::Incomplete);
    };
    if !present || key.dword("Start")?.unwrap_or(4) == 4 {
        return Ok(Status::Incomplete);
    }
    let deadline = now() + timeout_ms;
    loop {
        let mut child = Command::new(&exe)
            .arg("port")
            .current_dir(exe.parent().context("USB/IP 路径无效")?)
            .creation_flags(0x08000000)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let end = (now() + 1800).min(deadline);
        let timed_out = loop {
            if let Some(code) = child.try_wait()? {
                if code.success() {
                    return Ok(Status::Ready);
                }
                break false;
            }
            if now() >= end {
                let _ = child.kill();
                let _ = child.wait();
                break true;
            }
            thread::sleep(Duration::from_millis(15));
        };
        if now() + 350 >= deadline {
            return Ok(if timed_out {
                Status::QueryFailed
            } else {
                Status::Waiting
            });
        }
        thread::sleep(Duration::from_millis(350))
    }
}
