//! Only names and source identifiers are bundled. Scene metadata is separate from the online source.
//! Only a chosen preset is retrieved. The preview never writes mixer or audio state.
use crate::{
    AppWindow, EffectsData, LibraryEntry, PresetLibrary, eq_file::EqFile, eq_plot,
    eq_session::notice, eq_sonar,
};
use anyhow::{Context, Result, ensure};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{
    collections::BTreeMap,
    fmt::Write,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, mpsc},
    thread,
};

const FACTORY: &str = "576eb5d38895af236d7cc6e7fc8fd3f79a3be012";
const RESOURCES: &str = "68fd53f39f3a55e8233f867ec7f439af5f7f2fa8";
#[path = "eq_sources.rs"]
mod sources;
const TITLES: [&str; 6] = ["全部", "游戏", "音乐", "影视", "人声", "特殊效果"];
const MAX_CACHE: u64 = 2 * 1024 * 1024;

struct Entry {
    source: &'static str,
    file: &'static str,
    title: &'static str,
    subtitle: String,
    category: usize,
    terms: String,
}
fn normalize(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
fn entries() -> &'static [Entry] {
    static CATALOG: OnceLock<Vec<Entry>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let mut entries: Vec<Entry> = include_str!("../assets/eq-library.tsv")
            .lines()
            .map(|line| {
                let mut cols = line.split('\t');
                let source = cols.next().unwrap();
                let file = cols.next().unwrap();
                let category: usize = cols.next().unwrap().parse().unwrap();
                let title = cols.next().unwrap();
                let aliases = cols.next().unwrap();
                let subtitle = match source {
                    "factory" => "音效增强器 · 官方内置",
                    "bonus" => "音效增强器 · 官方扩展",
                    "sonar" if file.contains("[Mic]") => "赛睿声纳 · 麦克风",
                    "sonar" if file.contains("[Chat]") => "赛睿声纳 · 语聊",
                    "sonar" => "赛睿声纳 · 社区整理",
                    "sculpt" => "音色雕刻 · 十六段",
                    "edge" | "voice" => "声锋 · 均衡器音色",
                    _ => unreachable!(),
                }
                .to_string();
                let terms = normalize(&format!("{title} {aliases} {subtitle} {file}"));
                Entry {
                    source,
                    file,
                    category,
                    title,
                    subtitle,
                    terms,
                }
            })
            .collect();
        // Sort once by what is displayed, using the same natural zh-CN order as app lists.
        entries.sort_by_cached_key(|e| (crate::settings::sort_key(e.title), e.category, e.file));
        entries
    })
}
fn matches(query: &str, category: usize) -> Vec<usize> {
    let q = normalize(query);
    entries()
        .iter()
        .enumerate()
        .filter(|(_, e)| (category == 0 || e.category == category) && e.terms.contains(&q))
        .map(|(i, _)| i)
        .collect()
}
fn filter(ui: &AppWindow) {
    let lib = ui.global::<PresetLibrary>();
    let rows = matches(&lib.get_query(), lib.get_category() as usize)
        .into_iter()
        .map(|id| {
            let e = &entries()[id];
            LibraryEntry {
                key: id as i32,
                title: e.title.into(),
                subtitle: e.subtitle.as_str().into(),
                category: TITLES[e.category].into(),
            }
        })
        .collect::<Vec<_>>();
    lib.set_rows(ModelRc::new(VecModel::from(rows)));
}
fn encoded(file: &str) -> String {
    let mut out = String::new();
    for b in file.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            write!(&mut out, "%{b:02X}").unwrap();
        }
    }
    out
}
fn download(e: &Entry) -> Result<EqFile> {
    let (repo, rev, file) = sources::location(e);
    let path = file.split('/').map(encoded).collect::<Vec<_>>().join("/");
    let bytes = eq_sonar::get(
        "raw.githubusercontent.com",
        &format!("/{repo}/{rev}/{path}"),
    )
    .or_else(|_| eq_sonar::get("cdn.jsdelivr.net", &format!("/gh/{repo}@{rev}/{path}")))?;
    sources::decode(e, &bytes)
}
fn revision() -> String {
    format!(
        "scenes1:{FACTORY}:{RESOURCES}:{}:{}:{}",
        sources::SONAR,
        sources::EDGE,
        sources::SCULPT
    )
}
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Cache {
    rev: String,
    values: BTreeMap<String, EqFile>,
}
fn cached(path: &Path) -> Cache {
    let load = || -> Option<Cache> {
        let mut bytes = Vec::new();
        fs::File::open(path)
            .ok()?
            .take(MAX_CACHE + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_CACHE {
            return None;
        }
        let cache: Cache = serde_json::from_slice(&bytes).ok()?;
        (cache.rev == revision() && cache.values.len() <= entries().len()).then_some(cache)
    };
    load().unwrap_or_else(|| Cache {
        rev: revision(),
        values: Default::default(),
    })
}
fn fetch_entry(e: &Entry, dir: Option<&Path>) -> Result<(EqFile, &'static str)> {
    let Some(dir) = dir else {
        return Ok((download(e)?, "在线预设"));
    };
    let path = dir.join("eq-library.json");
    let mut data = cached(&path);
    let key = format!("{}/{}", e.source, e.file);
    if let Some(eq) = data.values.get(&key).filter(|eq| {
        eq.validate().is_ok()
            && eq.rack.is_some() == matches!(e.source, "factory" | "bonus")
            && !eq.bands.is_empty()
    }) {
        return Ok((eq.clone(), "本地缓存"));
    }
    let eq = download(e)?;
    data.values.insert(key, eq.clone());
    let save = || -> Result<()> {
        fs::create_dir_all(dir)?;
        let temp = dir.join(format!("eq-library.{}.tmp", std::process::id()));
        let bytes = serde_json::to_vec(&data)?;
        ensure!(bytes.len() as u64 <= MAX_CACHE, "预设缓存过大");
        let mut f = fs::File::create_new(&temp)?;
        let write = (|| -> Result<()> {
            std::io::Write::write_all(&mut f, &bytes)?;
            drop(f);
            fs::rename(&temp, &path)?;
            Ok(())
        })();
        if write.is_err() {
            let _ = fs::remove_file(temp);
        }
        write
    };
    Ok((
        eq,
        if save().is_ok() {
            "已缓存"
        } else {
            "未缓存"
        },
    ))
}
type Loaded = (String, String, EqFile);
enum Source {
    Link(String),
    Index(usize),
}
struct Job {
    id: i32,
    source: Source,
    preview: bool,
}
impl Job {
    fn load(&self) -> Result<Loaded> {
        match &self.source {
            Source::Link(link) => {
                let (name, eq) = eq_sonar::import(link)?;
                Ok((name, "赛睿声纳 · 分享链接".into(), eq))
            }
            Source::Index(i) => {
                let e = entries().get(*i).context("找不到该预设")?;
                // Isolated UI tests never populate the user's cache.
                let folder = if self.preview {
                    None
                } else {
                    std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("FDRFlow"))
                };
                let (eq, origin) = fetch_entry(e, folder.as_deref())?;
                Ok((e.title.into(), format!("{}  ·  {origin}", e.subtitle), eq))
            }
        }
    }
}
pub(crate) fn invalidate(lib: &PresetLibrary<'_>) {
    lib.set_request_id(lib.get_request_id().wrapping_add(1));
    lib.set_busy(false);
    lib.set_failed(false);
    lib.set_payload("".into());
    lib.set_selection(-1);
}
pub fn close(ui: &AppWindow) {
    let lib = ui.global::<PresetLibrary>();
    invalidate(&lib);
    lib.set_opened(false);
    lib.set_query("".into());
    lib.set_preview(Default::default());
    lib.set_rows(Default::default());
}
fn initial(ui: &AppWindow) {
    let lib = ui.global::<PresetLibrary>();
    let fx = ui.global::<EffectsData>();
    invalidate(&lib);
    lib.set_preview(fx.get_plot_image());
    lib.set_headline("当前均衡器".into());
    lib.set_subtitle(
        format!(
            "{}  ·  {} 个节点",
            lib.get_channel_label(),
            fx.get_band_count()
        )
        .into(),
    );
    lib.set_status(
        if lib.get_mode_link() {
            "读取链接后可预览频响，确认应用前不会改变通道音效。"
        } else {
            "选择左侧预设预览频响。首次读取需要联网，已缓存的预设可离线使用。"
        }
        .into(),
    );
}
pub(crate) fn finish(ui: &AppWindow, id: i32, result: Result<Loaded>) {
    let lib = ui.global::<PresetLibrary>();
    if !lib.get_opened() || lib.get_request_id() != id {
        return;
    }
    let fx = ui.global::<EffectsData>();
    if ui.get_page() != "effects" || fx.get_active_id() != lib.get_target_id() {
        close(ui);
        return;
    }
    lib.set_busy(false);
    match result {
        Err(err) => {
            lib.set_failed(true);
            lib.set_status(
                format!("{err:#}")
                    .chars()
                    .take(100)
                    .collect::<String>()
                    .into(),
            );
        }
        Ok((name, source, mut eq)) => {
            let n = eq.bands.iter().filter(|b| b.enabled).count();
            let full = eq.rack.is_some() && !fx.get_mic();
            lib.set_eq_only(!full);
            if !full {
                eq.auto_gain = fx.get_auto_gain();
                eq.rack = None;
            }
            lib.set_preview(eq_plot::preview(
                &eq.bands,
                eq.auto_gain,
                eq.rack.map_or(fx.get_intensity() as u8, |r| r.intensity),
            ));
            lib.set_headline(name.into());
            lib.set_subtitle(source.into());
            let status = if let Some(r) = eq.rack {
                let [c, a, w, d, b] = r.steps();
                format!(
                    "清晰度 {c}    环境 {a}    环绕声 {w}    动态增强 {d}    低音增强 {b}\n将应用到「{}」，并关闭智能音量。仅应用均衡器将清零五项增强。",
                    lib.get_channel_label()
                )
            } else if !fx.get_mic() {
                format!(
                    "{} 个节点，已启用 {n} 个。应用后将清零「{}」的五项增强，保留强度。",
                    eq.bands.len(),
                    lib.get_channel_label()
                )
            } else {
                format!(
                    "{} 个节点，已启用 {n} 个。仅替换「{}」的均衡器曲线。",
                    eq.bands.len(),
                    lib.get_channel_label()
                )
            };
            lib.set_status(status.into());
            lib.set_payload(serde_json::to_string(&eq).unwrap().into());
        }
    }
}
// Coalesce rapid clicks. Stale network responses cannot change the selection or the audio.
struct Loader {
    next: Arc<Mutex<Option<Job>>>,
    wake: mpsc::SyncSender<()>,
}
impl Loader {
    fn start(ui: &AppWindow) -> Result<Self> {
        let (wake, rx) = mpsc::sync_channel(1);
        let next = Arc::new(Mutex::new(None::<Job>));
        let jobs = next.clone();
        let weak = ui.as_weak();
        thread::Builder::new()
            .name("Flow preset reader".into())
            .spawn(move || {
                while rx.recv().is_ok() {
                    let Some(job) = jobs.lock().unwrap().take() else {
                        continue;
                    };
                    let result = job.load();
                    if weak
                        .upgrade_in_event_loop(move |ui| finish(&ui, job.id, result))
                        .is_err()
                    {
                        break;
                    }
                }
            })?;
        Ok(Self { next, wake })
    }
    fn submit(&self, job: Job) -> Result<()> {
        *self.next.lock().unwrap() = Some(job);
        ensure!(
            !matches!(
                self.wake.try_send(()),
                Err(mpsc::TrySendError::Disconnected(_))
            ),
            "预设读取器已关闭"
        );
        Ok(())
    }
}
pub fn bind(ui: &AppWindow) {
    let weak = ui.as_weak();
    let worker = std::cell::OnceCell::new();
    ui.global::<PresetLibrary>().on_action(move |k, value| {
        let Some(ui) = weak.upgrade() else { return };
        let lib = ui.global::<PresetLibrary>();
        let fx = ui.global::<EffectsData>();
        match k.as_str() {
            "open" | "link" => {
                if fx.get_file_busy() || fx.get_solo() >= 0 || fx.get_active_id().is_empty() {
                    return;
                }
                lib.set_mode_link(k == "link");
                lib.set_eq_only(true);
                lib.set_target_id(fx.get_active_id());
                let channel = fx
                    .get_tabs()
                    .iter()
                    .find(|x| x.id == fx.get_active_id())
                    .map(|x| x.title)
                    .unwrap_or(fx.get_active_id());
                lib.set_channel_label(channel);
                lib.set_query("".into());
                lib.set_category(0);
                initial(&ui);
                if !lib.get_mode_link() {
                    filter(&ui);
                }
                lib.set_opened(true);
            }
            "close" => close(&ui),
            "filter" => {
                invalidate(&lib);
                lib.set_status("选择预设后可预览并应用。".into());
                filter(&ui);
            }
            "edit" => {
                invalidate(&lib);
                lib.set_status("点击「读取预设」预览分享链接。".into());
            }
            "choose" | "fetch" => {
                if !lib.get_opened() {
                    return;
                }
                let source = if k == "fetch" {
                    if lib.get_busy() {
                        return;
                    }
                    let link = lib.get_query().to_string();
                    if link.len() > 4096 {
                        lib.set_failed(true);
                        lib.set_status("Sonar 分享链接过长".into());
                        return;
                    }
                    Source::Link(link)
                } else {
                    let Ok(i) = value.parse::<usize>() else {
                        return;
                    };
                    if i >= entries().len() {
                        return;
                    }
                    Source::Index(i)
                };
                // Keep the last fully rendered preview while I/O is in flight.
                // Only invalidate its right to be applied. Late completions are ignored.
                invalidate(&lib);
                if let Source::Index(i) = &source {
                    lib.set_selection(*i as i32);
                }
                lib.set_busy(true);
                lib.set_status("正在读取预设…".into());
                let id = lib.get_request_id();
                let loader = worker.get_or_init(|| Loader::start(&ui).ok());
                let result = loader.as_ref().context("无法启动预设读取器").and_then(|w| {
                    w.submit(Job {
                        id,
                        source,
                        preview: ui.get_preview(),
                    })
                });
                if let Err(e) = result {
                    finish(&ui, id, Err(e));
                }
            }
            "apply" | "eq-only" => {
                if !lib.get_opened() || lib.get_busy() || lib.get_payload().is_empty() {
                    return;
                }
                if fx.get_active_id() != lib.get_target_id() || ui.get_page() != "effects" {
                    close(&ui);
                    notice(&ui, "通道已切换，未应用预设");
                    return;
                }
                let mut payload = lib.get_payload();
                if k == "eq-only" {
                    let Ok(mut eq) = serde_json::from_str::<EqFile>(&payload) else {
                        return;
                    };
                    eq.rack = None;
                    eq.auto_gain = fx.get_auto_gain();
                    payload = serde_json::to_string(&eq).unwrap().into();
                }
                let name = lib.get_headline();
                close(&ui);
                fx.invoke_import_preset(
                    name,
                    payload,
                    if k == "eq-only" {
                        "已应用 EQ"
                    } else {
                        "已应用预设"
                    }
                    .into(),
                );
            }
            _ => (),
        }
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn library_entries_are_unique_searchable_and_scoped() {
        let all = entries();
        let mut names = std::collections::HashSet::new();
        assert_eq!(all.len(), 410);
        assert_eq!(matches("经典处理", 5).len(), 1);
        for e in all {
            assert!(names.insert(e.title));
            assert!(!e.title.chars().any(|c| c.is_ascii_alphabetic()));
            assert!(!e.file.contains(['/', '\\']));
        }
        assert_eq!(matches("三角洲行动", 1), matches("Delta Force", 1));
        assert_eq!(matches("鸣潮", 1).len(), 1);
        assert_eq!(matches("CS2 by FaZe", 1), matches("CS2 Pro Preset", 1));
        assert_eq!(matches("电话听筒", 5).len(), 1);
        assert!(matches("Universal FPS Competitive", 0).is_empty());
        for category in 0..=5 {
            let rows = matches("", category);
            assert!(
                rows.windows(2)
                    .all(|p| crate::settings::sort_key(all[p[0]].title)
                        <= crate::settings::sort_key(all[p[1]].title))
            );
        }
        assert!(crate::settings::sort_key("2") < crate::settings::sort_key("10"));
        assert!(crate::settings::sort_key("暗黑") < crate::settings::sort_key("战地"));
        assert_eq!(encoded("R&B.fac"), "R%26B.fac");
    }
    #[test]
    #[ignore = "requires local pinned upstream checkouts"]
    fn all_curve_and_effect_combinations_are_unique() {
        use flow_contracts::Kind;
        let base = PathBuf::from(std::env::var_os("FLOW_SCENE_ROOT").unwrap());
        let mut curves = std::collections::HashMap::new();
        for e in entries() {
            let (_, _, file) = sources::location(e);
            let path = match e.source {
                "factory" => base.join("flow-fx-122/factory").join(e.file),
                "bonus" => base.join("flow-eq-122/resources").join(file),
                "sonar" => base
                    .join("flow-library-122/Arctis-Sound-Manager")
                    .join(file),
                "sculpt" => base.join("scene122/sculpteq").join(file),
                _ => base.join("scene122/SonicEdge").join(file),
            };
            let eq = sources::decode(e, &fs::read(&path).unwrap())
                .unwrap_or_else(|err| panic!("{}: {err}", e.title));
            eq.validate().unwrap();
            let mut key = Vec::new();
            for b in eq.bands.iter().filter(|b| b.enabled) {
                let gain = match b.kind {
                    Kind::Notch | Kind::HighPass | Kind::LowPass => 0.,
                    _ if b.gain == 0. => continue,
                    _ => b.gain,
                };
                key.push((
                    b.kind as u8,
                    b.freq.to_bits(),
                    gain.to_bits(),
                    b.q.to_bits(),
                ));
            }
            key.sort_unstable();
            if let Some(old) =
                curves.insert((key, eq.rack.map(|r| r.effective()), eq.eq_on), e.title)
            {
                panic!("重复曲线 {old} 和 {}", e.title)
            }
        }
    }
    #[test]
    #[ignore = "online GitHub preset and offline cache"]
    fn cached_library_live() {
        let dir = std::env::temp_dir().join(format!(
            "flow-eq-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        for title in [
            "游戏",
            "经典摇滚",
            "鸣潮",
            "电话听筒",
            "射击竞技",
            "人声聚焦",
        ] {
            let entry = entries().iter().find(|e| e.title == title).unwrap();
            let (downloaded, origin) = fetch_entry(entry, Some(&dir)).unwrap();
            assert_eq!(origin, "已缓存");
            let (again, origin) = fetch_entry(entry, Some(&dir)).unwrap();
            assert_eq!(origin, "本地缓存");
            assert_eq!(downloaded, again);
            println!(
                "Library fetched {} and reloaded identical cached EQ",
                entry.title
            );
        }
        assert_eq!(cached(&dir.join("eq-library.json")).values.len(), 6);
        let _ = std::fs::remove_file(dir.join("eq-library.json"));
        let _ = std::fs::remove_dir(dir);
    }
}
