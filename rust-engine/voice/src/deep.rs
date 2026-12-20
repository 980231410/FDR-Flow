//! CPU-only ONNX Runtime 1.24 C API. Only the immutable session is shared.
//! Tensors and histories are private to one audio channel, including during a crossfade.
use crate::{
    native::{load, verified, Assets},
    FRAMES,
};
use anyhow::{bail, ensure, Context, Result};
use libloading::os::windows::Library;
use ort_sys::*;
use std::{
    ffi::{CStr, CString},
    path::Path,
    ptr::{null, null_mut},
    sync::Arc,
};
const N: usize = 13;
const HOP: usize = 512;
const ADVANCE: usize = 32;
pub const DELAY: usize = HOP * 4 - ADVANCE;
const SHAPES: [&[i64]; N] = [
    &[512],
    &[32],
    &[1, 96, 1],
    &[512],
    &[512],
    &[1, 1, 3, 32],
    &[1, 2, 3, 96],
    &[1, 64, 5, 96],
    &[5, 513, 2],
    &[7, 513, 2],
    &[1, 1, 256],
    &[2, 1, 256],
    &[2, 1, 256],
];
#[derive(serde::Deserialize)]
struct Meta {
    input_names: [String; N],
    output_names: [String; N],
    sample_rate: usize,
    frame_size: usize,
}
fn word(v: &[u8], off: usize) -> Result<usize> {
    let data = v.get(off..off + 2).context("NPZ 文件截断")?;
    Ok(u16::from_le_bytes(data.try_into()?) as usize)
}
// The shipped NPZ consists of 12 uncompressed, little-endian NPY 1.0 records with ZIP64 lengths.
// Reject a different archive layout rather than guessing a tensor shape. Verify the file hash first.
fn parse_initial(data: &[u8], names: &[String; N]) -> Result<Vec<Vec<f32>>> {
    let mut states = vec![vec![0.; HOP]];
    let mut remaining = data;
    for i in 1..N {
        ensure!(
            remaining.starts_with(b"PK\x03\x04")
                && word(remaining, 6)? == 0
                && word(remaining, 8)? == 0,
            "无效的初始状态存档"
        );
        let len = word(remaining, 26)?;
        let extra = word(remaining, 28)?;
        let name = remaining.get(30..30 + len).context("NPZ 目录不完整")?;
        ensure!(
            name == format!("{}.npy", names[i]).as_bytes(),
            "状态名称与模型不一致"
        );
        let meta = remaining
            .get(30 + len..30 + len + extra)
            .context("NPZ 目录不完整")?;
        ensure!(
            word(meta, 0)? == 1 && word(meta, 2)? == 16 && meta.len() == 20,
            "模型存档布局不匹配"
        );
        let size = u64::from_le_bytes(meta[4..12].try_into()?) as usize;
        ensure!(
            size <= remaining.len() && meta[4..12] == meta[12..20],
            "初始状态长度无效"
        );
        remaining = &remaining[30 + len + extra..];
        let body = remaining.get(..size).context("NPZ 长度越界")?;
        ensure!(body.starts_with(b"\x93NUMPY\x01\x00"), "NPY 版本错误");
        let start = 10 + word(body, 8)?;
        let header = std::str::from_utf8(body.get(10..start).context("NPY 头部截断")?)?;
        ensure!(
            header.contains("'<f4'") && header.contains("'fortran_order': False"),
            "需要连续 float32 状态"
        );
        let count = SHAPES[i].iter().product::<i64>() as usize;
        ensure!(body.len() - start == count * 4, "模型张量长度错误");
        let values: Vec<_> = body[start..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        ensure!(values.iter().all(|x| x.is_finite()), "初始状态包含无效数值");
        states.push(values);
        remaining = &remaining[size..];
    }
    ensure!(remaining.starts_with(b"PK\x01\x02"), "模型存档目录异常");
    Ok(states)
}
pub(crate) struct Model {
    api: *const OrtApi,
    env: *mut OrtEnv,
    options: *mut OrtSessionOptions,
    session: *mut OrtSession,
    memory: *mut OrtMemoryInfo,
    inputs: Vec<CString>,
    outputs: Vec<CString>,
    initial: Vec<Vec<f32>>,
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
        let model_dir = root.join("Models");
        let m: Meta = serde_json::from_slice(&verified(
            &model_dir.join("meta.json"),
            "F069011A01849629AD23FBB1D00F4417CF106D5E316E3F7FBCBA65CCE3440818",
        )?)?;
        ensure!(
            m.frame_size == HOP && m.sample_rate == 48000,
            "模型帧长或采样率错误"
        );
        let initial = parse_initial(
            &verified(
                &model_dir.join("initial_states.npz"),
                "1165503707B8859A6B650B6BB0DC5B6C55D30C2779D87502F97A77102B5D3872",
            )?,
            &m.input_names,
        )?;
        let model = verified(
            &model_dir.join("denoiser_model.onnx"),
            "B758C49D6708A5B7979E3DE185705A8A4915076C862FB17B1B304D9A72B75CDC",
        )?;
        let _provider = verified(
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
                initial,
                inputs: m
                    .input_names
                    .into_iter()
                    .map(CString::new)
                    .collect::<Result<_, _>>()?,
                outputs: m
                    .output_names
                    .into_iter()
                    .map(CString::new)
                    .collect::<Result<_, _>>()?,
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
            ensure!(count == N, "模型输入数错误");
            check(api, (api.SessionGetOutputCount)(this.session, &mut count))?;
            ensure!(count == N, "模型输出数错误");
            Ok(this)
        }
    }
}
struct Tensors {
    model: Arc<Model>,
    handles: [*mut OrtValue; N],
    data: Vec<Vec<f32>>,
}
impl Drop for Tensors {
    fn drop(&mut self) {
        unsafe {
            for h in self.handles {
                if !h.is_null() {
                    ((*self.model.api).ReleaseValue)(h)
                }
            }
        }
    }
}
impl Tensors {
    fn new(model: Arc<Model>, source: bool) -> Result<Self> {
        let mut data = model.initial.clone();
        if !source {
            for state in &mut data {
                state.fill(0.)
            }
        }
        let mut t = Self {
            model,
            data,
            handles: [null_mut(); N],
        };
        unsafe {
            let api = &*t.model.api;
            for (i, shape) in SHAPES.iter().enumerate() {
                let b = &mut t.data[i];
                check(
                    api,
                    (api.CreateTensorWithDataAsOrtValue)(
                        t.model.memory,
                        b.as_mut_ptr().cast(),
                        b.len() * 4,
                        shape.as_ptr(),
                        shape.len(),
                        ONNXTensorElementDataType::ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                        &mut t.handles[i],
                    ),
                )?;
            }
        }
        Ok(t)
    }
}
pub(crate) struct Deep {
    src: Tensors,
    dst: Tensors,
    history: [f32; DELAY],
    cursor: usize,
    pos: usize,
    runs: u64,
}
// Moving a filter transfers exclusive ownership. Tensor backing vectors are
// heap allocated and never resized; the handles outlive all Run calls.
unsafe impl Send for Deep {}
impl Deep {
    pub fn new(assets: &Assets) -> Result<Self> {
        let model = assets.model()?;
        Ok(Self {
            src: Tensors::new(model.clone(), true)?,
            dst: Tensors::new(model, false)?,
            history: [0.; DELAY],
            cursor: 0,
            pos: 0,
            runs: 0,
        })
    }
    fn infer(&mut self) -> Result<()> {
        let m = &self.src.model;
        let inputs: [_; N] = std::array::from_fn(|i| m.inputs[i].as_ptr());
        let outputs: [_; N] = std::array::from_fn(|i| m.outputs[i].as_ptr());
        unsafe {
            let api = &*m.api;
            check(
                api,
                (api.Run)(
                    m.session,
                    null(),
                    inputs.as_ptr(),
                    self.src.handles.as_ptr().cast(),
                    N,
                    outputs.as_ptr(),
                    N,
                    self.dst.handles.as_mut_ptr(),
                ),
            )?;
        }
        for i in 1..N {
            std::mem::swap(&mut self.src.handles[i], &mut self.dst.handles[i]);
        }
        self.runs += 1;
        Ok(())
    }
    pub fn runs(&self) -> u64 {
        self.runs
    }
    pub fn process(&mut self, data: &mut [f32; FRAMES], strength: f32) -> Result<()> {
        let n = (HOP - self.pos).min(FRAMES);
        self.src.data[0][self.pos..self.pos + n].copy_from_slice(&data[..n]);
        let first = if n + self.pos == HOP { n - ADVANCE } else { n };
        self.blend(&mut data[..first], self.pos + ADVANCE, strength);
        self.pos += n;
        if self.pos < HOP {
            return Ok(());
        }
        self.infer()?;
        self.src.data[0][..FRAMES - n].copy_from_slice(&data[n..]);
        self.pos = FRAMES - n;
        self.blend(&mut data[first..], 0, strength);
        Ok(())
    }
    fn blend(&mut self, block: &mut [f32], offset: usize, strength: f32) {
        let wet = &self.dst.data[0];
        for (i, v) in block.iter_mut().enumerate() {
            let dry = self.history[self.cursor];
            self.history[self.cursor] = *v;
            *v = wet[offset + i] * strength + dry * (1. - strength);
            self.cursor = (self.cursor + 1) % DELAY;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_npz_is_bounded() {
        let data = include_bytes!("../../../assets/audio/Model/initial_states.npz");
        let meta: Meta =
            serde_json::from_slice(include_bytes!("../../../assets/audio/Model/meta.json"))
                .unwrap();
        let state = parse_initial(data, &meta.input_names).unwrap();
        assert_eq!(state.len(), 13);
        assert_eq!(state.iter().map(Vec::len).sum::<usize>(), 46648);
        for end in [0, 6, 32, 256, data.len() / 2] {
            assert!(parse_initial(&data[..end], &meta.input_names).is_err())
        }
    }
}
