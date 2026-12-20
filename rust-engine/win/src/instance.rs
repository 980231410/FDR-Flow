//! The legacy Local mutex prevents two mixers writing the same physical preferences.
use crate::{pipe, wide, Handle};
use std::{io, ptr::null};
use windows_sys::Win32::{Foundation::*, System::Threading::CreateMutexW};
pub struct Instance {
    _handle: Handle,
}
impl Instance {
    pub fn claim() -> io::Result<Option<Self>> {
        let name = wide(format!(r"Local\FDMixer.{}", pipe::sid()?));
        unsafe {
            let raw = CreateMutexW(null(), 0, name.as_ptr());
            let code = GetLastError();
            let handle = Handle::new(raw)?;
            Ok((code != ERROR_ALREADY_EXISTS).then_some(Self { _handle: handle }))
        }
    }
}
