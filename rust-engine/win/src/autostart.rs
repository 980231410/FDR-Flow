use crate::registry::{Key, CURRENT};
use anyhow::{ensure, Result};
use flow_control::catalog::same;
use std::path::Path;
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "FDR Flow";
fn legacy(root: &Path) -> String {
    format!("\"{}\"", root.join("FDR Flow.exe").display())
}
fn command(root: &Path) -> String {
    format!("{} --tray", legacy(root))
}
fn owns(root: &Path, cmd: &str) -> bool {
    same(cmd, &legacy(root)) || same(cmd, &command(root))
}
pub fn enabled(root: &Path) -> bool {
    Key::open(CURRENT, RUN, false)
        .ok()
        .flatten()
        .and_then(|k| k.string(VALUE).ok().flatten())
        .is_some_and(|v| owns(root, &v))
}
pub fn set(root: &Path, enable: bool) -> Result<()> {
    if enable {
        let cmd = command(root);
        ensure!(
            cmd.encode_utf16().count() <= 260,
            "程序路径太长，请将 FDR Flow 移到较短的路径。"
        );
        Key::user_key(RUN)?.put(VALUE, Some(&cmd))?;
    } else if let Some(k) = Key::open(CURRENT, RUN, true)? {
        if k.string(VALUE)?.is_some_and(|v| owns(root, &v)) {
            k.put(VALUE, None)?;
        }
    }
    ensure!(enabled(root) == enable, "启动项写入后校验失败");
    Ok(())
}
pub fn migrate(root: &Path) -> Result<()> {
    if let Some(k) = Key::open(CURRENT, RUN, false)? {
        if k.string(VALUE)?
            .is_some_and(|cmd| same(&cmd, &legacy(root)))
        {
            let cmd = command(root);
            if cmd.encode_utf16().count() <= 260 {
                let key = Key::user_key(RUN)?;
                if key.string(VALUE)?.is_some_and(|v| same(&v, &legacy(root))) {
                    key.put(VALUE, Some(&cmd))?
                }
            }
        }
    }
    Ok(())
}
#[test]
fn matches_only_our_command() {
    let root = Path::new(r"C:\Apps\FDR Flow");
    assert!(owns(root, r#""C:\Apps\FDR Flow\FDR Flow.exe" --tray"#));
    assert!(owns(root, r#""C:\Apps\FDR Flow\FDR Flow.exe""#));
    assert!(!owns(root, r#""C:\Other\FDR Flow.exe" --tray"#));
    assert!(!owns(root, r#""C:\Apps\FDR Flow\FDR Flow.exe" --other"#));
}
