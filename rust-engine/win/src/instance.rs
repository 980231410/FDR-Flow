//! The legacy Local mutex prevents two mixers writing the same physical preferences.
use crate::{pipe, wide, Handle};
use std::{io, ptr::null};
use windows_sys::Win32::{Foundation::*, System::Threading::CreateMutexW};
pub struct Instance {
    _handle: Handle,
}
impl Instance {
    pub fn claim() -> io::Result<Option<Self>> {
        let name = wide(format!(r"Local\FDMixer.{}", pipe::sid()?));
        unsafe {
            let raw = CreateMutexW(null(), 0, name.as_ptr());
            let code = GetLastError();
            let handle = Handle::new(raw)?;
            Ok((code != ERROR_ALREADY_EXISTS).then_some(Self { _handle: handle }))
        }
    }
}
use crossbeam_channel::{bounded, Receiver, Sender};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering::*},
        Arc,
    },
    thread,
    time::Duration,
};
pub const NAME: &str = "FDRFlow";
pub fn forward(args: &[String]) -> anyhow::Result<()> {
    let (mut c, _) = pipe::Pipe::connect(NAME, Duration::from_millis(2500))
        .map_err(|e| anyhow::anyhow!("音频设备正在被占用。请先退出其他版本，或稍后重试。{e}"))?;
    let reply = c.exchange(&args, 5000)?;
    let text = String::from_utf8_lossy(&reply);
    anyhow::ensure!(text.trim() == "ok", "{}", text.trim());
    Ok(())
}
pub struct Request {
    pub args: Vec<String>,
    pub reply: Sender<String>,
}
pub struct Listener {
    pub incoming: Receiver<Request>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Listener {
    pub fn new() -> anyhow::Result<Self> {
        let (tx, incoming) = bounded::<Request>(8);
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let (ready, rx) = bounded(1);
        let thread = thread::Builder::new()
            .name("Flow script server".into())
            .spawn(move || {
                let Some(server) = pipe::Server::for_session(NAME).ok().flatten() else {
                    return;
                };
                let _ = ready.send(());
                while !flag.load(Acquire) {
                    let mut pipe = match server.accept(|| if flag.load(Acquire) { 0 } else { 500 })
                    {
                        Ok(p) => p,
                        Err(_) if flag.load(Acquire) => break,
                        Err(_) => {
                            thread::sleep(Duration::from_millis(50));
                            continue;
                        }
                    };
                    let args = match pipe
                        .read_line(2500)
                        .ok()
                        .and_then(|v| serde_json::from_slice::<Vec<String>>(&v).ok())
                    {
                        Some(args) if args.len() <= 4 => args,
                        _ => {
                            let _ = pipe.send("无效的命令");
                            continue;
                        }
                    };
                    let (reply, response) = bounded(1);
                    if tx.try_send(Request { args, reply }).is_err() {
                        let _ = pipe.send("程序正在退出");
                        continue;
                    }
                    let result = response
                        .recv_timeout(Duration::from_secs(4))
                        .unwrap_or_else(|_| "处理请求超时".into());
                    let _ = pipe.send(&result.replace(['\r', '\n'], " "));
                }
            })?;
        rx.recv_timeout(Duration::from_secs(3))
            .map_err(|_| anyhow::anyhow!("无法创建控制管道"))?;
        Ok(Self {
            incoming,
            stop,
            thread: Some(thread),
        })
    }
    pub fn stop(&mut self) {
        self.stop.store(true, Release);
        for r in self.incoming.try_iter() {
            let _ = r.reply.send("程序正在退出".into());
        }
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        self.stop();
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}
