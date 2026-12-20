//! Only control threads submit events. The file worker owns the file, backs off
//! after failures and closes its handle during idle periods.
use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, Sender};
use flow_win::now;
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering::*},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};
use windows_sys::Win32::System::SystemInformation::GetSystemTime;
const LIMIT: u64 = 4 * 1024 * 1024;
const WINDOW: u64 = 30_000;
type Key = (String, String);
struct Event {
    time: String,
    stage: String,
    result: String,
    device: String,
    detail: String,
    count: u64,
    first: Option<String>,
}
struct Bucket {
    started: u64,
    first: String,
    last: Event,
}
enum Task {
    Line(Event),
    Stop,
}
#[derive(Default)]
struct Counts {
    dropped: AtomicU64,
    failures: AtomicU64,
}
#[derive(Clone)]
pub struct Log {
    tx: Sender<Task>,
    buckets: Arc<Mutex<BTreeMap<Key, Bucket>>>,
    counts: Arc<Counts>,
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
        Self::with_limit(dir, name, LIMIT)
    }
    fn with_limit(dir: &Path, name: &str, limit: u64) -> Self {
        let path = dir.join(format!("{name}.log"));
        let component = if name == "error" { "core" } else { name }.to_owned();
        let (tx, rx) = bounded::<Task>(2048);
        let (finish, done) = bounded(1);
        let counts = Arc::new(Counts::default());
        let buckets = Arc::new(Mutex::new(BTreeMap::new()));
        let logger = Log {
            tx,
            counts: counts.clone(),
            buckets: buckets.clone(),
            trace: std::env::var("FDR_SCHED_TRACE").as_deref() == Ok("1"),
            wasapi: std::env::var("FDR_MONITOR_TRACE").as_deref() == Ok("1"),
        };
        let _ = thread::Builder::new()
            .name("Flow journal".into())
            .spawn(move || {
                let mut log = Output::new(path, component, counts, limit);
                loop {
                    match rx.recv_timeout(Duration::from_millis(750)) {
                        Ok(Task::Line(e)) => log.write(e),
                        Ok(Task::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                        Err(RecvTimeoutError::Timeout) => {
                            for e in expire(&mut buckets.lock().unwrap(), now(), false) {
                                log.write(e)
                            }
                            log.close();
                        }
                    }
                    if rx.is_empty() {
                        log.flush()
                    }
                }
                for e in expire(&mut buckets.lock().unwrap(), now(), true) {
                    log.write(e)
                }
                log.close();
                let _ = finish.try_send(());
            });
        Self { logger, done }
    }
    pub fn finish(self) {
        let _ = self
            .logger
            .tx
            .send_timeout(Task::Stop, Duration::from_millis(300));
        drop(self.logger);
        let _ = self.done.recv_timeout(Duration::from_secs(2));
    }
}
fn expire(table: &mut BTreeMap<Key, Bucket>, time: u64, all: bool) -> Vec<Event> {
    let keys: Vec<_> = table
        .iter()
        .filter(|(_, b)| all || time.saturating_sub(b.started) >= WINDOW)
        .map(|(key, _)| key.clone())
        .collect();
    keys.into_iter()
        .filter_map(|key| table.remove(&key))
        .filter(|b| b.last.count > 1)
        .map(|b| b.last)
        .collect()
}
impl Log {
    fn send(&self, e: Event) {
        if self.tx.try_send(Task::Line(e)).is_err() {
            self.counts.dropped.fetch_add(1, Relaxed);
        }
    }
    pub fn event(&self, stage: &str, result: &str, device: &str, detail: impl AsRef<str>) {
        let mut e = Event {
            time: timestamp(),
            stage: stage.into(),
            result: result.into(),
            device: device.into(),
            detail: detail.as_ref().chars().take(2048).collect(),
            count: 1,
            first: None,
        };
        if matches!(result, "failed" | "recovered") {
            let key = (stage.to_owned(), device.to_owned());
            let time = now();
            let mut table = self.buckets.lock().unwrap();
            if let Some(prior) = table.remove(&key) {
                if result == "failed" && time.saturating_sub(prior.started) < WINDOW {
                    e.count = prior.last.count + 1;
                    e.first = Some(prior.first.clone());
                    table.insert(
                        key,
                        Bucket {
                            started: prior.started,
                            first: prior.first,
                            last: e,
                        },
                    );
                    return;
                }
                if prior.last.count > 1 {
                    self.send(prior.last)
                }
            }
            if result == "failed" {
                if table.len() >= 128 {
                    for summary in expire(&mut table, time, true) {
                        self.send(summary)
                    }
                }
                let first = e.time.clone();
                table.insert(
                    key,
                    Bucket {
                        started: time,
                        first: first.clone(),
                        last: Event {
                            time: first,
                            stage: String::new(),
                            result: String::new(),
                            device: String::new(),
                            detail: String::new(),
                            count: 1,
                            first: None,
                        },
                    },
                );
            }
        }
        self.send(e)
    }
    pub fn audio(&self, kind: &str, detail: impl AsRef<str>) {
        self.event("audio", kind, "", detail)
    }
}
struct Output {
    path: PathBuf,
    component: String,
    session: String,
    user: String,
    counts: Arc<Counts>,
    limit: u64,
    bytes: u64,
    retry: u64,
    sink: Option<BufWriter<File>>,
}
impl Output {
    fn new(path: PathBuf, component: String, counts: Arc<Counts>, limit: u64) -> Self {
        Self {
            path,
            component,
            counts,
            limit,
            session: format!("{:016x}{:016x}", now(), std::process::id()),
            user: std::env::var("USERPROFILE").unwrap_or_default(),
            bytes: 0,
            retry: 0,
            sink: None,
        }
    }
    fn failed(&mut self) {
        self.sink.take();
        self.counts.failures.fetch_add(1, Relaxed);
        self.retry = now() + 1500;
    }
    fn flush(&mut self) {
        if self.sink.as_mut().is_some_and(|w| w.flush().is_err()) {
            self.failed()
        }
    }
    fn close(&mut self) {
        self.flush();
        self.sink = None
    }
    fn open(&mut self, needed: u64) -> io::Result<()> {
        self.close();
        let dir = self.path.parent().unwrap();
        fs::create_dir_all(dir)?;
        self.bytes = match self.path.metadata() {
            Ok(info) => info.len(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
            Err(e) => return Err(e),
        };
        if self.bytes + needed + 1 > self.limit {
            let prev = self.path.with_extension("log.1");
            if prev.try_exists()? {
                fs::rename(&prev, self.path.with_extension("log.2"))?;
            }
            if self.bytes > 0 {
                fs::rename(&self.path, prev)?;
            }
            self.bytes = 0;
        }
        let mut f = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(&self.path)?;
        if self.bytes > 0 {
            f.seek(SeekFrom::End(-1))?;
            let mut b = [0u8];
            f.read_exact(&mut b)?;
            if b[0] != b'\n' {
                f.write_all(b"\n")?;
                self.bytes += 1;
            }
        }
        self.sink = Some(BufWriter::new(f));
        Ok(())
    }
    fn write(&mut self, e: Event) {
        if now() < self.retry {
            self.counts.dropped.fetch_add(1, Relaxed);
            return;
        }
        let lost = self.counts.dropped.swap(0, Relaxed);
        let detail = if self.user.is_empty() {
            e.detail
        } else {
            e.detail
                .replace(&self.user, "%USERPROFILE%")
                .replace(&self.user.to_lowercase(), "%USERPROFILE%")
        };
        let record = json!({"time":e.time,"session":self.session,"version":env!("CARGO_PKG_VERSION"),"component":self.component,"stage":e.stage,"result":e.result,"device":e.device,"detail":detail,"ms":null,"count":e.count,"code":null,"skipped":lost,"first":e.first});
        let mut line = record.to_string().into_bytes();
        line.push(b'\n');
        let size = line.len() as u64;
        if size > self.limit {
            self.counts.dropped.fetch_add(lost + 1, Relaxed);
            return;
        }
        if (self.sink.is_none() || self.bytes + size > self.limit) && self.open(size).is_err() {
            self.counts.dropped.fetch_add(lost + 1, Relaxed);
            self.failed();
            return;
        }
        if self.sink.as_mut().unwrap().write_all(&line).is_err() {
            self.counts.dropped.fetch_add(lost + 1, Relaxed);
            self.failed()
        } else {
            self.bytes += size
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn errors_are_coalesced_by_channel_and_flushed_before_recovery() {
        let dir =
            std::env::temp_dir().join(format!("flow-journal-{}-{}", std::process::id(), now()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("error.log");
        let log = Journal::open(&dir, "error");
        for i in 0..10000 {
            log.logger
                .event("attach", "failed", "game", format!("attempt {i}"))
        }
        log.logger.event("attach", "failed", "chat", "second");
        log.logger.event("attach", "recovered", "game", "");
        log.finish();
        let list: Vec<serde_json::Value> = fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|v| serde_json::from_str(v).unwrap())
            .collect();
        assert_eq!(list.len(), 4);
        assert_eq!(list[0]["detail"], "attempt 0");
        assert_eq!(list[2]["detail"], "attempt 9999");
        assert_eq!(list[2]["count"], 10000);
        assert_eq!(list[3]["result"], "recovered");
        let l = Journal::with_limit(&dir, "error", 2048);
        for i in 0..120 {
            l.logger.audio("done", i.to_string())
        }
        l.finish();
        for f in ["error.log", "error.log.1", "error.log.2"] {
            assert!(dir.join(f).metadata().unwrap().len() <= 2048)
        }
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"partial")
            .unwrap();
        let l = Journal::open(&dir, "error");
        l.logger.audio("restart", "");
        l.finish();
        assert!(fs::read_to_string(&path)
            .unwrap()
            .lines()
            .last()
            .unwrap()
            .starts_with('{'));
        let l = Journal::open(&path, "not-a-folder");
        let counts = l.logger.counts.clone();
        for _ in 0..120 {
            l.logger.audio("busy", "ignored")
        }
        l.finish();
        assert_eq!(counts.failures.load(Relaxed), 1);
        fs::remove_dir_all(dir).unwrap()
    }
}
