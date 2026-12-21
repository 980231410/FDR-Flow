//! Test only a child we launched, using the existing line protocol. No desktop
//! pointer motion, global keystrokes, real device access or user profile writes.
use anyhow::{Context, Result, bail, ensure};
use crossbeam_channel::{Receiver, bounded};
use flow_contracts::Profile;
use flow_control::session::{Action, Coordinator, preview_messages};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    mem::size_of,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    ptr::null_mut,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    Storage::Xps::PrintWindow,
    UI::{HiDpi::*, WindowsAndMessaging::*},
};
fn pause(ms: u64) {
    thread::sleep(Duration::from_millis(ms))
}
struct Search {
    pid: u32,
    hwnd: HWND,
}
unsafe extern "system" fn find(h: HWND, arg: LPARAM) -> i32 {
    let s = &mut *(arg as *mut Search);
    let mut pid = 0;
    let mut title = [0u16; 96];
    if GetWindowThreadProcessId(h, &mut pid) != 0 && pid == s.pid && IsWindowVisible(h) != 0 {
        let n = GetWindowTextW(h, title.as_mut_ptr(), 96);
        if n > 0 && String::from_utf16_lossy(&title[..n as usize]) == "FDR Flow" {
            s.hwnd = h;
            return 0;
        }
    }
    1
}
fn bounds(h: HWND) -> Result<[i32; 6]> {
    unsafe {
        let mut rc = RECT::default();
        ensure!(GetWindowRect(h, &mut rc) != 0, "cannot read preview bounds");
        let mut monitor = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as _,
            ..Default::default()
        };
        ensure!(
            GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut monitor) != 0,
            "cannot read preview working area"
        );
        let a = monitor.rcWork;
        Ok([
            rc.left,
            rc.top,
            rc.right - rc.left,
            rc.bottom - rc.top,
            (rc.left + rc.right - a.left - a.right) / 2,
            (rc.top + rc.bottom - a.top - a.bottom) / 2,
        ])
    }
}
fn screenshot(h: HWND, file: &Path) -> Result<()> {
    let (w, height, mut data) = unsafe {
        let mut r = RECT::default();
        ensure!(
            GetClientRect(h, &mut r) != 0 && r.right > 0 && r.bottom > 0,
            "cannot read client area"
        );
        let (w, height) = (r.right, r.bottom);
        ensure!(w <= 16384 && height <= 16384, "invalid client area");
        let mut pixels = vec![0u8; w as usize * height as usize * 4];
        let dc = GetDC(h);
        let mem = CreateCompatibleDC(dc);
        let bitmap = CreateCompatibleBitmap(dc, w, height);
        let last = SelectObject(mem, bitmap);
        let ok = PrintWindow(h, mem, 3);
        SelectObject(mem, last);
        let mut desc = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as _,
                biWidth: w,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let lines = GetDIBits(
            mem,
            bitmap,
            0,
            height as _,
            pixels.as_mut_ptr().cast(),
            &mut desc,
            DIB_RGB_COLORS,
        );
        DeleteObject(bitmap);
        DeleteDC(mem);
        ReleaseDC(h, dc);
        ensure!(ok != 0 && lines == height, "preview capture failed");
        (w as u32, height as u32, pixels)
    };
    for pixel in data.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 255
    }
    let mut encoder =
        png::Encoder::new(std::io::BufWriter::new(fs::File::create(file)?), w, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&data)?;
    Ok(())
}
struct Ui {
    child: Child,
    tx: ChildStdin,
    rx: Receiver<String>,
    state: Coordinator,
    h: HWND,
    dpi: u32,
    shots: Option<PathBuf>,
    initial: [i32; 6],
    visible_ms: u128,
}
impl Drop for Ui {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.write(&json!({"quit":true}));
            for _ in 0..100 {
                if self.child.try_wait().ok().flatten().is_some() {
                    return;
                }
                pause(20)
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
impl Ui {
    fn new(package: &Path, voice: bool, display: bool, shots: Option<PathBuf>) -> Result<Self> {
        let start = Instant::now();
        let mut child = Command::new(package.join("UI/FlowUI.exe"))
            .arg("--host")
            .current_dir(package)
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let tx = child.stdin.take().unwrap();
        let reader = BufReader::new(child.stdout.take().unwrap());
        let (send, rx) = bounded(64);
        thread::spawn(move || {
            for line in reader.lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        let mut profile = Profile::default();
        profile.speaker_mut(6).enabled = voice;
        if voice {
            let mic = profile.speaker_mut(6);
            mic.device = "synthetic".into();
            mic.device_name = "USB Test Microphone".into();
        }
        let mut test = Self {
            child,
            tx,
            rx,
            state: Coordinator::new(profile, true, String::new(), false),
            h: null_mut(),
            dpi: 96,
            shots,
            initial: [0; 6],
            visible_ms: 0,
        };
        let ready = test.read("ready")?;
        let mut intro = test.state.receive(&ready)?.reply.unwrap();
        if !display {
            intro["telemetryVersion"] = json!(0)
        }
        test.write(&intro)?;
        test.write(&json!({"scan":{"devices":[{"id":"usb","name":"USB Headphones","input":false,"virtual":false,"default":true},{"id":"hdmi","name":"HDMI","input":false,"virtual":false,"default":false}],
    "apps":[{"name":"sample.exe","label":"抖音","playing":true,"source":"fallback","target":"smart","exe":"sample.exe"}],
    "ports":[{"key":"mix:personal","id":"mic","enabled":true,"busy":false,"error":""}]}}))?;
        test.write(&preview_messages(&test.state.profile)[1])?;
        let mut search = Search {
            pid: test.child.id(),
            hwnd: null_mut(),
        };
        while search.hwnd.is_null() {
            unsafe {
                EnumWindows(Some(find), (&mut search as *mut Search) as _);
            }
            ensure!(
                test.child.try_wait()?.is_none() && start.elapsed() < Duration::from_secs(12),
                "preview did not appear"
            );
            if search.hwnd.is_null() {
                pause(10)
            }
        }
        test.h = search.hwnd;
        test.dpi = unsafe { GetDpiForWindow(test.h) }.max(96);
        test.initial = bounds(test.h)?;
        test.visible_ms = start.elapsed().as_millis();
        pause(480);
        Ok(test)
    }
    fn write(&mut self, m: &Value) -> Result<()> {
        writeln!(self.tx, "{m}")?;
        self.tx.flush()?;
        Ok(())
    }
    fn read(&self, expected: &str) -> Result<Value> {
        let data = self
            .rx
            .recv_timeout(Duration::from_secs(5))
            .with_context(|| format!("UI timeout waiting for {expected}"))?;
        let msg: Value = serde_json::from_str(&data)?;
        ensure!(
            msg["cmd"] == expected || expected == "state" && msg["cmd"] == "patch",
            "expected {expected}, got {}",
            msg["cmd"]
        );
        Ok(msg)
    }
    fn change(&mut self) -> Result<()> {
        let msg = self.read("state")?;
        let response = self.state.receive(&msg)?;
        ensure!(
            matches!(response.action, Action::Patch | Action::Replace),
            "UI edits ignored"
        );
        if let Some(v) = response.reply {
            self.write(&v)?
        }
        Ok(())
    }
    fn post(&self, msg: u32, w: usize, l: isize) -> Result<()> {
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(self.h, &mut pid);
        }
        ensure!(
            pid == self.child.id() && unsafe { PostMessageW(self.h, msg, w, l) } != 0,
            "window no longer belongs to test child"
        );
        Ok(())
    }
    fn point(&self, msg: u32, x: i32, y: i32, w: usize) -> Result<()> {
        let coord = |v: i32| (v * self.dpi as i32 + 48) / 96;
        let at = (coord(x) + 65536 * coord(y)) as isize;
        // Winit obtains button positions from the preceding motion event. Keep
        // it adjacent even when the real cursor moved outside our test window.
        if matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN) {
            self.post(WM_MOUSEMOVE, 0, at)?;
        }
        self.post(msg, w, at)?;
        pause(70);
        Ok(())
    }
    fn tap(&self, x: i32, y: i32) -> Result<()> {
        self.point(WM_MOUSEMOVE, x, y, 0)?;
        self.point(WM_LBUTTONDOWN, x, y, 1)?;
        self.point(WM_LBUTTONUP, x, y, 0)?;
        pause(95);
        Ok(())
    }
    fn edit(&mut self, x: i32, y: i32) -> Result<()> {
        self.tap(x, y)?;
        self.change()
            .with_context(|| format!("unexpected edit at {x},{y}"))
    }
    fn drag(&self, x: i32, y: i32, x2: i32, ys: &[i32]) -> Result<()> {
        self.point(WM_MOUSEMOVE, x, y, 0)?;
        self.point(WM_LBUTTONDOWN, x, y, 1)?;
        for py in ys {
            self.point(WM_MOUSEMOVE, x2, *py, 1)?
        }
        self.point(WM_LBUTTONUP, x2, *ys.last().unwrap(), 0)
    }
    fn shot(&self, name: &str) -> Result<()> {
        pause(160);
        if let Some(path) = &self.shots {
            fs::create_dir_all(path)?;
            screenshot(self.h, &path.join(format!("{name}.png")))?;
        }
        Ok(())
    }
    fn close(&mut self) -> Result<()> {
        self.post(WM_CLOSE, 0, 0)?;
        self.read("close")?;
        let until = Instant::now() + Duration::from_secs(5);
        while self.child.try_wait()?.is_none() {
            ensure!(Instant::now() < until, "UI shutdown timeout");
            pause(20)
        }
        ensure!(self.child.wait()?.success(), "UI failed on close");
        Ok(())
    }
    fn measure(&self, hold: u64) -> Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::ProcessStatus::{
            K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
        };
        pause(hold.saturating_sub(480).min(30000));
        let mut counters = PROCESS_MEMORY_COUNTERS_EX {
            cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as _,
            ..Default::default()
        };
        ensure!(
            unsafe {
                K32GetProcessMemoryInfo(
                    self.child.as_raw_handle(),
                    (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
                    counters.cb,
                )
            } != 0,
            "cannot read UI resource snapshot"
        );
        let end = bounds(self.h)?;
        println!(
            "{}",
            json!({"workingSet":counters.WorkingSetSize,"privateBytes":counters.PrivateUsage,"visibleMs":self.visible_ms,"initial":self.initial,"settled":end,"dpi":self.dpi})
        );
        ensure!(
            end == self.initial && end[4].abs() <= 1 && end[5].abs() <= 1,
            "first frame moved or not centered"
        );
        Ok(())
    }
    fn drag_rate(&mut self) -> Result<()> {
        // A reproducible 500 Hz pointer path, including non-flat filters and compensation.
        self.tap(33, 92)?;
        self.tap(515, 104)?;
        self.tap(414, 501)?;
        self.edit(411, 461)?;
        self.edit(1027, 500)?;
        ensure!(
            self.state.profile.speakers[6].bands.len() == 31,
            "31-band test setup"
        );
        self.point(WM_MOUSEMOVE, 704, 334, 0)?;
        self.point(WM_LBUTTONDOWN, 704, 334, 1)?;
        let dpi = self.dpi as i32;
        let coord = |v: i32| (v * dpi + 48) / 96;
        let pos = |x, y| (coord(x) + 65536 * coord(y)) as isize;
        let begin = Instant::now();
        let mut n = 0;
        let mut ingest = |ui: &mut Ui| -> Result<bool> {
            while !ui.rx.is_empty() {
                ui.change()?;
                n += 1;
                let b = ui.state.profile.speakers[6].bands[17];
                if b.gain > 8. && b.freq > 8000. {
                    return Ok(true);
                }
            }
            Ok(false)
        };
        for k in 0..300 {
            self.post(
                WM_MOUSEMOVE,
                1,
                pos(236 + (k * 17) % 770, 284 + (k * 13) % 100),
            )?;
            ingest(self)?;
            let at = begin + Duration::from_millis((k + 1) as u64 * 2);
            if let Some(delay) = at.checked_duration_since(Instant::now()) {
                thread::sleep(delay);
            }
        }
        let end = Instant::now();
        self.post(WM_MOUSEMOVE, 1, pos(1050, 253))?;
        self.post(WM_LBUTTONUP, 0, pos(1050, 253))?;
        while !ingest(self)? {
            ensure!(
                end.elapsed() < Duration::from_secs(8),
                "final drag position lost"
            );
            pause(1);
        }
        let tail = end.elapsed();
        println!(
            "drag: 300 moves in {} ms, {} updates, final position received {} ms after release",
            end.duration_since(begin).as_millis(),
            n,
            tail.as_millis()
        );
        self.shot("fast-drag")?;
        while !self.rx.is_empty() {
            self.change()?;
        }
        let b = self.state.profile.speakers[6].bands[17];
        ensure!(
            b.gain > 8. && b.freq > 8000.,
            "stale frame overwrote final position"
        );
        Ok(())
    }
    fn equalizer(&mut self) -> Result<()> {
        pause(230);
        self.tap(33, 92)?;
        self.tap(515, 104)?;
        self.shot("flat")?;
        self.edit(652, 287)?;
        ensure!(
            self.state.profile.speakers[6].bands.len() == 11,
            "create node"
        );
        self.shot("added")?;
        self.edit(214, 500)?;
        ensure!(
            self.state.profile.speakers[6].bands[10].kind == flow_contracts::Kind::HighShelf,
            "switch kind"
        );
        self.edit(1027, 500)?;
        ensure!(self.state.profile.speakers[6].auto_gain, "compensate");
        self.point(WM_MOUSEMOVE, 914, 199, 0)?;
        pause(250);
        self.shot("shelf")?;
        for _ in 0..3 {
            self.point(WM_MOUSEMOVE, 652, 287, 0)?;
            self.point(WM_MBUTTONDOWN, 652, 287, 16)?;
            for x in [405, 760, 955, 290, 652] {
                self.point(WM_MOUSEMOVE, x, 287, 16)?;
            }
            self.point(WM_MBUTTONUP, 652, 287, 0)?;
            let mut ended = false;
            for _ in 0..50 {
                let m = self.read("audition")?;
                if self.state.receive(&m)?.action == Action::Audition(None) {
                    ended = true;
                    break;
                }
            }
            ensure!(ended, "missing audition release");
        }
        self.point(WM_MOUSEMOVE, 914, 199, 0)?;
        pause(250);
        self.shot("restored")?;
        if let Some(dir) = &self.shots {
            ensure!(
                fs::read(dir.join("shelf.png"))? == fs::read(dir.join("restored.png"))?,
                "unexpected residual pixels after three full sweeps"
            );
        }
        self.point(WM_MOUSEMOVE, 652, 287, 0)?;
        self.shot("edit")?;
        self.point(WM_MBUTTONDOWN, 652, 287, 16)?;
        self.shot("audition")?;
        self.point(WM_MOUSEMOVE, 680, 287, 16)?;
        self.point(WM_MOUSEWHEEL, 680, 287, (120 << 16) | 16)?;
        self.shot("sweep")?;
        self.point(WM_MBUTTONUP, 680, 287, 0)?;
        let mut started = false;
        let mut wheeled = false;
        for _ in 0..40 {
            let msg = self.read("audition")?;
            let action = self.state.receive(&msg)?.action;
            if let Action::Audition(Some(a)) = action {
                started = true;
                wheeled |= a.q() > 1.15;
            } else if matches!(action, Action::Audition(None)) {
                break;
            }
        }
        ensure!(started && wheeled, "no band audition/wheel");
        self.change()?;
        ensure!(
            self.state.profile.speakers[6].bands[10].q > 1.15,
            "wheel final commit"
        );
        // Keep each synthetic click together. Sleeping with capture held lets
        // Windows insert desktop pointer movement into a click in the preview.
        let scaled = |v: i32| (v * self.dpi as i32 + 48) / 96;
        let at = (scaled(652) + 65536 * scaled(287)) as isize;
        self.point(WM_MOUSEMOVE, 650, 287, 0)?;
        for _ in 0..2 {
            self.post(WM_MOUSEMOVE, 0, at)?;
            self.post(WM_LBUTTONDOWN, 1, at)?;
            self.post(WM_LBUTTONUP, 0, at)?;
            pause(85);
        }
        self.shot("disabled")?;
        self.change()?;
        ensure!(
            !self.state.profile.speakers[6].bands[10].enabled,
            "double click"
        );
        self.point(WM_MOUSEMOVE, 650, 287, 0)?;
        self.post(WM_MOUSEMOVE, 0, at)?;
        self.post(WM_RBUTTONDOWN, 2, at)?;
        self.post(WM_RBUTTONUP, 0, at)?;
        pause(85);
        self.change()?;
        ensure!(self.state.profile.speakers[6].bands.len() == 10, "delete");
        self.tap(414, 501)?;
        self.shot("layouts")?;
        self.edit(411, 461)?;
        ensure!(self.state.profile.speakers[6].bands.len() == 31, "31 bands");
        self.shot("full")?;
        self.drag(704, 334, 911, &[302, 265, 329, 380, 280])?;
        self.point(WM_MOUSEMOVE, 914, 199, 0)?;
        pause(270);
        while !self.rx.is_empty() {
            self.change()?;
        }
        let moved = &self.state.profile.speakers[6].bands;
        ensure!(
            moved[17].freq > moved[20].freq && moved[17].gain > 5.,
            "node did not cross"
        );
        self.shot("crossing")?;
        let old = self.state.profile.speakers[6].bands.clone();
        self.edit(1085, 179)?;
        let flat = &self.state.profile.speakers[6].bands;
        ensure!(
            flat.len() == 31 && flat[17].freq == old[17].freq && flat[17].gain == 0.,
            "left click must preserve custom centers"
        );
        self.point(WM_MOUSEMOVE, 171, 334, 0)?;
        self.point(WM_RBUTTONDOWN, 171, 334, 2)?;
        self.point(WM_RBUTTONUP, 171, 334, 0)?;
        self.change()?;
        ensure!(
            self.state.profile.speakers[6].bands.len() == 30
                && self.state.profile.speakers[6].eq_layout == 31,
            "deletion changed layout"
        );
        self.point(WM_MOUSEMOVE, 1085, 179, 0)?;
        self.point(WM_RBUTTONDOWN, 1085, 179, 2)?;
        self.point(WM_RBUTTONUP, 1085, 179, 0)?;
        self.change()?;
        let row = &self.state.profile.speakers[6];
        ensure!(
            row.bands.len() == 31 && row.bands[17].freq == 1000. && row.auto_gain && row.eq,
            "reset EQ to defaults"
        );
        self.shot("reset")?;
        self.tap(1005, 179)?;
        self.shot("catalog-mic")?;
        self.tap(55, 98)?;
        ensure!(
            self.rx.is_empty(),
            "opening and dismissing the library modified EQ"
        );
        self.tap(1044, 179)?;
        self.shot("files")?;
        self.tap(592, 161)?;
        Ok(())
    }
    fn library(&mut self) -> Result<()> {
        self.tap(33, 92)?;
        self.edit(1027, 500)?;
        self.tap(1005, 179)?;
        self.shot("library")?;
        for (x, y) in [
            (479, 206),
            (687, 206),
            (767, 206),
            (605, 206),
            (947, 206),
            (610, 206),
            (340, 332),
            (821, 336),
        ] {
            self.point(WM_MOUSEMOVE, x, y, 0)?;
        }
        self.shot("repaint")?;
        self.tap(933, 207)?;
        self.shot("special")?;
        self.tap(279, 265)?;
        pause(2200);
        self.shot("special-preview")?;
        ensure!(self.rx.is_empty(), "preview changed audio");
        self.edit(924, 621)?;
        let special = self.state.profile.speakers[0].stars[0]
            .clone()
            .context("special preset failed to save")?;
        ensure!(
            special.rack.is_none() && self.state.profile.speakers[0].eq,
            "special curve not applied"
        );
        self.shot("special-applied")?;
        self.tap(1129, 179)?;
        self.change()?;
        ensure!(
            self.state.profile.speakers[0]
                .stars
                .iter()
                .all(Option::is_none),
            "special favourite not removed"
        );
        self.tap(1005, 179)?;
        self.tap(743, 207)?;
        self.shot("bonus")?;
        self.tap(811, 207)?;
        self.tap(278, 264)?;
        pause(1800);
        self.shot("first-curve")?;
        self.tap(278, 320)?;
        self.shot("switch-curve")?;
        pause(1700);
        self.point(WM_MOUSEMOVE, 530, 220, 0)?;
        self.shot("library-preview")?;
        ensure!(self.rx.is_empty(), "preview altered the active audio");
        self.edit(924, 621)?;
        let p = &self.state.profile.speakers[0];
        ensure!(
            p.eq && !p.auto_gain
                && p.bands != flow_contracts::flat()
                && !p.smart_volume
                && p.rack.effective() != [0; 5],
            "full FxSound preset was not applied"
        );
        ensure!(
            p.stars.iter().flatten().count() == 1
                && p.stars[0].as_ref().is_some_and(|x| !x.name.is_empty()
                    && x.bands == p.bands
                    && x.auto_gain == p.auto_gain
                    && x.rack == Some(p.rack)),
            "import was not saved to first free slot"
        );
        self.shot("applied")?;
        let selected = p.stars[0].clone();
        let active = p.bands.clone();
        self.edit(244, 588)?;
        self.shot("strength-active")?;
        ensure!(
            self.state.profile.speakers[0].rack.intensity == 5
                && self.state.profile.speakers[0].stars[0] == selected,
            "changing intensity modified the saved slot"
        );
        self.edit(314, 588)?;
        self.shot("strength-restored")?;
        ensure!(
            self.state.profile.speakers[0].rack.intensity == 10,
            "intensity restore"
        );
        self.point(WM_MOUSEMOVE, 270, 179, 0)?;
        self.point(WM_LBUTTONDOWN, 270, 179, 1)?;
        for x in [277, 353, 460, 560, 690, 818, 916] {
            self.point(WM_MOUSEMOVE, x, 179, 1)?;
        }
        self.shot("moving")?;
        self.point(WM_LBUTTONUP, 916, 179, 0)?;
        self.change()?;
        let p = &self.state.profile.speakers[0];
        ensure!(
            p.stars[0].is_none() && p.stars[9] == selected && p.bands == active,
            "drag should only move the favourite"
        );
        self.shot("moved")?;
        let effects = p.rack;
        self.edit(684, 588)?;
        self.tap(1005, 179)?;
        self.tap(811, 207)?;
        self.tap(262, 376)?;
        pause(2000);
        self.shot("official-bonus")?;
        self.edit(778, 621)?;
        let p = &self.state.profile.speakers[0];
        ensure!(
            p.rack.intensity == effects.intensity
                && p.rack.effective() == [0; 5]
                && p.smart_volume
                && p.bands != active
                && p.stars[0].as_ref().is_some_and(|s| s.rack.is_none()),
            "curve did not clear enhancements or changed smart volume"
        );
        self.tap(1044, 179)?;
        self.shot("import-menu")?;
        self.tap(978, 280)?;
        self.shot("gg-link")?;
        self.tap(106, 164)?;
        ensure!(self.rx.is_empty(), "cancelled link import changed audio");
        Ok(())
    }
    fn volume(&mut self) -> Result<()> {
        self.tap(33, 92)?;
        self.shot("app-volume-default")?;
        let row = &self.state.profile.speakers[0];
        ensure!(
            row.rack == flow_contracts::Rack::default() && !row.smart_volume,
            "unexpected defaults"
        );
        self.tap(519, 588)?;
        ensure!(self.rx.is_empty(), "disabled EQ allowed enhancements");
        self.edit(140, 179)?;
        for (x, y) in [
            (246, 588),
            (519, 588),
            (254, 638),
            (490, 638),
            (267, 688),
            (529, 688),
        ] {
            self.edit(x, y)?;
        }
        self.edit(684, 588)?;
        self.edit(980, 641)?;
        let row = &self.state.profile.speakers[0];
        let current = row.rack;
        ensure!(
            current.intensity < 10
                && current.intensity >= 1
                && current.effective().iter().all(|v| *v > 0)
                && row.fx
                && row.eq
                && row.smart_volume
                && (65..=80).contains(&row.smart_strength)
                && row.volume == 100,
            "six effects {:?}",
            current
        );
        self.point(WM_MOUSEMOVE, 615, 700, 0)?;
        self.shot("app-volume-enabled")?;
        self.edit(140, 179)?;
        self.shot("eq-off")?;
        self.tap(515, 588)?;
        self.tap(245, 638)?;
        self.tap(245, 688)?;
        ensure!(
            self.rx.is_empty()
                && !self.state.profile.speakers[0].eq
                && self.state.profile.speakers[0].smart_volume
                && self.state.profile.speakers[0].rack == current,
            "bypass lost stored amounts or disabled smart volume"
        );
        self.edit(140, 179)?;
        self.shot("eq-restored")?;
        self.tap(222, 104)?;
        self.edit(684, 588)?;
        ensure!(
            self.state.profile.speakers[1].smart_volume
                && self.state.profile.speakers[1].rack == Default::default(),
            "independent channel"
        );
        self.tap(145, 104)?;
        ensure!(
            self.state.profile.speakers[0].rack == current,
            "rack retained"
        );
        self.edit(440, 588)?;
        ensure!(
            self.state.profile.speakers[0].rack.effective()[0] == 0,
            "zero disables clarity"
        );
        self.tap(520, 104)?;
        self.shot("volume-mic")?;
        self.edit(684, 588)?;
        self.edit(1069, 688)?;
        for t in [-47, -24] {
            self.write(&json!({"levels":{"thresholds":[-36,-36,-36,-36,-36,-36,t,-36]}}))?;
            self.shot(&format!("gate{t}"))?;
        }
        let mic = &self.state.profile.speakers[6];
        ensure!(
            mic.gate && mic.auto && mic.threshold == -36,
            "auto overwrote manual threshold"
        );
        self.edit(1069, 688)?;
        self.shot("gate-manual")?;
        ensure!(
            self.state.profile.speakers[6].rack == Default::default()
                && !self.state.profile.speakers[6].smart_volume,
            "mic unaffected"
        );
        Ok(())
    }
    fn voice(&mut self) -> Result<()> {
        self.tap(33, 92)?;
        self.shot("app-eq")?;
        self.tap(515, 104)?;
        self.shot("voice-modes")?;
        for (x, mode) in [(555, "quality"), (485, "performance")] {
            self.edit(x, 588)?;
            let p = &self.state.profile.speakers[6];
            ensure!(
                p.denoise_mode == mode && !p.ai,
                "changing quality toggled AI"
            );
        }
        self.edit(142, 588)?;
        ensure!(self.state.profile.speakers[6].ai, "AI control");
        Ok(())
    }
    fn display(&mut self) -> Result<()> {
        let verify = |s: &Self, v: bool, p: bool| -> Result<()> {
            let msg = s.read("display")?;
            ensure!(
                msg["visible"] == v && msg["peaks"] == p,
                "subscription {msg}"
            );
            Ok(())
        };
        verify(self, true, true)?;
        self.tap(33, 92)?;
        verify(self, true, false)?;
        self.tap(33, 43)?;
        verify(self, true, true)?;
        self.post(WM_SYSCOMMAND, SC_MINIMIZE as _, 0)?;
        verify(self, false, false)?;
        self.post(WM_SYSCOMMAND, SC_RESTORE as _, 0)?;
        verify(self, true, true)
    }
    fn controls(&mut self) -> Result<()> {
        self.shot("matrix")?;
        self.edit(190, 245)?;
        ensure!(
            (15..=24).contains(&self.state.profile.speakers[0].volume),
            "game fader"
        );
        self.edit(953, 216)?;
        ensure!(
            self.state.profile.speakers[0]
                .sends
                .get("stream")
                .is_some_and(|v| v.volume == 100),
            "missing Stream connection"
        );
        self.edit(753, 263)?;
        ensure!(
            self.state.profile.speakers[0].sends["personal"].expanded,
            "stereo expand"
        );
        self.edit(555, 196)?;
        self.edit(640, 260)?;
        self.edit(601, 228)?;
        let old = self.state.profile.speakers[0].sends["personal"];
        ensure!(
            (18..=27).contains(&old.left)
                && (69..=79).contains(&old.right)
                && (45..=55).contains(&old.volume)
                && self.state.profile.speakers[0].sends["stream"].volume == 100,
            "independent L/R {old:?}"
        );
        self.shot("stereo")?;
        self.edit(753, 263)?;
        let collapsed = self.state.profile.speakers[0].sends["personal"];
        ensure!(
            !collapsed.expanded && old.left == collapsed.left && old.right == collapsed.right,
            "collapsed balance"
        );
        self.shot("lr-collapsed")?;
        for value in [true, false] {
            self.tap(494, 226)?;
            self.shot(if value { "muted" } else { "unmuted" })?;
            self.change()
                .with_context(|| format!("send mute {value}"))?;
            ensure!(
                self.state.profile.speakers[0].sends["personal"].mute == value,
                "mute control"
            )
        }
        self.edit(1076, 194)?;
        ensure!(
            !self.state.profile.speakers[0].sends.contains_key("stream"),
            "remove connection"
        );
        self.edit(1072, 124)?;
        ensure!(self.state.profile.listen == "stream", "listen button");
        self.edit(421, 254)?;
        ensure!(self.state.profile.speakers[0].fx, "bypass");
        self.tap(245, 123)?;
        self.drag(245, 123, 229, &[139, 170, 211, 260, 310, 343])?;
        self.change()?;
        ensure!(
            self.state
                .profile
                .rule_edits
                .get("sample.exe")
                .is_some_and(|v| v == "chat"),
            "drag assignment"
        );
        self.tap(419, 326)?;
        self.read("inventory")?;
        self.tap(825, 276)?;
        self.shot("channel")?;
        self.edit(826, 352)?;
        ensure!(
            self.state
                .profile
                .rule_edits
                .get("sample.exe")
                .is_some_and(|v| v == "game"),
            "reassign"
        );
        self.tap(94, 54)?;
        self.tap(423, 123)?;
        self.read("inventory")?;
        for (y, dst) in [(285, "physical:usb"), (219, "monitor")] {
            self.tap(791, 177)?;
            self.shot("direct")?;
            self.edit(807, y)?;
            ensure!(self.state.profile.fallback == dst, "direct output");
        }
        self.tap(94, 54)?;
        self.tap(1015, 44)?;
        self.tap(1140, 96)?;
        self.drag(370, 312, 370, &[320, 330, 344, 358, 374])?;
        self.change()?;
        ensure!(
            self.state
                .profile
                .priority
                .first()
                .is_some_and(|v| v == "hdmi"),
            "Smart Switch order"
        );
        self.tap(94, 54)?;
        self.tap(33, 92)?;
        self.tap(200, 179)?;
        self.edit(140, 179)?;
        ensure!(self.state.profile.speakers[0].eq, "EQ");
        self.shot("eq")?;
        self.tap(773, 179)?;
        self.edit(735, 419)?;
        ensure!(
            self.state.profile.speakers[0].stars[7]
                .as_ref()
                .is_some_and(|v| v.name == "预设 8"),
            "preset 8"
        );
        self.point(WM_MOUSEMOVE, 773, 179, 0)?;
        self.point(WM_RBUTTONDOWN, 773, 179, 2)?;
        self.point(WM_RBUTTONUP, 773, 179, 0)?;
        self.edit(780, 254)?;
        ensure!(
            self.state.profile.speakers[0].stars[7].is_none(),
            "remove preset 8"
        );
        self.tap(33, 690)?;
        self.shot("about")?;
        self.tap(600, 520)?;
        self.tap(33, 740)?;
        for v in [true, false] {
            self.tap(1127, 638)?;
            let msg = self.read("autoStart")?;
            ensure!(msg["enabled"] == v, "startup");
            self.write(&json!({"autoStart":v}))?;
            pause(100)
        }
        self.tap(960, 218)?;
        self.edit(925, 328)?;
        ensure!(
            self.state.profile.windows_output == "usb",
            "Windows physical output"
        );
        let rev = self.state.profile.default_revision;
        self.tap(960, 218)?;
        self.edit(925, 328)?;
        ensure!(
            self.state.profile.default_revision > rev,
            "explicit reapply"
        );
        self.tap(960, 218)?;
        self.edit(925, 260)?;
        ensure!(
            self.state.profile.windows_output == "monitor",
            "follow monitor"
        );
        self.tap(947, 286)?;
        self.edit(936, 329)?;
        ensure!(
            self.state.profile.windows_input == "mix:personal",
            "virtual input"
        );
        self.tap(358, 106)?;
        for (x, profile) in [(252, "low"), (355, "balanced"), (450, "stable")] {
            self.edit(x, 166)?;
            ensure!(
                self.state.profile.buffers.profile == profile,
                "buffer profile"
            )
        }
        self.shot("buffers")?;
        for (i, key) in ["app", "capture", "mic", "monitor", "recording", "playback"]
            .into_iter()
            .enumerate()
        {
            let y = 231 + 66 * i as i32;
            self.edit(1092, y)?;
            ensure!(
                serde_json::to_value(&self.state.profile.buffers)?[key]["auto"] == false,
                "manual {key}"
            );
            self.tap(975, y)?;
            self.edit(975, y + 109)?;
            let ms = if i == 5 { 15 } else { 30 };
            ensure!(
                serde_json::to_value(&self.state.profile.buffers)?[key]["ms"] == ms,
                "value {key}"
            );
            self.edit(1092, y)?;
            let b = serde_json::to_value(&self.state.profile.buffers)?;
            ensure!(b[key]["auto"] == true && b[key]["ms"] == ms, "toggle {key}")
        }
        self.edit(1110, 166)?;
        ensure!(
            self.state.profile.buffers == Default::default(),
            "buffer reset"
        );
        self.tap(259, 105)?;
        self.shot("system")?;
        Ok(())
    }
}
pub fn check(
    package: &Path,
    mode: &str,
    shots: Option<PathBuf>,
    runs: usize,
    hold_ms: u64,
) -> Result<()> {
    ensure!((1..=20).contains(&runs), "run count");
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    for _ in 0..runs {
        let mut ui = Ui::new(
            package,
            matches!(
                mode,
                "voice" | "equalizer" | "eq-drag" | "volume" | "library"
            ),
            mode == "display",
            shots.clone(),
        )?;
        match mode {
            "equalizer" => ui.equalizer()?,
            "eq-drag" => ui.drag_rate()?,
            "controls" => ui.controls()?,
            "display" => ui.display()?,
            "voice" => ui.voice()?,
            "volume" => ui.volume()?,
            "library" => ui.library()?,
            "measure" => ui.measure(hold_ms)?,
            _ => bail!("unknown scenario"),
        }
        ui.close()?;
    }
    println!("PASS isolated Slint {mode}, {runs} launch(es)");
    Ok(())
}
