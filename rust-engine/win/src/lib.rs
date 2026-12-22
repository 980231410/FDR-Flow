//! Native OS handles stay on their owning threads. Only plain snapshots cross into the UI.
pub use flow_device_host::{audio, now, pipe};
pub mod process;
pub mod registry;
use std::{ffi::OsStr, io, os::windows::ffi::OsStrExt};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
pub(crate) fn wide(v: impl AsRef<OsStr>) -> Vec<u16> {
    v.as_ref().encode_wide().chain([0]).collect()
}
pub(crate) fn text(v: &[u16]) -> String {
    String::from_utf16_lossy(&v[..v.iter().position(|&x| x == 0).unwrap_or(v.len())])
}
pub(crate) fn check(success: i32) -> io::Result<()> {
    if success != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
pub(crate) struct Handle(pub HANDLE);
impl Handle {
    pub fn new(h: HANDLE) -> io::Result<Self> {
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
pub mod driver;
pub mod hub;
pub mod inventory;
pub mod routes;
pub mod sessions;
pub mod managed {
    pub fn supported() -> bool {
        true
    }
}
pub fn process_path_same(a: &std::path::Path, b: &std::path::Path) -> bool {
    let equal = |a: &std::path::Path, b: &std::path::Path| {
        flow_control::catalog::same(
            &a.to_string_lossy().replace('/', "\\"),
            &b.to_string_lossy().replace('/', "\\"),
        )
    };
    equal(a, b)
        || a.canonicalize()
            .ok()
            .zip(b.canonicalize().ok())
            .is_some_and(|(x, y)| equal(&x, &y))
}
pub mod autostart;
pub mod instance;
pub mod removal;
pub mod shell;
pub mod stream;
