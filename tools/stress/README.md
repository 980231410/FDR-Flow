# FDR Flow 数值标记与稳定性测试

面向 Windows x64。Rust 探针负责信号、采集和负载。PowerShell 负责限定候选目录与设备，Python 3 使用标准库编排独立进程、记录时间序列并生成报告。默认不访问音频设备，不开启压力。

## 离线检查

```powershell
pwsh -NoProfile -File tools/stress/Run-Stress.ps1
python -B tools/stress/test_report.py
```

可用 `-ProbePath` 指向已经构建的 flow-probe.exe，避免再次编译。标记测试覆盖 65,535 个伪随机序列位置、反相、缺失、重复和重排。

## 实机检查

先保存默认设备、偏好和音量，暂停通话及其他音源。候选核心和宿主应来自同一目录。Mixer 场景将三个独立频率发送到 Chat、Game 和 Media。三路以相同增益接入 Personal，监听同一个物理设备。Direct 只使用所选物理设备。音响调到合适音量后再开始，测试过程中保持增益不变。

```powershell
# 先准备 $package、$monitor 和一个全新的 $out 路径。
.\tools\stress\Run-Stress.ps1 -Package $package -MonitorId $monitor -OutputDir $out -Scenario Mixer -Seconds 300 -NoLoad -Live
```

- `-NoLoad` 只记录正常负载，不会产生 CPU 加压线程。满载组省略该选项，使用 `-TargetCpu 95` 至 `100`。启用加压会显著影响其他程序的响应。每组限定为 10 至 1,800 秒，独立的安全超时只用于退出测试进程。输出目录中的 STOP.txt 能提前结束本组。
- `-IsolateMonitor` 在 Mixer 场景增加 FDR Flow 进程单独的标记流，用来区分其他应用混入的声音。此选项需要支持进程回环的 Windows 版本。输出只有标记与时序，不包含录音。
- `-LogDirectory` 指向候选核心的日志目录。未指定时读取当前用户默认位置。麦克风时钟检查可另传 `-MicId`。探针只保存标记值、时序与聚合计数，不保存麦克风录音。
- read0/1/2 为三个应用输入，read3 为整机物理回环，read4 为 Personal。read5/6/7 只记录对应虚拟输出和物理麦克风的时序。物理回环会混入其他应用，共用设备上的弱标记不能直接等同于断流。对照提交帧、队列、时钟、欠载与累计缺口后再判断。
- 对照评估使用同一个探针版本。每 250 ms 核对实际 CPU 和采样间隔。低于阈值的采样窗不得记作达标。采集边缘与测量时钟可能相差一个数据包。报告的 REVIEW_REQUIRED 表示需要复核音频证据。
- `usb_isolation.py` 独立测试本地 USB/IP 端口互不阻塞。传入 native/flow-rt 单独构建的 flow_rt.dll 路径。该测试不创建系统设备，也不依赖当前安装版。
