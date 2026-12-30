use flow_contracts::*;
use serde_json::json;
use std::sync::Arc;
macro_rules! fixture {
    ($file:literal) => {
        include_bytes!(concat!("../../tests/fixtures/v1.1.1/", $file, ".json"))
    };
}
#[test]
fn compare_defaults_and_preparation() {
    assert_eq!(
        Profile::read(fixture!("defaults")).unwrap(),
        Profile::default()
    );
    assert_eq!(
        Profile::read(fixture!("prepare")).unwrap(),
        Profile::setup()
    );
    let s = Profile::default();
    assert_eq!(s.device_layout().iter().filter(|d| d.enabled).count(), 7);
    assert_eq!(s.speakers[6].strength, 75);
    assert_eq!(s.speakers[6].threshold, -36);
    assert_eq!(s.buffers.playback_mode(), -5);
    assert_eq!(s.buffers.monitor_mode(), -20);
    assert_eq!(s.buffers.input_mode(), -10);
    assert_eq!(s.schema, SCHEMA);
    assert!(!Profile::setup().device_layout().iter().any(|d| d.enabled));
}
#[test]
fn playback_levels_migrate_persist_and_reject_invalid_edits() {
    let s = Profile::read(fixture!("defaults")).unwrap();
    for row in &s.speakers {
        assert!(!row.smart_volume && row.rack == Rack::default());
        assert_eq!(row.smart_strength, 50);
    }
    let changed = s
        .patched(&json!([
            ["game","","rack",{"intensity":6,"amounts":[0,0,0,64,0],"enabled":[false,false,false,true,false]}],
            ["media", "", "smartVolume", true],
            ["media", "", "smartStrength", 71]
        ]))
        .unwrap();
    assert_eq!(
        Profile::read(&serde_json::to_vec(&changed).unwrap()).unwrap(),
        changed
    );
    assert!(changed.speakers[0].rack.effective()[3] == 64 && !changed.speakers[0].smart_volume);
    assert!(changed.speakers[2].smart_volume && changed.speakers[2].rack == Rack::default());
    assert_eq!(changed.speakers[0].volume, s.speakers[0].volume);
    let rack = changed.speakers[0].rack;
    let edited = s
        .patched(&json!([
            ["mic1", "", "rack", rack],
            ["mic2", "", "smartStrength", 42],
            ["mic2", "", "smartVolume", true],
            ["game", "", "ai", true],
            ["game", "", "denoiseMode", "quality"],
            ["game", "", "gate", true]
        ]))
        .unwrap();
    assert_eq!(edited.speakers[6].rack, rack);
    assert_eq!(edited.speakers[7].smart_strength, 42);
    assert!(edited.speakers[7].smart_volume && edited.speakers[0].ai && edited.speakers[0].gate);
    assert_eq!(edited.speakers[0].denoise_mode, "quality");
    assert_eq!(
        Profile::read(&serde_json::to_vec(&edited).unwrap()).unwrap(),
        edited
    );
    for (id, key, val) in [
        ("game", "echo", json!(true)),
        ("media", "echoDevice", json!("usb")),
        ("game", "rack", json!({"intensity":0})),
        ("media", "smartStrength", json!(-1)),
    ] {
        assert!(s.patched(&json!([[id, "", key, val]])).is_err());
    }
}
#[test]
fn migrate_and_edit_against_managed_reference() {
    let s = Profile::read(fixture!("v2")).unwrap();
    assert_eq!(s, Profile::read(fixture!("migrated")).unwrap());
    assert_eq!(s.speakers[6].denoise_mode, "quality");
    assert!(!s.speakers[7].echo);
    assert_eq!(s.speakers[0].stars.len(), FAVORITES);
    assert!(s.speakers[0].endpoint.is_empty());
    let s2 = s
        .patched(&serde_json::from_slice(fixture!("edits")).unwrap())
        .unwrap();
    assert_eq!(s2, Profile::read(fixture!("patched")).unwrap());
    assert!(Arc::ptr_eq(&s.speakers[5], &s2.speakers[5]));
    assert!(Arc::ptr_eq(&s.assigned_at, &s2.assigned_at));
    assert_eq!(s.speakers[0].volume, 100);
    let x = serde_json::to_vec(&s2).unwrap();
    assert_eq!(Profile::read(&x).unwrap(), s2);
}
#[test]
fn disconnected_sends_and_presets_survive() {
    let mut s = Profile::default();
    s.speaker_mut(0).sends.clear();
    s.speaker_mut(3).stars[7] = Some(Arc::new(Preset {
        rack: None,
        eq_on: None,
        name: "尝试 #8".into(),
        bands: flat(),
        auto_gain: false,
    }));
    let bytes = serde_json::to_vec(&s).unwrap();
    assert_eq!(s, Profile::read(&bytes).unwrap());
    for input in [
        "",
        "null",
        "{}",
        "{\"schema\":4}",
        "{\"schema\":6}",
        "{\"speakers\":[]}",
    ] {
        assert!(Profile::read(input.as_bytes()).is_err())
    }
    let mut v = serde_json::to_value(s).unwrap();
    v["speakers"][1]["stars"] = json!([null]);
    assert!(Profile::from_json(v.clone(), true).is_err());
}
#[test]
fn edits_are_atomic_and_bound_checked() {
    let s = Profile::default();
    for e in [
        json!([]),
        json!([["game", "", "volume", 0], ["mic1", "", "band", [10, {}]]]),
        json!([["game", "", "echo", true]]),
        json!([["game", "stream", "right", 11]]),
        json!([["game", "", "threshold", -9]]),
        json!([["game", "", "volume", 1.5]]),
        json!([["game", "", "volume", false]]),
    ] {
        assert!(s.patched(&e).is_err());
        assert_eq!(s, Profile::default())
    }
}
#[test]
fn device_names_and_script_switch() {
    let mut s = Profile::default();
    assert!(s.toggle("speaker", "mic1", true).is_err());
    s.speaker_mut(6).device = "abc".into();
    s.speaker_mut(6).device_name = "Headset".into();
    s.toggle("speaker", "mic1", true).unwrap();
    assert_eq!(s.device_layout()[6].name, "Mic1");
    s.speaker_mut(6).alias = "话筒".into();
    assert_eq!(s.device_layout()[6].name, "话筒");
    assert_eq!(&s.device_layout()[8].key, "mix:personal");
    s.toggle("mix", "PERSONAL", false).unwrap();
    assert_eq!(s.listen, "stream");
    assert!(s.toggle("mix", "x", false).is_err());
}
#[test]
fn host_and_ui_casing_are_distinct() {
    let layout = Profile::default().device_layout();
    let c = Command {
        action: "open",
        layout: Some(&layout),
        ..Default::default()
    };
    let v = serde_json::to_value(c).unwrap();
    assert_eq!(v["Layout"][0]["Key"], "speaker:game");
    let port =
        serde_json::from_value::<PortStatus>(json!({"Name":"Game","Id":"fake","Retryable":true}))
            .unwrap();
    assert_eq!(serde_json::to_value(port).unwrap()["retryable"], true);
    let d: Device = serde_json::from_value(
        json!({"name":"","id":"","input":false,"virtual":true,"default":false}),
    )
    .unwrap();
    assert!(!d.output());
}
#[test]
fn arbitrary_counts_crossed_nodes_and_favorites_round_trip() {
    for n in 0..=31 {
        let mut s = Profile::default();
        let b = Band {
            freq: 1320.125,
            gain: 1.875,
            q: 0.987,
            enabled: false,
            kind: Kind::HighShelf,
        };
        let mut v = vec![b; n];
        if n > 2 {
            v[1].freq = 501.7;
            v[2].kind = Kind::Notch;
        }
        s = s
            .patched(&json!([
                ["media", "", "eqLayout", 15],
                ["media", "", "bands", v],
                ["media", "", "autoGain", true]
            ]))
            .unwrap();
        s.speaker_mut(2).stars[3] = Some(Arc::new(Preset {
            rack: None,
            eq_on: None,
            name: "sample".into(),
            bands: v.clone(),
            auto_gain: true,
        }));
        let x = Profile::read(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!(x.speakers[2].bands, v);
        assert!(x.speakers[2].auto_gain);
        assert_eq!(x.speakers[2].eq_layout, 15);
        assert_eq!(x.speakers[0].eq_layout, 10);
        assert_eq!(x, s);
    }
    let mut legacy = serde_json::to_value(Profile::default()).unwrap();
    legacy["speakers"][0]
        .as_object_mut()
        .unwrap()
        .remove("eqLayout");
    legacy["speakers"][0]["bands"] = json!(vec![flat()[0]; 20]);
    assert_eq!(
        Profile::read(&serde_json::to_vec(&legacy).unwrap())
            .unwrap()
            .speakers[0]
            .eq_layout,
        20
    );
    assert!(Profile::default()
        .patched(&json!([["game", "", "eqLayout", 12]]))
        .is_err());
    let invalid = vec![flat()[0]; MAX_BANDS + 1];
    assert!(Profile::default()
        .patched(&json!([["game", "", "bands", invalid]]))
        .is_err());
}

#[test]
fn microphone_keys_migrate_without_changing_the_device_or_custom_name() {
    for legacy in [["mic1", "mic2"], ["麦克风1", "麦克风 2"], ["Mic1", "Mic2"]] {
        let mut value = serde_json::to_value(Profile::default()).unwrap();
        for (i, id) in legacy.into_iter().enumerate() {
            let row = &mut value["speakers"][6 + i];
            row["id"] = json!(id);
            row["device"] = json!(format!("usb-{i}"));
            row["deviceName"] = json!("USB Microphone");
        }
        value["speakers"][7]["alias"] = json!("桌面麦");
        let p = Profile::from_json(value, true).unwrap();
        assert_eq!(p.speakers[6].id, "Mic1");
        assert_eq!(p.speakers[7].id, "Mic2");
        assert_eq!(p.device_layout()[6].name, "Mic1");
        assert_eq!(p.device_layout()[7].name, "桌面麦");
        assert_eq!(p.speakers[6].device, "usb-0");
        assert_eq!(p.device_layout()[7].key, "speaker:Mic2");
        assert!(p.patched(&json!([["mic1", "", "volume", 51]])).is_ok());
    }
}

#[test]
fn global_hotkey_is_opt_in_and_survives_restarts() {
    use flow_contracts::shortcut::Hotkey;
    let mut p = Profile::read(fixture!("defaults")).unwrap();
    assert_eq!(p.compact_hotkey, None);
    assert_eq!(Profile::default().compact_hotkey, None);
    p.compact_hotkey = Some(Hotkey {
        modifiers: 6,
        key: b'J' as u32,
    });
    let bytes = serde_json::to_vec(&p).unwrap();
    assert_eq!(
        Profile::read(&bytes).unwrap().compact_hotkey,
        p.compact_hotkey
    );
    p.compact_hotkey = None;
    assert_eq!(
        Profile::read(&serde_json::to_vec(&p).unwrap())
            .unwrap()
            .compact_hotkey,
        None
    );
}

#[test]
fn windows_display_name_preserves_every_explicit_alias() {
    let mut p = Profile::default();
    assert_eq!(p.device_layout()[6].name, "Mic1");
    assert_eq!(p.device_layout()[7].name, "Mic2");
    for name in ["麦克风", "麦克风1", "麦克风 1", "麦克风2", "麦克风 2", "Mic", "会议麦克风"] {
        p.speaker_mut(6).alias = name.into();
        p.speaker_mut(7).alias = name.into();
        p.mixes[1].alias = name.into();
        let d = p.device_layout();
        for i in [6,7,9] { assert_eq!(d[i].name,name); }
        assert_eq!(d[6].key, "speaker:Mic1");
        assert_eq!(d[7].key, "speaker:Mic2");
        assert_eq!(d[9].key, "mix:stream");
    }
}
