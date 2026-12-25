use crate::{
    AppWindow, DelayInfo, DelayRow,
    mixer::{active, label, list, s, tint},
};
use serde_json::Value;
use slint::{Model, ModelRc, VecModel};

fn n(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.)
}
fn sum(v: &Value, keys: &[&str]) -> f64 {
    keys.iter().map(|k| n(&v[k])).sum()
}
fn time(v: &Value, on: bool) -> String {
    if !on {
        "关闭".into()
    } else if v.is_null() {
        "—".into()
    } else if n(v) > 0. && n(v) < 0.01 {
        "<0.01".into()
    } else {
        format!("{:.2}", n(v))
    }
}
fn delay(state: &Value, details: &Value, i: usize, r: &Value, expanded: bool) -> DelayInfo {
    let input = &details["inputs"][i];
    let fx = &input["effects"];
    let mut longest = None::<f64>;
    let mic = s(&r["id"]).starts_with("Mic");
    let enabled = r["fx"] == true;
    let high = enabled && mic && r["ai"] == true;
    let ai = high && n(&r["strength"]) > 0.;
    let echo = enabled && mic && r["echo"] == true;
    let base = sum(input, &["capture", "queue", "frame", "model", "other"])
        + sum(fx, &["web", "highPass", "denoise", "eq", "gate", "smartVolume", "enhancement"]);
    let mut parts = Vec::new();
    let mut part = |key: &str, v: &Value, on: bool| {
        if !expanded || input.is_null() { return; }
        parts.push(DelayRow {
            a: key.into(),
            b: time(v, on).into(),
            ..Default::default()
        })
    };
    if mic {
        part("采集目标", &input["capture"], true);
    }
    part("输入队列 · 平滑", &input["queue"], true);
    part("半帧等待 · 估算", &input["frame"], true);
    if mic {
    part("回声消除", &fx["web"], echo);
    part("高通滤波", &fx["highPass"], high);
    part("AI 降噪算法", &input["model"], ai);
    part("AI 降噪计算", &fx["denoise"], ai);
    }
    part("均衡器", &fx["eq"], enabled && r["eq"] == true);
    if mic {
        part("噪声门", &fx["gate"], enabled && r["gate"] == true);
    } else {
        part("智能音量", &fx["smartVolume"], enabled && r["smartVolume"] == true && n(&r["smartStrength"]) > 0.);
        part("音效增强", &fx["enhancement"], enabled && r["eq"] == true && crate::effects::rack(r).effective() != [0; 5]);
    }
    part("同步与等待", &input["other"], true);
    let mut paths = vec![];
    let audible = r["mute"] != true && n(&r["volume"]) > 0.;
    if input.is_object() && audible {
        for (k, out) in list(&details["outputs"]).iter().enumerate() {
            let Some(bus) = (if k == 5 {
                list(&state["mixes"])
                    .iter()
                    .find(|m| m["id"] == state["listen"])
            } else {
                state["mixes"].get(k)
            }) else {
                continue;
            };
            let send = &r["sends"][s(&bus["id"])];
            if out.is_null()
                || bus["enabled"] != true
                || send["mute"] == true
                || n(&send["volume"]) == 0.
                || (send["left"] == 0 && send["right"] == 0)
            {
                continue;
            }
            let total = base + sum(out, &["mix", "queue", "render"]);
            if longest.is_none() {
                part("混音处理", &out["mix"], true);
            }
            if !expanded {longest = Some(total.max(longest.unwrap_or_default())); continue;}
            let name = if k == 5 {
                "物理监听".into()
            } else {
                crate::mixer::mix_label(bus)
            };
            paths.push(DelayRow {
                a: name.into(),
                b: time(&out["queue"], true).into(),
                c: time(&out["render"], k == 5).replace("关闭", "—").into(),
                d: format!("{total:.2}").into(),
            });
            longest = Some(total.max(longest.unwrap_or_default()));
        }
    }
    if expanded && input.is_object() {
        let mut note=|label:&str,text:String|parts.push(DelayRow{a:label.into(),b:text.into(),c:"note".into(),..Default::default()});
        let reserve = &input["reserve"];
        if n(&reserve["target"]) > 0. {
            let status = match reserve["phase"].as_u64() {
                Some(2) => "断供", Some(3) => "补充中", Some(1) => "正常", _ => "预填"
            };
            note("输入储备 · 起始 / 当前",format!("{} / {} ms · {status}",n(&reserve["start"]),n(&reserve["target"])));
        }
        let missed=input["missed"].as_u64().unwrap_or(0);
        if missed>0 {note("音效未就绪",format!("{missed} 块"));}
        let blocks=&input["blocks"];
        let missing=blocks["missing"].as_u64().unwrap_or(0);
        if missing>0 {
            note("输入缺口",format!("{:.1} ms",missing as f64/48.));
        }
        let drift=blocks["rateDelta"].as_i64().unwrap_or(0);
        if drift!=0 {note("速率微调",format!("{drift:+} 帧"));}
        let out=&details["outputs"][5];
        if paths.iter().any(|p|p.a=="物理监听") && out["padding"].as_f64().is_some_and(|v|v>=0.) {
            if n(&out["reserve"]["target"])>0. {
                note("监听储备 · 起始 / 当前",format!("{} / {} ms",n(&out["reserve"]["start"]),n(&out["reserve"]["target"])));
            }
            if n(&out["periodFrames"])>0. {
                note("设备周期 / 容量",format!("{:.2} / {:.2} ms",n(&out["periodFrames"])/48.,n(&out["capacityFrames"])/48.));
                note("提交前后实测",format!("{:.2} / {:.2} ms",n(&out["padding"]),n(&out["afterFrames"])/48.));
            } else {
                note("填充估计 · 不累加",format!("{:.2} ms",n(&out["padding"])));
            }
            let reason=match out["reason"].as_u64(){
                Some(1)=>"回调迟到",Some(2)=>"队列调整",Some(3)=>"上游断流",
                Some(4)=>"播放升档",Some(5)=>"稳定回落",_=>"稳定"
            };
            note("监听缓冲",reason.to_string());
            note("欠载次数 / 丢帧",format!("{} / {}",n(&out["underruns"]),n(&out["dropped"])));
        }
    }
    DelayInfo {
        label: label(r).into(),
        value: longest.map_or_else(|| "— ms".into(), |t| format!("{t:.0} ms").into()),
        tint: tint(s(&r["id"])),
        summary: (if !audible {
            "通道已静音"
        } else if input.is_null() {
            "暂无输入信号"
        } else {
            "暂无活动输出"
        })
        .into(),
        parts: if expanded {ModelRc::new(VecModel::from(parts))} else {ModelRc::default()},
        paths: if expanded {ModelRc::new(VecModel::from(paths))} else {ModelRc::default()},
    }
}
pub fn sync(ui: &AppWindow, state: &Value, levels: &Value) {
    let items = list(&state["speakers"])
        .iter()
        .enumerate()
        .filter(|(_, r)| active(r))
        .enumerate()
        .map(|(slot,(i, r))| delay(state, &levels["details"], i, r, ui.get_hovered()==slot as i32))
        .collect::<Vec<_>>();
    let old = ui.get_delays();
    if old.row_count() == items.len() {
        for (i, item) in items.into_iter().enumerate() {
            if old.row_data(i).as_ref() != Some(&item) {
                old.set_row_data(i, item);
            }
        }
    } else {
        ui.set_delays(ModelRc::new(VecModel::from(items)));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn longest_active_path() {
        let r = json!({"id":"game","volume":90,"sends":{"personal":{"volume":100},"stream":{"mute":true,"volume":100}}});
        let details = json!({"inputs":[{"queue":1,"frame":3,"effects":{"eq":0.1}}],"outputs":[{"queue":2},{"queue":55},null,null,null,{"render":10}]});
        let mut state = json!({"mixes":[{"id":"personal","enabled":true},{"id":"stream","enabled":true}],"listen":"personal"});
        assert_eq!(delay(&state, &details, 0, &r, false).value, "14 ms");
        let mut with_padding = details.clone();
        with_padding["outputs"][5]["padding"]=json!(25);
        assert_eq!(delay(&state,&with_padding,0,&r,true).value,"14 ms");
        state["listen"] = json!("off");
        assert_eq!(delay(&state, &details, 0, &r, false).value, "6 ms");
    }
}
