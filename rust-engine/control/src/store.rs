use anyhow::{ensure, Context, Result};
use crossbeam_channel::{bounded, unbounded, Receiver, Sender};
use flow_contracts::Profile;
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
const LIMIT: u64 = 32 * 1024 * 1024;
pub fn read_bounded(path: &Path) -> Result<Vec<u8>> {
    use std::io::Read;
    let f = fs::File::open(path)?;
    let n = f.metadata()?.len();
    ensure!(n <= LIMIT, "文件过大");
    let mut v = Vec::with_capacity(n as usize);
    f.take(LIMIT + 1).read_to_end(&mut v)?;
    ensure!(v.len() <= LIMIT as usize, "文件过大");
    Ok(v)
}
pub fn suffix(p: &Path, s: &str) -> PathBuf {
    let mut name = p.as_os_str().to_owned();
    name.push(s);
    name.into()
}
pub fn write_temp(path: &Path, bytes: &[u8]) -> Result<PathBuf> {
    ensure!(bytes.len() <= LIMIT as usize, "文件过大");
    let dir = path.parent().context("配置目录无效")?;
    fs::create_dir_all(dir)?;
    let tmp = suffix(path, ".tmp");
    // Do not truncate a hard link or reparse point left at the staging name.
    if tmp.try_exists()? {
        fs::remove_file(&tmp)?;
    }
    let mut f = OpenOptions::new().create_new(true).write(true).open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    Ok(tmp)
}
#[cfg(windows)]
fn move_verified(tmp: &Path, path: &Path, bak: Option<&Path>) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::*;
    fn wide(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain([0]).collect()
    }
    let src = wide(tmp);
    let dst = wide(path);
    let ok = unsafe {
        match bak {
            Some(b) => ReplaceFileW(
                dst.as_ptr(),
                src.as_ptr(),
                wide(b).as_ptr(),
                0,
                std::ptr::null(),
                std::ptr::null(),
            ),
            None => MoveFileExW(
                src.as_ptr(),
                dst.as_ptr(),
                MOVEFILE_WRITE_THROUGH | MOVEFILE_REPLACE_EXISTING,
            ),
        }
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
#[cfg(not(windows))]
fn move_verified(tmp: &Path, path: &Path, bak: Option<&Path>) -> io::Result<()> {
    if let Some(b) = bak {
        fs::copy(path, b)?;
    }
    fs::rename(tmp, path)
}
pub fn atomic_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = write_temp(path, bytes)?;
    move_verified(&tmp, path, None)?;
    Ok(())
}

#[derive(Debug)]
pub struct Store {
    pub path: PathBuf,
    blocked: bool,
}
fn read(p: &Path) -> Result<Profile> {
    Profile::read(&read_bounded(p)?)
}
fn unavailable(err: &anyhow::Error) -> bool {
    err.downcast_ref::<io::Error>()
        .is_some_and(|e| e.kind() != io::ErrorKind::NotFound)
}
fn future(err: &anyhow::Error) -> bool {
    err.to_string().starts_with("配置来自新版")
}
impl Store {
    pub fn new(folder: &Path) -> Self {
        Self {
            path: folder.join("mixer.json"),
            blocked: false,
        }
    }
    pub fn blocked(&self) -> bool {
        self.blocked
    }
    pub fn load(&mut self, legacy: Option<&Path>) -> (Profile, String) {
        self.blocked = false;
        match self.load_inner(legacy) {
            Ok(r) => r,
            Err(err) => {
                self.blocked = true;
                (
                    Profile::default(),
                    format!("正在使用临时设置，原配置不会被覆盖。{err:#}"),
                )
            }
        }
    }
    fn load_inner(&mut self, legacy: Option<&Path>) -> Result<(Profile, String)> {
        let path = &self.path;
        let bak = suffix(path, ".bak");
        let tmp = suffix(path, ".tmp");
        let bad = suffix(path, ".bad");
        if !path.try_exists()? && !bak.try_exists()? && !bad.try_exists()? {
            if tmp.try_exists()? {
                let s = read(&tmp).context("首次写入未完成，已保留临时配置")?;
                fs::rename(&tmp, path)?;
                return Ok((s, "已从中断的首次保存恢复配置。".into()));
            }
            if let Some(old) = legacy {
                let s = if old.try_exists()? {
                    read(old).context("无法迁移原配置")?
                } else {
                    Profile::default()
                };
                self.save(&s)?;
                return Ok((s, String::new()));
            }
            return Ok((Profile::default(), String::new()));
        }
        match read(path) {
            Ok(s) => Ok((s, String::new())),
            Err(err) if future(&err) => Err(err),
            Err(err) => {
                let s = read(&bak).context("无法安全读出配置和备份")?;
                self.blocked = unavailable(&err);
                let warning = if self.blocked {
                    "配置被占用，已载入备份。解除占用后请重启。".to_string()
                } else {
                    format!("主配置不可用，已载入上次有效备份。{err}")
                };
                Ok((s, warning))
            }
        }
    }
    pub fn save(&self, p: &Profile) -> Result<()> {
        ensure!(!self.blocked, "配置未安全载入，请检查配置后重启");
        let path = &self.path;
        let bak = suffix(path, ".bak");
        let tmp = suffix(path, ".tmp");
        let bad = suffix(path, ".bad");
        let backup = if path.try_exists()? {
            // Validate and classify the exact bytes being backed up, with a single read.
            let check = (|| -> Result<_> {
                let bytes = read_bounded(path)?;
                let text = bytes.strip_prefix(&[239, 187, 191]).unwrap_or(&bytes);
                let value: serde_json::Value = serde_json::from_slice(text)?;
                let version = value["schema"].as_i64().unwrap_or(0);
                Profile::from_json(value, true)?;
                Ok((version, bytes))
            })();
            match check {
                Ok((version, bytes)) => {
                    if version < 6 {
                        let old = suffix(
                            path,
                            if version < 5 {
                                ".before-eq-v5"
                            } else {
                                ".before-fx-v6"
                            },
                        );
                        if !old.try_exists()? {
                            let mut file =
                                OpenOptions::new().create_new(true).write(true).open(old)?;
                            file.write_all(&bytes)?;
                            file.sync_all()?;
                        }
                    }
                    Some(bak.as_path())
                }
                Err(err) if future(&err) || unavailable(&err) => return Err(err),
                Err(_) => {
                    read(&bak).context("备份无效，已暂停保存")?;
                    let bytes = read_bounded(path)?;
                    atomic_file(&bad, &bytes)?;
                    None
                }
            }
        } else {
            if bak.try_exists()? || bad.try_exists()? {
                read(&bak)?;
            } else if tmp.try_exists()? {
                fs::rename(&tmp, &bad)?;
            }
            None
        };
        let encoded = serde_json::to_vec(p)?;
        Profile::read(&encoded)?;
        let tmp = write_temp(path, &encoded)?;
        read(&tmp)?;
        move_verified(&tmp, path, backup)?;
        Ok(())
    }
}
#[derive(Debug)]
pub struct SaveReport {
    pub revision: i64,
    pub error: Option<String>,
}
struct Pending {
    job: Option<(Instant, Arc<Profile>)>,
    closing: bool,
}
/// The UI only replaces an immutable snapshot. No disk I/O under the queue lock.
pub struct Writer {
    state: Arc<Mutex<Pending>>,
    wake: Sender<()>,
    pub reports: Receiver<SaveReport>,
    thread: Option<JoinHandle<bool>>,
}
impl Writer {
    pub fn start(store: Store) -> Result<Self> {
        Self::with_writer(move |s| store.save(s), Duration::from_secs(5))
    }
    fn with_writer(
        mut save: impl FnMut(&Profile) -> Result<()> + Send + 'static,
        retry: Duration,
    ) -> Result<Self> {
        let state = Arc::new(Mutex::new(Pending {
            job: None,
            closing: false,
        }));
        let pending = state.clone();
        let (wake, rx) = bounded(1);
        let (tx, reports) = unbounded();
        let handle = thread::Builder::new()
            .name("Flow profile".into())
            .spawn(move || loop {
                let job = {
                    let mut guard = pending.lock().unwrap();
                    let closing = guard.closing;
                    if let Some((when, _)) = &guard.job {
                        if !closing && *when > Instant::now() {
                            let delay = when.saturating_duration_since(Instant::now());
                            drop(guard);
                            let _ = rx.recv_timeout(delay);
                            continue;
                        }
                        (guard.job.take().unwrap().1, closing)
                    } else if closing {
                        return true;
                    } else {
                        drop(guard);
                        if rx.recv().is_err() {
                            return true;
                        }
                        continue;
                    }
                };
                let (snapshot, final_attempt) = job;
                let result = save(&snapshot);
                let error = result.err().map(|e| format!("{e:#}"));
                let failed = error.is_some();
                let _ = tx.send(SaveReport {
                    revision: snapshot.profile_revision,
                    error,
                });
                if failed {
                    let mut guard = pending.lock().unwrap();
                    if guard.job.is_none() {
                        if final_attempt {
                            return false;
                        }
                        guard.job = Some((Instant::now() + retry, snapshot));
                    }
                }
            })?;
        Ok(Self {
            state,
            wake,
            reports,
            thread: Some(handle),
        })
    }
    pub fn queue(&self, p: Arc<Profile>, immediate: bool) {
        let delay = if immediate {
            Duration::ZERO
        } else {
            Duration::from_millis(220)
        };
        let mut g = self.state.lock().unwrap();
        if !g.closing {
            g.job = Some((Instant::now() + delay, p));
            let _ = self.wake.try_send(());
        }
    }
    pub fn request_finish(&self) {
        self.state.lock().unwrap().closing = true;
        let _ = self.wake.try_send(());
    }
    pub fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }
    pub fn finish(&mut self) -> bool {
        self.request_finish();
        self.thread.take().is_none_or(|t| t.join().unwrap_or(false))
    }
}
impl Drop for Writer {
    fn drop(&mut self) {
        self.request_finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    #[test]
    fn retries_and_flushes_latest() {
        let n = Arc::new(AtomicUsize::new(0));
        let c = n.clone();
        let mut wr = Writer::with_writer(
            move |p| {
                if n.fetch_add(1, SeqCst) == 0 {
                    anyhow::bail!("busy")
                }
                assert!(p.profile_revision != 2);
                Ok(())
            },
            Duration::from_millis(5),
        )
        .unwrap();
        let put = |i| {
            wr.queue(
                Arc::new(Profile {
                    profile_revision: i,
                    ..Default::default()
                }),
                i == 1,
            )
        };
        put(1);
        assert!(wr
            .reports
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .error
            .is_some());
        assert!(wr
            .reports
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .error
            .is_none());
        put(2);
        put(3);
        assert!(wr.finish());
        assert_eq!(c.load(SeqCst), 3);
    }
}
