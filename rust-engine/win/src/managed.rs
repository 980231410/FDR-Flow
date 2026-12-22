use crate::process::{self, Process};
use anyhow::{ensure, Context, Result};
use std::{
    mem::{size_of, ManuallyDrop},
    sync::mpsc::{sync_channel, SyncSender},
    time::Duration,
};
use windows::{
    core::{implement, Interface, Ref, HRESULT},
    Win32::{
        Media::Audio::*,
        System::{
            Com::{StructuredStorage::*, BLOB},
            Variant::VT_BLOB,
        },
    },
};
#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Completion(SyncSender<()>);
impl IActivateAudioInterfaceCompletionHandler_Impl for Completion_Impl {
    fn ActivateCompleted(
        &self,
        _: Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let _ = self.0.try_send(());
        Ok(())
    }
}
// The caller must validate process ownership before it requests capture.
fn activate_verified(pid: u32, owner: Process) -> Result<(IAudioClient, Process)> {
    let mut request = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    // Borrowed blob. PropVariantClear must not be used for stack-owned pBlobData.
    let variant = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as _,
                        pBlobData: (&mut request as *mut AUDIOCLIENT_ACTIVATION_PARAMS).cast(),
                    },
                },
                ..Default::default()
            }),
        },
    });
    let (tx, rx) = sync_channel(1);
    let cb: IActivateAudioInterfaceCompletionHandler = Completion(tx).into();
    let op = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*variant),
            &cb,
        )?
    };
    rx.recv_timeout(Duration::from_secs(5))
        .context("Windows process capture activation timeout")?;
    let mut hr = HRESULT::default();
    let mut output = None;
    unsafe {
        op.GetActivateResult(&mut hr, &mut output)?;
    }
    hr.ok()?;
    ensure!(owner.alive(), "candidate has exited");
    let api = output
        .context("process loopback unavailable")?
        .cast::<IAudioClient>()?;
    Ok((api, owner))
}

use flow_control::policy::Client;
use flow_rt::{PcmReader, Priority};
use std::sync::{
    atomic::{AtomicBool, Ordering::*},
    Arc, OnceLock,
};
use std::thread::{self, JoinHandle};
pub fn supported() -> bool {
    static VALUE: OnceLock<bool> = OnceLock::new();
    *VALUE.get_or_init(|| {
        use crate::registry::{Key, MACHINE};
        Key::open(
            MACHINE,
            r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
            false,
        )
        .ok()
        .flatten()
        .and_then(|k| k.string("CurrentBuildNumber").ok().flatten())
        .and_then(|s| s.parse::<u32>().ok())
        .is_some_and(|b| b >= 20348)
    })
}
pub struct Capture {
    cancel: Arc<AtomicBool>,
    task: JoinHandle<Result<()>>,
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.cancel.store(true, Release);
    }
}
impl Capture {
    pub fn stopped(&self) -> bool {
        self.task.is_finished()
    }
    pub fn open(c: Client) -> Result<(Self, PcmReader)> {
        ensure!(
            c.pid != 0 && c.pid != std::process::id() && c.started != 0,
            "无效的采集进程"
        );
        let (mut writer, reader) = flow_rt::pcm_pair();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let task = thread::Builder::new()
            .name(format!("Flow session {}", c.pid))
            .spawn(move || -> Result<()> {
                let _a = crate::audio::Audio::new(false)?;
                let owner = process::verify(&c, process::current_session()?)?;
                let (api, owner) = activate_verified(c.pid, owner)?;
                let fmt = WAVEFORMATEX {
                    wFormatTag: 3,
                    nChannels: 2,
                    nSamplesPerSec: 48000,
                    nAvgBytesPerSec: 384000,
                    nBlockAlign: 8,
                    wBitsPerSample: 32,
                    cbSize: 0,
                };
                let _priority = Priority::register(|_, _| {});
                unsafe {
                    api.Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        AUDCLNT_STREAMFLAGS_LOOPBACK,
                        1_000_000,
                        0,
                        &fmt,
                        None,
                    )?;
                    let cap: IAudioCaptureClient = api.GetService()?;
                    api.Start()?;
                    let zero = [0f32; 960];
                    while !flag.load(Acquire) && owner.alive() {
                        if cap.GetNextPacketSize()? == 0 {
                            thread::sleep(Duration::from_millis(3));
                            continue;
                        }
                        let (mut ptr, mut n, mut flags) = (std::ptr::null_mut(), 0, 0);
                        cap.GetBuffer(&mut ptr, &mut n, &mut flags, None, None)?;
                        if n == 0 {
                            continue;
                        }
                        let count = n as usize * 2;
                        if ptr.is_null() || flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                            let mut left = count;
                            while left > 0 {
                                writer.write(&zero[..left.min(960)]);
                                left = left.saturating_sub(960);
                            }
                        } else {
                            let samples = std::slice::from_raw_parts(ptr.cast::<f32>(), count);
                            for part in samples.chunks(960) {
                                writer.write(part);
                            }
                        }
                        cap.ReleaseBuffer(n)?;
                    }
                    api.Stop()?;
                }
                Ok(())
            })?;
        Ok((Self { cancel, task }, reader))
    }
}
