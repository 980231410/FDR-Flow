//! UI-only selection, audition and preset dialogs. A held audition never edits the
//! profile. Commit the wheel's Q change once on a normal release, not during preview.
use super::*;
use crate::eq_file::EqFile;
use flow_contracts::{Band, MAX_BANDS};
pub(super) struct Solo {
    id: String,
    index: usize,
    band: Band,
    original_q: f64,
}
impl Solo {
    pub fn refresh(&self) {
        send(
            json!({"cmd":"audition","id":self.id,"band":self.index,"freq":self.band.freq,"q":self.band.q}),
        );
    }
    fn notify(&self, ui: &AppWindow) {
        let fx = ui.global::<EffectsData>();
        fx.set_audition_band(effects::band_data(&[self.band]).remove(0));
        fx.set_solo(self.index as i32);
        self.refresh();
    }
}
impl Session {
    // Pointer motion changes just one point. Do not rebuild the entire channel,
    // preset list, device picker and every formatted label on each mouse sample.
    fn drag_point(&mut self, ui: &AppWindow, shared: &Shared, index: usize, value: &str) {
        let fx = ui.global::<EffectsData>();
        let Some(i) = effects::selected_index(&self.state, &self.selected) else {
            return;
        };
        let row = &mut self.state["speakers"][i];
        if self.solo.is_some() || fx.get_active_id() != s(&row["id"]) {
            return;
        }
        let Some(item) = row["bands"].get_mut(index) else {
            return;
        };
        let Ok(mut band) = <Band as serde::Deserialize>::deserialize(&*item) else {
            return;
        };
        let before = band;
        if !effects::edit(&mut band, "drag", value) || before == band {
            return;
        }
        *item = json!(band);
        let id = fx.get_active_id();
        let enable_fx = row["fx"] != true;
        let enable_eq = row["eq"] != true;
        if enable_fx {
            row["fx"] = json!(true);
        }
        if enable_eq {
            row["eq"] = json!(true);
        }
        if enable_fx {
            self.edit(&id, "", "fx", json!(true));
            fx.set_fx_on(true);
        }
        if enable_eq {
            self.edit(&id, "", "eq", json!(true));
            fx.set_eq_on(true);
        }
        self.edit(&id, "", "band", json!([index, band]));
        self.schedule(ui, shared);
        fx.set_saved_idx(-1);
        fx.set_variant_idx(-1);
        fx.get_bands()
            .set_row_data(index, effects::band_data(&[band]).remove(0));
        effects::replot(ui, &self.state, &self.selected, &self.eq_plot);
    }
    pub fn stop_audition(&mut self, ui: &AppWindow) -> Option<Solo> {
        let solo = self.solo.take()?;
        ui.global::<EffectsData>().set_solo(-1);
        effects::replot(ui, &self.state, &self.selected, &self.eq_plot);
        request("audition");
        Some(solo)
    }
    fn start_audition(&mut self, ui: &AppWindow, index: usize) {
        let Some(i) = effects::selected_index(&self.state, &self.selected) else {
            return;
        };
        let row = &self.state["speakers"][i];
        let Ok(band) = serde_json::from_value::<Band>(row["bands"][index].clone()) else {
            return;
        };
        let id = s(&row["id"]).to_owned();
        if !band.valid() {
            return;
        }
        self.save();
        self.solo = Some(Solo {
            id,
            index,
            band,
            original_q: band.q,
        });
        self.solo.as_ref().unwrap().notify(ui);
        effects::replot(ui, &self.state, &self.selected, &self.eq_plot);
    }
}
pub(super) fn notice(ui: &AppWindow, msg: &str) {
    let fx = ui.global::<EffectsData>();
    let seq = fx.get_notice_sequence().wrapping_add(1);
    fx.set_notice_sequence(seq);
    fx.set_notice(msg.into());
    let weak = ui.as_weak();
    slint::Timer::single_shot(Duration::from_millis(3400), move || {
        if let Some(ui) = weak.upgrade() {
            let fx = ui.global::<EffectsData>();
            if fx.get_notice_sequence() == seq {
                fx.set_notice("".into());
            }
        }
    });
}
fn file_dialog(ui: &AppWindow, data: &mut Session, mode: &str) {
    let fx = ui.global::<EffectsData>();
    if fx.get_file_busy() {
        return;
    }
    let Some(i) = effects::selected_index(&data.state, &data.selected) else {
        return;
    };
    let row = &data.state["speakers"][i];
    let id = s(&row["id"]).to_owned();
    let Ok(bank) = EqFile::from_row(row) else {
        notice(ui, "预设参数无效");
        return;
    };
    let Some(owner) = native_window(ui).map(|h| h as usize) else {
        notice(ui, "无法打开文件选择器");
        return;
    };
    data.stop_audition(ui);
    data.save();
    let operation = mode.to_string();
    let auto_gain = fx.get_auto_gain();
    let mic = fx.get_mic();
    let weak = ui.as_weak();
    fx.set_file_busy(true);
    let task = thread::Builder::new()
        .name("Flow EQ files".into())
        .spawn(move || {
            let work = (|| -> anyhow::Result<Option<(String, Option<(String, String)>)>> {
                let Some((path, only_eq)) = eq_file::choose(owner, &operation)? else {
                    return Ok(None);
                };
                if operation == "import" {
                    let (mut preset, sonar, name) = EqFile::read_for_channel(&path, auto_gain)?;
                    if (mic || only_eq) && preset.rack.is_some() {
                        preset.rack = None;
                        preset.auto_gain = auto_gain;
                    }
                    let is_fac = path
                        .extension()
                        .is_some_and(|s| s.eq_ignore_ascii_case("fac"));
                    let msg = if sonar {
                        format!("已导入 Sonar 的 {} 个 EQ 频段", preset.bands.len())
                    } else if is_fac {
                        if mic || only_eq {
                            format!("已导入 FxSound 的 {} 个 EQ 频段", preset.bands.len())
                        } else {
                            format!("已导入 FxSound 的 {} 个频段及音效", preset.bands.len())
                        }
                    } else {
                        format!("已导入 {} 个频段", preset.bands.len())
                    };
                    Ok(Some((msg, Some((name, serde_json::to_string(&preset)?)))))
                } else {
                    let fac = operation == "fac";
                    bank.save(&path, fac)?;
                    let status = if fac {
                        "已导出 FxSound 预设"
                    } else {
                        "已导出 FDR Flow 预设"
                    };
                    Ok(Some((status.into(), None)))
                }
            })();
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let fx = ui.global::<EffectsData>();
                fx.set_file_busy(false);
                match work {
                    Ok(None) => (),
                    Err(e) => notice(&ui, &format!("预设操作失败 · {e:#}")),
                    Ok(Some((message, bytes))) => {
                        if let Some((name, bytes)) = bytes {
                            if fx.get_active_id() != id || ui.get_page() != "effects" {
                                notice(&ui, "通道已切换，未导入预设");
                                return;
                            }
                            fx.invoke_import_preset(name.into(), bytes.into(), message.into());
                            return;
                        }
                        notice(&ui, &message);
                    }
                }
            });
        });
    if task.is_err() {
        fx.set_file_busy(false);
        notice(ui, "无法启动文件选择器");
    }
}
pub fn bind(ui: &AppWindow, session: &Shared) {
    let weak = ui.as_weak();
    let shared = session.clone();
    ui.global::<EffectsData>()
        .on_import_preset(move |name, bytes, message| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let mut data = shared.borrow_mut();
            let fx = ui.global::<EffectsData>();
            let Some(i) = effects::selected_index(&data.state, &data.selected) else {
                return;
            };
            if data.solo.is_some()
                || ui.get_page() != "effects"
                || fx.get_active_id() != s(&data.state["speakers"][i]["id"])
            {
                notice(&ui, "通道状态已变化，未应用预设");
                return;
            }
            let old = data.state["speakers"][i].clone();
            let result = serde_json::from_str::<EqFile>(&bytes)
                .ok()
                .and_then(|eq| effects::import(&mut data.state["speakers"][i], &name, &eq));
            let info = match result {
                Some(effects::Favorite::Added(i)) => format!("已收藏到第 {} 位", i + 1),
                Some(effects::Favorite::Existing(i)) => format!("已在第 {} 个收藏位", i + 1),
                Some(effects::Favorite::Full) => "收藏已满，未覆盖原有预设".into(),
                None => {
                    notice(&ui, "预设参数无效，未导入");
                    return;
                }
            };
            if old != data.state["speakers"][i] {
                data.eq_undo = Some((s(&old["id"]).to_owned(), old));
                data.changed(&ui, &shared);
                data.save();
            }
            fx.set_selected_band(-1);
            data.refresh(&ui);
            notice(&ui, &format!("{message} · {info}"));
        });
    let weak = ui.as_weak();
    ui.global::<EffectsData>().on_hit(move |x, y, w, h| {
        weak.upgrade()
            .map_or(-1, |ui| effects::hit(&ui, x, y, w, h))
    });
    let weak = ui.as_weak();
    let shared = session.clone();
    ui.global::<EffectsData>().on_replot(move || {
        if let Some(ui) = weak.upgrade()
            && let Ok(s) = shared.try_borrow()
        {
            effects::replot(&ui, &s.state, &s.selected, &s.eq_plot);
        }
    });
    let weak = ui.as_weak();
    let shared = session.clone();
    ui.global::<EffectsData>().on_change(move |key, value| {
        let Some(ui) = weak.upgrade() else { return };
        let mut lock = shared.borrow_mut();
        let data = &mut *lock;
        let fx = ui.global::<EffectsData>();
        if let Some(index) = key
            .strip_prefix("drag:")
            .and_then(|s| s.parse::<usize>().ok())
        {
            data.drag_point(&ui, &shared, index, &value);
            return;
        }
        match key.as_str() {
            "end-drag" => {
                data.save();
                data.refresh(&ui);
                return;
            }
            "commit" => {
                data.save();
                return;
            }
            "file" => {
                file_dialog(&ui, data, &value);
                return;
            }
            "solo" => {
                if let Ok(i) = value.parse::<usize>() {
                    data.start_audition(&ui, i)
                }
                return;
            }
            "solo-q" | "sweep" => {
                let Some(preview) = data.solo.as_mut() else {
                    return;
                };
                let Some(n) = value.parse::<f64>().ok().filter(|n| n.is_finite()) else {
                    return;
                };
                if key == "solo-q" {
                    preview.band.q =
                        ((preview.band.q + 0.1 * n).clamp(0.1, 12.) * 1000.).round() / 1000.;
                } else {
                    preview.band.freq = flow_contracts::equalizer::frequency(n);
                }
                preview.notify(&ui);
                effects::replot(&ui, &data.state, &data.selected, &data.eq_plot);
                return;
            }
            "release" | "cancel" => {
                if let Some(solo) = data.stop_audition(&ui)
                    && key == "release"
                    && solo.original_q != solo.band.q
                    && fx.get_active_id() == solo.id
                    && let Some(i) = effects::selected_index(&data.state, &data.selected)
                    && let Some(b) = data.state["speakers"][i]["bands"].get_mut(solo.index)
                {
                    b["q"] = json!(solo.band.q);
                    let bands = data.state["speakers"][i]["bands"].clone();
                    data.edit(&solo.id, "", "bands", bands);
                    data.schedule(&ui, &shared);
                    data.refresh(&ui);
                }
                return;
            }
            "select" => {
                data.stop_audition(&ui);
                data.selected = value.to_string();
                fx.set_selected_band(-1);
            }
            "mix" => {
                data.go(&ui, "mix", "");
                return;
            }
            _ => {
                if data.solo.is_some() {
                    return;
                }
                let Some(i) = effects::selected_index(&data.state, &data.selected) else {
                    return;
                };
                let old = data.state["speakers"][i].clone();
                let id = s(&old["id"]);
                let count = list(&old["bands"]).len();
                if key == "create" && count >= MAX_BANDS {
                    notice(&ui, "最多 31 个频段，请先删除一个节点");
                    return;
                }
                if key == "undo" {
                    if let Some((channel, bank)) = data.eq_undo.take()
                        && channel == id
                    {
                        for f in [
                            "eq",
                            "fx",
                            "bands",
                            "autoGain",
                            "eqLayout",
                            "rack",
                            "smartVolume",
                        ] {
                            data.state["speakers"][i][f] = bank[f].clone();
                        }
                    }
                } else {
                    effects::apply(&mut data.state, &data.selected, &key, &value);
                }
                let row = &data.state["speakers"][i];
                if old == *row {
                    return;
                }
                let action = key.split(':').next().unwrap_or("");
                if matches!(
                    action,
                    "count" | "flat" | "reset" | "load" | "delete" | "create"
                ) {
                    data.eq_undo = Some((id.to_owned(), old.clone()));
                }
                match action {
                    "create" => fx.set_selected_band(count as i32),
                    "delete" | "undo" | "load" | "count" | "flat" | "reset" => {
                        fx.set_selected_band(-1)
                    }
                    _ => (),
                }
                if row["stars"] != old["stars"] {
                    data.changed(&ui, &shared);
                } else {
                    for f in [
                        "fx",
                        "ai",
                        "echo",
                        "gate",
                        "auto",
                        "eq",
                        "rack",
                        "smartVolume",
                        "smartStrength",
                        "denoiseMode",
                        "strength",
                        "threshold",
                        "autoGain",
                        "eqLayout",
                        "bands",
                    ] {
                        let val = &data.state["speakers"][i][f];
                        if val != &old[f] {
                            data.edit(id, "", f, val.clone());
                        }
                    }
                    if !data.edits.is_empty() || !data.patches {
                        data.schedule(&ui, &shared);
                    }
                }
            }
        }
        data.refresh(&ui);
    });
}
