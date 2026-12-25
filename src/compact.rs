//! Both windows use one UI session, one authoritative profile, and the same
//! engine telemetry. Closing a transient panel never exits the tray mixer.
use super::{
    AppWindow, CompactWindow, MixerData, Session, SettingsData, Shared, mixer, native_window,
    settings,
};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::*,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

pub(super) fn refresh(panel: &CompactWindow, state: &Session) {
    if !state.state["speakers"].is_array() {
        return;
    }
    mixer::sync_model(panel.global::<MixerData>(), &state.state, &state.scan);
    settings::sync_devices(panel.global::<SettingsData>(), &state.state, &state.scan);
    panel.set_banks(crate::effects::quick_banks(&state.state));
    panel.set_ready(true);
}
pub(super) fn leave(data: &mut Session) {
    let Some(panel) = data.panel.take() else {
        return;
    };
    end_first_show();
    data.panel_timer.take();
    data.save();
    let _ = panel.hide();
    if !data.main_open && !data.finished {
        super::send(serde_json::json!({"cmd":"close","panelOnly":true}));
        data.finished = true;
        let _ = slint::quit_event_loop();
    }
}
// winit may reapply its cached style after a focus or z-order change.
unsafe extern "system" fn borderless(
    h: HWND,
    msg: u32,
    w: usize,
    l: isize,
    id: usize,
    _: usize,
) -> isize {
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    unsafe {
        // No non-client pixels belong to this window, even on classic themes.
        match msg {
            WM_NCCALCSIZE | WM_NCPAINT | 0x00AE | 0x00AF => return 0,
            WM_NCACTIVATE => return 1,
            WM_SETTEXT if GetWindowLongW(h, GWL_STYLE) as u32 & WS_VISIBLE != 0 => return 1,
            _ => {}
        }
        if msg == WM_NCDESTROY {
            RemovePropW(h, windows_sys::w!("FDRFlow.LayerFailed"));
            RemovePropW(h, windows_sys::w!("FDRFlow.FirstX"));
            RemovePropW(h, windows_sys::w!("FDRFlow.CubicRadius"));
            RemoveWindowSubclass(h, Some(borderless), id);
        }
        let result = DefSubclassProc(h, msg, w, l);
        if msg == WM_STYLECHANGING && l != 0 {
            let style = &mut (*(l as *mut STYLESTRUCT)).styleNew;
            if w as i32 == GWL_STYLE {
                *style = (*style
                    & !(WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU))
                    | WS_POPUP;
            } else if w as i32 == GWL_EXSTYLE
                && GetPropW(h, windows_sys::w!("FDRFlow.LayerFailed")).is_null()
            {
                *style = (*style | WS_EX_LAYERED | WS_EX_TOOLWINDOW) & !WS_EX_APPWINDOW;
            }
        }
        result
    }
}
fn pin(hwnd: HWND, on: bool) {
    unsafe {
        SetWindowPos(
            hwnd,
            if on { HWND_TOPMOST } else { HWND_NOTOPMOST },
            0,
            0,
            0,
            0,
            SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE,
        );
    }
}
#[derive(Clone, Copy)]
struct Placement {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    radius: i32,
}
fn fit(work: RECT, dpi: u32) -> Placement {
    let aw = (work.right - work.left).max(1);
    let ah = (work.bottom - work.top).max(1);
    let scale = (dpi as f32 / 96.)
        .min(aw as f32 / 276.)
        .min(ah as f32 / 462.);
    let px = |v: f32| (v * scale).round() as i32;
    let gap = px(12.).max(1);
    let w = px(272.).min(aw - 2 * gap).max(1);
    let h = px(492.).min(ah - 2 * gap).max(1);
    Placement {
        x: work.right - w - gap,
        y: work.bottom - h - gap,
        w,
        h,
        radius: px(15.).min(w / 2).min(h / 2),
    }
}
fn bounds() -> Option<Placement> {
    let mut point = POINT::default();
    unsafe {
        GetCursorPos(&mut point);
        let h = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let work = super::placement::monitor(h)?.monitorInfo.rcWork;
        let dpi = std::env::var("SLINT_SCALE_FACTOR")
            .ok()
            .and_then(|s| s.parse::<f32>().ok())
            .map(|v| (v * 96.).round() as u32)
            .unwrap_or_else(|| super::placement::dpi(h));
        Some(fit(work, dpi))
    }
}
// The frameless outer window follows the same cubic corner as the Slint cards.
fn stage_x(width: i32) -> i32 {
    unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN).saturating_sub(width + 128) }
}
fn frame(hwnd: HWND, p: Placement, staging: bool) {
    unsafe {
        windows_sys::Win32::UI::Shell::SetWindowSubclass(hwnd, Some(borderless), 0x4643, 0);
        // The native decoration bits can survive a deferred winit show on Windows.
        let normal = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        SetWindowLongW(
            hwnd,
            GWL_STYLE,
            ((normal
                & !(WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU))
                | WS_POPUP) as i32,
        );
        let style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        SetWindowLongW(
            hwnd,
            GWL_EXSTYLE,
            ((style | WS_EX_TOOLWINDOW) & !WS_EX_APPWINDOW) as i32,
        );
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            if staging { stage_x(p.w) } else { p.x },
            p.y,
            p.w,
            p.h,
            SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        if staging {
            // Signed desktop X, offset to keep zero a valid destination.
            SetPropW(
                hwnd,
                windows_sys::w!("FDRFlow.FirstX"),
                (p.x as u32 as usize + 1) as _,
            );
        }
        if p.radius > 0
            && SetPropW(
                hwnd,
                windows_sys::w!("FDRFlow.CubicRadius"),
                p.radius as usize as _,
            ) != 0
        {
            SetWindowLongW(
                hwnd,
                GWL_EXSTYLE,
                ((style | WS_EX_TOOLWINDOW | WS_EX_LAYERED) & !WS_EX_APPWINDOW) as i32,
            );
        }
    }
}
fn activate(panel: &CompactWindow) {
    if let Some(h) = native_window(panel) {
        if let Some(p) = bounds() {
            frame(h, p, false);
            panel.set_refresh_frame(!panel.get_refresh_frame());
            panel.window().request_redraw();
        }
        unsafe {
            SetForegroundWindow(h);
            SetFocus(h);
        }
        pin(h, panel.get_pinned());
    }
}
// Slint can create the HWND lazily when the event loop starts. Prepare the
// alpha surface before Windows makes it visible, including on a cold launch.
// Only this UI thread is observed, and only until the compact HWND is ready.
thread_local! {
    static FIRST_SHOW: Cell<HHOOK> = const {Cell::new(std::ptr::null_mut())};
}
fn end_first_show() {
    let hook = FIRST_SHOW.replace(std::ptr::null_mut());
    if !hook.is_null() {
        unsafe {
            UnhookWindowsHookEx(hook);
        }
    }
}
unsafe extern "system" fn pre_show(code: i32, w: usize, l: isize) -> isize {
    unsafe {
        if code >= 0 && l != 0 {
            let event = &*(l as *const CWPSTRUCT);
            if (event.message == WM_SHOWWINDOW && event.wParam != 0)
                || (event.message == WM_WINDOWPOSCHANGING
                    && event.lParam != 0
                    && (*(event.lParam as *const WINDOWPOS)).flags & SWP_SHOWWINDOW != 0)
                || (event.message == WM_STYLECHANGING
                    && event.wParam as i32 == GWL_STYLE
                    && event.lParam != 0
                    && (*(event.lParam as *const STYLESTRUCT)).styleNew & WS_VISIBLE != 0)
            {
                let h = event.hwnd;
                let mut name = [0u16; 48];
                let n = GetWindowTextW(h, name.as_mut_ptr(), 48).max(0) as usize;
                if name[..n]
                    .iter()
                    .copied()
                    .eq("FDR Flow · 快捷控制".encode_utf16())
                {
                    end_first_show();
                    let style = GetWindowLongW(h, GWL_EXSTYLE) as u32;
                    SetWindowLongW(
                        h,
                        GWL_EXSTYLE,
                        ((style | WS_EX_LAYERED | WS_EX_TOOLWINDOW) & !WS_EX_APPWINDOW) as i32,
                    );
                    windows_sys::Win32::UI::Shell::SetWindowSubclass(
                        h,
                        Some(borderless),
                        0x4643,
                        0,
                    );
                }
            }
        }
        CallNextHookEx(std::ptr::null_mut(), code, w, l)
    }
}
pub(super) fn open(
    data: &mut Session,
    main: &AppWindow,
    shared: &Shared,
) -> Result<(), slint::PlatformError> {
    if let Some(panel) = data.panel.as_ref() {
        activate(panel);
        return Ok(());
    }
    let panel = CompactWindow::new()?;
    end_first_show();
    FIRST_SHOW.set(unsafe {
        SetWindowsHookExW(
            WH_CALLWNDPROC,
            Some(pre_show),
            std::ptr::null_mut(),
            windows_sys::Win32::System::Threading::GetCurrentThreadId(),
        )
    });
    if let Some(p) = bounds() {
        panel
            .window()
            .set_size(slint::PhysicalSize::new(p.w as _, p.h as _));
        panel
            .window()
            .set_position(slint::PhysicalPosition::new(stage_x(p.w), p.y));
    }
    let m = panel.global::<MixerData>();
    m.set_peaks(main.global::<MixerData>().get_peaks());
    m.on_db_position(|v| (1.0 + v.max(0.001).log10() / 3.).clamp(0., 1.));
    m.on_aims_at_menu(mixer::aims_at_menu);
    let host = main.as_weak();
    let weak = panel.as_weak();
    let state = Rc::downgrade(shared);
    m.on_action(move |cmd, key, extra| {
        let (Some(ui), Some(p), Some(s)) = (host.upgrade(), weak.upgrade(), state.upgrade()) else {
            return;
        };
        if cmd == "menu" {
            let s = s.borrow();
            let mut items = mixer::choices(&s.state, &s.scan, &key, &extra);
            if matches!(key.as_str(), "disable" | "disable-mix") {
                items.retain(|item| item.danger);
                for item in &mut items {
                    item.label = "删除通道".into();
                }
            }
            p.global::<MixerData>()
                .set_choices(ModelRc::new(VecModel::from(items)));
        } else {
            p.global::<MixerData>().set_tip("".into());
            ui.global::<MixerData>().invoke_action(cmd, key, extra);
        }
    });
    let host = main.as_weak();
    m.on_volume(move |id, bus, side, v| {
        if let Some(ui) = host.upgrade() {
            ui.global::<MixerData>().invoke_volume(id, bus, side, v);
        }
    });
    let host = main.as_weak();
    panel.global::<SettingsData>().on_change(move |key, value| {
        if let Some(ui) = host.upgrade() {
            if let Some(id) = key.strip_prefix("preset:") {
                ui.global::<MixerData>()
                    .invoke_action("preset".into(), id.into(), value);
            } else {
                ui.global::<SettingsData>().invoke_change(key, value);
            }
        }
    });
    let state = Rc::downgrade(shared);
    panel.on_close_panel(move || {
        if let Some(s) = state.upgrade() {
            leave(&mut s.borrow_mut());
        }
    });
    let weak = panel.as_weak();
    panel.window().on_close_requested(move || {
        if let Some(p) = weak.upgrade() {
            p.invoke_close_panel();
        }
        slint::CloseRequestResponse::HideWindow
    });
    let weak = panel.as_weak();
    panel.on_pin(move |on| {
        if let Some(p) = weak.upgrade()
            && let Some(h) = native_window(&p)
        {
            pin(h, on);
        }
    });
    let host = main.as_weak();
    let state = Rc::downgrade(shared);
    panel.on_to_main(move || {
        if let (Some(main), Some(s)) = (host.upgrade(), state.upgrade()) {
            s.borrow_mut().main_open = true;
            super::foreground(&main);
        }
    });
    panel.set_delays(main.get_delays());
    panel.set_error(data.errors.as_str().into());
    refresh(&panel, data);
    if let (Some(h), Some(p)) = (native_window(&panel), bounds()) {
        frame(h, p, true);
    }
    if let Err(err) = panel.show() {
        end_first_show();
        return Err(err);
    }
    let prepare = |panel: &CompactWindow| {
        if let (Some(h), Some(p)) = (native_window(panel), bounds()) {
            end_first_show();
            frame(h, p, true);
            panel.set_refresh_frame(!panel.get_refresh_frame());
            panel.window().request_redraw();
            unsafe {
                SetForegroundWindow(h);
                SetFocus(h);
            }
            true
        } else {
            false
        }
    };
    let prepared = prepare(&panel);
    let weak = panel.as_weak();
    let _ = slint::invoke_from_event_loop(move || {
        if !prepared && let Some(p) = weak.upgrade() {
            prepare(&p);
        }
    });
    // Only the compact window owns this timer. All drop-downs are rendered
    // in-window, so interacting with them cannot be mistaken for focus loss.
    let watch = slint::Timer::default();
    let weak = panel.as_weak();
    let observed = Cell::new(false);
    let shown = Instant::now();
    let mut last_down = false;
    let mut initialized = false;
    let mut inactive_since: Option<Instant> = None;
    let mut outside_pending = false;
    watch.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(32),
        move || {
            let Some(panel) = weak.upgrade() else { return };
            let Some(h) = native_window(&panel) else {
                return;
            };
            if !initialized {
                initialized = true;
                // On a warm open the first paint can precede native handle setup.
                // Invalidate actual Slint content, even with no live meter changes.
                panel.set_refresh_frame(!panel.get_refresh_frame());
                panel.window().request_redraw();
                if unsafe { GetPropW(h, windows_sys::w!("FDRFlow.CubicRadius")).is_null() } {
                    activate(&panel);
                }
            }
            // Do not strand the window off-screen if compositing is unavailable.
            if shown.elapsed() > Duration::from_millis(350)
                && unsafe { !RemovePropW(h, windows_sys::w!("FDRFlow.FirstX")).is_null() }
            {
                activate(&panel);
            }
            let active = unsafe { GetForegroundWindow() == h };
            if active {
                observed.set(true);
            }
            let down = unsafe {
                [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON]
                    .iter()
                    .any(|v| GetAsyncKeyState(*v as i32) < 0)
            };
            let outside = if down && !last_down {
                let mut p = POINT::default();
                unsafe { GetCursorPos(&mut p) != 0 && WindowFromPoint(p) != h }
            } else {
                false
            };
            last_down = down;
            // Explorer can take focus one message before delivering the icon click.
            // Let the tray toggle consume that click before auto-dismiss can race it.
            outside_pending |= outside && shown.elapsed() > Duration::from_millis(180);
            if panel.get_pinned() {
                inactive_since = None;
                outside_pending = false;
            } else if (!active && observed.get()) || outside_pending {
                if inactive_since.get_or_insert_with(Instant::now).elapsed()
                    >= Duration::from_millis(90)
                {
                    panel.invoke_close_panel();
                }
            } else {
                inactive_since = None;
            }
        },
    );
    data.panel_timer = Some(watch);
    data.panel = Some(panel);
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn taskbar_and_secondary_screen() {
        for (left, top, width, height) in [
            (0, 0, 1920, 1032),
            (-1920, 40, 1920, 1040),
            (100, 50, 1280, 680),
            (0, 0, 1024, 560),
        ] {
            for dpi in [96, 120, 144, 192, 240] {
                let p = fit(
                    RECT {
                        left,
                        top,
                        right: left + width,
                        bottom: top + height,
                    },
                    dpi,
                );
                assert!(
                    p.x >= left
                        && p.y >= top
                        && p.x + p.w < left + width
                        && p.y + p.h < top + height
                );
                assert_eq!(left + width - p.x - p.w, top + height - p.y - p.h);
            }
        }
    }
}
