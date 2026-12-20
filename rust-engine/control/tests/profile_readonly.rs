//! This test never opens OS audio APIs or writes to the supplied directory.
use flow_contracts::Profile;
use flow_control::{policy::Change, store::read_bounded};
use std::{env, path::PathBuf};
#[test]
#[ignore = "read-only compatibility check for a selected 1.x profile"]
fn existing_files_parse_without_side_effects() {
    let dir = PathBuf::from(
        env::var_os("FLOW_INPUT_PROFILE_DIR").expect("choose a read-only source directory"),
    );
    let data = read_bounded(&dir.join("mixer.json")).unwrap();
    let profile = Profile::read(&data).expect("current profile must read");
    let serialized = serde_json::to_vec(&profile).unwrap();
    let again = Profile::read(&serialized).unwrap();
    assert_eq!(profile.profile_revision, again.profile_revision);
    assert!(profile == again);
    let mut n = 0;
    if let Ok(raw) = read_bounded(&dir.join("playback-restore.json")) {
        let changes: Vec<Change> = serde_json::from_slice(&raw).unwrap();
        let mut ids = std::collections::HashSet::new();
        for change in &changes {
            assert!(change.role < 2 && ids.insert((change.key(), change.role)))
        }
        let roundtrip = serde_json::to_vec(&changes).unwrap();
        assert!(serde_json::from_slice::<Vec<Change>>(&roundtrip).unwrap() == changes);
        n = changes.len();
    }
    println!(
        "profile schema={} channels={}/{} overrides={} recovery_roles={} same_file={}",
        profile.schema,
        profile.speakers.len(),
        profile.mixes.len(),
        profile.rule_edits.len(),
        n,
        read_bounded(&dir.join("mixer.json")).unwrap() == data
    );
}
