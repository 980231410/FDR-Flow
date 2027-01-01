use crate::{
    audio::Audio,
    imports::{Imports, Lease},
    log, now, Result,
};
use flow_rt::{Mapping, NativePort};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering::*},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

fn descriptor(s: &str) -> Vec<u8> {
    let mut b = vec![0, 3];
    for ch in s.chars() {
        if b.len() + ch.len_utf16() * 2 > 242 {
            break;
        }
        for w in ch.encode_utf16(&mut [0; 2]) {
            b.extend(w.to_le_bytes());
        }
    }
    b[0] = b.len() as u8;
    b
}
// Immutable identities match 1.1.0, including the FD Mixer hardware serial.
// Aliases change the endpoint property and never generate a new USB serial.
fn identity(n: u8, bus: &str, name: &str) -> Vec<u8> {
    let mic = (9..=13).contains(&n);
    let mut info = vec![0u8; 320];
    info[..4].copy_from_slice(&0x01110003u32.to_be_bytes());
    let path = format!("/sys/devices/fdmixer/{bus}");
    info[8..8 + path.len()].copy_from_slice(path.as_bytes());
    info[264..264 + bus.len()].copy_from_slice(bus.as_bytes());
    info[299] = 7;
    info[303] = n;
    info[307] = 2;
    info[308..313].copy_from_slice(&[255, 255, 0xfd, n, 1]);
    info[317..].copy_from_slice(&[1, 1, 2]);
    let device = vec![
        18, 1, 0x10, 1, 0, 0, 0, 64, 0xff, 0xff, n, 0xfd, 0, 1, 1, 2, 3, 1,
    ];
    let mut cfg = vec![
        9,
        2,
        0,
        0,
        2,
        1,
        0,
        0x80,
        25,
        9,
        4,
        0,
        0,
        0,
        1,
        1,
        0,
        0,
        9,
        0x24,
        1,
        0,
        1,
        30,
        0,
        1,
        1,
        12,
        0x24,
        2,
        1,
        // UAC1: line connector (0x0603) for an already mixed digital signal.
        // The generic microphone type (0x0201) adds a Windows +30 dB preamp.
        if mic { 3 } else { 1 },
        if mic { 6 } else { 1 },
        0,
        2,
        3,
        0,
        0,
        if mic { 4 } else { 0 },
        9,
        0x24,
        3,
        2,
        1,
        if mic { 1 } else { 3 },
        0,
        1,
        if mic { 0 } else { 4 },
        9,
        4,
        1,
        0,
        0,
        1,
        2,
        0,
        0,
        9,
        4,
        1,
        1,
        1,
        1,
        2,
        0,
        0,
        7,
        0x24,
        1,
        if mic { 2 } else { 1 },
        1,
        1,
        0,
        11,
        0x24,
        2,
        1,
        2,
        2,
        16,
        1,
        0x80,
        0xbb,
        0,
        9,
        5,
        if mic { 0x81 } else { 1 },
        if mic { 0x0d } else { 9 },
        192,
        0,
        1,
        0,
        0,
        7,
        0x25,
        1,
        0,
        0,
        0,
        0,
    ];
    cfg[2] = cfg.len() as u8;
    for part in [
        device,
        cfg,
        vec![4, 3, 9, 4],
        descriptor("FD Mixer"),
        // Product names identify the two mirror slots independently of aliases.
        crate::audio::mic_model(n as usize - 1)
            .map(descriptor)
            .unwrap_or_else(|| descriptor(&format!("FD Mixer {n:02} {name}"))),
        descriptor(&format!("FDMIXER-{n:02}")),
        descriptor(name),
    ] {
        info.extend((part.len() as u16).to_le_bytes());
        info.extend(part);
    }
    info
}

#[derive(Default)]
pub struct Launch {
    // Share only the endpoint IDs between COM apartments.
    cache: Mutex<(u64, [Option<String>; 14])>,
    slots: AtomicUsize,
    pub stop: AtomicBool,
}
struct Permit<'a>(&'a AtomicUsize);
impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, AcqRel);
    }
}
impl Launch {
    fn find(&self, a: &Audio, i: usize) -> Result<Option<String>> {
        let mut cache = self.cache.lock().unwrap();
        if now() >= cache.0 {
            let mut entries: [Option<String>; 14] = Default::default();
            for d in a.scan(true)? {
                if !d.input && d.model == "FD Mixer 14 FDR Flow Input" {
                    entries[13] = Some(d.id);
                } else if let Some(index) = d.slot() {
                    entries[index] = Some(d.id);
                }
            }
            *cache = (now() + 45, entries);
        }
        Ok(cache.1[i].clone())
    }
    fn pause(&self, ms: u64) -> Result<()> {
        thread::sleep(Duration::from_millis(ms));
        if self.stop.load(Acquire) {
            return Err("正在退出".into());
        }
        Ok(())
    }
    fn permit(&self) -> Result<Permit<'_>> {
        while self
            .slots
            .try_update(AcqRel, Acquire, |n| (n < 3).then_some(n + 1))
            .is_err()
        {
            self.pause(20)?
        }
        Ok(Permit(&self.slots))
    }
}
pub struct Unit {
    pub id: String,
    lease: Lease,
    port: Arc<NativePort>,
    worker: Option<JoinHandle<i32>>,
    epoch: u64,
    bound: bool,
    pub enabled: bool,
    trace: bool,
}
impl Drop for Unit {
    fn drop(&mut self) {
        self.port.stop();
        if let Some(join) = self.worker.take() {
            let _ = join.join();
        }
        let _ = self.port.bind(None, 0);
    }
}
impl Unit {
    pub fn attach(
        i: usize,
        name: &str,
        enabled: bool,
        imports: &Imports,
        launch: &Launch,
        stage: &AtomicU8,
    ) -> Result<Self> {
        let a = Audio::new(false)?;
        let start = now();
        if i >= 14 || (i == 13 && name != "FDR Flow Input") {
            return Err("unsupported endpoint".into());
        }
        let n = i as u8 + 1;
        let uid = unsafe { windows::Win32::System::Com::CoCreateGuid()? };
        let bus = format!("7-{}", &format!("{:032X}", uid.to_u128())[..20]);
        while launch.find(&a, i)?.is_some() {
            stage.store(1, Release);
            if now() - start > 300_000 {
                return Err("旧音频端点尚未释放".into());
            }
            launch.pause(if now() - start < 2000 { 60 } else { 180 })?;
        }
        if !enabled {
            launch.pause(250)?
        }
        let (port, tcp) = NativePort::create(n as _, start, &identity(n, &bus, name))
            .ok_or("USB/IP 本地监听失败")?;
        let lease = Lease { model: n, tcp, bus };
        let mut unit = Self {
            id: String::new(),
            lease,
            port: Arc::new(port),
            worker: None,
            epoch: 0,
            bound: false,
            enabled: false,
            trace: std::env::var("FDR_SCHED_TRACE").as_deref() == Ok("1"),
        };
        let p = unit.port.clone();
        let permit = launch.permit()?;
        launch.pause(0)?;
        unit.worker = Some(
            thread::Builder::new()
                .name(format!("FD USB {n:02}"))
                .stack_size(512 * 1024)
                .spawn(move || p.run())?,
        );
        imports.remember(&unit.lease)?;
        stage.store(2, Release);
        let mut child = unit.lease.command().spawn()?;
        let started = now();
        launch.pause(80).ok();
        drop(permit);
        loop {
            if let Some(result) = child.try_wait()? {
                if !result.success() {
                    return Err(format!("USB/IP 连接失败 ({result})").into());
                }
                break;
            }
            if now() - started >= 300_000 || launch.stop.load(Acquire) {
                let _ = child.kill();
                let _ = child.wait();
                return Err("USB/IP 等待 Windows 设备枚举超时".into());
            }
            thread::sleep(Duration::from_millis(60));
        }
        stage.store(3, Release);
        let connected = now();
        log(
            "attach",
            "connected",
            &unit.lease.bus,
            name,
            Some(connected - started),
        );
        loop {
            if unit.dead() {
                return Err("USB 音频连接中断".into());
            }
            if let Some(id) = launch.find(&a, i)? {
                unit.id = id;
                break;
            }
            if now() - connected >= 20_000 {
                return Err("Windows 未能枚举音频端点".into());
            }
            launch.pause(50)?;
        }
        log(
            "enumerate",
            "found",
            &unit.lease.bus,
            name,
            Some(now() - connected),
        );
        Ok(unit)
    }
    pub fn dead(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }
    pub fn storage(&self, enabled: bool) -> bool {
        self.port.prepare(enabled)
    }
    pub fn bind(&mut self, map: Option<&Mapping>) -> Result<()> {
        let map = map.filter(|_| !matches!(self.lease.model, 7 | 8 | 14));
        if self.bound == map.is_some() {
            return Ok(());
        }
        self.epoch += 1;
        if !self.port.bind(map, self.epoch) {
            self.port.stop();
            return Err("PCM 解绑超时，已隔离旧映射并停止端口".into());
        }
        self.bound = map.is_some();
        Ok(())
    }
    pub fn report(&self) {
        let s = self.port.stats(true);
        if !self.enabled
            || !self.trace
                && s[6] == 0
                && s[4] < 5000
                && s[8] < 5000
                && s[11] < 5000
                && s[18] == 0
                && s[17] != 0
        {
            return;
        }
        let mut msg = format!(
            "port={} backend=rust direct=1 generation={}",
            self.lease.model, self.epoch
        );
        for (i, k) in [
            "connected",
            "streaming",
            "pending",
            "highWater",
            "arrivalUs",
            "bodyUs",
            "resets",
            "debtUs",
            "deliveryUs",
            "workUs",
            "sendUs",
            "deadlineUs",
            "requests",
            "unbound",
            "severe",
            "adjust",
            "tid",
            "mmcss",
            "poolFull",
            "canceled",
            "reconfigs",
            "resetUs",
            "gapFrames",
            "recoveryUs",
            "callbacks",
            "pcmPackets",
            "alloc",
            "frees",
            "rents",
            "returns",
        ]
        .iter()
        .enumerate()
        {
            use std::fmt::Write;
            let _ = write!(msg, " {k}={}", s[i]);
        }
        log("audio", "usb", &self.lease.bus, msg, None)
    }
}
#[test]
fn stable_serial() {
    for n in 1..=14 {
        let data = identity(n, "7-11223344556677889900", "麦克风");
        assert_eq!(data[311], n);
        assert_eq!(data[332], n);
        let serial = descriptor(&format!("FDMIXER-{n:02}"));
        assert!(data.windows(serial.len()).any(|w| w == serial));
    }
}

#[test]
fn managed_input_is_render_only() {
    let bytes = identity(14, "7-11223344556677889900", "FDR Flow Input");
    assert!(bytes.windows(7).any(|p| p == [9, 5, 1, 9, 192, 0, 1]));
    assert!(!bytes.windows(3).any(|p| p == [9, 5, 129]));
}

#[test]
fn mic_product_is_stable_across_personal_aliases() {
    for (n, name) in [(7, "FD Mixer 07 Mic1"), (8, "FD Mixer 08 Mic2")] {
        let data = identity(n, "7-11223344556677889900", "自定义");
        let product = descriptor(name);
        assert!(data.windows(product.len()).any(|p| p == product));
        let custom = descriptor("自定义");
        assert!(data.windows(custom.len()).any(|p| p == custom));
    }
}

#[test]
fn only_mixed_capture_ports_use_line_level() {
    for n in 1..=14 {
        let data = identity(n, "7-11223344556677889900", "test");
        let config = 320 + 2 + 18 + 2;
        let terminal = config + 9 + 9 + 9;
        assert_eq!(&data[terminal..terminal + 4], &[12, 0x24, 2, 1]);
        let kind = u16::from_le_bytes([data[terminal + 4], data[terminal + 5]]);
        assert_eq!(
            kind,
            if (9..=13).contains(&n) {
                0x0603
            } else {
                0x0101
            }
        );
    }
}
