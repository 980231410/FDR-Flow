// Only for the opt-in two-bus acceptance run. The extra endpoint never
// receives a mapping into the existing host's 13-slot shared memory.
#![allow(dead_code)]
use flow_device_host::{audio, now};
use std::{fs, path::PathBuf, sync::atomic::AtomicU8, time::Duration};
#[path = "../src/imports.rs"]
mod imports;
#[path = "../src/usb.rs"]
mod usb;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
fn home() -> PathBuf {
    std::env::current_dir().unwrap()
}
fn log(stage: &str, result: &str, _: &str, msg: impl AsRef<str>, _: Option<u64>) {
    eprintln!("{stage} {result} {}", msg.as_ref());
}
fn persist(path: &std::path::Path, value: &impl serde::Serialize, empty: bool) -> Result<()> {
    if empty {
        if path.exists() {
            fs::remove_file(path)?;
        }
    } else {
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec(value)?)?;
        fs::rename(tmp, path)?;
    }
    Ok(())
}
fn main() -> Result<()> {
    if std::env::args().nth(1).as_deref() != Some("--prototype-input")
        || !home().join("armed").is_file()
    {
        return Err("explicit prototype run required".into());
    }
    let audio = audio::Audio::new(false)?;
    let imports = imports::Imports::new(14);
    if home().join("imports-14.json").exists() {
        return Err("prototype needs an empty work directory".into());
    }
    if audio
        .scan(true)?
        .iter()
        .any(|d| d.model.starts_with("FD Mixer 14 "))
    {
        return Err("Input already attached".into());
    }
    let stage = AtomicU8::new(0);
    let launch = usb::Launch::default();
    let result = (|| -> Result<()> {
        let unit = usb::Unit::attach(13, "FDR Flow Input", true, &imports, &launch, &stage)?;
        if audio.enabled(&unit.id)? != Some(true) {
            audio.visibility(&unit.id, true)?;
        }
        let begin = now();
        while !unit.storage(true) || audio.enabled(&unit.id)? != Some(true) {
            if now() - begin > 3500 {
                return Err("input readiness timeout".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let id = unit.id.clone();
        fs::write("input.tmp", &id)?;
        fs::rename("input.tmp", "input.id")?;
        let start = now();
        while now() - start < 120_000 && !home().join("stop").exists() && !unit.dead() {
            std::thread::sleep(Duration::from_millis(80));
        }
        if audio.enabled(&id).ok() == Some(Some(true)) {
            audio.visibility(&id, false)?;
        }
        drop(unit);
        Ok(())
    })();
    imports.retire(true, true)?;
    result
}
