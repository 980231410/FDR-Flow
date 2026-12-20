# 1.1.1 迁移对照样本

基准为 Git 标签 v1.1.1（b1c51d0）。所有数据使用独立临时目录、虚构的设备与应用名或确定性的合成信号生成，不含用户配置。原始 388 条离线引擎检查的名称见 managed-checks.txt，名称用于追踪覆盖范围，不能当作 Rust 测试通过的证明。

- defaults 和 prepare 来自 MixerState 构造函数和 StateStore.SetupState。v2 为有旧式应用分配、5 个收藏位、空发送和未选设备的旧版输入。migrated 通过原版 StateStore.Load 得出。对它应用 edits，得到 patched。
- route 使用原版 AppRouting，手动指定 game.exe 到 chat、msedge.exe 到 unassigned、obs64.exe 到 game。通配规则为 team?.exe 到 chat、audio*.exe 到 media。每项分别包含实际决策、无人工覆盖时的预测和监听软件豁免。
- matrix 枚举每个输入 i 和输出 j，先清空连接，只保留 (i,j)。行音量 85−i，发送音量 93−j，左 23+i，右 85−j。输入每帧为 [0.5, −0.3125]，连续跑两块，用第二块结尾的 5 对输出比较。
- fx 中四组各 48 块。每个交错样本 k 的值为 ((k×37+block×7) % 191−95) 乘以 0.00011 或 0.0017，按 block % 20 < 11 选择。第 14 块替换频段，第 26 块关闭，第 32 块重新打开。每块记录自动阈值和淡入边界等 12 个样本。原始公式及参数见对应 Rust 对照测试。

现有 native/flow-rt/src/pcm/recovery.csv 继续作为队列的共享对照向量。原生传输、设备宿主和 UI 保留各自的单元测试。

## 旧检查与新覆盖范围

下表按 `managed-checks.txt` 的物理行号索引旧版检查。新测试会用一个参数化用例覆盖许多输入，多数实时路径直接使用原生实现，保留的是可比较的行为。部分映射只有实机验证，不能把旧版检查数量当成新版测试数量。

| 行号 | 原覆盖主题 | Rust 侧依据 |
| --- | --- | --- |
| 1–8 | USB/IP 归属、驱动就绪、UI 协议 | `native/device-host`、`win/src/driver.rs`、`win/src/removal.rs`、`app/tests/preview.rs`。真实移除另测 |
| 9–18 | 映射版本、PCM 清空和恢复 | `native/flow-rt/src/pcm/controller.rs` 的跨进程和回绕测试 |
| 19–30 | 调度类别与计时尾部 | `mix/src/clock.rs`、`native/flow-rt/src/usb/io.rs`、满载线程计数。原托管调度器没有逐条迁移 |
| 31–44 | 默认设备、异步确认、连接超时 | `win/tests/defaults_live.rs`、`win/tests/host_live.rs` 及宿主的设备状态机 |
| 45–79 | 输出切换、断开、过期块、通道隔离 | `mix/tests/matrix.rs`、`mix/src/lane.rs`、`app/tests/signal.rs`、`app/tests/dual.rs` |
| 80–102 | 按应用输出、双角色补偿与恢复 | `control/tests/policy.rs`、`app/tests/route_live.rs` |
| 103–122 | 主配置、备份、迁移、驱动状态 | `contracts/tests/profiles.rs`、`control/tests/store.rs` 与安装辅助检查 |
| 123–129 | 卸载状态、日志合并与恢复 | `win/src/removal.rs`、`app/src/log.rs`。系统驱动卸载不在离线回归中 |
| 130–241 | 队列、漂移、欠载、回调、传输与时钟 | `native/flow-rt/src/{pcm,wasapi,usb}`、`mix/tests/allocation.rs`、`tools/stress/usb_isolation.py` |
| 242–295 | 内置规则、应用识别、持续偏离和状态编辑 | `control/tests/{catalog,policy,protocol,store}.rs`、`win/tests/readonly.rs` |
| 296–349 | 电平、矩阵、镜像、EQ、门限 | `mix/tests/matrix.rs`、`voice/tests/eq.rs`、双麦及 UI 独立验证 |
| 350–388 | 降噪档、时延、异常切换、回声参考 | `voice/tests/reference.rs`、`voice/src/processor.rs` 和带生产资源的回归 |

`voice-digests.txt` 来自相同的 1.1.1 原生音效文件和旧版处理链。1.2.0 曾以每组 128 个双声道块比较 16 组摘要。1.2.1 改用两份官方模型，历史摘要仅用于复现 1.2.0。新模型的流式对照见 `tools/voice/export_streaming.py`，声道分离和延迟检查见 `voice/tests/reference.rs`。
