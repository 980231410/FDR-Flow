//! Control-side compact JSONL journal. Never called from the render or capture path.
use crossbeam_channel::{bounded, Receiver, Sender};
use flow_win::now;
use serde_json::json;
use std::{
    fs::{self, OpenOptions},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering::*},
        Arc,
    },
    thread,
    time::Duration,
};
use windows_sys::Win32::System::SystemInformation::GetSystemTime;
#[derive(Clone)]
pub struct Log {
    tx: Sender<Vec<u8>>,
    session: Arc<str>,
    lost: Arc<AtomicU64>,
    pub trace: bool,
    pub wasapi: bool,
}
pub struct Journal {
    pub logger: Log,
    done: Receiver<()>,
}
fn timestamp() -> String {
    unsafe {
        let mut t = Default::default();
        GetSystemTime(&mut t);
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
        )
    }
}
impl Journal {
    pub fn open(dir: &Path, name: &str) -> Self {
        let path = dir.join(format!("{name}.log"));
        let (tx, rx) = bounded::<Vec<u8>>(2048);
        let (finish, done) = bounded(1);
        let session: Arc<str> = format!("{:016x}{:016x}", now(), std::process::id()).into();
        let logger = Log {
            tx,
            session,
            lost: Default::default(),
            trace: std::env::var("FDR_SCHED_TRACE").as_deref() == Ok("1"),
            wasapi: std::env::var("FDR_MONITOR_TRACE").as_deref() == Ok("1"),
        };
        let _ = thread::Builder::new()
            .name("Flow journal".into())
            .spawn(move || {
                write_loop(path, rx);
                let _ = finish.send(());
            });
        Self { logger, done }
    }
    pub fn finish(self) {
        drop(self.logger);
        let _ = self.done.recv_timeout(Duration::from_secs(2));
    }
}
impl Log {
    pub fn event(&self, stage: &str, result: &str, device: &str, detail: impl AsRef<str>) {
        let skipped = self.lost.swap(0, Relaxed);
        let mut msg = detail.as_ref().to_string();
        if let Some(folder) = std::env::var_os("USERPROFILE") {
            let folder = folder.to_string_lossy();
            if !folder.is_empty() {
                msg = msg.replace(&*folder, "%USERPROFILE%")
            }
        }
        let record = json!({"time":timestamp(),"session":&*self.session,"version":env!("CARGO_PKG_VERSION"),"component":"core","stage":stage,"result":result,"device":device,"detail":msg,"ms":null,"count":1,"code":null,"skipped":skipped});
        let mut data = record.to_string().into_bytes();
        data.push(b'\n');
        if self.tx.try_send(data).is_err() {
            self.lost.fetch_add(skipped + 1, Relaxed);
        }
    }
    pub fn audio(&self, kind: &str, detail: impl AsRef<str>) {
        self.event("audio", kind, "", detail)
    }
}
fn write_loop(path: PathBuf, rx: Receiver<Vec<u8>>) {
    let _ = fs::create_dir_all(path.parent().unwrap());
    let mut length = fs::metadata(&path).map_or(0, |f| f.len());
    while let Ok(first) = rx.recv() {
        if length > 4 * 1024 * 1024 {
            let _ = fs::rename(path.with_extension("log.1"), path.with_extension("log.2"));
            if fs::rename(&path, path.with_extension("log.1")).is_ok() {
                length = 0
            }
        }
        let Ok(file) = OpenOptions::new().create(true).append(true).open(&path) else {
            continue;
        };
        let mut writer = BufWriter::new(file);
        for line in std::iter::once(first).chain(rx.try_iter().take(511)) {
            if writer.write_all(&line).is_err() {
                break;
            }
            length += line.len() as u64;
        }
        let _ = writer.flush();
    }
}
