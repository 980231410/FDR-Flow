//! Opt-in test source which follows its own Windows default. No capture or routing writes.
use anyhow::Result;
use flow_win::{
    audio::{owned, Audio},
    stream::Renderer,
};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{Media::Audio::*, System::Com::*};
fn main() -> Result<()> {
    let Some(dir) = std::env::args_os().nth(1).map(PathBuf::from) else {
        return Ok(());
    };
    if !dir.is_dir() || !dir.join("start.signal").is_file() {
        return Ok(());
    }
    let mut log = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join("player.log"))?;
    writeln!(log, "pid={}", std::process::id())?;
    let _audio = Audio::new(false)?;
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
    let mut id = String::new();
    let mut sink: Option<Renderer> = None;
    let mut volume = None;
    let begin = Instant::now();
    let mut n = 0u64;
    // Simulate an already-playing client that missed the first device change.
    // Keep its real WASAPI stream on the original endpoint until the second change.
    let mut ignore_first = dir.join("miss-first.signal").is_file();
    let mut missed = false;
    while begin.elapsed() < Duration::from_secs(55) && !dir.join("finish.signal").exists() {
        let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia)? };
        let mut endpoint = owned(unsafe { device.GetId()? });
        if ignore_first && !id.is_empty() && sink.is_some() {
            if endpoint != id {
                if !missed {
                    fs::write(dir.join("missed.signal"), endpoint.as_bytes())?;
                    missed = true;
                }
                endpoint.clone_from(&id);
            } else if missed {
                ignore_first = false;
                fs::write(dir.join("rebound.signal"), id.as_bytes())?;
            }
        }
        if id != endpoint || sink.is_none() {
            drop(sink.take());
            id = endpoint;
            let output = Renderer::open(&id, 30)?;
            output.fill(|_| false)?;
            output.client.start()?;
            let mgr: IAudioSessionManager2 = unsafe { device.Activate(CLSCTX_ALL, None)? };
            let gain = unsafe { mgr.GetSimpleAudioVolume(None, 0)? };
            let ctrl = unsafe { (gain.GetMasterVolume()?, gain.GetMute()?.as_bool()) };
            if let Some(prior) = volume {
                if ctrl != prior {
                    writeln!(log, "volume-change")?
                }
            }
            volume = Some(ctrl);
            writeln!(log, "{} {:.6} {}", id, ctrl.0, ctrl.1)?;
            log.flush()?;
            sink = Some(output);
        }
        let end = Instant::now() + Duration::from_millis(if ignore_first { 32 } else { 95 });
        let out = sink.as_ref().unwrap();
        while Instant::now() < end {
            if !out.client.wait(25)? {
                continue;
            }
            let filled = out.fill(|b| {
                for pair in b.as_chunks_mut::<2>().0 {
                    let y = (n as f64 * std::f64::consts::TAU * 440. / 48000.).sin() as f32 * 0.002;
                    pair.fill(y);
                    n += 1;
                }
                true
            });
            if filled.is_err() {
                sink = None;
                thread::sleep(Duration::from_millis(10));
                break;
            }
        }
    }
    fs::write(dir.join("done.signal"), b"done")?;
    Ok(())
}
