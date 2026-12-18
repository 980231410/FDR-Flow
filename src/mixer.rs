use crate::{AppChip, AppWindow, Choice, InputBus, MixBus, MixerData, Route, settings};
use serde_json::{Value, json};
use slint::{Color, ComponentHandle, Model, ModelRc, VecModel};

pub fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
pub fn list(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
pub fn active(r: &Value) -> bool {
    r["enabled"] == true && (!s(&r["id"]).starts_with("mic") || !s(&r["device"]).is_empty())
}
pub fn title(id: &str) -> String {
    if id == "smart" {
        return "Smart Switch".into();
    }
    let mut name = id.to_string();
    if let Some(c) = name.get_mut(..1) {
        c.make_ascii_uppercase();
    }
    name
}
pub fn label(row: &Value) -> String {
    if s(&row["id"]).starts_with("mic") && !s(&row["deviceName"]).is_empty() {
        s(&row["deviceName"]).into()
    } else {
        title(s(&row["id"]))
    }
}
pub fn tint(id: &str) -> Color {
    Color::from_argb_encoded(
        0xff000000
            | match id {
                "game" => 0xa79aff,
                "chat" | "stream" => 0x5cdbc5,
                "media" => 0xf7a4d0,
                "browser" => 0x76beff,
                "aux1" => 0xebbb79,
                "aux2" => 0xc5a3ff,
                "aux3" => 0xff96ac,
                "mic1" => 0xfabc73,
                "mic2" => 0xff9985,
                _ => 0x8abfff,
            },
    )
}
fn physical(scan: &Value, input: bool) -> impl Iterator<Item = &Value> {
    list(&scan["devices"])
        .iter()
        .filter(move |d| d["input"] == input && d["virtual"] != true)
}
fn monitor<'a>(state: &Value, scan: &'a Value) -> Option<&'a Value> {
    let find = |id: &Value| physical(scan, false).find(|d| d["id"] == *id);
    if state["monitor"] != "smart" {
        return find(&state["monitor"]);
    }
    list(&state["priority"])
        .iter()
        .find_map(find)
        .or_else(|| physical(scan, false).find(|d| d["default"] == true))
        .or_else(|| physical(scan, false).next())
}
fn assignment<'a>(state: &'a Value, app: &'a Value) -> &'a str {
    let manual = s(&state["ruleEdits"][s(&app["name"]).to_lowercase()]);
    let target = if !manual.is_empty() {
        manual
    } else if app["source"] == "fallback" {
        ""
    } else {
        s(&app["target"])
    };
    if list(&state["speakers"])
        .iter()
        .take(6)
        .any(|r| active(r) && r["id"] == target)
    {
        target
    } else {
        "unassigned"
    }
}
fn cards(state: &Value, scan: &Value, id: &str) -> ModelRc<AppChip> {
    ModelRc::new(VecModel::from(
        list(&scan["apps"])
            .iter()
            .filter(|app| assignment(state, app) == id)
            .map(|a| AppChip {
                name: s(&a["name"]).into(),
                label: s(&a["label"]).into(),
                mismatch: a["mismatch"] == true,
            })
            .collect::<Vec<_>>(),
    ))
}
fn level(v: &Value) -> i32 {
    gain_value(v, "volume")
}

fn gain_value(v: &Value, side: &str) -> i32 {
    v[side].as_i64().unwrap_or(100).clamp(0, 100) as i32
}

pub fn sync(ui: &AppWindow, state: &Value, scan: &Value) {
    let d = ui.global::<MixerData>();
    d.set_smart(state["monitor"] == "smart");
    d.set_output(
        monitor(state, scan)
            .map(|dev| s(&dev["name"]))
            .unwrap_or(if state["monitor"] == "smart" {
                "Smart Switch"
            } else {
                "监听设备已断开"
            })
            .into(),
    );
    let direct = s(&state["fallback"]);
    d.set_fallback(
        match direct {
            "monitor" => "跟随监听",
            "smart" => "Smart Switch",
            _ => physical(scan, false)
                .find(|d| Some(s(&d["id"])) == direct.strip_prefix("physical:"))
                .map(|d| s(&d["name"]))
                .unwrap_or("暂用 Smart Switch"),
        }
        .into(),
    );
    d.set_direct(cards(state, scan, "unassigned"));
    let buses: Vec<_> = list(&state["mixes"])
        .iter()
        .filter(|m| m["enabled"] == true)
        .map(|m| {
            let id = s(&m["id"]);
            MixBus {
                key: id.into(),
                label: format!("{} Mix", title(id)).into(),
                tint: tint(id),
                listening: state["listen"] == id,
            }
        })
        .collect();
    let rows: Vec<_> = list(&state["speakers"])
        .iter()
        .enumerate()
        .filter(|(_, r)| active(r))
        .map(|(index, r)| {
            let id = s(&r["id"]);
            let routes = buses
                .iter()
                .map(|m| {
                    let send = &r["sends"][m.key.as_str()];
                    Route {
                        target: m.key.clone(),
                        mute: send["mute"] == true,
                        volume: level(send),
                        left: gain_value(send, "left"),
                        right: gain_value(send, "right"),
                        expanded: send["expanded"] == true,
                        connected: send.is_object(),
                        tint: m.tint,
                    }
                })
                .collect::<Vec<_>>();
            InputBus {
                meter: (index * 2) as i32,
                key: id.into(),
                label: label(r).into(),
                tint: tint(id),
                mic: id.starts_with("mic"),
                volume: level(r),
                mute: r["mute"] == true,
                fx: r["fx"] == true,
                apps: cards(state, scan, id),
                routes: ModelRc::new(VecModel::from(routes)),
            }
        })
        .collect();
    d.set_mixes(ModelRc::new(VecModel::from(buses)));
    d.set_rows(ModelRc::new(VecModel::from(rows)));
}

// Keep the active TouchArea alive while dragging a fader.
pub fn volume(ui: &AppWindow, state: &mut Value, id: &str, bus: &str, side: &str, value: i32) -> bool {
    if side != "volume" && (bus.is_empty() || !matches!(side, "left" | "right")) {
        return false;
    }
    let Some(r) = row_mut(state, "speakers", id) else {
        return false;
    };
    let v = if bus.is_empty() {
        r
    } else {
        &mut r["sends"][bus]
    };
    let value = value.clamp(0, 100);
    if !v.is_object() || gain_value(v, side) == value {
        return false;
    }
    v[side] = json!(value);
    let rows = ui.global::<MixerData>().get_rows();
    if let Some((i, mut row)) = rows.iter().enumerate().find(|(_, r)| r.key == id) {
        if bus.is_empty() {
            row.volume = value;
            rows.set_row_data(i, row);
        } else if let Some((k, mut route)) =
            row.routes.iter().enumerate().find(|(_, r)| r.target == bus)
        {
            match side {
                "left" => route.left = value,
                "right" => route.right = value,
                _ => route.volume = value,
            }
            row.routes.set_row_data(k, route);
        }
    }
    true
}

pub fn choices(state: &Value, scan: &Value, kind: &str, key: &str) -> Vec<Choice> {
    fn entry(label: &str, cmd: &str, key: &str, extra: &str, active: bool) -> Choice {
        Choice {
            label: label.into(),
            cmd: cmd.into(),
            key: key.into(),
            extra: extra.into(),
            active,
            ..Default::default()
        }
    }
    let mut options = vec![];
    let channels = list(&state["speakers"]);
    let apps = channels.iter().take(6);
    match kind {
        "monitor" => {
            options.push(entry(
                "Smart Switch",
                "monitor",
                "smart",
                "",
                state["monitor"] == "smart",
            ));
            for dev in physical(scan, false) {
                options.push(entry(
                    s(&dev["name"]),
                    "monitor",
                    s(&dev["id"]),
                    "",
                    state["monitor"] == dev["id"],
                ));
            }
        }
        "disable" | "disable-mix" => options.push(Choice {
            danger: true,
            ..entry("停用此通道", kind, key, "", false)
        }),
        "add-mix" => {
            for bus in list(&state["mixes"])
                .iter()
                .filter(|m| m["enabled"] != true)
            {
                let id = s(&bus["id"]);
                options.push(entry(
                    &format!("{} Mix", title(id)),
                    "enable-mix",
                    id,
                    "",
                    false,
                ));
            }
        }
        "mic" | "add" => {
            let slot = channels.iter().skip(6).find(|r| {
                if kind == "mic" {
                    r["id"] == key
                } else {
                    !active(r)
                }
            });
            if let Some(slot) = slot {
                for dev in physical(scan, true) {
                    if channels
                        .iter()
                        .skip(6)
                        .any(|r| active(r) && r["id"] != slot["id"] && r["device"] == dev["id"])
                    {
                        continue;
                    }
                    options.push(entry(
                        s(&dev["name"]),
                        "mic",
                        s(&slot["id"]),
                        s(&dev["id"]),
                        slot["device"] == dev["id"],
                    ));
                }
                if options.is_empty() {
                    options.push(entry("暂无可用的物理麦克风", "noop", "", "", false));
                }
            }
            if kind == "add" {
                let mut divider = !options.is_empty();
                for r in apps.filter(|r| !active(r)) {
                    options.push(Choice {
                        divider,
                        ..entry(&label(r), "enable", s(&r["id"]), "", false)
                    });
                    divider = false;
                }
            }
        }
        _ => (),
    }
    options
}
fn row_mut<'a>(state: &'a mut Value, group: &str, id: &str) -> Option<&'a mut Value> {
    state[group]
        .as_array_mut()?
        .iter_mut()
        .find(|r| r["id"] == id)
}
pub fn apply(state: &mut Value, scan: &Value, cmd: &str, key: &str, extra: &str) {
    match cmd {
        "monitor" => state["monitor"] = json!(key),
        "listen" => state["listen"] = json!(if state["listen"] == key { "off" } else { key }),
        "assign" => settings::assign(state, key, extra),
        "enable-mix" | "disable-mix" => {
            if let Some(bus) = row_mut(state, "mixes", key) {
                bus["enabled"] = json!(cmd == "enable-mix");
            }
            if cmd == "disable-mix" {
                if state["listen"] == key {
                    state["listen"] = list(&state["mixes"])
                        .iter()
                        .find(|m| m["enabled"] == true)
                        .map(|m| m["id"].clone())
                        .unwrap_or(json!("off"));
                }
                if state["windowsInput"] == format!("mix:{key}") {
                    state["windowsInput"] = json!("");
                }
            }
        }
        _ => {
            let Some(r) = row_mut(state, "speakers", key) else {
                return;
            };
            match cmd {
                "enable" | "disable" => r["enabled"] = json!(cmd == "enable"),
                "mic" => {
                    if let Some(dev) = physical(scan, true).find(|d| d["id"] == extra) {
                        r["device"] = dev["id"].clone();
                        r["deviceName"] = dev["name"].clone();
                        r["enabled"] = json!(true);
                    }
                }
                "fx" => r["fx"] = json!(r["fx"] != true),
                "mute" => {
                    let target = if extra.is_empty() {
                        r
                    } else {
                        &mut r["sends"][extra]
                    };
                    if target.is_object() {
                        target["mute"] = json!(target["mute"] != true);
                    }
                }
                "stereo" if r["sends"][extra].is_object() => {
                    let send = &mut r["sends"][extra];
                    send["expanded"] = json!(send["expanded"] != true);
                }
                "connect" => r["sends"][extra] = json!({"volume":100,"mute":false}),
                "disconnect" => {
                    if let Some(sends) = r["sends"].as_object_mut() {
                        sends.remove(extra);
                    }
                }
                _ => (),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn state() -> Value {
        json!({
            "listen":"personal", "windowsInput":"mix:personal","monitor":"smart","priority":["away","usb","hdmi"],
            "speakers":[{"id":"game","enabled":true,"sends":{"personal":{"volume":100,"mute":false}}},
                {"id":"chat","enabled":true,"sends":{}},{"id":"media","enabled":true},{"id":"browser","enabled":true},
                {"id":"aux1","enabled":false},{"id":"aux2","enabled":false},
                {"id":"mic1","enabled":true,"device":""},{"id":"mic2","enabled":false}],
            "mixes":[{"id":"personal","enabled":true},{"id":"stream","enabled":true}],
            "ruleEdits":{},"assignedAt":{}
        })
    }
    #[test]
    fn smart_switch_rejects_virtual_and_unavailable() {
        let mut state = state();
        let scan = json!({"devices":[{"id":"away","input":false,"virtual":true},{"id":"hdmi","default":true,"input":false},{"id":"usb","input":false}]});
        assert_eq!(monitor(&state, &scan).unwrap()["id"], "usb");
        apply(&mut state, &scan, "monitor", "hdmi", "");
        assert_eq!(monitor(&state, &scan).unwrap()["id"], "hdmi");
    }
    #[test]
    fn output_disable_resets_invalid_refs_but_keeps_saved_send() {
        let mut state = state();
        apply(&mut state, &Value::Null, "disable-mix", "personal", "");
        assert_eq!(state["listen"], "stream");
        assert_eq!(state["windowsInput"], "");
        assert_eq!(state["speakers"][0]["sends"]["personal"]["volume"], 100);
        apply(&mut state, &Value::Null, "connect", "game", "stream");
        apply(&mut state, &Value::Null, "mute", "game", "stream");
        assert_eq!(state["speakers"][0]["sends"]["stream"]["mute"], true);
        assert_eq!(state["speakers"][0]["sends"]["personal"]["mute"], false);
        apply(&mut state, &Value::Null, "disconnect", "game", "stream");
        assert!(state["speakers"][0]["sends"].get("stream").is_none());
    }
    #[test]
    fn only_unclaimed_physical_microphones_are_offered() {
        let mut state = state();
        let scan = json!({"devices":[{"id":"mic","input":true,"name":"Mic X"},{"id":"vir","input":true,"virtual":true}]});
        assert!(!active(&state["speakers"][6]));
        let entries = choices(&state, &scan, "add", "");
        assert_eq!(entries[0].extra, "mic");
        assert!(entries[1].divider);
        apply(&mut state, &scan, "mic", "mic1", "mic");
        assert_eq!(label(&state["speakers"][6]), "Mic X");
        assert!(
            choices(&state, &scan, "add", "")
                .iter()
                .all(|c| c.cmd != "mic")
        );
    }
    #[test]
    fn card_assignment_uses_same_override_as_rules() {
        let mut state = state();
        let app = json!({"name":"OBS64.exe","target":"smart","source":"builtin"});
        assert_eq!(assignment(&state, &app), "unassigned");
        apply(&mut state, &Value::Null, "assign", "OBS64.exe", "chat");
        assert_eq!(assignment(&state, &app), "chat");
        apply(&mut state, &Value::Null, "assign", "obs64.exe", "");
        assert_eq!(assignment(&state, &app), "unassigned");
    }
}
