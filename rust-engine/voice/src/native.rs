//! Version-pinned, application-local libraries. Never resolve audio libraries relative to cwd.
use crate::deep::Model;
use crate::{Block, FRAMES};
use anyhow::{ensure, Context, Result};
use libloading::os::windows::Library;
use std::{
    ffi::c_void,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};
use windows_sys::Win32::{
    Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE},
    System::LibraryLoader::{LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32},
};
type P = *mut c_void;
type Destroy = unsafe extern "C" fn(P);
pub(crate) fn verified(path: &Path, expected: &str) -> Result<Vec<u8>> {
    ensure!(
        path.metadata()?.len() <= 64 * 1024 * 1024,
        "音效文件大小无效"
    );
    let data = std::fs::read(path)?;
    let mut hash = [0u8; 32];
    let hr = unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            std::ptr::null(),
            0,
            data.as_ptr(),
            data.len().try_into()?,
            hash.as_mut_ptr(),
            32,
        )
    };
    ensure!(hr >= 0, "无法校验音效文件");
    let hex: String = hash.iter().map(|x| format!("{x:02X}")).collect();
    ensure!(
        hex.eq_ignore_ascii_case(expected),
        "音效文件版本不匹配 · {}",
        path.file_name().unwrap_or_default().to_string_lossy()
    );
    Ok(data)
}
pub(crate) fn load(file: &Path, hash: &str) -> Result<Library> {
    ensure!(file.is_absolute(), "音效路径无效");
    verified(file, hash).with_context(|| {
        format!(
            "校验音效组件 {}",
            file.file_name().unwrap_or_default().to_string_lossy()
        )
    })?;
    // SAFETY: only the pinned DLL and system dependencies can be loaded here.
    Ok(unsafe {
        Library::load_with_flags(
            file,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    }?)
}
pub struct Assets {
    pub(crate) root: PathBuf,
    apm: OnceLock<Arc<ApmApi>>,
    rn: OnceLock<Arc<RnApi>>,
    // The loader and control thread own the cache. Frame processing holds
    // its own Arc and never takes this lock.
    model: Mutex<(Option<Arc<Model>>, Option<std::time::Instant>)>,
    loading: [Mutex<()>; 2],
}
impl Assets {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            apm: OnceLock::new(),
            rn: OnceLock::new(),
            model: Mutex::new((None, None)),
            loading: std::array::from_fn(|_| Mutex::new(())),
        }
    }
    fn get<T>(
        &self,
        slot: usize,
        cache: &OnceLock<Arc<T>>,
        load: impl FnOnce(&Path) -> Result<T>,
    ) -> Result<Arc<T>> {
        if let Some(x) = cache.get() {
            return Ok(x.clone());
        }
        // Loader threads only. Do not cache a transient failure, so a later explicit retry can succeed.
        let _lock = self.loading[slot]
            .lock()
            .map_err(|_| anyhow::anyhow!("音效加载器异常"))?;
        if let Some(x) = cache.get() {
            return Ok(x.clone());
        }
        let next = Arc::new(load(&self.root)?);
        let _ = cache.set(next.clone());
        Ok(next)
    }
    pub(crate) fn model(&self) -> Result<Arc<Model>> {
        let mut slot = self
            .model
            .lock()
            .map_err(|_| anyhow::anyhow!("降噪模型加载器异常"))?;
        slot.1 = None;
        if let Some(model) = slot.0.as_ref() {
            return Ok(model.clone());
        }
        let model = Arc::new(Model::open(&self.root)?);
        slot.0 = Some(model.clone());
        Ok(model)
    }
    /// Called once per second by the control loop. Never unload a session
    /// during processing, a crossfade, or another channel's warm-up.
    pub fn retire_unused(&self, now: std::time::Instant) -> bool {
        let Ok(mut slot) = self.model.try_lock() else {
            return false;
        };
        if !slot.0.as_ref().is_some_and(|m| Arc::strong_count(m) == 1) {
            slot.1 = None;
            return false;
        }
        let idle = *slot.1.get_or_insert(now);
        if now.saturating_duration_since(idle) < std::time::Duration::from_secs(45) {
            return false;
        }
        let model = slot.0.take();
        slot.1 = None;
        drop(slot);
        drop(model);
        true
    }
    /// Explicit warm-up. Each immutable CPU session is shared, but no recurrent state is.
    pub fn prewarm(&self, fx: &crate::Fx) -> Result<()> {
        if fx.on {
            if fx.mic && fx.echo {
                self.get(0, &self.apm, ApmApi::open)?;
            }
            if fx.ai && fx.strength > 0 {
                if fx.quality {
                    self.model()?;
                } else {
                    self.get(1, &self.rn, RnApi::open)?;
                }
            }
        }
        Ok(())
    }
    pub fn loaded(&self) -> [bool; 3] {
        [
            self.apm.get().is_some(),
            self.rn.get().is_some(),
            self.model.lock().is_ok_and(|cache| cache.0.is_some()),
        ]
    }
}
struct RnApi {
    create: unsafe extern "C" fn(P) -> P,
    destroy: Destroy,
    run: unsafe extern "C" fn(P, *mut f32, *const f32) -> f32,
    _lib: Library,
}
impl RnApi {
    fn open(root: &Path) -> Result<Self> {
        let lib = load(
            &root.join("Effects/rnnoise.dll"),
            "A5A3A1F2A37BA4AE7D0527EB01B91F6887AFB46A2CED277DB3A1E51E5AF2FA39",
        )?;
        unsafe {
            let step = lib.get::<unsafe extern "C" fn() -> i32>(b"rnnoise_get_frame_size\0")?;
            ensure!(step() == FRAMES as i32, "RNNoise 帧长不匹配");
            Ok(Self {
                create: *lib.get(b"rnnoise_create\0")?,
                destroy: *lib.get(b"rnnoise_destroy\0")?,
                run: *lib.get(b"rnnoise_process_frame\0")?,
                _lib: lib,
            })
        }
    }
}
pub(crate) struct Rn {
    api: Arc<RnApi>,
    state: P,
    dry: [f32; 960],
    pos: usize,
    runs: u64,
}
// The RNNoise state has one exclusive owner; all calls and destruction are serialized by ownership.
unsafe impl Send for Rn {}
impl Drop for Rn {
    fn drop(&mut self) {
        unsafe { (self.api.destroy)(self.state) }
    }
}
impl Rn {
    pub fn new(a: &Assets) -> Result<Self> {
        let api = a.get(1, &a.rn, RnApi::open)?;
        let state = unsafe { (api.create)(std::ptr::null_mut()) };
        ensure!(!state.is_null(), "RNNoise 初始化失败");
        Ok(Self {
            api,
            state,
            dry: [0.; 960],
            pos: 0,
            runs: 0,
        })
    }
    pub fn process(&mut self, block: &mut [f32; FRAMES], strength: f32) {
        let input = block.map(|x| x * 32768.);
        let mut wet = [0f32; FRAMES];
        unsafe {
            (self.api.run)(self.state, wet.as_mut_ptr(), input.as_ptr());
        }
        for (x, y) in block.iter_mut().zip(wet) {
            let dry = self.dry[self.pos];
            self.dry[self.pos] = *x;
            *x = y * (strength / 32768.) + dry * (1. - strength);
            self.pos = (self.pos + 1) % 960
        }
        self.runs += 1;
    }
    pub fn runs(&self) -> u64 {
        self.runs
    }
}
type Stream = unsafe extern "C" fn(P, *const *const f32, P, P, *const *mut f32) -> i32;
struct ApmApi {
    create: unsafe extern "C" fn() -> P,
    destroy: Destroy,
    config: unsafe extern "C" fn() -> P,
    release: Destroy,
    stream: unsafe extern "C" fn(i32, usize) -> P,
    delete: Destroy,
    pipeline: unsafe extern "C" fn(P, i32, i32, i32, i32),
    noise: unsafe extern "C" fn(P, i32, i32),
    agc: unsafe extern "C" fn(P, i32, i32, i32, i32, i32),
    agc2: unsafe extern "C" fn(P, i32),
    high: unsafe extern "C" fn(P, i32),
    echo: unsafe extern "C" fn(P, i32, i32),
    apply: unsafe extern "C" fn(P, P) -> i32,
    init: unsafe extern "C" fn(P) -> i32,
    reverse: Stream,
    process: Stream,
    delay: unsafe extern "C" fn(P, i32),
    _lib: Library,
}
impl ApmApi {
    fn open(root: &Path) -> Result<Self> {
        let lib = load(
            &root.join("Effects/webrtc-apm.dll"),
            "30C90398DCB482280C3852111485567864D20C3D3FEB1D26F8B37A244271C297",
        )?;
        macro_rules! symbol {
            ($id:literal) => {
                *lib.get(concat!("webrtc_apm_", $id, "\0").as_bytes())?
            };
        }
        unsafe {
            Ok(Self {
                create: symbol!("create"),
                destroy: symbol!("destroy"),
                config: symbol!("config_create"),
                release: symbol!("config_destroy"),
                stream: symbol!("stream_config_create"),
                delete: symbol!("stream_config_destroy"),
                pipeline: symbol!("config_set_pipeline"),
                noise: symbol!("config_set_noise_suppression"),
                agc: symbol!("config_set_gain_controller1"),
                agc2: symbol!("config_set_gain_controller2"),
                high: symbol!("config_set_high_pass_filter"),
                echo: symbol!("config_set_echo_canceller"),
                apply: symbol!("apply_config"),
                init: symbol!("initialize"),
                reverse: symbol!("process_reverse_stream"),
                process: symbol!("process_stream"),
                delay: symbol!("set_stream_delay_ms"),
                _lib: lib,
            })
        }
    }
}
pub(crate) struct Apm {
    api: Arc<ApmApi>,
    apm: P,
    mono: P,
    stereo: P,
    independent: bool,
}
impl Drop for Apm {
    fn drop(&mut self) {
        unsafe {
            if !self.apm.is_null() {
                (self.api.destroy)(self.apm);
            }
            for v in [self.mono, self.stereo] {
                if !v.is_null() {
                    (self.api.delete)(v);
                }
            }
        }
    }
}
impl Apm {
    pub fn new(assets: &Assets) -> Result<Self> {
        let a = assets.get(0, &assets.apm, ApmApi::open)?;
        unsafe {
            let s = Self {
                api: a.clone(),
                apm: (a.create)(),
                mono: (a.stream)(48000, 1),
                stereo: (a.stream)(48000, 2),
                independent: false,
            };
            ensure!(
                !s.apm.is_null() && !s.mono.is_null() && !s.stereo.is_null(),
                "WebRTC 初始化失败"
            );
            let cfg = (a.config)();
            ensure!(!cfg.is_null(), "WebRTC 配置失败");
            (a.pipeline)(cfg, 48000, 1, 1, 0);
            (a.high)(cfg, 0); // User-controlled high-pass is downstream of AEC.
            (a.echo)(cfg, 1, 0);
            (a.noise)(cfg, 0, 0);
            (a.agc)(cfg, 0, 0, 3, 0, 0);
            (a.agc2)(cfg, 0);
            let applied = (a.apply)(s.apm, cfg);
            (a.release)(cfg);
            ensure!(
                applied >= 0 && (a.init)(s.apm) >= 0,
                "WebRTC 配置失败 ({applied})"
            );
            Ok(s)
        }
    }
    pub fn run(
        &mut self,
        signal: &mut [[f32; FRAMES]; 2],
        reference: &Block,
        playback: i32,
    ) -> Result<()> {
        unsafe {
            {
                let mut far: [f32; FRAMES] =
                    std::array::from_fn(|i| 0.5 * (reference[i * 2] + reference[i * 2 + 1]));
                let ptr = far.as_mut_ptr();
                let rc = (self.api.reverse)(
                    self.apm,
                    [ptr.cast_const()].as_ptr(),
                    self.mono,
                    self.mono,
                    [ptr].as_ptr(),
                );
                ensure!(rc >= 0, "WebRTC 反向流异常 ({rc})");
                if playback >= 0 {
                    (self.api.delay)(self.apm, playback.clamp(0, 500));
                }
            }
            // USB headset microphones frequently report two identical channels.
            // Independent AEC comfort noise would otherwise turn one microphone into
            // two distinct network inputs. Switch to stereo on the first difference.
            self.independent |= signal[0] != signal[1];
            let stream = if self.independent {
                self.stereo
            } else {
                self.mono
            };
            let out = [signal[0].as_mut_ptr(), signal[1].as_mut_ptr()];
            let input = out.map(|p| p.cast_const());
            let rc = (self.api.process)(self.apm, input.as_ptr(), stream, stream, out.as_ptr());
            ensure!(rc >= 0, "WebRTC 处理失败 ({rc})");
            if !self.independent {
                signal[1] = signal[0];
            }
        }
        Ok(())
    }
}
