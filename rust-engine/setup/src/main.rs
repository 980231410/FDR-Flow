#![windows_subsystem = "windows"]
//! A per-user update may ask only the exact installed mixer in this session to exit.
//! Wait for preference recovery before the installer can replace the device host.
mod legacy;
use flow_win::{
    driver, instance,
    pipe::Pipe,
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
// Match the already verified process, not just the session-wide pipe name.
// Never launch another copy of the old executable or send another installation
// an exit command. The hidden tray window remains available on older builds.
fn request_background_exit(name: &str, p: &Process, pid: u32) -> bool {
    let Ok((mut pipe, owner)) = Pipe::connect(name, Duration::from_millis(600)) else {
        return false;
    };
    owner == pid
        && p.alive()
        && pipe
            .exchange(&["--exit-for-update"], 5000)
            .is_ok_and(|reply| reply.trim_ascii() == b"ok")
}
fn shutdown_status(code: Option<u32>, upgrading: bool) -> i32 {
    match code {
        Some(0) => 0,
        // The old core can report a slow shutdown (12) or pending recovery
        // (13) after it has already stopped. Setup preserves the recovery
        // journal and independently checks the UI and device host.
        Some(12 | 13) if upgrading => 0,
        Some(11) => 10011, // failed to flush settings
        Some(259) => 1460, // STILL_ACTIVE
        _ => 10005,
    }
}
fn finish_mixer(p: &Process, upgrading: bool) -> i32 {
    if !wait(p, 60) {
        return 1460;
    }
    shutdown_status(p.exit_code(), upgrading)
}
fn exit_mixer(p: &Process, pid: u32, upgrading: bool) -> i32 {
    if upgrading && p.alive() && request_background_exit(instance::NAME, p, pid) {
        return finish_mixer(p, true);
    }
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
        Some(1) => finish_mixer(p, upgrading && !req.legacy),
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
            let result = exit_mixer(&p, pid, !uninstall);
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
    fn update_can_resume_after_audio_recovery_warning_but_not_data_loss() {
        for code in [0, 12, 13] {
            assert_eq!(shutdown_status(Some(code), true), 0);
        }
        for code in [None, Some(1), Some(11), Some(259), Some(0xc0000005)] {
            assert_ne!(shutdown_status(code, true), 0);
        }
        assert_ne!(shutdown_status(Some(13), false), 0);
    }
    #[test]
    fn tray_protocol_checks_owner_and_waits_for_the_original_process() {
        let prefix = format!("FDRFlow.UpdateTest.{}", std::process::id());
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::simulated_tray", "--nocapture"])
            .env("FLOW_UPDATE_TEST_PIPE", &prefix)
            .spawn()
            .unwrap();
        let pid = child.id();
        let p = Process::open(pid).unwrap();
        assert!(!request_background_exit(&prefix, &p, std::process::id()));
        assert!(request_background_exit(&prefix, &p, pid));
        assert_eq!(finish_mixer(&p, true), 0);
        assert_eq!(child.wait().unwrap().code(), Some(13));
    }
    #[test]
    fn simulated_tray() {
        let Ok(prefix) = std::env::var("FLOW_UPDATE_TEST_PIPE") else {
            return;
        };
        assert!(prefix.starts_with("FDRFlow.UpdateTest."));
        let server = flow_win::pipe::Server::for_session(&prefix)
            .unwrap()
            .unwrap();
        let end = Instant::now() + Duration::from_secs(8);
        while Instant::now() < end {
            let mut conn = server
                .accept(|| if Instant::now() < end { 500 } else { 0 })
                .unwrap();
            let Ok(line) = conn.read_line(2000) else {
                continue;
            };
            assert_eq!(line, br#"["--exit-for-update"]"#);
            conn.send("ok").unwrap();
            thread::sleep(Duration::from_millis(100));
            std::process::exit(13);
        }
        panic!("no update request");
    }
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
