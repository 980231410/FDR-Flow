//! USBip controller slots are transient. Match our persisted loopback lease
//! against model, TCP port AND random bus, then recheck the slot before eject.
use crate::{home, log, now, persist, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::Read,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::Mutex,
    thread,
    time::Duration,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Lease {
    pub model: u8,
    pub tcp: u16,
    pub bus: String,
}
impl Lease {
    fn valid(&self) -> bool {
        (1..=14).contains(&self.model)
            && self.tcp >= 1024
            && self.bus.len() == 22
            && self.bus.starts_with("7-")
            && self.bus[2..]
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase())
    }
    pub fn command(&self) -> Command {
        let mut c = client();
        c.args([
            "-t",
            &self.tcp.to_string(),
            "attach",
            "--once",
            "--receive-mode",
            "low-latency",
            "-r",
            "127.0.0.1",
            "-b",
            &self.bus,
        ]);
        c
    }
    fn cancel(&self) -> bool {
        if !self.valid() {
            return false;
        }
        let result = run(
            &[
                "-d",
                "-t",
                &self.tcp.to_string(),
                "attach",
                "-r",
                "127.0.0.1",
                "-b",
                &self.bus,
                "--stop",
            ],
            1200,
        );
        result.is_ok_and(|s| {
            s.split_once(" request(s) stopped")
                .and_then(|(t, _)| t.split_whitespace().last()?.parse::<u32>().ok())
                .is_some()
        })
    }
}
fn client() -> Command {
    let mut c = Command::new(
        PathBuf::from(std::env::var_os("ProgramFiles").unwrap()).join("USBip/usbip.exe"),
    );
    c.creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    c
}
fn run(args: &[&str], limit: u64) -> Result<String> {
    let mut child = client()
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    fn read(mut s: impl Read) -> Vec<u8> {
        let mut v = Vec::new();
        let _ = s.read_to_end(&mut v);
        v
    }
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let a = thread::spawn(move || read(out));
    let b = thread::spawn(move || read(err));
    let start = now();
    let code = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if now() - start >= limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err("USB/IP 操作超时".into());
        }
        thread::sleep(Duration::from_millis(10));
    };
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&a.join().unwrap_or_default()),
        String::from_utf8_lossy(&b.join().unwrap_or_default())
    );
    if code.success() {
        Ok(text)
    } else {
        Err(text.into())
    }
}
fn parse(text: &str) -> BTreeMap<u16, Lease> {
    let mut slots = BTreeMap::new();
    let mut port = None;
    let mut model = None;
    for line in text.lines().map(str::trim) {
        if let Some(s) = line.strip_prefix("Port ") {
            port = s
                .split_once(':')
                .and_then(|(n, _)| n.parse::<u16>().ok())
                .filter(|n| *n > 0);
            model = None;
        } else if let Some((_, s)) = line.to_ascii_lowercase().split_once("(ffff:fd") {
            model = s
                .strip_suffix(')')
                .and_then(|n| u8::from_str_radix(n, 16).ok());
        } else if let Some(s) = line.strip_prefix("-> usbip://127.0.0.1:") {
            if let (Some(slot), Some(model), Some((tcp, bus))) = (port, model, s.split_once('/')) {
                let lease = Lease {
                    model,
                    tcp: tcp.parse().unwrap_or(0),
                    bus: bus.to_ascii_uppercase(),
                };
                if lease.valid() {
                    slots.insert(slot, lease);
                }
            }
        }
    }
    slots
}
fn ports() -> Result<BTreeMap<u16, Lease>> {
    Ok(parse(&run(&["port"], 1200)?))
}
fn cancel(items: Vec<Lease>) -> Vec<Lease> {
    let mut ok = vec![];
    for part in items.chunks(4) {
        thread::scope(|scope| {
            let jobs: Vec<_> = part
                .iter()
                .map(|i| scope.spawn(move || i.cancel()))
                .collect();
            for (l, j) in part.iter().zip(jobs) {
                if j.join().unwrap_or(false) {
                    ok.push(l.clone())
                }
            }
        });
    }
    ok
}
pub struct Imports {
    path: PathBuf,
    leases: Mutex<Vec<Lease>>,
}
impl Imports {
    pub fn new(session: u32) -> Self {
        Self {
            path: home().join(format!("imports-{session}.json")),
            leases: Mutex::new(vec![]),
        }
    }
    pub fn recover(&self) -> Result<()> {
        if self.path.try_exists()? {
            let mut leases: Vec<Lease> = serde_json::from_slice(&std::fs::read(&self.path)?)?;
            leases.retain(Lease::valid);
            *self.leases.lock().unwrap() = leases;
            self.retire(true, true)?;
        }
        Ok(())
    }
    fn forget(&self, list: &[Lease]) -> Result<()> {
        let mut all = self.leases.lock().unwrap();
        all.retain(|v| !list.contains(v));
        persist(&self.path, &*all, all.is_empty())
    }
    pub fn remember(&self, unit: &Lease) -> Result<()> {
        let old: Vec<_> = self
            .leases
            .lock()
            .unwrap()
            .iter()
            .filter(|l| l.model == unit.model)
            .cloned()
            .collect();
        if !old.is_empty() {
            if ports()?.values().any(|v| old.contains(v)) {
                return Err("旧 USB/IP 连接尚未释放".into());
            }
            let done = cancel(old.clone());
            self.forget(&done)?;
            if old.len() != done.len() {
                return Err("旧 USB/IP 重连请求尚未取消".into());
            }
        }
        let mut all = self.leases.lock().unwrap();
        all.push(unit.clone());
        persist(&self.path, &*all, false)
    }
    pub fn retire(&self, closed: bool, recover: bool) -> Result<()> {
        let leases = self.leases.lock().unwrap().clone();
        if leases.is_empty() {
            return Ok(());
        }
        let start = now();
        if !closed || recover {
            cancel(leases.clone());
            for (slot, item) in ports()? {
                if !leases.contains(&item) {
                    continue;
                }
                if now() - start > if recover { 1200 } else { 3800 } {
                    break;
                }
                if ports()?.get(&slot) == Some(&item) {
                    if let Err(e) = run(&["detach", "-p", &slot.to_string()], 1500) {
                        log("detach", "failed", &item.bus, e.to_string(), None);
                        break;
                    }
                }
            }
        }
        if !closed {
            return Ok(());
        }
        let current = loop {
            let map = ports()?;
            if !map.values().any(|l| leases.contains(l))
                || now() - start > if recover { 2300 } else { 6200 }
            {
                break map;
            }
            thread::sleep(Duration::from_millis(120));
        };
        let mut gone = cancel(
            leases
                .into_iter()
                .filter(|l| !current.values().any(|v| v == l))
                .collect(),
        );
        if !gone.is_empty() {
            thread::sleep(Duration::from_millis(300));
            let again = ports()?;
            gone.retain(|l| !again.values().any(|v| v == l));
            self.forget(&cancel(gone))?;
        }
        let n = self.leases.lock().unwrap().len();
        log(
            "imports",
            if n == 0 { "released" } else { "pending" },
            "",
            n.to_string(),
            Some(now() - start),
        );
        Ok(())
    }
}
#[test]
fn only_owned_shape() {
    let s="Port 01: online\n product (ffff:fd0d)\n  -> usbip://127.0.0.1:54321/7-0123456789ABCDEF1234\n";
    assert_eq!(parse(s)[&1].model, 13);
    assert_eq!(parse(&s.replace("fd0d", "fd0e"))[&1].model, 14);
    for bad in [
        s.replace("127.0.0.1", "127.0.0.2"),
        s.replace("fd0d", "fd0f"),
        s.replace("54321", "0"),
        s.replace("234\n", "Z\n"),
    ] {
        assert!(parse(&bad).is_empty())
    }
}
