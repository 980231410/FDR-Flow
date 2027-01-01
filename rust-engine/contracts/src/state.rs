use anyhow::{anyhow, bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};
pub const INPUTS: [&str; 8] = [
    "game", "chat", "media", "browser", "aux1", "aux2", "Mic1", "Mic2",
];
pub const MIXES: [&str; 5] = ["personal", "stream", "aux1", "aux2", "aux3"];
pub const FREQUENCIES: [u32; 10] = [32, 64, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
pub const SCHEMA: i32 = 6;
pub const FAVORITES: usize = 10;

/// Values are stored at FAC precision. A disabled control may retain a nonzero
/// value in third-party files. Its effective slider and DSP input are zero.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Rack {
    pub intensity: u8,
    // Clarity, ambience, surround, dynamics, bass. NOT the FAC storage order.
    pub amounts: [u8; 5],
    pub enabled: [bool; 5],
    pub headphone: bool,
    pub music_mode: u8,
}
impl Default for Rack {
    fn default() -> Self {
        Self {
            intensity: 10,
            amounts: [0; 5],
            enabled: [false; 5],
            headphone: false,
            music_mode: 2,
        }
    }
}
impl Rack {
    pub fn valid(&self) -> bool {
        (1..=10).contains(&self.intensity)
            && self.amounts.iter().all(|v| *v <= 127)
            && self.music_mode <= 2
    }
    pub fn effective(self) -> [u8; 5] {
        std::array::from_fn(|i| {
            if self.enabled[i] {
                self.amounts[i].min(127)
            } else {
                0
            }
        })
    }
    pub fn steps(self) -> [u8; 5] {
        self.effective().map(|n| {
            if n == 0 {
                0
            } else {
                (((n as u16 * 10 + 63) / 127) as u8).max(1)
            }
        })
    }
    pub fn set_step(&mut self, index: usize, value: u8) {
        if index >= 5 {
            return;
        }
        self.amounts[index] = ((value.min(10) as u16 * 127 + 5) / 10) as u8;
        self.enabled[index] = value != 0;
    }
}
pub const MAX_BANDS: usize = 31;
pub const EQ_LAYOUTS: [usize; 5] = [5, 10, 15, 20, 31];
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    #[default]
    Peak,
    LowShelf,
    HighShelf,
    HighPass,
    LowPass,
    Notch,
}
impl Kind {
    pub fn gain(self) -> bool {
        matches!(self, Self::Peak | Self::LowShelf | Self::HighShelf)
    }
}
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
pub struct Band {
    pub kind: Kind,
    pub enabled: bool,
    pub freq: f64,
    pub gain: f64,
    pub q: f64,
}
impl Default for Band {
    fn default() -> Self {
        Self {
            kind: Kind::Peak,
            enabled: true,
            freq: 0.0,
            gain: 0.0,
            q: 1.15,
        }
    }
}
impl Band {
    pub fn valid(&self) -> bool {
        (20.0..=20000.0).contains(&self.freq)
            && (-12.0..=12.0).contains(&self.gain)
            && (0.1..=12.0).contains(&self.q)
    }
}
pub fn flat() -> Vec<Band> {
    FREQUENCIES
        .into_iter()
        .map(|f| Band {
            freq: f as f64,
            ..Default::default()
        })
        .collect()
}
pub fn valid_bands(bands: &[Band]) -> bool {
    bands.len() <= MAX_BANDS && bands.iter().all(Band::valid)
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Preset {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rack: Option<Rack>,
    #[serde(default, rename = "eqOn", skip_serializing_if = "Option::is_none")]
    pub eq_on: Option<bool>,
    pub name: String,
    pub bands: Vec<Band>,
    #[serde(default, rename = "autoGain")]
    pub auto_gain: bool,
}
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct Rule {
    pub pattern: String,
    pub target: String,
}
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Eq, PartialEq)]
#[serde(default)]
pub struct SendLevel {
    pub left: i32,
    pub right: i32,
    pub volume: i32,
    pub mute: bool,
    pub expanded: bool,
}
impl Default for SendLevel {
    fn default() -> Self {
        Self {
            left: 100,
            right: 100,
            volume: 100,
            mute: false,
            expanded: false,
        }
    }
}
/// One scale for input, send and L/R faders. Clamp even a hand-built
/// profile before it reaches the real-time graph.
fn fader(percent: i32) -> f32 {
    match percent {
        ..=0 => 0.,
        100.. => 1.,
        value => value as f32 / 100.,
    }
}
impl SendLevel {
    pub fn gains(&self) -> [f32; 2] {
        let gain = if self.mute { 0. } else { fader(self.volume) };
        [gain * fader(self.left), gain * fader(self.right)]
    }
    pub fn audible(&self) -> bool {
        !self.mute && self.volume > 0 && (self.left > 0 || self.right > 0)
    }
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Speaker {
    pub id: String,
    pub enabled: bool,
    pub alias: String,
    pub device: String,
    pub device_name: String,
    pub endpoint: String,
    pub mirror: bool,
    pub volume: i32,
    pub mute: bool,
    pub fx: bool,
    pub eq: bool,
    pub rack: Rack,
    pub smart_volume: bool,
    pub smart_strength: i32,
    pub ai: bool,
    pub denoise_mode: String,
    pub echo: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub echo_device: String,
    pub gate: bool,
    pub auto: bool,
    pub threshold: i32,
    pub strength: i32,
    pub bands: Vec<Band>,
    #[serde(default, rename = "autoGain")]
    pub auto_gain: bool,
    /// Last layout selected in the dropdown. Adding or removing bands never changes it.
    #[serde(default)]
    pub eq_layout: usize,
    pub stars: Vec<Option<Arc<Preset>>>,
    pub sends: BTreeMap<String, SendLevel>,
}
impl Default for Speaker {
    fn default() -> Self {
        Self {
            id: String::new(),
            enabled: false,
            alias: String::new(),
            device: String::new(),
            device_name: String::new(),
            endpoint: String::new(),
            mirror: false,
            volume: 100,
            mute: false,
            fx: true,
            eq: false,
            rack: Rack::default(),
            smart_volume: false,
            smart_strength: 50,
            ai: false,
            denoise_mode: "performance".into(),
            echo: false,
            echo_device: String::new(),
            gate: false,
            auto: false,
            threshold: -36,
            strength: 75,
            bands: flat(),
            auto_gain: false,
            eq_layout: 10,
            stars: vec![None; FAVORITES],
            sends: BTreeMap::new(),
        }
    }
}
// Empty follows the actual mixer monitor. A persisted endpoint must never
// silently switch to a different speaker when temporarily disconnected.
fn valid_echo_device(id: &str) -> bool {
    id.len() <= 1024 && !id.chars().any(char::is_control)
}
pub fn mode(v: &str) -> &'static str {
    if v == "quality" {
        "quality"
    } else {
        "performance"
    }
}
impl Speaker {
    pub fn mic(&self) -> bool {
        matches!(self.id.as_str(), "Mic1" | "Mic2")
    }
    pub fn physical(&self) -> bool {
        self.mic() && !self.device.trim().is_empty()
    }
    pub fn active(&self) -> bool {
        self.enabled && (!self.mic() || self.physical())
    }
    pub fn gain(&self) -> f32 {
        if self.mute {
            0.0
        } else {
            fader(self.volume)
        }
    }
}
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Mix {
    pub id: String,
    pub enabled: bool,
    pub alias: String,
    pub endpoint: String,
}
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct Setting {
    pub ms: i32,
    pub auto: bool,
}
impl Setting {
    pub const fn new(ms: i32) -> Self {
        Self { ms, auto: true }
    }
    pub fn mode(self, floor: i32) -> i32 {
        if self.auto {
            -floor
        } else {
            self.ms
        }
    }
    fn valid(&mut self, choices: &[i32], fallback: i32) {
        if !choices.contains(&self.ms) {
            *self = Self::new(fallback)
        }
    }
}
impl Default for Setting {
    fn default() -> Self {
        Self::new(10)
    }
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct Buffers {
    pub profile: String,
    pub app: Setting,
    pub capture: Setting,
    pub mic: Setting,
    pub monitor: Setting,
    pub recording: Setting,
    pub playback: Setting,
}
impl Default for Buffers {
    fn default() -> Self {
        Self {
            profile: "low".into(),
            app: Setting::new(10),
            capture: Setting::new(10),
            mic: Setting::new(10),
            monitor: Setting::new(20),
            recording: Setting::new(20),
            playback: Setting::new(5),
        }
    }
}
impl Buffers {
    pub fn input_mode(&self) -> i32 {
        self.app.mode(match self.profile.as_str() {
            "stable" => 30,
            "balanced" => 20,
            _ => 10,
        })
    }
    pub fn monitor_mode(&self) -> i32 {
        self.monitor
            .mode(if self.profile == "stable" { 30 } else { 20 })
    }
    pub fn playback_mode(&self) -> i32 {
        self.playback
            .mode(if self.profile == "low" { 5 } else { 10 })
    }
    fn normalize(&mut self) {
        if !matches!(&*self.profile, "stable" | "balanced" | "low") {
            self.profile = "low".into()
        }
        for (v, d) in [
            (&mut self.app, 10),
            (&mut self.mic, 10),
            (&mut self.monitor, 20),
            (&mut self.recording, 20),
        ] {
            v.valid(&[10, 20, 30, 40], d)
        }
        self.capture.valid(&[10, 20, 30], 10);
        self.playback.valid(&[5, 10, 15, 20, 30], 5)
    }
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Profile {
    pub buffers: Buffers,
    pub speakers: [Arc<Speaker>; 8],
    pub mixes: [Mix; 5],
    pub monitor: String,
    pub default_revision: i64,
    pub explicit_default: String,
    pub windows_output: String,
    pub windows_input: String,
    pub listen: String,
    pub priority: Vec<String>,
    pub schema: i32,
    pub profile_revision: i64,
    pub close_to_tray: bool,
    pub compact_hotkey: Option<crate::shortcut::Hotkey>,
    pub fast_start: bool,
    pub rule_edits: Arc<BTreeMap<String, String>>,
    pub assigned_at: Arc<BTreeMap<String, i64>>,
    pub fallback: String,
    pub rules: Arc<Vec<Rule>>,
}
impl Default for Profile {
    fn default() -> Self {
        let mut s = Self {
            speakers: std::array::from_fn(|i| {
                Arc::new(Speaker {
                    id: INPUTS[i].into(),
                    enabled: i < 4 || i == 6,
                    fx: false,
                    ..Default::default()
                })
            }),
            mixes: std::array::from_fn(|i| Mix {
                id: MIXES[i].into(),
                enabled: i < 2,
                ..Default::default()
            }),
            buffers: Default::default(),
            monitor: "smart".into(),
            windows_input: String::new(),
            windows_output: "monitor".into(),
            priority: Vec::new(),
            listen: "personal".into(),
            default_revision: 0,
            explicit_default: String::new(),
            schema: SCHEMA,
            profile_revision: 0,
            close_to_tray: true,
            compact_hotkey: None,
            fast_start: true,
            rule_edits: Default::default(),
            assigned_at: Default::default(),
            fallback: "monitor".into(),
            rules: Default::default(),
        };
        s.connect_unrouted();
        s
    }
}
fn clean(s: &mut String) {
    if s.encode_utf16().count() > 64 || s.chars().any(char::is_control) {
        s.clear()
    } else if s.trim() != s {
        *s = s.trim().to_owned()
    }
}
impl Profile {
    pub fn speaker_mut(&mut self, i: usize) -> &mut Speaker {
        Arc::make_mut(&mut self.speakers[i])
    }
    pub fn setup() -> Self {
        let mut s = Self {
            windows_input: String::new(),
            windows_output: String::new(),
            listen: "off".into(),
            ..Default::default()
        };
        for r in &mut s.speakers {
            Arc::make_mut(r).enabled = false
        }
        for c in &mut s.mixes {
            c.enabled = false
        }
        s
    }
    fn connect_unrouted(&mut self) {
        for arc in &mut self.speakers[..6] {
            if arc.sends.is_empty() {
                Arc::make_mut(arc)
                    .sends
                    .insert("personal".into(), SendLevel::default());
            }
        }
    }
    pub fn effective_output(&self) -> &str {
        if self.windows_output == "monitor" {
            &self.monitor
        } else {
            &self.windows_output
        }
    }
    pub fn normalize(&mut self) -> Result<()> {
        ensure!(
            self.schema <= SCHEMA && (0..i64::MAX).contains(&self.profile_revision),
            "不支持的配置版本"
        );
        self.buffers.normalize();
        ensure!(
            self.compact_hotkey.is_none_or(|v| v.valid()),
            "小窗快捷键无效"
        );
        for (col, id) in self.mixes.iter_mut().zip(MIXES) {
            ensure!(col.id == id, "混音设备列表无效");
            clean(&mut col.alias);
            col.endpoint.clear()
        }
        for (r, id) in self.speakers.iter_mut().zip(INPUTS) {
            let r = Arc::make_mut(r);
            if id.starts_with("Mic")
                && (r.id.eq_ignore_ascii_case(id)
                    || matches!(
                        (id, r.id.as_str()),
                        ("Mic1", "麦克风1" | "麦克风 1") | ("Mic2", "麦克风2" | "麦克风 2")
                    ))
            {
                r.id = id.to_owned();
            }
            ensure!(r.id == id, "输入设备列表无效");
            clean(&mut r.alias);
            r.endpoint.clear();
            r.mirror &= r.mic();
            if !r.mic() {
                r.echo_device.clear();
                r.echo = false;
            }
            ensure!(valid_echo_device(&r.echo_device), "回声参考设备标识无效");
            r.volume = r.volume.clamp(0, 100);
            r.strength = r.strength.clamp(0, 100);
            ensure!(r.rack.valid(), "音效增强参数无效");
            r.smart_strength = r.smart_strength.clamp(0, 100);
            r.threshold = r.threshold.clamp(-60, -10);
            r.denoise_mode = mode(&r.denoise_mode).into();
            // Older profiles did not record the selected layout. Only infer once.
            if !EQ_LAYOUTS.contains(&r.eq_layout) {
                r.eq_layout = if EQ_LAYOUTS.contains(&r.bands.len()) {
                    r.bands.len()
                } else {
                    10
                };
            }
            if matches!(r.stars.len(), 5 | 8) {
                r.stars.resize(FAVORITES, None)
            }
            ensure!(
                r.stars.len() == FAVORITES
                    && valid_bands(&r.bands)
                    && r.stars
                        .iter()
                        .flatten()
                        .all(|s| valid_bands(&s.bands) && s.rack.is_none_or(|r| r.valid())),
                "均衡器参数无效"
            );
            for (bus, level) in &mut r.sends {
                ensure!(MIXES.contains(&bus.as_str()), "发送目标不存在");
                level.left = level.left.clamp(0, 100);
                level.right = level.right.clamp(0, 100);
                level.volume = level.volume.clamp(0, 100)
            }
        }
        ensure!(
            self.rules
                .iter()
                .all(|r| !r.pattern.trim().is_empty() && r.pattern.encode_utf16().count() <= 120),
            "自定义规则无效"
        );
        ensure!(
            self.rule_edits
                .values()
                .all(|t| matches!(t.as_str(), "smart" | "unassigned")
                    || INPUTS[..6].contains(&t.as_str())),
            "无效的应用通道"
        );
        if self.listen != "off" && !self.mixes.iter().any(|x| x.enabled && x.id == self.listen) {
            self.listen = self
                .mixes
                .iter()
                .find(|x| x.enabled)
                .map_or("off", |x| x.id.as_str())
                .to_owned()
        }
        if !matches!(self.fallback.as_str(), "smart" | "monitor")
            && !self.fallback.starts_with("physical:")
        {
            self.fallback = "smart".into()
        }
        if let Some(id) = self.windows_input.strip_prefix("mix:") {
            if !self.mixes.iter().any(|x| x.id == id && x.enabled) {
                self.windows_input.clear()
            }
        }
        Ok(())
    }
    pub fn read(bytes: &[u8]) -> Result<Self> {
        let data: Value =
            serde_json::from_slice(bytes.strip_prefix(&[239, 187, 191]).unwrap_or(bytes))?;
        Self::from_json(data, true)
    }
    pub fn from_json(mut data: Value, disk: bool) -> Result<Self> {
        let root = data.as_object_mut().context("期望配置对象")?;
        ensure!(!root.is_empty(), "空配置");
        let version = match root.get("schema") {
            Some(v) => v.as_i64().context("配置版本无效")?,
            None => 0,
        };
        ensure!(
            version <= SCHEMA as i64,
            "配置来自新版 FDR Flow，请升级程序"
        );
        if version >= 4 || !disk {
            ensure!(
                root.contains_key("mixes") && root.contains_key("speakers"),
                "必须提供完整的通道配置"
            );
            if disk {
                ensure!(
                    root["speakers"]
                        .as_array()
                        .context("通道列表无效")?
                        .iter()
                        .all(|r| r.get("bands").is_some() && r.get("sends").is_some()),
                    "配置缺少发送或频段"
                )
            }
        }
        if disk {
            if !root.contains_key("windowsOutput") {
                root.insert("windowsOutput".into(), Value::from(""));
            }
            if !root.contains_key("closeToTray") {
                root.insert("closeToTray".into(), Value::from(false));
            }
            if let Some(rows) = root.get_mut("speakers").and_then(Value::as_array_mut) {
                // Only migrate a previously enabled fixed boost. Choose the nearest
                // documented dynamic step, with no new effects on old neutral rows.
                if version < 6 {
                    for r in rows.iter_mut().take(6) {
                        if r["volumeBoost"] == true && r.get("rack").is_none() {
                            let db = r["boostDb"].as_i64().unwrap_or(3).clamp(0, 12) as usize;
                            let mut rack = Rack::default();
                            rack.set_step(3, [0, 1, 1, 2, 3, 3, 4, 4, 4, 5, 5, 6, 6][db]);
                            r["rack"] = serde_json::to_value(rack)?;
                        }
                    }
                }
                for r in rows.iter_mut().skip(6) {
                    if r["device"].as_str().is_some_and(|v| !v.trim().is_empty())
                        && r["ai"] == true
                        && r.get("denoiseMode").is_none()
                    {
                        r["denoiseMode"] = Value::from("quality")
                    }
                }
            }
        }
        let assign = root.remove("assign");
        let mut s: Self = serde_json::from_value(data)?;
        if disk {
            if version < 2 && s.fallback == "game" {
                s.fallback = "media".into()
            }
            if version < 4 {
                s.connect_unrouted()
            }
            if let Some(legacy) = assign.as_ref().and_then(Value::as_object) {
                for (idx, (name, target)) in legacy.iter().enumerate() {
                    let key = name.to_lowercase();
                    Arc::make_mut(&mut s.rule_edits).insert(
                        key.clone(),
                        target.as_str().unwrap_or("unassigned").to_string(),
                    );
                    Arc::make_mut(&mut s.assigned_at)
                        .entry(key)
                        .or_insert(idx as i64 + 1);
                }
            }
            for arc in &mut s.speakers[6..] {
                let r = Arc::make_mut(arc);
                if r.device.is_empty() {
                    r.ai = false;
                    r.echo = false;
                    r.gate = false;
                }
            }
            if version < 5 {
                ensure!(
                    s.speakers.iter().all(|row| row.bands.len() == 10
                        && row.stars.iter().flatten().all(|p| p.bands.len() == 10)),
                    "旧版均衡器频段数量无效"
                );
            }
        }
        s.schema = SCHEMA;
        s.normalize()?;
        Ok(s)
    }
    pub fn toggle(&mut self, kind: &str, id: &str, enabled: bool) -> Result<()> {
        match kind {
            "speaker" => {
                let r = self
                    .speakers
                    .iter_mut()
                    .find(|r| r.id.eq_ignore_ascii_case(id))
                    .context("通道不存在")?;
                ensure!(
                    !enabled || !r.mic() || r.physical(),
                    "请先在混音页选择物理麦克风"
                );
                Arc::make_mut(r).enabled = enabled;
            }
            "mix" => {
                self.mixes
                    .iter_mut()
                    .find(|x| x.id.eq_ignore_ascii_case(id))
                    .context("混音不存在")?
                    .enabled = enabled
            }
            _ => bail!("需要 speaker 或 mix"),
        }
        self.normalize()
    }
    pub fn patched(&self, edits: &Value) -> Result<Self> {
        let list = edits.as_array().context("参数列表无效")?;
        ensure!((1..=512).contains(&list.len()), "参数数量无效");
        let mut s = self.clone();
        for edit in list {
            let e = edit
                .as_array()
                .filter(|v| v.len() == 4)
                .context("参数格式无效")?;
            let id = e[0].as_str().context("通道无效")?;
            let i = INPUTS
                .iter()
                .position(|x| x.eq_ignore_ascii_case(id))
                .context("通道不存在")?;
            let r = s.speaker_mut(i);
            let bus = e[1].as_str().context("目标无效")?;
            let k = e[2].as_str().context("参数名无效")?;
            let v = &e[3];
            let flag = || v.as_bool().context("需要布尔参数");
            let num = |lo, hi| {
                v.as_i64()
                    .filter(|n| (lo..=hi).contains(n))
                    .map(|n| n as i32)
                    .ok_or_else(|| anyhow!("参数超出范围"))
            };
            let level = || num(0, 100);
            if !bus.is_empty() {
                let l = r.sends.get_mut(bus).context("连接已删除")?;
                match k {
                    "volume" => l.volume = level()?,
                    "mute" => l.mute = flag()?,
                    "left" => l.left = level()?,
                    "right" => l.right = level()?,
                    "expanded" => l.expanded = flag()?,
                    _ => bail!("发送参数无效"),
                }
            } else {
                match k {
                    "volume" => r.volume = level()?,
                    "mute" => r.mute = flag()?,
                    "eq" => r.eq = flag()?,
                    "fx" => r.fx = flag()?,
                    "rack" => {
                        let rack: Rack = serde_json::from_value(v.clone())?;
                        ensure!(rack.valid(), "音效增强参数无效");
                        r.rack = rack;
                    }
                    "smartVolume" => r.smart_volume = flag()?,
                    "smartStrength" => r.smart_strength = level()?,
                    "ai" => r.ai = flag()?,
                    "auto" => r.auto = flag()?,
                    "gate" => r.gate = flag()?,
                    "strength" => r.strength = level()?,
                    "threshold" => r.threshold = num(-60, -10)?,
                    "echo" if r.mic() => r.echo = flag()?,
                    "echoDevice" if r.mic() => {
                        let id = v
                            .as_str()
                            .filter(|id| valid_echo_device(id))
                            .context("回声参考设备标识无效")?;
                        r.echo_device = id.into();
                    }
                    "denoiseMode" => {
                        r.denoise_mode = mode(v.as_str().context("无效的降噪档位")?).into()
                    }
                    "autoGain" => r.auto_gain = flag()?,
                    "eqLayout" => {
                        r.eq_layout = v
                            .as_u64()
                            .map(|x| x as usize)
                            .filter(|n| EQ_LAYOUTS.contains(n))
                            .context("无效的均衡器布局")?;
                    }
                    "bands" => {
                        let bands: Vec<Band> = serde_json::from_value(v.clone())?;
                        ensure!(valid_bands(&bands), "均衡器频段无效");
                        r.bands = bands;
                    }
                    "band" => {
                        let j = v[0]
                            .as_u64()
                            .filter(|j| *j < r.bands.len() as u64)
                            .context("频段无效")? as usize;
                        let band: Band = serde_json::from_value(v[1].clone())?;
                        ensure!(band.valid(), "无效的均衡器参数");
                        r.bands[j] = band;
                    }
                    _ => bail!("通道参数无效"),
                }
            }
        }
        Ok(s)
    }
}
