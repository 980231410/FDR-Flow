//! Store the normal frame in monitor work-area coordinates. All native geometry
//! is physical; the saved client size is scaled once when moving between DPIs.
use crate::{AppWindow, native_window};
use serde::{Deserialize, Serialize};
use slint::ComponentHandle;
use std::{fs, io::Write, path::PathBuf};
use windows_sys::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::*,
    UI::{HiDpi::*, WindowsAndMessaging::*},
};
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Saved {
    display: String,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    dpi: u32,
    maximized: bool,
}
#[derive(Clone, Copy)]
pub(super) struct Plan {
    x: i32,
    y: i32,
    cw: i32,
    ch: i32,
    work: RECT,
    center: bool,
    maximized: bool,
}
fn file() -> Option<PathBuf> {
    if !std::env::args().any(|v| v == "--remember-window") {
        return None;
    }
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("FDRFlow/window.json"))
}
pub(super) fn monitor(h: HMONITOR) -> Option<MONITORINFOEXW> {
    let mut m = MONITORINFOEXW::default();
    m.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    (unsafe { GetMonitorInfoW(h, (&mut m as *mut MONITORINFOEXW).cast()) } != 0).then_some(m)
}
fn display(m: &MONITORINFOEXW) -> String {
    String::from_utf16_lossy(&m.szDevice)
        .trim_end_matches('\0')
        .to_owned()
}
struct Find<'a> {
    name: &'a str,
    found: HMONITOR,
}
unsafe extern "system" fn lookup(h: HMONITOR, _: HDC, _: *mut RECT, data: isize) -> i32 {
    let f = unsafe { &mut *(data as *mut Find<'_>) };
    if monitor(h).is_some_and(|m| display(&m) == f.name) {
        f.found = h;
        return 0;
    }
    1
}
pub(super) fn dpi(h: HMONITOR) -> u32 {
    let (mut x, mut y) = (96, 96);
    unsafe {
        if GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut x, &mut y) < 0 {
            x = GetDpiForSystem();
        }
    }
    x.clamp(48, 768)
}
fn scale(v: i32, to: u32, from: u32) -> i32 {
    ((v as i64 * to as i64 + from as i64 / 2) / from.max(1) as i64).clamp(-100_000, 100_000) as i32
}
fn fit(work: RECT, dpi: u32, fw: i32, fh: i32, old: Option<&Saved>) -> (Plan, f32) {
    let aw = (work.right - work.left - fw).max(1);
    let ah = (work.bottom - work.top - fh).max(1);
    let sf = (dpi as f32 / 96.)
        .min((aw - 2).max(1) as f32 / 875.)
        .min((ah - 2).max(1) as f32 / 602.);
    let old = old.filter(|s| (48..=768).contains(&s.dpi) && s.w > 0 && s.h > 0);
    let dim = |v: i32, default: f32, min: f32, limit: i32| {
        let goal = old.map_or((default * sf).round() as i32, |s| scale(v, dpi, s.dpi));
        goal.max((min * sf).ceil() as i32).min(limit).max(1)
    };
    let cw = dim(old.map_or(0, |s| s.w), 1200., 875., aw);
    let ch = dim(old.map_or(0, |s| s.h), 780., 602., ah);
    let x = old.map_or((aw - cw) / 2, |s| scale(s.x, dpi, s.dpi).clamp(0, aw - cw));
    let y = old.map_or((ah - ch) / 2, |s| scale(s.y, dpi, s.dpi).clamp(0, ah - ch));
    (
        Plan {
            x: work.left + x,
            y: work.top + y,
            cw,
            ch,
            work,
            center: old.is_none(),
            maximized: old.is_some_and(|s| s.maximized),
        },
        sf,
    )
}
pub(super) fn initial() -> Option<Plan> {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let saved = file().and_then(|p| {
            if fs::metadata(&p).ok()?.len() > 4096 {
                return None;
            }
            serde_json::from_slice::<Saved>(&fs::read(p).ok()?).ok()
        });
        let mut h = std::ptr::null_mut();
        if let Some(last) = &saved {
            let mut find = Find {
                name: &last.display,
                found: h,
            };
            EnumDisplayMonitors(
                std::ptr::null_mut(),
                std::ptr::null(),
                Some(lookup),
                (&mut find as *mut Find<'_>) as isize,
            );
            h = find.found;
        }
        let old = if h.is_null() {
            h = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
            None
        } else {
            saved.as_ref()
        };
        let work = monitor(h)?.monitorInfo.rcWork;
        let d = dpi(h);
        let mut frame = RECT::default();
        if AdjustWindowRectExForDpi(&mut frame, WS_OVERLAPPEDWINDOW, 0, 0, d) == 0 {
            return None;
        }
        let (plan, sf) = fit(
            work,
            d,
            frame.right - frame.left,
            frame.bottom - frame.top,
            old,
        );
        // Winit otherwise enforces a minimum larger than a small high-DPI work area.
        if sf < d as f32 / 96. && std::env::var_os("SLINT_SCALE_FACTOR").is_none() {
            std::env::set_var("SLINT_SCALE_FACTOR", sf.to_string());
        }
        Some(plan)
    }
}
impl Plan {
    pub fn stage(&self, ui: &AppWindow) {
        ui.window()
            .set_position(slint::PhysicalPosition::new(self.x, self.y));
        ui.window()
            .set_size(slint::PhysicalSize::new(self.cw as _, self.ch as _));
    }
    pub fn finish(self, ui: &AppWindow) {
        let weak = ui.as_weak();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return };
            let Some(h) = native_window(&ui) else { return };
            unsafe {
                let (mut outer, mut client) = (RECT::default(), RECT::default());
                if GetWindowRect(h, &mut outer) == 0 || GetClientRect(h, &mut client) == 0 {
                    return;
                }
                let a = self.work;
                let w = (self.cw + outer.right - outer.left - client.right)
                    .min(a.right - a.left)
                    .max(1);
                let height = (self.ch + outer.bottom - outer.top - client.bottom)
                    .min(a.bottom - a.top)
                    .max(1);
                let x = if self.center {
                    a.left + (a.right - a.left - w) / 2
                } else {
                    self.x.clamp(a.left, a.right - w)
                };
                let y = if self.center {
                    a.top + (a.bottom - a.top - height) / 2
                } else {
                    self.y.clamp(a.top, a.bottom - height)
                };
                if (x, y, w, height)
                    != (
                        outer.left,
                        outer.top,
                        outer.right - outer.left,
                        outer.bottom - outer.top,
                    )
                {
                    SetWindowPos(
                        h,
                        std::ptr::null_mut(),
                        x,
                        y,
                        w,
                        height,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                if self.maximized {
                    ui.window().set_maximized(true);
                }
            }
        });
    }
}
pub(super) fn save(ui: &AppWindow) {
    let Some(p) = file() else { return };
    let Some(h) = native_window(ui) else { return };
    let save = || -> Option<()> {
        let value = unsafe {
            let mut w = WINDOWPLACEMENT::default();
            w.length = std::mem::size_of::<WINDOWPLACEMENT>() as _;
            if GetWindowPlacement(h, &mut w) == 0 {
                return None;
            }
            let mon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
            let info = monitor(mon)?;
            let a = info.monitorInfo.rcWork;
            let d = dpi(mon);
            let normal = IsZoomed(h) == 0 && IsIconic(h) == 0;
            let (mut outer, mut client) = (w.rcNormalPosition, RECT::default());
            let (width, height) = if normal {
                if GetWindowRect(h, &mut outer) == 0 || GetClientRect(h, &mut client) == 0 {
                    return None;
                }
                (client.right, client.bottom)
            } else {
                // WINDOWPLACEMENT uses workspace coordinates for a regular frame.
                let desk = info.monitorInfo.rcMonitor;
                outer.left += a.left - desk.left;
                outer.right += a.left - desk.left;
                outer.top += a.top - desk.top;
                outer.bottom += a.top - desk.top;
                if AdjustWindowRectExForDpi(
                    &mut client,
                    GetWindowLongW(h, GWL_STYLE) as u32,
                    0,
                    GetWindowLongW(h, GWL_EXSTYLE) as u32,
                    d,
                ) == 0
                {
                    return None;
                }
                (
                    outer.right - outer.left - client.right + client.left,
                    outer.bottom - outer.top - client.bottom + client.top,
                )
            };
            if width <= 0 || height <= 0 {
                return None;
            }
            Saved {
                display: display(&info),
                x: outer.left - a.left,
                y: outer.top - a.top,
                w: width,
                h: height,
                dpi: d,
                maximized: IsZoomed(h) != 0
                    || (IsIconic(h) != 0 && w.flags & WPF_RESTORETOMAXIMIZED != 0),
            }
        };
        fs::create_dir_all(p.parent()?).ok()?;
        let tmp = p.with_extension(format!("{}.tmp", std::process::id()));
        let mut f = fs::File::create_new(&tmp).ok()?;
        let b = serde_json::to_vec(&value).ok()?;
        let result = f.write_all(&b).and_then(|_| f.sync_all());
        drop(f);
        if result.is_err() || fs::rename(&tmp, &p).is_err() {
            let _ = fs::remove_file(tmp);
            return None;
        }
        Some(())
    };
    let _ = save();
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn startup_and_saved_bounds() {
        for (w, h) in [
            (1024, 700),
            (1366, 720),
            (1920, 1040),
            (2560, 1368),
            (3840, 2080),
        ] {
            for dpi in [96, 120, 144, 168, 192, 240, 288] {
                let a = RECT {
                    left: -w,
                    top: 45,
                    right: 0,
                    bottom: 45 + h,
                };
                let fw = scale(16, dpi, 96);
                let fh = scale(39, dpi, 96);
                let (p, s) = fit(a, dpi, fw, fh, None);
                assert!(p.cw + fw <= w && p.ch + fh <= h);
                assert!(p.ch >= (602. * s).ceil() as i32 && p.cw >= (875. * s).ceil() as i32);
                assert!((2 * (p.x - a.left) + p.cw + fw - w).abs() <= 1);
                assert!((2 * (p.y - a.top) + p.ch + fh - h).abs() <= 1);
                for (x, y) in [(i32::MAX, i32::MIN), (140, 80)] {
                    let old = Saved {
                        display: String::new(),
                        x,
                        y,
                        w: 1000,
                        h: 640,
                        dpi: 96,
                        maximized: true,
                    };
                    let (p, _) = fit(a, dpi, fw, fh, Some(&old));
                    assert!(
                        p.x >= a.left
                            && p.x + p.cw + fw <= a.right
                            && p.y >= a.top
                            && p.y + p.ch + fh <= a.bottom
                    );
                    assert!(p.maximized);
                }
            }
        }
    }
}
