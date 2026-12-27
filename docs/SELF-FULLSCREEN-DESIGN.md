# 自研整屏远程技术方案（替代 RustDesk 作为整屏中间层）

> 状态：方案评审稿，**未开工**。用户 2026-12-08 拍板先出方案再定。
> 资产（2026-12-28）：`mapping` 的整屏映射段（`Monitor`/`VirtualDesktop`/`fit_transform`/`client_to_host`）与
> `vendor/rustdesk/patches/mapping_integration.patch` **保留不删**（取消 B 下线），P2-1~4 已修。
> 日期：2026-12-08
> 触发：对端 `192.168.0.6` 未安装 RustDesk，Longrel 手动启动时只拉起 bridge，
> 整屏远程缺少被控端；控制端 `--connect IP:21118` 报 `Failed to connect`。
> 目标：把整屏远程也迁到自研链路，去掉对 RustDesk 部署/直连开关的依赖。

## 1. 结论先行

**能做，且不是从零开始。** 应用映射已跑通的完整闭环（WGC 采集 → JPEG 编码 →
38118 上行 → 38119 下行 → FrameView 渲染 → 输入回传 → SendInput）可以直接复用到整屏，
核心改动只有一处：**把采集目标从"单个窗口 HWND"换成"整个显示器 HMONITOR"**。

边界要说清：自研方案**无法覆盖**登录界面 / UAC 安全桌面 / 独占全屏游戏，
这是所有用户态采集方案的共同限制（RustDesk 普通模式同样如此）。
音频、剪贴板、文件传输当前链路完全没有，属于新增工作量。

## 2. 现状代码盘点（查证事实，非推测）

| 层 | 现有实现 | 整屏复用评估 |
|---|---|---|
| 采集 | `wgc_native.rs: capture_item_for_window(hwnd)`，走 IGraphicsCaptureItemInterop::CreateForWindow | **需新增** `capture_item_for_monitor(hmonitor)`；`CreateForMonitor` 在 windows 0.101.0 的 `IGraphicsCaptureItemInterop` 中已确认存在 ✅ |
| 采集编排 | `wgc_publisher.rs`：按 `window_framing(hwnd)` 取尺寸、建帧池、ResizeCtl 处理尺寸变化 | 需新增按显示器取尺寸的入口（`EnumDisplaySettingsW` 已有现成调用） |
| 帧参数 | `capture.rs: CaptureConfig{width,height,monitor_hz,...}`，帧池钳 8、165Hz 实测可跑 | 可复用；整屏宽高改由显示器给出 |
| 编码传输 | `frame_publisher.rs: JpegCodec{max_width, quality}`，当前 `max_width=1280 quality=70` | 可复用；整屏需上调 `max_width`（见 §5 风险） |
| 渲染 | `frame_view.rs: FrameView/RenderConfig`，launcher 已有无边框独立窗口 + `app_frame_next` 拉帧循环 | 可复用，新增一个"整屏窗口"入口 UI |
| 输入 | `input_inject.rs: InputDelta + InjectAction`，`input_executor.rs: Win32Geometry + Win32InputSink`，坐标已是**虚拟桌面绝对坐标**（`GetSystemMetrics 76-79`） | **几乎不用改** —— 应用映射已有全屏坐标能力，这是最大红利 |
| 协议 | `protocol.rs: AppMessage` 带 `type` tag，38117 JSON-lines + seq/ack | 需新增 3-4 个消息类型（见 §4） |
| 会话 | `session.rs: ProtocolSession` 单会话（一个 mounted window） | 整屏与应用映射**并发**需评估；最小版可先做互斥 |
| 防火墙 | MSI 已放行 38117/38118/38119 | 复用，无需新增端口 |

## 3. 架构与数据流

```
被控端 A                                    控制端 B
┌─────────────────────────┐                ┌──────────────────────────┐
│ WGC CreateForMonitor    │                │ launcher                 │
│  → FramePixels(BGRA)    │                │  ├─ 整屏窗口(无边框/全屏)  │
│  → JpegCodec(q70)       │   TCP 38118    │  ├─ FrameView 拉帧+渲染    │
│  ├─(上行)───────────────┼───────────────►│  └─ 输入监听(键鼠)         │
│                         │   TCP 38119    │         │                  │
│ bridge 渲染通道 ◄───────┼────────────────┤         ▼                  │
│  → app_input JSON       │   TCP 38117    │  app_input(nx,ny,keys)    │
│  → InputDelta.diff      │◄───────────────┼─────────┘                  │
│  → SendInput(绝对坐标)  │                │                          │
└─────────────────────────┘                └──────────────────────────┘
```

**关键复用点**：整屏输入的 `nx/ny` 直接映射整个虚拟桌面，而应用映射的
`window_to_host()` 已经是"归一化 → 屏幕物理像素"，把 window rect 换成虚拟桌面 rect 即可。
`Win32Geometry::virtual_desktop_bounds()` 已在 `input_executor.rs:81` 实现，无需新写。

## 4. 改动清单（按文件，最小可用版）

### 阶段 1 · 采集端（appstream + bridge）
| 文件 | 改动 |
|---|---|
| `appstream/src/wgc_native.rs` | 新增 `capture_item_for_monitor(hmonitor: isize)`，通过 `EnumMonitors`/`GetSystemMetrics` 拿主显示器句柄，调 `interop.CreateForMonitor::<GraphicsCaptureItem>()`；带 WinResult 错误分类单测 |
| `appstream/src/enum_windows_win.rs` | 新增 `primary_monitor_size() -> (u32,u32)` 与 `monitor_hz()`，复用已有 `EnumDisplaySettingsW` |
| `appstream/src/wgc_publisher.rs` | 新增 `capture_monitor()` 入口；`ResizeCtl` 的 size 来源从 `window_framing(hwnd)` 改为显示器尺寸；保留现有冷却/重建逻辑 |
| `bridge/src/local_capture.rs` | 新增 `begin_monitor()` / `end_monitor()`；`EncodeConfig.max_width` 整屏模式从 1280 调至 1920（可配置） |
| `bridge/src/seats.rs` | 新增 `--fullscreen` 参数（或复用 `--control-lan` 同源配置） |
| `bridge/src/lib.rs` | 控制消息路由加整屏 attach/detach effect |

### 阶段 2 · 协议与会话
| 文件 | 改动 |
|---|---|
| `appstream/src/protocol.rs` | 新增 `FullAttach{monitor, seq}` / `FullDetach{seq}` / `FullFrameMeta{width,height,seq}`；沿用 `#[serde(tag="type")]` 和 seq/ack |
| `appstream/src/session.rs` | 扩展 `ProtocolEffect`：`FullAttach` / `FullDetach`；明确与现有单窗口会话的互斥规则 |
| `launcher/src-tauri/src/app_transport.rs` | 新增整屏消息构造与 `full_*` 快捷函数，带序列化契约测试 |

### 阶段 3 · launcher UI 与窗口
| 文件 | 改动 |
|---|---|
| `launcher/src-tauri/src/main.rs` | 新增命令：`full_start` / `full_stop` / `full_frame_open` / `full_frame_next` / `full_input_send`；整屏窗口用 `.decorations(false)` + 最大化铺满；复用 `enable_layered` / `set_window_opacity` |
| `ui-product/index.html` | "打开远程桌面"按钮改为调用 `full_start`（或保留 RustDesk 入口做 A/B 开关，见 §6 风险） |
| 新增 `ui-product/fullscreen.html` | 极简全屏画面 + 输入监听；右键菜单复用 `app-mapped.html` 的置顶/透明度/退出/分辨率帧率 |

### 阶段 4 · 测试与文档
- 纯逻辑单测：协议往返、seq 去重、整屏坐标换算（`nx,ny` → 虚拟桌面 → SendInput 绝对坐标）、互斥状态机。
- 真机验收：对端部署新 bridge → 主控端点"整屏远程"→ 画面出帧 → 键鼠可用 → 断线重连。
- 文档：`docs/SELF-FULLSCREEN-IMPLEMENTATION.md`（实施记录）+ 更新 `PLAN.md`。

## 5. 功能完成度与 RustDesk 逐项对比（用户关注点）

> 口径：**当前自研现状** / **本方案 A 最小版完成后** / **RustDesk 1.5.3 现状**。
> "支持"指本机实测过的自研链路能力，非设计意图。

### 5.1 A 最小版能交付的功能（占 RustDesk 常用功能约 40-50%）

| 功能 | 当前自研 | A 最小版后 | RustDesk | 差距说明 |
|---|---|---|---|---|
| 整屏画面查看 | ❌ 仅单窗口 | ✅ 主显示器 | ✅ 多屏 | A 只做主屏 |
| 键鼠控制 | ✅ 单窗口 | ✅ 全屏绝对坐标 | ✅ | 输入层几乎零改动，是最大红利 |
| 鼠标指针可见 | ❌ | ❌ | ✅ | WGC 不采指针，A 不做叠加绘制 |
| 音频转发 | ❌ | ❌ | ✅ | 你之前问过，A/B 都不含，属方案 B |
| 剪贴板同步 | ❌ | ❌ | ✅ | 未做 |
| 文件传输 | ❌ | ❌ | ✅ | 未做 |
| 多显示器切换 | ❌ | ❌ | ✅ | 留后续 |
| 登录界面 / UAC 桌面 | ❌ | ❌ | ❌（普通模式同样） | 用户态采集共同限制，非自研独有短板 |
| 独占全屏游戏 | ❌ | ❌ | ⚠️ 部分 | WGC 抓不到独占全屏 |
| 无人值守 / 永久密码 | ❌ | ❌ | ✅ | 自研走 IP 白名单 + 私网准入，无密码体系 |
| 中继 / 打洞 / 公网 | ❌ | ❌ | ✅ | 自研仅同网段 LAN，无中继；异地需先打通网络 |
| 断线自动重连 | ⚠️ 部分（映射帧循环已修） | ✅ 沿用 | ✅ | |
| 分辨率/帧率自适应 | ✅ | ✅ | ✅ | 沿用现有 `ResizeCtl`，165Hz 已实测 |
| H.264 硬件编码 | ❌ JPEG | ❌ JPEG | ✅ H.264/NVENC | 带宽效率低：1080p60 约 6-18MB/s，千兆 LAN 够、WiFi 吃紧 |
| 帧率稳定 60fps | ✅ 单窗口 | ⚠️ 待实测 | ✅ | 整屏像素量大，需真机确认 |
| 置顶/透明度/窗口操作 | ✅ | ✅ | ✅ | 沿用现有映射窗口能力 |
| 防火墙/安装集成 | ✅ MSI 三口 | ✅ 复用 | ✅ | 无需新增端口 |

### 5.2 量化差距

- **功能覆盖**：A 最小版约覆盖 RustDesk 日常使用功能的 **40-50%**（画面 + 键鼠 + 窗口操作 + 高刷）。
- **A 版不含**（RustDesk 有、A 没有）：音频、剪贴板、文件传输、多屏、光标显示、无人值守密码、公网中继打洞、H.264 硬编码。
  ⚠️ 措辞更正：这是 **A 版范围裁剪**，不是技术做不到——逐项可行性见 §5.4。
- **双方都做不到**：登录界面、UAC 安全桌面、独占全屏游戏（用户态采集共同限制）。
- **A 的相对优势**：不依赖 RustDesk 安装与 21118 直连开关（正是本次故障根因）、与现有应用映射同一套链路/端口/更新体系、代码完全自主可控。
- **B 完整版**补上音频 + 剪贴板 + 多屏 + 光标后，覆盖可提升到约 **70-80%**。

### 5.3 选型建议（基于差距）

1. 如果目标只是**同网段 LAN 内整屏控制**：A 足够，性价比最高，且彻底解决本次"对端没装 RustDesk"的部署痛点。
2. 如果需要**异地/公网、音频、无人值守**：自研补齐成本很高（相当于重写 RustDesk 的网络层），建议保留 RustDesk 作为该场景入口，或直接用成熟方案。
3. 推荐形态：**双入口并存** —— LAN 场景走自研整屏（免部署 RustDesk），公网/全功能场景仍走 RustDesk。这比"完全替换"风险低得多。

### 5.4 逐项自研可行性评估（用户问：这 8 项能不能自研加上）

> **总答：技术上全部能加，没有一项需要外部黑盒。** 差别只在成本、风险、基础设施依赖。
> 口径：✅ 已核实可行 / ⚠️ 可行但有明显代价 / 🔴 能做但不建议（投入产出失衡）。
> 工作量为**粗估开发日**（含单测，不含真机多轮验证），标注"推断"，非承诺。

| 功能 | 可行性 | 技术路径（查证部分已核对源码/依赖） | 新增依赖 | 工作量(推断) | 主要风险 |
|---|---|---|---|---|---|
| **无人值守密码** | ✅ | `AppConfig` 加密码字段；38117 控制消息加 `auth{hash}`；用现有 `sha2` 校验，不明文落盘 | 无 | 0.5–1 天 | 低；需防重放/暴力尝试 |
| **多显示器切换** | ✅ | `EnumDisplayMonitors` + `CreateForMonitor`（windows 0.101 已确认 API 存在、GDI feature 已启用）；输入已是虚拟桌面坐标，切换只需重建采集会话 | 无 | 1–3 天 | DPI 缩放、副屏分辨率差异 |
| **可见鼠标指针** | ✅ | WGC 默认不采指针；`GetCursorInfo` 拿图标+位置，作为独立小图层叠加到渲染端 canvas，不污染 JPEG 帧 | windows-sys 已有 | 1 天 | 动态光标/动画帧、坐标 DPI 对齐 |
| **剪贴板同步** | ✅ | `AddClipboardFormatListener` 监听 + `GetClipboardData`/`SetClipboardData`；走 38117 新增消息；文本/图片/文件列表分级支持 | windows-sys 已有 | 1–2 天(文本)/3–4 天(含图片) | 防 A→B→A 循环同步标记 |
| **文件传输** | ⚠️ | 独立 TCP 端口或复用控制通道；分块 + SHA256 校验 + 断点续传 + 进度回传 | 无（reqwest 已有） | 2–4 天(基础)/1–2 周(完整) | 大文件内存控制、权限与进度 UI |
| **音频转发** | ⚠️ | Win10 2004+ application loopback 按 PID 捕获 → Opus 编码 → UDP 新端口 + jitter buffer → 主控端播放；需定"被控端是否静音"策略 | opus + 音频播放 crate（新增） | 3–5 天 | **最高工程风险**：按 PID 捕获 API 复杂、音画同步、回声/延迟 |
| **H.264 硬编码** | ⚠️ | Media Foundation H.264 encoder（windows crate 加 `Win32_Media_MediaFoundation`）或 NVENC/QSV；解码端用 Webview `<video>` 原生 H.264 | windows feature 扩展 / 或 ffmpeg 绑定 | 3–7 天 | MF 管线复杂、NVENC 依赖独显、编码延迟；带宽收益大（6–18MB/s → 约 1–2MB/s） |
| **公网中继打洞** | 🔴 | 需信令服务器交换端点 + STUN/TURN 中继 + UDP hole punching + DTLS 加密；公网服务器须自建/租用，有持续带宽成本 | 服务器基础设施 | 2–4 周起 + 持续运维 | **不是写代码问题，是基础设施问题**；基本等于重写 RustDesk 网络层 |

**分档建议（按投入产出）**：

- **第一档 · 强烈建议做**（合计约 4–7 天，覆盖度 40–50% → 70%）：无人值守密码、多显示器、可见指针、剪贴板。全部✅、无新基础设施、无新 crate，风险最低。
- **第二档 · 值得做**（各 2–7 天，覆盖度 → 85–90%）：文件传输、音频转发、H.264 硬编码。其中音频风险最高，建议单独一个迭代、先做"系统混音"简化版再上按应用捕获。
- **第三档 · 不建议自研**：公网中继打洞。异地场景用成熟组网工具（Tailscale/ZeroTier 等）或保留 RustDesk 入口即可，自研打洞的服务器成本和维护风险远超收益。

**仍然做不到（与自研无关）**：登录界面 / UAC 安全桌面 / 独占全屏游戏——RustDesk 普通模式同样抓不到，属用户态采集的共同天花板，不是补齐上面 8 项能解决的。

## 6. 工作量与风险

| 项 | 评估 |
|---|---|
| 最小可用版工作量 | 约 4 个阶段、15+ 文件改动；按现有节奏需多轮构建 + 真机验证，**不是一次提交能收口** |
| 画面带宽 | 整屏 1920×1080 JPEG(q70) 单帧约 100-300KB，60fps ≈ 6-18 MB/s；千兆 LAN 够用，WiFi 需下调 max_width/fps |
| 高刷 | 采集端已验证 165Hz 可跑；整屏像素量大，需实测确认 60fps 稳定 |
| 鼠标指针 | WGC 默认不含光标，整屏远程需自己绘制或叠加（最小版可暂时接受"看不到本地指针"） |
| 多显示器 | 最小版只做主显示器；切换副屏留后续 |
| 安全桌面 / 登录界面 | **做不到**，用户态采集共同限制 |
| 音频 | 方案 B 才做（见下） |
| 与 RustDesk 共存 | 两套整屏链路并存时需明确入口，避免用户混淆；建议先做 A/B 开关 |

## 7. 可选范围（按 §5.4 分档细化）

- **A 最小版**（阶段 1-4）：看画面 + 键鼠控制，覆盖 40–50%。
- **A+ 第一档**：A + 无人值守密码 + 多显示器 + 可见指针 + 剪贴板，覆盖约 70%，约 4–7 天，风险最低。
- **B 完整版**：A+ + 文件传输 + 音频转发 + H.264 硬编码，覆盖约 85–90%。
- **公网能力**：不建议自研，走 Tailscale/ZeroTier 或保留 RustDesk 入口。

## 8. 待用户拍板

1. 走 A / A+ / B 哪一档？（§5.4 有逐项成本与风险）
2. 整屏入口是否保留 RustDesk 作为备用（A/B 开关），还是完全替换？
3. 对端 bridge 的部署方式（MSI / 手动覆盖 exe）是否沿用现有流程？
4. 若走 B：音频先做"系统混音简化版"还是直接上"按 PID 应用捕获"？
