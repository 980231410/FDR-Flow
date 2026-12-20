//! One owner per interactive logon, compatible with FD.Device.v1.
use std::{
    io,
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
    System::{Pipes::*, RemoteDesktop::ProcessIdToSessionId, Threading::*, IO::*},
};
type Result<T> = io::Result<T>;
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}
fn checked(ok: i32) -> Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
struct Handle(HANDLE);
impl Handle {
    fn new(h: HANDLE) -> Result<Self> {
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(h))
        }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

pub fn sid() -> Result<String> {
    unsafe { process_sid(GetCurrentProcess()) }
}
unsafe fn process_sid(process: HANDLE) -> Result<String> {
    unsafe {
        let mut token = null_mut();
        checked(OpenProcessToken(process, TOKEN_QUERY, &mut token))?;
        let token = Handle(token);
        let mut data = [0usize; 64];
        checked(GetTokenInformation(
            token.0,
            TokenUser,
            data.as_mut_ptr().cast(),
            size_of::<[usize; 64]>() as u32,
            &mut 0,
        ))?;
        let user = &*data.as_ptr().cast::<TOKEN_USER>();
        let mut s = null_mut();
        checked(ConvertSidToStringSidW(user.User.Sid, &mut s))?;
        let id = windows::core::PCWSTR(s)
            .to_string()
            .map_err(io::Error::other);
        LocalFree(s.cast());
        id
    }
}
pub struct Server {
    _gate: Handle,
    name: Vec<u16>,
    sd: PSECURITY_DESCRIPTOR,
    pub session: u32,
}
impl Drop for Server {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.sd);
        }
    }
}
impl Server {
    pub fn new() -> Result<Option<Self>> {
        Self::for_session("FD.Device.v1")
    }
    pub fn for_session(prefix: &str) -> Result<Option<Self>> {
        let id = sid()?;
        let mut session = 0;
        unsafe {
            checked(ProcessIdToSessionId(GetCurrentProcessId(), &mut session))?;
            let name = format!("{prefix}.{session}.{id}");
            let gate = Handle::new(CreateMutexW(
                null(),
                0,
                wide(&format!(r"Local\{name}")).as_ptr(),
            ))?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                return Ok(None);
            }
            let mut sd = null_mut();
            checked(ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(&format!("D:P(A;;GA;;;{id})")).as_ptr(),
                1,
                &mut sd,
                null_mut(),
            ))?;
            Ok(Some(Self {
                _gate: gate,
                name: wide(&format!(r"\\.\pipe\{name}")),
                sd,
                session,
            }))
        }
    }
    pub fn accept(&self, mut wait: impl FnMut() -> u32) -> Result<Pipe> {
        unsafe {
            let attr = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as _,
                lpSecurityDescriptor: self.sd,
                bInheritHandle: 0,
            };
            let h = Handle::new(CreateNamedPipeW(
                self.name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_REJECT_REMOTE_CLIENTS,
                1,
                65536,
                65536,
                0,
                &attr,
            ))?;
            let mut pipe = Pipe {
                h,
                event: Handle::new(CreateEventW(null(), 1, 0, null()))?,
                input: Vec::with_capacity(4096),
            };
            pipe.operation(|h, ov| ConnectNamedPipe(h, ov), &mut wait, true)?;
            Ok(pipe)
        }
    }
}
pub struct Pipe {
    h: Handle,
    event: Handle,
    input: Vec<u8>,
}
pub fn session_id() -> Result<u32> {
    let mut session = 0;
    unsafe {
        checked(ProcessIdToSessionId(GetCurrentProcessId(), &mut session))?;
    }
    Ok(session)
}
impl Pipe {
    pub fn connect(prefix: &str, timeout: std::time::Duration) -> Result<(Self, u32)> {
        let own = sid()?;
        let session = session_id()?;
        let path = wide(&format!(r"\\.\pipe\{prefix}.{session}.{own}"));
        let started = std::time::Instant::now();
        loop {
            unsafe {
                let h = CreateFileW(
                    path.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    null_mut(),
                );
                if h != INVALID_HANDLE_VALUE {
                    let h = Handle::new(h)?;
                    let mut pid = 0;
                    checked(GetNamedPipeServerProcessId(h.0, &mut pid))?;
                    let mut other = 0;
                    checked(ProcessIdToSessionId(pid, &mut other))?;
                    let token_owner =
                        Handle::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid))?;
                    if session != other || process_sid(token_owner.0)? != own {
                        return Err(io::ErrorKind::PermissionDenied.into());
                    }
                    return Ok((
                        Self {
                            h,
                            event: Handle::new(CreateEventW(null(), 1, 0, null()))?,
                            input: Vec::with_capacity(4096),
                        },
                        pid,
                    ));
                }
                let err = GetLastError();
                if !matches!(err, ERROR_PIPE_BUSY | ERROR_FILE_NOT_FOUND) {
                    return Err(io::Error::from_raw_os_error(err as i32));
                }
                if started.elapsed() >= timeout {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
        }
    }
    pub fn exchange(
        &mut self,
        request: &impl serde::Serialize,
        timeout_ms: u32,
    ) -> Result<Vec<u8>> {
        let msg = serde_json::to_string(request)?;
        self.send(&msg)?;
        self.read_line(timeout_ms)
    }
    // Wait callbacks allow late endpoint operations to finish after an early exit.
    // A final INFINITE leaves the host completely asleep in steady standby.
    unsafe fn operation(
        &mut self,
        start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32,
        mut wait: impl FnMut() -> u32,
        accept: bool,
    ) -> Result<usize> {
        let mut ov: OVERLAPPED = zeroed();
        ov.hEvent = self.event.0;
        checked(ResetEvent(ov.hEvent))?;
        let h = self.h.0;
        if start(h, &mut ov) == 0 {
            match GetLastError() {
                ERROR_PIPE_CONNECTED if accept => return Ok(0),
                ERROR_IO_PENDING => loop {
                    let timeout = wait();
                    if timeout != 0 {
                        match WaitForSingleObject(ov.hEvent, timeout) {
                            WAIT_OBJECT_0 => break,
                            WAIT_TIMEOUT if accept => continue,
                            _ => {}
                        }
                    }
                    CancelIoEx(h, &ov);
                    GetOverlappedResult(h, &ov, &mut 0, 1);
                    return Err(io::ErrorKind::TimedOut.into());
                },
                _ => return Err(io::Error::last_os_error()),
            }
        }
        let mut done = 0;
        checked(GetOverlappedResult(h, &ov, &mut done, 1))?;
        Ok(done as usize)
    }
    pub fn read<T: serde::de::DeserializeOwned>(&mut self) -> Result<T> {
        let line = self.read_line(15000)?;
        Ok(serde_json::from_slice(&line)?)
    }
    pub fn read_line(&mut self, timeout_ms: u32) -> Result<Vec<u8>> {
        let start = std::time::Instant::now();
        loop {
            if let Some(n) = self.input.iter().position(|&v| v == b'\n') {
                let line = &self.input[..n];
                let parsed = line
                    .strip_prefix(&[0xef, 0xbb, 0xbf])
                    .unwrap_or(line)
                    .to_vec();
                self.input.drain(..=n);
                return Ok(parsed);
            }
            if self.input.len() >= 512 * 1024 || start.elapsed().as_millis() >= timeout_ms as u128 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut buf = [0u8; 8192];
            let n = unsafe {
                self.operation(
                    |h, ov| ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, null_mut(), ov),
                    || timeout_ms.saturating_sub(start.elapsed().as_millis() as u32),
                    false,
                )?
            };
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            self.input.extend_from_slice(&buf[..n]);
        }
    }
    pub fn send(&mut self, data: &str) -> Result<()> {
        let line = format!("{data}\n");
        let n = unsafe {
            self.operation(
                |h, ov| WriteFile(h, line.as_ptr(), line.len() as u32, null_mut(), ov),
                || 4000,
                false,
            )?
        };
        if n != line.len() {
            return Err(io::ErrorKind::WriteZero.into());
        }
        Ok(())
    }
}
