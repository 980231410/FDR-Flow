//! Settings and application assignment, using the same keys as the audio engine.
use crate::{AppWindow, SettingsData, SettingsItem};
use serde_json::{Value, json};
use slint::{Color, ComponentHandle, Model, ModelRc, VecModel};
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

const PAGE_SIZE: usize = 40;
const TARGETS: [&str; 7] = ["game", "chat", "media", "browser", "aux1", "aux2", "smart"];

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}
fn list(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn info(id: &str) -> (&'static str, u32) {
    match id {
        "game" => ("Game", 0xa49aff),
        "chat" => ("Chat", 0x5bdbc5),
        "media" => ("Media", 0xf6a1ce),
        "browser" => ("Browser", 0x71baff),
        "personal" => ("Personal", 0x8abeff),
        "stream" => ("Stream", 0x5bdbc5),
        "mic1" => ("麦克风 1", 0xf8bd76),
        "mic2" => ("麦克风 2", 0xff9985),
        "aux1" => ("Aux1", 0xe5b578),
        "aux2" => ("Aux2", 0xc49cff),
        "aux3" => ("Aux3", 0xf999a1),
        "monitor" => ("跟随混音监听设备", 0x8abeff),
        "unassigned" => ("直接输出", 0xaab8ca),
        _ => ("Smart Switch", 0x8abeff),
    }
}
fn item(id: &str, title: &str) -> SettingsItem {
    SettingsItem {
        id: id.into(),
        title: title.into(),
        ..Default::default()
    }
}
fn channel(id: &str) -> SettingsItem {
    let (title, rgb) = info(id);
    SettingsItem {
        marked: true,
        tint: Color::from_argb_encoded(0xff000000 | rgb),
        ..item(id, title)
    }
}
fn update(
    model: ModelRc<SettingsItem>,
    rows: Vec<SettingsItem>,
    set: impl FnOnce(ModelRc<SettingsItem>),
) {
    if let Some(list) = model.as_any().downcast_ref::<VecModel<SettingsItem>>()
        && list.row_count() == rows.len()
    {
        for (i, row) in rows.into_iter().enumerate() {
            if list.row_data(i).as_ref() != Some(&row) {
                list.set_row_data(i, row);
            }
        }
    } else {
        set(ModelRc::new(VecModel::from(rows)));
    }
}
fn port<'a>(scan: &'a Value, key: &str) -> &'a Value {
    list(&scan["ports"])
        .iter()
        .find(|p| p["key"] == key)
        .unwrap_or(&Value::Null)
}
fn ports(state: &Value, scan: &Value, mix: bool) -> Vec<SettingsItem> {
    let group = if mix { "mixes" } else { "speakers" };
    list(&state[group])
        .iter()
        .map(|r| {
            let id = s(&r["id"]);
            let mut card = channel(id);
            let key = format!("{}:{id}", if mix { "mix" } else { "speaker" });
            let p = port(scan, &key);
            let mic = id.starts_with("mic");
            let wanted = r["enabled"] == true && (!mic || !s(&r["device"]).is_empty());
            if mix {
                card.title = format!("{} Mix", card.title).into();
            } else if mic && !s(&r["deviceName"]).is_empty() {
                card.title = s(&r["deviceName"]).into();
            }
            if !s(&r["alias"]).is_empty() { card.title = s(&r["alias"]).into(); }
            let error = s(&p["error"]);
            card.marked = false;
            if p["retryable"]==true && p["busy"]!=true {card.value=key.into();}
            card.detail = if scan["preview"] == true {
                if wanted {
                    "预览 · 已选择".into()
                } else {
                    "预览 · 未启用".into()
                }
            } else if !error.is_empty() {
                format!("创建失败 · {error}").into()
            } else if s(&p["id"]).is_empty() {
                match s(&p["stage"]) {
                    "release" => "等待旧设备释放",
                    "connect" => "正在连接驱动",
                    "enumerate" => "等待 Windows 识别",
                    _ => "准备音频设备",
                }
                .into()
            } else if p["busy"] == true || p["enabled"] != wanted {
                "正在切换".into()
            } else if wanted {
                card.marked = true;
                "已启用".into()
            } else {
                card.local = true;
                "已停用".into()
            };
            card
        })
        .collect()
}
fn physical(scan: &Value, input: bool) -> impl Iterator<Item = &Value> {
    list(&scan["devices"])
        .iter()
        .filter(move |v| v["input"] == input && v["virtual"] != true)
}
fn direct_choices(scan: &Value) -> Vec<SettingsItem> {
    let mut choices = vec![channel("monitor"), channel("smart")];
    choices.extend(
        physical(scan, false).map(|d| item(&format!("physical:{}", s(&d["id"])), s(&d["name"]))),
    );
    choices
}
fn devices(state: &Value, scan: &Value, input: bool) -> (SettingsItem, Vec<SettingsItem>) {
    let selection = s(&state[if input {
        "windowsInput"
    } else {
        "windowsOutput"
    }]);
    let mut rows = Vec::new();
    if !input {
        rows.push(channel("monitor"));
        rows.push(channel("smart"));
    }
    rows.extend(physical(scan, input).map(|v| item(s(&v["id"]), s(&v["name"]))));
    if input {
        for r in list(&state["mixes"])
            .iter()
            .filter(|v| v["enabled"] == true)
        {
            let id = s(&r["id"]);
            let key = format!("mix:{id}");
            let p = port(scan, &key);
            if p["enabled"] == true
                && p["busy"] != true
                && !s(&p["id"]).is_empty()
                && s(&p["error"]).is_empty()
            {
                let mut mix = channel(id);
                mix.id = key.into();
                mix.title = crate::mixer::mix_label(r).into();
                rows.push(mix);
            }
        }
    }
    rows.push(item("", "不更改"));
    let mut current = rows
        .iter()
        .find(|r| r.id == selection)
        .cloned()
        .unwrap_or_else(|| {
            item(
                selection,
                if selection.starts_with("mix:") {
                    "等待设备就绪"
                } else {
                    "设备已断开"
                },
            )
        });
    current.detail = list(&scan["devices"])
        .iter()
        .find(|d| d["input"] == input && d["default"] == true)
        .map_or("无可用设备", |v| s(&v["name"]))
        .into();
    (current, rows)
}

fn priority_ids<'a>(state: &'a Value, scan: &'a Value) -> Vec<&'a str> {
    let mut ids = vec![];
    for id in list(&state["priority"])
        .iter()
        .map(s)
        .chain(physical(scan, false).map(|d| s(&d["id"])))
    {
        if !id.is_empty() && !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}
fn priorities(state: &Value, scan: &Value) -> Vec<SettingsItem> {
    priority_ids(state, scan)
        .into_iter()
        .map(|id| {
            if let Some(v) = physical(scan, false).find(|v| v["id"] == id) {
                SettingsItem {
                    local: true,
                    ..item(id, s(&v["name"]))
                }
            } else {
                let tail: String = id
                    .chars()
                    .rev()
                    .take(9)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                item(id, &format!("设备已断开 · {tail}"))
            }
        })
        .collect()
}
pub fn assign(state: &mut Value, exe: &str, target: &str) {
    let exe = exe.trim().to_lowercase();
    if exe.is_empty() {
        return;
    }
    if target.is_empty() {
        for key in ["ruleEdits", "assignedAt"] {
            if let Some(map) = state[key].as_object_mut() {
                map.remove(&exe);
            }
        }
    } else if (target == "unassigned" || TARGETS.contains(&target))
        && state["ruleEdits"][&exe] != target
    {
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        state["assignedAt"][&exe] = json!(at);
        state["ruleEdits"][&exe] = json!(target);
    }
}
const BUFFERS: [(&str, &str, &str, i64); 6] = [
    (
        "app",
        "应用输入队列",
        "为游戏、音乐和视频等应用预留声音数据。",
        10,
    ),
    (
        "capture",
        "麦克风采集缓冲",
        "自动时从 10 ms 开始，设备不支持时尝试更高档位。",
        10,
    ),
    (
        "mic",
        "麦克风输入队列",
        "减轻麦克风采集不稳定造成的断音。",
        10,
    ),
    (
        "monitor",
        "物理监听队列",
        "为耳机和扬声器预留混音后的音频。",
        20,
    ),
    (
        "recording",
        "虚拟麦克风输出队列",
        "为录制、直播和语音应用预留混音后的音频。",
        20,
    ),
    (
        "playback",
        "设备播放缓冲",
        "由播放设备的最小周期限制，自动时会随负载调整。",
        5,
    ),
];
fn steps(key: &str) -> &'static [i64] {
    match key {
        "capture" => &[10, 20, 30],
        "playback" => &[5, 10, 15, 20, 30],
        _ => &[10, 20, 30, 40],
    }
}
fn times(key: &str) -> Vec<SettingsItem> {
    steps(key)
        .iter()
        .map(|v| item(&v.to_string(), &format!("{v} ms")))
        .collect()
}
fn buffer_profile(state: &Value) -> &'static str {
    match state["buffers"]["profile"].as_str() {
        Some("stable") => "stable",
        Some("balanced") => "balanced",
        _ => "low",
    }
}
fn buffer_rows(state: &Value) -> Vec<SettingsItem> {
    BUFFERS
        .iter()
        .map(|&(key, title, detail, base)| {
            let b = &state["buffers"][key];
            let auto = b["auto"] != false;
            let chosen = if auto {
                match (buffer_profile(state), key) {
                    ("stable", "app" | "monitor") => 30,
                    ("balanced", "app") => 20,
                    ("stable" | "balanced", "playback") => 10,
                    _ => base,
                }
            } else {
                b["ms"]
                    .as_i64()
                    .filter(|n| steps(key).contains(n))
                    .unwrap_or(base)
            };
            SettingsItem {
                detail: detail.into(),
                marked: auto,
                value: chosen.to_string().into(),
                ..item(key, title)
            }
        })
        .collect()
}
fn edit_buffer(state: &mut Value, field: &str, value: &str) {
    let Some((cmd, key)) = field.split_once('.') else {
        return;
    };
    let Some(&(_, _, _, base)) = BUFFERS.iter().find(|b| b.0 == key) else {
        return;
    };
    let b = &mut state["buffers"][key];
    match cmd {
        "auto" if matches!(value, "true" | "false") => {
            let manual = b["ms"]
                .as_i64()
                .filter(|n| steps(key).contains(n))
                .unwrap_or(base);
            *b = json!({"ms":manual,"auto":value=="true"});
        }
        "buffer" if b["auto"] == false => {
            if let Some(ms) = value.parse::<i64>().ok().filter(|n| steps(key).contains(n)) {
                b["ms"] = json!(ms);
            }
        }
        _ => {}
    }
}
pub fn apply(state: &mut Value, scan: &Value, _section: &str, key: &str, value: &str) {
    match key {
        "bufferProfile" if matches!(value,"low"|"balanced"|"stable") => state["buffers"]["profile"]=json!(value),
        "resetBuffers" => state["buffers"] = json!({}),
        _ if key.starts_with("auto.") || key.starts_with("buffer.") => {
            edit_buffer(state, key, value)
        }
        "fastStart" | "closeToTray" => state[key] = json!(value == "true"),
        "windowsInput" | "windowsOutput" => {
            if devices(state, scan, key == "windowsInput")
                .1
                .iter()
                .any(|d| d.id == value)
            {
                state[key] = json!(value);
            }
        }
        "fallback" if direct_choices(scan).iter().any(|r| r.id == value) => {
            state["fallback"] = json!(value)
        }
        "forget" => {
            if !physical(scan, false).any(|d| d["id"] == value)
                && let Some(ids) = state["priority"].as_array_mut()
            {
                ids.retain(|id| id != value);
            }
        }
        _ if key.starts_with("move.") => {
            let mut ids = priority_ids(state, scan);
            if let (Ok(from), Ok(to)) = (key[5..].parse::<usize>(), value.parse::<usize>())
                && from < ids.len()
                && to < ids.len()
                && from != to
            {
                let id = ids.remove(from);
                ids.insert(to, id);
                state["priority"] = json!(ids);
            }
        }
        _ if key.starts_with("rule.") => assign(state, &key[5..], value),
        _ => {}
    }
}

// NLS sort keys preserve the old zh-CN numeric ordering without an ICU data bundle.
#[cfg(windows)]
pub(crate) fn sort_key(label: &str) -> Vec<u8> {
    use std::ptr::null;
    use windows_sys::Win32::Globalization::{
        LCMAP_SORTKEY, LCMapStringEx, NORM_IGNORECASE, SORT_DIGITSASNUMBERS,
    };
    let source: Vec<_> = label.encode_utf16().chain([0]).collect();
    let mut buffer = vec![0u8; source.len() * 8 + 32];
    // SAFETY: input is NUL-terminated, LCMAP_SORTKEY counts output in bytes.
    // NLS treats the destination pointer as a byte buffer when this flag is set.
    let n = unsafe {
        LCMapStringEx(
            windows_sys::core::w!("zh-CN"),
            LCMAP_SORTKEY | NORM_IGNORECASE | SORT_DIGITSASNUMBERS,
            source.as_ptr(),
            -1,
            buffer.as_mut_ptr().cast(),
            buffer.len() as i32,
            null(),
            null(),
            0,
        )
    };
    if n <= 0 {
        return label.to_lowercase().into_bytes();
    }
    buffer.truncate(n as usize);
    buffer.shrink_to_fit();
    buffer
}
#[cfg(not(windows))]
pub(crate) fn sort_key(label: &str) -> Vec<u8> {
    label.to_lowercase().into_bytes()
}

struct Entry {
    title: String,
    lower: String,
    key: Vec<u8>,
    route: String,
}
impl Entry {
    fn new(title: String, route: String) -> Self {
        Self {
            lower: title.to_lowercase(),
            key: sort_key(&title),
            title,
            route,
        }
    }
}
type Catalogue = HashMap<String, Entry>;
fn catalogue() -> &'static Catalogue {
    static CATALOGUE: OnceLock<Catalogue> = OnceLock::new();
    CATALOGUE.get_or_init(|| {
        let location = std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.parent()?.join("Rules/classification.json")));
        let bytes = location
            .and_then(|p| std::fs::read(p).ok())
            .or_else(|| std::fs::read("assets/classification.json").ok())
            .unwrap_or_default();
        serde_json::from_slice::<HashMap<String, [String; 2]>>(&bytes)
            .unwrap_or_default()
            .into_iter()
            .map(|(exe, [title, route])| (exe.to_lowercase(), Entry::new(title, route)))
            .collect()
    })
}

struct App<'a> {
    exe: &'a str,
    entry: &'a Entry,
    target: &'a str,
    here: bool,
    changed: bool,
    time: u64,
}
impl App<'_> {
    fn row(&self) -> SettingsItem {
        let (detail, rgb) = info(self.target);
        SettingsItem {
            scope: if let Some(pkg)=self.exe.strip_prefix("pkg:") {
                format!("应用包 · {pkg}")
            } else if let Some((folder,file))=self.exe.rsplit_once('\\') {
                format!("{file} · {}",folder.rsplit('\\').take(2).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\\"))
            } else {
                format!("{} · 同名程序通用",self.exe)
            }.into(),
            marked: self.changed,
            local: self.here,
            detail: detail.into(),
            value: self.target.into(),
            tint: Color::from_argb_encoded(0xff000000 | rgb),
            ..item(self.exe, &self.entry.title)
        }
    }
}
struct LocalIndex {
    installed: Value,
    active: Value,
    entries: Catalogue,
    filenames: HashMap<String,String>,
}

fn local_index(scan: &Value, known: &Catalogue) -> std::rc::Rc<LocalIndex> {
    use std::rc::Rc;
    thread_local! {
        static INDEX: std::cell::RefCell<Option<Rc<LocalIndex>>> = const { std::cell::RefCell::new(None) };
    }
    if let Some(hit) = INDEX.with(|cache| cache.borrow().as_ref()
        .filter(|idx| idx.active == scan["apps"] && idx.installed == scan["inventory"]).cloned()) {
        return hit;
    }
    let mut local: Catalogue = HashMap::new();
    let mut filenames = HashMap::new();
    for app in list(&scan["apps"]).iter().chain(list(&scan["inventory"])) {
        let name = s(&app["name"]).to_lowercase();
        if name.is_empty() {
            continue;
        }
        let title = if s(&app["label"]).is_empty() {
            name.trim_end_matches(".exe")
        } else {
            s(&app["label"])
        };
        let file = if s(&app["exe"]).is_empty(){name.clone()}else{s(&app["exe"]).to_lowercase()};
        let builtin = known.get(&file).map_or("unassigned", |r| r.route.as_str());
        filenames.insert(name.clone(),file);
        let builtin=match s(&app["prediction"]) {
            "" => builtin,
            "monitor" => "unassigned",
            v if v.starts_with("physical:") => "unassigned",
            v=>v,
        };
        let route = match s(&app["source"]) {
            "builtin" | "rule" if !s(&app["target"]).is_empty() => s(&app["target"]),
            _ => local.get(&name).map_or(builtin, |r| r.route.as_str()),
        };
        let e = Entry::new(title.to_owned(), route.to_owned());
        local.insert(name, e);
    }
    let next = Rc::new(LocalIndex { installed:scan["inventory"].clone(), active:scan["apps"].clone(),
        entries:local, filenames });
    INDEX.with(|cache| cache.replace(Some(next.clone())));
    next
}

// Only the immutable catalogue is filtered incrementally. Manual rules,
// installed status and active channels are always evaluated against live data.
type Hit = (&'static String, &'static Entry);
fn builtin_hits(query: &str) -> std::rc::Rc<Vec<Hit>> {
    use std::rc::Rc;
    thread_local! {
        static MATCHES: std::cell::RefCell<Option<(String,Rc<Vec<Hit>>)>> = const { std::cell::RefCell::new(None) };
    }
    MATCHES.with(|cache| {
        let mut cache=cache.borrow_mut();
        let matches = |(k,e): &Hit| k.contains(query) || e.lower.contains(query);
        let hits:Vec<Hit>=match cache.as_ref() {
            Some((q,h)) if q==query => return h.clone(),
            Some((q,h)) if query.starts_with(q) => h.iter().copied().filter(matches).collect(),
            _ => catalogue().iter().filter(matches).collect(),
        };
        let hits=Rc::new(hits);
        *cache=Some((query.to_owned(), hits.clone()));
        hits
    })
}

fn rules(
    state: &Value,
    scan: &Value,
    section: &str,
    adding: bool,
    installed_only: bool,
    query: &str,
    page: usize,
) -> (usize, usize, Vec<SettingsItem>) {
    let all = section == "rules";
    let known = catalogue();
    let index = local_index(scan, known);
    let local = &index.entries;
    let filenames = &index.filenames;
    let local_only = all && installed_only;
    // Manually selected executables remain editable even after they are uninstalled.
    let mut extras: Catalogue = HashMap::new();
    for key in state["ruleEdits"]
        .as_object()
        .into_iter()
        .flat_map(|map| map.keys())
    {
        if !local_only && !known.contains_key(key) && !local.contains_key(key) {
            extras.insert(
                key.clone(),
                Entry::new(key.trim_end_matches(".exe").to_owned(), "unassigned".into()),
            );
        }
    }
    let query = query.trim().to_lowercase();
    let builtins = if local_only { Default::default() } else { builtin_hits(&query) };
    let mut apps = Vec::new();
    for (exe, entry, here) in local
        .iter()
        .map(|(k, v)| (k, v, true))
        .chain(extras.iter().map(|(k, v)| (k, v, false)))
        .chain(
            builtins.iter().copied()
                .filter(|(k, _)| {
                    (all || !state["ruleEdits"][*k].is_null()) && !local.contains_key(*k)
                })
                .map(|(k, v)| (k, v, false)),
        )
    {
        if !query.is_empty() && !exe.contains(&query) && !entry.lower.contains(&query) {
            continue;
        }
        let manual = state["ruleEdits"][exe].as_str();
        let inherited=filenames.get(exe).and_then(|file|state["ruleEdits"][file].as_str());
        let target = manual.or(inherited).unwrap_or(&entry.route);
        let direct = target == "smart" || target == "unassigned";
        if !all && (if adding { !direct } else { section != target }) {
            continue;
        }
        apps.push(App {
            exe,
            entry,
            here,
            changed: manual.is_some(),
            target,
            time: if all || adding {
                0
            } else {
                state["assignedAt"][exe].as_u64().or_else(||filenames.get(exe).and_then(|f|state["assignedAt"][f].as_u64())).unwrap_or(0)
            },
        });
    }
    let total = apps.len();
    let page = page.min(total.saturating_sub(1) / PAGE_SIZE);
    let start = page * PAGE_SIZE;
    let end = (start + PAGE_SIZE).min(total);
    // Only sort the visible page. A newly typed search should not cause every
    // built-in rule to be materialized as a Slint object.
    let by_name = |a: &App<'_>, b: &App<'_>| {
        (all && b.here)
            .cmp(&(all && a.here))
            .then(a.time.cmp(&b.time))
            .then_with(|| a.entry.key.cmp(&b.entry.key))
            .then_with(|| a.exe.cmp(b.exe))
    };
    if start > 0 {
        apps.select_nth_unstable_by(start, by_name);
    }
    if end < total {
        apps[start..].select_nth_unstable_by(end - start, by_name);
    }
    apps[start..end].sort_unstable_by(by_name);
    (total, page, apps[start..end].iter().map(App::row).collect())
}

pub fn sync(ui: &AppWindow, state: &Value, scan: &Value, section: &str) {
    let d = ui.global::<SettingsData>();
    if d.get_section() != section {
        d.set_section(section.into());
        d.set_query("".into());
        d.set_adding(false);
        d.set_page(0);
    }
    let alias = |id: &str| list(&state["speakers"]).iter()
        .find(|r| r["id"] == id).map(|r| s(&r["alias"])).filter(|name| !name.is_empty());
    d.set_heading(
        match section {
            "devices" | "system" | "buffers" => "设置",
            "priority" => "Smart Switch 优先级",
            "rules" => "应用分配",
            other => alias(other).unwrap_or(info(other).0),
        }
        .into(),
    );
    d.set_close_to_tray(state["closeToTray"] != false);
    d.set_fast_start(state["fastStart"] != false);
    match section {
        "buffers" => {
            d.set_buffer_profile(buffer_profile(state).into());
            update(d.get_buffers(), buffer_rows(state), |v| d.set_buffers(v));
            update(d.get_queue_options(), times("app"), |v| {
                d.set_queue_options(v)
            });
            update(d.get_capture_options(), times("capture"), |v| {
                d.set_capture_options(v)
            });
            update(d.get_playback_options(), times("playback"), |v| {
                d.set_playback_options(v)
            });
        }
        "devices" => {
            let (current, options) = devices(state, scan, false);
            d.set_output(current);
            update(d.get_outputs(), options, |v| d.set_outputs(v));
            let (current, options) = devices(state, scan, true);
            d.set_input(current);
            update(d.get_inputs(), options, |v| d.set_inputs(v));
        }
        "system" => {
            let mut speakers=ports(state,scan,false);
            let entry=port(scan,"input:managed");
            let mut input=channel("monitor");
            input.title="FDR Flow Input".into();
            input.value=if entry["retryable"]==true {"input:managed".into()}else{"".into()};
            input.marked=entry["enabled"]==true && entry["busy"]!=true;
            input.local=!input.marked && entry["busy"]!=true && !s(&entry["id"]).is_empty();
            input.detail=if !s(&entry["error"]).is_empty() {"应用入口连接失败"}else if input.marked {"应用接收端 · 请勿录制"}else if input.local {"已停用"}else{"正在准备应用入口"}.into();
            speakers.push(input);
            update(d.get_speakers(), speakers, |v| {
                d.set_speakers(v)
            });
            update(d.get_mixes(), ports(state, scan, true), |v| d.set_mixes(v));
        }
        "priority" => update(d.get_priorities(), priorities(state, scan), |v| {
            d.set_priorities(v)
        }),
        _ => {
            let choices = direct_choices(scan);
            let selected = s(&state["fallback"]);
            d.set_direct_choice(
                choices
                    .iter()
                    .find(|x| x.id == selected)
                    .cloned()
                    .unwrap_or_else(|| item(selected, "设备离线 · 暂用 Smart Switch")),
            );
            update(d.get_channels(), choices, |v| d.set_channels(v));
            let mut targets = vec![channel("unassigned")];
            if section == "rules" {
                targets.extend(TARGETS.into_iter().map(channel));
            } else {
                targets.extend(
                    list(&state["speakers"])
                        .iter()
                        .take(6)
                        .filter(|r| r["enabled"] == true)
                        .map(|r| channel(s(&r["id"]))),
                );
            }
            for target in &mut targets {
                if let Some(name) = alias(target.id.as_str()) { target.title = name.into(); }
            }
            update(d.get_targets(), targets, |v| d.set_targets(v));
            let (total, page, mut rows) = rules(
                state,
                scan,
                section,
                d.get_adding(),
                d.get_installed_only(),
                d.get_query().as_str(),
                d.get_page().max(0) as usize,
            );
            for row in &mut rows {
                if let Some(name) = alias(row.value.as_str()) { row.detail = name.into(); }
            }
            d.set_total(total as i32);
            d.set_page(page as i32);
            d.set_pages(total.div_ceil(PAGE_SIZE).max(1) as i32);
            update(d.get_rows(), rows, |v| d.set_rows(v));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_cache_survives_backspace_and_replacement() {
        for q in ["a","au","aud","a","game",""] {
            let expected=catalogue().iter().filter(|(k,e)|k.contains(q)||e.lower.contains(q)).count();
            assert_eq!(builtin_hits(q).len(),expected);
        }
    }
    #[test]
    fn buffer_selection_persists_across_auto() {
        let mut state = json!({});
        assert_eq!(buffer_profile(&state), "low");
        assert!(buffer_rows(&state).iter().all(|x| x.marked));
        edit_buffer(&mut state, "auto.monitor", "false");
        edit_buffer(&mut state, "buffer.monitor", "40");
        edit_buffer(&mut state, "buffer.monitor", "17");
        assert_eq!(buffer_rows(&state)[3].value, "40");
        edit_buffer(&mut state, "auto.monitor", "true");
        edit_buffer(&mut state, "buffer.monitor", "30");
        assert_eq!(buffer_rows(&state)[3].value, "20");
        edit_buffer(&mut state, "auto.monitor", "false");
        assert_eq!(buffer_rows(&state)[3].value, "40");
        apply(&mut state, &Value::Null, "buffers", "bufferProfile", "stable");
        assert_eq!(buffer_profile(&state), "stable");
        apply(&mut state, &Value::Null, "buffers", "resetBuffers", "");
        assert_eq!(buffer_profile(&state), "low");
        assert!(buffer_rows(&state).iter().all(|x| x.marked));
    }
    #[test]
    fn priorities_include_disconnected_and_exclude_non_outputs() {
        let mut state = json!({"priority":["gone","a","a"]});
        let scan = json!({"devices":[
            {"id":"a","input":false},{"id":"b","input":false},
            {"id":"m","input":true},{"id":"loop","input":false,"virtual":true}
        ]});
        assert_eq!(priority_ids(&state, &scan), ["gone", "a", "b"]);
        apply(&mut state, &scan, "priority", "move.2", "0");
        assert_eq!(state["priority"], json!(["b", "gone", "a"]));
        apply(&mut state, &scan, "priority", "forget", "gone");
        assert_eq!(state["priority"], json!(["b", "a"]));
    }
    #[test]
    fn system_cards_keep_live_status() {
        let state = json!({"speakers":[{"id":"game","enabled":true}]});
        let mut scan = json!({"ports":[{"key":"speaker:game","stage":"enumerate","id":""}]});
        assert_eq!(ports(&state,&scan,false)[0].detail.as_str(), "等待 Windows 识别");
        scan["ports"][0] = json!({"key":"speaker:game","id":"ok","enabled":true});
        assert!(ports(&state,&scan,false)[0].marked);
        scan["ports"][0]=json!({"key":"speaker:game","error":"failed","retryable":true});
        assert_eq!(ports(&state,&scan,false)[0].value.as_str(),"speaker:game");
    }

    #[test]
    fn virtual_input_offer_requires_an_enabled_ready_port() {
        let mut state = json!({"mixes":[{"id":"personal","enabled":true},{"id":"stream","enabled":false}],"windowsInput":""});
        let mut scan = json!({"ports":[
            {"key":"mix:personal","enabled":true,"id":"abc","busy":true},
            {"key":"mix:stream","enabled":true,"id":"def"}
        ]});
        assert_eq!(devices(&state, &scan, true).1.len(), 1);
        scan["ports"][0]["busy"] = json!(false);
        assert_eq!(devices(&state, &scan, true).1[0].id, "mix:personal");
        apply(&mut state, &scan, "devices", "windowsInput", "mix:personal");
        apply(&mut state, &scan, "devices", "windowsInput", "mix:stream");
        assert_eq!(state["windowsInput"], "mix:personal");
    }
    #[test]
    fn precise_rules_fall_back_to_filename_without_losing_identity() {
        let a=r"c:\first\client.exe";
        let b=r"d:\second\client.exe";
        let mut state=json!({"ruleEdits":{"client.exe":"media"},"assignedAt":{"client.exe":42}});
        let scan=json!({"inventory":[{"name":a,"label":"App","exe":"client.exe","prediction":"game"},
            {"name":b,"label":"App","exe":"client.exe","prediction":"game"}]});
        assign(&mut state,a,"chat");
        let rows=rules(&state,&scan,"rules",false, false,"client.exe",0).2;
        assert_eq!(rows.iter().find(|x|x.id==a).unwrap().value,"chat");
        assert_eq!(rows.iter().find(|x|x.id==b).unwrap().value,"media");
        assign(&mut state,a,"");
        assert_eq!(state["assignedAt"]["client.exe"],42);
        assert_eq!(rules(&state,&scan,"rules",false, false,"client.exe",0).2.iter().find(|x|x.id==a).unwrap().value,"media");
    }

    #[test]
    fn manual_overrides_have_one_owner_across_both_views() {
        let mut state = json!({"ruleEdits":{},"assignedAt":{},"fallback":"smart"});
        let scan = json!({"inventory":[{"name":"Unlisted.Exe","label":"Flow private demo"}]});
        assert_eq!(rules(&state, &scan, "game", true, false, "demo", 0).0, 1);
        assign(&mut state, "Unlisted.exe", "game");
        assert_eq!(rules(&state, &scan, "game", false, false, "", 0).0, 1);
        assert_eq!(
            rules(&state, &scan, "rules", false, false, "Flow private demo", 0).2[0].value,
            "game"
        );
        apply(&mut state, &scan, "rules", "rule.unlisted.exe", "chat");
        assert_eq!(rules(&state, &scan, "game", false, false, "", 0).0, 0);
        assert_eq!(rules(&state, &scan, "chat", false, false, "", 0).0, 1);
        assign(&mut state, "unlisted.exe", "");
        assert_eq!(state["assignedAt"], json!({}));
        assert_eq!(state["ruleEdits"], json!({}));
    }
    #[test]
    fn installed_filter_limits_only_the_rules_list() {
        let state=json!({"ruleEdits":{"removed-test.exe":"game"}});
        let scan=json!({"inventory":[{"name":"installed-test.exe"}]});
        assert_eq!(rules(&state,&scan,"rules",false,true,"",9).0,1);
        assert_eq!(rules(&state,&scan,"rules",false,true,"removed-test",0).0,0);
        assert_eq!(rules(&state,&scan,"rules",false,false,"removed-test",0).0,1);
        assert_eq!(rules(&state,&scan,"game",false,true,"removed-test",0).0,1);
    }

    #[test]
    fn rule_pages_cover_each_local_item_once() {
        let apps:Vec<_>=(0..103).rev().map(|i|json!({"name":format!("private-qa-item-{i}.exe"),"label":format!("Flow QA {i}")})).collect();
        let scan = json!({"inventory":apps});
        let mut names = Vec::new();
        for page in 0..3 {
            let (total, current, rows) =
                rules(&json!({}), &scan, "rules", false, false, "private-qa-item-", page);
            assert_eq!((total, current), (103, page));
            names.extend(rows.into_iter().map(|r| r.id.to_string()));
        }
        assert_eq!(names.len(), 103);
        #[cfg(windows)]
        assert_eq!(names[2], "private-qa-item-2.exe");
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 103);
    }
}
