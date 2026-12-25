#![cfg_attr(windows, windows_subsystem = "windows")]

mod compact;
mod shortcut;
mod effects;
mod eq_plot;
mod eq_file;
mod eq_session;
mod eq_library;
mod eq_sonar;
#[cfg(test)]
mod eq_ui_tests;
mod latency;
mod mixer;
mod settings;
slint::include_modules!();

use mixer::{list, s};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::{
    cell::RefCell,
    io::{self, BufRead, Write},
    rc::Rc,
    thread,
    time::Duration,
};

#[derive(Default)]
struct Session {
    panel: Option<CompactWindow>,
    panel_timer:Option<slint::Timer>,
    main_open:bool,
    apply_hotkey:bool,
    state: Value,
    scan: Value,
    levels: Value,
    selected: String,
    solo:Option<eq_session::Solo>,
    eq_undo:Option<(String,Value)>,
    eq_plot: eq_plot::Renderer,
    section: String,
    previous: String,
    extras: Vec<Value>,
    dirty: bool,
    telemetry: bool,
    patches: bool,
    full: bool,
    revision: u64,
    scripts: u64,
    saved: u64,
    sequence: u64,
    acknowledged: u64,
    edits: std::collections::BTreeMap<(String, String, String), Value>,
    finished: bool,
    errors: String,
}
type Shared = Rc<RefCell<Session>>;

fn send(msg: Value) {
    let mut out = io::stdout().lock();
    if serde_json::to_writer(&mut out, &msg).is_err()
        || out.write_all(b"\n").and_then(|_| out.flush()).is_err()
    {
        let _ = slint::quit_event_loop();
    }
}
fn request(cmd: &str) {
    send(json!({"cmd":cmd}));
}

impl Session {
    fn sync_delays(&self,ui:&AppWindow){
        latency::sync(ui,&self.state,&self.levels);
        if let Some(panel)=&self.panel{panel.set_delays(ui.get_delays());}
    }
    fn refresh(&self, ui: &AppWindow) {
        if !ui.get_ready() {
            return;
        }
        if let Some(panel)=&self.panel { compact::refresh(panel,self); }
        match ui.get_page().as_str() {
            "effects" => {
                effects::sync(ui, &self.state, &self.scan, &self.selected, &self.eq_plot);
                effects::sync_live_threshold(ui, &self.levels);
            }
            "settings" => {
                settings::sync(ui, &self.state, &self.scan, &self.section);
                if ui.get_modal() && !ui.get_from_settings() {
                    mixer::sync(ui, &self.state, &self.scan);
                }
            }
            _ => mixer::sync(ui, &self.state, &self.scan),
        }
    }
    fn go(&mut self, ui: &AppWindow, page: &str, section: &str) {
        if !ui.get_ready() {
            return;
        }
        shortcut::cancel(ui);
        self.stop_audition(ui);
        if ui.global::<PresetLibrary>().get_opened() { eq_library::close(ui); }
        ui.global::<MixerData>().set_opened(false);
        if page == "settings" {
            self.previous = if ui.get_page() == "settings"
                && self.section == "devices"
                && section == "priority"
            {
                "devices".into()
            } else {
                "mix".into()
            };
            self.section = section.into();
            if !matches!(section, "devices" | "system" | "buffers" | "priority") {
                request("inventory");
            }
        }
        ui.set_from_settings(self.previous == "devices");
        ui.set_modal(page == "settings" && !matches!(section, "devices" | "system" | "buffers"));
        ui.set_page(page.into());
        self.refresh(ui);
    }
    fn save(&mut self) {
        if self.dirty && !self.finished {
            if self.patches {
                self.sequence += 1;
                if self.full || self.edits.is_empty() {
                    send(json!({"cmd":"state","seq":self.sequence,"scripts":self.scripts,"base":self.revision,"state":&self.state,"applyHotkey":self.apply_hotkey}));
                } else {
                    send(
                        json!({"cmd":"patch","scripts":self.scripts,"base":self.revision,"seq":self.sequence,
                        "edits":self.edits.values().collect::<Vec<_>>()}),
                    );
                }
                self.revision += 1;
            } else {
                send(json!({"cmd":"state","state":&self.state}));
            }
            self.edits.clear();
            self.full = false;
            self.apply_hotkey=false;
            self.dirty = false;
        }
    }
    // Keep a single pending commit during continuous fader and EQ movements.
    fn edit(&mut self, id: &str, bus: &str, field: &str, value: Value) {
        if !self.patches || self.full {
            return;
        }
        // Whole-bank edits and individual drags may share the same 16 ms window.
        // Preserve temporal order even though the patch map is sorted by field.
        if field == "bands" {
            self.edits.retain(|(r, b, _), v| r != id || b != bus || v[2] != "band");
        } else if field == "band" {
            if let Some(bank) = self.edits.get_mut(&(id.into(), bus.into(), "bands".into()))
                && let Some(index) = value[0].as_u64()
                && let Some(point) = bank[3].get_mut(index as usize)
            {
                *point = value[1].clone();
                return;
            }
        }
        let key = if field == "band" {
            format!("band{}", value[0])
        } else {
            field.into()
        };
        self.edits
            .insert((id.into(), bus.into(), key), json!([id, bus, field, value]));
    }
    fn changed(&mut self, ui: &AppWindow, shared: &Shared) {
        self.full = true;
        self.schedule(ui, shared);
    }
    fn schedule(&mut self, ui: &AppWindow, shared: &Shared) {
        if self.dirty || self.finished {
            return;
        }
        ui.set_fast_start(self.state["fastStart"] == true);
        self.dirty = true;
        let shared = Rc::downgrade(shared);
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(16), move || {
            if let (Some(shared), Some(ui)) = (shared.upgrade(), weak.upgrade()) {
                let mut data = shared.borrow_mut();
                data.save();
                data.sync_delays(&ui);
            }
        });
    }
    fn incoming(&mut self, ui: &AppWindow, mut msg: Value, shared: &Shared) {
        if let Some(v) = msg["saved"].as_u64() {self.saved=self.saved.max(v);}
        if msg["flushClose"]==true {
            #[cfg(windows)]
            if self.main_open {placement::save(ui);}
            self.stop_audition(ui);
            self.save();
            request("close");
            self.finished=true;
            let _=slint::quit_event_loop();
            return;
        }
        if let Some(ack) = msg["ack"].as_u64() {
            self.acknowledged = self.acknowledged.max(ack.min(self.sequence));
            return;
        }
        if msg["quit"] == true {
            self.save();
            self.finished = true;
            let _ = slint::quit_event_loop();
            return;
        }
        if let Some(message)=msg["shortcutStatus"].as_str(){
            ui.global::<SettingsData>().set_shortcut_message(message.into());
            if let Some(v)=msg.get("compactHotkey"){
                self.state["compactHotkey"]=v.clone();
                shortcut::display(ui,v);
            }
        }
        if msg["compact"]==true && ui.global::<SettingsData>().get_recording(){
            shortcut::cancel(ui);
            return;
        }
        if msg["toggle"]==true && self.panel.is_some() {
            compact::leave(self);
            return;
        }
        if msg["compact"]==true && !self.finished {
            if let Err(e)=compact::open(self,ui,shared){ui.set_warning(format!("小窗打开失败 · {e}").into());}
        }
        if msg["show"] == true {
            self.main_open=true;
            // A main-window request may arrive while the panel is still activating.
            // Windows can deny a foreground change, so retire an unpinned panel explicitly.
            if self.panel.as_ref().is_some_and(|p| !p.get_pinned()) {
                compact::leave(self);
            }
            foreground(ui);
        }
        if let Some(enabled) = msg["autoStart"].as_bool() {
            ui.global::<SettingsData>().set_auto_start(enabled);
        }
        if let Some(flag) = msg["preview"].as_bool() {
            ui.set_preview(flag);
        }
        if let Some(reason) = msg["warning"].as_str() {
            ui.set_warning(reason.into());
        }
        if let Some(reason) = msg["error"].as_str()
            && reason != self.errors
        {
            self.errors = reason.to_owned();
            ui.set_engine_error(reason.into());
            if let Some(panel)=&self.panel{panel.set_error(reason.into());}
        }
        let mut refresh = false;
        if let Some(v) = msg["scripts"].as_u64() {
            if msg["script"].is_array() && v>self.scripts {
                let op=&msg["script"];
                let group=if op[1]=="speaker" {"speakers"} else {"mixes"};
                if let Some(rows)=self.state[group].as_array_mut() {
                    for row in rows {
                        if s(&row["id"]).eq_ignore_ascii_case(s(&op[2])) {row["enabled"]=json!(op[3]=="on");}
                    }
                }
                if group=="mixes" && op[3]=="off" {
                    let id=s(&op[2]).to_lowercase();
                    if self.state["listen"]==id {self.state["listen"]=msg["state"]["listen"].clone();}
                    if self.state["windowsInput"]==format!("mix:{id}") {self.state["windowsInput"]=json!("");}
                }
                self.revision+=v-self.scripts;
                self.scripts=v;
                self.refresh(ui);
                self.sync_delays(ui);
                return;
            }
            self.scripts=v;
        }
        if msg["state"]["speakers"].is_array() && msg["state"]["mixes"].is_array() {
            self.stop_audition(ui);
            self.telemetry |= msg["telemetryVersion"] == 1;
            if let Some(v) = msg["patchVersion"].as_u64() {
                self.patches = v == 1;
            }
            self.revision = msg["revision"].as_u64().unwrap_or(0);
            self.edits.clear();
            self.full = false;
            self.state = msg["state"].take();
            self.dirty = false;
            if !ui.get_ready() { refresh_surface(ui); }
            ui.set_ready(true);
            ui.set_fast_start(self.state["fastStart"] == true);
            self.scan["preview"] = json!(ui.get_preview());
            refresh = true;
            self.sync_delays(ui);
        }
        if msg["scan"].is_object() {
            ui.set_port_failed(list(&msg["scan"]["ports"]).iter().any(|p| !s(&p["error"]).is_empty() && p["busy"]!=true));
            ui.set_port_count(
                list(&msg["scan"]["ports"])
                    .iter()
                    .filter(|p| !s(&p["id"]).is_empty() && s(&p["error"]).is_empty() && p["busy"]!=true && (p["wanted"].is_null() || p["wanted"]==p["enabled"]))
                    .count() as i32,
            );
            for part in ["devices", "apps", "ports"] {
                if msg["scan"][part] != self.scan[part] {
                    self.scan[part] = msg["scan"][part].take();
                    refresh |= (self.panel.is_some() && part!="apps") || match ui.get_page().as_str() {
                        "mix" => {
                            part != "ports" && ui.global::<MixerData>().get_dragging().is_empty()
                        }
                        "effects" => part == "devices",
                        "settings" => match self.section.as_str() {
                            "devices" => matches!(part,"devices"|"ports"),
                            "priority" => part == "devices",
                            "buffers" => false,
                            "system" => part == "devices" || part == "ports",
                            _ => part == "apps" || part == "devices",
                        },
                        _ => false,
                    };
                }
            }
        }
        let extra = msg["extra"].is_object();
        if extra || msg["inventory"].is_array() {
            if extra {
                let name = s(&msg["extra"]["name"]);
                if !name.is_empty() {
                    if matches!(
                        self.section.as_str(),
                        "game" | "chat" | "media" | "browser" | "aux1" | "aux2"
                    ) && ui.get_page() == "settings"
                    {
                        settings::assign(&mut self.state, name, &self.section);
                        let d = ui.global::<SettingsData>();
                        d.set_adding(false);
                        d.set_query("".into());
                        d.set_page(0);
                        self.changed(ui, shared);
                    }
                    self.extras.retain(|a| a["name"] != name);
                    self.extras.push(msg["extra"].take());
                }
            }
            let mut all = if msg["inventory"].is_array() {
                msg["inventory"].take()
            } else {
                self.scan["inventory"].take()
            };
            if !all.is_array() {
                all = json!([]);
            }
            for a in &self.extras {
                if !list(&all).iter().any(|v| v["name"] == a["name"]) {
                    all.as_array_mut().unwrap().push(a.clone());
                }
            }
            self.scan["inventory"] = all;
            refresh |= ui.get_page() == "settings";
        }
        if let Some(peaks) = msg["peaks"].as_array() {
            if peaks.len() == 16 {
                let model = ui.global::<MixerData>().get_peaks();
                for (i, value) in peaks.iter().enumerate() {
                    let next = value.as_f64().unwrap_or_default() as f32;
                    if model.row_data(i) != Some(next) {
                        model.set_row_data(i, next);
                    }
                }
            }
            return;
        }
        if msg["levels"].is_object() {
            self.levels = msg["levels"].take();
            if ui.get_page() == "effects" { effects::sync_live_threshold(ui,&self.levels); }
            self.sync_delays(ui);
        }
        if refresh {
            self.refresh(ui);
        }
    }
}

#[cfg(windows)]
fn native_window(ui: &impl ComponentHandle) -> Option<windows_sys::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let provider = ui.window().window_handle();
    let handle = provider.window_handle().ok()?;
    let RawWindowHandle::Win32(native) = handle.as_raw() else {
        return None;
    };
    Some(native.hwnd.get() as _)
}

#[cfg(windows)]
mod placement;

#[cfg(windows)]
fn style_caption(ui: &AppWindow) {
    use windows_sys::Win32::Graphics::Dwm::*;
    let Some(hwnd) = native_window(ui) else {
        return;
    };
    // COLORREF is BGR. Keep native maximize, snapping and system controls.
    for (key, value) in [
        (DWMWA_USE_IMMERSIVE_DARK_MODE, 1u32),
        (DWMWA_CAPTION_COLOR, 0x201a18),
        (DWMWA_TEXT_COLOR, 0xfbf6f3),
        (DWMWA_BORDER_COLOR, 0x423932),
        (DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND as u32),
    ] {
        unsafe {
            DwmSetWindowAttribute(hwnd, key as _, (&value as *const u32).cast(), 4);
        }
    }
}

fn refresh_surface(ui: &AppWindow) {
    ui.set_refresh_frame(!ui.get_refresh_frame());
    ui.window().request_redraw();
    for ms in [24, 80, 180] {
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(ms), move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_refresh_frame(!ui.get_refresh_frame());
                ui.window().request_redraw();
            }
        });
    }
}

fn foreground(ui: &AppWindow) {
    refresh_surface(ui);
    let _ = ui.show();
    #[cfg(windows)]
    style_caption(ui);
    ui.window().set_minimized(false);
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow;
        if let Some(handle) = native_window(ui) {
            SetForegroundWindow(handle);
        }
    }
}

fn bind(ui: &AppWindow, session: &Shared) {
    let mixer_data = ui.global::<MixerData>();
    mixer_data.set_peaks(slint::ModelRc::new(slint::VecModel::from(vec![
        0.0_f32;
        16
    ])));
    mixer_data.on_db_position(|v| (1.0 + v.max(0.001).log10() / 3.0).clamp(0.0, 1.0));
    let weak = ui.as_weak();
    let shared = session.clone();
    ui.on_receive(move |line| {
        if let Ok(msg) = serde_json::from_str::<Value>(&line)
            && let Some(ui) = weak.upgrade()
        {
            shared.borrow_mut().incoming(&ui, msg, &shared);
        }
    });
    let weak = ui.as_weak();
    let shared = session.clone();
    let author_window = ui.as_weak();
    ui.on_open_author(move || {
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        const PROFILE: &str = "https://space.bilibili.com/1715323977";
        let url: Vec<u16> = PROFILE.encode_utf16().chain([0]).collect();
        // The target is a fixed HTTPS URL, never a command or an IPC argument.
        let result = unsafe {
            ShellExecuteW(null_mut(), null(), url.as_ptr(), null(), null(), 1)
        };
        if result as isize <= 32 && let Some(ui) = author_window.upgrade() {
            ui.set_warning("无法打开作者主页，请检查默认浏览器设置。".into());
        }
    });
    ui.on_nav(move |page| {
        if let Some(ui) = weak.upgrade() {
            shared.borrow_mut().go(&ui, &page, "devices");
        }
    });
    let weak = ui.as_weak();
    let shared = session.clone();
    ui.global::<MixerData>().on_without_selection(|text, a, b| {
        mixer::without_selection(&text, a, b).into()
    });
    ui.global::<MixerData>().on_aims_at_menu(mixer::aims_at_menu);
    ui.global::<MixerData>().on_valid_name(|name| mixer::valid_name(&name));
    ui.global::<MixerData>().on_action(move |cmd, key, extra| {
        let Some(ui) = weak.upgrade() else { return };
        let mut lock = shared.borrow_mut();
        let data = &mut *lock;
        match cmd.as_str() {
            "section" => data.go(&ui, "settings", &key),
            "effects" => {
                data.selected = key.into();
                data.go(&ui, "effects", "");
            }
            "menu" => {
                let model = ui.global::<MixerData>();
                let choices = mixer::choices(&data.state, &data.scan, &key, &extra);
                let inputs = if choices.iter().any(|item| item.cmd == "choose-mic") {
                    mixer::choices(&data.state, &data.scan, "mic", &extra)
                } else {
                    Vec::new()
                };
                model.set_mic_choices(ModelRc::new(VecModel::from(inputs)));
                model.set_choices(ModelRc::new(VecModel::from(choices)));
            }
            "preset" => {
                if effects::selected_index(&data.state, &key)
                    .is_some_and(|i| data.state["speakers"][i]["id"] == key.as_str()) {
                    data.stop_audition(&ui);
                    if extra == "off" {
                        if let Some(i) = effects::selected_index(&data.state, &key) {
                            data.state["speakers"][i]["eq"] = json!(false);
                        }
                    } else {
                        effects::apply(&mut data.state, &key, &format!("load:{extra}"), "");
                        if let Some(i) = effects::selected_index(&data.state, &key) {
                            data.state["speakers"][i]["eq"] = json!(true);
                        }
                    }
                    data.changed(&ui, &shared);
                    data.refresh(&ui);
                }
            }
            "commit" => data.save(),
            "noop" => (),
            _ => {
                mixer::apply(&mut data.state, &data.scan, &cmd, &key, &extra);
                if matches!(cmd.as_str(), "fx" | "mute" | "stereo") {
                    let field = if cmd == "stereo" {
                        "expanded"
                    } else {
                        cmd.as_str()
                    };
                    if let Some(row) = list(&data.state["speakers"])
                        .iter()
                        .find(|r| r["id"] == key.as_str())
                    {
                        let bus = if cmd == "fx" { "" } else { extra.as_str() };
                        let obj = if bus.is_empty() {
                            row
                        } else {
                            &row["sends"][bus]
                        };
                        if let Some(v) = obj[field].as_bool() {
                            data.edit(&key, bus, field, json!(v));
                            data.schedule(&ui, &shared);
                        }
                    }
                } else {
                    data.changed(&ui, &shared);
                }
                data.refresh(&ui);
            }
        }
    });
    let weak = ui.as_weak();
    let shared = session.clone();
    ui.global::<MixerData>()
        .on_volume(move |id, bus, side, value| {
            let Some(ui) = weak.upgrade() else { return };
            let mut data = shared.borrow_mut();
            if mixer::volume(&ui, &mut data.state, &id, &bus, &side, value) {
                if let Some(panel)=&data.panel{mixer::update_volume(panel.global::<MixerData>(),&id,&bus,&side,value.clamp(0,100));}
                data.edit(&id, &bus, &side, json!(value.clamp(0, 100)));
                data.schedule(&ui, &shared);
            }
        });
    eq_session::bind(ui,session);
    eq_library::bind(ui);
    let weak = ui.as_weak();
    let shared = session.clone();
    ui.global::<SettingsData>().on_change(move |key, value| {
        let Some(ui) = weak.upgrade() else { return };
        let mut lock = shared.borrow_mut();
        let data = &mut *lock;
        match key.as_str() {
            "recordShortcut"=>shortcut::begin(&ui),
            "clearShortcut" | "setShortcut" =>{
                shortcut::cancel(&ui);
                let combo=if key=="clearShortcut"{None}else{
                    let Ok(h)=serde_json::from_str::<flow_contracts::shortcut::Hotkey>(&value) else{return};
                    if !h.valid(){return;}
                    Some(h)
                };
                data.state["compactHotkey"]=json!(combo);
                data.apply_hotkey=true;
                ui.global::<SettingsData>().set_shortcut_message("".into());
                data.changed(&ui,&shared);
                data.save();
                data.refresh(&ui);
            }
            "echoDevice" => {
                let Some(i)=effects::selected_index(&data.state,&data.selected) else {return};
                let id=s(&data.state["speakers"][i]["id"]).to_owned();
                if !id.starts_with("Mic") {return}
                let valid=matches!(value.as_str(),""|"default") || list(&data.scan["devices"]).iter()
                    .any(|d|d["input"]==false && d["virtual"]!=true && d["id"]==value.as_str());
                if !valid {return}
                data.state["speakers"][i]["echoDevice"]=json!(value.as_str());
                data.edit(&id,"","echoDevice",json!(value.as_str()));
                data.schedule(&ui,&shared);
                data.refresh(&ui);
            }
            "section" => data.go(&ui, "settings", &value),
            "back" => {
                if data.previous == "devices" {
                    data.go(&ui, "settings", "devices");
                } else {
                    data.go(&ui, "mix", "");
                }
            }
            "retryPort" => send(json!({"cmd":"retryPort","key":value.as_str()})),
            "autoStart" => send(json!({"cmd":"autoStart","enabled":value.as_str()=="true"})),
            "inventory" | "browse" => request(&key),
            "refresh" => data.refresh(&ui),
            _ => {
                settings::apply(&mut data.state, &data.scan, &data.section, &key, &value);
                if matches!(key.as_str(), "windowsInput" | "windowsOutput")
                    && data.state[key.as_str()] == value.as_str()
                {
                    data.state["defaultRevision"] =
                        json!(data.state["defaultRevision"].as_u64().unwrap_or(0) + 1);
                    data.state["explicitDefault"] = json!(key.as_str());
                }
                data.changed(&ui, &shared);
                data.refresh(&ui);
            }
        }
    });
    let shared = session.clone();
    let closing = ui.as_weak();
    ui.window().on_close_requested(move || {
        let mut data = shared.borrow_mut();
        if !data.finished {
            if let Some(window)=closing.upgrade(){shortcut::cancel(&window);data.stop_audition(&window);}
            data.save();
            #[cfg(windows)]
            if let Some(window)=closing.upgrade(){placement::save(&window);}
            data.main_open=false;
            if data.panel.is_none() || data.state["closeToTray"]==false {
                request("close");
                data.finished=true;
                let _=slint::quit_event_loop();
            }
        }
        slint::CloseRequestResponse::HideWindow
    });
}

fn run() -> Result<(), slint::PlatformError> {
    if !std::env::args().any(|s| s == "--host") {
        if let Ok(exe) = std::env::current_exe()
            && let Some(root) = exe.parent().and_then(|d| d.parent())
        {
            let host = root.join("FDR Flow.exe");
            if host.is_file() {
                let _ = std::process::Command::new(host).current_dir(root).spawn();
            }
        }
        return Ok(());
    }
    #[cfg(windows)]
    let initial=placement::initial();
    let ui = AppWindow::new()?;
    ui.set_app_version(env!("CARGO_PKG_VERSION").into());
    let compact_only=std::env::args().any(|v|v=="--compact");
    let session=Rc::new(RefCell::new(Session{main_open:!compact_only,..Default::default()}));
    bind(&ui, &session);
    let weak = ui.as_weak();
    thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            if weak
                .upgrade_in_event_loop(move |ui| ui.invoke_receive(SharedString::from(line)))
                .is_err()
            {
                return;
            }
        }
        let _ = slint::invoke_from_event_loop(|| {
            let _ = slint::quit_event_loop();
        });
    });
    #[cfg(windows)]
    if let Some(plan)=&initial {plan.stage(&ui);}
    if compact_only {
        compact::open(&mut session.borrow_mut(),&ui,&session)?;
    } else {
        refresh_surface(&ui);
        ui.show()?;
    }
    #[cfg(windows)]
    {
        // Reconcile the real client/frame sizes before the first redraw.
        if !compact_only && let Some(plan)=initial {plan.finish(&ui);}
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(16), move || {
            if let Some(ui) = weak.upgrade() {
                style_caption(&ui);
                ui.window().request_redraw();
            }
        });
    }
    let weak = ui.as_weak();
    let data = session.clone();
    ui.on_delay_hover(move || {
        if let Some(ui) = weak.upgrade()
            && let Ok(data) = data.try_borrow()
        {
            data.sync_delays(&ui);
        }
    });
    let display = slint::Timer::default();
    let weak = ui.as_weak();
    let previous = std::cell::Cell::new(None);
    display.start(slint::TimerMode::Repeated, Duration::from_millis(80), move || {
        let Some(ui) = weak.upgrade() else {return};
        shortcut::poll(&ui);
        let (main_visible,mini_visible,mini_peaks)={
            let data=session.borrow();
            (data.main_open && !ui.window().is_minimized(),data.panel.is_some(),data.panel.as_ref().is_some_and(|w|!w.get_routes()))
        };
        let visible=main_visible || mini_visible;
        if visible && matches!(previous.get(),Some((false,_))) { refresh_surface(&ui); }
        if session.borrow().solo.is_some(){
            let mut active=main_visible && ui.get_page()=="effects";
            #[cfg(windows)]
            if !ui.get_preview(){
                active &= native_window(&ui).is_some_and(|h|unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow()==h &&
                    windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(4)<0
                });
            }
            if active {
                if let Some(solo)=session.borrow().solo.as_ref(){solo.refresh();}
            } else {session.borrow_mut().stop_audition(&ui);}
        }
        if !session.borrow().telemetry {return}
        let peaks=mini_peaks || (main_visible && (ui.get_page()=="mix" || (ui.get_modal() && !ui.get_from_settings())));
        let flags = Some((visible,peaks));
        if previous.replace(flags) != flags {
            send(json!({"cmd":"display","visible":visible,"peaks":peaks}));
        }
    });
    request("ready");
    slint::run_event_loop_until_quit()
}
fn main() {
    if let Err(error) = run() {
        eprintln!("FDR Flow UI {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod patch_tests {
    use super::*;

    #[test]
    fn bank_and_drag_edits_keep_last_user_action() {
        let mut session = Session { patches: true, ..Default::default() };
        session.edit("game", "", "band", json!([12, {"gain":3}]));
        session.edit("game", "", "bands", json!([{"gain":1}]));
        session.edit("game", "", "band", json!([0, {"gain":5}]));
        assert_eq!(session.edits.len(), 1);
        assert_eq!(session.edits.values().next().unwrap()[3], json!([{"gain":5}]));
    }

    #[test]
    fn coalesces_by_row_bus_field_and_band() {
        let mut session = Session {
            patches: true,
            ..Default::default()
        };
        session.edit("game", "personal", "left", json!(20));
        session.edit("game", "personal", "left", json!(55));
        session.edit("game", "stream", "left", json!(20));
        session.edit("game", "personal", "right", json!(40));
        session.edit("game", "", "band", json!([0, {}]));
        session.edit("game", "", "band", json!([1, {}]));
        assert_eq!(session.edits.len(), 5);
        assert!(
            session
                .edits
                .values()
                .any(|e| *e == json!(["game", "personal", "left", 55]))
        );
    }
}
