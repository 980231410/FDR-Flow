use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
};
#[test]
fn preview_protocol_has_no_device_or_profile_dependency() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_flow-app"))
        .arg("--preview-stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut tx = child.stdin.take().unwrap();
    let mut rx = BufReader::new(child.stdout.take().unwrap());
    let mut get = || {
        let mut line = String::new();
        assert!(rx.read_line(&mut line).unwrap() > 0);
        serde_json::from_str::<Value>(&line).unwrap()
    };
    writeln!(&mut tx, "{}", json!({"cmd":"ready"})).unwrap();
    let intro = get();
    assert_eq!(intro["preview"], true);
    assert_eq!(intro["state"]["mixes"].as_array().unwrap().len(), 5);
    assert_eq!(get()["scan"]["devices"], json!([]));
    assert_eq!(get()["levels"]["thresholds"].as_array().unwrap().len(), 8);
    for v in [true, false] {
        writeln!(tx, "{}", json!({"cmd":"autoStart","enabled":v})).unwrap();
        assert_eq!(get()["autoStart"], v)
    }
    writeln!(
        tx,
        "{}",
        json!({"cmd":"patch","base":0,"seq":1,"edits":[["game","","volume",25]]})
    )
    .unwrap();
    assert_eq!(get()["revision"], 1);
    writeln!(tx, "{}", json!({"cmd":"state","state":{"speakers":[]}})).unwrap();
    assert_eq!(get()["state"]["speakers"][0]["volume"], 25);
    writeln!(tx, "{}", json!({"cmd":"inventory"})).unwrap();
    assert_eq!(get()["inventory"], json!([]));
    writeln!(tx, "{}", json!({"cmd":"quit"})).unwrap();
    drop(tx);
    assert!(child.wait().unwrap().success());
}
