<p align="center"><img src="docs/images/fd.png" width="76" alt="FDR Flow"></p>
<h1 align="center">FDR Flow</h1>
<p align="center"><strong>Windows 实时音频路由与混音工具</strong></p>
<p align="center">
  <a href="https://github.com/980231410/FDR-Flow/releases/latest"><strong>下载 Windows x64 最新发布版</strong></a>　·　
  <a href="CHANGELOG.md">更新日志</a>　·　<a href="https://github.com/980231410/FDR-Flow/issues">反馈问题</a>　·　
  <a href="https://space.bilibili.com/1715323977">作者 x2603</a>
</p>

**1.4.4** 将五路虚拟录音设备的 Windows 音量上限调整为 0 dB。100% 保留音效处理后的电平。升级后如果应用仍绑定旧设备，请重新选择对应录音输入。[查看本次更新](CHANGELOG.md)

<p align="center">
  <img src="docs/images/compact-volume.png" width="272" alt="小窗的音量与设备页，切换均衡器收藏预设">　<img src="docs/images/compact-routes.png" width="272" alt="小窗的通道路由页，8 路输入与 5 路混音">
</p>
<p align="center"><sub>1.4.1 托盘小窗 · 音量与设备、通道路由 · 使用演示数据</sub></p>

<p align="center">
  <a href="docs/images/matrix.png"><img src="docs/images/matrix.png" width="100%" alt="混音矩阵，独立控制个人监听、直播输出和语音通话"></a>
</p>

<p align="center">
  <a href="docs/images/effects.png"><img src="docs/images/effects.png" width="48%" alt="应用音效，参数均衡器、五项音效增强和智能音量"></a>　<a href="docs/images/voice.png"><img src="docs/images/voice.png" width="48%" alt="麦克风处理，人声降噪、回声消除和噪声门"></a>
</p>
<p align="center"><sub>混音矩阵（1.3.0）、应用与麦克风音效（1.4.3） · 使用演示数据</sub></p>

## 功能

| 模块 | 支持的功能 |
| :--- | :--- |
| **虚拟设备** | 14 个端点，包括 1 个应用入口、6 路应用虚拟扬声器、2 路麦克风镜像扬声器和 5 个虚拟麦克风 |
| **应用分流** | 进程级音频采集、播放中拖动切换通道、超过 1 万条内置规则、规则编辑、已安装应用筛选 |
| **混音矩阵** | 8 × 5 独立路由、逐路静音、总音量与左右声道调节、实时电平 |
| **输出与监听** | 物理设备直出、原生 WASAPI 监听、混音监听切换、Smart Switch 设备优先级与自动切换 |
| **OBS 录制** | 直接采集各通道虚拟扬声器，支持分轨录制，无需额外插件 |
| **均衡器** | 最多 31 段、六种滤波器、实际频响、单频段独听与启停、自动增益补偿、10 个可拖动收藏位、中文场景预设库（游戏、音乐、影视、人声、特殊效果）、赛睿 GG Sonar 链接及 JSON 导入、FDR Flow / FxSound 预设导入导出 |
| **八通道音效** | EQ 强度、清晰度、环境、环绕声、动态增强、低音增强、智能音量、AI 降噪（RNNoise Little / DeepFilterNet3）、噪声门（自动 / 手动阈值） |
| **麦克风处理** | Mic1、Mic2 独立镜像开关、物理麦克风切换、AEC3 回声消除与外放设备选择 |
| **延迟与缓冲** | 分通道延迟估算、分段耗时、自适应缓冲与手动设置、低延迟 / 平衡 / 稳定优先三种策略 |
| **系统集成** | Windows 默认输入输出与通信麦克风、退出恢复路由、窗口位置记忆、快速启动、托盘小窗、自定义全局快捷键、开机自启动 |

## 安装与升级

支持 Windows x64。进程级分流需要 Windows 内部版本 20348 或更高，较早系统沿用设备分流。安装包已内置 USB/IP 离线安装程序和两档降噪模型，缺少驱动时会按需安装。首次连接时，Windows 需要一些时间识别 14 个虚拟设备。升级会短暂中断混音，建议先暂停直播或录音。

[使用说明](docs/使用说明.md) · [麦克风联测记录](docs/1.2.1-麦克风调参.md) · [Rust 重构验收记录](docs/Rust重构验收.md)

## 贡献者

- [x2603](https://github.com/980231410) · 项目作者，负责产品设计、功能规划与实机测试
- [Codex](https://github.com/codex)（OpenAI 编程助手）· 协助代码实现、性能优化、测试与文档编写

## 使用许可

源码可供非商业使用、修改和分发。允许使用官方版进行直播和视频创作并获得收益。

禁止销售软件、商业集成和商业二次开发。详见[使用许可](LICENSE)。

[开发说明](DEVELOPMENT.md) · [第三方许可](licenses/)

<a href="https://slint.dev/"><img src="docs/images/MadeWithSlint.svg" alt="Made with Slint" width="100"></a>
