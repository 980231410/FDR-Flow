# FDR Flow 实时传输

`flow-rt` 面向 Windows x64。主程序和设备宿主分别静态链接本库。正式安装目录无需 `flow_rt.dll`，独立构建的 DLL 保留给传输测试。

## 构建和测试

```powershell
cargo test --locked --release --manifest-path native/flow-rt/Cargo.toml
cargo test --locked --release --manifest-path rust-engine/Cargo.toml -p flow-mix
```

可选的慢读测试只连接本机测试端口，不创建 Windows 虚拟设备。以下命令应在同一 PowerShell 进程执行，确保第二条命令能读取第一条设置的路径。

```powershell
.\scripts\Build-Transport.ps1 -Test
python -B tools/stress/usb_isolation.py "$env:FlowNativeDll"
```

## 线程与音频方向

主程序用 `Controller::create` 创建一次映射，控制侧持有可共享的 `Controller`，混音线程独占 `EngineIo`。宿主通过 `FD.Device.v1` 接受布局并校验 `Local\FD.PCM.<GUID>` 映射。13 个槽位的 v2 握手全部完成后方可使用。断开后重新握手，旧连接不得继续读写已解除绑定的缓冲区。

| 对外端口 | PCM 方向 |
| --- | --- |
| 第 1–6 个虚拟扬声器 | 应用经 USB/IP 发送给宿主，混音器读取六路独立立体声流 |
| 第 7–8 个虚拟扬声器 | 物理麦克风经处理后可选镜像。宿主应答，混音器不会把镜像读回 |
| 第 9–13 个端口，即五个虚拟麦克风 | 混音器写入五路输出，宿主按应用采集节奏读取 |

物理麦克风采集和镜像在 `rust-engine/win/src/stream.rs`。物理监听由 `wasapi/` 实现。混音时钟与音效工作线程在 `rust-engine/mix`，模型加载和算法实现在 `rust-engine/voice`。

每个 USB/IP 连接有自己的工作线程、套接字、时钟和有限的请求槽。收发使用 WSAEventSelect 和等待定时器，线程尝试加入 MMCSS 的 Pro Audio 或 Audio 任务。停止时先唤醒等待，再回收连接资源。解除绑定先撤销访问，再等活动借用归零，不能在回调中销毁端口。

## 回归与诊断

- `pcm/controller.rs` 覆盖跨进程握手、双向传输、环形队列回绕、端口隔离和释放。`pcm/queue.rs` 覆盖补包、停顿和不同步时钟。`wasapi/budget.rs` 覆盖回调相位、设备周期和播放预算。
- `arrivalUs` 和 `deliveryUs` 表示收包与交付间隔超出前一包时长的部分，包含用户态调度。`gapFrames` 是对时钟落后的折算，不能直接算作丢帧。
- `bodyUs`、`deadlineUs`、`workUs`、`sendUs` 是统计窗口内的峰值。`adjust` 和 `severe` 分别记录时钟校正和时基重建。`mmcss` 的 0、1、2 分别表示未注册、Pro Audio 和 Audio。
- 音频循环中的分配计数只覆盖被观测线程经过 Rust 全局分配器的调用。系统音频服务、驱动和第三方原生库内部分配不在其中。有关信号回环和测量限制，见[稳定性测试说明](../../tools/stress/README.md)。
