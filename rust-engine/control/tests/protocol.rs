use flow_contracts::Profile;
use flow_control::session::{preview_messages, Action, Coordinator};
use serde_json::json;
fn init() -> Coordinator {
    let mut c = Coordinator::new(Profile::default(), true, String::new(), false);
    assert!(c.receive(&json!({"cmd":"inventory"})).is_err());
    let r = c.receive(&json!({"cmd":"ready"})).unwrap();
    assert_eq!(r.action, Action::Ready);
    let payload = r.reply.unwrap();
    assert_eq!(payload["revision"], 0);
    assert_eq!(payload["patchVersion"], 1);
    let [scan, levels] = preview_messages(&c.profile);
    assert_eq!(scan["scan"]["ports"], json!([]));
    assert_eq!(
        levels["levels"]["details"]["outputs"]
            .as_array()
            .unwrap()
            .len(),
        6
    );
    c
}
#[test]
fn retry_and_conflict() {
    let mut c = init();
    let m = json!({"cmd":"patch","base":0,"seq":1,"edits":[["game","","volume",25]]});
    assert_eq!(c.receive(&m).unwrap().action, Action::Patch);
    assert_eq!(c.revision(), 1);
    assert_eq!(c.receive(&m).unwrap().action, Action::None);
    let mut stale = m.clone();
    stale["seq"] = json!(2);
    assert!(c.receive(&stale).is_err());
    let v = json!({"cmd":"state","seq":3,"base":1,"scripts":0,"state":c.profile});
    for _ in 0..2 {
        assert_eq!(c.receive(&v).unwrap().reply.unwrap()["revision"], 2);
    }
    assert_eq!(c.profile.speakers[0].volume, 25);
    assert!(c
        .receive(&json!({"cmd":"state","state":{"speakers":[]}}))
        .is_err());
}
#[test]
fn concurrent_script_while_dragging() {
    let mut c = init();
    let initial = c.profile.clone();
    c.script(&["--device", "speaker", "GAME", "off"].map(String::from))
        .unwrap();
    let old = json!({"cmd":"patch","scripts":0,"base":0,"seq":1,"edits":[["game","","volume",71]]});
    assert!(c.receive(&old).is_err());
    let mut other = old.clone();
    other["edits"][0][0] = json!("chat");
    assert_eq!(c.receive(&other).unwrap().reply.unwrap()["revision"], 2);
    let v = json!({"cmd":"state","seq":2,"base":1,"scripts":0,"state":initial});
    assert_eq!(c.receive(&v).unwrap().reply.unwrap()["revision"], 3);
    assert!(!c.profile.speakers[0].enabled);
}
#[test]
fn preview_ui_controls() {
    let mut c = init();
    c.receive(&json!({"cmd":"display","visible":false}))
        .unwrap();
    assert!(!c.visible && !c.peaks);
    assert_eq!(
        c.receive(&json!({"cmd":"display","visible":true,"peaks":true}))
            .unwrap()
            .action,
        Action::Display { refresh: true }
    );
    assert_eq!(
        c.receive(&json!({"cmd":"close","x":-100,"y":100}))
            .unwrap()
            .action,
        Action::Close(Some((-100, 100)))
    );
}
