use anyhow::Result;
use flow_contracts::{Device, PortStatus, Profile};
use flow_control::{
    catalog::{Catalog, Session},
    policy::*,
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Default)]
struct Fake {
    prefs: [String; 2],
    reads: Vec<u32>,
    writes: Vec<(u32, usize, String)>,
    fail_read: bool,
    fail_write: Option<usize>,
    ignore: bool,
    alive: bool,
    closed: usize,
    original: Option<String>,
    offline: bool,
}
impl Playback for Fake {
    fn read(&mut self, c: &Client, role: usize) -> Result<String> {
        self.reads.push(c.pid);
        if self.fail_read {
            return Err(RouteError(0x80070005).into());
        }
        if c.pid == 10 {
            return Err(RouteError(0x80070057).into());
        }
        Ok(self.prefs[role].clone())
    }
    fn write(&mut self, c: &Client, role: usize, v: &str) -> Result<()> {
        self.writes.push((c.pid, role, v.to_owned()));
        if self.fail_write == Some(role) {
            return Err(RouteError(0x80070002).into());
        }
        if !self.ignore {
            self.prefs[role] = v.into()
        }
        Ok(())
    }
    fn instances(&mut self, entry: &Change, _: bool) -> Result<Vec<Client>> {
        Ok(if self.alive {
            vec![Client {
                pid: 70,
                started: 200,
                path: entry.path.clone(),
                app_id: entry.app_id.clone(),
            }]
        } else {
            vec![]
        })
    }
    fn stored(&mut self, _: &Client, _: usize) -> Result<Option<StoredOutput>> {
        Ok(Some(StoredOutput {
            device: self.original.clone(),
            container: None,
        }))
    }
    fn restore_closed(&mut self, _: &Change) -> Result<()> {
        self.closed += 1;
        Ok(())
    }
    fn endpoint_active(&self, _: &str) -> bool {
        !self.offline
    }
}
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "FDR-policy-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn path(&self) -> PathBuf {
        self.0.join("playback-restore.json")
    }
    fn policy(&self) -> Policy<Fake> {
        Policy::new(Fake::default(), self.path())
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn ids() -> [Client; 2] {
    [10, 20].map(|pid| Client {
        pid,
        path: r"C:\test\douyin.exe".into(),
        started: 10,
        app_id: None,
    })
}
#[test]
fn reads_both_skips_invalid_helper_and_avoids_churn() {
    let dir = Temp::new();
    let mut p = dir.policy();
    let ids = ids();
    p.switch(&ids, Some("media"), 0).unwrap();
    assert_eq!(p.backend.writes.len(), 2);
    assert_eq!(&p.backend.reads[..3], &[10, 20, 20]);
    assert!(p.backend.writes.iter().all(|x| x.0 == 20));
    p.switch(&ids, Some("media"), 1).unwrap();
    assert_eq!(p.backend.writes.len(), 2);
    p.switch(&ids, None, 2).unwrap();
    assert_eq!(p.backend.prefs, ["", ""]);
    assert!(!p.pending());
}
#[test]
fn retarget_and_external_control() {
    let dir = Temp::new();
    let mut p = dir.policy();
    let ids = ids();
    p.backend.prefs = ["left".into(), "right".into()];
    for goal in [Some("game"), Some("media"), None] {
        p.switch(&ids, goal, 100).unwrap()
    }
    assert_eq!(p.backend.prefs, ["left", "right"]);
    p.switch(&ids, Some("game"), 100).unwrap();
    p.backend.prefs[0] = "manual".into();
    p.switch(&ids, Some("game"), 200).unwrap();
    p.switch(&ids, Some("game"), 2000).unwrap();
    p.switch(&ids, None, 2500).unwrap();
    assert_eq!(p.backend.prefs, ["manual", "right"]);
}
#[test]
fn compensation() {
    let dir = Temp::new();
    let mut p = dir.policy();
    let ids = ids();
    p.backend.prefs = ["left".into(), "right".into()];
    p.backend.fail_write = Some(1);
    assert!(p.switch(&ids, Some("media"), 0).is_err());
    assert_eq!(p.backend.prefs, ["left", "right"]);
    assert!(!p.pending());
    p.backend.fail_write = None;
    p.switch(&ids, Some("game"), 0).unwrap();
    p.backend.fail_write = Some(1);
    assert!(p.switch(&ids, Some("media"), 1).is_err());
    assert!(p.pending());
    assert!(p.backend.prefs.iter().all(|x| x == &endpoint_id("game")));
    p.backend.fail_write = None;
    p.switch(&ids, None, 2).unwrap();
    assert_eq!(p.backend.prefs, ["left", "right"]);
    p.backend.fail_write = Some(0);
    let before = p.backend.writes.len();
    assert!(format!("{:#}", p.switch(&ids, Some("media"), 50).unwrap_err()).contains("80070002"));
    assert_eq!(p.backend.writes.len(), before + 1);
    p.backend.fail_write = None;
    p.backend.ignore = true;
    assert!(format!("{:#}", p.switch(&ids, Some("game"), 60).unwrap_err()).contains("未确认"));
    assert!(!p.pending());
}
#[test]
fn crash_recovery_persisted_pair_and_inactive_roles() {
    let dir = Temp::new();
    let mut p = dir.policy();
    let ids = ids();
    let port = "{0.0.0.00000000}.{virtual}";
    p.switch(&ids, Some(port), 0).unwrap();
    let original = p.backend.prefs.clone();
    drop(p);
    let mut next = dir.policy();
    next.restore(5).unwrap();
    assert_eq!(next.backend.closed, 2);
    assert!(next.pending());
    next.backend.alive = true;
    next.backend.prefs = original;
    next.restore(6).unwrap();
    assert_eq!(next.backend.prefs, ["", ""]);
    assert!(!next.pending());
    assert_eq!(
        serde_json::from_slice::<Vec<Change>>(&fs::read(dir.path()).unwrap())
            .unwrap()
            .len(),
        0
    );
}
#[test]
fn cannot_mutate_with_broken_journal() {
    let d = Temp::new();
    let mut p = d.policy();
    fs::write(d.path(), b"[{").unwrap();
    assert!(p.switch(&ids(), Some("game"), 0).is_err());
    assert!(p.backend.writes.is_empty());
    assert_eq!(fs::read(d.path()).unwrap(), b"[{");
}
#[test]
fn disconnected_saved_role_survives() {
    let d = Temp::new();
    let mut p = d.policy();
    p.backend.original = Some("offline".into());
    p.switch(&ids(), Some("media"), 0).unwrap();
    p.switch(&ids(), None, 100).unwrap();
    assert_eq!(p.backend.prefs, ["offline", "offline"]);
}
#[test]
fn packaged_rollback_defers_until_device_returns() {
    let d = Temp::new();
    let mut p = d.policy();
    let mut clients = ids();
    for c in &mut clients {
        c.app_id = Some("Example!Package".to_string())
    }
    p.switch(&clients, Some("{0.0.0.00000000}.{test}"), 10)
        .unwrap();
    let original = p.backend.prefs.clone();
    p.backend.prefs = [String::new(), String::new()];
    p.backend.alive = true;
    p.backend.offline = true;
    p.restore(20).unwrap();
    assert!(p.pending() && p.recover_deferred());
    p.backend.prefs = original;
    p.backend.offline = false;
    p.restore(30).unwrap();
    assert!(!p.pending());
}
#[test]
fn preference_ack_is_not_audio_confirmation() {
    let dir = Temp::new();
    let mut p = dir.policy();
    let c =
        Catalog::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/audio/Catalog"))
            .unwrap();
    let mut s = Profile::default();
    Arc::make_mut(&mut s.rule_edits).insert("douyin.exe".into(), "media".into());
    let d = Device {
        id: "port".into(),
        name: "Media".into(),
        r#virtual: true,
        ..Default::default()
    };
    let ports = [PortStatus {
        key: "speaker:media".into(),
        id: "port".into(),
        enabled: true,
        ..Default::default()
    }];
    let mut apps = [
        Session {
            device: "physical".into(),
            ..ids()[0].session(String::new())
        },
        Session {
            device: "physical".into(),
            audible: true,
            ..ids()[1].session(String::new())
        },
    ];
    let reconcile = |policy: &mut Policy<Fake>, apps: &[Session], t, ports: &[PortStatus]| {
        policy
            .reconcile(&c, &s, std::slice::from_ref(&d), ports, apps, t)
            .unwrap()
    };
    p.backend.fail_read = true;
    assert_eq!(reconcile(&mut p, &apps, 0, &ports).len(), 1);
    assert_eq!(p.backend.reads, vec![20]);
    assert!(p.backend.writes.is_empty());
    p.backend.fail_read = false;
    for n in 1..=6 {
        assert!(reconcile(&mut p, &apps, n * 400, &ports).is_empty());
    }
    assert_eq!(p.backend.writes.len(), 2);
    assert_eq!(reconcile(&mut p, &apps, 2800, &ports).len(), 1);
    apps[1].device = "port".into();
    assert!(reconcile(&mut p, &apps, 3200, &ports).is_empty());
    assert!(p.mismatches.is_empty());
    assert_eq!(p.backend.writes.len(), 2);
    reconcile(&mut p, &apps, 3300, &[]);
    assert_eq!(p.backend.prefs, ["", ""]);
    assert!(!p.pending());
}
