//! A manifest of exact legacy file hashes, never a wildcard or recursive removal.
use super::{installation, plain_file};
use std::{
    fs,
    os::windows::fs::MetadataExt,
    path::{Component, Path},
};
use windows_sys::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
const FILES: &str = include_str!("../../xtask/legacy-1.1.1.sha256");
fn permitted(rel: &str) -> bool {
    let mut parts = Path::new(rel).components();
    matches!(parts.next(),Some(Component::Normal(p)) if p=="Runtime")
        && matches!(parts.next(),Some(Component::Normal(p)) if !p.to_string_lossy().contains(':')&&!matches!(p.to_string_lossy().to_ascii_lowercase().as_str(),"fd-setupupdate.exe"|"onnxruntime.dll"|"onnxruntime_providers_shared.dll"))
        && parts.next().is_none()
}
fn digest(bytes: &[u8]) -> Option<String> {
    let mut out = [0u8; 32];
    let rc = unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            std::ptr::null(),
            0,
            bytes.as_ptr(),
            bytes.len().try_into().ok()?,
            out.as_mut_ptr(),
            32,
        )
    };
    (rc >= 0).then(|| out.iter().map(|b| format!("{b:02x}")).collect())
}
fn plain_dir(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.is_dir() && (m.file_attributes() & 0x400) == 0)
}
fn matches_file(root: &Path, line: &str) -> Option<std::path::PathBuf> {
    let (hash, rel) = line.split_once("  ")?;
    if !permitted(rel) || !plain_dir(root) || !plain_dir(&root.join("Runtime")) {
        return None;
    }
    let f = root.join(rel);
    if !plain_file(&f) || f.metadata().ok()?.len() > 64 * 1024 * 1024 {
        return None;
    }
    let bytes = fs::read(&f).ok()?;
    if digest(&bytes)? != hash {
        return None;
    }
    Some(f)
}
pub fn cleanup(root: &Path) -> i32 {
    if !root.is_absolute()
        || !installation(root)
        || !plain_dir(root)
        || !plain_dir(&root.join("Runtime"))
    {
        return 10001;
    }
    let runtime = root.join("Runtime");
    let Ok(me) = std::env::current_exe() else {
        return 10002;
    };
    if !flow_win::process_path_same(&me, &runtime.join("FD-SetupUpdate.exe")) {
        return 10001;
    }
    for n in [
        "FDR Flow.exe",
        "UI/FlowUI.exe",
        "Devices/FDDeviceHost.exe",
        "Runtime/onnxruntime.dll",
        "Runtime/onnxruntime_providers_shared.dll",
    ] {
        if !plain_file(&root.join(n)) {
            return 10001;
        }
    }
    let mut status = 0;
    for line in FILES.lines() {
        if let Some(file) = matches_file(root, line) {
            if fs::remove_file(file).is_err() {
                status = 10006
            }
        }
    }
    status
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restrict_cleanup_to_known_direct_children() {
        for name in [
            r"Runtime\..\a",
            r"Runtime\dir\a",
            r"Runtime\FD-SetupUpdate.exe",
            r"Runtime\onnxruntime.dll",
            r"Runtime\onnxruntime_providers_shared.dll",
            r"D:\Runtime\file",
            r"Runtime\a:b",
        ] {
            assert!(!permitted(name))
        }
        assert_eq!(FILES.lines().count(), 225);
        for l in FILES.lines() {
            let (digest, p) = l.split_once("  ").unwrap();
            assert!(permitted(p) && digest.len() == 64)
        }
    }
    #[test]
    fn preserves_modified_or_foreign_file() {
        let root = std::env::temp_dir().join(format!("flow-legacy-check-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("Runtime")).unwrap();
        let file = root.join("Runtime/coreclr.dll");
        fs::write(&file, "sample").unwrap();
        let line = format!("{}  Runtime\\coreclr.dll", digest(b"sample").unwrap());
        assert_eq!(matches_file(&root, &line).unwrap(), file);
        fs::write(&file, "altered").unwrap();
        assert!(matches_file(&root, &line).is_none());
        assert!(FILES.lines().all(|l| matches_file(&root, l).is_none()));
        fs::remove_file(file).unwrap();
        fs::remove_dir(root.join("Runtime")).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
