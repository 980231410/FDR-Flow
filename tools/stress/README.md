# FDR Flow P0 调度对照

在 Windows x64 的 PowerShell 7 使用 .NET 10 SDK 和 Python 3.12。从源码根运行 `pwsh -File .\tools\stress\Run-Stress.ps1` 只编译并执行标记自检，不启动音频或负载。

## 对照组

启动程序前给本轮进程设置 FDR_SCHED_MODE。baseline 只保留旧有的 DSP 和 USB 定时线程注册。monitor 另启用物理播放的 Pro Audio。未设置时还为物理采集和麦克风镜像申请 Capture 和 Audio。FDR_SCHED_TRACE=1 启用详细计数，需让核心和设备宿主都重新启动并继承该环境。各组保持相同的跟踪选项，另做一次仅诊断开销对照。不修改系统环境变量或全局调度参数。

## 实机使用

仅在安排好实机窗口、退出原安装版并核对候选核心和宿主路径后执行。先手动设置正确路由和唯一物理监听，保护听力，暂停通话与录音。仅支持 48 kHz 双声道浮点格式。Mixer 需要 Game、Media、Chat 均开启且等增益发送至 Personal Mix，并选中该混音监听。Direct 单独选择真实物理输出。测试信号应不经其他音效、音量归一化或外部混入。测试期间不能调整增益。测试程序不会自行退出安装版或恢复人工更改的设置。

显式传入 -Live、-Package 候选目录、-MonitorId 当前物理播放设备完整 ID、-Scenario Direct 或 Mixer、-OutputDir 全新目录。默认 1800 秒、目标 95%、每 250 ms 取样。在输出目录创建 STOP.txt 中止。每轮保留原始数据。只在外接电源下运行，负载进程有独立超时。完成后人工核对 Windows 设备、路由、版本和配置。

## 结果解读

- load.jsonl 区分预热与正式计时。resources.jsonl 是独立的进程与 CPU 观察。events.jsonl 保存软件诊断。seconds.csv、report.md 和 result.json 是初步汇总。
- 数字探针使用每毫秒调整幅度的 1、2、3 kHz 序列，按左右声道分别取值，不保存音频波形。read0 到 read4 对应 Chat、Game、Media、物理播放、Personal Mix。标记分为无、低和高。低电平、混入、重采样和采样相位可能影响解码。报告按收包时间分段，需结合原始位置、标志、时间戳和声道确认，不能自动判定零断流。
- schedule 窗口记录样本数、未写入数 lost、最大 A 和最后一个样本。DSP 的 A–E 为迟到、截止、实际启动、处理完成、图版本，时间以单调时钟 ticks 表示。usb-rx 为包体等待、序号、头、体、入队前、到期时刻。usb-tx 为从排队到发送完成耗时、序号、入队前、到期、处理完成、发送开始。callback-p 为回调间隔 ms、上次请求交错样本数、可用 ms、当前请求样本、估算余量样本、实读样本。callback-m 为采集字节数及标志，callback-o 为镜像请求字节数。线程 ID 是实际观测值，NAudio 的 MMCSS 注册结果仍需系统跟踪确认。
