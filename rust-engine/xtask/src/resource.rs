//! Small PE resource writer for the Rust executables. No framework or C# resource stub.
use anyhow::{ensure, Context, Result};
use std::{fs, mem::size_of, os::windows::ffi::OsStrExt, path::Path, ptr::null_mut};
use windows_sys::Win32::{Foundation::HANDLE, Security::WinTrust::*, System::LibraryLoader::*};

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}
pub fn verify_publisher(path: &Path) -> Result<()> {
    let full = wide(path);
    let mut input = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as _,
        pcwszFilePath: full.as_ptr(),
        ..Default::default()
    };
    let mut check = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as _,
        dwUIChoice: WTD_UI_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut input },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let status = unsafe {
        WinVerifyTrust(
            -1isize as _,
            &mut action,
            (&mut check as *mut WINTRUST_DATA).cast(),
        )
    };
    check.dwStateAction = WTD_STATEACTION_CLOSE;
    unsafe {
        WinVerifyTrust(
            -1isize as _,
            &mut action,
            (&mut check as *mut WINTRUST_DATA).cast(),
        );
    }
    ensure!(
        status == 0,
        "签名验证失败 0x{status:08x} · {}",
        path.display()
    );
    Ok(())
}
fn u16le(v: &mut Vec<u8>, n: u16) {
    v.extend(n.to_le_bytes())
}
fn pad(v: &mut Vec<u8>) {
    while !v.len().is_multiple_of(4) {
        v.push(0)
    }
}
fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}
fn part(name: &str, is_text: bool, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let mut v = Vec::new();
    u16le(&mut v, 0);
    u16le(&mut v, (value.len() / if is_text { 2 } else { 1 }) as u16);
    u16le(&mut v, is_text as u16);
    v.extend(utf16(name));
    pad(&mut v);
    v.extend(value);
    for c in children {
        pad(&mut v);
        v.extend(c)
    }
    let n = u16::try_from(v.len()).expect("version resource too large");
    v[..2].copy_from_slice(&n.to_le_bytes());
    v
}
fn version(filename: &str, ver: &str) -> Result<Vec<u8>> {
    let p = ver
        .split('.')
        .map(str::parse::<u16>)
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(p.len() == 3, "版本格式错误");
    let hi = (p[0] as u32) << 16 | p[1] as u32;
    let lo = (p[2] as u32) << 16;
    let fixed: Vec<u8> = [
        0xfeef04bd, 0x00010000, hi, lo, hi, lo, 0x3f, 0, 0x40004, 1, 0, 0, 0,
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect();
    let title = filename.trim_end_matches(".exe");
    let strings: Vec<_> = [
        ("CompanyName", "FDR Flow"),
        ("FileDescription", title),
        ("FileVersion", ver),
        ("InternalName", title),
        ("OriginalFilename", filename),
        ("ProductName", "FDR Flow"),
        ("ProductVersion", ver),
    ]
    .map(|(key, v)| part(key, true, &utf16(v), &[]))
    .into();
    let data = part(
        "StringFileInfo",
        true,
        &[],
        &[part("040904B0", true, &[], &strings)],
    );
    let translation = part(
        "VarFileInfo",
        true,
        &[],
        &[part("Translation", false, &[9, 4, 176, 4], &[])],
    );
    Ok(part("VS_VERSION_INFO", false, &fixed, &[data, translation]))
}
struct Update(HANDLE);
impl Drop for Update {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                EndUpdateResourceW(self.0, 1);
            }
        }
    }
}
impl Update {
    fn add(&self, kind: usize, id: usize, bytes: &[u8]) -> Result<()> {
        if unsafe {
            UpdateResourceW(
                self.0,
                kind as _,
                id as _,
                0,
                bytes.as_ptr().cast(),
                bytes.len().try_into()?,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    }
    fn finish(mut self) -> Result<()> {
        let h = std::mem::replace(&mut self.0, null_mut());
        if unsafe { EndUpdateResourceW(h, 0) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    }
}
pub fn stamp(exe: &Path, icon: &Path, ver: &str) -> Result<()> {
    let ico = fs::read(icon)?;
    ensure!(ico.len() > 6 && ico[0..4] == [0, 0, 1, 0], "图标头错误");
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    ensure!(
        count > 0 && count <= 256 && ico.len() >= 6 + count * 16,
        "图标目录无效"
    );
    let mut group = ico[..6].to_vec();
    let h = unsafe { BeginUpdateResourceW(wide(exe).as_ptr(), 0) };
    if h.is_null() {
        return Err(std::io::Error::last_os_error().into());
    }
    let update = Update(h);
    for i in 0..count {
        let entry = &ico[6 + i * 16..6 + (i + 1) * 16];
        let n = u32::from_le_bytes(entry[8..12].try_into()?) as usize;
        let start = u32::from_le_bytes(entry[12..16].try_into()?) as usize;
        update.add(3, i + 1, ico.get(start..start + n).context("图标截断")?)?;
        group.extend(&entry[..12]);
        u16le(&mut group, (i + 1) as u16)
    }
    update.add(14, 1, &group)?;
    update.add(
        16,
        1,
        &version(
            exe.file_name().unwrap().to_str().context("文件名无效")?,
            ver,
        )?,
    )?;
    update.finish()
}
#[test]
fn version_resource_layout() {
    let bytes = version("FDR Flow.exe", "1.1.1").unwrap();
    assert_eq!(
        u16::from_le_bytes([bytes[0], bytes[1]]) as usize,
        bytes.len()
    );
    assert_eq!(&bytes[40..44], &0xfeef04bdu32.to_le_bytes());
    assert!(version("any", "3.4.xx").is_err())
}
