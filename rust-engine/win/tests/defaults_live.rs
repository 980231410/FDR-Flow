//! Opt in on an idle machine. Never touch an application session or an endpoint's gain.
use anyhow::{ensure, Context, Result};
use flow_contracts::Profile;
use flow_win::{
    audio::{set_default, Audio},
    hub::Hub,
    instance::Instance,
};
use std::{
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
type Roles = [[Option<String>; 3]; 2];
fn snapshot(audio: &Audio) -> Roles {
    [false, true].map(|input| [0, 1, 2].map(|r| audio.default(input, r)))
}
fn pair(r: &Roles, flow: usize, id: &str) -> bool {
    r[flow][..if flow == 1 { 3 } else { 2 }]
        .iter()
        .all(|v| v.as_deref() == Some(id))
}
struct Restore<'a> {
    audio: &'a Audio,
    original: Roles,
    ours: Vec<String>,
}
impl Drop for Restore<'_> {
    fn drop(&mut self) {
        let current = snapshot(self.audio);
        for (f, roles) in self.original.iter().enumerate() {
            for (n, role) in roles.iter().enumerate() {
                let Some(id) = role else { continue };
                let Some(live) = &current[f][n] else { continue };
                if id != live
                    && self.ours.contains(live)
                    && self.audio.enabled(id).ok() == Some(Some(true))
                {
                    let _ = set_default(id, n);
                }
            }
        }
    }
}
fn wait_for(name: &str, mut f: impl FnMut() -> bool) -> Result<()> {
    let start = Instant::now();
    while !f() {
        ensure!(
            start.elapsed() < Duration::from_secs(8),
            "timed out: {name}"
        );
        thread::sleep(Duration::from_millis(40))
    }
    println!("verified {name} after {}ms", start.elapsed().as_millis());
    Ok(())
}
#[test]
#[ignore = "explicit opt-in: temporary system defaults and host lease"]
fn defaults_roles_priority_and_release() -> Result<()> {
    let root = PathBuf::from(std::env::var_os("FLOW_HARDWARE_ROOT").context("opt-in required")?);
    let _lock = Instance::claim()?.context("exit mixer first")?;
    let a = Audio::new(false)?;
    let before = snapshot(&a);
    let play = before[0][1].clone().context("physical output required")?;
    let input = before[1][1].clone().context("physical input required")?;
    ensure!(
        pair(&before, 0, &play) && before[1][0].as_ref() == Some(&input),
        "use identical Console and Multimedia roles for this isolated test"
    );
    let online = a.scan(false)?;
    let other = online
        .iter()
        .find(|d| !d.input && !d.virtual_device() && d.id != play)
        .context("requires two playback devices")?
        .id
        .clone();
    let other_input = online
        .iter()
        .find(|d| d.input && !d.virtual_device() && d.id != input)
        .context("requires two input devices")?
        .id
        .clone();
    let mut plan = Profile::setup();
    plan.monitor = play.clone();
    plan.mixes[0].enabled = true;
    plan.mixes[1].enabled = true;
    let mut virtuals = vec![];
    for d in a.scan(true)? {
        if let Some(i) = d.slot() {
            ensure!(
                a.enabled(&d.id)? == Some(false),
                "requires all devices disabled before test"
            );
            if i < 8 {
                plan.speaker_mut(i).alias = d.name
            } else {
                plan.mixes[i - 8].alias = d.name;
            }
            virtuals.push(d.id)
        }
    }
    ensure!(
        virtuals.len() == 13,
        "requires an existing set of endpoints"
    );
    let mut ours = vec![
        play.clone(),
        input.clone(),
        other.clone(),
        other_input.clone(),
    ];
    ours.extend(virtuals);
    let _guard = Restore {
        audio: &a,
        original: before.clone(),
        ours,
    };
    let (mut hub, _io) = Hub::start(&root, Arc::new(plan.clone()), false)?;
    let result = (|| -> Result<()> {
        wait_for("unchanged defaults at startup", || {
            hub.snapshot().ready() && snapshot(&a) == before
        })?;
        let state = hub.snapshot();
        let personal = state.ports[8].id.clone();
        let stream = state.ports[9].id.clone();
        plan.windows_input = "mix:personal".into();
        plan.windows_output = "smart".into();
        plan.priority = vec![other.clone(), play.clone()];
        hub.update(Arc::new(plan.clone()));
        wait_for("priority and Personal", || {
            let s = snapshot(&a);
            pair(&s, 0, &other) && pair(&s, 1, &personal)
        })?;
        thread::sleep(Duration::from_millis(900));
        let current = snapshot(&a);
        ensure!(
            pair(&current, 1, &personal)
                && current[0][2] == before[0][2]
                && current[1][2].as_ref() == Some(&personal),
            "capture communications role mismatch"
        );
        plan.priority.reverse();
        plan.windows_input = "mix:stream".into();
        hub.update(Arc::new(plan.clone()));
        wait_for("reorder while switching virtual mic", || {
            let s = snapshot(&a);
            pair(&s, 0, &play) && pair(&s, 1, &stream)
        })?;
        plan.windows_input.clear();
        plan.windows_output.clear();
        plan.mixes[1].enabled = false;
        hub.update(Arc::new(plan.clone()));
        wait_for("disable selected virtual mic and recover", || {
            !hub.snapshot().ports[9].enabled && snapshot(&a) == before
        })?;
        plan.windows_input = other_input.clone();
        plan.windows_output = other.clone();
        hub.update(Arc::new(plan.clone()));
        wait_for("physical input and output", || {
            let s = snapshot(&a);
            pair(&s, 0, &other) && pair(&s, 1, &other_input)
        })?;
        Ok(())
    })();
    let exit = hub.finish()?;
    ensure!(
        exit.disabled == 14 && exit.error.is_empty(),
        "release error {}",
        exit.error
    );
    wait_for(
        "all input roles restored, playback communications unchanged",
        || snapshot(&a) == before,
    )?;
    result
}

#[test]
#[ignore = "opt-in capture-only hardware test and restoration"]
fn capture_default_roles_reselect_and_recover() -> Result<()> {
    let root = PathBuf::from(std::env::var_os("FLOW_HARDWARE_ROOT").context("opt-in required")?);
    let _lock = Instance::claim()?.context("mixer busy")?;
    let a = Audio::new(false)?;
    let before = snapshot(&a);
    let first = before[1][1].clone().context("no physical microphone")?;
    let physical: Vec<_> = a
        .scan(false)?
        .into_iter()
        .filter(|d| d.input && !d.virtual_device())
        .collect();
    let mut plan = Profile::setup();
    plan.monitor.clear();
    plan.fast_start = true;
    plan.mixes[0].enabled = true;
    plan.mixes[1].enabled = true;
    let mut ours: Vec<_> = physical.iter().map(|d| d.id.clone()).collect();
    for d in a.scan(true)? {
        if let Some(i) = d.slot() {
            ensure!(a.enabled(&d.id)? == Some(false), "host must be idle");
            ours.push(d.id);
            if i < 8 {
                plan.speaker_mut(i).alias = d.name;
            } else {
                plan.mixes[i - 8].alias = d.name;
            }
        }
    }
    let _guard = Restore {
        audio: &a,
        original: before.clone(),
        ours,
    };
    let (mut hub, _io) = Hub::start(&root, Arc::new(plan.clone()), false)?;
    let result = (|| -> Result<()> {
        wait_for("inputs ready", || hub.snapshot().ready())?;
        let state = hub.snapshot();
        let one = state.ports[8].id.clone();
        let two = state.ports[9].id.clone();
        let choose = |plan: &mut Profile, value: &str, id: &str, label: &str| -> Result<()> {
            plan.windows_input = value.into();
            plan.explicit_default = "windowsInput".into();
            plan.default_revision += 1;
            hub.update(Arc::new(plan.clone()));
            wait_for(label, || pair(&snapshot(&a), 1, id))?;
            thread::sleep(Duration::from_millis(650));
            let s = snapshot(&a);
            ensure!(
                s[0] == before[0] && pair(&s, 1, id),
                "roles did not stick: {s:?}"
            );
            println!("verified console, multimedia, communications: {label}");
            Ok(())
        };
        choose(&mut plan, "mix:personal", &one, "Personal")?;
        choose(&mut plan, "mix:stream", &two, "Stream")?;
        choose(&mut plan, &first, &first, "physical")?;
        if let Some(alt) = physical.iter().find(|d| d.id != first) {
            choose(&mut plan, &alt.id, &alt.id, "second physical")?;
        }
        choose(&mut plan, "mix:personal", &one, "reapply Personal")?;
        plan.windows_input.clear();
        hub.update(Arc::new(plan.clone()));
        wait_for("do not modify", || snapshot(&a) == before)?;
        choose(&mut plan, "mix:stream", &two, "Stream before exit")?;
        Ok(())
    })();
    let stopped = hub.finish()?;
    ensure!(
        stopped.disabled == 14 && stopped.error.is_empty(),
        "release {stopped:?}"
    );
    wait_for("all six roles restored", || snapshot(&a) == before)?;
    result
}
