# 1.1.1 迁移对照样本

基准为 Git 标签 v1.1.1（b1c51d0）。所有数据使用独立临时目录、虚构的设备与应用名或确定性的合成信号生成，不含用户配置。原始 388 条离线引擎检查的名称见 managed-checks.txt，名称用于追踪覆盖范围，不能当作 Rust 测试通过的证明。

- defaults 和 prepare 来自 MixerState 构造函数和 StateStore.SetupState。v2 为有旧式应用分配、5 个收藏位、空发送和未选设备的旧版输入。migrated 通过原版 StateStore.Load 得出。对它应用 edits，得到 patched。
- route 使用原版 AppRouting，手动指定 game.exe 到 chat、msedge.exe 到 unassigned、obs64.exe 到 game。通配规则为 team?.exe 到 chat、audio*.exe 到 media。每项分别包含实际决策、无人工覆盖时的预测和监听软件豁免。
- matrix 枚举每个输入 i 和输出 j，先清空连接，只保留 (i,j)。行音量 85−i，发送音量 93−j，左 23+i，右 85−j。输入每帧为 [0.5, −0.3125]，连续跑两块，用第二块结尾的 5 对输出比较。
- fx 中四组各 48 块。每个交错样本 k 的值为 ((k×37+block×7) % 191−95) 乘以 0.00011 或 0.0017，按 block % 20 < 11 选择。第 14 块替换频段，第 26 块关闭，第 32 块重新打开。每块记录自动阈值和淡入边界等 12 个样本。原始公式及参数见对应 Rust 对照测试。

现有 native/flow-rt/src/pcm/recovery.csv 继续作为队列的共享对照向量。原生传输、设备宿主和 UI 保留各自的单元测试。
