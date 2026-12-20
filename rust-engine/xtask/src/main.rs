//! Build and verify an isolated Rust payload. No SDK for managed code required.
mod resource;
mod ui;
use anyhow::{bail, ensure, Context, Result};
use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use windows_sys::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
const VERSION: &str = env!("CARGO_PKG_VERSION");
const DRIVER: &str = "USBip-0.9.8.1-x64.exe";
const DRIVER_HASH: &str = "38CAD6D4432B52D5BB9409D9AD03B72FDFFC4ADA4CD3A48FBECA1A2752A8518A";
const TOOL_SHA: &str = "116CC1548C861F2F9BB9AEF9B3017ED834E49804B6435853A8B6BA2E8F76BA67";
const ORT: &str = "microsoft.ml.onnxruntime.1.24.4.nupkg";
const APM: &str = "soundflow.extensions.webrtc.apm.1.4.2.nupkg";
const NATIVE: &[(&str, &str)] = &[
    (
        "Effects/rnnoise.dll",
        "A5A3A1F2A37BA4AE7D0527EB01B91F6887AFB46A2CED277DB3A1E51E5AF2FA39",
    ),
    (
        "Effects/webrtc-apm.dll",
        "30C90398DCB482280C3852111485567864D20C3D3FEB1D26F8B37A244271C297",
    ),
    (
        "Models/denoiser_model.onnx",
        "B758C49D6708A5B7979E3DE185705A8A4915076C862FB17B1B304D9A72B75CDC",
    ),
    (
        "Models/initial_states.npz",
        "1165503707B8859A6B650B6BB0DC5B6C55D30C2779D87502F97A77102B5D3872",
    ),
    (
        "Models/meta.json",
        "F069011A01849629AD23FBB1D00F4417CF106D5E316E3F7FBCBA65CCE3440818",
    ),
    (
        "Runtime/onnxruntime.dll",
        "B95EFB2113B603BBBF3F191061C5516A871ED546893C820E4F3B7B6C358DBF2A",
    ),
    (
        "Runtime/onnxruntime_providers_shared.dll",
        "F2540B89707B47895C2A732BFD04E34A695C580D22301EF44C0F01F09B001673",
    ),
];
fn sha(bytes: &[u8]) -> Result<String> {
    let mut out = [0u8; 32];
    let hr = unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            std::ptr::null(),
            0,
            bytes.as_ptr(),
            bytes.len().try_into()?,
            out.as_mut_ptr(),
            32,
        )
    };
    ensure!(hr >= 0, "SHA-256 failed");
    Ok(out.iter().map(|b| format!("{b:02x}")).collect())
}
fn verify_file(path: &Path, digest: &str) -> Result<()> {
    ensure!(
        sha(&fs::read(path).with_context(|| path.display().to_string())?)?
            .eq_ignore_ascii_case(digest),
        "unexpected SHA-256 for {}",
        path.display()
    );
    Ok(())
}
fn exec(cmd: &mut Command) -> Result<()> {
    let code = cmd
        .status()
        .with_context(|| format!("cannot execute {cmd:?}"))?;
    ensure!(code.success(), "command failed {code} {cmd:?}");
    Ok(())
}
fn cargo() -> Command {
    Command::new(env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo")))
}
fn local(cache: &Path, name: &str, url: &str, hash: &str, offline: bool) -> Result<PathBuf> {
    let file = cache.join(name);
    if !file.exists() {
        ensure!(
            !offline,
            "Missing offline dependency {name} in {}",
            cache.display()
        );
        let temp = cache.join(format!(".{name}.download"));
        exec(
            Command::new("curl.exe")
                .args([
                    "--fail",
                    "--show-error",
                    "--silent",
                    "--location",
                    "--proto",
                    "=https",
                    "--retry",
                    "3",
                    "--output",
                ])
                .arg(&temp)
                .arg(url),
        )?;
        verify_file(&temp, hash)?;
        fs::rename(temp, &file)?;
    }
    verify_file(&file, hash)?;
    Ok(file)
}
fn nuget(
    cache: &Path,
    name: &str,
    package: &str,
    version: &str,
    hash: &str,
    offline: bool,
) -> Result<PathBuf> {
    let cached = env::var_os("NUGET_PACKAGES")
        .map(PathBuf::from)
        .or_else(|| env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join(".nuget/packages")));
    if let Some(p) = cached
        .map(|p| p.join(package).join(version).join(name))
        .filter(|p| p.is_file())
    {
        verify_file(&p, hash)?;
        return Ok(p);
    }
    let url = format!("https://api.nuget.org/v3-flatcontainer/{package}/{version}/{name}");
    local(cache, name, &url, hash, offline)
}
fn extract_one(archive: &Path, entry: &str, output: &Path) -> Result<()> {
    let r = Command::new("tar.exe")
        .arg("-xOf")
        .arg(archive)
        .arg(entry)
        .output()?;
    ensure!(
        r.status.success() && !r.stdout.is_empty(),
        "cannot extract {entry}"
    );
    fs::write(output, r.stdout)?;
    Ok(())
}
fn pe_check(file: &Path) -> Result<()> {
    let bytes = fs::read(file)?;
    let u = |i: usize| -> Result<u32> {
        Ok(u32::from_le_bytes(
            bytes
                .get(i..i + 4)
                .context("PE header missing")?
                .try_into()?,
        ))
    };
    let pe = u(60)? as usize;
    ensure!(
        bytes.starts_with(b"MZ")
            && u(pe)? == 0x4550
            && u(pe + 4)? & 0xffff == 0x8664
            && u(pe + 24)? & 0xffff == 0x20b,
        "Expected PE32+ x64 {}",
        file.display()
    );
    let com = pe + 24 + 112 + 14 * 8;
    ensure!(
        u(com)? == 0 && u(com + 4)? == 0,
        "managed CLR entry in {}",
        file.display()
    );
    Ok(())
}
fn manifest(dir: &Path) -> Result<BTreeMap<String, serde_json::Value>> {
    fn walk(base: &Path, path: &Path, m: &mut BTreeMap<String, serde_json::Value>) -> Result<()> {
        for item in fs::read_dir(path)? {
            let item = item?;
            let p = item.path();
            let kind = item.file_type()?;
            if kind.is_dir() {
                walk(base, &p, m)?;
                continue;
            }
            ensure!(kind.is_file(), "Unexpected symlink {}", p.display());
            let file = p
                .strip_prefix(base)?
                .to_str()
                .context("filename")?
                .replace('\\', "/");
            let ext = p
                .extension()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_lowercase();
            if matches!(&*ext, "exe" | "dll") {
                pe_check(&p)?;
            }
            ensure!(
                !file.contains("coreclr")
                    && !file.contains("WebView")
                    && !file.ends_with(".pdb")
                    && !file.ends_with(".deps.json")
                    && !file.ends_with(".runtimeconfig.json"),
                "Unexpected payload {file}"
            );
            let bytes = fs::read(&p)?;
            m.insert(
                file,
                serde_json::json!({"bytes":bytes.len(),"sha256":sha(&bytes)?}),
            );
        }
        Ok(())
    }
    let mut m = BTreeMap::new();
    walk(dir, dir, &mut m)?;
    Ok(m)
}
fn verify(dir: &Path) -> Result<BTreeMap<String, serde_json::Value>> {
    for (file, hash) in NATIVE {
        verify_file(&dir.join(file), hash)?
    }
    let list = manifest(dir)?;
    for name in [
        "FDR Flow.exe",
        "Devices/FDDeviceHost.exe",
        "UI/FlowUI.exe",
        "Runtime/FD-SetupUpdate.exe",
        "Rules/apps.json",
        "Rules/games.bin",
        "Rules/classification.json",
        "README.md",
        "licenses/Rust-notices.txt",
        "licenses/USBip-win2.txt",
    ] {
        ensure!(list.contains_key(name), "missing {name}")
    }
    for name in list.keys().filter(|p| p.starts_with("Runtime/")) {
        ensure!(
            matches!(
                name.as_str(),
                "Runtime/onnxruntime.dll"
                    | "Runtime/onnxruntime_providers_shared.dll"
                    | "Runtime/FD-SetupUpdate.exe"
            ),
            "unexpected runtime file {name}"
        );
    }
    let size: u64 = list.values().filter_map(|v| v["bytes"].as_u64()).sum();
    println!(
        "Rust payload {:.2} MiB, {} files, all native x64",
        size as f64 / 1048576.,
        list.len()
    );
    Ok(list)
}
fn build(root: &Path, target: &Path, offline: bool, baseline: bool) -> Result<()> {
    for (manifest, profile) in [
        ("rust-engine/Cargo.toml", "release"),
        ("native/device-host/Cargo.toml", "release"),
        ("Cargo.toml", if baseline { "release" } else { "compact" }),
    ] {
        let mut c = cargo();
        c.current_dir(root)
            .args([
                "build",
                "--manifest-path",
                manifest,
                "--profile",
                profile,
                "--locked",
                "--target-dir",
            ])
            .arg(target);
        if manifest == "rust-engine/Cargo.toml" {
            c.args(["-p", "flow-app", "-p", "flow-setup"]);
        }
        if offline {
            c.arg("--offline");
        }
        exec(&mut c)?;
    }
    Ok(())
}
fn stage(
    root: &Path,
    target: &Path,
    dir: &Path,
    cache: &Path,
    offline: bool,
    baseline: bool,
) -> Result<()> {
    ensure!(
        !dir.exists() || dir.read_dir()?.next().is_none(),
        "build directory must be new or empty"
    );
    for name in [
        "UI", "Runtime", "Effects", "Devices", "Rules", "Models", "licenses", "scripts",
    ] {
        fs::create_dir_all(dir.join(name))?
    }
    for (from, to) in [
        ("release/flow-app.exe", "FDR Flow.exe"),
        (
            if baseline {
                "release/FlowUI.exe"
            } else {
                "compact/FlowUI.exe"
            },
            "UI/FlowUI.exe",
        ),
        ("release/FDDeviceHost.exe", "Devices/FDDeviceHost.exe"),
        ("release/FD-SetupUpdate.exe", "Runtime/FD-SetupUpdate.exe"),
    ] {
        let exe = dir.join(to);
        fs::copy(target.join(from), &exe).with_context(|| format!("copy {from}"))?;
        resource::stamp(&exe, &root.join("assets/fd.ico"), VERSION)?;
    }
    for (from, to) in [
        ("assets/audio/Native/rnnoise.dll", "Effects/rnnoise.dll"),
        ("assets/audio/Catalog/apps.json", "Rules/apps.json"),
        ("assets/audio/Catalog/games.bin", "Rules/games.bin"),
        ("assets/classification.json", "Rules/classification.json"),
        ("docs/使用说明.md", "README.md"),
    ] {
        fs::copy(root.join(from), dir.join(to))?;
    }
    for n in ["denoiser_model.onnx", "initial_states.npz", "meta.json"] {
        fs::copy(
            root.join("assets/audio/Model").join(n),
            dir.join("Models").join(n),
        )?;
    }
    for n in ["Set-FDDevice.ps1", "Stop-FDDeviceHost.ps1"] {
        fs::copy(
            root.join("scripts/devices").join(n),
            dir.join("scripts").join(n),
        )?;
    }
    for f in fs::read_dir(root.join("licenses"))? {
        let f = f?;
        let name = f.file_name();
        let n = name.to_string_lossy();
        if n.starts_with("WebView2")
            || n.starts_with("React")
            || n.starts_with("DotNet")
            || n == "NSIS.txt"
            || n == "NAudio.txt"
        {
            continue;
        }
        fs::copy(f.path(), dir.join("licenses").join(name))?;
    }
    fs::copy(root.join("LICENSE"), dir.join("licenses/FDR-Flow.txt"))?;
    let apm = nuget(
        cache,
        APM,
        "soundflow.extensions.webrtc.apm",
        "1.4.2",
        "05BD1FADE1FB810947FF8EEEC97AB1514E8011EAAEEFC64321C4050DFA6DD836",
        offline,
    )?;
    let ort = nuget(
        cache,
        ORT,
        "microsoft.ml.onnxruntime",
        "1.24.4",
        "4B978D5065B85E7004B6C6F60CA494BD978FBE6836CBF0A0B52D82B61AB99638",
        offline,
    )?;
    extract_one(
        &apm,
        "runtimes/win-x64/native/webrtc-apm.dll",
        &dir.join("Effects/webrtc-apm.dll"),
    )?;
    for n in ["onnxruntime.dll", "onnxruntime_providers_shared.dll"] {
        extract_one(
            &ort,
            &format!("runtimes/win-x64/native/{n}"),
            &dir.join("Runtime").join(n),
        )?;
    }
    Ok(())
}
fn setup(root: &Path, dir: &Path, cache: &Path, offline: bool, baseline: bool) -> Result<()> {
    let output = dir.parent().context("No destination")?;
    let driver = local(
        cache,
        DRIVER,
        "https://github.com/vadimgrn/usbip-win2/releases/download/v.0.9.8.1/USBip-0.9.8.1-x64.exe",
        DRIVER_HASH,
        offline,
    )?;
    resource::verify_publisher(&driver)?;
    let package = nuget(
        cache,
        "tools.innosetup.7.1.1.nupkg",
        "tools.innosetup",
        "7.1.1",
        TOOL_SHA,
        offline,
    )?;
    let folder = cache.join("installer-tools-7.1.1");
    if !folder.join("tools/ISCC.exe").is_file() {
        fs::create_dir_all(&folder)?;
        exec(
            Command::new("tar.exe")
                .arg("-xf")
                .arg(&package)
                .arg("-C")
                .arg(&folder),
        )?;
    }
    let iscc = folder.join("tools/ISCC.exe");
    resource::verify_publisher(&iscc)?;
    let update = dir.join("Runtime/FD-SetupUpdate.exe");
    let name = format!("FDR Flow-Setup-{VERSION}-x64.exe");
    let exe = output.join(&name);
    ensure!(!exe.exists(), "Setup already exists");
    ensure!(
        !output.join("SHA256SUMS.txt").exists(),
        "refusing to overwrite existing checksums"
    );
    let mut cmd = Command::new(iscc);
    for (param, location) in [
        ("Destination", output),
        ("UpdateTool", &update),
        ("BuildDir", dir),
        ("Driver", &driver),
    ] {
        cmd.arg(format!("/D{param}={}", location.display()));
    }
    cmd.arg(if baseline {
        "/DPackMode=lzma2/fast"
    } else {
        "/DPackMode=lzma2/max"
    })
    .arg("/DRustEngine=1")
    .arg(format!("/DVersion={VERSION}"))
    .arg(format!("/DDriverHash={DRIVER_HASH}"))
    .arg(root.join("scripts/FDR-Flow.iss"));
    exec(&mut cmd)?;
    let hash = sha(&fs::read(&exe)?)?;
    fs::write(output.join("SHA256SUMS.txt"), format!("{hash}  {name}\n"))?;
    println!("{} {hash}", exe.display());
    Ok(())
}
fn inspect_source(root: &Path) -> Result<()> {
    for (path, key) in [
        ("Cargo.toml", "fdr-flow-ui"),
        ("native/device-host/Cargo.toml", "flow-device-host"),
        ("rust-engine/Cargo.toml", "[workspace.package]"),
    ] {
        let toml = fs::read_to_string(root.join(path))?;
        ensure!(
            toml.contains(key)
                && toml
                    .lines()
                    .any(|s| s.trim() == format!("version = \"{VERSION}\"")),
            "Version drift in {path}"
        );
    }
    let header = fs::read_to_string(root.join("docs/使用说明.md"))?;
    ensure!(
        header
            .trim_start_matches('\u{feff}')
            .starts_with(&format!("# FDR Flow {VERSION}")),
        "guide version mismatch"
    );
    let notices = fs::read_to_string(root.join("licenses/Rust-notices.txt"))?;
    ensure!(
        notices.starts_with(&format!("FDR Flow {VERSION}"))
            && notices.contains("ort-sys-2.0.0-rc.12"),
        "Update Rust dependency notices"
    );
    Ok(())
}
fn test_suites(root: &Path, target: &Path, offline: bool) -> Result<()> {
    for manifest in [
        "native/flow-rt/Cargo.toml",
        "native/device-host/Cargo.toml",
        "Cargo.toml",
        "rust-engine/Cargo.toml",
    ] {
        let mut c = cargo();
        c.current_dir(root)
            .args([
                "test",
                "--locked",
                "--release",
                "--manifest-path",
                manifest,
                "--target-dir",
            ])
            .arg(target);
        if manifest == "rust-engine/Cargo.toml" {
            c.arg("--workspace");
        }
        if offline {
            c.arg("--offline");
        }
        exec(&mut c)?;
    }
    Ok(())
}
fn assets_test(root: &Path, target: &Path, dir: &Path, offline: bool) -> Result<()> {
    let mut c = cargo();
    c.current_dir(root)
        .env("FLOW_TEST_PACKAGE", dir)
        .args([
            "test",
            "--locked",
            "--release",
            "--manifest-path",
            "rust-engine/Cargo.toml",
            "-p",
            "flow-voice",
            "--target-dir",
        ])
        .arg(target);
    if offline {
        c.arg("--offline");
    }
    c.args(["--", "--include-ignored", "--nocapture"]);
    exec(&mut c)
}
fn main() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned();
    let args: Vec<_> = env::args().skip(1).collect();
    let has = |name: &str| args.iter().any(|a| a == name);
    let opt = |name: &str| {
        args.windows(2)
            .find(|p| p[0] == name)
            .map(|p| PathBuf::from(&p[1]))
    };
    if args.first().is_some_and(|s| s == "ui") {
        let package = opt("--package").context("use ui --package <FDR Flow folder>")?;
        let kind = args
            .windows(2)
            .find(|x| x[0] == "--mode")
            .map_or("controls", |p| p[1].as_str());
        let runs = args
            .windows(2)
            .find(|x| x[0] == "--runs")
            .map(|p| p[1].parse::<usize>())
            .transpose()?
            .unwrap_or(1);
        let ms = args
            .windows(2)
            .find(|p| p[0] == "--hold-ms")
            .map(|p| p[1].parse::<u64>())
            .transpose()?
            .unwrap_or(480);
        return ui::check(
            &std::path::absolute(package)?,
            kind,
            opt("--screens"),
            runs,
            ms,
        );
    }
    let cache = root.join(".work/native-deps");
    let out = opt("--out")
        .context("Use: xtask package|verify|setup --out <new-directory> [--offline] [--setup]")?;
    let out = std::path::absolute(out)?;
    let target = std::path::absolute(
        opt("--target-dir")
            .or_else(|| env::var_os("CARGO_TARGET_DIR").map(PathBuf::from))
            .unwrap_or(root.join("rust-engine/target")),
    )?;
    let sub = opt("--app-name").unwrap_or_else(|| PathBuf::from("FDR Flow"));
    ensure!(
        sub.components().count() == 1
            && matches!(
                sub.components().next(),
                Some(std::path::Component::Normal(_))
            ),
        "invalid package name"
    );
    let dir = out.join(sub);
    let baseline = has("--baseline");
    let offline = has("--offline");
    fs::create_dir_all(&cache)?;
    match args.first().map(|s| s.as_str()) {
        Some("package") => {
            ensure!(
                !out.join("manifest.json").exists()
                    && (!dir.exists() || dir.read_dir()?.next().is_none())
                    && (!has("--setup")
                        || !out
                            .join(format!("FDR Flow-Setup-{VERSION}-x64.exe"))
                            .exists()),
                "destination not empty"
            );
            inspect_source(&root)?;
            if has("--test") {
                test_suites(&root, &target, offline)?;
            }
            if !has("--prebuilt") {
                build(&root, &target, offline, baseline)?
            }
            stage(&root, &target, &dir, &cache, offline, baseline)?;
            if has("--test") {
                assets_test(&root, &target, &dir, offline)?;
            }
            let files = verify(&dir)?;
            fs::write(
                out.join("manifest.json"),
                serde_json::to_vec_pretty(&files)?,
            )?;
            if has("--setup") {
                setup(&root, &dir, &cache, offline, baseline)?
            }
        }
        Some("setup" | "verify") => {
            let expected: serde_json::Value =
                serde_json::from_slice(&fs::read(out.join("manifest.json"))?)?;
            let files = verify(&dir)?;
            ensure!(
                expected == serde_json::to_value(files)?,
                "release changed after packaging"
            );
            if args[0] == "setup" {
                setup(&root, &dir, &cache, offline, baseline)?
            }
        }
        _ => bail!("unknown xtask command"),
    }
    Ok(())
}
