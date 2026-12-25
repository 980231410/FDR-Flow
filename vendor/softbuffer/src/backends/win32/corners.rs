//! FDR Flow: per-pixel composition only on the compact HWND. Slint supplies
//! opaque BGRA. Keep its reused backing store unmodified between frames.
use super::{Buffer, Gdi, HWND};
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::{POINT, SIZE},
    UI::WindowsAndMessaging::*,
};

#[derive(Debug, Default)]
pub(super) struct Mask {
    radius: usize,
    edge: Vec<(usize, u32, u32)>,
}
impl Mask {
    fn prepare(&mut self, w: usize, h: usize, r: usize) {
        if self.radius == r {
            return;
        }
        self.radius = r;
        self.edge.clear();
        // Supersample the cubic superellipse once per buffer size/DPI.
        for y in 0..r {
            for x in 0..r {
                let mut count = 0u32;
                let d = (r * 16) as i64;
                for j in 0..8 {
                    for i in 0..8 {
                        let a = d - (16 * x + 2 * i + 1) as i64;
                        let b = d - (16 * y + 2 * j + 1) as i64;
                        count += u32::from(a * a * a + b * b * b <= d * d * d);
                    }
                }
                if count == 64 {
                    continue;
                }
                for idx in [
                    y * w + x,
                    y * w + w - 1 - x,
                    (h - 1 - y) * w + x,
                    (h - y) * w - 1 - x,
                ] {
                    self.edge.push((idx, (count * 255 + 32) / 64, 0));
                }
            }
        }
    }
}

pub(super) unsafe fn present(hwnd: HWND, b: &mut Buffer) -> bool {
    // SAFETY: the Win32 surface owns a live HWND and a selected 32-bit DIB of w*h pixels.
    unsafe {
        let prop = windows_sys::w!("FDRFlow.CubicRadius");
        let radius = GetPropW(hwnd, prop) as usize;
        if radius == 0 || GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_LAYERED == 0 {
            return false;
        }
        let size = SIZE {
            cx: b.width.get(),
            cy: b.height.get(),
        };
        let (w, h) = (size.cx as usize, size.cy as usize);
        b.corners
            .prepare(w, h, radius.min(96).min(w / 2).min(h / 2));
        let pixels = std::slice::from_raw_parts_mut(b.pixels.as_ptr(), w * h);
        for (idx, a, saved) in &mut b.corners.edge {
            let p = pixels[*idx];
            *saved = p;
            let c = |s: u32| (((p >> s) & 255) * *a + 127) / 255;
            pixels[*idx] = (*a << 24) | (c(16) << 16) | (c(8) << 8) | c(0);
        }
        let blend = Gdi::BLENDFUNCTION {
            BlendOp: 0,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: 1,
        };
        // Reveal the staged panel atomically with the first antialiased frame.
        let first = windows_sys::w!("FDRFlow.FirstX");
        let x = GetPropW(hwnd, first) as usize;
        let mut bounds = windows_sys::Win32::Foundation::RECT::default();
        let mut dest = POINT { x: 0, y: 0 };
        let move_now = x != 0 && GetWindowRect(hwnd, &mut bounds) != 0;
        if move_now {
            dest.x = (x - 1) as i32;
            dest.y = bounds.top;
        }
        let ok = UpdateLayeredWindow(
            hwnd,
            null_mut(),
            if move_now { &dest } else { null() },
            &size,
            b.dc,
            &POINT { x: 0, y: 0 },
            0,
            &blend,
            ULW_ALPHA,
        );
        for &(i, _, p) in &b.corners.edge {
            pixels[i] = p;
        }
        if ok != 0 && move_now {
            RemovePropW(hwnd, first);
        }
        if ok == 0 {
            SetPropW(hwnd, windows_sys::w!("FDRFlow.LayerFailed"), 1usize as _);
            RemovePropW(hwnd, prop);
            let style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            SetWindowLongW(hwnd, GWL_EXSTYLE, (style & !WS_EX_LAYERED) as i32);
            Gdi::InvalidateRect(hwnd, null(), 0);
        }
        ok != 0
    }
}
