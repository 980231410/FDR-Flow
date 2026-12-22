//! Remember each role before changing Windows. Only an explicit normal exit
//! may commit the current physical monitor. A lost pipe restores both sides.
use crate::{
    audio::{self, Audio, Device},
    home, persist, Preferences, Result, Status,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};
const ROLES: [&str; 3] = ["Console", "Multimedia", "Communications"];
#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
#[serde(rename_all = "PascalCase")]
struct Entry {
    original: String,
    target: String,
    prior: String,
}
#[derive(Debug, PartialEq)]
enum Action {
    Manual,
    Wait,
    Restore,
    Idle,
    Apply(String),
}
fn decide(
    actual: &str,
    entry: Option<&Entry>,
    target: Option<&str>,
    available: impl Fn(&str) -> bool,
    commit: bool,
) -> Action {
    if !commit {
        if let Some(e) = entry {
            if actual != e.target && actual != e.prior {
                if available(&e.target) {
                    return Action::Manual;
                }
                if target.is_none() {
                    return if actual == e.original {
                        Action::Restore
                    } else {
                        Action::Wait
                    };
                }
            }
        }
    }
    match target.or_else(|| entry.map(|e| e.original.as_str())) {
        None => Action::Idle,
        Some(id) if !available(id) => Action::Wait,
        Some(id) => Action::Apply(id.to_owned()),
    }
}
pub struct Defaults {
    input: bool,
    path: PathBuf,
    entries: BTreeMap<String, Entry>,
    loaded: bool,
    choice: String,
    manual: [bool; 3],
    explicit: [bool; 3],
    before: [Option<String>; 3],
    pub allowed: Option<String>,
}
impl Defaults {
    pub fn new(audio: &Audio, input: bool) -> Self {
        let path = home().join(if input {
            "defaults-Capture.json"
        } else {
            "defaults-Render.json"
        });
        Self {
            input,
            path,
            entries: BTreeMap::new(),
            loaded: false,
            choice: String::new(),
            manual: [false; 3],
            explicit: [false; 3],
            before: std::array::from_fn(|role| audio.default(input, role)),
            allowed: None,
        }
    }
    fn load(&mut self) -> Result<()> {
        if !self.loaded {
            if self.path.try_exists()? {
                self.entries = serde_json::from_slice(&std::fs::read(&self.path)?)?;
            }
            self.loaded = true;
        }
        Ok(())
    }
    fn record(&mut self, key: &str, value: Option<Entry>) -> Result<()> {
        if self.entries.get(key) == value.as_ref() {
            return Ok(());
        }
        let mut next = self.entries.clone();
        if let Some(v) = value {
            next.insert(key.to_owned(), v);
        } else {
            next.remove(key);
        }
        persist(&self.path, &next, next.is_empty())?;
        self.entries = next;
        Ok(())
    }
    pub fn active(&self) -> bool {
        !self.choice.is_empty() || !self.entries.is_empty()
    }
    pub fn select(&mut self, p: &Preferences) {
        let (choice, field) = if self.input {
            (&p.input, "windowsInput")
        } else {
            (&p.output, "windowsOutput")
        };
        if choice != &self.choice || p.reapply == field {
            self.manual.fill(false);
            self.explicit.fill(!choice.is_empty());
            self.choice = choice.clone();
        }
    }
    // Undo PnP assigning a just-created Flow device, including Communications.
    pub fn guard(&mut self, a: &Audio, ports: &[Status]) {
        for role in 0..3 {
            let Some(id) = a.default(self.input, role) else {
                continue;
            };
            if self.allowed.as_ref() == Some(&id) {
                continue;
            }
            let flow = ports.iter().any(|s| s.id == id);
            if !flow {
                if a.model(&id).is_ok_and(|v| !v.starts_with("FD Mixer ")) {
                    self.before[role] = Some(id)
                }
                continue;
            }
            if let Some(prior) = &self.before[role] {
                if prior != &id
                    && a.enabled(prior).ok() == Some(Some(true))
                    && a.model(prior).is_ok_and(|v| !v.starts_with("FD Mixer "))
                {
                    if let Err(e) = audio::set_default(prior, role) {
                        crate::log("guard", "failed", "", e.to_string(), None)
                    }
                }
            }
        }
    }
    fn target(
        &self,
        a: &Audio,
        online: &[Device],
        ports: &[Status],
        priority: &[String],
    ) -> Option<String> {
        if self.choice.is_empty() {
            return None;
        }
        if self.input && self.choice.starts_with("mix:") {
            let p = ports
                .iter()
                .find(|p| p.key == self.choice && p.enabled && !p.busy && p.error.is_empty())?;
            return online
                .iter()
                .find(|d| d.input && d.id == p.id && d.slot().is_some())
                .map(|v| v.id.clone());
        }
        let candidates: Vec<_> = online
            .iter()
            .filter(|d| d.input == self.input && !d.virtual_device())
            .collect();
        let find = |id: &String| {
            candidates
                .iter()
                .find(|d| &d.id == id)
                .map(|d| d.id.clone())
        };
        if !self.input && self.choice == "smart" {
            priority
                .iter()
                .find_map(find)
                .or_else(|| a.default(false, 1).as_ref().and_then(find))
                .or_else(|| candidates.first().map(|d| d.id.clone()))
        } else {
            find(&self.choice)
        }
    }
    pub fn sync(
        &mut self,
        a: &Audio,
        online: &[Device],
        ports: &[Status],
        priority: &[String],
        finish: bool,
    ) -> Result<()> {
        self.load()?;
        let target = self.target(a, online, ports, priority);
        self.allowed = target
            .clone()
            .filter(|_| self.input && self.choice.starts_with("mix:"));
        let commit = finish && !self.input && target.is_some();
        let input = self.input;
        let available = |id: &str| online.iter().any(|d| d.input == input && d.id == id);
        let read: [Option<String>; 3] = std::array::from_fn(|r| a.default(input, r));
        let count = if input { 3 } else { 2 };
        let mut errors = vec![];
        for (r, key) in ROLES.into_iter().take(count).enumerate() {
            if self.manual[r] {
                continue;
            }
            let mut apply = || -> Result<()> {
                let entry = self.entries.get(key).cloned();
                if target.is_none() && entry.is_none() {
                    return Ok(());
                }
                let actual = read[r].as_deref().ok_or("默认设备暂不可读")?;
                // An explicit choice wins over an earlier external override. Preserve
                // the externally selected microphone as the new restore point.
                let explicit = self.explicit[r] && target.is_some();
                let entry = entry.filter(|e| {
                    !explicit || actual == e.target || actual == e.prior || !available(&e.target)
                });
                match decide(actual, entry.as_ref(), target.as_deref(), available, commit) {
                    Action::Manual => {
                        self.record(key, None)?;
                        self.manual[r] = true;
                    }
                    Action::Restore => self.record(key, None)?,
                    Action::Wait => return Err("原默认设备不可用，保留当前选择".into()),
                    Action::Idle => (),
                    Action::Apply(next) => {
                        let original = entry.map_or_else(|| actual.to_string(), |e| e.original);
                        if a.default(input, r).as_ref() != Some(&next) {
                            if target.is_some() {
                                self.record(
                                    key,
                                    Some(Entry {
                                        original: original.clone(),
                                        target: next.clone(),
                                        prior: actual.to_owned(),
                                    }),
                                )?;
                            }
                            audio::set_default(&next, r)?;
                            if a.default(input, r).as_ref() != Some(&next) {
                                return Err("系统尚未确认切换".into());
                            }
                            crate::log(
                                "defaults",
                                "verified",
                                key,
                                if input { "capture" } else { "render" },
                                None,
                            );
                        }
                        if target.is_none() || commit {
                            self.record(key, None)?
                        } else {
                            self.record(
                                key,
                                Some(Entry {
                                    original,
                                    target: next.clone(),
                                    prior: next,
                                }),
                            )?
                        }
                    }
                }
                Ok(())
            };
            if let Err(e) = apply() {
                errors.push(format!(
                    "{} {key} · {e}",
                    if input { "录音" } else { "播放" }
                ))
            } else if target.is_some() {
                self.explicit[r] = false;
            }
        }
        if input && !self.choice.is_empty() {
            if let Some(id) = &target {
                for (r, key) in ROLES.into_iter().enumerate() {
                    if !self.manual[r] && a.default(true, r).as_ref() != Some(id) {
                        self.explicit[r] = true;
                        errors.push(format!("录音 {key} · 等待系统确认"));
                    }
                }
            } else if !self.choice.starts_with("mix:")
                || ports.iter().any(|s| s.key == self.choice && !s.busy)
            {
                errors.push("所选默认麦克风暂不可用，正在等待设备就绪".to_owned());
            }
        }
        if !errors.is_empty() {
            return Err(errors.join(" / ").into());
        }
        Ok(())
    }
    pub fn restore(&mut self, a: &Audio, monitor: Option<&Preferences>) -> Result<()> {
        self.choice.clear();
        self.explicit.fill(false);
        self.manual.fill(false);
        self.allowed = None;
        self.load()?;
        if !self.input {
            for (key, e) in self.entries.clone() {
                if a.model(&e.original)
                    .is_ok_and(|v| v.starts_with("FD Mixer "))
                {
                    self.record(&key, None)?;
                }
            }
        }
        if let Some(p) = monitor {
            self.select(p)
        }
        if !self.active() {
            return Ok(());
        }
        let online = a.scan(false)?;
        let result = self.sync(
            a,
            &online,
            &[],
            monitor.map_or(&[], |p| p.priority.as_slice()),
            monitor.is_some(),
        );
        self.choice.clear();
        self.explicit.fill(false);
        self.manual.fill(false);
        result
    }
}
#[test]
fn ownership_and_exit() {
    let original = "A".to_owned();
    let e = Entry {
        original: original.clone(),
        target: "B".into(),
        prior: "B".into(),
    };
    assert_eq!(decide("C", Some(&e), None, |_| true, false), Action::Manual);
    assert_eq!(decide("C", Some(&e), None, |_| false, false), Action::Wait);
    assert_eq!(
        decide("B", Some(&e), None, |_| true, false),
        Action::Apply(original)
    );
    assert_eq!(
        decide("C", Some(&e), Some("D"), |_| true, true),
        Action::Apply("D".into())
    );
    assert_eq!(
        decide("C", Some(&e), Some("D"), |v| v == "D", false),
        Action::Apply("D".into())
    );
}
