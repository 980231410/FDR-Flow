//! Channel effects and EQ editing. All values are stored in the engine's state format.
use crate::{AppWindow, EffectsData, FxBand, FxTab, SettingsItem};
use serde_json::{Value, json};
use slint::{Color, ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::f64::consts::TAU;
use std::fmt::Write;

const FLAT: [i32; 10] = [32, 64, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
const SLOTS: usize = 8;

fn active(row: &Value) -> bool {
    row["enabled"] == true && (!mic(row) || !row["device"].as_str().unwrap_or("").is_empty())
}
fn mic(row: &Value) -> bool {
    row["id"].as_str().unwrap_or("").starts_with("mic")
}
pub(crate) fn selected_index(state: &Value, selected: &str) -> Option<usize> {
    let rows = state["speakers"].as_array()?;
    rows.iter()
        .position(|s| active(s) && s["id"] == selected)
        .or_else(|| rows.iter().position(active))
}

fn tab(row: &Value) -> FxTab {
    let id = row["id"].as_str().unwrap_or("");
    let (mut title, rgb, icon) = match id {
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
            "麦克风",
            if id == "mic1" { 0xffbf7c } else { 0xfa997b },
            "M8 6C8 1 16 1 16 6V12C16 17 8 17 8 12Z M5 11V12C5 21 19 21 19 12V11 M12 19V22",
        ),
    };
    if mic(row) {
        title = row["deviceName"]
            .as_str()
            .filter(|n| !n.is_empty())
            .unwrap_or(title);
    }
    FxTab {
        id: id.into(),
        title: row["alias"].as_str().filter(|a| !a.is_empty()).unwrap_or(title).into(),
        tint: Color::from_argb_encoded(0xff000000u32 | rgb),
        icon: icon.into(),
    }
}

fn flat() -> Value {
    Value::Array(
        FLAT.iter()
            .map(|freq| json!({"freq":freq,"gain":0,"q":1.15}))
            .collect(),
    )
}

// Same RBJ peaking filter cascade as the engine, sampled logarithmically at 48 kHz.
// Only rebuild the SVG path when the coefficients change, never on telemetry ticks.
fn response(bands: &[FxBand], height: f32) -> SharedString {
    let h = height.max(1.0) as f64;
    let omega = TAU / 48000.0;
    let stages: Vec<_> = bands
        .iter()
        .filter_map(|band| {
            let gain = band.gain.parse::<f64>().ok()?;
            if gain == 0.0 {
                return None;
            }
            let w = omega * band.freq.parse::<f64>().ok()?;
            let a = 10_f64.powf(gain / 40.0);
            let alpha2 = w.sin() / band.q.parse::<f64>().ok()?;
            Some((2.0 * w.cos(), alpha2 * a, alpha2 / a))
        })
        .collect();
    if stages.is_empty() {
        let y = h / 2.;
        return format!("M0 {y}L600 {y}").into();
    }
    let mut path = String::with_capacity(8000);
    for i in 0..=600 {
        let w = omega * 20.0 * 10_f64.powf(i as f64 / 200.0);
        let (sin, cos) = w.sin_cos();
        let db: f64 = stages
            .iter()
            .map(|&(b, a1, a2)| {
                let z = (2.0 * cos - b).powi(2);
                10.0 * ((z + (a1 * sin).powi(2)) / (z + (a2 * sin).powi(2))).log10()
            })
            .sum();
        let _ = write!(
            &mut path,
            "{}{} {:.3}",
            if i == 0 { "M" } else { "L" },
            i,
            (12.0 - db) * h / 24.0
        );
    }
    path.into()
}

fn band_data(bands: &Value) -> Vec<FxBand> {
    FLAT.iter()
        .enumerate()
        .map(|(i, &fallback)| {
            let b = &bands[i];
            let freq = b["freq"]
                .as_f64()
                .unwrap_or(fallback as f64)
                .clamp(20., 20000.);
            let gain = b["gain"].as_f64().unwrap_or(0.).clamp(-12., 12.);
            let q = b["q"].as_f64().unwrap_or(1.15).clamp(0.1, 12.);
            FxBand {
                px: ((freq / 20.0).log10() / 3.0) as f32,
                py: ((12.0 - gain) / 24.0) as f32,
                freq: format!("{freq:.0}").into(),
                gain: format!("{gain:.1}").into(),
                q: format!("{q:.2}").into(),
            }
        })
        .collect()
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

pub fn sync(ui: &AppWindow, state: &Value, scan: &Value, selected: &str) {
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
        fx.set_active_id("".into());
        return;
    };
    let s = &state["speakers"][i];
    fx.set_active_index(i as i32);
    fx.set_active_id(s["id"].as_str().unwrap_or("").into());
    fx.set_mic(mic(s));
    fx.set_fx_on(s["fx"] == true);
    fx.set_eq_on(s["eq"] == true);
    fx.set_mode((if s["denoiseMode"] == "quality" { "quality" } else { "performance" }).into());
    fx.set_ai_on(mic(s) && s["ai"] == true);
    fx.set_echo_on(mic(s) && s["echo"] == true);
    if mic(s) {
        let item = |id: &str, title: &str| SettingsItem { id:id.into(), title:title.into(), ..Default::default() };
        let mut outputs = vec![item("", "跟随混音监听设备"), item("default", "跟随 Windows 默认输出")];
        for d in crate::mixer::list(&scan["devices"]).iter().filter(|d|d["input"]==false && d["virtual"]!=true) {
            outputs.push(item(crate::mixer::s(&d["id"]),crate::mixer::s(&d["name"])));
        }
        let id=crate::mixer::s(&s["echoDevice"]);
        fx.set_echo_current(outputs.iter().find(|v|v.id==id).cloned().unwrap_or_else(||item(id,"外放设备已断开")));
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
    let bands = band_data(&s["bands"]);
    if !fx.get_bands().iter().eq(bands.iter().cloned()) {
        if fx.get_curve().is_empty() {
            let weak = ui.as_weak();
            fx.on_replot(move || {
                if let Some(ui) = weak.upgrade() {
                    let fx = ui.global::<EffectsData>();
                    fx.set_curve(response(
                        &fx.get_bands().iter().collect::<Vec<_>>(),
                        fx.get_plot_height(),
                    ));
                }
            });
        }
        fx.set_curve(response(&bands, fx.get_plot_height()));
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
                && band_data(&preset["bands"])
                    .iter()
                    .cloned()
                    .eq(fx.get_bands().iter())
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

// Clamp the edit to the plotting domain. A minimum separation keeps points in
// frequency order, including when editing through the keyboard or text fields.
fn edit_band(bands: &mut Value, i: usize, field: &str, input: &str) -> bool {
    if i >= FLAT.len() {
        return false;
    }
    let num = |s: &str| s.trim().parse::<f64>().ok().filter(|v| v.is_finite());
    let b = &bands[i];
    let mut f = b["freq"].as_f64().unwrap_or(FLAT[i] as f64);
    let mut g = b["gain"].as_f64().unwrap_or(0.);
    let mut q = b["q"].as_f64().unwrap_or(1.15);
    if field == "drag" {
        let Some((x, y)) = input.split_once(',') else {
            return false;
        };
        let (Some(x), Some(y)) = (num(x), num(y)) else {
            return false;
        };
        f = 20.0 * 10_f64.powf(3.0 * x.clamp(0., 1.));
        g = 12. - 24. * y;
    } else {
        let Some(n) = num(input) else { return false };
        match field {
            "freq" => f = n,
            "gain" => g = n,
            "q" => q = n,
            "step-q" => q += n * 0.1,
            "step-gain" => g += n * 0.5,
            "step-freq" => f *= 1. + n * 0.05,
            _ => return false,
        }
    }
    let lo = if i == 0 {
        20.
    } else {
        (bands[i - 1]["freq"].as_f64().unwrap_or(FLAT[i - 1] as f64) * 1.075).ceil()
    };
    let hi = if i == FLAT.len() - 1 {
        20000.
    } else {
        (bands[i + 1]["freq"].as_f64().unwrap_or(FLAT[i + 1] as f64) / 1.075).floor()
    };
    // Imported presets may have overlapping points.
    f = if lo <= hi {
        f.round().clamp(lo, hi)
    } else {
        f.round()
    }
    .clamp(20., 20000.);
    g = (g * 10.).round().clamp(-120., 120.) / 10.;
    q = (q * 100.).round().clamp(10., 1200.) / 100.;
    bands[i] = json!({"freq":f as u32,"gain":g,"q":q});
    true
}

pub fn apply(state: &mut Value, selected: &str, key: &str, value: &str) {
    let Some(index) = selected_index(state, selected) else {
        return;
    };
    let row = &mut state["speakers"][index];
    let (action, idx) = key.split_once(':').unwrap_or((key, ""));
    if !mic(row) && matches!(action,"ai"|"gate"|"auto"|"echo"|"strength"|"threshold"|"denoiseMode") {
        return;
    }
    match action {
        "denoiseMode" => {
            if matches!(value,"performance"|"quality") {
                row["denoiseMode"] = json!(value);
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
                    if preset["bands"].as_array().map(Vec::len) != Some(FLAT.len()) {
                        return;
                    }
                    row["bands"] = preset["bands"].clone();
                    row["eq"] = json!(true);
                }
                _ => {
                    let name: String = value.trim().chars().take(16).collect();
                    if name.is_empty() || (action == "rename" && preset.is_null()) {
                        return;
                    }
                    let bands = if action == "rename" {
                        &preset["bands"]
                    } else {
                        &row["bands"]
                    };
                    row["stars"][slot] = json!({"name":name,"bands":bands});
                    return;
                }
            }
        }
        "fx" => {}
        "eq" | "ai" | "gate" | "auto" | "echo" => {
            row[action] = json!(row[action] != true);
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
        "flat" => {
            row["bands"] = flat();
        }
        _ => {
            let Ok(i) = idx.parse() else { return };
            if row["bands"].as_array().map(Vec::len) != Some(FLAT.len()) {
                row["bands"] = flat();
            }
            if !edit_band(&mut row["bands"], i, action, value) {
                return;
            }
            row["eq"] = json!(true);
        }
    }
    row["fx"] = json!(true);
}

#[cfg(test)]
mod tests {
    use super::*;
    fn state() -> Value {
        json!({"speakers":[{"id":"game","enabled":true,"fx":false,"threshold":-36,"bands":flat()},
                           {"id":"mic1","enabled":true,"device":"test","bands":flat()}]})
    }
    #[test]
    fn extend_legacy_presets_without_losing_names() {
        let mut s = state();
        s["speakers"][0]["stars"] = json!([null,null,null,null,{"name":"旧预设","bands":flat()}]);
        apply(&mut s, "game", "save:7", "第八个");
        apply(&mut s, "game", "rename:7", "八");
        apply(&mut s, "game", "remove:8", "");
        let slots = s["speakers"][0]["stars"].as_array().unwrap();
        assert_eq!(slots.len(), 8);
        assert_eq!(slots[4]["name"], "旧预设");
        assert_eq!(slots[7]["name"], "八");
    }
    #[test]
    fn eq_edits_are_bounded_and_preset_is_a_copy() {
        let mut s = state();
        apply(&mut s, "game", "drag:3", "0.9,-2");
        apply(&mut s, "game", "q:3", "0.01");
        apply(&mut s, "game", "save:1", "人声");
        assert_eq!(
            s["speakers"][0]["bands"][3],
            json!({"freq":465,"gain":12.0,"q":0.1})
        );
        apply(&mut s, "game", "flat", "");
        apply(&mut s, "game", "rename:1", "语音");
        assert_eq!(s["speakers"][0]["bands"], flat());
        apply(&mut s, "game", "load:1", "");
        assert_eq!(s["speakers"][0]["bands"][3]["gain"], 12.0);
        assert_eq!(s["speakers"][0]["stars"][1]["name"], "语音");
        apply(&mut s, "game", "remove:1", "");
        assert!(s["speakers"][0]["stars"][1].is_null());
    }
    #[test]
    fn gate_manual_value_is_preserved_and_echo_is_mic_only() {
        let mut s = state();
        apply(&mut s, "game", "auto", "");
        apply(&mut s, "game", "threshold", "-18");
        apply(&mut s, "game", "echo", "");
        apply(&mut s, "mic1", "echo", "");
        assert_eq!(s["speakers"][0]["threshold"], -36);
        assert_ne!(s["speakers"][0]["echo"], true);
        assert_eq!(s["speakers"][1]["echo"], true);
    }
    #[test]
    fn mode_does_not_enable_processing() {
        let mut s=state();
        let before=s.clone();
        for action in ["ai","strength","auto","threshold","gate","echo","denoiseMode"] {
            apply(&mut s,"game",action,"70");
        }
        assert_eq!(s,before);
        apply(&mut s,"mic1","denoiseMode","quality");
        assert_eq!(s["speakers"][1]["denoiseMode"],"quality");
        assert_eq!(s["speakers"][1]["ai"],before["speakers"][1]["ai"]);
        assert_eq!(s["speakers"][1]["fx"],before["speakers"][1]["fx"]);
    }
    #[test]
    fn flat_response_is_unity() {
        assert_eq!(response(&band_data(&flat()), 100.).as_str(), "M0 50L600 50");
    }
}
