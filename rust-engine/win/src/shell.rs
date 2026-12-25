//! Tray shell. A hidden top-level window retains the update handshake and receives
//! TaskbarCreated. No UI framework remains loaded when the Slint process exits.
use crate::{text, wide};
use anyhow::{ensure, Result};
use std::{
    cell::Cell,
    mem::size_of,
    path::PathBuf,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::DwmSetWindowAttribute, Gdi::*},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Controls::Dialogs::*, HiDpi::*, Shell::*, WindowsAndMessaging::*},
};
pub const WINDOW_CLASS: &str = "FDRFlow.NativeEngine.v1";
pub const TITLE: &str = "FDR Flow · 音频引擎";
pub const UPDATE: &str = "FDRFlow.Windows.x64.CloseForUpdate";
const CALLBACK: u32 = WM_APP + 33;
const OPEN: u32 = 1;
const EXIT: u32 = 2;
const REDRAW: u32 = 4;
const COMPACT: u32 = 8;
const CLICK_TIMER: usize = 0x4644;
const HOTKEY_A: i32 = 0x4631;
const HOTKEY_B: i32 = 0x4632;
thread_local! {
 static ACTIVE_KEY:Cell<i32>=const{Cell::new(0)};
 static WAKE:Cell<u32>=const{Cell::new(0)};
 static UPDATE_MSG:Cell<u32>=const{Cell::new(0)};
 static TASKBAR:Cell<u32>=const{Cell::new(0)};
 static POPUP:Cell<HWND>=const{Cell::new(null_mut())};
 static DOUBLE:Cell<bool>=const{Cell::new(false)};
 static HOT:Cell<i32>=const{Cell::new(-1)};
 static ROW_HEIGHT:Cell<i32>=const{Cell::new(32)};
}
fn wake(mask: u32) {
    WAKE.set(WAKE.get() | mask)
}
pub fn alert(msg: &str, retry: bool) -> bool {
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(msg).as_ptr(),
            wide("FDR Flow").as_ptr(),
            if retry {
                MB_RETRYCANCEL | MB_ICONWARNING
            } else {
                MB_OK | MB_ICONERROR
            },
        ) == IDRETRY
    }
}
unsafe extern "system" fn window(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg != 0 && msg == UPDATE_MSG.get() {
        wake(EXIT);
        return 1;
    }
    if msg != 0 && msg == TASKBAR.get() {
        wake(REDRAW);
        return 0;
    }
    match msg {
        CALLBACK => {
            match l as u32 {
                WM_LBUTTONDOWN => DOUBLE.set(false),
                WM_LBUTTONDBLCLK => {
                    KillTimer(h, CLICK_TIMER);
                    DOUBLE.set(true);
                    wake(OPEN);
                }
                WM_LBUTTONUP => {
                    if !DOUBLE.replace(false)
                        && SetTimer(
                            h,
                            CLICK_TIMER,
                            windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime(),
                            None,
                        ) == 0
                    {
                        wake(COMPACT);
                    }
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    KillTimer(h, CLICK_TIMER);
                    DOUBLE.set(false);
                    show_menu()
                }
                _ => (),
            }
            0
        }
        WM_HOTKEY if ACTIVE_KEY.get() != 0 && w as i32 == ACTIVE_KEY.get() => {
            KillTimer(h, CLICK_TIMER);
            wake(COMPACT);
            0
        }
        WM_TIMER if w == CLICK_TIMER => {
            KillTimer(h, CLICK_TIMER);
            wake(COMPACT);
            0
        }
        WM_CLOSE => {
            wake(EXIT);
            0
        }
        WM_QUERYENDSESSION => {
            wake(EXIT);
            1
        }
        WM_ENDSESSION if w != 0 => {
            wake(EXIT);
            0
        }
        _ => DefWindowProcW(h, msg, w, l),
    }
}
fn hot_index(l: LPARAM) -> i32 {
    let y = ((l as u32 >> 16) as i16) as i32;
    if y < 0 || y >= 2 * ROW_HEIGHT.get() {
        -1
    } else {
        y / ROW_HEIGHT.get()
    }
}
unsafe fn highlight(h: HWND, index: i32) {
    if HOT.replace(index) != index {
        InvalidateRect(h, null(), 0);
    }
}
unsafe fn choose(h: HWND, index: i32) {
    ShowWindow(h, SW_HIDE);
    match index {
        0 => wake(OPEN),
        1 => wake(EXIT),
        _ => (),
    }
}
unsafe extern "system" fn menu_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_KILLFOCUS | WM_CLOSE | WM_CANCELMODE => {
            ShowWindow(h, SW_HIDE);
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEMOVE => {
            highlight(h, hot_index(l));
            0
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            choose(h, hot_index(l));
            0
        }
        WM_KEYDOWN => {
            match w {
                27 => {
                    ShowWindow(h, SW_HIDE);
                }
                13 => choose(h, HOT.get()),
                38 | 40 => highlight(h, if HOT.get() == 0 { 1 } else { 0 }),
                _ => (),
            }
            0
        }
        WM_PAINT => {
            paint(h);
            0
        }
        _ => DefWindowProcW(h, m, w, l),
    }
}
const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}
unsafe fn paint(h: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let dc = BeginPaint(h, &mut ps);
    let mut r = RECT::default();
    GetClientRect(h, &mut r);
    let height = ROW_HEIGHT.get();
    let px = |x: i32| (x * height + 16) / 32;
    let bg = CreateSolidBrush(rgb(40, 44, 53));
    FillRect(dc, &r, bg);
    DeleteObject(bg);
    let font = CreateFontW(
        -px(13),
        0,
        0,
        0,
        FW_NORMAL as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET as _,
        0,
        0,
        CLEARTYPE_QUALITY as _,
        0,
        wide("Microsoft YaHei UI").as_ptr(),
    );
    let old = SelectObject(dc, font);
    SetTextColor(dc, rgb(242, 245, 250));
    SetBkMode(dc, TRANSPARENT as i32);
    for (i, label) in ["打开 FDR Flow", "退出并恢复音频"].into_iter().enumerate() {
        let y = i as i32 * height;
        if HOT.get() == i as i32 {
            let brush = CreateSolidBrush(rgb(61, 67, 79));
            let radius = px(8);
            let (x, top, right, bottom) = (px(4), y + px(3), r.right - px(4), y + height - px(3));
            let interior = RECT {
                left: x,
                top: top + radius,
                right,
                bottom: bottom - radius,
            };
            FillRect(dc, &interior, brush);
            for k in 0..radius {
                let v = 1. - (k as f32 + 0.5) / radius as f32;
                let inset = (radius as f32 * (1. - (1. - v * v * v).cbrt())).round() as i32;
                for line in [top + k, bottom - 1 - k] {
                    FillRect(
                        dc,
                        &RECT {
                            left: x + inset,
                            top: line,
                            right: right - inset,
                            bottom: line + 1,
                        },
                        brush,
                    );
                }
            }
            DeleteObject(brush);
        }
        let mut rect = RECT {
            left: px(11),
            right: r.right - px(7),
            top: y,
            bottom: y + height,
        };
        DrawTextW(
            dc,
            wide(label).as_ptr(),
            -1,
            &mut rect,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }
    let line = CreateSolidBrush(rgb(64, 69, 80));
    FillRect(
        dc,
        &RECT {
            left: px(4),
            top: height - 1,
            right: r.right - px(4),
            bottom: height,
        },
        line,
    );
    DeleteObject(line);
    SelectObject(dc, old);
    DeleteObject(font);
    EndPaint(h, &ps);
}
unsafe fn show_menu() {
    let h = POPUP.get();
    if h.is_null() {
        return;
    }
    let mut point = POINT::default();
    GetCursorPos(&mut point);
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as _,
        ..Default::default()
    };
    GetMonitorInfoW(MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST), &mut info);
    let zone = info.rcWork;
    SetWindowPos(
        h,
        HWND_TOPMOST,
        point.x,
        point.y,
        0,
        0,
        SWP_NOACTIVATE | SWP_NOSIZE,
    );
    let dpi = GetDpiForWindow(h).max(96) as i32;
    let w = (121 * dpi + 48) / 96;
    let row = (32 * dpi + 48) / 96;
    ROW_HEIGHT.set(row);
    HOT.set(-1);
    let x = point.x.min(zone.right - w - 4).max(zone.left);
    let y = if point.y + row * 2 + 4 <= zone.bottom {
        point.y
    } else {
        (point.y - 2 * row - 3).max(zone.top)
    };
    SetWindowPos(h, HWND_TOPMOST, x, y, w, 2 * row, SWP_SHOWWINDOW);
    SetForegroundWindow(h);
    windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(h);
    InvalidateRect(h, null(), 0);
}
fn fill(buf: &mut [u16], s: &str) {
    let n = buf.len().saturating_sub(1);
    buf.fill(0);
    for (dest, ch) in buf.iter_mut().take(n).zip(s.encode_utf16()) {
        *dest = ch
    }
}
pub struct Tray {
    h: HWND,
    menu: HWND,
    icon: HICON,
    tip: String,
    key: Option<flow_contracts::shortcut::Hotkey>,
}
#[derive(Default)]
pub struct Events {
    pub compact: bool,
    pub show: bool,
    pub exit: bool,
}
impl Tray {
    pub fn create() -> Result<Self> {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            UPDATE_MSG.set(RegisterWindowMessageW(wide(UPDATE).as_ptr()));
            TASKBAR.set(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()));
            let module = GetModuleHandleW(null());
            let create = |class: &str, title: &str, proc: WNDPROC| -> Result<HWND> {
                let name = wide(class);
                let desc = WNDCLASSW {
                    hInstance: module,
                    lpszClassName: name.as_ptr(),
                    lpfnWndProc: proc,
                    hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                    ..Default::default()
                };
                let atom = RegisterClassW(&desc);
                ensure!(
                    atom != 0 || GetLastError() == ERROR_CLASS_ALREADY_EXISTS,
                    "无法注册后台窗口"
                );
                let h = CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    name.as_ptr(),
                    wide(title).as_ptr(),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    null_mut(),
                    null_mut(),
                    module,
                    null(),
                );
                ensure!(!h.is_null(), "无法创建后台窗口");
                Ok(h)
            };
            let h = create(WINDOW_CLASS, TITLE, Some(window))?;
            let menu = create("FDRFlow.TrayMenu.v1", "", Some(menu_proc))?;
            POPUP.set(menu);
            for (attr, value) in [(20u32, 1i32), (33u32, 2i32)] {
                DwmSetWindowAttribute(menu, attr, (&value as *const i32).cast(), 4);
            }
            let mut icon = null_mut();
            let path = std::env::current_exe()?;
            ExtractIconExW(wide(path).as_ptr(), 0, null_mut(), &mut icon, 1);
            if icon.is_null() {
                icon = CopyIcon(LoadIconW(null_mut(), IDI_APPLICATION))
            }
            let app = Self {
                h,
                menu,
                icon,
                tip: "FDR Flow".into(),
                key: None,
            };
            app.notify(NIM_ADD, None);
            Ok(app)
        }
    }
    pub fn hotkey(&mut self, key: Option<flow_contracts::shortcut::Hotkey>) -> Result<()> {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            RegisterHotKey, UnregisterHotKey, MOD_NOREPEAT,
        };
        if self.key == key {
            return Ok(());
        }
        let old = ACTIVE_KEY.get();
        let next = if old == HOTKEY_A { HOTKEY_B } else { HOTKEY_A };
        // Register before releasing the old chord. A conflict never loses a working key.
        unsafe {
            if let Some(v) = key {
                ensure!(v.valid(), "该组合无法用作快捷键");
                if RegisterHotKey(self.h, next, v.modifiers | MOD_NOREPEAT, v.key) == 0 {
                    let err = GetLastError();
                    if err == ERROR_HOTKEY_ALREADY_REGISTERED {
                        anyhow::bail!("快捷键已被占用，请换一个组合");
                    }
                    anyhow::bail!("无法注册此快捷键（{err}），请更换组合");
                }
            }
            if old != 0 && UnregisterHotKey(self.h, old) == 0 {
                if key.is_some() {
                    UnregisterHotKey(self.h, next);
                }
                anyhow::bail!("原快捷键未释放，已保留原设置");
            }
        }
        ACTIVE_KEY.set(if key.is_some() { next } else { 0 });
        self.key = key;
        Ok(())
    }
    fn notify(&self, action: u32, balloon: Option<&str>) -> bool {
        let mut n = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as _,
            hWnd: self.h,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            hIcon: self.icon,
            uCallbackMessage: CALLBACK,
            ..Default::default()
        };
        fill(&mut n.szTip, &self.tip);
        if let Some(message) = balloon {
            n.uFlags |= NIF_INFO;
            n.dwInfoFlags = NIIF_WARNING;
            fill(&mut n.szInfoTitle, "FDR Flow");
            fill(&mut n.szInfo, message)
        }
        unsafe { Shell_NotifyIconW(action, &n) != 0 }
    }
    pub fn balloon(&self, text: &str) {
        self.notify(NIM_MODIFY, Some(text));
    }
    pub fn tip(&mut self, text: &str) {
        if self.tip != text {
            self.tip = text.to_owned();
            self.notify(NIM_MODIFY, None);
        }
    }
    pub fn pump(&self, timeout: u32) -> Events {
        unsafe {
            if WAKE.get() == 0 {
                MsgWaitForMultipleObjectsEx(0, null(), timeout, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            }
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    wake(EXIT);
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let mask = WAKE.replace(0);
            if mask & REDRAW != 0 {
                self.notify(NIM_ADD, None);
            }
            Events {
                show: mask & OPEN != 0,
                compact: mask & COMPACT != 0 && mask & (OPEN | EXIT) == 0,
                exit: mask & EXIT != 0,
            }
        }
    }
    pub fn browse(&self) -> Option<PathBuf> {
        let mut filename = vec![0u16; 32768];
        let filter = wide("应用程序 (*.exe)\0*.exe\0");
        let mut dialog = OPENFILENAMEW {
            lStructSize: size_of::<OPENFILENAMEW>() as _,
            hwndOwner: self.h,
            lpstrFilter: filter.as_ptr(),
            lpstrFile: filename.as_mut_ptr(),
            nMaxFile: filename.len() as _,
            Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
            ..Default::default()
        };
        if unsafe { GetOpenFileNameW(&mut dialog) } == 0 {
            return None;
        }
        let p = PathBuf::from(text(&filename));
        (p.is_file()
            && p.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")))
        .then_some(p)
    }
}
impl Drop for Tray {
    fn drop(&mut self) {
        let _ = self.hotkey(None);
        ACTIVE_KEY.set(0);
        self.notify(NIM_DELETE, None);
        POPUP.set(null_mut());
        unsafe {
            DestroyWindow(self.menu);
            DestroyWindow(self.h);
            if !self.icon.is_null() {
                DestroyIcon(self.icon);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_contracts::shortcut::Hotkey;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetDoubleClickTime,RegisterHotKey,UnregisterHotKey,MOD_NOREPEAT};
    #[test]
    #[ignore="isolated Windows notification window; reserves two unused chords for this test only"]
    fn tray_single_double_and_shortcut(){
        let mut tray=Tray::create().unwrap();
        assert_eq!(ACTIVE_KEY.get(),0);
        let click=|kind:u32|unsafe{SendMessageW(tray.h,CALLBACK,1,kind as LPARAM);};
        click(WM_LBUTTONDOWN);click(WM_LBUTTONUP);
        std::thread::sleep(std::time::Duration::from_millis(unsafe{GetDoubleClickTime()} as u64+55));
        let e=tray.pump(0);
        assert!(e.compact && !e.show && !e.exit);
        click(WM_LBUTTONDOWN);click(WM_LBUTTONUP);click(WM_LBUTTONDBLCLK);click(WM_LBUTTONUP);
        let e=tray.pump(0);
        assert!(e.show&&!e.compact&&!e.exit);
        std::thread::sleep(std::time::Duration::from_millis(unsafe{GetDoubleClickTime()} as u64+55));
        assert!(!tray.pump(0).compact);
        let first=Hotkey{modifiers:7,key:0x84};
        let other=Hotkey{modifiers:7,key:0x85};
        tray.hotkey(Some(first)).unwrap();
        let registration=ACTIVE_KEY.get();
        unsafe{
            assert_ne!(RegisterHotKey(tray.h,5001,other.modifiers|MOD_NOREPEAT,other.key),0);
            assert!(tray.hotkey(Some(other)).is_err());
            assert_eq!(ACTIVE_KEY.get(),registration);
            SendMessageW(tray.h,WM_HOTKEY,registration as usize,0);
            assert!(tray.pump(0).compact);
            assert_ne!(UnregisterHotKey(tray.h,5001),0);
            tray.hotkey(Some(other)).unwrap();
            assert_ne!(registration,ACTIVE_KEY.get());
            tray.hotkey(None).unwrap();
            assert_eq!(ACTIVE_KEY.get(),0);
            assert_ne!(RegisterHotKey(tray.h,5001,other.modifiers|MOD_NOREPEAT,other.key),0);
            assert_ne!(UnregisterHotKey(tray.h,5001),0);
        }
    }
}
