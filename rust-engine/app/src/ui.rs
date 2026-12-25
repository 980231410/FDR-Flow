use anyhow::{ensure, Context, Result};
use crossbeam_channel::{bounded, Receiver, Sender, TrySendError};
use serde_json::Value;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::{
    io::{BufRead, BufReader, BufWriter, Write},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
pub const MAX_LINE: usize = 32 * 1024 * 1024;
pub fn read_line(input: &mut impl BufRead, buf: &mut Vec<u8>) -> Result<bool> {
    buf.clear();
    let n = std::io::Read::take(input, MAX_LINE as u64 + 1).read_until(b'\n', buf)?;
    ensure!(n <= MAX_LINE, "界面消息过长");
    Ok(n != 0)
}
pub struct Ui {
    child: Child,
    input: Option<Sender<Vec<u8>>>,
    pub events: Receiver<Vec<u8>>,
}
impl Ui {
    pub fn launch(root: &Path, remember: bool) -> Result<Self> {
        Self::open(root, remember, false)
    }
    pub fn open(root: &Path, remember: bool, compact: bool) -> Result<Self> {
        let mut cmd = Command::new(root.join("UI").join("FlowUI.exe"));
        cmd.current_dir(root)
            .arg("--host")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        cmd.creation_flags(0x08000000);
        if remember {
            cmd.arg("--remember-window");
        }
        if compact {
            cmd.arg("--compact");
        }
        let mut child = cmd.spawn().context("无法启动 FDR Flow 界面")?;
        let mut stdin = BufWriter::new(child.stdin.take().unwrap());
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let (input, rx) = bounded::<Vec<u8>>(16);
        let (tx, events) = bounded(32);
        thread::Builder::new()
            .name("Flow UI write".into())
            .spawn(move || {
                for bytes in rx {
                    if stdin
                        .write_all(&bytes)
                        .and_then(|_| stdin.write_all(b"\n"))
                        .and_then(|_| stdin.flush())
                        .is_err()
                    {
                        break;
                    }
                }
            })?;
        thread::Builder::new()
            .name("Flow UI read".into())
            .spawn(move || loop {
                let mut buf = Vec::new();
                if !matches!(read_line(&mut stdout, &mut buf), Ok(true)) || tx.send(buf).is_err() {
                    break;
                }
            })?;
        Ok(Self {
            child,
            input: Some(input),
            events,
        })
    }
    pub fn can_refresh(&self) -> bool {
        self.input.as_ref().is_some_and(|tx| tx.len() < 2)
    }
    pub fn send(&mut self, msg: &Value) -> Result<()> {
        let data = serde_json::to_vec(msg)?;
        let tx = self.input.as_ref().context("界面连接已关闭")?;
        match tx.try_send(data) {
            Ok(()) => Ok(()),
            Err(err) => {
                let full = matches!(err, TrySendError::Full(_));
                self.input.take();
                anyhow::bail!(if full {
                    "界面未及时读取消息"
                } else {
                    "界面已经断开"
                })
            }
        }
    }
    pub fn disconnect(&mut self) {
        self.input.take();
    }
    pub fn wait_close(&mut self, duration: Duration) -> Result<i32> {
        self.disconnect();
        let until = Instant::now() + duration;
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status.code().unwrap_or(1));
            }
            ensure!(Instant::now() < until, "界面退出超时");
            thread::sleep(Duration::from_millis(12));
        }
    }
}
impl Drop for Ui {
    fn drop(&mut self) {
        self.input.take();
    }
}
