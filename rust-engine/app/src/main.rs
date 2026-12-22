#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
mod desktop;
mod diagnose;
mod ui;
use anyhow::{Context, Result};
use flow_contracts::Profile;
use flow_control::session::{preview_messages, Action, Coordinator};
use serde_json::{json, Value};
use std::{io::Write, path::Path, time::Duration};

fn preview_line(
    c: &mut Coordinator,
    bytes: &[u8],
    mut send: impl FnMut(&Value) -> Result<()>,
) -> Result<bool> {
    let r = match serde_json::from_slice(bytes)
        .map_err(anyhow::Error::from)
        .and_then(|msg| c.receive(&msg))
    {
        Ok(r) => r,
        Err(err) => {
            send(&c.error(&format!("{err:#}")))?;
            return Ok(false);
        }
    };
    if let Some(reply) = r.reply {
        send(&reply)?
    }
    match r.action {
        Action::Ready => {
            for v in preview_messages(&c.profile) {
                send(&v)?
            }
        }
        Action::AutoStart(on) => {
            c.auto_start = on;
            send(&json!({"autoStart":on}))?
        }
        Action::Inventory => send(&json!({"inventory":[]}))?,
        Action::Close(_) | Action::Quit => return Ok(true),
        _ => (),
    }
    Ok(false)
}
fn preview(root: &Path, stdio: bool) -> Result<i32> {
    let mut c = Coordinator::new(Profile::default(), true, String::new(), false);
    if stdio {
        let mut buf = Vec::new();
        let mut input = std::io::stdin().lock();
        let mut out = std::io::stdout().lock();
        while ui::read_line(&mut input, &mut buf)? {
            if preview_line(&mut c, &buf, |v| {
                writeln!(out, "{v}")?;
                out.flush()?;
                Ok(())
            })? {
                break;
            }
        }
        return Ok(0);
    }
    let mut ui = ui::Ui::launch(root, false)?;
    while let Ok(data) = ui.events.recv() {
        if preview_line(&mut c, &data, |msg| ui.send(msg))? {
            break;
        }
    }
    let result = ui.wait_close(Duration::from_secs(4))?;
    Ok(if !c.ready { 1 } else { result })
}

fn run() -> Result<i32> {
    let exe = std::env::current_exe()?;
    let root = exe.parent().context("程序路径异常")?;
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args == ["--preview-stdio"] || args == ["--preview-host"] {
        return preview(root, args[0] == "--preview-stdio");
    }
    use flow_app::log::Journal;
    use flow_control::{session::apply_script, store::Store};
    use flow_win::{
        autostart, hub,
        instance::{forward, Instance},
        removal,
    };
    let local =
        std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").context("找不到本地应用目录")?);
    let folder = local.join("FDRFlow");
    if args == ["--uninstall-fd-devices"] {
        let log = Journal::open(&folder, "cleanup");
        let result =
            removal::uninstall(|n, s, why| log.logger.event("remove", s, &format!("{n:02}"), why));
        log.finish();
        return result;
    }
    if args == ["--diagnose"] {
        diagnose::self_check(root, &folder)?;
        return Ok(0);
    }
    let lock = Instance::claim()?;
    if args == ["--stop-device-host"] {
        return if lock.is_some() {
            hub::stop(None)
        } else {
            Ok(3)
        };
    }
    if args == ["--prepare-devices"] {
        if lock.is_none() {
            return Ok(3);
        }
        let log = Journal::open(&folder, "setup");
        let result = hub::prepare(root, |n| {
            println!("FD_PORTS={n}");
            let _ = std::io::stdout().flush();
            log.logger
                .event("prepare", "progress", "", format!("{n}/14"));
        });
        log.finish();
        return result;
    }
    if args == ["--release-setup-host"] || args == ["--release-uninstall-host"] {
        return if lock.is_some() {
            hub::stop_for_setup(root, args[0] == "--release-uninstall-host")
        } else {
            Ok(3)
        };
    }
    let tray_only = args == ["--tray"];
    let Some(_gate) = lock else {
        if !tray_only {
            forward(&args)?
        }
        return Ok(0);
    };
    if args == ["--exit-for-update"] {
        return Ok(0);
    }
    // Used only by the standalone acceptance runner. The original configuration and all
    // per-app preferences stay untouched. There is no command to supply a different path.
    if args == ["--test-mixer"] {
        let dir = root.join("Validation");
        anyhow::ensure!(dir.join("mixer.json").is_file(), "需要独立验收配置");
        let mut store = Store::new(&dir);
        let (mut state, warning) = store.load(None);
        anyhow::ensure!(!store.blocked() && warning.is_empty(), "验收配置无效");
        state.windows_input.clear();
        state.windows_output.clear();
        state.fast_start = true;
        // Isolated release smoke test: never route unrelated desktop applications.
        // Only accept the fixture running from this exact Validation directory.
        let mut scope = 0;
        if dir.join("route-player.pid").is_file() {
            let pid = std::fs::read_to_string(dir.join("route-player.pid"))?
                .trim()
                .parse::<u32>()?;
            let owner = flow_win::process::Process::open(pid)?;
            let path = owner.path()?;
            anyhow::ensure!(
                owner.alive()
                    && owner.app_id().is_none()
                    && flow_win::process::session(pid)
                        == Some(flow_win::process::current_session()?)
                    && flow_win::process_path_same(
                        &dir.join("FlowRouteSignal.exe"),
                        Path::new(&path)
                    ),
                "无效的验证进程"
            );
            scope = pid;
        }
        let log = Journal::open(&dir, "error");
        let result = desktop::run(desktop::Options {
            root: root.to_owned(),
            folder: dir,
            state,
            warning,
            store,
            log: log.logger.clone(),
            tray_only: true,
            scope: Some(scope),
        });
        log.finish();
        return result;
    }
    let mut store = Store::new(&folder);
    let (mut state, warning) = store.load(Some(&local.join("FDMixer/mixer.json")));
    if !args.is_empty() && !tray_only {
        apply_script(&mut state, &args)?;
        state.profile_revision = state
            .profile_revision
            .checked_add(1)
            .context("配置修订号超出范围")?;
        store.save(&state)?;
        if args[0] != "--endpoint" || args[3] != "on" {
            return Ok(0);
        }
    }
    let log = Journal::open(&folder, "error");
    if let Err(e) = autostart::migrate(root) {
        log.logger
            .event("startup", "migration-failed", "", format!("{e:#}"))
    }
    let result = desktop::run(desktop::Options {
        root: root.to_owned(),
        folder,
        state,
        warning,
        store,
        log: log.logger.clone(),
        tray_only,
        scope: None,
    });
    log.finish();
    result
}
fn main() {
    let code = run().unwrap_or_else(|e| {
        eprintln!("{e:#}");
        if std::env::args_os().len() == 1 {
            flow_win::shell::alert(&format!("{e:#}"), false);
        }
        1
    });
    std::process::exit(code);
}
