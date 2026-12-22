//! Standalone, opt-in validation. No user profile, policy writes or global routing.
//! Source A switches between Chat and Media. Two quieter reference apps stay put.
#[allow(dead_code)]
#[path = "../src/isolated.rs"]
mod isolated;
use anyhow::{ensure, Context, Result};
use flow_contracts::Profile;
use flow_mix::managed::{Destination, ManagedInput};
use flow_mix::{
    clock::{Timer, PERIOD},
    Block, Graph, Matrix, Row, SAMPLES,
};
use flow_rt::{pcm_pair, Priority};
use flow_win::{
    audio::{set_default, Audio},
    hub::Hub,
    instance::Instance,
    now,
    process::Process,
    stream::{Mirror, Renderer},
};
use std::{
    env, fs,
    io::Write,
    path::Path,
    process::{Child, Command},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use windows::Win32::Media::Audio::*;
fn qpc_ms() -> f64 {
    use windows_sys::Win32::System::Performance::{
        QueryPerformanceCounter, QueryPerformanceFrequency,
    };
    let (mut count, mut freq) = (0, 0);
    unsafe {
        QueryPerformanceCounter(&mut count);
        QueryPerformanceFrequency(&mut freq);
    }
    count as f64 * 1000. / freq as f64
}
fn main() -> Result<()> {
    let mut args: Vec<_> = env::args().collect();
    if args.len() == 1 {
        let app =
            std::path::PathBuf::from(env::var_os("LOCALAPPDATA").context("未找到本地用户目录")?);
        let install = app.join("Programs/FDR Flow");
        ensure!(
            install.join("Devices/FDDeviceHost.exe").is_file(),
            "请先安装 FDR Flow 1.2.3"
        );
        let dir = app.join("FDRFlow-Build/managed-prototype").join(format!(
            "demo-{}-{}",
            std::process::id(),
            now()
        ));
        fs::create_dir_all(dir.parent().unwrap())?;
        fs::create_dir(&dir)?;
        env::set_current_dir(dir)?;
        fs::write("armed", [])?;
        args.extend(["demo".into(), install.to_string_lossy().into_owned()]);
        println!("FDR Flow · 双通道路由原型\n正在准备测试设备，原安装版需要退出。全程使用合成测试音，不读取你的应用内容。");
    }
    ensure!(Path::new("armed").is_file(), "isolated run only");
    if args.len() == 4 && args[1] == "tone" {
        return tone(&args[2], args[3].parse()?);
    }
    ensure!(
        args.len() == 3 && matches!(args[1].as_str(), "run" | "demo"),
        "run/demo <installed folder>"
    );
    let demo = args[1] == "demo";
    let _lock = Instance::claim()?.context("请先从托盘退出 FDR Flow，再打开测试程序")?;
    let a = Audio::new(false)?;
    let defaults = || [false, true].map(|input| [0, 1, 2].map(|r| a.default(input, r)));
    let prior = defaults();
    let mut state = Profile::setup();
    state.fast_start = true;
    for d in a.scan(true)? {
        if let Some(i) = d.slot() {
            ensure!(a.enabled(&d.id)? == Some(false), "busy device");
            if i < 8 {
                state.speaker_mut(i).alias = d.name;
            } else {
                state.mixes[i - 8].alias = d.name;
            }
        }
    }
    for i in [1, 2] {
        state.speaker_mut(i).enabled = true;
    }
    let (mut hub, _io) = Hub::start(Path::new(&args[2]), Arc::new(state), false)?;
    let mut input = None;
    let result = (|| -> Result<()> {
        wait(|| hub.snapshot().ready(), 25, "host")?;
        let snap = hub.snapshot();
        let chat = &snap.ports[1].id;
        let media = &snap.ports[2].id;
        ensure!(
            snap.ports[1].enabled && snap.ports[2].enabled && chat != media,
            "no outputs"
        );
        input = Some(
            Command::new(env::current_exe()?.with_file_name("managed_input.exe"))
                .arg("--prototype-input")
                .spawn()?,
        );
        wait(
            || {
                Path::new("input.id").exists()
                    || input
                        .as_mut()
                        .unwrap()
                        .try_wait()
                        .is_ok_and(|s| s.is_some())
            },
            35,
            "sink",
        )?;
        let sink = fs::read_to_string("input.id")?;
        ensure!(
            a.model(&sink)? == "FD Mixer 14 FDR Flow Input",
            "unexpected input"
        );
        for r in 0..3 {
            if a.default(false, r).as_ref() == Some(&sink) {
                if let Some(ref orig) = prior[0][r] {
                    set_default(orig, r)?;
                }
            }
        }
        ensure!(prior == defaults(), "defaults changed at startup");
        let mut buses = [
            Mirror::open_bus(chat.clone())?,
            Mirror::open_bus(media.clone())?,
        ];
        fs::write("ports.tmp", serde_json::to_vec(&[chat, media])?)?;
        fs::rename("ports.tmp", "ports.json")?;
        if !demo {
            wait(|| Path::new("obs.ready").exists(), 18, "OBS")?;
        }
        let mut feeds = Vec::new();
        for hz in [440, 920, 1510] {
            feeds.push(Feed::new(&sink, hz, !demo)?);
        }
        let quit = Arc::new(AtomicBool::new(false));
        let controls = [
            feeds[0].ctl.clone(),
            feeds[1].ctl.clone(),
            feeds[2].ctl.clone(),
        ];
        controls[0].set(Some(1));
        if demo {
            println!("就绪。请在 OBS 的音频输出采集中分别选择聊天和媒体。\n输入 源编号 通道编号 后回车，例如 1 2 把第一路送往媒体。\n源 1、2、3 为三路测试音。通道 1 聊天、2 媒体、0 断开。输入 q 退出，90 秒自动结束。");
            let exit = quit.clone();
            let routes = controls.clone();
            thread::spawn(move || {
                for line in std::io::stdin().lines().map_while(std::result::Result::ok) {
                    if line.trim() == "q" {
                        break;
                    }
                    let fields: Vec<_> = line.split_whitespace().collect();
                    if let [a, b] = fields.as_slice() {
                        if let (Ok(i @ 1..=3), Ok(d @ 0..=2)) =
                            (a.parse::<usize>(), b.parse::<usize>())
                        {
                            routes[i - 1].set((d != 0).then_some(d));
                            continue;
                        }
                    }
                    println!("请输入 1 2 等编号组合，或 q 退出。");
                }
                exit.store(true, Ordering::Release);
            });
        }
        let mut matrix = Matrix::default();
        let mut graph = Graph::default();
        for i in [1, 2] {
            graph.rows[i] = Row {
                active: true,
                preview: true,
                gain: 1.,
                generation: 1,
                ..Default::default()
            };
        }
        matrix.transition(&graph);
        let timer = Timer::open();
        let _p = Priority::register(|_, _| {});
        let start = Instant::now();
        let mut records = Vec::with_capacity(9100);
        let mut block: Block = [0.; SAMPLES];

        let mut last = [0; 3];
        let (meter_tx, meter_rx) = std::sync::mpsc::sync_channel::<([usize; 3], f32, f32)>(1);
        if demo {
            thread::spawn(move || {
                for (d, l, r) in meter_rx {
                    let bar = |x: f32| "█".repeat((x * 500.).min(24.) as usize);
                    println!("源去向 {d:?}    聊天 {:<24}  媒体 {}", bar(l), bar(r));
                }
            });
        }
        for tick in 0..if demo { 9000u32 } else { 3300u32 } {
            if quit.load(Ordering::Acquire) {
                break;
            }
            timer.until(start + PERIOD * tick);
            let time = now();
            let stamp = qpc_ms();
            if !demo {
                controls[0].set(Some(
                    1 + ((tick.saturating_sub(300) / 25).min(100) % 2) as usize,
                ));
                if tick == 300 || tick == 2800 {
                    for i in [1, 2] {
                        controls[i].set((tick == 300).then_some(i));
                    }
                }
                graph.rows[1].gain = if (2900..3100).contains(&tick) { 0. } else { 1. };
            }
            matrix.begin();
            for (i, feed) in feeds.iter_mut().enumerate() {
                last[i] = feed.source.mix(&mut matrix, &mut block, time).unwrap_or(0);
            }
            let target = last[0];
            matrix.render(&graph, time);
            for (i, bus) in buses.iter_mut().enumerate() {
                ensure!(bus.writer.write(&matrix.rows[i + 1]), "output overflow");
            }
            if demo && tick % 40 == 0 {
                let _ = meter_tx.try_send((last, matrix.meter.peaks[2], matrix.meter.peaks[4]));
            }
            records.push((
                tick,
                target,
                stamp,
                matrix.meter.peaks[2],
                matrix.meter.peaks[4],
            ));
        }
        drop(_p);
        let mut f = std::io::BufWriter::new(fs::File::create("meters.csv")?);
        writeln!(f, "tick,target,ms,chat,media")?;
        for (t, b, ms, l, r) in records {
            writeln!(f, "{t},{b},{ms},{l},{r}")?;
        }
        for feed in &mut feeds {
            println!(
                "player={} short_blocks={} dropped={}",
                feed.player.id(),
                feed.source.shortages,
                feed.source.dropped()
            );
            ensure!(
                feed.player.try_wait()?.is_none() && !feed.task.as_ref().unwrap().is_finished(),
                "capture stopped"
            );
        }
        for b in &buses {
            println!("bus {:?}", b.worker.observer().stats());
            ensure!(!b.worker.observer().stopped(), "output stopped");
        }
        Ok(())
    })();
    let signal = fs::write("stop", b"");
    let mut sink_ok = true;
    if let Some(mut child) = input {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    sink_ok = status.success();
                    break;
                }
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(25)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    sink_ok = false;
                    break;
                }
            }
        }
    }
    let stopped = hub.finish()?;
    signal?;
    ensure!(sink_ok, "input host failed");
    println!(
        "released={} retained={} defaults_unchanged={}",
        stopped.disabled,
        stopped.retained,
        prior == defaults()
    );
    ensure!(prior == defaults(), "default roles changed");
    ensure!(
        stopped.disabled == 13 && stopped.error.is_empty(),
        "release: {}",
        stopped.error
    );
    result
}
fn wait(mut f: impl FnMut() -> bool, sec: u64, what: &str) -> Result<()> {
    let start = Instant::now();
    while !f() {
        ensure!(
            start.elapsed().as_secs() < sec && !Path::new("stop").exists(),
            "waiting for {what}"
        );
        thread::sleep(Duration::from_millis(30));
    }
    Ok(())
}
fn tone(id: &str, hz: usize) -> Result<()> {
    let a = Audio::new(false)?;
    ensure!(
        a.model(id)? == "FD Mixer 14 FDR Flow Input" && [440, 920, 1510].contains(&hz),
        "invalid signal sink"
    );
    let render = Renderer::open(id, 30)?;
    render.fill(|_| false)?;
    render.client.start()?;
    let mut n = 0u64;
    let start = Instant::now();
    while start.elapsed().as_secs() < 105 && !Path::new("stop").exists() {
        if !render.client.wait(50)? {
            continue;
        }
        render.fill(|v| {
            for pair in v.chunks_exact_mut(2) {
                let y = (std::f64::consts::TAU * n as f64 * hz as f64 / 48000.).sin() as f32;
                pair.fill(y * if hz == 440 { 0.024 } else { 0.008 });
                n += 1;
            }
            true
        })?;
    }
    Ok(())
}
struct Feed {
    player: Child,
    task: Option<thread::JoinHandle<Result<()>>>,
    stop: Arc<AtomicBool>,
    source: ManagedInput,
    ctl: Destination,
}
impl Drop for Feed {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.task.take() {
            if let Ok(Err(e)) = t.join() {
                eprintln!("capture: {e:#}")
            }
        }
        let _ = self.player.kill();
        let _ = self.player.wait();
    }
}
impl Feed {
    fn new(sink: &str, hz: u32, allow_mpv: bool) -> Result<Self> {
        let exe = env::current_exe()?;
        let mut cmd = Command::new(&exe);
        if allow_mpv && hz == 440 && env::var_os("FLOW_TEST_MPV").is_some() {
            let mpv = std::path::PathBuf::from(env::var_os("LOCALAPPDATA").unwrap())
                .join("Programs/Yaoplayer/runtime/core-builds/current/Yaoplayer.exe");
            let guid = sink
                .strip_prefix("{0.0.0.00000000}.")
                .context("render id")?;
            cmd = Command::new(&mpv);
            cmd.args([
                "--no-config",
                "--no-video",
                "--no-terminal",
                "--audio-exclusive=no",
                "--ao=wasapi",
                "--idle=no",
                "--keep-open=no",
                "--log-file=player.log",
                &format!("--audio-device=wasapi/{guid}"),
                "test.wav",
            ]);
        } else {
            cmd.args(["tone", sink, &hz.to_string()]);
        }
        let source = cmd.get_program().to_owned();
        let mut child = cmd.stdin(std::process::Stdio::null()).spawn()?;
        let pid = child.id();
        let (mut writer, reader) = pcm_pair();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let task =
            thread::Builder::new()
                .name(format!("capture-{hz}"))
                .spawn(move || -> Result<()> {
                    let _a = Audio::new(false)?;
                    let owner = Process::open(pid)?;
                    ensure!(
                        flow_win::process_path_same(Path::new(&source), Path::new(&owner.path()?))
                            && owner.alive(),
                        "test source identity"
                    );
                    let (api, owner) = isolated::activate_verified(pid, owner)?;
                    let fmt = WAVEFORMATEX {
                        wFormatTag: 3,
                        nChannels: 2,
                        nSamplesPerSec: 48000,
                        nAvgBytesPerSec: 384000,
                        nBlockAlign: 8,
                        wBitsPerSample: 32,
                        cbSize: 0,
                    };
                    let _p = Priority::register(|_, _| {});
                    unsafe {
                        api.Initialize(
                            AUDCLNT_SHAREMODE_SHARED,
                            AUDCLNT_STREAMFLAGS_LOOPBACK,
                            1_000_000,
                            0,
                            &fmt,
                            None,
                        )?;
                        let cap: IAudioCaptureClient = api.GetService()?;
                        api.Start()?;
                        let zeros = [0f32; SAMPLES];
                        while !flag.load(Ordering::Acquire) && owner.alive() {
                            if cap.GetNextPacketSize()? == 0 {
                                thread::sleep(Duration::from_millis(2));
                                continue;
                            }
                            let (mut ptr, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                            cap.GetBuffer(&mut ptr, &mut frames, &mut flags, None, None)?;
                            if frames == 0 {
                                continue;
                            }
                            let count = frames as usize * 2;
                            if ptr.is_null() || flags & 2 != 0 {
                                let mut n = count;
                                while n > 0 {
                                    writer.write(&zeros[..n.min(SAMPLES)]);
                                    n = n.saturating_sub(SAMPLES);
                                }
                            } else {
                                writer.write(std::slice::from_raw_parts(ptr.cast::<f32>(), count));
                            }
                            cap.ReleaseBuffer(frames)?;
                        }
                        api.Stop()?;
                    }
                    Ok(())
                });
        let task = match task {
            Ok(t) => t,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.into());
            }
        };
        let (source, ctl) = ManagedInput::new(reader);
        Ok(Self {
            player: child,
            task: Some(task),
            stop,
            source,
            ctl,
        })
    }
}
