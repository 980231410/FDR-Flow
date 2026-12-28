use crate::{text, wide, Handle};
use anyhow::{ensure, Result};
use flow_control::{
    catalog::{basename, same},
    policy::Client,
};
use std::{
    io,
    mem::{size_of, zeroed},
    path::Path,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::*,
    Storage::{FileSystem::*, Packaging::Appx::GetApplicationUserModelId},
    System::{Diagnostics::ToolHelp::*, RemoteDesktop::ProcessIdToSessionId, Threading::*},
};

pub struct Process(Handle);
impl Process {
    pub fn open(pid: u32) -> io::Result<Self> {
        unsafe { Handle::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)).map(Self) }
    }
    pub fn path(&self) -> io::Result<String> {
        let mut buf = vec![0u16; 512];
        loop {
            let mut n = buf.len() as u32;
            if unsafe { QueryFullProcessImageNameW(self.0 .0, 0, buf.as_mut_ptr(), &mut n) } != 0 {
                return Ok(text(&buf[..n as usize]));
            }
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) || buf.len() >= 32768
            {
                return Err(error);
            }
            buf.resize(32768, 0)
        }
    }
    pub fn app_id(&self) -> Option<String> {
        let mut chars = [0u16; 512];
        let mut n = chars.len() as u32;
        if unsafe { GetApplicationUserModelId(self.0 .0, &mut n, chars.as_mut_ptr()) } == 0 && n > 1
        {
            Some(text(&chars))
        } else {
            None
        }
    }
    pub fn started(&self) -> u64 {
        unsafe {
            let (mut start, mut end, mut kernel, mut user) =
                (zeroed(), zeroed(), zeroed(), zeroed());
            if GetProcessTimes(self.0 .0, &mut start, &mut end, &mut kernel, &mut user) == 0 {
                return 0;
            }
            (start.dwHighDateTime as u64) << 32 | start.dwLowDateTime as u64
        }
    }
    pub fn alive(&self) -> bool {
        let mut code = 0;
        unsafe { GetExitCodeProcess(self.0 .0, &mut code) != 0 && code == 259 }
    }
}
pub fn session(pid: u32) -> Option<u32> {
    let mut id = 0;
    unsafe { (ProcessIdToSessionId(pid, &mut id) != 0).then_some(id) }
}
pub fn current_session() -> io::Result<u32> {
    session(std::process::id()).ok_or_else(io::Error::last_os_error)
}
pub fn list() -> Result<Vec<(u32, String)>> {
    Ok(tree()?
        .into_iter()
        .map(|(pid, _, exe)| (pid, exe))
        .collect())
}
pub fn tree() -> Result<Vec<(u32, u32, String)>> {
    unsafe {
        let h = Handle::new(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0))?;
        let mut entry: PROCESSENTRY32W = zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as _;
        let mut rows = Vec::new();
        let mut more = Process32FirstW(h.0, &mut entry);
        while more != 0 {
            rows.push((
                entry.th32ProcessID,
                entry.th32ParentProcessID,
                text(&entry.szExeFile),
            ));
            more = Process32NextW(h.0, &mut entry)
        }
        Ok(rows)
    }
}
pub fn verify(c: &Client, session_id: u32) -> Result<Process> {
    ensure!(
        c.pid != 0 && c.pid != std::process::id() && session(c.pid) == Some(session_id),
        "音频进程已退出或所属会话已变化"
    );
    let p = Process::open(c.pid)?;
    ensure!(
        p.alive() && (c.started == 0 || p.started() == c.started),
        "音频进程已重启"
    );
    ensure!(
        same(&p.path()?, &c.path)
            && same(
                p.app_id().as_deref().unwrap_or(""),
                c.app_id.as_deref().unwrap_or("")
            ),
        "进程身份已变化"
    );
    // A live kernel handle pins this process object throughout the policy call.
    Ok(p)
}
pub fn nt_path(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    if bytes.len() < 4 || !bytes[0].is_ascii_alphabetic() || &bytes[1..3] != b":\\" {
        return None;
    }
    let mut buf = vec![0u16; 32768];
    let n = unsafe { QueryDosDeviceW(wide(&path[..2]).as_ptr(), buf.as_mut_ptr(), buf.len() as _) };
    if n == 0 {
        return None;
    }
    Some(format!("{}{}", text(&buf), &path[2..]))
}
pub fn session_path(id: &str, exe: &str) -> Option<String> {
    let candidate = id.split_once('|')?.1;
    let end = candidate
        .match_indices(['%', '|'])
        .map(|(end, _)| end)
        .chain([candidate.len()])
        .find(|&i| same(basename(&candidate[..i]), exe))?;
    let path = &candidate[..end];
    if !same(basename(path), exe) {
        return None;
    }
    if path.get(..8).is_some_and(|s| same(s, r"\Device\")) {
        for drive in b'A'..=b'Z' {
            let Some(test) = nt_path(&format!("{}:\\x", drive as char)) else {
                continue;
            };
            let prefix = &test[..test.len() - 1];
            if path.get(..prefix.len()).is_some_and(|p| same(p, prefix)) {
                return Some(format!("{}:\\{}", drive as char, &path[prefix.len()..]));
            }
        }
        return None;
    }
    if Path::new(path).is_absolute() && path.as_bytes().get(1) == Some(&b':') {
        Some(path.to_owned())
    } else {
        None
    }
}
pub fn product(path: &str) -> Option<String> {
    // Query the version resource as data. Never launch the inspected program.
    let path = wide(path);
    unsafe {
        let bytes = GetFileVersionInfoSizeW(path.as_ptr(), null_mut());
        if !(1..=16 * 1024 * 1024).contains(&bytes) {
            return None;
        }
        let mut buf = vec![0u64; (bytes as usize).div_ceil(8)];
        if GetFileVersionInfoW(path.as_ptr(), 0, bytes, buf.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let mut ptr = null_mut();
        let mut n = 0;
        let mut langs = Vec::new();
        if VerQueryValueW(
            buf.as_ptr().cast(),
            wide(r"\VarFileInfo\Translation").as_ptr(),
            &mut ptr,
            &mut n,
        ) != 0
            && !ptr.is_null()
            && n >= 4
        {
            let w = ptr.cast::<u16>();
            langs.push((w.read_unaligned(), w.add(1).read_unaligned()));
        }
        langs.extend([(0x0409, 1200), (0x0804, 1200)]);
        for (lang, page) in langs {
            let query = wide(format!(r"\StringFileInfo\{lang:04x}{page:04x}\ProductName"));
            if VerQueryValueW(buf.as_ptr().cast(), query.as_ptr(), &mut ptr, &mut n) != 0
                && !ptr.is_null()
                && n > 1
                && n <= 256
            {
                let data = std::slice::from_raw_parts(ptr.cast::<u16>(), n as usize);
                return Some(text(data).trim().to_owned());
            }
        }
        None
    }
}
#[test]
fn resolves_nt_and_dos_sessions() {
    let path = r"C:\Windows\System32\notepad.exe";
    let h = nt_path(path).unwrap();
    for value in [path, &h] {
        assert!(same(
            &session_path(&format!("{{port}}|{value}%b123"), "notepad.exe").unwrap(),
            path
        ))
    }
    assert_eq!(
        session_path(
            r"dummy|D:\Games\鸣潮\Client-Win64-Shipping.exe%a",
            "Client-Win64-Shipping.exe"
        ),
        Some(r"D:\Games\鸣潮\Client-Win64-Shipping.exe".into())
    );
    assert!(session_path(r"dummy|C:\Games\client.exe.old%b", "client.exe").is_none());
    assert!(session_path(r"dummy|client.exe%a", "client.exe").is_none());
    let p = Process::open(std::process::id()).unwrap();
    assert!(
        p.alive()
            && p.started() > 0
            && same(
                basename(&p.path().unwrap()),
                std::env::current_exe()
                    .unwrap()
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
            )
    );
}
impl Process {
    pub fn exit_code(&self) -> Option<u32> {
        let mut code = 0;
        unsafe { (GetExitCodeProcess(self.0 .0, &mut code) != 0).then_some(code) }
    }
}

/// Committed private memory and resident bytes for this process only.
pub fn memory_bytes() -> Option<(usize, usize)> {
    use windows_sys::Win32::System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::GetCurrentProcess,
    };
    let mut c = PROCESS_MEMORY_COUNTERS_EX::default();
    c.cb = std::mem::size_of_val(&c) as u32;
    let ok = unsafe {
        K32GetProcessMemoryInfo(GetCurrentProcess(), std::ptr::from_mut(&mut c).cast(), c.cb)
    };
    (ok != 0).then_some((c.PrivateUsage, c.WorkingSetSize))
}
