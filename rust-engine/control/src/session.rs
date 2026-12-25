//! One coordinator owns the canonical state. Script and UI revisions are separate.
use anyhow::{bail, ensure, Context, Result};
use flow_contracts::Profile;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Arc};

#[derive(Debug, Default, PartialEq, Eq)]
pub enum Action {
    #[default]
    None,
    Ready,
    Patch,
    Replace,
    Inventory,
    Browse,
    Retry(String),
    Audition(Option<flow_contracts::Audition>),
    AutoStart(bool),
    Display {
        refresh: bool,
    },
    Close(Option<(i32, i32)>),
    Quit,
}
#[derive(Debug, Default)]
pub struct Response {
    pub reply: Option<Value>,
    pub action: Action,
}
pub struct Coordinator {
    pub profile: Arc<Profile>,
    pub saved: i64,
    pub warning: String,
    pub preview: bool,
    pub auto_start: bool,
    pub visible: bool,
    pub peaks: bool,
    pub ready: bool,
    sequence: i64,
    scripts: i64,
    scripted: HashMap<(String, String), i64>,
}
impl Coordinator {
    pub fn new(p: Profile, preview: bool, warning: String, auto_start: bool) -> Self {
        Self {
            saved: p.profile_revision,
            profile: Arc::new(p),
            warning,
            preview,
            auto_start,
            visible: true,
            peaks: true,
            ready: false,
            sequence: 0,
            scripts: 0,
            scripted: HashMap::new(),
        }
    }
    pub fn disconnected(&mut self) {
        self.ready = false;
        self.visible = false;
        self.peaks = false;
    }
    pub fn revision(&self) -> i64 {
        self.profile.profile_revision
    }
    pub fn error(&self, why: &str) -> Value {
        json!({"state":self.profile,"revision":self.revision(),"scripts":self.scripts,"warning":why})
    }
    fn validate(&self, msg: &Value) -> Result<i64> {
        let scripts = match msg.get("scripts") {
            Some(v) => v
                .as_i64()
                .filter(|s| (0..=self.scripts).contains(s))
                .context("设备命令版本无效")?,
            None => self.scripts,
        };
        let base = msg["base"].as_i64().context("缺少原始配置修订号")?;
        ensure!(
            base >= 0 && base.checked_add(self.scripts - scripts) == Some(self.revision()),
            "配置已更改，已重新同步"
        );
        Ok(scripts)
    }
    fn commit(&mut self, mut p: Profile) -> Result<()> {
        p.profile_revision = self
            .revision()
            .checked_add(1)
            .filter(|v| *v < i64::MAX)
            .context("版本号超出范围")?;
        self.profile = Arc::new(p);
        Ok(())
    }
    pub fn script(&mut self, args: &[String]) -> Result<Value> {
        let mut p = (*self.profile).clone();
        let (kind, id) = apply_script(&mut p, args)?;
        let next = self
            .scripts
            .checked_add(1)
            .context("设备命令版本超出范围")?;
        self.commit(p)?;
        self.scripts = next;
        self.scripted.insert((kind, id), next);
        Ok(
            json!({"state":self.profile,"revision":self.revision(),"scripts":self.scripts,"script":args}),
        )
    }
    pub fn receive(&mut self, msg: &Value) -> Result<Response> {
        let cmd = msg["cmd"].as_str().context("无效的界面命令")?;
        ensure!(
            self.ready || matches!(cmd, "ready" | "close" | "quit"),
            "界面尚未就绪"
        );
        let mut response = Response::default();
        match cmd {
            "ready" => {
                self.ready = true;
                self.visible = true;
                self.peaks = true;
                self.sequence = 0;
                response.reply = Some(
                    json!({"state":self.profile,"preview":self.preview,"revision":self.revision(),"scripts":self.scripts,"saved":self.saved,"warning":self.warning,"telemetryVersion":1,"patchVersion":1,"autoStart":self.auto_start}),
                );
                response.action = Action::Ready;
            }
            "patch" | "state" => {
                let seq = msg
                    .get("seq")
                    .map(|v| v.as_i64().filter(|x| *x >= 0).context("序列号无效"))
                    .transpose()?;
                if let Some(q) = seq {
                    if q <= self.sequence {
                        return Ok(Response {
                            reply: Some(json!({"ack":q,"revision":self.revision()})),
                            ..Default::default()
                        });
                    }
                }
                let scripts = if cmd == "patch" || msg.get("base").is_some() {
                    self.validate(msg)?
                } else {
                    ensure!(msg.get("scripts").is_none(), "缺少原始配置修订号");
                    self.scripts
                };
                let next = if cmd == "patch" {
                    ensure!(seq.is_some(), "缺少序列号");
                    if scripts != self.scripts {
                        for edit in msg["edits"].as_array().context("无效编辑")? {
                            for ((kind, id), rev) in &self.scripted {
                                if *rev > scripts
                                    && edit[usize::from(kind == "mix")].as_str()
                                        == Some(id.as_str())
                                {
                                    bail!("编辑期间该通道已切换，已恢复最新状态")
                                }
                            }
                        }
                    }
                    response.action = Action::Patch;
                    self.profile.patched(&msg["edits"])?
                } else {
                    let mut state = msg["state"].clone();
                    // Preserve intervening script decisions before normalizing Windows input and Listen.
                    for ((kind, id), rev) in &self.scripted {
                        if *rev <= scripts {
                            continue;
                        }
                        let (name, enabled) = if kind == "speaker" {
                            (
                                "speakers",
                                self.profile
                                    .speakers
                                    .iter()
                                    .find(|s| s.id == *id)
                                    .context("通道不存在")?
                                    .enabled,
                            )
                        } else {
                            (
                                "mixes",
                                self.profile
                                    .mixes
                                    .iter()
                                    .find(|s| s.id == *id)
                                    .context("混音不存在")?
                                    .enabled,
                            )
                        };
                        let item = state
                            .get_mut(name)
                            .and_then(Value::as_array_mut)
                            .and_then(|v| v.iter_mut().find(|it| it["id"] == id.as_str()))
                            .context("完整配置缺少设备")?;
                        item["enabled"] = Value::Bool(enabled)
                    }
                    response.action = Action::Replace;
                    Profile::from_json(state, false)?
                };
                self.commit(next)?;
                if let Some(seq) = seq {
                    self.sequence = seq;
                    response.reply = Some(json!({"ack":seq,"revision":self.revision()}));
                }
            }
            "display" => {
                let visible = msg["visible"].as_bool().context("无效的可见状态")?;
                let peaks = visible && msg["peaks"].as_bool().unwrap_or(false);
                response.action = Action::Display {
                    refresh: visible && !self.visible,
                };
                self.visible = visible;
                self.peaks = peaks;
            }
            "audition" => {
                let value = if msg["id"].is_null() {
                    None
                } else {
                    let id = msg["id"].as_str().context("独听通道无效")?;
                    let input = self
                        .profile
                        .speakers
                        .iter()
                        .position(|r| r.id == id && r.active())
                        .context("独听通道未启用")?;
                    let index = msg["band"].as_u64().context("独听频段无效")? as usize;
                    let b = self.profile.speakers[input]
                        .bands
                        .get(index)
                        .context("频段已删除")?;
                    let f = msg["freq"].as_f64().unwrap_or(b.freq);
                    let q = msg["q"].as_f64().unwrap_or(b.q);
                    Some(
                        flow_contracts::Audition::new(input, f, q)
                            .context("独听频率或 Q 值无效")?,
                    )
                };
                response.action = Action::Audition(value);
            }
            "retryPort" => {
                response.action = Action::Retry(msg["key"].as_str().context("缺少设备标识")?.into())
            }
            "autoStart" => {
                response.action =
                    Action::AutoStart(msg["enabled"].as_bool().context("无效的开机设置")?)
            }
            "inventory" => response.action = Action::Inventory,
            "browse" => response.action = Action::Browse,
            "close" => {
                let coord = |key: &str| msg[key].as_i64().and_then(|i| i32::try_from(i).ok());
                response.action = Action::Close(coord("x").zip(coord("y")))
            }
            "quit" => response.action = Action::Quit,
            _ => bail!("不支持的界面命令"),
        }
        Ok(response)
    }
}
pub fn apply_script(profile: &mut Profile, args: &[String]) -> Result<(String, String)> {
    let [cmd, kind, id, action] = args else {
        bail!("设备命令需要四项参数")
    };
    ensure!(
        matches!(cmd.as_str(), "--device" | "--endpoint")
            && matches!(action.as_str(), "on" | "off"),
        "无效的设备命令"
    );
    let id = match id.to_ascii_lowercase().as_str() {
        "mic1" => "Mic1".to_owned(),
        "mic2" => "Mic2".to_owned(),
        other => other.to_owned(),
    };
    profile.toggle(kind, &id, action == "on")?;
    Ok((kind.clone(), id))
}
pub fn preview_messages(p: &Profile) -> [Value; 2] {
    [
        json!({"scan":{"devices":[],"apps":[],"ports":[]},"error":""}),
        json!({"levels":{"thresholds":p.speakers.iter().map(|r|r.threshold).collect::<Vec<_>>(),"details":{"revision":0,"inputs":[null,null,null,null,null,null,null,null],"outputs":[null,null,null,null,null,null],"sampleMs":0,"route":0,"unit":"ms"}}}),
    ]
}
