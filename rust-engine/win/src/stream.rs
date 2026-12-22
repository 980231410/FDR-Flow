//! Shared-mode WASAPI clients. All COM objects and GetBuffer/ReleaseBuffer pairs
//! remain on the creating worker. The engine exchanges interleaved 48 kHz f32 only.
use crate::{audio::Audio, now, Handle};
use anyhow::{anyhow, ensure, Context, Result};
use flow_rt::{pcm_pair, PcmReader, PcmWriter, Priority};
use std::{
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::*},
        mpsc, Arc,
    },
    thread,
    time::Duration,
};
use windows::Win32::{
    Foundation::HANDLE,
    Media::Audio::*,
    System::Com::{CoTaskMemFree, CLSCTX_ALL},
};
use windows_sys::Win32::{
    Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{CreateEventW, WaitForSingleObject},
};
const FMT: WAVEFORMATEX = WAVEFORMATEX {
    wFormatTag: 3,
    nChannels: 2,
    nSamplesPerSec: 48000,
    nAvgBytesPerSec: 384000,
    nBlockAlign: 8,
    wBitsPerSample: 32,
    cbSize: 0,
};
const FLAGS: u32 = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
    | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
#[derive(Debug, Clone, Copy, Default)]
pub struct Format {
    pub rate: u32,
    pub channels: u16,
    pub capacity: u32,
    pub requested: u32,
}
pub struct Client {
    // Drop the device and its event only after releasing the service interfaces.
    api: IAudioClient,
    event: Handle,
    pub format: Format,
    _com: Audio,
}
impl Drop for Client {
    fn drop(&mut self) {
        unsafe {
            let _ = self.api.Stop();
        }
    }
}
impl Client {
    fn open(device: &str, ms: u32, flags: u32) -> Result<Self> {
        ensure!(ms > 0 && ms <= 250, "音频缓冲时长无效");
        let audio = Audio::new(false)?;
        let dev = audio.device(device)?;
        unsafe {
            let event = Handle::new(CreateEventW(null(), 0, 0, null()))?;
            let api: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
            let fmt = api.GetMixFormat()?;
            ensure!(!fmt.is_null(), "音频格式为空");
            let (rate, channels) = ((*fmt).nSamplesPerSec, (*fmt).nChannels);
            CoTaskMemFree(Some(fmt.cast()));
            api.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                FLAGS | flags,
                i64::from(ms) * 10000,
                0,
                &FMT,
                None,
            )?;
            let capacity = api.GetBufferSize()?;
            ensure!((1..=48000).contains(&capacity), "音频缓冲大小异常");
            api.SetEventHandle(HANDLE(event.0))?;
            Ok(Self {
                api,
                event,
                format: Format {
                    rate,
                    channels,
                    capacity,
                    requested: ms,
                },
                _com: audio,
            })
        }
    }
    pub fn wait(&self, timeout: u32) -> Result<bool> {
        match unsafe { WaitForSingleObject(self.event.0, timeout) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(std::io::Error::last_os_error().into()),
        }
    }
    pub fn start(&self) -> Result<()> {
        unsafe {
            self.api.Start()?;
        }
        Ok(())
    }
}
pub struct Recorder {
    service: IAudioCaptureClient,
    pub client: Client,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Packet {
    pub flags: u32,
    pub position: u64,
    pub qpc: u64,
    pub frames: usize,
}
impl Packet {
    pub fn timestamp_error(&self) -> bool {
        self.flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0
    }
    pub fn discontinuity(&self) -> bool {
        self.flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0
    }
}
impl Recorder {
    pub fn open(device: &str, ms: u32, automatic: bool, loopback: bool) -> Result<Self> {
        let mut n = ms;
        let client = loop {
            let result = Client::open(
                device,
                n,
                if loopback {
                    AUDCLNT_STREAMFLAGS_LOOPBACK
                } else {
                    0
                },
            );
            match result {
                Ok(c) => break c,
                Err(e)
                    if !loopback
                        && automatic
                        && n < 30
                        && e.downcast_ref::<windows::core::Error>().is_some_and(|err| {
                            matches!(
                                err.code().0 as u32,
                                0x88890013 | 0x88890016 | 0x88890019 | 0x88890020 | 0x80070057
                            )
                        }) =>
                {
                    n += 10
                }
                Err(e) => return Err(e),
            }
        };
        let service = unsafe { client.api.GetService()? };
        Ok(Self { service, client })
    }
    pub fn drain(&self, mut consume: impl FnMut(&[f32], Packet)) -> Result<usize> {
        struct Release<'a>(&'a IAudioCaptureClient, u32);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                unsafe {
                    let _ = self.0.ReleaseBuffer(self.1);
                }
            }
        }
        let mut total = 0;
        for _ in 0..256 {
            unsafe {
                if self.service.GetNextPacketSize()? == 0 {
                    break;
                }
                let (mut ptr, mut n, mut flags, mut pos, mut qpc) = (null_mut(), 0, 0, 0, 0);
                self.service.GetBuffer(
                    &mut ptr,
                    &mut n,
                    &mut flags,
                    Some(&mut pos),
                    Some(&mut qpc),
                )?;
                if n == 0 {
                    break;
                }
                let release = Release(&self.service, n);
                ensure!(n <= self.client.format.capacity, "捕获数据包越界");
                let count = n as usize * 2;
                let meta = Packet {
                    flags,
                    position: pos,
                    qpc,
                    frames: n as usize,
                };
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                    // The data pointer of a silent packet may be null.
                    static ZERO: [f32; 96000] = [0.; 96000];
                    consume(&ZERO[..count], meta)
                } else {
                    ensure!(!ptr.is_null(), "WASAPI 未提供有效的样本地址");
                    let data = std::slice::from_raw_parts(ptr.cast::<f32>(), count);
                    consume(data, meta)
                }
                std::mem::forget(release);
                self.service.ReleaseBuffer(n)?;
                total += n as usize;
            }
        }
        Ok(total)
    }
}
pub struct Renderer {
    service: IAudioRenderClient,
    pub client: Client,
}
impl Renderer {
    pub fn open(device: &str, ms: u32) -> Result<Self> {
        let client = Client::open(device, ms, 0)?;
        let service = unsafe { client.api.GetService()? };
        Ok(Self { client, service })
    }
    pub fn fill(&self, write: impl FnOnce(&mut [f32]) -> bool) -> Result<usize> {
        struct Release<'a>(&'a IAudioRenderClient, u32);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                unsafe {
                    let _ = self
                        .0
                        .ReleaseBuffer(self.1, AUDCLNT_BUFFERFLAGS_SILENT.0 as _);
                }
            }
        }
        unsafe {
            let avail = self
                .client
                .format
                .capacity
                .checked_sub(self.client.api.GetCurrentPadding()?)
                .context("播放缓冲状态异常")?;
            if avail == 0 {
                return Ok(0);
            }
            let ptr = self.service.GetBuffer(avail)?;
            let release = Release(&self.service, avail);
            ensure!(!ptr.is_null(), "WASAPI 未提供输出缓冲区");
            let samples = std::slice::from_raw_parts_mut(ptr.cast::<f32>(), avail as usize * 2);
            samples.fill(0.);
            let signal = write(samples);
            std::mem::forget(release);
            self.service.ReleaseBuffer(
                avail,
                if signal {
                    0
                } else {
                    AUDCLNT_BUFFERFLAGS_SILENT.0 as _
                },
            )?;
            Ok(avail as usize)
        }
    }
}
#[derive(Default)]
struct State {
    stop: AtomicBool,
    stopped: AtomicBool,
    frames: AtomicU64,
    discontinuous: AtomicU64,
    dropped: AtomicU64,
    last: AtomicU64,
    tid: AtomicU64,
    mmcss: AtomicU64,
    error: std::sync::OnceLock<String>,
}
impl State {
    fn priority(&self) -> Priority {
        Priority::register(|tid, p| {
            self.tid.store(tid, Release);
            self.mmcss.store(p, Release);
        })
    }
}
#[derive(Clone)]
pub struct Status(Arc<State>);
#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub frames: u64,
    pub discontinuities: u64,
    pub dropped: u64,
    pub last: u64,
    pub tid: u64,
    pub mmcss: u64,
}
impl Status {
    pub fn stopped(&self) -> bool {
        self.0.stopped.load(Acquire)
    }
    pub fn error(&self) -> Option<&str> {
        self.0.error.get().map(String::as_str)
    }
    pub fn stats(&self) -> Stats {
        let s = &self.0;
        Stats {
            frames: s.frames.load(Acquire),
            discontinuities: s.discontinuous.load(Acquire),
            dropped: s.dropped.load(Acquire),
            last: s.last.load(Acquire),
            tid: s.tid.load(Acquire),
            mmcss: s.mmcss.load(Acquire),
        }
    }
}
pub struct Worker {
    status: Status,
    finished: mpsc::Receiver<()>,
}
impl Worker {
    pub fn observer(&self) -> Status {
        self.status.clone()
    }
    pub fn request_stop(&self) {
        self.status.0.stop.store(true, Release)
    }
    pub fn close(self) -> bool {
        self.request_stop();
        self.finished.recv_timeout(Duration::from_secs(2)).is_ok()
    }
    fn launch<T: Send + 'static>(
        name: &str,
        f: impl FnOnce(&State, &mpsc::SyncSender<T>) -> Result<()> + Send + 'static,
    ) -> Result<(Self, T)> {
        let status = Status(Arc::new(State::default()));
        let state = status.0.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        let (done, finished) = mpsc::channel();
        thread::Builder::new()
            .name(name.to_owned())
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&state, &tx)));
                match result {
                    Ok(Ok(())) => (),
                    Ok(Err(e)) => {
                        let _ = state.error.set(format!("{e:#}"));
                    }
                    Err(_) => {
                        let _ = state.error.set("设备工作线程异常退出".into());
                    }
                }
                state.stopped.store(true, Release);
                drop(tx);
                let _ = done.send(());
            })?;
        let worker = Self { status, finished };
        let reply = rx
            .recv_timeout(Duration::from_secs(4))
            .map_err(|_| anyhow!("{}", worker.status.error().unwrap_or("设备未及时就绪")))?;
        Ok((worker, reply))
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.request_stop()
    }
}
/// Created and dropped on the WASAPI capture thread. No COM interface crosses threads.
/// Called on complete 10 ms stereo blocks, before the microphone queue or AI worker.
pub trait CaptureEffect {
    fn process(
        &mut self,
        samples: &mut [f32; 960],
        start_hns: u64,
        discontinuity: bool,
    ) -> Result<()>;
}
struct Assembler {
    block: [f32; 960],
    filled: usize,
    start: u64,
    gap: bool,
}
impl Assembler {
    fn new() -> Self {
        Self {
            block: [0.; 960],
            filled: 0,
            start: 0,
            gap: false,
        }
    }
    fn push(
        &mut self,
        mut data: &[f32],
        packet: Packet,
        gap: bool,
        effect: &mut dyn CaptureEffect,
        mut emit: impl FnMut(&[f32]),
    ) -> Result<()> {
        if gap {
            self.filled = 0;
            self.gap = true;
        }
        let mut consumed = 0;
        while !data.is_empty() {
            if self.filled == 0 {
                self.start = if packet.flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0
                    || packet.qpc == 0
                {
                    0
                } else {
                    packet.qpc.saturating_add(consumed * 10_000_000 / 48000)
                };
            }
            let n = (960 - self.filled).min(data.len());
            self.block[self.filled..self.filled + n].copy_from_slice(&data[..n]);
            self.filled += n;
            consumed += (n / 2) as u64;
            data = &data[n..];
            if self.filled == 960 {
                effect.process(&mut self.block, self.start, self.gap)?;
                emit(&self.block);
                self.filled = 0;
                self.gap = false;
            }
        }
        Ok(())
    }
}
pub struct Capture {
    pub worker: Worker,
    pub reader: PcmReader,
    pub format: Format,
}
impl Capture {
    pub fn open(id: String, ms: u32, automatic: bool) -> Result<Self> {
        Self::open_processed(id, ms, automatic, || Ok(None))
    }
    pub fn open_processed(
        id: String,
        ms: u32,
        automatic: bool,
        create: impl FnOnce() -> Result<Option<Box<dyn CaptureEffect>>> + Send + 'static,
    ) -> Result<Self> {
        let (mut writer, reader) = pcm_pair();
        let (worker, format) = Worker::launch("Flow capture", move |s, ready| {
            let rec = Recorder::open(&id, ms, automatic, false)?;
            let mut effect = create()?;
            let mut blocks = Assembler::new();
            let _priority = s.priority();
            let format = rec.client.format;
            rec.client.start()?;
            ready.send(format).map_err(|_| anyhow!("采集已取消"))?;
            let mut last = now();
            let mut first = true;
            while !s.stop.load(Acquire) {
                if !rec.client.wait(60)? {
                    ensure!(now() - last < 3000, "麦克风没有响应");
                    continue;
                }
                last = now();
                let mut status = Ok(());
                rec.drain(|data, packet| {
                    if status.is_err() {
                        return;
                    }
                    let gap = !first
                        && packet.flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0;
                    if gap {
                        s.discontinuous.fetch_add(1, Relaxed);
                    }
                    first = false;
                    let mut emit = |block: &[f32]| {
                        if !writer.write(block) {
                            s.dropped.fetch_add((block.len() / 2) as u64, Relaxed);
                        }
                    };
                    if let Some(f) = &mut effect {
                        status = blocks.push(data, packet, gap, f.as_mut(), emit);
                    } else {
                        emit(data);
                    }
                    s.last.store(now(), Release);
                    s.frames.fetch_add(packet.frames as u64, Relaxed);
                })?;
                status?;
            }
            Ok(())
        })?;
        Ok(Self {
            worker,
            reader,
            format,
        })
    }
}
pub struct Mirror {
    pub worker: Worker,
    pub writer: PcmWriter,
}
impl Mirror {
    pub fn open(id: String) -> Result<Self> {
        Self::open_buffered(id, 30, -20)
    }
    /// Output-only bus. Never use the device readback as another matrix input.
    pub fn open_bus(id: String) -> Result<Self> {
        Self::open_buffered(id, 10, -10)
    }
    fn open_buffered(id: String, buffer_ms: u32, queue_ms: i32) -> Result<Self> {
        let (writer, mut reader) = pcm_pair();
        let (worker, ()) = Worker::launch("Flow render mirror", move |s, ready| {
            let sink = Renderer::open(&id, buffer_ms)?;
            let _priority = s.priority();
            sink.fill(|_| false)?;
            sink.client.start()?;
            ready.send(()).map_err(|_| anyhow!("镜像已取消"))?;
            let mut last = now();
            while !s.stop.load(Acquire) {
                if !sink.client.wait(60)? {
                    ensure!(now() - last < 3000, "镜像设备没有响应");
                    continue;
                }
                last = now();
                sink.fill(|samples| {
                    let t = reader.pull(samples, queue_ms, last);
                    if t.ready && t.received < samples.len() {
                        s.discontinuous.fetch_add(1, Relaxed);
                    }
                    s.frames.fetch_add((t.received / 2) as u64, Relaxed);
                    s.last.store(last, Release);
                    t.received > 0
                })?;
            }
            Ok(())
        })?;
        Ok(Self { worker, writer })
    }
}
