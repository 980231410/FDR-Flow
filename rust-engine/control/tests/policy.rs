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
    stale_helper: bool,
    exited: bool,
    fail_write: Option<usize>,
    ignore: bool,
    alive: bool,
    closed: usize,
    closed_before: Vec<String>,
    deleted: bool,
    original: Option<String>,
    offline: bool,
}
impl Playback for Fake {
    fn owner_exited(&self, _: &Client) -> bool {
        self.exited
    }
    fn read(&mut self, c: &Client, role: usize) -> Result<String> {
        self.reads.push(c.pid);
        if self.fail_read {
            return Err(RouteError(0x80070005).into());
        }
        if c.pid == 10 || (c.pid == 70 && self.stale_helper) {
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
    fn endpoint_removed(&self, id: &str) -> bool {
        self.deleted && id.ends_with(".{removed}")
    }
    fn restore_closed(&mut self, c: &Change) -> Result<()> {
        self.closed_before.push(c.before.clone());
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

fn playback_fixture() -> (Catalog, Profile, Vec<Device>, Vec<PortStatus>, Session) {
    let catalog =
        Catalog::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/audio/Catalog"))
            .unwrap();
    let mut profile = Profile::default();
    Arc::make_mut(&mut profile.rule_edits).insert("douyin.exe".into(), "media".into());
    let devices = vec![
        Device {
            id: "port".into(),
            name: "Media".into(),
            r#virtual: true,
            ..Default::default()
        },
        Device {
            id: "physical".into(),
            name: "Headset".into(),
            default: true,
            ..Default::default()
        },
    ];
    let ports = vec![PortStatus {
        key: "speaker:media".into(),
        id: "port".into(),
        enabled: true,
        ..Default::default()
    }];
    let app = Session {
        device: "physical".into(),
        audible: true,
        ..ids()[1].session(String::new())
    };
    (catalog, profile, devices, ports, app)
}

#[test]
fn startup_rebinds_are_bounded_even_when_both_preferences_already_match() {
    let dir = Temp::new();
    let mut p = dir.policy();
    let (c, s, dev, ports, mut app) = playback_fixture();
    let want = [endpoint_id("port"), endpoint_id("port")];
    p.backend.prefs = want.clone();
    let step = |p: &mut Policy<Fake>, app: &Session, t| {
        p.reconcile(&c, &s, &dev, &ports, std::slice::from_ref(app), t)
            .unwrap()
    };
    for t in [0, 400, 799] {
        assert!(step(&mut p, &app, t).is_empty());
    }
    assert!(p.backend.writes.is_empty());
    for t in [800, 820, 959] {
        assert!(step(&mut p, &app, t).is_empty());
    }
    assert_eq!(p.next_rebind(900), Some(960));
    assert_eq!(
        p.backend.prefs,
        [endpoint_id("physical"), endpoint_id("physical")]
    );
    assert!(step(&mut p, &app, 960).is_empty());
    assert_eq!(p.backend.prefs, want);
    for t in (1360..=2960).step_by(400) {
        assert!(step(&mut p, &app, t).is_empty());
    }
    // Second pass holds longer for a slow message loop, then stops.
    assert_eq!(p.next_rebind(2960), Some(3040));
    for t in (3040..=5040).step_by(400) {
        assert!(step(&mut p, &app, t).is_empty());
    }
    assert_eq!(step(&mut p, &app, 5440).len(), 1);
    assert_eq!(p.actual[&app.key()], "unassigned");
    assert!(p.mismatches.contains(&app.key()));
    // A client explicitly locking the wrong device must not be bounced in a loop.
    for t in (5840..=11000).step_by(400) {
        assert_eq!(step(&mut p, &app, t).len(), 1);
    }
    assert_eq!(p.backend.writes.len(), 8);
    app.device = "port".into();
    assert!(step(&mut p, &app, 11010).is_empty());
    assert!(p.mismatches.is_empty());
    p.switch(&ids(), None, 11020).unwrap();
    assert_eq!(p.backend.prefs, want);
    assert!(!p.pending());
}

#[test]
fn rebind_preserves_original_roles_across_shutdown_and_external_changes() {
    let (c, s, dev, ports, app) = playback_fixture();
    for state in ["exit", "manual", "normal", "crash"] {
        let dir = Temp::new();
        let mut p = dir.policy();
        p.backend.alive = true;
        p.backend.prefs = ["left".into(), "right".into()];
        let step = |p: &mut Policy<Fake>, t| {
            p.reconcile(&c, &s, &dev, &ports, std::slice::from_ref(&app), t)
                .unwrap()
        };
        for t in [0, 400, 800] {
            assert!(step(&mut p, t).is_empty());
        }
        assert_eq!(p.backend.prefs[0], endpoint_id("physical"));
        if state == "crash" {
            let mut restarted = dir.policy();
            restarted.backend.alive = true;
            restarted.backend.prefs = p.backend.prefs.clone();
            p = restarted;
        } else if state == "manual" {
            p.backend.prefs[1] = "manual".into();
            assert!(step(&mut p, 1000).is_empty());
        } else if state == "normal" {
            assert!(step(&mut p, 1000).is_empty());
            assert_eq!(p.backend.prefs[0], endpoint_id("port"));
        }
        assert!(p.restore(1100).unwrap().is_empty());
        assert_eq!(p.backend.prefs[0], "left");
        assert_eq!(
            p.backend.prefs[1],
            if state == "manual" { "manual" } else { "right" }
        );
        assert!(!p.pending());
    }
}

#[test]
fn monitor_silence_target_signal_or_manual_output_never_trigger_rebind() {
    for case in [
        "monitor",
        "silent",
        "matched",
        "external",
        "offline",
        "intermittent",
    ] {
        let dir = Temp::new();
        let mut p = dir.policy();
        let (c, mut s, dev, ports, mut app) = playback_fixture();
        if case == "monitor" {
            app.name = "obs64.exe".into();
            app.path = Some(r"C:\test\obs64.exe".into());
            Arc::make_mut(&mut s.rule_edits).insert(app.name.clone(), "media".into());
            assert!(c.monitor(&app.name));
        }
        app.audible = case != "silent";
        p.backend.offline = case == "offline";
        let mut streams = vec![app.clone()];
        if case == "matched" {
            streams.push(Session {
                device: "port".into(),
                pid: 25,
                ..app.clone()
            });
        }
        for t in (0..=4800).step_by(400) {
            if case == "external" && t == 400 {
                p.backend.prefs[0] = "manual".into();
            }
            if case == "intermittent" {
                streams[0].audible = t % 800 == 0;
            }
            p.reconcile(&c, &s, &dev, &ports, &streams, t).unwrap();
        }
        assert_eq!(p.backend.writes.len(), 2, "{case}");
        if case == "external" {
            assert_eq!(p.backend.prefs[0], "manual");
        }
    }
}

#[test]
fn restore_falls_back_only_when_an_old_render_endpoint_was_deleted() {
    let old = endpoint_id("{0.0.0.00000000}.{removed}");
    let offline = endpoint_id("{0.0.0.00000000}.{unplugged}");
    for closed in [false, true] {
        let dir = Temp::new();
        let mut p = dir.policy();
        p.backend.prefs = [old.clone(), offline.clone()];
        p.backend.original = Some(old.clone());
        p.backend.alive = !closed;
        p.switch(&ids(), Some("{0.0.0.00000000}.{media}"), 1)
            .unwrap();
        p.backend.offline = true;
        p.backend.deleted = true;
        assert!(p.restore(2).unwrap().is_empty());
        if closed {
            assert_eq!(p.backend.closed_before[0], "");
        } else {
            assert_eq!(p.backend.prefs, ["".to_string(), offline.clone()]);
        }
    }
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

#[test]
fn weixin_moving_between_live_buses_rearms_for_next_stream_and_preserves_origin() {
    let dir = Temp::new();
    let mut p = dir.policy();
    let (c, mut s, mut dev, mut ports, mut app) = playback_fixture();
    dev.push(Device {
        id: "chat".into(),
        name: "聊天".into(),
        r#virtual: true,
        ..Default::default()
    });
    ports.push(PortStatus {
        key: "speaker:chat".into(),
        id: "chat".into(),
        enabled: true,
        ..Default::default()
    });
    app.name = "Weixin.exe".into();
    app.path = Some(r"C:\test\Weixin.exe".into());
    app.device = "port".into();
    app.stream = 1;
    Arc::make_mut(&mut s.rule_edits).insert(app.key(), "chat".into());
    p.backend.prefs = [endpoint_id("port"), endpoint_id("port")];
    let step = |p: &mut Policy<Fake>, app: &Session, t| {
        p.reconcile(&c, &s, &dev, &ports, std::slice::from_ref(app), t)
            .unwrap()
    };
    for t in [0, 400, 800] {
        assert!(step(&mut p, &app, t).is_empty());
    }
    assert_eq!(p.backend.prefs[0], endpoint_id("port"));
    assert_eq!(p.next_rebind(800), Some(960));
    step(&mut p, &app, 960);
    assert_eq!(p.backend.prefs[0], endpoint_id("chat"));
    app.device = "chat".into();
    step(&mut p, &app, 1200);
    assert!(p.events.iter().any(|e| e.contains("confirmed=")));
    app.device = "port".into();
    app.stream = 2;
    for t in [1500, 1900, 2300] {
        step(&mut p, &app, t);
    }
    assert_eq!(p.next_rebind(2300), Some(2460));
    for t in (2460..=8060).step_by(400) {
        step(&mut p, &app, t);
    }
    assert_eq!(p.actual[&app.key()], "media");
    assert!(p.mismatches.contains(&app.key()));
    app.stream = 3;
    for t in [8100, 8500, 8900] {
        step(&mut p, &app, t);
    }
    assert_eq!(p.next_rebind(8900), Some(9060));
    p.switch(
        &[Client {
            path: app.path.unwrap(),
            pid: app.pid,
            started: app.started,
            app_id: None,
        }],
        None,
        9000,
    )
    .unwrap();
    assert_eq!(p.backend.prefs, [endpoint_id("port"), endpoint_id("port")]);
    assert!(!p.pending());
}
#[test]
fn stale_virtual_to_direct_never_uses_an_unrelated_bus() {
    let dir = Temp::new();
    let mut p = dir.policy();
    let (c, mut s, dev, ports, mut app) = playback_fixture();
    app.device = "port".into();
    Arc::make_mut(&mut s.rule_edits).insert(app.key(), "smart".into());
    for t in [0, 400, 800, 960] {
        p.reconcile(&c, &s, &dev, &ports, std::slice::from_ref(&app), t)
            .unwrap();
    }
    assert_eq!(p.backend.writes.len(), 6);
    assert_eq!(p.backend.prefs[1], endpoint_id("physical"));
    assert!(p
        .backend
        .writes
        .iter()
        .all(|w| w.2 == endpoint_id("physical") || w.2 == endpoint_id("port")));
}

#[test]
fn stale_background_helper_is_quiet_until_audible_and_preserves_restore() {
    let dir = Temp::new();
    let (cat, mut profile, devices, ports, mut app) = playback_fixture();
    app.name = "steamwebhelper.exe".into();
    app.path = Some(r"C:\Steam\steamwebhelper.exe".into());
    Arc::make_mut(&mut profile.rule_edits).insert(app.key(), "media".into());
    let player = Client {
        pid: 20,
        started: app.started,
        path: app.path.clone().unwrap(),
        app_id: None,
    };
    let mut old = dir.policy();
    old.backend.prefs = ["first".into(), "second".into()];
    old.switch(std::slice::from_ref(&player), Some("old-game"), 0)
        .unwrap();
    let before = fs::read(dir.path()).unwrap();
    let mut p = dir.policy();
    p.backend.prefs = old.backend.prefs;
    p.backend.alive = true;
    p.backend.stale_helper = true;
    assert!(p
        .reconcile(&cat, &profile, &devices, &ports, &[], 1)
        .unwrap()
        .is_empty());
    assert_eq!(p.events.len(), 1);
    assert!(p.events[0].contains("0x80070057"));
    for t in [400, 800, 3000, 12000] {
        assert!(p
            .reconcile(&cat, &profile, &devices, &ports, &[], t)
            .unwrap()
            .is_empty());
        assert!(p.events.is_empty());
    }
    assert_eq!(p.backend.reads, vec![70]);
    assert_eq!(fs::read(dir.path()).unwrap(), before);
    assert!(p.pending());
    assert!(p
        .reconcile(&cat, &profile, &devices, &ports, &[app], 12001)
        .unwrap()
        .is_empty());
    assert_eq!(p.backend.prefs, [endpoint_id("port"), endpoint_id("port")]);
    p.switch(&[player], None, 12002).unwrap();
    assert_eq!(p.backend.prefs, ["first", "second"]);
}
#[test]
fn silent_session_does_not_mask_audible_route_failure_or_corrupt_store() {
    let dir = Temp::new();
    let (cat, profile, devices, ports, mut app) = playback_fixture();
    let mut p = dir.policy();
    app.pid = 10;
    app.audible = false;
    let step = |p: &mut Policy<Fake>, a: &Session, t| {
        p.reconcile(&cat, &profile, &devices, &ports, std::slice::from_ref(a), t)
            .unwrap()
    };
    assert!(step(&mut p, &app, 0).is_empty());
    assert!(p.mismatches.is_empty());
    assert!(step(&mut p, &app, 30001).is_empty());
    assert_eq!(p.backend.reads.len(), 2);
    app.audible = true;
    assert_eq!(step(&mut p, &app, 30002).len(), 1);
    assert!(p.mismatches.contains(&app.key()));
    app.pid = 20;
    assert!(step(&mut p, &app, 30003).is_empty());
    assert!(p.mismatches.is_empty());
    fs::write(dir.path(), b"broken").unwrap();
    assert!(dir
        .policy()
        .reconcile(&cat, &profile, &devices, &ports, &[], 0)
        .is_err());
}

#[test]
fn managed_hidden_policy_read_does_not_block_real_stream_repair() {
    let dir = Temp::new();
    let mut p = dir.policy();
    let (cat, profile, dev, mut ports, app) = playback_fixture();
    ports[0].key = "input:managed".into();
    let step = |p: &mut Policy<Fake>, t: u64| {
        p.reconcile(&cat, &profile, &dev, &ports, std::slice::from_ref(&app), t)
            .unwrap()
    };
    step(&mut p, 0);
    let want = endpoint_id("port");
    assert_eq!(p.backend.prefs, [want.clone(), want.clone()]);
    // The live getter hides a disabled/not-yet-visible endpoint. The saved
    // preference still contains the exact pair written by Flow.
    p.backend.original = Some(want.clone());
    p.backend.prefs = [String::new(), String::new()];
    step(&mut p, 400);
    assert!(
        p.pending(),
        "lost the original output journal on a transient read"
    );
    step(&mut p, 800);
    assert_eq!(p.next_rebind(800), Some(960));
    step(&mut p, 960);
    assert_eq!(p.backend.prefs, [want.clone(), want]);
    p.switch(&ids(), None, 1100).unwrap();
    assert_eq!(p.backend.prefs, ["", ""]);
}

#[test]
fn managed_explicit_return_to_target_rearms_repair_after_manual_override() {
    let dir = Temp::new();
    let mut p = dir.policy();
    let (cat, profile, dev, mut ports, app) = playback_fixture();
    ports[0].key = "input:managed".into();
    let step = |p: &mut Policy<Fake>, t: u64| {
        p.reconcile(&cat, &profile, &dev, &ports, std::slice::from_ref(&app), t)
            .unwrap()
    };
    step(&mut p, 0);
    let manual = endpoint_id("physical");
    p.backend.prefs = [manual.clone(), manual.clone()];
    for t in [400, 800, 1200] {
        step(&mut p, t);
    }
    assert_eq!(
        p.backend.writes.len(),
        2,
        "do not fight a live manual override"
    );
    let want = endpoint_id("port");
    p.backend.prefs = [want.clone(), want.clone()];
    step(&mut p, 1600);
    step(&mut p, 2000);
    step(&mut p, 2400);
    assert!(
        p.backend.writes.len() > 2,
        "manual override stayed latched after user returned to Flow"
    );
    step(&mut p, 2800);
    assert_eq!(p.backend.prefs, [want.clone(), want]);
}

#[test]
fn managed_idle_helper_cannot_discard_verified_route() {
    let dir = Temp::new();
    let mut p = dir.policy();
    let (cat, profile, dev, mut ports, app) = playback_fixture();
    ports[0].key = "input:managed".into();
    p.reconcile(&cat, &profile, &dev, &ports, &[app.clone()], 0)
        .unwrap();
    let count = p.backend.reads.len();
    let idle = Session {
        pid: 25,
        started: 99,
        device: String::new(),
        audible: false,
        ..app.clone()
    };
    p.backend.prefs = [String::new(), String::new()];
    p.reconcile(&cat, &profile, &dev, &ports, &[idle], 2500)
        .unwrap();
    assert_eq!(
        p.backend.reads.len(),
        count,
        "an idle helper was used as a playback owner"
    );
    assert!(p.pending());
}

#[test]
fn managed_new_audio_owner_after_exit_retries_and_restores_explicit_choice() {
    let dir = Temp::new();
    let mut p = dir.policy();
    let (cat, profile, dev, mut ports, mut app) = playback_fixture();
    ports[0].key = "input:managed".into();
    p.reconcile(&cat, &profile, &dev, &ports, &[app.clone()], 0)
        .unwrap();
    let manual = endpoint_id("physical");
    p.backend.prefs = [manual.clone(), manual.clone()];
    p.reconcile(&cat, &profile, &dev, &ports, &[app.clone()], 400)
        .unwrap();
    app.pid = 33;
    app.started = 88;
    p.backend.alive = true;
    p.reconcile(&cat, &profile, &dev, &ports, &[app.clone()], 800)
        .unwrap();
    assert_eq!(p.backend.prefs, [manual.clone(), manual.clone()]);
    p.backend.exited = true;
    p.reconcile(&cat, &profile, &dev, &ports, &[app], 1200)
        .unwrap();
    assert_eq!(p.backend.prefs, [endpoint_id("port"), endpoint_id("port")]);
    p.switch(&ids(), None, 1800).unwrap();
    assert_eq!(p.backend.prefs, [manual.clone(), manual]);
}

#[test]
fn managed_silent_new_audio_session_ignores_stale_idle_helper_cooldown() {
    let dir = Temp::new();
    let mut p = dir.policy();
    let (cat, profile, dev, mut ports, mut app) = playback_fixture();
    ports[0].key = "input:managed".into();
    let idle = Session {
        pid: 10,
        device: String::new(),
        audible: false,
        ..app.clone()
    };
    p.reconcile(&cat, &profile, &dev, &ports, &[idle], 0)
        .unwrap();
    assert!(p.backend.writes.is_empty());
    app.audible = false;
    app.stream = 7;
    p.reconcile(&cat, &profile, &dev, &ports, &[app], 130)
        .unwrap();
    assert_eq!(p.backend.prefs, [endpoint_id("port"), endpoint_id("port")]);
}
