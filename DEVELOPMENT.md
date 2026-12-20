# FDR Flow 开发说明

从 1.2.0 起，混音引擎、桌面控制、安装维护、信号探针和打包工具均使用 Rust。应用保留原有 Slint 界面、USB/IP 设备标识、配置格式和音效模型。历史实现和参考检查保存在 Git 标签 `v1.1.1`。

## 构建 Windows x64 安装包

准备 x86_64-pc-windows-msvc 的 Rust stable、Visual Studio C++ Build Tools、Windows SDK 和系统的 `tar.exe`。首次在线构建还需要 `curl.exe`。构建不需要 .NET SDK、C# 编译器或本机已安装的 FDR Flow。运行应用时仍需要 USB/IP 驱动，安装程序会检测并按需安装。

在仓库根目录打开开发者终端。为每次打包选择一个新的输出目录。

```powershell
$out = Join-Path $PWD 'dist\rust-check'
cargo run --locked --manifest-path rust-engine/Cargo.toml -p xtask -- package --out "$out" --test --setup
cargo run --locked --manifest-path rust-engine/Cargo.toml -p xtask -- verify --out "$out"
```

`package` 构建核心、更新工具、宿主和界面，写入图标与版本资源，校验原生 DLL 和模型。`--test` 运行四个 Cargo 工程的离线回归及含模型的音效对照。`--setup` 额外生成 Inno Setup 安装包。首次运行会下载缺少的依赖。输出物包括以下文件。

| 位置 | 用途 |
| --- | --- |
| `FDR Flow/` | 供安装器使用的文件树。可从这里启动预览 |
| `manifest.json` | 文件路径、长度及 SHA-256。`verify` 会重新计算并核对 |
| `FDR Flow-Setup-<版本>-x64.exe` | 含 USB/IP 安装器的安装程序 |
| `SHA256SUMS.txt` | 安装程序校验值 |

不要在暂存目录里生成截图、变更配置或写测试日志。打包后目录有变化，`verify` 会拒绝通过。已有程序目录要单独制作安装器时，可执行 `xtask` 的 `setup --out <目录>`，它会先核对清单，拒绝覆盖同名安装器和校验文件。

### 离线重建

在有网络的环境完成一次带 `--test --setup` 的构建，保留 Cargo 缓存和以下四个原始文件。打包工具先查已有的 NuGet 缓存，再查 `.work/native-deps`。仅从 NuGet 归档提取 x64 原生依赖。无需安装 NuGet 客户端。

- `microsoft.ml.onnxruntime.1.24.4.nupkg`
- `soundflow.extensions.webrtc.apm.1.4.2.nupkg`
- `tools.innosetup.7.1.1.nupkg`
- `USBip-0.9.8.1-x64.exe`

将原始文件放入 `.work/native-deps`。`--` 前的 `--offline` 约束 Cargo，后面的选项约束打包工具及其子构建。原始归档、模型和音效 DLL 的哈希在 `rust-engine/xtask/src/main.rs` 中固定。驱动及安装编译器还会进行发布者检查。

```powershell
cargo run --locked --offline --manifest-path rust-engine/Cargo.toml -p xtask -- package --out .\dist\offline-check --test --setup --offline
```

PowerShell 7 包装脚本提供相同的构建入口。`-OutputDir` 接受程序文件夹，`Test-Release.ps1 -Folder` 接受它的上级目录。`-LocalTools` 仅用于预先准备好专用工具目录的机器。常规开发者终端可省略。

```powershell
.\scripts\Build.ps1 -OutputDir '.\dist\check-ps\FDR Flow' -Test -Setup
.\scripts\Test-Release.ps1 -Folder '.\dist\check-ps'
```

## 源码分工

| 目录 | 职责 |
| --- | --- |
| `src/`、`ui/`、`vendor/i-slint-renderer-software/` | Rust + Slint 界面、矩阵、音效、设置和按需绘制字形的渲染器补丁 |
| `rust-engine/contracts` | 8 路输入、5 路混音、配置迁移、音效参数与 UI、设备协议 |
| `rust-engine/control` | 应用分类、按角色记录和恢复播放偏好、修订号、配置保存与错误恢复 |
| `rust-engine/win` | Core Audio 会话和设备、WASAPI 采集及镜像、驱动检测、宿主连接、单实例、托盘和开机项 |
| `rust-engine/app` | 主程序、桌面消息循环、控制线程、异步设备切换、诊断与日志 |
| `rust-engine/mix` | 48 kHz 音频时钟、480 帧处理块、固定矩阵、两路独立麦克风工作线程、延迟与电平 |
| `rust-engine/voice` | 独立 AEC3、后置高通、RNNoise Little、DeepFilterNet3、EQ、噪声门与模型切换 |
| `native/device-host`、`native/flow-rt` | 独立 USB/IP 宿主、共享 PCM、队列恢复、WASAPI 监听。参见[实时传输说明](native/flow-rt/README.md) |
| `rust-engine/setup`、`rust-engine/xtask` | 更新退出握手、旧文件清理、构建、资源、清单及隔离 UI 验证 |
| `rust-engine/probe`、`tools/stress` | Rust 数值信号和负载探针，另有 PowerShell 与 Python 实机测试工具 |
| `assets/audio` | 应用与游戏数据、两档流式模型。参见[音效组件清单](licenses/Voice-sources.md) |

## 麦克风处理

性能档使用 RNNoise Little，质量档使用标准 DeepFilterNet3。随库的模型已转换为 480 点流式接口，正常编译不需要 Python。重新导出时使用 [上游固定版本](https://github.com/Rikorose/DeepFilterNet/tree/7b14b895fe7fc42cab72b4a4c1e49c982bd6404b/models) 的 DeepFilterNet3_onnx.tar.gz 归档，执行 `python tools/voice/export_streaming.py <归档目录>`。导出工具会对照原图验证逐帧结果。更换权重需同时更新加载器与打包校验值。

每个麦克风在采集线程独立读取指定播放端点的 WASAPI 回环并运行 AEC3，再送入降噪工作线程。仅对参考信号做粗对齐，不把模型延迟叠加到 AEC3。

## 运行边界

- 主程序通过标准输入输出的 UTF-8 单行 JSON 驱动 `UI/FlowUI.exe`。关闭到托盘会释放界面进程。重开后界面按最新修订号同步。命令、配置和遥测与音频数据分开传递。
- 控制侧编译路由图，在音频块边界交给混音线程。设备打开、模型资源准备、配置保存和日志写入均在混音线程外进行。麦克风工作线程互相独立。迟到结果按序号和代次丢弃，禁止把未处理原声作为降级输出。
- 六路应用输入来自虚拟扬声器。两路物理麦克风通过 WASAPI 采集，处理后可同时送入矩阵和两个镜像端点。镜像不作为应用源回读。每个交叉格的 L/R 是总音量的独立比例。物理监听使用选定混音的结果。
- `%LOCALAPPDATA%\FDRFlow\mixer.json` 保存通道、音效和分流规则。`playback-restore.json` 记录需还原的 Windows 播放偏好，按应用身份和角色核对。普通和多媒体角色独立处理。正常退出先还原受管应用，再结束音频、释放设备。默认输入恢复，默认输出按现有产品规则跟随本次物理监听，通信角色保持独立。快速启动只保留禁用端点的设备宿主。
- Slint 渲染器锁定 1.15.1，系统字体优先使用 Microsoft YaHei UI。升级依赖时复查本地补丁、中英文字形、字重、DPI 和窗口首帧。

## 检查与发布

```powershell
cargo test --locked --release --workspace --manifest-path rust-engine/Cargo.toml
cargo test --locked --release --manifest-path native/device-host/Cargo.toml
cargo test --locked --release --manifest-path native/flow-rt/Cargo.toml
cargo test --locked --release
cargo clippy --locked --workspace --all-targets --no-deps --manifest-path rust-engine/Cargo.toml -- -D warnings
cargo run --locked --manifest-path rust-engine/Cargo.toml -p flow-probe -- selftest
```

- 运行 `& "$out\FDR Flow\FDR Flow.exe" --preview-host` 使用内存预览，无需接管音频或写用户配置。`--diagnose` 只读枚举设备并使用合成信号检查模型，写出 `%LOCALAPPDATA%\FDRFlow\diagnostics.json`。
- `Test-Release.ps1` 在独立报告目录保存校验结果、截图和日志。`-Headless` 会跳过界面检查。`NOT_RUN` 代表需要单独验证。硬件测试只按具体测试名和环境变量启用，避免批量执行所有忽略项。
- [回归样本](rust-engine/tests/fixtures/v1.1.1/README.md)保留了旧实现的行为依据。[实机探针说明](tools/stress/README.md)给出设备、负载、标记和报告口径。[本轮验收记录](docs/Rust重构验收.md)区分了已验证和待验证项。
- 正式改版本时，运行 `.\scripts\Set-Version.ps1 -Version <主.次.修订>` 同步产品工程和锁文件。变更依赖后用 `.\scripts\Notices.ps1` 刷新许可清单。在新的输出目录重建并重新验证。安装程序沿用原 AppId，直接安装会覆盖同目录版本。
- 升级和卸载演练请用可恢复的系统。先验证安装选项、驱动、热更新握手和卸载范围，再决定是否发布。回退时先正常退出当前版本并确认待恢复项，随后使用已验证的原安装程序。避免并行打开新旧引擎、清空恢复记录或用旧备份覆盖用户的新编辑。
