#![windows_subsystem = "windows"]
use flow_device_host::{audio, pipe};
mod defaults;
mod host;
mod imports;
mod usb;

use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};
use windows_sys::Win32::System::SystemInformation::{GetSystemTime, GetTickCount64};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const N: usize = 13;
fn now() -> u64 {
    unsafe { GetTickCount64() }
}
fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("local app data")).join("FDRFlow")
}
fn persist(path: &Path, value: &impl Serialize, empty: bool) -> Result<()> {
    if empty {
        match fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => return Ok(()),
        }
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec(value)?)?;
    fs::rename(tmp, path)?;
    Ok(())
}
// Called on management threads only. Keep the existing JSONL diagnostics schema.
fn log(stage: &str, result: &str, device: &str, detail: impl AsRef<str>, ms: Option<u64>) {
    static LOCK: Mutex<()> = Mutex::new(());
    static SESSION: OnceLock<String> = OnceLock::new();
    let Ok(_guard) = LOCK.lock() else { return };
    let session = SESSION.get_or_init(|| format!("{:016x}{:016x}", now(), std::process::id()));
    let path = home().join("host.log");
    if fs::metadata(&path).is_ok_and(|v| v.len() > 4 * 1024 * 1024) {
        let _ = fs::rename(path.with_extension("log.1"), path.with_extension("log.2"));
        let _ = fs::rename(&path, path.with_extension("log.1"));
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let mut t = Default::default();
        unsafe { GetSystemTime(&mut t) };
        let time = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
        );
        let detail = detail.as_ref().replace(
            &std::env::var("USERPROFILE").unwrap_or_else(|_| "%USERPROFILE%".into()),
            "%USERPROFILE%",
        );
        let line = serde_json::json!({"time":time,"session":session,"version":env!("CARGO_PKG_VERSION"),"component":"host","stage":stage,"result":result,"device":device,"detail":detail,"ms":ms,"count":1,"code":null,"skipped":0,"first":null});
        let _ = writeln!(f, "{line}");
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Command {
    action: String,
    buffer: Option<String>,
    layout: Option<[DeviceRequest; N]>,
    keep_alive: Option<bool>,
    defaults: Option<Preferences>,
    #[serde(default)]
    prepare_only: bool,
    retry_key: Option<String>,
}
#[derive(Deserialize, Clone, Default)]
#[serde(rename_all = "PascalCase")]
struct DeviceRequest {
    key: String,
    name: String,
    enabled: bool,
}
#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct Preferences {
    output: String,
    input: String,
    priority: Vec<String>,
    reapply: String,
}
#[derive(Serialize, Clone, Default, PartialEq)]
#[serde(rename_all = "PascalCase")]
struct Status {
    key: String,
    id: String,
    name: String,
    error: String,
    busy: bool,
    enabled: bool,
    stage: String,
    retryable: bool,
    wanted: bool,
}
fn start() -> Result<()> {
    let Some(server) = pipe::Server::new()? else {
        return Ok(());
    };
    fs::create_dir_all(home())?;
    host::serve(server)
}
fn main() {
    if let Err(e) = start() {
        log("host", "failed", "", e.to_string(), None);
        std::process::exit(1)
    }
}
