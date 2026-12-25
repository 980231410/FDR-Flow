//! Channel effects and EQ editing. All values are stored in the engine's state format.
use crate::{AppWindow, EffectsData, FxBand, FxTab, SettingsItem};
use flow_contracts::{
    Band, Kind, MAX_BANDS,
    equalizer::{frequency, limits, position},
};
use serde_json::{Value, json};
use slint::{Color, ComponentHandle, Model, ModelRc, SharedString, VecModel};

const SLOTS: usize = flow_contracts::FAVORITES;
pub(crate) fn rack(row: &Value) -> flow_contracts::Rack {
    <flow_contracts::Rack as serde::Deserialize>::deserialize(&row["rack"])
        .ok()
        .filter(|r| r.valid())
        .unwrap_or_default()
}
// Strength scales playback, not the identity of the selected curve.
fn favorite_matches(saved: &Value, current: &Value) -> bool {
    rack(saved).effective() == rack(current).effective()
        && saved["eqOn"]
            .as_bool()
            .is_none_or(|on| on == (current["eq"] == true))
}

pub(crate) fn quick_banks(state: &Value) -> slint::ModelRc<crate::QuickEq> {
    let mut banks = Vec::new();
    for row in state["speakers"].as_array().into_iter().flatten().filter(|r| active(r)) {
        let enabled = row["eq"] == true;
        let off = crate::SettingsItem { id:"off".into(),title:"关闭均衡器".into(),..Default::default() };
        let mut options = vec![off];
        let mut current = None;
        let mut bands = None;
        for (i, p) in row["stars"].as_array().into_iter().flatten().take(SLOTS).enumerate() {
            if !p["bands"].is_array() {continue;}
            let item = crate::SettingsItem {
                id: i.to_string().into(), title: p["name"].as_str().unwrap_or("预设").into(), ..Default::default()
            };
            if enabled && current.is_none() && (p["autoGain"] == true) == (row["autoGain"] == true)
                && rack(p).effective() == rack(row).effective()
                && &load_bands(&p["bands"]) == bands.get_or_insert_with(|| load_bands(&row["bands"])) {
                current = Some(item);
            } else {
                options.push(item);
            }
        }
        banks.push(crate::QuickEq {
            current: current.unwrap_or_else(|| crate::SettingsItem {
                title: if !enabled {"已关闭"} else {"EQ 预设"}.into(), ..Default::default()
            }),
            options: slint::ModelRc::new(slint::VecModel::from(options))
        });
    }
    slint::ModelRc::new(slint::VecModel::from(banks))
}

fn active(row: &Value) -> bool {
    row["enabled"] == true && (!mic(row) || !row["device"].as_str().unwrap_or("").is_empty())
}
fn mic(row: &Value) -> bool {
    row["id"].as_str().unwrap_or("").starts_with("Mic")
}
pub(crate) fn selected_index(state: &Value, selected: &str) -> Option<usize> {
    let rows = state["speakers"].as_array()?;
    rows.iter()
        .position(|s| active(s) && s["id"] == selected)
        .or_else(|| rows.iter().position(active))
}

fn tab(row: &Value) -> FxTab {
    let id = row["id"].as_str().unwrap_or("");
    let (title, rgb, icon) = match id {
        "game" => (
            "Game",
            0xa79aff,
            "M8 5H16C19 5 20 7 21 11L22 16C22.5 19 20 21 18 19L15 16H9L6 19C4 21 1.5 19 2 16L3 11C4 7 5 5 8 5Z M6 11H11M8.5 8.5V13.5 M15 12H16 M17 9.5H18",
        ),
        "chat" => (
            "Chat",
            0x54deca,
            "M4 16C-1 9 4 3 10 3C16 3 19 7 18 12C17 17 12 19 8 17L3 19Z M19 8C24 11 22 16 20 18L21 21L17 20C14 21 11 20 10 18",
        ),
        "media" => (
            "Media",
            0xf4a0ca,
            "M9 17V5L20 2V14 M9 8L20 5 M9 17C9 20 3 22 3 18C3 15 9 14 9 17Z M20 14C20 17 14 19 14 15C14 12 20 11 20 14Z",
        ),
        "browser" => (
            "Browser",
            0x72beff,
            "M12 2C25 2 25 22 12 22C-1 22-1 2 12 2Z M12 2C18 2 18 22 12 22C6 22 6 2 12 2Z M3 8H21M3 16H21",
        ),
        "aux1" | "aux2" => (
            if id == "aux1" { "Aux1" } else { "Aux2" },
            if id == "aux1" { 0xf2bd74 } else { 0xc8a1ff },
            "M10 13L14 9 M10 8L14 4C19 -1 25 5 20 10L16 14 M14 16L10 20C5 25-1 19 4 14L8 10",
        ),
        _ => (
            id,
            if id == "Mic1" { 0xffbf7c } else { 0xfa997b },
            "M8 6C8 1 16 1 16 6V12C16 17 8 17 8 12Z M5 11V12C5 21 19 21 19 12V11 M12 19V22",
        ),
    };
    FxTab {
        id: id.into(),
        title: row["alias"]
            .as_str()
            .filter(|a| !a.is_empty())
            .unwrap_or(title)
            .into(),
        tint: Color::from_argb_encoded(0xff000000u32 | rgb),
        icon: icon.into(),
    }
}

fn grid(count: usize) -> Vec<Band> {
    const EQ5: [u32; 5] = [63, 250, 1000, 4000, 16000];
    const EQ15: [u32; 15] = [
        25, 40, 63, 100, 160, 250, 400, 630, 1000, 1600, 2500, 4000, 6300, 10000, 16000,
    ];
    const EQ20: [u32; 20] = [
        25, 36, 50, 71, 100, 140, 200, 280, 400, 560, 800, 1120, 1600, 2240, 3150, 4500, 6300,
        9000, 12500, 18000,
    ];
    const EQ31: [u32; 31] = [
        20, 25, 32, 40, 50, 63, 80, 100, 125, 160, 200, 250, 315, 400, 500, 630, 800, 1000, 1250,
        1600, 2000, 2500, 3150, 4000, 5000, 6300, 8000, 10000, 12500, 16000, 20000,
    ];
    let centers: &[u32] = match count {
        5 => &EQ5,
        10 => &flow_contracts::FREQUENCIES,
        15 => &EQ15,
        20 => &EQ20,
        31 => &EQ31,
        _ => &[],
    };
    centers
        .iter()
        .map(|&f| Band {
            freq: f as f64,
            ..Default::default()
        })
        .collect()
}

fn layout(row: &Value) -> usize {
    row["eqLayout"]
        .as_u64()
        .map(|v| v as usize)
        .filter(|n| flow_contracts::EQ_LAYOUTS.contains(n))
        .unwrap_or(10)
}

fn load_bands(v: &Value) -> Vec<Band> {
    <Vec<Band> as serde::Deserialize>::deserialize(v)
        .ok()
        .filter(|a| flow_contracts::valid_bands(a))
        .unwrap_or_else(flow_contracts::flat)
}

pub(crate) fn band_data(bands: &[Band]) -> Vec<FxBand> {
    bands
        .iter()
        .map(|b| {
            let (lo, hi) = limits(b.freq, b.q);
            let (kind, label) = match b.kind {
                Kind::Peak => ("peak", "峰值"),
                Kind::LowShelf => ("lowShelf", "低架"),
                Kind::HighShelf => ("highShelf", "高架"),
                Kind::LowPass => ("lowPass", "低通"),
                Kind::HighPass => ("highPass", "高通"),
                Kind::Notch => ("notch", "陷波"),
            };
            FxBand {
                px: position(b.freq) as f32,
                py: if b.kind.gain() {
                    ((12. - b.gain) / 24.) as f32
                } else {
                    0.5
                },
                enabled: b.enabled,
                kind: kind.into(),
                label: label.into(),
                can_gain: b.kind.gain(),
                freq: format!("{:.2}", b.freq).into(),
                gain: format!("{:.2}", b.gain).into(),
                q: format!("{:.3}", b.q).into(),
                low: position(lo) as f32,
                high: position(hi) as f32,
                range: format!("{:.0} – {:.0} Hz", lo.max(20.), hi.min(20000.)).into(),
            }
        })
        .collect()
}

fn plots(ui: &AppWindow, bands: &[Band], renderer: &crate::eq_plot::Renderer) {
    let fx = ui.global::<EffectsData>();
    let scale = ui.window().scale_factor().clamp(1., 4.);
    let w = (fx.get_plot_width() * scale).round().clamp(2., 4096.) as u32;
    let h = (fx.get_plot_height() * scale).round().clamp(2., 2048.) as u32;
    let range = (fx.get_solo() >= 0).then(|| {
        let band = fx.get_audition_band();
        (band.low, band.high)
    });
    renderer.submit(
        ui,
        crate::eq_plot::Request {
            bands: bands.to_vec(),
            intensity: fx.get_intensity().clamp(1, 10) as u8,
            active: fx.get_fx_on() && fx.get_eq_on(),
            auto_gain: fx.get_auto_gain(),
            range,
            scale,
            w,
            h,
            channel: fx.get_active_id().to_string(),
        },
    );
}
pub fn replot(ui: &AppWindow, state: &Value, selected: &str, renderer: &crate::eq_plot::Renderer) {
    if let Some(i) = selected_index(state, selected) {
        plots(ui, &load_bands(&state["speakers"][i]["bands"]), renderer)
    }
}
pub fn hit(ui: &AppWindow, x: f32, y: f32, w: f32, h: f32) -> i32 {
    let fx = ui.global::<EffectsData>();
    let mut found = -1;
    let mut best = 11.5f32.powi(2);
    for (i, b) in fx.get_bands().iter().enumerate() {
        let d = (b.px * w - x).powi(2) + (b.py * h - y).powi(2);
        if d < best || (d == best && i as i32 == fx.get_selected_band()) {
            best = d;
            found = i as i32;
        }
    }
    found
}
// Updating rows in place retains mouse capture while an EQ point is being dragged.
fn refresh<T: 'static + Clone + PartialEq>(
    model: ModelRc<T>,
    rows: Vec<T>,
    replace: impl FnOnce(ModelRc<T>),
) {
    if let Some(list) = model.as_any().downcast_ref::<VecModel<T>>()
        && list.row_count() == rows.len()
    {
        for (i, row) in rows.into_iter().enumerate() {
            if list.row_data(i).as_ref() != Some(&row) {
                list.set_row_data(i, row);
            }
        }
    } else {
        replace(ModelRc::new(VecModel::from(rows)));
    }
}

// The manual slider stays still in automatic mode. Only the header follows the engine.
pub fn sync_live_threshold(ui: &AppWindow, levels: &Value) {
    let fx = ui.global::<EffectsData>();
    let index = fx.get_active_index();
    if index < 0 || !fx.get_mic() {
        return;
    }
    let value = if fx.get_fx_on() && fx.get_gate_on() && fx.get_auto_on() {
        levels["thresholds"][index as usize]
            .as_i64()
            .filter(|v| (-60..=-10).contains(v))
            .map(|v| v as i32)
            .unwrap_or(fx.get_threshold())
    } else {
        fx.get_threshold()
    };
    if fx.get_live_threshold() != value {
        fx.set_live_threshold(value);
    }
}

pub fn sync(
    ui: &AppWindow,
    state: &Value,
    scan: &Value,
    selected: &str,
    renderer: &crate::eq_plot::Renderer,
) {
    let fx = ui.global::<EffectsData>();
    let tabs = state["speakers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| active(s))
        .map(tab)
        .collect();
    refresh(fx.get_tabs(), tabs, |v| fx.set_tabs(v));
    let Some(i) = selected_index(state, selected) else {
        fx.set_active_index(-1);
        fx.set_selected_band(-1);
        fx.set_saved_idx(-1);
        fx.set_active_id("".into());
        return;
    };
    let s = &state["speakers"][i];
    let channel_changed = fx.get_active_index() != i as i32;
    if channel_changed {
        fx.set_selected_band(-1);
    }
    let rack = if mic(s) {
        flow_contracts::Rack::default()
    } else {
        rack(s)
    };
    let trim_changed = fx.get_intensity() != rack.intensity as i32
        || fx.get_auto_gain() != (s["autoGain"] == true)
        || fx.get_eq_on() != (s["eq"] == true)
        || fx.get_fx_on() != (s["fx"] == true);
    fx.set_active_index(i as i32);
    fx.set_active_id(s["id"].as_str().unwrap_or("").into());
    fx.set_band_count(crate::mixer::list(&s["bands"]).len() as i32);
    fx.set_eq_layout(layout(s) as i32);
    fx.set_auto_gain(s["autoGain"] == true);
    fx.set_mic(mic(s));
    fx.set_fx_on(s["fx"] == true);
    fx.set_eq_on(s["eq"] == true);
    fx.set_intensity(rack.intensity as i32);
    refresh(
        fx.get_effect_steps(),
        rack.steps().map(i32::from).to_vec(),
        |v| fx.set_effect_steps(v),
    );
    fx.set_smart_on(!mic(s) && s["smartVolume"] == true);
    fx.set_smart_strength(s["smartStrength"].as_i64().unwrap_or(50).clamp(0, 100) as i32);
    fx.set_mode(
        (if s["denoiseMode"] == "quality" {
            "quality"
        } else {
            "performance"
        })
        .into(),
    );
    fx.set_ai_on(mic(s) && s["ai"] == true);
    fx.set_echo_on(mic(s) && s["echo"] == true);
    if mic(s) {
        let item = |id: &str, title: &str| SettingsItem {
            id: id.into(),
            title: title.into(),
            ..Default::default()
        };
        let mut outputs = vec![
            item("", "跟随混音监听设备"),
            item("default", "跟随 Windows 默认输出"),
        ];
        for d in crate::mixer::list(&scan["devices"])
            .iter()
            .filter(|d| d["input"] == false && d["virtual"] != true)
        {
            outputs.push(item(crate::mixer::s(&d["id"]), crate::mixer::s(&d["name"])));
        }
        let id = crate::mixer::s(&s["echoDevice"]);
        fx.set_echo_current(
            outputs
                .iter()
                .find(|v| v.id == id)
                .cloned()
                .unwrap_or_else(|| item(id, "外放设备已断开")),
        );
        refresh(fx.get_echo_outputs(), outputs, |v| fx.set_echo_outputs(v));
    }
    fx.set_gate_on(mic(s) && s["gate"] == true);
    fx.set_auto_on(s["auto"] == true);
    fx.set_strength(
        s["strength"]
            .as_f64()
            .unwrap_or(75.)
            .clamp(0., 100.)
            .round() as i32,
    );
    fx.set_threshold(
        s["threshold"]
            .as_f64()
            .unwrap_or(-36.)
            .clamp(-60., -10.)
            .round() as i32,
    );
    let raw = load_bands(&s["bands"]);
    let bands = band_data(&raw);
    let updated = !fx.get_bands().iter().eq(bands.iter().cloned());
    if updated || trim_changed || channel_changed || fx.get_plot_image().size().width == 0 {
        if fx.get_selected_band() >= bands.len() as i32 {
            fx.set_selected_band(-1);
        }
        plots(ui, &raw, renderer);
        refresh(fx.get_bands(), bands, |v| fx.set_bands(v));
    }
    let mut vacancy = -1;
    let mut saved = -1;
    let presets = (0..SLOTS)
        .map(|j| {
            let preset = &s["stars"][j];
            if preset.is_null() {
                if vacancy < 0 {
                    vacancy = j as i32;
                }
                return SharedString::new();
            }
            if saved < 0
                && (preset["autoGain"] == true) == fx.get_auto_gain()
                && favorite_matches(preset, s)
                && load_bands(&preset["bands"]) == raw
            {
                saved = j as i32;
            }
            preset["name"].as_str().unwrap_or("预设").into()
        })
        .collect();
    fx.set_vacancy(vacancy);
    fx.set_saved_idx(saved);
    refresh(fx.get_presets(), presets, |v| fx.set_presets(v));
}

fn scaled(v: f64, places: f64) -> f64 {
    (v * places).round() / places
}
fn xy(input: &str) -> Option<(f64, f64)> {
    let (x, y) = input.split_once(',')?;
    let (x, y) = (x.parse::<f64>().ok()?, y.parse::<f64>().ok()?);
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    Some((
        scaled(frequency(x), 100.),
        scaled((12. - 24. * y).clamp(-12., 12.), 100.),
    ))
}
pub(super) fn edit(b: &mut Band, action: &str, value: &str) -> bool {
    match action {
        "toggle" => b.enabled = !b.enabled,
        "kind" => {
            let Ok(k) = serde_json::from_value::<Kind>(json!(value)) else {
                return false;
            };
            b.kind = k;
        }
        "drag" => {
            let Some((f, g)) = xy(value) else {
                return false;
            };
            b.freq = f;
            if b.kind.gain() {
                b.gain = g;
            }
        }
        _ => {
            let Some(n) = value.trim().parse::<f64>().ok().filter(|n| n.is_finite()) else {
                return false;
            };
            match action {
                "freq" => b.freq = scaled(n.clamp(20., 20000.), 100.),
                "gain" if b.kind.gain() => b.gain = scaled(n.clamp(-12., 12.), 100.),
                "q" => b.q = scaled(n.clamp(0.1, 12.), 1000.),
                "step-q" => b.q = scaled((b.q + n * 0.1).clamp(0.1, 12.), 1000.),
                "step-gain" if b.kind.gain() => {
                    b.gain = scaled((b.gain + n * 0.1).clamp(-12., 12.), 100.)
                }
                "step-freq" => {
                    b.freq = scaled((b.freq * 1.01_f64.powf(n)).clamp(20., 20000.), 100.)
                }
                _ => return false,
            }
        }
    }
    b.valid()
}
#[derive(Debug, PartialEq)]
pub(super) enum Favorite {
    Added(usize),
    Existing(usize),
    Full,
}

// A curve-only preset owns zero enhancements, including legacy favourites.
// Keep separate channel controls (strength and smart volume) untouched.
fn apply_preset_rack(row: &mut Value, settings: Option<flow_contracts::Rack>) {
    if mic(row) {
        return;
    }
    if let Some(settings) = settings {
        row["rack"] = json!(settings);
        row["smartVolume"] = json!(false);
    } else {
        row["rack"] = json!(flow_contracts::Rack {
            intensity: rack(row).intensity,
            ..Default::default()
        });
    }
}

// Curve and favourite are part of the same profile update. Only explicit
// imports come here. Browsing, resetting and loading a saved slot never do.
pub(super) fn import(row: &mut Value, name: &str, eq: &crate::eq_file::EqFile) -> Option<Favorite> {
    if eq.validate().is_err() {
        return None;
    }
    let bands = json!(eq.bands);
    row["bands"] = bands.clone();
    row["autoGain"] = json!(eq.auto_gain);
    let eq_on = eq.eq_on.unwrap_or(true);
    row["eq"] = json!(eq_on);
    row["fx"] = json!(true);
    let imported_rack = eq.rack.filter(|_| !mic(row));
    apply_preset_rack(row, imported_rack);
    let current_rack = rack(row);
    if !row["stars"].is_array() {
        row["stars"] = json!([]);
    }
    let stars = row["stars"].as_array_mut()?;
    if stars.len() < SLOTS {
        stars.resize(SLOTS, Value::Null);
    }
    if let Some(i) = stars.iter().take(SLOTS).position(|s| {
        s.is_object()
            && (s["autoGain"] == true) == eq.auto_gain
            && s["bands"].is_array()
            && s["eqOn"].as_bool().unwrap_or(true) == eq_on
            && (if s["rack"].is_null() {
                imported_rack.is_none()
            } else {
                imported_rack.is_some() && rack(s).effective() == current_rack.effective()
            })
            && load_bands(&s["bands"]) == eq.bands
    }) {
        return Some(Favorite::Existing(i));
    }
    let Some(i) = stars.iter().take(SLOTS).position(Value::is_null) else {
        return Some(Favorite::Full);
    };
    let label: String = name
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(16)
        .collect();
    let label = if label.trim().is_empty() {
        format!("预设 {}", i + 1)
    } else {
        label
    };
    stars[i] = json!({"name":label,"bands":bands,"autoGain":eq.auto_gain,"eqOn":eq_on,"rack":imported_rack});
    Some(Favorite::Added(i))
}

pub fn apply(state: &mut Value, selected: &str, key: &str, value: &str) {
    let Some(index) = selected_index(state, selected) else {
        return;
    };
    let row = &mut state["speakers"][index];
    let (action, idx) = key.split_once(':').unwrap_or((key, ""));
    if mic(row) && matches!(action, "enhance" | "smartVolume" | "smartStrength") {
        return;
    }
    if !mic(row)
        && matches!(
            action,
            "ai" | "gate" | "auto" | "echo" | "strength" | "threshold" | "denoiseMode"
        )
    {
        return;
    }
    match action {
        "denoiseMode" => {
            if matches!(value, "performance" | "quality") {
                row["denoiseMode"] = json!(value);
            }
            return;
        }
        "move-slot" => {
            let (Ok(a), Ok(b)) = (idx.parse::<usize>(), value.parse::<usize>()) else {
                return;
            };
            let Some(slots) = row["stars"].as_array_mut() else {
                return;
            };
            if a >= SLOTS || b >= SLOTS || a == b || slots.get(a).is_none_or(Value::is_null) {
                return;
            }
            slots.resize(SLOTS, Value::Null);
            if slots[b].is_null() {
                slots.swap(a, b);
            } else {
                let entry = slots.remove(a);
                slots.insert(b, entry);
            }
            return;
        }
        "save" | "rename" | "remove" | "load" => {
            let Some(slot) = idx.parse::<usize>().ok().filter(|i| *i < SLOTS) else {
                return;
            };
            if !row["stars"].is_array() {
                row["stars"] = json!([]);
            }
            if let Some(slots) = row["stars"].as_array_mut() {
                slots.resize(SLOTS, Value::Null);
            }
            let preset = &row["stars"][slot];
            match action {
                "remove" => {
                    row["stars"][slot] = Value::Null;
                    return;
                }
                "load" => {
                    if !preset["bands"].is_array() {
                        return;
                    }
                    let preset = preset.clone();
                    row["bands"] = preset["bands"].clone();
                    row["autoGain"] = json!(preset["autoGain"] == true);
                    row["eq"] = json!(preset["eqOn"].as_bool().unwrap_or(true));
                    apply_preset_rack(row, preset["rack"].is_object().then(|| rack(&preset)));
                }
                _ => {
                    let name: String = value.trim().chars().take(16).collect();
                    if name.is_empty() || (action == "rename" && preset.is_null()) {
                        return;
                    }
                    if action == "rename" {
                        row["stars"][slot]["name"] = json!(name);
                    } else {
                        row["stars"][slot] = json!({"name":name,"bands":row["bands"],"autoGain":row["autoGain"]==true,
                          "rack":if mic(row){None}else{Some(rack(row))},"eqOn":row["eq"]==true});
                    }
                    return;
                }
            }
        }
        "fx" => {}
        "eq" | "ai" | "gate" | "auto" | "echo" | "smartVolume" => {
            row[action] = json!(row[action] != true);
        }
        "enhance" => {
            if row["eq"] != true {
                return;
            }
            let (Ok(i), Ok(n)) = (idx.parse::<usize>(), value.parse::<u8>()) else {
                return;
            };
            if i > 5 || n > 10 {
                return;
            }
            let mut r = rack(row);
            if i == 0 {
                r.intensity = n.max(1);
            } else {
                r.set_step(i - 1, n);
            }
            row["rack"] = json!(r);
        }
        "smartStrength" => {
            let Ok(n) = value.parse::<i32>() else { return };
            row[action] = json!(n.clamp(0, 100));
            row["smartVolume"] = json!(true);
        }
        "strength" | "threshold" => {
            let Ok(n) = value.parse::<i32>() else { return };
            if action == "strength" {
                row["strength"] = json!(n.clamp(0, 100));
                row["ai"] = json!(true);
            } else {
                if row["auto"] == true {
                    return;
                }
                row["threshold"] = json!(n.clamp(-60, -10));
                row["gate"] = json!(true);
            }
        }

        "autoGain" => {
            row["autoGain"] = json!(row["autoGain"] != true);
        }
        "count" => {
            let Ok(n) = value.parse::<usize>() else {
                return;
            };
            if !flow_contracts::EQ_LAYOUTS.contains(&n) {
                return;
            }
            row["eqLayout"] = json!(n);
            row["bands"] = json!(grid(n));
            row["eq"] = json!(true);
        }
        "reset" => {
            // Reset this EQ only. Preserve the enable/bypass switches and all favourites.
            row["bands"] = json!(grid(layout(row)));
            return;
        }
        "flat" => {
            // Retain the current node count and center frequencies, including a custom layout.
            let mut bands = load_bands(&row["bands"]);
            for b in &mut bands {
                b.kind = Kind::Peak;
                b.gain = 0.;
                b.enabled = true;
                b.q = 1.15;
            }
            row["bands"] = json!(bands);
            return;
        }
        _ => {
            let mut bands = load_bands(&row["bands"]);
            if action == "create" {
                if bands.len() >= MAX_BANDS {
                    return;
                }
                let Some((freq, gain)) = xy(value) else {
                    return;
                };
                bands.push(Band {
                    freq,
                    gain,
                    ..Default::default()
                });
            } else {
                let Some(i) = idx.parse::<usize>().ok().filter(|&i| i < bands.len()) else {
                    return;
                };
                if action == "delete" {
                    bands.remove(i);
                } else if !edit(&mut bands[i], action, value) {
                    return;
                }
            }
            row["bands"] = json!(bands);
            row["eq"] = json!(true);
        }
    }
    row["fx"] = json!(true);
}
#[cfg(test)]
mod tests {
    use super::*;
    fn flat() -> Value {
        json!(flow_contracts::flat())
    }
    fn state() -> Value {
        json!({"speakers":[{"id":"game","enabled":true,"fx":false,"threshold":-36,"bands":flat()},
                           {"id":"Mic1","enabled":true,"device":"test","bands":flat()}]})
    }
    #[test]
    fn curve_only_import_and_legacy_favorites_clear_all_five_effects() {
        let mut s = state();
        let row = &mut s["speakers"][0];
        let mut r = flow_contracts::Rack::default();
        for i in 0..5 {
            r.set_step(i, 8);
        }
        r.intensity = 4;
        row["rack"] = json!(r);
        row["autoGain"] = json!(true);
        row["smartVolume"] = json!(true);
        let eq = crate::eq_file::EqFile {
            version: 1,
            rack: None,
            eq_on: None,
            bands: flow_contracts::flat(),
            auto_gain: true,
        };
        assert_eq!(import(row, "测试", &eq), Some(Favorite::Added(0)));
        assert_eq!(rack(row).amounts, [0; 5]);
        assert_eq!(rack(row).enabled, [false; 5]);
        assert_eq!(rack(row).intensity, 4);
        assert!(row["stars"][0]["rack"].is_null());
        assert_eq!(row["smartVolume"], true);
        assert_eq!(row["autoGain"], true);
        row["rack"] = json!(r);
        assert!(!favorite_matches(&row["stars"][0], row));
        apply(&mut s, "game", "load:0", "");
        assert_eq!(rack(&s["speakers"][0]).effective(), [0; 5]);
        assert_eq!(rack(&s["speakers"][0]).intensity, 4);
        let mic = &mut s["speakers"][1];
        mic["gate"] = json!(true);
        assert!(import(mic, "测试", &eq).is_some());
        assert!(mic.get("rack").is_none());
        assert_eq!(mic["gate"], true);
    }
    #[test]
    fn imported_curve_is_saved_once_and_never_overwrites_full_slots() {
        let mut s = state();
        let row = &mut s["speakers"][0];
        row["stars"] = json!([{"name":"保留","bands":flat()},null,null,null,null,null,null,null]);
        let mut eq = crate::eq_file::EqFile {
            version: 1,
            rack: None,
            eq_on: None,
            bands: flow_contracts::flat(),
            auto_gain: false,
        };
        eq.bands[0].gain = 3.;
        assert_eq!(import(row, "  三角洲行动  ", &eq), Some(Favorite::Added(1)));
        assert_eq!(row["stars"][1]["name"], "三角洲行动");
        assert_eq!(row["stars"][1]["bands"], row["bands"]);
        assert_eq!(import(row, "其他名称", &eq), Some(Favorite::Existing(1)));
        assert_eq!(row["stars"][1]["name"], "三角洲行动");
        eq.auto_gain = true;
        assert_eq!(import(row, "三角洲 · 补偿", &eq), Some(Favorite::Added(2)));
        assert_eq!(row["stars"][2]["autoGain"], true);
        for n in 3..SLOTS {
            eq.bands[1].gain = n as f64;
            assert_eq!(import(row, "新曲线", &eq), Some(Favorite::Added(n)));
        }
        let old = row["stars"].clone();
        eq.bands[1].gain = -2.;
        assert_eq!(import(row, "第十一个", &eq), Some(Favorite::Full)); // Ten occupied slots are never evicted.
        assert_eq!(row["stars"], old);
        assert_eq!(row["bands"][1]["gain"], -2.0);
        assert_eq!(row["stars"][0]["name"], "保留");
        let before = row.clone();
        eq.version = 99;
        assert_eq!(import(row, "错误", &eq), None);
        assert_eq!(*row, before);
    }

    #[test]
    fn sorting_keeps_effects_and_empty_slots_and_leaves_audio_unchanged() {
        let mut s = state();
        let mut settings = flow_contracts::Rack::default();
        settings.intensity = 4;
        settings.set_step(1, 6);
        let mut eq = crate::eq_file::EqFile {
            version: 1,
            bands: flow_contracts::flat(),
            rack: Some(settings),
            auto_gain: false,
            eq_on: Some(true),
        };
        let row = &mut s["speakers"][0];
        assert_eq!(import(row, "第一项", &eq), Some(Favorite::Added(0)));
        settings.set_step(3, 9);
        eq.rack = Some(settings);
        assert_eq!(import(row, "第二项", &eq), Some(Favorite::Added(1)));
        apply(&mut s, "game", "move-slot:0", "1");
        assert_eq!(s["speakers"][0]["stars"][0]["name"], "第二项");
        apply(&mut s, "game", "move-slot:1", "9");
        apply(&mut s, "game", "rename:9", "已移动");
        assert_eq!(rack(&s["speakers"][0]).steps()[3], 9);
        assert!(s["speakers"][0]["stars"][1].is_null());
        apply(&mut s, "game", "load:9", "");
        let r = rack(&s["speakers"][0]);
        assert_eq!(r.steps(), [0, 6, 0, 0, 0]);
        assert_eq!(r.intensity, 4);
        assert_eq!(s["speakers"][0]["stars"][9]["name"], "已移动");
        let before = s.clone();
        apply(&mut s, "game", "move-slot:9", "10");
        apply(&mut s, "game", "move-slot:1", "9");
        assert_eq!(s, before);
    }
    #[test]
    fn extend_legacy_presets_without_losing_names() {
        let mut s = state();
        s["speakers"][0]["stars"] = json!([null,null,null,null,{"name":"旧预设","bands":flat()}]);
        apply(&mut s, "game", "save:7", "第八个");
        apply(&mut s, "game", "rename:7", "八");
        apply(&mut s, "game", "remove:10", "");
        let slots = s["speakers"][0]["stars"].as_array().unwrap();
        assert_eq!(slots.len(), SLOTS);
        assert_eq!(slots[4]["name"], "旧预设");
        assert_eq!(slots[7]["name"], "八");
    }
    #[test]
    fn eq_edits_are_bounded_and_preset_is_a_copy() {
        let mut s = state();
        apply(&mut s, "game", "drag:3", "0.9,-2");
        apply(&mut s, "game", "q:3", "0.01");
        apply(&mut s, "game", "save:1", "人声");
        let b = &s["speakers"][0]["bands"][3];
        assert_eq!(b["freq"], 10023.74);
        assert_eq!(b["gain"], 12.);
        assert_eq!(b["q"], 0.1);
        apply(&mut s, "game", "flat", "");
        apply(&mut s, "game", "rename:1", "语音");
        assert!(
            load_bands(&s["speakers"][0]["bands"])
                .iter()
                .all(|b| b.gain == 0.)
        );
        apply(&mut s, "game", "load:1", "");
        assert_eq!(s["speakers"][0]["bands"][3]["gain"], 12.0);
        assert_eq!(s["speakers"][0]["stars"][1]["name"], "语音");
        apply(&mut s, "game", "remove:1", "");
        assert!(s["speakers"][0]["stars"][1].is_null());
    }
    #[test]
    fn reset_only_replaces_the_current_eq_bank() {
        let mut s = state();
        for count in flow_contracts::EQ_LAYOUTS {
            apply(&mut s, "game", "count", &count.to_string());
            let row = &mut s["speakers"][0];
            row["autoGain"] = json!(count % 2 != 0);
            row["stars"] = json!([{"name":"保留","bands":flat()}]);
            let baseline = s.clone();
            for actual in [0, 1, 5, 10, 12, 15, 20, 31] {
                let row = &mut s["speakers"][0];
                row["bands"] = json!(vec![
                    Band {
                        freq: 963.33,
                        gain: 5.23,
                        q: 3.2,
                        kind: Kind::Notch,
                        enabled: false
                    };
                    actual
                ]);
                row["fx"] = json!(false);
                row["eq"] = json!(false);
                let mut expected = baseline.clone();
                expected["speakers"][0]["fx"] = json!(false);
                expected["speakers"][0]["eq"] = json!(false);
                apply(&mut s, "game", "reset", "");
                assert_eq!(s, expected);
            }
            apply(&mut s, "game", "delete:0", "");
            apply(&mut s, "game", "delete:0", "");
            apply(&mut s, "game", "create", "0.73,0.18");
            apply(&mut s, "game", "reset", "");
            assert_eq!(s, baseline);
        }
    }
    #[test]
    fn app_level_controls_are_independent_of_eq_mics_and_mixer_volume() {
        let mut s = state();
        let mic = s["speakers"][1].clone();
        apply(&mut s, "game", "eq", "");
        for (action, value) in [
            ("enhance:1", "5"),
            ("smartVolume", ""),
            ("enhance:4", "7"),
            ("smartStrength", "65"),
        ] {
            apply(&mut s, "game", action, value);
            apply(&mut s, "Mic1", action, value);
        }
        assert_eq!(s["speakers"][1], mic);
        apply(&mut s, "game", "reset", "");
        let r = &s["speakers"][0];
        assert_eq!(r["fx"], true);
        assert_eq!(rack(r).steps()[3], 7);
        assert_eq!(r["smartStrength"], 65);
        assert_eq!(r["smartVolume"], true);
        assert_eq!(rack(r).steps()[0], 5);
        assert!(r["eq"] == true && r["volume"].is_null());
        apply(&mut s, "game", "smartVolume", "");
        assert_eq!(s["speakers"][0]["smartStrength"], 65);
        assert_eq!(s["speakers"][0]["smartVolume"], false);
        assert_eq!(rack(&s["speakers"][0]).steps()[0], 5);
    }
    #[test]
    fn gate_manual_value_is_preserved_and_echo_is_mic_only() {
        let mut s = state();
        apply(&mut s, "game", "auto", "");
        apply(&mut s, "game", "threshold", "-18");
        apply(&mut s, "game", "echo", "");
        apply(&mut s, "Mic1", "echo", "");
        assert_eq!(s["speakers"][0]["threshold"], -36);
        assert_ne!(s["speakers"][0]["echo"], true);
        assert_eq!(s["speakers"][1]["echo"], true);
    }
    #[test]
    fn mode_does_not_enable_processing() {
        let mut s = state();
        let before = s.clone();
        for action in [
            "ai",
            "strength",
            "auto",
            "threshold",
            "gate",
            "echo",
            "denoiseMode",
        ] {
            apply(&mut s, "game", action, "70");
        }
        assert_eq!(s, before);
        apply(&mut s, "Mic1", "denoiseMode", "quality");
        assert_eq!(s["speakers"][1]["denoiseMode"], "quality");
        assert_eq!(s["speakers"][1]["ai"], before["speakers"][1]["ai"]);
        assert_eq!(s["speakers"][1]["fx"], before["speakers"][1]["fx"]);
    }
    #[test]
    fn custom_bands_keep_identity_and_precision() {
        let mut s = state();
        for n in [5, 10, 15, 20, 31] {
            apply(&mut s, "game", "count", &n.to_string());
            assert_eq!(s["speakers"][0]["bands"].as_array().unwrap().len(), n);
        }
        apply(&mut s, "game", "create", "0.5,0.5");
        assert_eq!(s["speakers"][0]["bands"].as_array().unwrap().len(), 31);
        apply(&mut s, "game", "delete:30", "");
        apply(&mut s, "game", "freq:29", "125.55");
        apply(&mut s, "game", "freq:0", "125.55");
        apply(&mut s, "game", "gain:0", "3.24");
        apply(&mut s, "game", "q:0", "1.123");
        apply(&mut s, "game", "kind:29", "notch");
        apply(&mut s, "game", "toggle:29", "");
        apply(&mut s, "game", "autoGain", "");
        apply(&mut s, "game", "save:0", "My EQ");
        apply(&mut s, "game", "count", "5");
        apply(&mut s, "game", "load:0", "");
        let b = load_bands(&s["speakers"][0]["bands"]);
        assert_eq!(b.len(), 30);
        assert_eq!(b[0].freq, b[29].freq);
        assert_eq!(b[0].q, 1.123);
        assert_eq!(b[0].gain, 3.24);
        assert_eq!(b[29].kind, Kind::Notch);
        assert!(!b[29].enabled);
        assert_eq!(s["speakers"][0]["autoGain"], true);
        assert!(
            flow_contracts::equalizer::Response::new(&b)
                .db(b[0].freq)
                .is_finite()
        );
        for i in (0..30).rev() {
            apply(&mut s, "game", &format!("delete:{i}"), "");
        }
        assert_eq!(s["speakers"][0]["bands"], json!([]));
        apply(&mut s, "game", "create", "0.5,0.25");
        assert_eq!(s["speakers"][0]["bands"][0]["gain"], 6.);
    }
}

#[test]
fn favorite_survives_strength_only_changes() {
    let mut r = flow_contracts::Rack::default();
    let saved = json!({"rack":r,"eqOn":true});
    for level in 1..=10 {
        r.intensity = level;
        assert!(favorite_matches(&saved, &json!({"rack":r,"eq":true})));
    }
    r.set_step(1, 7);
    assert!(!favorite_matches(&saved, &json!({"rack":r,"eq":true})));
}
