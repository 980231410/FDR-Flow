use crate::ui::Ui;
use anyhow::{bail, Result};
use crossbeam_channel::{bounded, Receiver, TryRecvError};
use flow_app::{
    engine::{Engine, Launch, View},
    log::Log,
};
use flow_contracts::Profile;
use flow_control::{
    catalog::{AppInfo, Catalog},
    session::{Action, Coordinator},
    store::{Store, Writer},
};
use flow_win::{
    autostart, driver,
    instance::Listener,
    inventory, now,
    shell::{self, Tray},
};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

pub struct Options {
    pub root: PathBuf,
    pub folder: PathBuf,
    pub state: Profile,
    pub warning: String,
    pub store: Store,
    pub log: Log,
    pub tray_only: bool,
    pub scope: Option<u32>,
}
struct Desktop {
    root: PathBuf,
    folder: PathBuf,
    scope: Option<u32>,
    catalog: Arc<Catalog>,
    log: Log,
    tray: Tray,
    server: Listener,
    engine: Option<Engine>,
    ui: Option<Ui>,
    coordinator: Coordinator,
    writer: Writer,
    inventory: Option<Receiver<Vec<AppInfo>>>,
    cache: Option<Vec<AppInfo>>,
    refresh_after: u64,
    asked: bool,
    closing: bool,
    quitting: bool,
    updating: bool,
    show_after_close: bool,
    open_requested: bool,
    compact_requested: bool,
    shortcut_error: String,
    pending_check: Option<Receiver<driver::Status>>,
    last_scan: u64,
    last_levels: u64,
    last_peaks: [f32; 16],
    next_peaks: u64,
    next_view: u64,
    next_tip: u64,
    last_tip: String,
    result: i32,
    handshake_deadline: u64,
}
pub fn run(o: Options) -> Result<i32> {
    let catalog = Arc::new(Catalog::load(&o.root.join("Rules"))?);
    let active = o.scope.is_none() && autostart::enabled(&o.root);
    let mut app = Desktop {
        tray: Tray::create()?,
        server: Listener::new()?,
        root: o.root,
        folder: o.folder,
        scope: o.scope,
        catalog,
        log: o.log,
        engine: None,
        ui: None,
        coordinator: Coordinator::new(o.state, false, o.warning, active),
        writer: Writer::start(o.store)?,
        inventory: None,
        cache: None,
        refresh_after: 0,
        asked: false,
        closing: false,
        quitting: false,
        updating: false,
        show_after_close: false,
        open_requested: !o.tray_only,
        compact_requested: false,
        shortcut_error: String::new(),
        pending_check: None,
        last_scan: 0,
        last_levels: 0,
        last_peaks: [-1.; 16],
        next_peaks: 0,
        next_view: 0,
        next_tip: 0,
        last_tip: String::new(),
        result: 0,
        handshake_deadline: 0,
    };
    if app.scope.is_none() {
        if let Err(e) = app.tray.hotkey(app.coordinator.profile.compact_hotkey) {
            app.shortcut_error = e.to_string();
            app.log
                .event("hotkey", "unavailable", "", &app.shortcut_error);
        }
    }
    let result = app.event_loop(o.tray_only);
    if let Err(err) = &result {
        app.log.event("desktop", "failed", "", format!("{err:#}"));
    }
    app.shutdown();
    result?;
    Ok(app.result)
}
impl Desktop {
    fn start_engine(&mut self) -> Result<()> {
        if self.engine.is_none() {
            self.engine = Some(Engine::start(Launch {
                root: self.root.clone(),
                folder: self.folder.clone(),
                state: self.coordinator.profile.clone(),
                visible: self.coordinator.ready,
                scope: self.scope,
                log: self.log.clone(),
                catalog: self.catalog.clone(),
            })?);
        }
        Ok(())
    }
    fn start_check(&mut self) -> Result<()> {
        if self.pending_check.is_some() {
            return Ok(());
        }
        self.tray.tip("FDR Flow · 正在检查 USB/IP");
        let (tx, rx) = bounded(1);
        thread::Builder::new()
            .name("Flow driver probe".into())
            .spawn(move || {
                let _ = tx.send(driver::inspect(3500));
            })?;
        self.pending_check = Some(rx);
        Ok(())
    }
    fn launch(&mut self) -> Result<()> {
        if self.quitting {
            return Ok(());
        }
        if self.closing {
            self.show_after_close = true;
            return Ok(());
        }
        if let Some(ui) = &mut self.ui {
            ui.send(&if self.compact_requested {
                json!({"compact":true})
            } else {
                json!({"show":true})
            })?;
            return Ok(());
        }
        self.ui = Some(Ui::open(
            &self.root,
            self.scope.is_none(),
            self.compact_requested,
        )?);
        self.handshake_deadline = now() + 12000;
        self.coordinator.disconnected();
        self.asked = false;
        self.last_scan = 0;
        self.last_levels = 0;
        Ok(())
    }
    fn show(&mut self, compact: bool) -> Result<()> {
        self.compact_requested = compact;
        if self.engine.is_some() {
            return self.launch();
        }
        self.open_requested = true;
        self.start_check()
    }
    fn check_driver(&mut self) -> Result<()> {
        let Some(rx) = &self.pending_check else {
            return Ok(());
        };
        let status = match rx.try_recv() {
            Ok(v) => v,
            Err(TryRecvError::Empty) => return Ok(()),
            Err(TryRecvError::Disconnected) => driver::Status::QueryFailed,
        };
        self.pending_check = None;
        if status == driver::Status::Ready {
            self.tray.tip("FDR Flow");
            if self.open_requested {
                self.launch()?
            } else {
                self.start_engine()?
            }
        } else {
            self.tray.tip("FDR Flow · 等待驱动，双击处理");
            if self.open_requested {
                if shell::alert(status.message(), true) {
                    self.start_check()?
                } else {
                    self.open_requested = false
                }
            }
        }
        Ok(())
    }
    fn script(&mut self, args: Vec<String>) -> Result<()> {
        if self.quitting {
            bail!("程序正在退出")
        }
        if args.is_empty() {
            return self.show(false);
        }
        if args == ["--exit-for-update"] {
            self.updating = true;
            self.quitting = true;
            return Ok(());
        }
        let reply = self.coordinator.script(&args)?;
        self.publish(true);
        self.send_if_ready(&reply);
        Ok(())
    }
    fn publish(&mut self, immediate: bool) {
        let profile = self.coordinator.profile.clone();
        if let Some(engine) = &self.engine {
            engine.set(profile.clone())
        }
        self.writer.queue(profile, immediate)
    }
    fn send(&mut self, data: &Value) -> Result<()> {
        if let Some(ui) = &mut self.ui {
            ui.send(data)?
        }
        Ok(())
    }
    fn send_inventory(&mut self) -> Result<()> {
        if !self.asked || self.closing || !self.coordinator.ready {
            return Ok(());
        }
        let Some(apps) = self.cache.as_mut() else {
            return Ok(());
        };
        self.catalog.inventory(&self.coordinator.profile, apps);
        let msg = json!({"inventory":apps});
        self.send(&msg)
    }
    fn inventory(&mut self) -> Result<()> {
        self.asked = true;
        self.send_inventory()?;
        if self.inventory.is_some() || now() < self.refresh_after {
            return Ok(());
        }
        let cat = self.catalog.clone();
        let (tx, rx) = bounded(1);
        thread::Builder::new()
            .name("Flow application inventory".into())
            .spawn(move || {
                let _ = tx.send(inventory::scan(&cat));
            })?;
        self.inventory = Some(rx);
        Ok(())
    }
    fn receive(&mut self, bytes: &[u8]) -> Result<()> {
        let msg: Value = serde_json::from_slice(bytes)?;
        if self.quitting
            && !matches!(
                msg["cmd"].as_str(),
                Some("state" | "patch" | "close" | "quit")
            )
        {
            return Ok(());
        }
        let previous = self.coordinator.profile.compact_hotkey;
        let r = self.coordinator.receive(&msg)?;
        if r.action == Action::Replace
            && self.scope.is_none()
            && (previous != self.coordinator.profile.compact_hotkey || msg["applyHotkey"] == true)
        {
            let next = self.coordinator.profile.compact_hotkey;
            self.shortcut_error = match self.tray.hotkey(next) {
                Ok(()) => String::new(),
                Err(e) => {
                    Arc::make_mut(&mut self.coordinator.profile).compact_hotkey = previous;
                    e.to_string()
                }
            };
            self.send(&json!({"compactHotkey":self.coordinator.profile.compact_hotkey,"shortcutStatus":self.shortcut_error}))?;
        }
        // A closed stdin must not discard a valid edit already accepted from stdout.
        if matches!(r.action, Action::Patch | Action::Replace) {
            self.publish(false);
        }
        if let Some(reply) = r.reply {
            self.send(&reply)?
        }
        match r.action {
            Action::Ready => {
                self.start_engine()?;
                if !self.shortcut_error.is_empty() {
                    self.send(&json!({"shortcutStatus":self.shortcut_error}))?;
                }
                self.engine.as_ref().unwrap().visible(true);
                self.last_peaks = [-1.; 16];
                self.pulse(true)?;
            }
            Action::Display { refresh } => {
                if let Some(e) = &self.engine {
                    e.visible(self.coordinator.visible)
                }
                if self.coordinator.peaks {
                    self.last_peaks.fill(-1.)
                }
                if refresh {
                    self.pulse(true)?
                }
            }
            Action::Patch | Action::Replace => (),
            Action::Audition(target) => {
                if let Some(e) = &self.engine {
                    e.audition(target);
                }
            }
            Action::Retry(key) => {
                if let Some(e) = &self.engine {
                    e.retry(&key)
                }
            }
            Action::AutoStart(on) => {
                if self.scope.is_none() {
                    autostart::set(&self.root, on)?;
                }
                self.coordinator.auto_start = on;
                self.send(&json!({"autoStart":on}))?
            }
            Action::Inventory => self.inventory()?,
            Action::Browse => {
                if let Some(path) = self.tray.browse() {
                    let exe = inventory::entry(&self.catalog, &path.to_string_lossy());
                    self.send(&json!({"extra":exe}))?
                }
            }
            Action::Close(_) => {
                self.closing = true;
                if let Some(e) = &self.engine {
                    e.visible(false)
                }
                if msg["panelOnly"] != true && !self.coordinator.profile.close_to_tray {
                    self.quitting = true
                }
            }
            Action::Quit => {
                self.quitting = true;
                self.closing = true;
            }
            Action::None => (),
        }
        Ok(())
    }
    fn refresh_tip(&mut self, view: &View) {
        let text = if view.scan.ports.iter().any(|p| !p.error.is_empty()) {
            "FDR Flow · 设备异常，打开设置查看"
        } else if view.scan.ports.len() < 14 || view.scan.ports.iter().any(|p| p.busy) {
            "FDR Flow · 正在连接设备"
        } else {
            "FDR Flow"
        };
        if self.last_tip != text {
            self.tray.tip(text);
            self.last_tip = text.into()
        }
    }
    fn pulse(&mut self, force: bool) -> Result<()> {
        let time = now();
        let send = self.coordinator.visible
            && self.coordinator.ready
            && !self.closing
            && self.ui.as_ref().is_some_and(|ui| ui.can_refresh());
        if !force && time < self.next_tip && (!send || time < self.next_peaks) {
            return Ok(());
        }
        let Some(engine) = &self.engine else {
            return Ok(());
        };
        let view = engine.view();
        if force || time >= self.next_tip {
            self.next_tip = time + 900;
            self.refresh_tip(&view)
        }
        if !send && !force {
            return Ok(());
        }
        if time >= self.next_peaks
            && !force
            && self.coordinator.peaks
            && self.last_peaks != view.meter.peaks
        {
            self.last_peaks = view.meter.peaks;
            self.send(&json!({"peaks":self.last_peaks}))?
        }
        self.next_peaks = time + 48;
        if force || time >= self.next_view {
            self.next_view = time + 185;
            if force || view.revision != self.last_scan {
                self.send(&json!({"scan":&*view.scan,"error":&*view.error}))?;
                self.last_scan = view.revision;
            }
            let mut levels = view.meter.levels;
            if levels.details.sample_ms == 0 {
                levels.thresholds =
                    std::array::from_fn(|i| self.coordinator.profile.speakers[i].threshold);
                levels.details.unit = "ms";
            }
            if force || self.last_levels != levels.details.sample_ms {
                self.send(&json!({"levels":levels}))?;
                self.last_levels = levels.details.sample_ms;
            }
        }
        Ok(())
    }
    fn ui_events(&mut self) -> Result<()> {
        for _ in 0..64 {
            let Some(ui) = self.ui.as_mut() else { break };
            let next = ui.events.try_recv();
            let ended = matches!(next, Err(TryRecvError::Disconnected));
            match next {
                Ok(bytes) => {
                    if let Err(e) = self.receive(&bytes) {
                        let result = self.coordinator.error(&format!("{e:#}"));
                        self.send(&result)?
                    }
                }
                // Drain the reader through EOF, including the final close and patch, even if the process has already exited.
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => (),
            }
            if self.closing || ended {
                let Some(mut old) = self.ui.take() else { break };
                let ok = self.coordinator.ready;
                let expected = self.closing;
                self.closing = false;
                self.coordinator.disconnected();
                if let Some(engine) = &self.engine {
                    engine.visible(false)
                }
                if !expected {
                    old.disconnect()
                }
                let _ = old.wait_close(Duration::from_secs(2));
                if !ok && !self.quitting {
                    bail!("界面未启动，请检查 UI 文件夹")
                }
                if !expected && !self.quitting {
                    self.tray
                        .balloon("界面意外退出，混音继续运行。双击托盘图标可重新打开。")
                }
                if self.show_after_close && !self.quitting {
                    self.show_after_close = false;
                    self.launch()?
                }
                break;
            }
        }
        Ok(())
    }
    fn lost_ui(&mut self, err: &anyhow::Error) {
        self.log.event("ui", "failed", "", format!("{err:#}"));
        self.ui.take();
        self.coordinator.disconnected();
        self.closing = false;
        if let Some(engine) = &self.engine {
            engine.visible(false)
        }
        if !self.quitting {
            self.tray
                .balloon("界面已断开，混音仍在运行。双击托盘图标可重新打开。")
        }
    }
    fn send_if_ready(&mut self, msg: &Value) {
        if self.coordinator.ready && !self.closing {
            if let Err(e) = self.send(msg) {
                self.lost_ui(&e)
            }
        }
    }
    fn event_loop(&mut self, tray_only: bool) -> Result<()> {
        self.open_requested = !tray_only;
        self.start_check()?;
        while !self.quitting {
            let delay = if self.ui.is_some() || self.pending_check.is_some() {
                15
            } else {
                200
            };
            let events = self.tray.pump(delay);
            if events.exit {
                break;
            }
            if events.show || events.compact || events.toggle {
                let result = if events.toggle && !self.closing && self.ui.is_some() {
                    self.send(&json!({"compact":true,"toggle":true}))
                } else {
                    self.show(events.compact || events.toggle)
                };
                if let Err(e) = result {
                    self.log.event("ui", "show-failed", "", format!("{e:#}"));
                    self.tray.balloon("界面未能打开，请检查 UI 文件夹。");
                }
            }
            while let Ok(r) = self.server.incoming.try_recv() {
                let answer = match self.script(r.args) {
                    Ok(()) => "ok".into(),
                    Err(e) => format!("{e:#}"),
                };
                let _ = r.reply.send(answer);
            }
            if self.quitting {
                break;
            }
            self.check_driver()?;
            if let Some(e) = &mut self.engine {
                if e.finished() {
                    e.finish()?;
                    bail!("音频引擎已停止")
                }
            }
            let ui_result = if self.ui.is_some()
                && !self.coordinator.ready
                && now() > self.handshake_deadline
            {
                Err(anyhow::anyhow!("等待界面启动超时"))
            } else {
                self.ui_events().and_then(|_| self.pulse(false))
            };
            if let Err(e) = ui_result {
                if self.engine.is_none() {
                    return Err(e);
                }
                self.lost_ui(&e)
            }
            if let Some(rx) = &self.inventory {
                match rx.try_recv() {
                    Ok(data) => {
                        self.cache = Some(data);
                        self.inventory = None;
                        self.refresh_after = now() + 60000;
                        if let Err(e) = self.send_inventory() {
                            self.lost_ui(&e)
                        }
                    }
                    Err(TryRecvError::Disconnected) => self.inventory = None,
                    Err(_) => (),
                }
            }
            while let Ok(saved) = self.writer.reports.try_recv() {
                if let Some(e) = saved.error {
                    let msg = format!("配置保存失败，将自动重试。{e}");
                    self.log.event("profile", "failed", "", &msg);
                    if self.coordinator.ready {
                        self.send_if_ready(&json!({"warning":msg}))
                    } else {
                        self.tray.balloon(&msg)
                    }
                } else {
                    self.coordinator.saved = saved.revision;
                    if self.coordinator.ready {
                        self.send_if_ready(&json!({"saved":saved.revision}))
                    }
                }
            }
        }
        Ok(())
    }
    fn shutdown(&mut self) {
        self.quitting = true;
        self.server.stop();
        if self.ui.is_some() && self.coordinator.ready && !self.closing {
            let _ = self.send(&json!({"flushClose":true}));
            let until = Instant::now() + Duration::from_millis(1500);
            while self.ui.is_some() && !self.closing && Instant::now() < until {
                self.tray.pump(8);
                let _ = self.ui_events();
            }
            if self.ui.is_some() && !self.closing {
                self.result = 11;
                self.log.event("ui", "timeout", "", "未确认最后一次编辑")
            }
        }
        self.ui.take();
        self.writer.request_finish();
        if let Some(e) = &self.engine {
            e.request_stop()
        }
        let start = Instant::now();
        while self.engine.as_ref().is_some_and(|e| !e.finished()) || !self.writer.finished() {
            self.tray.pump(20);
            if start.elapsed() > Duration::from_secs(24) && self.result == 0 {
                if !self.updating {
                    self.tray.balloon("音频恢复耗时较长，正在继续处理。");
                }
                self.result = 12;
            }
        }
        if !self.writer.finish() {
            self.result = 11;
            self.log.event("save", "failed", "", "退出前保存失败")
        }
        if let Some(mut engine) = self.engine.take() {
            if let Err(e) = engine.finish() {
                self.log.event("shutdown", "failed", "", format!("{e:#}"));
                // Never mask an unconfirmed edit/save with a recovery warning.
                if self.result != 11 {
                    self.result = 13
                }
            }
        }
    }
}
