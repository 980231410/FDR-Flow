#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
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
    let mut ui = ui::Ui::launch(root, None)?;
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
    anyhow::bail!("开发版暂仅支持独立预览")
}
fn main() {
    let code = run().unwrap_or_else(|e| {
        eprintln!("{e:#}");
        1
    });
    std::process::exit(code);
}
