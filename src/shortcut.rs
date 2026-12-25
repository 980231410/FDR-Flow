//! Recording is scoped to the foreground settings HWND. No keyboard hook,
//! persisted raw keystrokes, or keyboard polling outside the editor.
use super::{AppWindow, SettingsData, native_window};
use flow_contracts::shortcut::Hotkey;
use slint::ComponentHandle;
use std::cell::Cell;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    UI::{
        Input::KeyboardAndMouse::*,
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};
const ID: usize = 0x4664;
#[derive(Clone, Copy)]
enum Outcome {
    Cancel,
    Clear,
    Invalid,
    Save(Hotkey),
}
thread_local! { static RESULT:Cell<Option<Outcome>>=const{Cell::new(None)}; }

pub fn display(ui: &AppWindow, value: &serde_json::Value) {
    let label = serde_json::from_value::<Hotkey>(value.clone())
        .ok()
        .filter(|h| h.valid())
        .map(Hotkey::label)
        .unwrap_or_default();
    ui.global::<SettingsData>().set_shortcut(label.into());
}
pub fn cancel(ui: &AppWindow) {
    if let Some(h) = native_window(ui) {
        unsafe {
            RemoveWindowSubclass(h, Some(editor), ID);
        }
    }
    RESULT.set(None);
    ui.global::<SettingsData>().set_recording(false);
}
pub fn begin(ui: &AppWindow) {
    let d = ui.global::<SettingsData>();
    if d.get_recording() {
        cancel(ui);
        return;
    }
    let Some(h) = native_window(ui) else { return };
    d.set_shortcut_message("".into());
    RESULT.set(None);
    if unsafe { SetWindowSubclass(h, Some(editor), ID, 0) } != 0 {
        d.set_recording(true);
    } else {
        d.set_shortcut_message("无法开始录入，请重新打开设置".into());
    }
}
unsafe extern "system" fn editor(
    h: HWND,
    m: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    match m {
        WM_NCDESTROY | WM_KILLFOCUS | WM_CANCELMODE | WM_LBUTTONDOWN | WM_RBUTTONDOWN
        | WM_NCLBUTTONDOWN => {
            RESULT.set(Some(Outcome::Cancel));
            unsafe {
                RemoveWindowSubclass(h, Some(editor), ID);
            }
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let k = w as u16;
            if l & (1 << 30) != 0
                || matches!(
                    k,
                    VK_SHIFT
                        | VK_CONTROL
                        | VK_MENU
                        | VK_LSHIFT
                        | VK_RSHIFT
                        | VK_LCONTROL
                        | VK_RCONTROL
                        | VK_LMENU
                        | VK_RMENU
                        | VK_LWIN
                        | VK_RWIN
                )
            {
                return 0;
            }
            let pressed = |key: u16| unsafe { GetKeyState(key as i32) < 0 };
            let modifiers = (pressed(VK_MENU) as u32)
                | ((pressed(VK_CONTROL) as u32) << 1)
                | ((pressed(VK_SHIFT) as u32) << 2);
            let key = Hotkey {
                modifiers,
                key: w as u32,
            };
            let action = if k == VK_ESCAPE {
                Outcome::Cancel
            } else if k == VK_BACK || k == VK_DELETE {
                Outcome::Clear
            } else if !pressed(VK_LWIN) && !pressed(VK_RWIN) && key.valid() {
                Outcome::Save(key)
            } else {
                Outcome::Invalid
            };
            RESULT.set(Some(action));
            if !matches!(action, Outcome::Invalid) {
                unsafe {
                    RemoveWindowSubclass(h, Some(editor), ID);
                }
            }
            return 0;
        }
        WM_SYSCHAR | WM_CHAR => return 0,
        _ => {}
    }
    unsafe { DefSubclassProc(h, m, w, l) }
}
pub fn poll(ui: &AppWindow) {
    let d = ui.global::<SettingsData>();
    if !d.get_recording() {
        return;
    }
    match RESULT.take() {
        None => {}
        Some(Outcome::Cancel) => {
            cancel(ui);
            d.set_shortcut_message("".into());
        }
        Some(Outcome::Clear) => d.invoke_change("clearShortcut".into(), "".into()),
        Some(Outcome::Save(v)) => d.invoke_change(
            "setShortcut".into(),
            serde_json::json!(v).to_string().into(),
        ),
        Some(Outcome::Invalid) => {
            d.set_shortcut_message("请使用 Ctrl、Alt 组合或功能键，避开系统保留键。".into())
        }
    }
}
