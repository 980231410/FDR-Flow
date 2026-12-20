use crate::Epoch;
use anyhow::{ensure, Context, Result};
use flow_win::audio::Audio;
use std::{
    io::{self, Write},
    path::Path,
    ptr::null_mut,
    thread,
    time::Duration,
};
use windows::Win32::{
    Media::Audio::*,
    System::Com::{CoTaskMemFree, CLSCTX_ALL},
};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

struct Signal {
    wave: [[f64; 48]; 6],
    phase: usize,
    code: u16,
}
impl Signal {
    fn new() -> Self {
        let wave = std::array::from_fn(|axis| {
            std::array::from_fn(|j| {
                let a = std::f64::consts::PI * (1 + axis / 2) as f64 * j as f64 / 24.;
                if axis % 2 == 0 {
                    a.cos()
                } else {
                    a.sin()
                }
            })
        });
        Self {
            wave,
            phase: 0,
            code: 1,
        }
    }
    fn put(&mut self, stereo: &mut [f32], lane: usize) {
        for lr in stereo.as_chunks_mut::<2>().0 {
            let mut x = 0.;
            for k in 0..3 {
                if k == lane || lane == 3 {
                    x += self.wave[2 * k + 1][self.phase]
                }
            }
            lr.fill((x * if self.code & 1 == 0 { 0.00048 } else { 0.00096 }) as f32);
            self.phase += 1;
            if self.phase == 48 {
                self.phase = 0;
                self.code = (self.code >> 1) ^ if self.code & 1 == 0 { 0 } else { 0xb400 };
            }
        }
    }
    fn decode(&self, x: &[f32; 96]) -> u16 {
        let mut result = 0;
        for side in 0..2 {
            for k in 0..3 {
                let (mut a, mut b) = (0., 0.);
                for j in 0..48 {
                    let v = x[2 * j + side] as f64;
                    a += v * self.wave[k * 2][j];
                    b += v * self.wave[k * 2 + 1][j]
                }
                let mag = (a * a + b * b) / 576.;
                let symbol = if mag < 4e-8 {
                    0
                } else if mag < 5.184e-7 {
                    1
                } else {
                    2
                };
                result |= symbol << (2 * (k + side * 3));
            }
        }
        result
    }
}
pub fn selftest() -> Result<()> {
    let mut src = Signal::new();
    let mut data = [0.; 96];
    for _ in 0..65535 {
        let expected = if src.code & 1 == 0 { 0x555 } else { 0xaaa };
        src.put(&mut data, 3);
        for pair in data.as_chunks_mut::<2>().0 {
            pair[1] = -pair[1]
        }
        ensure!(src.decode(&data) == expected, "marker decode");
        for pair in data.as_chunks_mut::<2>().0 {
            pair[1] = 0.
        }
        ensure!(src.decode(&data) == expected & 63, "channel isolation");
    }
    ensure!(src.code == 1 && src.decode(&[0.; 96]) == 0, "sequence wrap");
    println!("{{\"selftest\":true}}");
    Ok(())
}
struct Started(IAudioClient);
impl Drop for Started {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.Stop();
        }
    }
}
fn counter() -> i64 {
    let mut k = 0;
    unsafe {
        QueryPerformanceCounter(&mut k);
    }
    k
}
pub fn run(send: bool, id: &str, lane: usize, seconds: u64, core: Option<u32>) -> Result<()> {
    let epoch = Epoch::new();
    let mut sig = Signal::new();
    let a = Audio::new(false)?;
    let d = a
        .scan(false)?
        .into_iter()
        .find(|d| d.id == id)
        .context("endpoint not active")?;
    let input = d.input;
    ensure!(input == (lane >= 4) && (!send || !input), "wrong direction");
    let expected = [
        Some(1),
        Some(0),
        Some(2),
        None,
        Some(8),
        Some(9),
        Some(10),
        None,
    ][lane];
    ensure!(
        d.slot() == expected && (expected.is_some() || !d.virtual_device()),
        "unexpected endpoint identity"
    );
    let endpoint = a.device(id)?;
    let timing = lane >= 5;
    let mut out = io::BufWriter::with_capacity(65536, io::stdout().lock());
    unsafe {
        let (api, _hold): (IAudioClient, _) = match core {
            Some(pid) => {
                ensure!(!send && lane == 3, "invalid process capture");
                let (api, owner) = crate::isolated::activate(pid)?;
                (api, Some(owner))
            }
            None => (endpoint.Activate(CLSCTX_ALL, None)?, None),
        };
        let mut probe_format = WAVEFORMATEX {
            wFormatTag: 3,
            nChannels: 2,
            nSamplesPerSec: 48000,
            nAvgBytesPerSec: 384000,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let fmt = if core.is_some() {
            &mut probe_format as *mut _
        } else {
            api.GetMixFormat()?
        };
        ensure!(!fmt.is_null(), "no mix format");
        let rate = (*fmt).nSamplesPerSec;
        let channels = (*fmt).nChannels;
        let bits = (*fmt).wBitsPerSample;
        let float = (*fmt).wFormatTag == 3
            || ((*fmt).wFormatTag == 65534
                && (*fmt).cbSize >= 22
                && std::ptr::addr_of!((*fmt.cast::<WAVEFORMATEXTENSIBLE>()).SubFormat)
                    .read_unaligned()
                    == windows::core::GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71));
        let convert = send && lane == 3 && rate == 44100;
        let pcm = WAVEFORMATEX {
            wFormatTag: 3,
            nChannels: 2,
            nSamplesPerSec: 48000,
            nAvgBytesPerSec: 384000,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let cfg = if convert {
            &pcm as *const WAVEFORMATEX
        } else {
            fmt
        };
        let flags = if convert {
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY
        } else if !input && !send {
            AUDCLNT_STREAMFLAGS_LOOPBACK
        } else {
            0
        };
        let result = api.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags,
            if input { 1_000_000 } else { 15_000_000 },
            0,
            cfg,
            None,
        );
        if core.is_none() {
            CoTaskMemFree(Some(fmt.cast()));
        }
        result?;
        ensure!(
            timing
                || convert
                || float
                    && channels == 2
                    && bits == 32
                    && (rate == 48000 || lane == 3 && rate == 44100),
            "expected stereo float at 48/44.1 kHz"
        );
        let cap = if core.is_some() {
            api.GetBufferSize().unwrap_or(0)
        } else {
            api.GetBufferSize()?
        };
        let writer: Option<IAudioRenderClient> = if send { Some(api.GetService()?) } else { None };
        let reader: Option<IAudioCaptureClient> = if send { None } else { Some(api.GetService()?) };
        let write = |wr: &IAudioRenderClient, s: &mut Signal, n: u32| -> Result<()> {
            if n == 0 {
                return Ok(());
            }
            let data = wr.GetBuffer(n)?;
            if data.is_null() {
                wr.ReleaseBuffer(n, 2)?;
                anyhow::bail!("null render buffer")
            }
            s.put(
                std::slice::from_raw_parts_mut(data.cast::<f32>(), n as usize * 2),
                lane,
            );
            wr.ReleaseBuffer(n, 0)?;
            Ok(())
        };
        if let Some(wr) = &writer {
            write(wr, &mut sig, cap)?
        }
        let mut sample = [0f32; 96];
        let mut used = 0;
        let mut phase = 0;
        let mut prev = [0f32; 2];
        let mut tags = Vec::with_capacity(2048);
        let mut freq = 0;
        QueryPerformanceFrequency(&mut freq);
        if input {
            eprintln!("rate={rate} event=False frequency={freq}")
        }
        api.Start()?;
        let _running = Started(api.clone());
        let start = epoch.now();
        let mut flush = start;
        writeln!(out, "ready,{start},{cap},{lane},{id}")?;
        out.flush()?;
        while epoch.now() - start < seconds * 1000 && !Path::new("STOP.txt").exists() {
            if let Some(wr) = &writer {
                let pad = api.GetCurrentPadding()?;
                let n = cap.saturating_sub(pad);
                write(wr, &mut sig, n)?;
                writeln!(out, "{},{pad},{n}", epoch.now())?;
            }
            if let Some(rd) = &reader {
                for _ in 0..200 {
                    if rd.GetNextPacketSize()? == 0 {
                        break;
                    }
                    let (mut ptr, mut n, mut flags, mut pos, mut qpc) =
                        (null_mut(), 0u32, 0u32, 0u64, 0u64);
                    rd.GetBuffer(&mut ptr, &mut n, &mut flags, Some(&mut pos), Some(&mut qpc))?;
                    if n == 0 {
                        break;
                    }
                    let stamp = counter();
                    let silent = ptr.is_null() || flags & 2 != 0;
                    if timing {
                        let mut nonzero = -1i32;
                        if lane < 7 && float && channels == 2 && bits == 32 {
                            nonzero = if silent {
                                0
                            } else {
                                std::slice::from_raw_parts(ptr.cast::<f32>(), n as usize * 2)
                                    .iter()
                                    .filter(|x| x.abs() > 0.00004)
                                    .count() as _
                            };
                        }
                        rd.ReleaseBuffer(n)?;
                        writeln!(
                            out,
                            "{},{pos},{n},{flags},{qpc},,{stamp},{nonzero}",
                            epoch.now()
                        )?;
                        continue;
                    }
                    if flags & 1 != 0 {
                        used = 0;
                        phase = 0;
                        prev = [0.; 2];
                    }
                    tags.clear();
                    for j in 0..n as usize {
                        let current = if silent {
                            [0.; 2]
                        } else {
                            [
                                ptr.cast::<f32>().add(2 * j).read(),
                                ptr.cast::<f32>().add(2 * j + 1).read(),
                            ]
                        };
                        phase += 48000;
                        while phase >= rate {
                            phase -= rate;
                            let t = phase as f32 / 48000.;
                            for k in 0..2 {
                                sample[used] = current[k] + (prev[k] - current[k]) * t;
                                used += 1
                            }
                            if used == 96 {
                                tags.push(sig.decode(&sample));
                                used = 0
                            }
                        }
                        prev = current;
                    }
                    rd.ReleaseBuffer(n)?;
                    write!(out, "{},{pos},{n},{flags},{qpc},", epoch.now())?;
                    for v in &tags {
                        for b in v.to_le_bytes() {
                            write!(out, "{b:02X}")?
                        }
                    }
                    writeln!(out, ",{stamp}")?;
                }
            }
            if epoch.now() - flush >= 500 {
                out.flush()?;
                flush = epoch.now()
            }
            thread::sleep(Duration::from_millis(if input { 4 } else { 20 }));
        }
    }
    out.flush()?;
    Ok(())
}
#[test]
fn lane_tags() {
    for i in 0..3 {
        let mut gen = Signal::new();
        let mut block = [0.; 96];
        gen.put(&mut block, i);
        assert_eq!(gen.decode(&block), 0x82 << (i * 2));
        gen.put(&mut block, i);
        assert_eq!(gen.decode(&block), 0x41 << (i * 2))
    }
}
