# FDR Flow 音频核心

这个目录保留 FD Mixer 0.5.21 的 WASAPI 引擎、DSP、应用分流和 USB/IP 设备协议。音频核心与托盘菜单使用 .NET 10，主窗口由上一级项目的 Rust + Slint 可执行文件提供。核心不加载 WebView2。

## 进程与设备

- `FDR Flow.exe` 是入口。它读取配置，创建托盘图标，启动同一发布目录下的 `UI\FlowUI.exe --host`。界面握手就绪后核心才启动音频和设备线程。
- 开启“关闭时最小化到托盘”后，关闭窗口会结束界面进程，混音和路由继续。双击托盘图标会重新启动界面并发送当前状态。关闭该选项后，关闭窗口会退出整个软件。
- `Devices\FDDeviceHost.exe` 维护 8 个虚拟扬声器和 5 个虚拟麦克风。宿主由 Rust 独立编译，仅在当前 Windows 登录会话中工作。它通过控制管道与主程序通信，退出混音时释放 PCM 映射和设备通知。
- 正常退出时，控制线程先恢复应用输出偏好，随后释放 USB/IP 音频连接。设备宿主恢复默认输入，将普通默认输出设为当前物理监听设备并禁用虚拟端点。监听离线或连接异常中断时按原恢复逻辑处理。原设备离线、驱动繁忙或应用锁定输出时，恢复可能延迟或失败。
- “快速启动”开启时，宿主在退出后保留禁用状态的 USB/IP 连接。关闭该选项后，宿主释放连接并退出，Windows 会把这些设备视为已断开。两种情况都不执行卸载或删除端点注册信息。

## 和旧版共用的注意事项

1. 在托盘中退出 FD Mixer 或 FDR Flow 后再切换版本。关闭窗口可能只会进入托盘。两版沿用同一登录会话下的 `Local\FDMixer.<SID>` 互斥锁，禁止两个核心同时接管设备。新版只连接自己的 `FDRFlow.<会话号>.<SID>` 界面控制管道，不向旧版发送打开窗口或设备命令。
2. 两版使用同一组 FD Mixer 设备标识、USB 序列号和 `FD.Device.v1.<会话号>.<SID>` 管道。空闲旧版宿主可以继续使用，不会引导启动旧界面。Windows 设备名仍可能出现“FD Mixer 01”等旧标识，便于保留既有应用绑定。新核心连接空闲旧宿主时，宿主日志仍在旧目录。若需要确认使用新版宿主，请在两个核心都退出后执行发布目录中的 `scripts\Stop-FDDeviceHost.ps1`，再启动 FDR Flow。这一步会暂时断开全部共享设备。
3. 新版首次正常启动且无自身配置时，只读取 `%LOCALAPPDATA%\FDMixer\mixer.json`，在 `%LOCALAPPDATA%\FDRFlow\mixer.json` 生成独立副本。旧版没有配置时使用默认值。两个版本此后的调整相互独立。应用输出的临时恢复记录 `playback-restore.json` 不跨版本复制。若前一版曾异常退出，先用原版本完成应用路由恢复，再正常退出。
4. 卸载任一版时，删除共享端点或卸载 USBip 都会影响另一版。仍需使用另一版时请保留设备和驱动。请勿在设备宿主仍从某个发布目录运行时移动或覆盖该目录。

## 编译与离线检查

请使用 Windows x64、PowerShell 7 和 x64 .NET 10 SDK，工作目录为当前 `engine` 目录。若使用独立 SDK，将 `DOTNET_ROOT` 指向包含 `dotnet.exe` 的目录，并将该目录加入当前终端的 `PATH`。

```powershell
dotnet run --project tests -c Release
dotnet run --project tests -c Release -- --ipc
.\Publish.ps1 -OutputDir (Join-Path $PWD 'obj\core-preview') -Test
```

第一条执行全部离线检查，包括用子进程模拟界面通信、配置迁移、分流规则、队列和 DSP。第二条只测界面通信与迁移。最后一条校验模型哈希，执行离线检查并发布核心、设备宿主和运行时。省略 `-Test` 可跳过重复检查。发布脚本不会启动音频引擎或自动执行硬件测试。

如需完整软件，请使用上一级工程的构建脚本。单独发布核心后仍需放入 `UI\FlowUI.exe` 和 `Rules\classification.json`。在完成的发布目录中执行以下命令可用真实界面与核心验证通信，不创建设备、不改应用路由、不写入用户混音配置。

```powershell
& '.\FDR Flow.exe' --preview-host
```

预览使用内存中的默认配置，设备、播放应用和本机应用列表为空。预览关闭时整个预览进程退出。正常功能请通过发布目录的 `FDR Flow.exe` 启动。

## 真实设备测试

进行此类测试会实际切换端点，部分检查会更改 Windows 默认设备、播放测试音或临时重定向测试进程。请先结束通话和录制，从托盘退出两版程序，记录当前默认输入输出。需使用具备正常播放设备的 Windows 音频环境。首次创建端点需要 USBip 0.9.8.1 x64 传输驱动及默认目录 `%ProgramFiles%\USBip\usbip.exe`，请预留驱动枚举时间。测试应用使用独立配置目录，但系统端点与用户应用共用。

在 `engine` 目录中，先为测试程序准备宿主。下面的硬件命令按需要单独执行。

```powershell
cargo build --release --locked --manifest-path ../native/device-host/Cargo.toml
$target = (cargo metadata --format-version 1 --no-deps --locked --manifest-path ../native/device-host/Cargo.toml | ConvertFrom-Json).target_directory
$devices = New-Item -ItemType Directory -Force -Path '.\tests\bin\Release\net10.0-windows\win-x64\Devices'
Copy-Item -LiteralPath "$target\release\FDDeviceHost.exe" -Destination $devices.FullName
dotnet run --project tests -c Release -- --all-ports
dotnet run --project tests -c Release -- --reopen
dotnet run --project tests -c Release -- --fast-start
dotnet run --project tests -c Release -- --windows-defaults
```

- `--all-ports` 验证 13 个端点、音频方向、音频流和禁用状态。
- `--reopen` 验证快速重开复用宿主与设备 ID，并模拟客户端意外中断。
- `--fast-start` 验证开关后退出和再次启动，最后会停止宿主。
- `--windows-defaults` 要求至少一个可用的物理麦克风和扬声器，检查物理设备选择、虚拟麦克风选用、外部手动更改和退出恢复。

完成后核对 Windows 默认输入、输出和应用输出。确认退出后所有虚拟端点均已禁用，或在关闭快速启动时已断开。若宿主仍从测试目录运行，在两个核心都退出后可通过发布目录的停止宿主脚本断开。异常记录见 `%LOCALAPPDATA%\FDRFlow\error.log` 和宿主所属版本的 `host.log`。

## 核心与 Slint 的通信约定

父进程重定向子进程的标准输入和输出，每行一个 UTF-8 JSON 对象。界面协议只传送控制和状态，实时 PCM 不在此通道内。调试日志应写到标准错误流。

| 方向 | 消息 | 用途 |
| --- | --- | --- |
| 界面 → 核心 | `{"cmd":"ready"}` | 启动握手及状态同步 |
| 核心 → 界面 | `{state,preview}` | 初始完整配置及预览标记 |
| 界面 → 核心 | `{"cmd":"state","state":…}` | 完整混音状态。核心校验后应用并合并短时间内的磁盘写入 |
| 核心 → 界面 | `{scan:{devices,apps,ports},error}`、`{levels:{thresholds,details}}` | 发生变化时发送设备、应用、阈值和链路延迟 |
| 界面 → 核心 | `{"cmd":"inventory"}`、`{"cmd":"browse"}` | 异步索取应用清单或浏览本地应用 |
| 核心 → 界面 | `{inventory}`、`{extra}`、`{warning}`、`{state}` | 清单、手动选择的程序、错误和外部脚本更新 |
| 界面 → 核心 | `{"cmd":"close"}`、`{"cmd":"quit"}` | 按托盘设置处理关闭，或明确退出整个软件。发送后刷新标准输出并退出界面 |
| 核心 → 界面 | `{"show":true}`、`{"quit":true}` | 显示现有窗口或通知界面退出。标准输入到达 EOF 时界面也应退出 |
