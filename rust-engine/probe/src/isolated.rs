//! Optional measurement of just the candidate's process tree when other programs
//! are playing on the physical device. This is test instrumentation, not an input.
use anyhow::{ensure, Context, Result};
use flow_win::process::{self, Process};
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
pub fn activate(pid: u32) -> Result<(IAudioClient, Process)> {
    let owner = Process::open(pid)?;
    let path = owner.path()?;
    let name = std::path::Path::new(&path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    ensure!(
        name.eq_ignore_ascii_case("FDR Flow.exe")
            && process::session(pid) == Some(process::current_session()?)
            && owner.alive(),
        "Only a live FDR Flow candidate in this session can be measured"
    );
    activate_verified(pid, owner)
}
// The caller must validate process ownership before it requests capture.
pub(crate) fn activate_verified(pid: u32, owner: Process) -> Result<(IAudioClient, Process)> {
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
