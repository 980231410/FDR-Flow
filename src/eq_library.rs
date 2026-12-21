//! Localized catalogue of public Sonar preset identifiers, not a bundled copy of GG.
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

const REV: &str = "afbf69a1767332a3a056928c74f2d305ea5cf342";
const TITLES: [&str; 5] = ["全部", "游戏", "影音", "聊天", "麦克风"];
const MAX_CACHE: u64 = 2 * 1024 * 1024;

struct Entry {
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
                let category = match cols.next() {
                    Some("game") => 1,
                    Some("media") => 2,
                    Some("chat") => 3,
                    Some("mic") => 4,
                    _ => unreachable!(),
                };
                let file = cols.next().unwrap();
                let title = cols.next().unwrap();
                let en = file.rsplit_once(" [").unwrap().0.replace('_', ":");
                let aliases = match &*en {
                    s if s.starts_with("CS2") => "反恐精英2 Counter Strike 2",
                    s if s.starts_with("CS:GO") => "反恐精英全球攻势 CSGO",
                    s if s.starts_with("COD") => "Call of Duty 使命召唤",
                    s if s.starts_with("Valorant") => "瓦洛兰特 瓦",
                    "Delta Force" => "三角洲 DF DeltaForceClient",
                    "PUBG: BATTLEGROUNDS" => "吃鸡 TslGame",
                    "League of Legends" => "LOL 英雄联盟",
                    "Wuthering Waves" => "WuWa",
                    "GTA V" => "GTA5 侠盗飞车",
                    "Rainbow Six Siege" | "Rainbow Six Siege by Ubisoft" => "R6 R6S 彩六",
                    "Dota 2" => "刀塔",
                    "Escape from Tarkov" => "EFT 塔科夫",
                    "CrossFire" => "CF",
                    "Minecraft" => "MC",
                    _ => "",
                };
                let terms = normalize(&format!("{title} {en} {aliases}"));
                let subtitle = if en == title {
                    format!("Sonar · {}", TITLES[category])
                } else {
                    en
                };
                Entry {
                    file,
                    title,
                    subtitle,
                    category,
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
    let path = format!("src/arctis_sound_manager/gui/presets/{}", encoded(e.file));
    let data = eq_sonar::get(
        "raw.githubusercontent.com",
        &format!("/loteran/Arctis-Sound-Manager/{REV}/{path}"),
    )
    .or_else(|_| {
        eq_sonar::get(
            "cdn.jsdelivr.net",
            &format!("/gh/loteran/Arctis-Sound-Manager@{REV}/{path}"),
        )
    })?;
    eq_sonar::parse(&data)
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
        (cache.rev == REV && cache.values.len() <= entries().len()).then_some(cache)
    };
    load().unwrap_or_else(|| Cache {
        rev: REV.into(),
        values: Default::default(),
    })
}
fn fetch_entry(e: &Entry, dir: Option<&Path>) -> Result<(EqFile, &'static str)> {
    let Some(dir) = dir else {
        return Ok((download(e)?, "在线预设"));
    };
    let path = dir.join("eq-library.json");
    let mut data = cached(&path);
    if let Some(eq) = data.values.get(e.file).filter(|eq| {
        eq.version == 1 && !eq.bands.is_empty() && flow_contracts::valid_bands(&eq.bands)
    }) {
        return Ok((eq.clone(), "本地缓存"));
    }
    let eq = download(e)?;
    data.values.insert(e.file.to_owned(), eq.clone());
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
                Ok((name, "SteelSeries GG · Sonar 分享".into(), eq))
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
fn invalidate(lib: &PresetLibrary<'_>) {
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
fn finish(ui: &AppWindow, id: i32, result: Result<Loaded>) {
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
            eq.auto_gain = fx.get_auto_gain();
            lib.set_preview(eq_plot::preview(&eq.bands, eq.auto_gain));
            lib.set_headline(name.into());
            lib.set_subtitle(source.into());
            lib.set_status(
                format!(
                    "{} 个节点，已启用 {n} 个。仅替换「{}」的均衡器曲线，保留其他音效。",
                    eq.bands.len(),
                    lib.get_channel_label()
                )
                .into(),
            );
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
                initial(&ui);
                filter(&ui);
            }
            "edit" => initial(&ui),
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
                initial(&ui);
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
            "apply" => {
                if !lib.get_opened() || lib.get_busy() || lib.get_payload().is_empty() {
                    return;
                }
                if fx.get_active_id() != lib.get_target_id() || ui.get_page() != "effects" {
                    close(&ui);
                    notice(&ui, "通道已切换，未应用预设");
                    return;
                }
                let payload = lib.get_payload();
                let name = lib.get_headline();
                close(&ui);
                fx.invoke_import_preset(name, payload, "已应用 EQ 预设".into());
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
        assert_eq!(all.len(), 385);
        for e in all {
            assert!(names.insert(e.file));
            assert!(e.file.ends_with(".json") && !e.file.contains(['/', '\\']));
            assert!(!e.title.is_empty() && !e.terms.is_empty());
        }
        for q in ["三角洲行动", "Delta Force", "DeltaForceClient"] {
            let ids = matches(q, 1);
            assert_eq!(ids.len(), 1);
            assert_eq!(all[ids[0]].title, "三角洲行动");
        }
        assert_eq!(matches("鸣潮", 1), matches("Wuthering Waves", 1));
        assert_eq!(matches("cs2", 1).len(), 2);
        assert!(matches("三角洲", 4).is_empty());
        for category in 0..=4 {
            for q in ["", "a", "2", "人声"] {
                let rows = matches(q, category);
                assert!(
                    rows.windows(2)
                        .all(|p| crate::settings::sort_key(all[p[0]].title)
                            <= crate::settings::sort_key(all[p[1]].title))
                );
            }
        }
        assert!(crate::settings::sort_key("2") < crate::settings::sort_key("10"));
        assert!(crate::settings::sort_key("暗黑") < crate::settings::sort_key("战地"));
        assert_eq!(encoded("#a [Mic].json"), "%23a%20%5BMic%5D.json");
    }
    #[test]
    #[ignore = "full external Sonar catalogue checkout"]
    fn external_sonar_files() {
        let d = PathBuf::from(std::env::var_os("FLOW_GG_SAMPLES").unwrap());
        let mut kinds = std::collections::HashSet::new();
        let mut count = 0;
        for e in entries() {
            let path = d.join(e.file);
            let (preset, sonar, _) = EqFile::read_for_channel(&path, true)
                .unwrap_or_else(|err| panic!("{} {err:#}", e.file));
            assert!(sonar && preset.auto_gain);
            assert_eq!(preset.bands.len(), 10);
            for b in &preset.bands {
                kinds.insert(format!("{:?}", b.kind));
            }
            count += 1;
        }
        assert_eq!(kinds.len(), 6);
        println!(
            "Validated {count} external Sonar files across {} filter types",
            kinds.len()
        );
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
        let entry = entries().iter().find(|e| e.title == "三角洲行动").unwrap();
        let (downloaded, origin) = fetch_entry(entry, Some(&dir)).unwrap();
        assert_eq!(origin, "已缓存");
        let (again, origin) = fetch_entry(entry, Some(&dir)).unwrap();
        assert_eq!(origin, "本地缓存");
        assert_eq!(downloaded, again);
        println!(
            "Library fetched {} and reloaded identical cached EQ",
            entry.title
        );
        let _ = std::fs::remove_file(dir.join("eq-library.json"));
        let _ = std::fs::remove_dir(dir);
    }
}
