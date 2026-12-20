#![windows_subsystem = "windows"]
//! A per-user update may ask only the exact installed mixer in this session to exit.
//! Wait for preference recovery before the installer can replace the device host.
mod legacy;
use flow_win::{
    driver,
    process::{self, Process},
    process_path_same,
    shell::{TITLE, UPDATE, WINDOW_CLASS},
};
use std::{
    io::Read,
    os::windows::fs::MetadataExt,
    path::Path,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{Foundation::*, UI::WindowsAndMessaging::*};
fn plain_file(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.is_file() && (m.file_attributes() & 0x400) == 0)
}
fn inno_header(bytes: &[u8]) -> bool {
    bytes.len() >= 192
        && bytes.starts_with(b"Inno Setup Uninstall Log")
        && std::str::from_utf8(&bytes[64..192])
            .is_ok_and(|v| v.trim_end_matches(['\0', ' ']) == "FDRFlow.Windows.x64")
}
fn installation(root: &Path) -> bool {
    let Ok(files) = std::fs::read_dir(root) else {
        return false;
    };
    for f in files.flatten() {
        let path = f.path();
        let name = f.file_name().to_string_lossy().to_ascii_lowercase();
        if name.len() != 12
            || !name.starts_with("unins")
            || !name.ends_with(".dat")
            || !name.as_bytes()[5..8].iter().all(u8::is_ascii_digit)
        {
            continue;
        }
        let exe = path.with_extension("exe");
        if !plain_file(&path) || !plain_file(&exe) {
            continue;
        }
        let mut buf = [0u8; 192];
        if std::fs::File::open(&path)
            .and_then(|mut file| file.read_exact(&mut buf))
            .is_ok()
            && inno_header(&buf)
            && process::product(&exe.to_string_lossy()).as_deref() == Some("FDR Flow")
        {
            return true;
        }
    }
    false
}
fn supported_class(class: &str) -> bool {
    class == WINDOW_CLASS || class.starts_with("WindowsForms10.Window.")
}
struct Search {
    pid: u32,
    window: HWND,
    legacy: bool,
}
unsafe extern "system" fn locate(h: HWND, param: LPARAM) -> i32 {
    let req = &mut *(param as *mut Search);
    let mut pid = 0;
    if GetWindowThreadProcessId(h, &mut pid) == 0 || pid != req.pid {
        return 1;
    }
    let mut data = [0u16; 256];
    let n = GetWindowTextW(h, data.as_mut_ptr(), 256);
    if n <= 0 || String::from_utf16_lossy(&data[..n as usize]) != TITLE {
        return 1;
    }
    let n = GetClassNameW(h, data.as_mut_ptr(), 256);
    if n <= 0 {
        return 1;
    }
    let class = String::from_utf16_lossy(&data[..n as usize]);
    if !supported_class(&class) {
        return 1;
    }
    req.window = h;
    req.legacy = class != WINDOW_CLASS;
    0
}
fn wait(p: &Process, timeout: u64) -> bool {
    let until = Instant::now() + Duration::from_secs(timeout);
    while p.alive() {
        if Instant::now() >= until {
            return false;
        }
        thread::sleep(Duration::from_millis(35))
    }
    true
}
fn exit_mixer(p: &Process, pid: u32) -> i32 {
    let mut req = Search {
        pid,
        window: std::ptr::null_mut(),
        legacy: false,
    };
    for _ in 0..50 {
        if !p.alive() {
            return 0;
        }
        unsafe {
            EnumWindows(Some(locate), (&mut req as *mut Search) as _);
        }
        if !req.window.is_null() {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    if !p.alive() {
        return 0;
    }
    let h = req.window;
    let matches = || {
        let mut current = 0;
        unsafe { !h.is_null() && GetWindowThreadProcessId(h, &mut current) != 0 && current == pid }
    };
    if !matches() {
        return 10003;
    }
    let message = unsafe {
        RegisterWindowMessageW(
            UPDATE
                .encode_utf16()
                .chain([0])
                .collect::<Vec<_>>()
                .as_ptr(),
        )
    };
    let send = |m, w, l, ms| {
        let mut reply = 0;
        if !matches()
            || unsafe {
                SendMessageTimeoutW(h, m, w, l, SMTO_BLOCK | SMTO_ABORTIFHUNG, ms, &mut reply)
            } == 0
        {
            None
        } else {
            Some(reply)
        }
    };
    if message == 0 {
        return 10004;
    }
    match send(message, 0, 0, 5000) {
        Some(1) => {
            if !wait(p, 30) {
                return 1460;
            }
            if p.exit_code() != Some(0) {
                return 10005;
            }
            0
        }
        Some(_) if req.legacy => {
            if !p.alive() {
                return 0;
            }
            if send(WM_QUERYENDSESSION, 0, 1, 30000).is_none_or(|v| v == 0) {
                return 10004;
            }
            if p.alive() {
                let _ = send(WM_ENDSESSION, 1, 1, 10000);
            }
            if wait(p, 15) {
                0
            } else {
                1460
            }
        }
        _ => {
            if p.alive() {
                10004
            } else {
                0
            }
        }
    }
}
fn prepare(root: &Path, uninstall: bool) -> i32 {
    let exe = root.join("FDR Flow.exe");
    if !root.is_absolute() || !plain_file(&exe) || !uninstall && !installation(root) {
        return 10001;
    }
    let Ok(session) = process::current_session() else {
        return 10002;
    };
    for (name, file) in [
        ("FDR Flow.exe", exe),
        ("FlowUI.exe", root.join("UI/FlowUI.exe")),
    ] {
        let Ok(list) = process::list() else {
            return 10002;
        };
        for (pid, n) in list {
            if !n.eq_ignore_ascii_case(name) || process::session(pid) != Some(session) {
                continue;
            }
            let Ok(p) = Process::open(pid) else { continue };
            let Ok(path) = p.path() else {
                if p.alive() {
                    return 10002;
                }
                continue;
            };
            if !process_path_same(Path::new(&path), &file) {
                continue;
            }
            if name == "FlowUI.exe" {
                if !wait(&p, 5) {
                    return 1460;
                }
                continue;
            }
            let result = exit_mixer(&p, pid);
            if result != 0 {
                return result;
            }
        }
    }
    0
}
fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [p] if p == "--probe-usbip" => driver::inspect(12000) as i32,
        [p] => prepare(Path::new(p), false),
        [p, mode] if mode == "--clean-legacy" => legacy::cleanup(Path::new(p)),
        [p, mode] if mode == "--uninstall" => prepare(Path::new(p), true),
        _ => 10001,
    };
    std::process::exit(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_app_id_before_update() {
        let mut data = [0u8; 192];
        let prefix = b"Inno Setup Uninstall Log";
        data[..prefix.len()].copy_from_slice(prefix);
        let id = b"FDRFlow.Windows.x64";
        data[64..64 + id.len()].copy_from_slice(id);
        assert!(inno_header(&data));
        data[66] = b'x';
        assert!(!inno_header(&data));
        assert!(!inno_header(&data[..12]));
        assert!(supported_class(WINDOW_CLASS));
        assert!(supported_class("WindowsForms10.Window.8.app"));
        assert!(!supported_class("WindowsForms10.WindowFake"));
    }
    #[test]
    #[ignore = "read-only installed version check"]
    fn reads_original_installer() {
        let dir = std::env::var_os("FLOW_TEST_PACKAGE").unwrap();
        assert!(installation(Path::new(&dir)));
    }
}
