# FDR Flow USB/IP 用户态传输模块

仅 Windows x64。FDDeviceHost 管理设备和连接。默认由 Rust 完成 USB/IP 收发、PCM16 转换和共享队列读写。混音核心和效果器仍在托管进程。应用侧不能直接打开这个库控制 Windows 设备。

## 构建与切换

从源码根目录在已配置 Rust MSVC 和 .NET 10 的 PowerShell 中执行。

```powershell
./scripts/Build-Transport.ps1 -Test
dotnet run --project engine/tests -c Release -- --usb-offline
dotnet run --project engine/tests -c Release -- --pcm-offline
dotnet run --project engine/tests -c Release -- --perf
python -B tools/stress/usb_isolation.py $env:FlowNativeDll
```

发布脚本将 DLL 放在 Runtime。宿主按程序集所在目录查找，启动时固定后端。默认 rust-pcm-v2。设置 FDR_PCM_BACKEND=adapter 可用 Rust 传输和托管 PCM。加载或 ABI、布局检查失败时回退托管。仅对本次进程设置 FDR_USB_BACKEND=managed 可强制使用托管实现。切换前需让旧宿主正常退出，快速启动可能保留之前的进程。查看 host.log 的 backend、build、abi 和 path，不通过菜单或驱动接收模式推断实际后端。FDR_SCHED_TRACE=1 开启逐窗口指标。

## 所有权与线程

每个连接独占一个长驻工作线程。使用 WSAEventSelect 非阻塞收发与高精度等待定时器，连接间不共享时钟、队列或套接字锁。Windows 无法创建高精度定时器时使用普通可等待定时器。线程进入连接循环时请求 Pro Audio，失败再请求 Audio。每次处理最多 16 次读取、2 项到期工作和 16 次写入。13 个端口最多有 13 个等待线程。这个方案的真实开销仍需满载对照。

flow_create 复制描述符。flow_run 是唯一接单者，单次连接不复用。请求在提交 PCM 前可以取消，进入完成阶段后由发送队列保有直到最后一个字节写完。flow_bind 更新绑定代次，回调仅在当前调用期间借用 PCM。flow_stop 会唤醒等待，Dispose 等待 flow_run 返回后再释放 SafeHandle。不得在回调中销毁端口。普通槽 64 个，超长槽最多 4 个，合计在途上限 64。达到限额时仅断开本端口，宿主负责单设备恢复。

## 共享内存

混音核心创建 Local\FD.PCM.<GUID> → 宿主校验布局 → 每个已绑定端口持有独立引用 → 连接线程按代次短借用。解除绑定先撤销指针，再等借用归零，超时保留引用并报错。端口 7、8 只做镜像应答。每连接预留 64 个常规槽和 4 个大槽，避免运行中扩容，13 个连接的槽容量约 8.75 MiB。

## 诊断口径

arrivalUs 和 deliveryUs 分别是相邻完整收包、交付的间隔超出上一包时长的微秒数。它们含用户态唤醒时间。bodyUs、deadlineUs、workUs 和 sendUs 是窗口峰值。adjust、severe 是校正和重建时基次数。gapFrames 是按时钟落后量折算的帧数，不能当作实测丢帧。recoveryUs 是触发校正的请求从收齐到完成 PCM 的耗时。highWater、poolFull、canceled 和 reconfigs 是连接级统计。mmcss 的 0、1、2 分别代表未注册、Pro Audio、Audio。性能测试的 CPU 时间包含模拟收发双方，托管分配量仅计托管堆。原生 alloc/free 仅统计连接循环内的 Rust 分配器调用，排除启动、销毁和操作系统内部分配。
