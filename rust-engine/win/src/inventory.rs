//! Background inventory, coalesced by the desktop owner. Never execute a discovered file.
use crate::{
    audio::owned,
    process,
    registry::{Key, CURRENT, MACHINE},
    text, wide,
};
use flow_control::catalog::{basename, key, AppInfo, Catalog};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    ptr::null_mut,
};
use windows::{
    core::{Interface, GUID},
    Win32::{Foundation::PROPERTYKEY, System::Com::*, UI::Shell::*},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM},
    System::Environment::ExpandEnvironmentStringsW,
    UI::WindowsAndMessaging::{
        EnumWindows, GetWindow, GetWindowThreadProcessId, IsWindowVisible, GW_OWNER,
    },
};
const TARGET: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xb9b4b3fc_2b51_4a42_b5d8_324146afcf25),
    pid: 2,
};
pub fn entry(catalog: &Catalog, path: &str) -> AppInfo {
    catalog.entry(path, process::product(path).as_deref(), None)
}
fn expand(input: &str) -> String {
    if !input.contains('%') {
        return input.to_owned();
    }
    let s = wide(input);
    unsafe {
        let n = ExpandEnvironmentStringsW(s.as_ptr(), null_mut(), 0);
        if n == 0 || n > 32768 {
            return String::new();
        }
        let mut out = vec![0; n as usize];
        let end = ExpandEnvironmentStringsW(s.as_ptr(), out.as_mut_ptr(), n);
        if end == 0 || end > n {
            String::new()
        } else {
            text(&out)
        }
    }
}
struct List<'a> {
    catalog: &'a Catalog,
    items: HashMap<String, AppInfo>,
}
impl List<'_> {
    fn add(&mut self, path: &str, title: Option<&str>, app_id: Option<&str>) {
        let path = expand(path);
        let path = path.trim().trim_matches('"');
        let exe = basename(path).to_lowercase();
        if !exe.ends_with(".exe")
            || exe.starts_with("unins")
            || matches!(
                &*exe,
                "fd mixer.exe"
                    | "fdr flow.exe"
                    | "flowui.exe"
                    | "fddevicehost.exe"
                    | "setup.exe"
                    | "update.exe"
                    | "msiexec.exe"
                    | "explorer.exe"
                    | "cmd.exe"
            )
        {
            return;
        }
        if !Path::new(path).is_absolute()
            || self.items.contains_key(&key(&exe, Some(path), app_id))
            || !Path::new(path).is_file()
        {
            return;
        }
        let name = title.map(str::to_owned).or_else(|| process::product(path));
        let app = self.catalog.entry(path, name.as_deref(), app_id);
        self.items.insert(app.name.clone(), app);
    }
    fn registry(&mut self) {
        for root in [CURRENT, MACHINE] {
            for prefix in [r"Software\", r"Software\WOW6432Node\"] {
                for name in ["App Paths", "Uninstall"] {
                    let Ok(Some(parent)) = Key::open(
                        root,
                        &format!(r"{prefix}Microsoft\Windows\CurrentVersion\{name}"),
                        false,
                    ) else {
                        continue;
                    };
                    for label in parent.names().unwrap_or_default() {
                        let Ok(Some(sub)) = parent.child(&label, false) else {
                            continue;
                        };
                        if name == "App Paths" {
                            if let Ok(Some(path)) = sub.string("") {
                                self.add(&path, None, None)
                            }
                        } else if let Ok(Some(icon)) = sub.string("DisplayIcon") {
                            let path = icon
                                .rsplit_once(',')
                                .filter(|(_, num)| num.trim().parse::<i32>().is_ok())
                                .map(|(p, _)| p)
                                .unwrap_or(&icon);
                            self.add(
                                path,
                                sub.string("DisplayName").ok().flatten().as_deref(),
                                None,
                            )
                        }
                    }
                }
            }
        }
    }
    fn windows(&mut self) {
        unsafe extern "system" fn collect(h: HWND, l: LPARAM) -> i32 {
            if IsWindowVisible(h) != 0 && GetWindow(h, GW_OWNER).is_null() {
                let mut pid = 0;
                GetWindowThreadProcessId(h, &mut pid);
                (*(l as *mut HashSet<u32>)).insert(pid);
            }
            1
        }
        let mut owners = HashSet::new();
        unsafe {
            EnumWindows(Some(collect), (&mut owners as *mut HashSet<u32>) as _);
        }
        for pid in owners {
            if let Ok(p) = process::Process::open(pid) {
                if let Ok(path) = p.path() {
                    self.add(&path, None, p.app_id().as_deref())
                }
            }
        }
    }
    fn shell(&mut self) -> windows::core::Result<()> {
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                unsafe { CoUninitialize() }
            }
        }
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let _scope = Apartment;
            let folder: IShellItem =
                SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
            let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
            let root=Key::open(CURRENT,r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages",false).ok().flatten();
            let folders = root
                .as_ref()
                .and_then(|k| k.names().ok())
                .unwrap_or_default();
            let mut manifests = HashMap::<String, HashMap<String, String>>::new();
            loop {
                let mut row = [None];
                let mut n = 0;
                items.Next(&mut row, Some(&mut n))?;
                let Some(item) = row[0].take() else { break };
                if n == 0 {
                    break;
                }
                let name = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok().map(owned);
                let Ok(identity) = item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING).map(owned)
                else {
                    continue;
                };
                self.add(&identity, name.as_deref(), None);
                if let Ok(path) = item
                    .cast::<IShellItem2>()
                    .and_then(|s| s.GetString(&TARGET))
                    .map(owned)
                {
                    self.add(&path, name.as_deref(), None)
                }
                let Some((family, app)) = identity.split_once('!') else {
                    continue;
                };
                let Some((package, publisher)) = family.rsplit_once('_') else {
                    continue;
                };
                let Some(root) = &root else { continue };
                let paths = manifests.entry(family.into()).or_insert_with(|| {
                    let mut result = HashMap::new();
                    for f in folders.iter().filter(|s| {
                        s.starts_with(&format!("{package}_"))
                            && s.ends_with(&format!("_{publisher}"))
                    }) {
                        let Ok(Some(k)) = root.child(f, false) else {
                            continue;
                        };
                        let Ok(Some(dir)) = k.string("PackageRootFolder") else {
                            continue;
                        };
                        let file = Path::new(&dir).join("AppxManifest.xml");
                        let Ok(xml) = std::fs::read_to_string(file) else {
                            continue;
                        };
                        let Ok(doc) = roxmltree::Document::parse(&xml) else {
                            continue;
                        };
                        for node in doc
                            .descendants()
                            .filter(|x| x.is_element() && x.tag_name().name() == "Application")
                        {
                            if let (Some(key), Some(exe)) =
                                (node.attribute("Id"), node.attribute("Executable"))
                            {
                                let path = Path::new(&dir).join(exe);
                                if path.is_file() {
                                    result.insert(key.into(), path.to_string_lossy().into_owned());
                                }
                            }
                        }
                    }
                    result
                });
                if let Some(exe) = paths.get(app) {
                    self.add(exe, name.as_deref(), Some(&identity))
                }
            }
        }
        Ok(())
    }
}
pub fn scan(catalog: &Catalog) -> Vec<AppInfo> {
    let mut list = List {
        catalog,
        items: HashMap::new(),
    };
    let _ = list.shell();
    list.registry();
    list.windows();
    let mut out: Vec<_> = list.items.into_values().collect();
    out.sort_by_cached_key(|a| (a.label.to_lowercase(), a.name.clone()));
    out
}
