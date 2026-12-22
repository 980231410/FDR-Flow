//! Application identity and rule selection. The UI and the route writer share one decision.
use anyhow::{ensure, Result};
use flow_contracts::{AppCard, Profile};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
use windows_sys::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Identity {
    pub label: String,
    pub category: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Assignment {
    pub target: String,
    pub source: &'static str,
}
impl Assignment {
    fn new(target: &str, source: &'static str) -> Self {
        Self {
            target: target.to_string(),
            source,
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppInfo {
    pub name: String,
    pub label: String,
    pub exe: String,
    pub hint: String,
    pub prediction: String,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Session {
    pub pid: u32,
    pub name: String,
    pub device: String,
    pub label: String,
    pub hint: String,
    pub audible: bool,
    /// Local generation of the active WASAPI session. Never an application key.
    pub stream: u64,
    pub path: Option<String>,
    pub app_id: Option<String>,
    /// Process creation time in 100 ns units, never persisted as an identity.
    pub started: u64,
}
pub fn basename(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}
pub fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || a.to_lowercase() == b.to_lowercase()
}
pub fn key(exe: &str, path: Option<&str>, app_id: Option<&str>) -> String {
    if let Some(id) = app_id.filter(|s| s.contains('!')) {
        return format!("pkg:{}", id.to_lowercase());
    }
    if let Some(p) = path.filter(|p| Path::new(p).is_absolute() && same(basename(p), exe)) {
        return p.replace('/', "\\").to_lowercase();
    }
    exe.to_lowercase()
}
impl Session {
    pub fn key(&self) -> String {
        key(&self.name, self.path.as_deref(), self.app_id.as_deref())
    }
    pub fn route_id(&self) -> Option<String> {
        self.app_id
            .as_deref()
            .map(|s| format!("pkg:{}", s.to_lowercase()))
            .or_else(|| self.path.as_deref().map(|s| s.to_lowercase()))
    }
}
/// Built-in game fingerprints are the first 16 raw bytes of SHA-256 over the lowercased UTF-8 file name.
fn fingerprint(name: &str) -> Option<[u8; 16]> {
    let mut digest = [0u8; 32];
    let status = unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            std::ptr::null(),
            0,
            name.as_ptr(),
            name.len().try_into().ok()?,
            digest.as_mut_ptr(),
            32,
        )
    };
    (status >= 0).then(|| digest[..16].try_into().unwrap())
}
pub struct Catalog {
    known: HashMap<String, Identity>,
    games: HashSet<[u8; 16]>,
}
impl Catalog {
    pub fn load(dir: &Path) -> Result<Self> {
        Self::parse(
            &std::fs::read(dir.join("apps.json"))?,
            &std::fs::read(dir.join("games.bin"))?,
        )
    }
    pub fn parse(apps: &[u8], games: &[u8]) -> Result<Self> {
        let rows: HashMap<String, HashMap<String, String>> =
            serde_json::from_slice(apps.strip_prefix(&[239, 187, 191]).unwrap_or(apps))?;
        let mut known = HashMap::new();
        for (cat, items) in rows {
            for (display, list) in items {
                for app in list.split('|') {
                    let r = known.insert(
                        format!("{}.exe", app.to_lowercase()),
                        Identity {
                            label: display.clone(),
                            category: cat.clone(),
                        },
                    );
                    ensure!(r.is_none(), "应用索引有重复项 {app}");
                }
            }
        }
        ensure!(games.len().is_multiple_of(16), "游戏指纹文件不完整");
        Ok(Self {
            known,
            games: games.as_chunks::<16>().0.iter().copied().collect(),
        })
    }
    pub fn counts(&self) -> (usize, usize) {
        (self.known.len(), self.games.len())
    }
    pub fn identify(&self, name: &str) -> Identity {
        let lower = name.to_lowercase();
        if let Some(result) = self.known.get(&lower) {
            return result.clone();
        }
        let game = lower.ends_with("-win64-shipping.exe")
            || lower.ends_with("-win32-shipping.exe")
            || fingerprint(&lower).is_some_and(|d| self.games.contains(&d));
        Identity {
            label: name.rsplit_once('.').map_or(name, |(n, _)| n).to_string(),
            category: if game { "game" } else { "" }.into(),
        }
    }
    pub fn predict(&self, exe: &str, path: &str) -> Identity {
        let mut id = self.identify(exe);
        if id.category.is_empty() && !path.is_empty() {
            let p = path.to_lowercase();
            if exe.eq_ignore_ascii_case("javaw.exe") && p.contains("minecraft") {
                return Identity {
                    label: "Minecraft".into(),
                    category: "game".into(),
                };
            }
            if exe.eq_ignore_ascii_case("browser.exe") && p.contains("yandex") {
                return Identity {
                    label: "Yandex".into(),
                    category: "browser".into(),
                };
            }
            if p.contains(r"\steamapps\common\") && !p.contains("wallpaper_engine") {
                id.category = "game".into()
            }
        }
        id
    }
    pub fn entry(&self, path: &str, title: Option<&str>, app_id: Option<&str>) -> AppInfo {
        let name = basename(path).to_lowercase();
        let id = self.predict(&name, path);
        let label = title
            .map(str::trim)
            .filter(|t| !t.is_empty() && t.encode_utf16().count() <= 80)
            .map_or(id.label, str::to_owned);
        let rule = key(&name, Some(path), app_id);
        AppInfo {
            name: rule,
            label,
            exe: name,
            hint: id.category,
            prediction: String::new(),
        }
    }
    pub fn monitor(&self, name: &str) -> bool {
        self.known
            .get(&name.to_lowercase())
            .is_some_and(|i| i.category == "smart")
    }
    pub fn route(
        &self,
        s: &Profile,
        exe: &str,
        hint: &str,
        rule_key: Option<&str>,
        predict: bool,
    ) -> Assignment {
        let usable =
            |id: &str| id == "smart" || s.speakers[..6].iter().any(|r| r.id == id && r.active());
        let fallback = || Assignment::new(&s.fallback, "fallback");
        if !predict {
            if let Some(manual) = rule_key
                .and_then(|k| s.rule_edits.get(k))
                .or_else(|| s.rule_edits.get(&exe.to_lowercase()))
            {
                return if usable(manual) {
                    Assignment::new(manual, "manual")
                } else {
                    fallback()
                };
            }
        }
        for rule in s.rules.iter() {
            if usable(&rule.target) && wildcard(&rule.pattern, exe) {
                return Assignment::new(&rule.target, "rule");
            }
        }
        let cat = if hint.is_empty() {
            self.identify(exe).category
        } else {
            hint.into()
        };
        if usable(&cat) {
            Assignment::new(&cat, "builtin")
        } else {
            fallback()
        }
    }
    pub fn route_session(&self, p: &Profile, app: &Session) -> Assignment {
        self.route(p, &app.name, &app.hint, Some(&app.key()), false)
    }
    pub fn inventory(&self, p: &Profile, items: &mut [AppInfo]) {
        for entry in items {
            entry.prediction = self.route(p, &entry.exe, &entry.hint, None, true).target
        }
    }
}
/// Windows simple-expression matching: case insensitive, '?' consumes one UTF-16 code unit.
fn wildcard(pattern: &str, text: &str) -> bool {
    const STAR: u16 = b'*' as u16;
    const ANY: u16 = b'?' as u16;
    const ESC: u16 = b'\\' as u16;
    let p: Vec<_> = pattern.to_uppercase().encode_utf16().collect();
    let t: Vec<_> = text.to_uppercase().encode_utf16().collect();
    let (mut pi, mut ti, mut retry) = (0, 0, None);
    while ti < t.len() {
        match p.get(pi).copied() {
            Some(STAR) => {
                pi += 1;
                retry = Some((pi, ti))
            }
            Some(ESC) if p.get(pi + 1) == t.get(ti) => {
                pi += 2;
                ti += 1
            }
            Some(c) if c == ANY || c != ESC && c == t[ti] => {
                pi += 1;
                ti += 1
            }
            _ => {
                if let Some((next, at)) = retry {
                    pi = next;
                    ti = at + 1;
                    retry = Some((next, ti))
                } else {
                    return false;
                }
            }
        }
    }
    p[pi..].iter().all(|c| *c == STAR)
}

#[derive(Default)]
pub struct History {
    items: Vec<(String, Session, u64)>,
}
impl History {
    pub fn observe(&mut self, s: &Session, ms: u64) {
        let key = s.key();
        if let Some((_, previous, when)) = self.items.iter_mut().find(|(k, ..)| k == &key) {
            if *when <= ms {
                *when = ms;
                if previous != s {
                    previous.clone_from(s)
                }
            }
        } else {
            self.items.push((key, s.clone(), ms))
        }
    }
    pub fn expire(&mut self, now: u64) {
        self.items.retain(|(_, _, t)| now.saturating_sub(*t) < 5000)
    }
    pub fn cards(
        &mut self,
        c: &Catalog,
        p: &Profile,
        now: u64,
        mis: &HashSet<String>,
    ) -> Vec<AppCard> {
        self.expire(now);
        self.items
            .iter()
            .map(|(key, app, t)| {
                let r = c.route(p, &app.name, &app.hint, Some(key), false);
                AppCard {
                    name: key.clone(),
                    label: if app.label.is_empty() {
                        c.identify(&app.name).label
                    } else {
                        app.label.clone()
                    },
                    target: r.target,
                    source: r.source.into(),
                    playing: now.saturating_sub(*t) < 250,
                    mismatch: mis.contains(key),
                    actual: String::new(),
                    exe: app.name.clone(),
                    prediction: c.route(p, &app.name, &app.hint, None, true).target,
                }
            })
            .collect()
    }
}
