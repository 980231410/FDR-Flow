use flow_contracts::{Profile, Rule};
use flow_control::catalog::{key, Catalog, History, Session};
use serde_json::{json, Value};
use std::{collections::HashSet, path::Path, sync::Arc};
fn load() -> Catalog {
    Catalog::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/audio/Catalog"))
        .unwrap()
}
#[test]
fn full_rule_table_matches_ui() {
    let c = load();
    let data: Value =
        serde_json::from_slice(include_bytes!("../../../assets/classification.json")).unwrap();
    let mut total = 0;
    let mut mismatches = vec![];
    for (name, entry) in data.as_object().unwrap() {
        let cat = c.identify(name).category;
        if cat != entry[1].as_str().unwrap() {
            mismatches.push((name.clone(), cat, entry[1].clone()))
        }
        total += 1
    }
    assert!(total > 10_000);
    println!("{} entries, {:?} source keys", total, c.counts());
    assert!(
        mismatches.is_empty(),
        "{:?}",
        &mismatches[..mismatches.len().min(5)]
    );
}
#[test]
fn routes_match_reference() {
    let c = load();
    let mut s = Profile {
        rules: Arc::new(vec![
            Rule {
                pattern: "team?.exe".into(),
                target: "chat".into(),
            },
            Rule {
                pattern: "audio*.exe".into(),
                target: "media".into(),
            },
        ]),
        ..Default::default()
    };
    for (k, v) in [
        ("game.exe", "chat"),
        ("msedge.exe", "unassigned"),
        ("obs64.exe", "game"),
    ] {
        Arc::make_mut(&mut s.rule_edits).insert(k.into(), v.into());
    }
    let data: Value =
        serde_json::from_slice(include_bytes!("../../tests/fixtures/v1.1.1/route.json")).unwrap();
    for item in data.as_array().unwrap() {
        let name = item["name"].as_str().unwrap();
        assert_eq!(
            item,
            &json!({"name":name,"route":c.route(&s,name,"",None,false),"predicted":c.route(&s,name,"",None,true),"monitor":c.monitor(name)})
        );
    }
}
#[test]
fn identities_and_grace() {
    let c = load();
    let mut p = Profile::default();
    let mut h = History::default();
    let a = Session {
        name: "foo.exe".into(),
        pid: 11,
        path: Some(r"C:\A\foo.exe".to_owned()),
        ..Default::default()
    };
    let b = Session {
        pid: 12,
        path: Some(r"D:\x\foo.exe".into()),
        ..a.clone()
    };
    let edits = Arc::make_mut(&mut p.rule_edits);
    edits.insert(a.key(), "game".into());
    edits.insert("foo.exe".into(), "media".into());
    h.observe(&a, 0);
    h.observe(&a, 5);
    h.observe(&b, 100);
    let mis = HashSet::new();
    let cards = h.cards(&c, &p, 320, &mis);
    assert_eq!(cards.len(), 2);
    assert!(!cards[0].playing);
    assert_eq!(cards[0].target, "game");
    assert_eq!(cards[1].target, "media");
    assert_eq!(h.cards(&c, &p, 5005, &mis).len(), 1);
    assert!(h.cards(&c, &p, 5100, &mis).is_empty());
    assert_eq!(key("app.exe", None, Some("Vendor!ID")), "pkg:vendor!id");
    assert_eq!(key("app.exe", Some(r"C:\foo\other.exe"), None), "app.exe");
}
#[test]
fn prediction_respects_disabled_and_paths() {
    let c = load();
    let mut p = Profile::default();
    p.speaker_mut(0).enabled = false;
    assert_eq!(
        c.route(&p, "xx-Win64-Shipping.exe", "", None, false).target,
        "monitor"
    );
    assert_eq!(
        c.predict("javaw.exe", r"C:\Minecraft\javaw.exe").category,
        "game"
    );
    assert_eq!(
        c.predict("browser.exe", r"C:\Yandex\browser.exe").category,
        "browser"
    );
    assert!(c
        .predict("foo.exe", r"D:\steamapps\common\wallpaper_engine\foo.exe")
        .category
        .is_empty());
    assert_eq!(
        c.predict("foo.exe", r"D:\steamapps\common\test\foo.exe")
            .category,
        "game"
    );
}
