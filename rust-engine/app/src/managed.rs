//! The controller owns activation, process lifetimes and failures. Clock-side
//! route moves use one atomic store; the capture session stays open.
use flow_contracts::Profile;
use flow_control::{
    catalog::{same, Catalog, Session},
    policy::Client,
};
use flow_mix::{
    managed::{Destination, ManagedInput, CAPACITY},
    Patch, Swap,
};
use flow_win::{managed::Capture, process};
use std::collections::{BTreeMap, HashMap};
struct Live {
    id: (u32, u64),
    ctl: Destination,
    capture: Capture,
}
#[derive(Default)]
pub struct Sessions {
    slots: [Option<Live>; CAPACITY],
    retry: HashMap<(u32, u64), u64>,
    parents: HashMap<u32, u32>,
    refresh: u64,
}
fn ancestor(mut pid: u32, root: u32, parents: &HashMap<u32, u32>) -> bool {
    for _ in 0..64 {
        let Some(&parent) = parents.get(&pid) else {
            break;
        };
        if parent == root {
            return true;
        }
        if parent == pid || parent == 0 {
            break;
        }
        pid = parent;
    }
    false
}
impl Sessions {
    pub fn sync(
        &mut self,
        patch: &mut Patch,
        p: &Profile,
        catalog: &Catalog,
        apps: &[Session],
        sink: Option<&str>,
        now: u64,
        errors: &mut Vec<String>,
    ) -> bool {
        let mut dirty = false;
        let mut targets = BTreeMap::new();
        for app in apps {
            if !sink.is_some_and(|d| same(d, &app.device))
                || app.pid == 0
                || app.pid == std::process::id()
            {
                continue;
            }
            let target = catalog.route_session(p, app).target;
            let Some(bus) = p.speakers[..6]
                .iter()
                .position(|r| r.id == target && r.active())
            else {
                continue;
            };
            if app.started == 0 || app.path.is_none() {
                errors.push(format!("{} 无法验证采集进程，请暂用直接输出", app.name));
                continue;
            }
            targets.insert((app.pid, app.started), (app, bus));
        }
        if !targets.is_empty()
            && (now >= self.refresh || targets.keys().any(|(id, _)| !self.parents.contains_key(id)))
        {
            if let Ok(tree) = process::tree() {
                self.parents = tree
                    .into_iter()
                    .map(|(pid, parent, _)| (pid, parent))
                    .collect();
            }
            self.refresh = now + 3000;
        }
        // Process loopback includes descendants. Never add a child twice or
        // capture a tree that also emits directly to another output.
        let keys: Vec<_> = targets.keys().copied().collect();
        targets.retain(|&(pid, birth), (app, _)| {
            if keys
                .iter()
                .any(|&(root, started)| started <= birth && ancestor(pid, root, &self.parents))
            {
                return false;
            }
            if ancestor(std::process::id(), pid, &self.parents)
                || apps.iter().any(|s| {
                    s.audible
                        && Some(s.device.as_str()) != sink
                        && (s.pid == pid || ancestor(s.pid, pid, &self.parents))
                })
            {
                errors.push(format!("{} 正在多个设备播放，已暂停重复采集", app.name));
                return false;
            }
            true
        });
        self.retry
            .retain(|id, until| targets.contains_key(id) && *until > now);
        for (i, slot) in self.slots.iter_mut().enumerate() {
            let Some(live) = slot.as_ref() else {
                continue;
            };
            if let Some((app, bus)) = targets.get(&live.id) {
                if !live.capture.stopped() {
                    live.ctl.set(Some(*bus));
                    targets.remove(&live.id);
                    continue;
                }
                self.retry.insert(live.id, now + 2000);
                errors.push(format!("{} 进程音频采集已中断", app.name));
            }
            live.ctl.set(None);
            *slot = None;
            patch.sessions[i] = Swap::Set(None);
            dirty = true;
        }
        for (id, (app, bus)) in targets {
            if self.retry.contains_key(&id) {
                errors.push(format!("{} 正在重试采集，可暂用直接输出", app.name));
                continue;
            }
            let Some(i) = self.slots.iter().position(Option::is_none) else {
                errors.push("同时采集的应用数量已达到上限".into());
                break;
            };
            let client = Client {
                pid: id.0,
                started: id.1,
                path: app.path.clone().unwrap(),
                app_id: app.app_id.clone(),
            };
            match Capture::open(client) {
                Ok((capture, reader)) => {
                    let (stream, ctl) = ManagedInput::new(reader);
                    ctl.set(Some(bus));
                    self.slots[i] = Some(Live { id, ctl, capture });
                    patch.sessions[i] = Swap::Set(Some(stream));
                    dirty = true;
                }
                Err(e) => {
                    self.retry.insert(id, now + 2000);
                    errors.push(format!("{} 采集失败 · {e}", app.name));
                }
            }
        }
        dirty
    }
}
#[test]
fn no_parent_child_double_capture() {
    let tree = HashMap::from([(2, 1), (3, 2), (4, 2), (5, 5)]);
    assert!(ancestor(3, 1, &tree));
    assert!(!ancestor(3, 4, &tree));
    assert!(!ancestor(5, 1, &tree));
}
