use crate::{Profile, INPUTS, MIXES};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: String,
    pub name: String,
    pub input: bool,
    pub r#virtual: bool,
    pub default: bool,
}
impl Device {
    pub fn output(&self) -> bool {
        !self.input && !self.r#virtual
    }
    pub fn physical_mic(&self) -> bool {
        self.input && !self.r#virtual
    }
}
pub fn smart_output<'d>(devices: &'d [Device], priority: &[String]) -> Option<&'d Device> {
    priority
        .iter()
        .find_map(|id| devices.iter().find(|d| d.output() && d.id == *id))
        .or_else(|| devices.iter().find(|d| d.output() && d.default))
        .or_else(|| devices.iter().find(|d| d.output()))
}
impl Profile {
    pub fn output<'d>(&self, devices: &'d [Device]) -> Option<&'d Device> {
        if self.monitor == "smart" {
            smart_output(devices, &self.priority)
        } else {
            devices.iter().find(|d| d.output() && d.id == self.monitor)
        }
    }
    pub fn echo_output<'d>(&self, index: usize, devices: &'d [Device]) -> Option<&'d Device> {
        let speaker = self.speakers.get(index)?;
        if !speaker.active() || !speaker.mic() || !speaker.fx || !speaker.echo {
            return None;
        }
        match speaker.echo_device.as_str() {
            "" => self.output(devices),
            "default" => devices.iter().find(|d| d.output() && d.default),
            id => devices.iter().find(|d| d.output() && d.id == id),
        }
    }
    pub fn direct<'d>(&self, target: &str, devices: &'d [Device]) -> Option<&'d Device> {
        let smart = || smart_output(devices, &self.priority);
        match target {
            "monitor" => self.output(devices).or_else(smart),
            "smart" => smart(),
            _ => target.strip_prefix("physical:").and_then(|id| {
                devices
                    .iter()
                    .find(|d| d.output() && d.id == id)
                    .or_else(smart)
            }),
        }
    }
    pub fn device_layout(&self) -> [DeviceRequest; 14] {
        std::array::from_fn(|i| {
            if i == 13 {
                return DeviceRequest {
                    key: port_key(i),
                    name: "FDR Flow Input".into(),
                    enabled: self.speakers[..6].iter().any(|s| s.active()),
                };
            }
            let (alias, enabled) = if i < 8 {
                (&self.speakers[i].alias, self.speakers[i].active())
            } else {
                let m = &self.mixes[i - 8];
                (&m.alias, m.enabled)
            };
            // Only translate legacy generic microphone endpoint names. The
            // user's channel alias and routing keys remain untouched.
            let name = if i >= 6 && alias == "麦克风" {
                "Mic".into()
            } else if matches!(
                (i, alias.as_str()),
                (6, "麦克风 1" | "麦克风1") | (7, "麦克风 2" | "麦克风2")
            ) {
                INPUTS[i].into()
            } else if !alias.is_empty() {
                alias.clone()
            } else {
                match i {
                    0..=5 => cap(INPUTS[i]),
                    6..=7 => INPUTS[i].to_owned(),
                    _ => format!("{} Mix", cap(MIXES[i - 8])),
                }
            };
            DeviceRequest {
                key: port_key(i),
                name,
                enabled,
            }
        })
    }
    pub fn defaults(&self, retry: bool) -> Preferences {
        Preferences {
            output: self.effective_output().into(),
            input: self.windows_input.clone(),
            priority: self.priority.clone(),
            reapply: if retry {
                self.explicit_default.clone()
            } else {
                String::new()
            },
        }
    }
    pub fn exit_defaults(&self) -> Preferences {
        Preferences {
            output: self.monitor.clone(),
            priority: self.priority.clone(),
            ..Default::default()
        }
    }
}
pub fn port_key(i: usize) -> String {
    if i == 13 {
        return "input:managed".into();
    }
    if i < 8 {
        format!("speaker:{}", INPUTS[i])
    } else {
        format!("mix:{}", MIXES[i - 8])
    }
}
fn cap(s: &str) -> String {
    let mut n = s.to_owned();
    n[..1].make_ascii_uppercase();
    n
}
#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppCard {
    pub name: String,
    pub label: String,
    pub target: String,
    pub source: String,
    pub playing: bool,
    pub mismatch: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub actual: String,
    pub exe: String,
    pub prediction: String,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PortStatus {
    #[serde(alias = "Key")]
    pub key: String,
    #[serde(alias = "Id")]
    pub id: String,
    #[serde(alias = "Name")]
    pub name: String,
    #[serde(alias = "Error")]
    pub error: String,
    #[serde(alias = "Busy")]
    pub busy: bool,
    #[serde(alias = "Enabled")]
    pub enabled: bool,
    #[serde(alias = "Stage")]
    pub stage: String,
    #[serde(alias = "Retryable")]
    pub retryable: bool,
    #[serde(alias = "Wanted")]
    pub wanted: Option<bool>,
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "PascalCase")]
pub struct DeviceRequest {
    pub key: String,
    pub name: String,
    pub enabled: bool,
}
#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq, Eq)]
#[serde(rename_all = "PascalCase")]
pub struct Preferences {
    pub output: String,
    pub input: String,
    pub priority: Vec<String>,
    pub reapply: String,
}
#[derive(Serialize, Default)]
#[serde(rename_all = "PascalCase")]
pub struct Command<'a> {
    pub action: &'static str,
    pub buffer: Option<&'a str>,
    pub layout: Option<&'a [DeviceRequest; 14]>,
    pub keep_alive: Option<bool>,
    pub defaults: Option<Preferences>,
    pub prepare_only: bool,
    pub retry_key: Option<&'a str>,
}
#[derive(Deserialize, Debug, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct HostReply {
    pub pid: u32,
    pub generation: i64,
    pub ports: Option<Vec<PortStatus>>,
    pub disabled: usize,
    pub error: Option<String>,
    pub retained: Option<bool>,
    pub pcm: Option<String>,
}
#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scan {
    pub devices: Vec<Device>,
    pub apps: Vec<AppCard>,
    pub ports: Vec<PortStatus>,
}
