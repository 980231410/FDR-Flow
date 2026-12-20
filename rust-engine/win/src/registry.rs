use crate::{text, wide};
use std::{
    io,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{Foundation::*, System::Registry::*};
pub const CURRENT: HKEY = HKEY_CURRENT_USER;
pub const MACHINE: HKEY = HKEY_LOCAL_MACHINE;
pub struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}
fn status(s: u32) -> io::Result<()> {
    if s == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(s as _))
    }
}
impl Key {
    pub(crate) fn open(root: HKEY, path: &str, write: bool) -> io::Result<Option<Self>> {
        let mut result = null_mut();
        let rc = unsafe {
            RegOpenKeyExW(
                root,
                wide(path).as_ptr(),
                0,
                KEY_READ | if write { KEY_SET_VALUE } else { 0 },
                &mut result,
            )
        };
        if rc == ERROR_FILE_NOT_FOUND || rc == ERROR_PATH_NOT_FOUND {
            return Ok(None);
        }
        status(rc)?;
        Ok(Some(Key(result)))
    }
    pub fn child(&self, path: &str, write: bool) -> io::Result<Option<Self>> {
        Self::open(self.0, path, write)
    }
    pub fn names(&self) -> io::Result<Vec<String>> {
        let mut list = Vec::new();
        loop {
            let mut buf = [0u16; 512];
            let mut n = buf.len() as u32;
            let rc = unsafe {
                RegEnumKeyExW(
                    self.0,
                    list.len() as _,
                    buf.as_mut_ptr(),
                    &mut n,
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            if rc == ERROR_NO_MORE_ITEMS {
                break;
            }
            status(rc)?;
            list.push(text(&buf[..n as usize]))
        }
        Ok(list)
    }
    pub fn string(&self, key: &str) -> io::Result<Option<String>> {
        let name = wide(key);
        let mut data = [0u16; 512];
        let mut n = 1024;
        let read = |buf: &mut [u16], sz: &mut u32| unsafe {
            RegGetValueW(
                self.0,
                null(),
                name.as_ptr(),
                RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
                null_mut(),
                buf.as_mut_ptr().cast(),
                sz,
            )
        };
        let rc = read(&mut data, &mut n);
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if rc == ERROR_MORE_DATA && n <= 1024 * 1024 {
            let mut buf = vec![0u16; n as usize / 2 + 2];
            n = buf.len() as u32 * 2;
            status(read(&mut buf, &mut n))?;
            return Ok(Some(text(&buf)));
        }
        status(rc)?;
        Ok(Some(text(&data)))
    }
    pub fn dword(&self, key: &str) -> io::Result<Option<u32>> {
        let mut result = 0u32;
        let mut n = 4u32;
        let rc = unsafe {
            RegGetValueW(
                self.0,
                null(),
                wide(key).as_ptr(),
                RRF_RT_REG_DWORD,
                null_mut(),
                (&mut result as *mut u32).cast(),
                &mut n,
            )
        };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        status(rc)?;
        Ok(Some(result))
    }
    pub fn put(&self, key: &str, value: Option<&str>) -> io::Result<()> {
        let name = wide(key);
        if let Some(value) = value {
            if value.contains('\0') {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let data = wide(value);
            status(unsafe {
                RegSetValueExW(
                    self.0,
                    name.as_ptr(),
                    0,
                    REG_SZ,
                    data.as_ptr().cast(),
                    (data.len() * 2) as _,
                )
            })
        } else {
            let rc = unsafe { RegDeleteValueW(self.0, name.as_ptr()) };
            if rc == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                status(rc)
            }
        }
    }
}
impl Key {
    pub fn user_key(path: &str) -> io::Result<Self> {
        let mut h = null_mut();
        status(unsafe {
            RegCreateKeyExW(
                CURRENT,
                wide(path).as_ptr(),
                0,
                null(),
                0,
                KEY_READ | KEY_SET_VALUE,
                null(),
                &mut h,
                null_mut(),
            )
        })?;
        Ok(Self(h))
    }
}
