//! Streaming DeepFilterNet3, one 480-sample step per channel. See tools/voice/export_streaming.py.
//! Analysis, ERB features and synthesis follow upstream libDF (MIT, Hendrik Schröter).
use crate::{
    native::{load, verified, Assets},
    FRAMES,
};
use anyhow::{bail, ensure, Context, Result};
use libloading::os::windows::Library;
use ort_sys::*;
use realfft::{num_complex::Complex32 as C, ComplexToReal, RealFftPlanner, RealToComplex};
use std::{
    ffi::CStr,
    path::Path,
    ptr::{null, null_mut},
    sync::Arc,
};

const FFT: usize = FRAMES * 2;
const BINS: usize = FRAMES + 1;
const DF: usize = 96;
const ORDER: usize = 5;
const BANDS: usize = 32;
const MODEL_HASH: &str = "54c77469ed3eb76010ca21f560ed4ec9b790f2f996354cd225550077ff62f9fb";
pub(crate) struct Model {
    api: *const OrtApi,
    env: *mut OrtEnv,
    options: *mut OrtSessionOptions,
    session: *mut OrtSession,
    memory: *mut OrtMemoryInfo,
    size: i64,
    _library: Library,
}
// ORT CPU Session::Run permits concurrent calls. All mutable buffers are kept
// outside this struct. An Arc keeps the DLL, session and names alive through each call.
unsafe impl Send for Model {}
unsafe impl Sync for Model {}
impl Drop for Model {
    fn drop(&mut self) {
        unsafe {
            let a = &*self.api;
            if !self.memory.is_null() {
                (a.ReleaseMemoryInfo)(self.memory)
            }
            if !self.session.is_null() {
                (a.ReleaseSession)(self.session)
            }
            if !self.options.is_null() {
                (a.ReleaseSessionOptions)(self.options)
            }
            if !self.env.is_null() {
                (a.ReleaseEnv)(self.env)
            }
        }
    }
}
fn check(api: &OrtApi, status: OrtStatusPtr) -> Result<()> {
    if status.0.is_null() {
        return Ok(());
    }
    unsafe {
        let p = (api.GetErrorMessage)(status.0);
        let msg = if p.is_null() {
            String::from("未知错误")
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        };
        (api.ReleaseStatus)(status.0);
        bail!("ONNX Runtime · {msg}")
    }
}
impl Model {
    pub fn open(root: &Path) -> Result<Self> {
        let (name, hash, size) = ("DeepFilterNet3.onnx", MODEL_HASH, 26304);
        let model = verified(&root.join("Models").join(name), hash)?;
        verified(
            &root.join("Runtime/onnxruntime_providers_shared.dll"),
            "F2540B89707B47895C2A732BFD04E34A695C580D22301EF44C0F01F09B001673",
        )?;
        let lib = load(
            &root.join("Runtime/onnxruntime.dll"),
            "B95EFB2113B603BBBF3F191061C5516A871ED546893C820E4F3B7B6C358DBF2A",
        )?;
        unsafe {
            let get =
                lib.get::<unsafe extern "system" fn() -> *const OrtApiBase>(b"OrtGetApiBase\0")?;
            let base = get().as_ref().context("ONNX Runtime 接口不可用")?;
            let api = (base.GetApi)(ORT_API_VERSION)
                .as_ref()
                .context("ONNX Runtime API 版本不兼容")?;
            let mut this = Self {
                api,
                env: null_mut(),
                options: null_mut(),
                session: null_mut(),
                memory: null_mut(),
                size,
                _library: lib,
            };
            check(
                api,
                (api.CreateEnv)(
                    OrtLoggingLevel::ORT_LOGGING_LEVEL_ERROR,
                    c"FDR Flow".as_ptr(),
                    &mut this.env,
                ),
            )?;
            check(api, (api.CreateSessionOptions)(&mut this.options))?;
            check(api, (api.SetIntraOpNumThreads)(this.options, 1))?;
            check(api, (api.SetInterOpNumThreads)(this.options, 1))?;
            check(
                api,
                (api.CreateSessionFromArray)(
                    this.env,
                    model.as_ptr().cast(),
                    model.len(),
                    this.options,
                    &mut this.session,
                ),
            )?;
            check(
                api,
                (api.CreateCpuMemoryInfo)(
                    OrtAllocatorType::OrtArenaAllocator,
                    OrtMemType::OrtMemTypeDefault,
                    &mut this.memory,
                ),
            )?;
            let mut count = 0;
            check(api, (api.SessionGetInputCount)(this.session, &mut count))?;
            ensure!(count == 3, "模型输入数错误");
            check(api, (api.SessionGetOutputCount)(this.session, &mut count))?;
            ensure!(count == 4, "模型输出数错误");
            Ok(this)
        }
    }
}

struct Tensor {
    model: Arc<Model>,
    handle: *mut OrtValue,
    data: Box<[f32]>,
}
// Each channel owns its buffers exclusively. They never move or resize while bound.
unsafe impl Send for Tensor {}
impl Drop for Tensor {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { ((*self.model.api).ReleaseValue)(self.handle) }
        }
    }
}
impl Tensor {
    fn new(model: &Arc<Model>, shape: &[i64]) -> Result<Self> {
        let mut data = vec![0.; shape.iter().product::<i64>() as usize].into_boxed_slice();
        let mut handle = null_mut();
        unsafe {
            let api = &*model.api;
            check(
                api,
                (api.CreateTensorWithDataAsOrtValue)(
                    model.memory,
                    data.as_mut_ptr().cast(),
                    data.len() * 4,
                    shape.as_ptr(),
                    shape.len(),
                    ONNXTensorElementDataType::ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                    &mut handle,
                ),
            )?;
        }
        Ok(Self {
            model: model.clone(),
            handle,
            data,
        })
    }
}
struct Network {
    erb: Tensor,
    spec: Tensor,
    state: Tensor,
    gain: Tensor,
    taps: Tensor,
    snr: Tensor,
    next: Tensor,
}
impl Network {
    fn new(m: &Arc<Model>) -> Result<Self> {
        Ok(Self {
            erb: Tensor::new(m, &[1, 1, 1, 32])?,
            spec: Tensor::new(m, &[1, 2, 1, 96])?,
            state: Tensor::new(m, &[m.size])?,
            gain: Tensor::new(m, &[1, 1, 1, 32])?,
            taps: Tensor::new(m, &[1, 1, 96, 10])?,
            snr: Tensor::new(m, &[1, 1, 1])?,
            next: Tensor::new(m, &[m.size])?,
        })
    }
    fn step(&mut self) -> Result<()> {
        let m = &self.erb.model;
        let names = [
            c"feat_erb".as_ptr(),
            c"feat_spec".as_ptr(),
            c"state".as_ptr(),
        ];
        let out = [
            c"m".as_ptr(),
            c"coefs".as_ptr(),
            c"lsnr".as_ptr(),
            c"next_state".as_ptr(),
        ];
        let inputs = [self.erb.handle, self.spec.handle, self.state.handle];
        let mut outputs = [
            self.gain.handle,
            self.taps.handle,
            self.snr.handle,
            self.next.handle,
        ];
        unsafe {
            let api = &*m.api;
            check(
                api,
                (api.Run)(
                    m.session,
                    null(),
                    names.as_ptr(),
                    inputs.as_ptr().cast(),
                    3,
                    out.as_ptr(),
                    4,
                    outputs.as_mut_ptr(),
                ),
            )?;
        }
        std::mem::swap(&mut self.state, &mut self.next);
        Ok(())
    }
}

struct Spectra {
    analysis: Arc<dyn RealToComplex<f32>>,
    synthesis: Arc<dyn ComplexToReal<f32>>,
    scratch: Vec<C>,
    window: [f32; FFT],
    samples: [f32; FFT],
    overlap: [f32; FRAMES],
    // High frequency gains use the aligned frame. The low bins use all five spectra.
    history: Box<[[C; BINS]; ORDER]>,
    bins: [usize; BANDS],
    means: [f32; BANDS],
    norms: [f32; DF],
    index: usize,
}
impl Spectra {
    fn new() -> Self {
        let mut fft = RealFftPlanner::<f32>::new();
        let analysis = fft.plan_fft_forward(FFT);
        let synthesis = fft.plan_fft_inverse(FFT);
        let count = analysis.get_scratch_len().max(synthesis.get_scratch_len());
        let pi = std::f64::consts::PI;
        let window = std::array::from_fn(|i| {
            let s = (pi * (i as f64 + 0.5) / FFT as f64).sin();
            (pi * 0.5 * s * s).sin() as f32
        });
        let mut start = 0;
        let bins = std::array::from_fn(|i| {
            let upper = (1.0 + 24000.0_f64 / (24.7 * 9.265)).powf((i + 1) as f64 / BANDS as f64);
            let stop = if i == BANDS - 1 {
                BINS
            } else {
                (((upper - 1.) * 24.7 * 9.265 / 50.).round() as usize).max(start + 2)
            };
            let width = stop - start;
            start = stop;
            width
        });
        Self {
            analysis,
            synthesis,
            window,
            bins,
            index: 0,
            scratch: vec![C::default(); count],
            samples: [0.; FFT],
            overlap: [0.; FRAMES],
            history: Box::new([[C::new(0., 0.); BINS]; ORDER]),
            means: std::array::from_fn(|i| -60. - 30. * i as f32 / 31.),
            norms: std::array::from_fn(|i| 0.001 - 0.0009 * i as f32 / 95.),
        }
    }
    fn analyze(
        &mut self,
        net: &mut Network,
        previous: &[f32; FRAMES],
        now: &[f32; FRAMES],
    ) -> Result<()> {
        for i in 0..FRAMES {
            self.samples[i] = previous[i] * self.window[i];
            self.samples[i + FRAMES] = now[i] * self.window[i + FRAMES];
        }
        let x = &mut self.history[self.index];
        self.analysis
            .process_with_scratch(&mut self.samples, x, &mut self.scratch)?;
        for bin in x.iter_mut() {
            *bin *= 1. / FFT as f32;
        }
        let mut offset = 0;
        for (b, &width) in self.bins.iter().enumerate() {
            let power = x[offset..offset + width]
                .iter()
                .map(|v| v.norm_sqr())
                .sum::<f32>()
                / width as f32;
            let db = 10. * (power + 1e-10).log10();
            let avg = &mut self.means[b];
            *avg += 0.01 * (db - *avg);
            net.erb.data[b] = (db - *avg) / 40.;
            offset += width;
        }
        for (i, z) in x[..DF].iter().enumerate() {
            self.norms[i] += 0.01 * (z.norm() - self.norms[i]);
            let scale = self.norms[i].max(1e-16).sqrt().recip();
            net.spec.data[i] = z.re * scale;
            net.spec.data[DF + i] = z.im * scale;
        }
        self.index = (self.index + 1) % ORDER;
        Ok(())
    }
    fn synthesize(&mut self, net: &Network, lead: usize, out: &mut [f32; FRAMES]) -> Result<()> {
        let mut enhanced = self.history[(self.index + ORDER - 1 - lead) % ORDER];
        let mut offset = 0;
        for (b, &width) in self.bins.iter().enumerate() {
            for z in &mut enhanced[offset..offset + width] {
                *z *= net.gain.data[b]
            }
            offset += width;
        }
        for (i, y) in enhanced[..DF].iter_mut().enumerate() {
            *y = C::default();
            for j in 0..ORDER {
                let p = 2 * (i * ORDER + j);
                *y += self.history[(self.index + j) % ORDER][i]
                    * C::new(net.taps.data[p], net.taps.data[p + 1]);
            }
        }
        enhanced[0].im = 0.;
        enhanced[BINS - 1].im = 0.;
        self.synthesis
            .process_with_scratch(&mut enhanced, &mut self.samples, &mut self.scratch)?;
        for (i, y) in out.iter_mut().enumerate() {
            *y = self.overlap[i] + self.samples[i] * self.window[i];
            self.overlap[i] = self.samples[i + FRAMES] * self.window[i + FRAMES];
        }
        Ok(())
    }
}
pub(crate) struct Deep {
    net: Network,
    stft: Spectra,
    dry: [[f32; FRAMES]; 3],
    runs: u64,
}
impl Deep {
    pub fn new(assets: &Assets) -> Result<Self> {
        let m = assets.model()?;
        Ok(Self {
            net: Network::new(&m)?,
            stft: Spectra::new(),
            dry: [[0.; FRAMES]; 3],
            runs: 0,
        })
    }
    /// Duplicated mono endpoints use one network until the first distinct sample.
    /// Fork all recurrent and filter history once, without sharing future state.
    pub fn follow(&mut self, src: &Self) {
        self.net.state.data.copy_from_slice(&src.net.state.data);
        self.stft.overlap = src.stft.overlap;
        self.stft.history.copy_from_slice(&*src.stft.history);
        self.stft.means = src.stft.means;
        self.stft.norms = src.stft.norms;
        self.stft.index = src.stft.index;
        self.dry = src.dry;
        self.runs = src.runs;
    }
    pub fn runs(&self) -> u64 {
        self.runs
    }
    pub fn process(&mut self, block: &mut [f32; FRAMES], strength: f32) -> Result<()> {
        let lead = 2;
        let index = self.runs as usize % 3;
        self.stft
            .analyze(&mut self.net, &self.dry[(index + 2) % 3], block)?;
        self.net.step()?;
        let mut wet = [0.; FRAMES];
        self.stft.synthesize(&self.net, lead, &mut wet)?;
        let dry = (index + 2 - lead) % 3;
        for i in 0..FRAMES {
            let x = block[i];
            let aligned = self.dry[dry][i];
            let y = aligned + strength * (wet[i] - aligned);
            self.dry[index][i] = x;
            block[i] = y;
        }
        self.runs += 1;
        Ok(())
    }
}
