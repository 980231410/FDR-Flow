//! Only names and source identifiers are bundled. All three categories fetch FAC on demand.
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
const TITLES: [&str; 4] = ["全部", "内置", "扩展", "社区"];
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
                    Some("factory") => 1,
                    Some("bonus") => 2,
                    _ => unreachable!(),
                };
                let file = cols.next().unwrap();
                let title = cols.next().unwrap();
                let subtitle = cols.next().unwrap().to_owned();
                let terms = normalize(&format!("{title} {subtitle}"));
                Entry {
                    file,
                    title,
                    subtitle,
                    category,
                    terms,
                }
            })
            .collect();
        // Filename-only index from the same pinned Resources tree as Bonus.
        // Keep exact spelling (including spaces before .fac) for URL construction.
        entries.extend(
            include_str!("../assets/eq-community.txt")
                .lines()
                .map(|file| {
                    let title = file.strip_suffix(".fac").unwrap().trim();
                    Entry {
                        file,
                        title,
                        subtitle: "FxSound 社区".into(),
                        category: 3,
                        terms: normalize(title),
                    }
                }),
        );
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
    let (repo, rev, folder) = match e.category {
        1 => ("fxsound-app", FACTORY, "Installer/Resources/Factsoft"),
        2 => ("Resources", RESOURCES, "Presets/Bonus"),
        3 => ("Resources", RESOURCES, "Presets/Community"),
        _ => anyhow::bail!("未知预设来源"),
    };
    let path = format!("{folder}/{}", encoded(e.file));
    let bytes = eq_sonar::get(
        "raw.githubusercontent.com",
        &format!("/fxsound2/{repo}/{rev}/{path}"),
    )
    .or_else(|_| {
        eq_sonar::get(
            "cdn.jsdelivr.net",
            &format!("/gh/fxsound2/{repo}@{rev}/{path}"),
        )
    })?;
    EqFile::fac_bytes(&bytes).map(|(eq, _)| eq)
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
        (cache.rev == format!("{FACTORY}:{RESOURCES}") && cache.values.len() <= entries().len())
            .then_some(cache)
    };
    load().unwrap_or_else(|| Cache {
        rev: format!("{FACTORY}:{RESOURCES}"),
        values: Default::default(),
    })
}
fn fetch_entry(e: &Entry, dir: Option<&Path>) -> Result<(EqFile, &'static str)> {
    let Some(dir) = dir else {
        return Ok((download(e)?, "在线预设"));
    };
    let path = dir.join("eq-library.json");
    let mut data = cached(&path);
    // Keep the existing official cache readable. A community preset with an
    // identical filename must never shadow a factory or bonus preset.
    let key = if e.category == 3 {
        format!("community/{}", e.file)
    } else {
        e.file.to_owned()
    };
    if let Some(eq) = data
        .values
        .get(&key)
        .filter(|eq| eq.validate().is_ok() && eq.rack.is_some() && !eq.bands.is_empty())
    {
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
                    "清晰度 {c}    环境 {a}    环绕声 {w}    动态增强 {d}    低音增强 {b}\n将应用到「{}」，并关闭智能音量。",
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
                lib.set_eq_only(fx.get_mic() || k == "link");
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
        assert_eq!(all.len(), 484);
        for e in all {
            assert!(names.insert((e.category, e.file)));
            assert!(e.file.ends_with(".fac") && !e.file.contains(['/', '\\']));
        }
        assert_eq!(matches("", 1).len(), 13);
        assert_eq!(matches("", 2).len(), 12);
        assert_eq!(matches("", 3).len(), 459);
        assert_eq!(matches("Universal FPS Competitive", 3).len(), 1);
        assert!(matches("Universal FPS Competitive", 2).is_empty());
        assert_eq!(matches("爵士", 0), matches("Jazz", 0));
        assert_eq!(matches("游戏", 1).len(), 1);
        assert!(matches("游戏", 2).is_empty());
        for category in 0..=3 {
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
    #[ignore = "full external FxSound factory, bonus and community checkouts"]
    fn every_online_index_entry_matches_a_real_fac() {
        let dir = PathBuf::from(std::env::var_os("FLOW_FX_FACTORY").unwrap());
        let bonus = PathBuf::from(std::env::var_os("FLOW_FAC_SAMPLES").unwrap()).join("Bonus");
        let community =
            PathBuf::from(std::env::var_os("FLOW_FAC_SAMPLES").unwrap()).join("Community");
        for e in entries() {
            let path = match e.category {
                1 => &dir,
                2 => &bonus,
                3 => &community,
                _ => unreachable!(),
            }
            .join(e.file);
            let (preset, sonar, name) = EqFile::read_for_channel(&path, false).unwrap();
            assert_eq!(preset.rack.unwrap().intensity, 10);
            if e.category != 3 {
                assert_eq!(name, e.subtitle);
            }
            assert!(!sonar && preset.rack.is_some());
            assert_eq!(preset.bands.len(), 10);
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
            "爵士",
            "Balanced Music Plus (Athlete Audio)",
            "Life - Broken & Bended",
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
        assert_eq!(cached(&dir.join("eq-library.json")).values.len(), 4);
        let _ = std::fs::remove_file(dir.join("eq-library.json"));
        let _ = std::fs::remove_dir(dir);
    }
}
