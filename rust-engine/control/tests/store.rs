use flow_contracts::Profile;
use flow_control::store::{suffix, Store};
use std::{
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "FDR-store-{}-{}-{}",
            ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn backup_and_bad_legacy() {
    let tmp = Temp::new();
    let mut store = Store::new(&tmp.0);
    let mut value = Profile::default();
    value.speaker_mut(0).sends.clear();
    store.save(&value).unwrap();
    value.speaker_mut(0).volume = 25;
    store.save(&value).unwrap();
    fs::write(&store.path, b"{").unwrap();
    let (a, w) = store.load(None);
    assert!(!w.is_empty());
    assert!(a.speakers[0].sends.is_empty());
    assert_eq!(a.speakers[0].volume, 100);
    store.save(&a).unwrap();
    assert_eq!(fs::read(suffix(&store.path, ".bad")).unwrap(), b"{");
    assert_eq!(store.load(None).0, a);
    assert!(suffix(&store.path, ".bak").exists());
}
#[test]
fn newer_version_never_overwritten() {
    let tmp = Temp::new();
    let mut s = Store::new(&tmp.0);
    s.save(&Profile::default()).unwrap();
    s.save(&Profile::default()).unwrap();
    fs::write(&s.path, br#"{"schema":6}"#).unwrap();
    let _ = s.load(None);
    assert!(s.blocked());
    assert!(s.save(&Profile::default()).is_err());
    assert_eq!(fs::read(s.path).unwrap(), br#"{"schema":6}"#);
}
#[test]
fn interrupted_first_save() {
    let tmp = Temp::new();
    let mut s = Store::new(&tmp.0);
    let path = suffix(&s.path, ".tmp");
    let mut value = Profile::default();
    value.speaker_mut(2).alias = "🎧 本地测试".into();
    fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
    let (v, msg) = s.load(None);
    assert_eq!(v, value);
    assert!(!msg.is_empty());
    assert!(s.path.exists());
    assert!(!path.exists());
}
#[test]
fn refuses_irrecoverable() {
    let tmp = Temp::new();
    let mut s = Store::new(&tmp.0);
    for data in ["", "{", "{}", "{\"schema\":4}", "{\"schema\":5}"] {
        fs::write(&s.path, data).unwrap();
        fs::write(suffix(&s.path, ".bak"), "{").unwrap();
        let _ = s.load(None);
        assert!(s.blocked());
        assert!(s.save(&Profile::default()).is_err());
        assert_eq!(fs::read_to_string(&s.path).unwrap(), data);
    }
}
#[cfg(windows)]
#[test]
fn locked_profile_stays_protected() {
    use std::os::windows::fs::OpenOptionsExt;
    let tmp = Temp::new();
    let mut s = Store::new(&tmp.0);
    let v = Profile::default();
    s.save(&v).unwrap();
    s.save(&v).unwrap();
    let hold = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&s.path)
        .unwrap();
    let _ = s.load(None);
    drop(hold);
    assert!(s.blocked());
    assert!(s.save(&v).is_err());
    let _ = s.load(None);
    assert!(!s.blocked());
}
#[test]
fn imports_once() {
    let tmp = Temp::new();
    let mut s = Store::new(&tmp.0);
    let legacy = tmp.0.join("old.json");
    fs::write(
        &legacy,
        include_bytes!("../../tests/fixtures/v1.1.1/v2.json"),
    )
    .unwrap();
    assert_eq!(s.load(Some(&legacy)).0.profile_revision, 17);
    fs::write(&legacy, "{}").unwrap();
    assert_eq!(s.load(Some(&legacy)).0.profile_revision, 17);
}
#[test]
fn first_v5_write_retains_pre_migration_copy() {
    let tmp = Temp::new();
    let mut store = Store::new(&tmp.0);
    let old = include_bytes!("../../tests/fixtures/v1.1.1/defaults.json");
    fs::write(&store.path, old).unwrap();
    let mut state = store.load(None).0;
    state.speaker_mut(0).bands.truncate(7);
    store.save(&state).unwrap();
    state.speaker_mut(0).bands.clear();
    store.save(&state).unwrap();
    assert_eq!(fs::read(suffix(&store.path, ".before-eq-v5")).unwrap(), old);
    assert_eq!(store.load(None).0.speakers[0].bands.len(), 0);
}
