# 阶段 F 应用映射实施记录（Wave F0 起步）

> 状态：F1/F2、F3 纯逻辑与协议类型、F6 帧传输纯逻辑、F8/F9 输入与三态仲裁、F4 采集策略层、F16 面板数据层 + launcher 接线与可点开面板窗口、F17 Launch 纯逻辑、F18 白名单管理、F10 窗口树合成、F11 边界状态机、F13 权限判定（含设计纠偏）、协议-状态映射表 + F15 验收脚本骨架、F3 bridge 路由接入 + 真窗口枚举 + app_list 返回真实清单、WGC WinRT interop 接通（windows 0.101 升级）、FrameArrived 回调 + staging 纹理读取、**bridge 生产进程注入 Win32 真枚举 provider（app-windows feature，本机 GUI 会话实测枚举 11 个真实窗口）**、**F6 帧传输通道运行时（独立 TCP，1000 帧回环无乱序无丢帧实测）**、**F6 帧通道端口 38118 + MSI 防火墙规则 + attach/detach 驱动帧准入（真机冒烟实测）**、**F5 帧源接通（WGC 真采集 → 帧通道，真机实测 39 帧准入 0 丢弃；含 COM 初始化与 DXGI 接口访问器两处真机纠错）**完成；F12 决策纠偏完成。硬件编码/渲染/托盘 UI/跨机通道待续。
> 日期：2026-12-07

## 已完成

### F1 · 公共类型（✅）
- `mapping/src/lib.rs` 新增 `WindowId(u64)`、`WindowInfo`、`FrameMeta`、`AppInput`。
- **架构决策：类型下沉到 `mapping`**。设计稿原写"定义在 `appstream/src/lib.rs`"，但 F2 的 `window_to_host` 在 `mapping` 且签名含 `WindowInfo`，若类型放 appstream 会造成 `mapping ↔ appstream` 循环依赖。
  解决：类型放无 Win32 依赖的纯 crate `mapping`，`appstream` 重导出。
- `Rect` 补 `Serialize`（原只有 Deserialize），使 `WindowInfo` 可 JSON 传输。

### F2 · window_to_host（✅）
- `pub fn window_to_host(&WindowInfo, nx, ny) -> (i32, i32)`：客户区归一化坐标 → A 机屏幕物理像素。
- `rect` 已是物理像素，**dpi 不参与换算**（与 `client_to_host` 同纪律，遵 C14 审计"不做 DPI 换算"）。
- 输入钳制 [0,1]，NaN 视为 0，避免非法输入把光标甩出窗口。
- 验证：`cargo test -p kvm-mapping` → 17 全过（原 12 + 新 5）。

### F3 · 窗口枚举过滤 + 协议类型（部分完成）
- `appstream/src/filter.rs`：四级过滤（隐藏/最小化/安全桌面/系统进程）+ `published.json` 白名单（大小写不敏感、非法 JSON 降级为空全量、同名 PID 消歧）。纯逻辑，零 Win32 依赖。
- `appstream/src/protocol.rs`：12 种 `AppMessage`（§2.3 七种 + §2.4.1 五种），serde `#[serde(tag="type")]`，`seq()` 统一取序号。
- **未做**：`EnumWindows` + `DwmGetWindowAttribute` 真枚举（Windows API 部分）、bridge 侧消息路由。
- 阻塞原因：bridge 目录有并发会话正在跑 D10（新增 `first_hook_seq_zero_keyup_injects_ctrl` RED 测试），为避免冲突暂不修改 bridge/src/lib.rs。待其收尾后接入。
- 验证：`cargo test -p kvm-appstream` → 12 全过。

### F12 · DPI 前置修正（决策纠偏，不改 vendor）
设计稿 F12 要求把 `vendor/rustdesk/src/main.rs:27` 的 `SetProcessDpiAwareness(2)` 改为 `SetProcessDpiAwarenessContext(...V2)`。**本轮决定不执行该改动**，理由：

1. **代码不在产物路径**：该行位于 `#[cfg(not(any(..., feature = "flutter")))]` 的 `fn main()` 内（main.rs:19），且再套 `#[cfg(all(windows, not(feature = "inline")))]`。实际交付的 RustDesk 是 Flutter 产物（feature=`flutter`），这段 CLI 分支根本不编译进产品。
2. **C15 实测反证**：`docs/baseline.md` 更新 8 记录混合 DPI 跨屏曾出现 382px 纵向跳变，最终修复是把 Windows runner manifest 的 `dpiAwareness` 从 `PerMonitorV2` 改为 `system`（`vendor/rustdesk/patches/dpi_awareness_system.patch`），GetProcessDpiAwareness 实测 = 1 (SYSTEM_DPI_AWARE)，跳变消除。改回 V2 会重新引入该 bug，违反 G1（KVM 零回归）。
3. **正确归属**：appstream 是**独立进程**，其 DPI 感知由自身入口声明，不应改 RustDesk vendor 源码。
4. **对 F8 的影响**：设计稿称"F12 必须早于 F8 混合 DPI 验收"是为避免 DPI 问题伪装成坐标 bug。C15 已把 RustDesk 侧 DPI 锁定为 system 并实测通过，该前置风险已由 C15 消解；appstream 侧 DPI 声明在 F4/F7 建 Windows 入口时一并处理（用 `SetProcessDpiAwarenessContext` V2）。

→ 结论：F12 标记为"经 C15 实测纠偏，不产生 vendor patch"。设计稿 F12 条目已过时，以本文为准。

## 关键纪律（沿用 A–G 阶段）
- 每任务先 RED 后 GREEN，本机 `cargo test` 全绿才提交。
- 业务逻辑放不依赖 Tauri/Win32 的纯模块，Win32 交互留 `#[cfg(windows)]` 薄壳。
- 不碰 RustDesk 采集/视频通道、不改 Deskflow —— G1 零回归。
- 真机行为（WGC 抓帧、输入注入、焦点仲裁）如实标注未验收，不虚报。

## 第二批（2026-12-07 02:16，appstream 12→36 测试）

约束：D10 并发会话仍在跑（bridge/src/lib.rs、injector.rs、d10-*.ps1 由另一会话写入）。本批**完全不碰 bridge 与 handoff 源码**，也不改 Cargo.lock（避免并发编译竞争）。全部新增文件在 `appstream/src/`。

### F6 · 帧传输纯逻辑（✅）
- `appstream/src/transport.rs`：帧头 36 字节（magic/window_id/seq/cw/ch/dpi/payload_len，大端），`FrameStream` 处理 TCP 粘包/半包、畸形头 resync、payload 32MiB 上限 fail-closed。
- 集成点预留：真实 socket 读写在 `#[cfg(windows)]`/运行时薄壳，本模块只做与 socket 无关的组装。

### F8/F9 · 输入链路 + 三态仲裁（✅）
- `appstream/src/arbiter.rs`：
  - `input_to_sendinput`：AppInput → `window_to_host` → `to_sendinput` → SendInput 归一化坐标；窗口 ID 不符返回 None。
  - `SessionArbiter`：Local/RemoteFull/RemoteApp 三态；焦点进出驱动 RemoteApp；KVM 热键切 RemoteFull 时**硬丢弃 appstream 输入**（设计 §4.6）；seq 去重。
  - `SessionSnapshot`：状态快照供 UI/诊断。
- 未做：Win32 物理注入（SendInput 执行）、与 handoff 修饰键释放的运行时联动（bridge 路由接入后）。

### F4 · 采集策略层（部分完成）
- `appstream/src/capture_policy.rs`：DPI 感知决策（appstream 独立进程用 V2，不改 RustDesk system）、帧率上限（min 显示器刷新率/配置，下限 1）、最小化 `SW_SHOWNOACTIVATE+HWND_BOTTOM` 策略、独占全屏 detach 降级、帧池容量。
- **未做**：WGC WinRT interop 真抓帧（IGraphicsCaptureItemInterop + D3D11 frame pool）。原因：① 需加 `windows` 0.61 依赖 → 改共享 Cargo.lock，与 D10 并发编译有竞争风险；② 本机无 dotnet，C# 原型路线排除；③ 真抓帧需 GUI 会话，宿主 GUI 通道此前报过 SDK MCP 失效。待 D10 收尾后单独接入并标注真机验收缺口。

### F16 · 面板数据层（✅ 纯逻辑）
- `appstream/src/panel.rs`：`PeerSummary`（座位·名字·地址·状态）、`MountBinding`（设备 GUID + 窗口 ID）、`PanelState`（选中对端/窗口清单/唯一挂载）：
  - 切对端换清单（R-APP-1）
  - 挂载绑定 `(dev,id)`、挂新替换当前（R-APP-2）
  - 跨端「切过去」提示**只提示不自动切**（决策④）
  - 同名窗口 PID 消歧（R-APP-2）
- 未做：Windows 托盘/列表 UI 渲染（idata 层已就绪，UI 可消费）。

### 验证
- `cargo test -p kvm-mapping -p kvm-appstream -p kvm-handoff --offline` → 80 项全绿（appstream 36 / handoff 15 / mapping 17 / bridge 12）。
- 未跑 bridge 集成测试：D10 会话仍在写 bridge，避免干扰。

## 第三批（2026-12-07 02:30，appstream 36→49 测试）

约束延续：D10 会话仍活跃（bridge/src/lib.rs 02:32 仍在写）。不碰 bridge/handoff/Cargo.lock。

### F17 · V3 快捷方式启动纯逻辑（✅）
- `appstream/src/launcher.rs`：
  - `KvmApp` 清单解析 + 校验（绝对路径/UNC、路径穿越、window_match、空字段），失败返回明确 `ManifestError`。
  - `LaunchTracker` 幂等缓存：`HashMap<seq, LaunchOutcome>`，first-write-wins，重发 seq 直接回缓存、**不再 CreateProcess**（设计 §2.4.1）；失败结果也缓存。
  - `classify_create_error`（740 → elevation_required）、`pick_main_window`（同 PID 取面积最大可见窗口，对应 GetMainWindow）、5s 超时常量。
- 未做：CreateProcess / EnumWindows 轮询 / IShellLink 桌面快捷方式（`#[cfg(windows)]` 薄壳待接入）。

### F18 · 发布白名单管理（✅ 纯逻辑）
- `appstream/src/publish.rs`：publish/unpublish（幂等、路径大小写/斜杠归一）、replace（批量去重）、to_json（稳定排序便于 diff）。对接已完成的 `filter::PublishedWhitelist`。
- 空列表退化为 V1 全量（不破坏第一版）。

### F15 · 验收清单骨架（✅）
- `docs/F-ACCEPTANCE-CHECKLIST.md`：G1–G5 + V1/V2/V3 启动 + R-APP-1/2/3 + 边界项，逐条列判定标准与前置条件。
- **只列断言点，不填假数据、不以单测冒充真机**；全部真机项未勾选，写明不勾选理由。

### 验证
- appstream 36→49 测试全过；全套 `cargo test -p kvm-mapping -p kvm-appstream -p kvm-handoff --offline` **93 项全绿**。

### F10 · 子窗口跟随窗口树合成（✅ 纯逻辑）
- `appstream/src/window_tree.rs`：`TreeWindow`（含 owner / z-order / popup 元数据）、`TreePolicy`、`ComposedTree`、`LogicalCanvas`、`TreeDiff`、`TreeError`。
- **owner 链传递闭包**：`owner_reaches_root` 逐级追溯，遇环 / 悬空 owner 判定不可达并单独排除，不牵连整棵树。支持二级以上弹窗（另存为 → 确认框）。
- **跨进程排除**：默认拒绝异进程 popup（设计 §4.1 明确第一版不做）；`include_cross_process` 可开启但需真机另行验收。
- **逻辑画布**：`union_bounds` 求屏幕物理坐标 union 包围盒，支持负坐标（副屏在左/上）；尺寸超 u32 上限 fail-closed（`CanvasOverflow`），空集返回 None。
- **命中测试**：`hit_test` 按 z 升序（EnumWindows 顺序，越小越靠前）；i64 比较避免 `w as i32` 溢出。
- **输入链路衔接**：`canvas_to_client(nx, ny)` 画布归一化 → 屏幕物理 → 命中窗口客户区归一化 → `window_to_host`；端到端测试验证输出可直接喂给 F8 `input_to_sendinput`。
- **树 diff**：`diff_tree` 输出 added/removed/moved，供采集端增删 WGC item、重建 frame pool。
- 12 项单测全过（含 popup 纳入、环保护、负坐标、溢出、z-order、跨端衔接）。
- **设计取舍记录**：设计稿 §4.1 写"无 owner 或 owner 为目标"即纳入，`TreePolicy::default().include_unowned = true` 遵循此口径；新增严格模式（仅 root 子树）供后续收敛暴露面。

### F11 · 边界状态机（✅ 纯逻辑）
- `appstream/src/boundary.rs`：`BoundaryMachine`（Active / MinimizedHeld / DetachedForFullscreen）+ `BoundaryEvent` + `BoundaryEffect`。
- 把 F4 已有的单次决策函数（`minimize_action` / `fullscreen_decision`）串成状态机：最小化 → `SW_SHOWNOACTIVATE + HWND_BOTTOM` 保持 DWM 渲染；恢复 → 撤销保持；独占全屏 → detach + 提示切 RemoteFull。
- **重入幂等**：重发 minimize 事件不重复改 z 序；detach 是终态，其余事件一律忽略，只有 `Remounted` 能回 Active（防止重发消息反复启停采集，与 handoff seq 幂等纪律一致）。
- **优先级**：独占全屏 > 最小化（从 MinimizedHeld 收到 fullscreen 直接 detach）。
- 只输出 `BoundaryEffect` 纯数据，Win32 调用留给运行时。6 项单测全过。

### F13 · 权限与 UAC 判定（✅ 纯逻辑，含设计纠偏）
- `appstream/src/permission.rs`：`IntegrityLevel`（7 级，Ord 可比较）、`WindowPermission`、`PermissionDecision::{Allow, WarnButAllow, Deny}`、`UiHint`。
- **纠偏①（方向写反）**：设计稿 F13 写「目标 IL 低于当前进程则拒绝」，但 Windows UIPI 规则是**低 IL 不能写入高 IL**，风险场景是「目标 IL **高于** 当前进程」。按 UIPI 正确方向实现。
- **纠偏②（实测推翻假设）**：设计稿 §4.5 假设「管理员窗口无法注入」，但 `docs/platform-notes.md` C17-04 真实双机实测：普通权限进程可向 High IL 记事本注入成功（优于预期）。故 IL 不足**默认 `WarnButAllow` 不硬拒**；`strict_admin_gate=true` 才 `Deny`。
- **纠偏③（安全桌面独立处理）**：UAC 弹窗 / 锁屏 WGC 抓不到（C17-05 已知限制），与 IL 无关，`secure_desktop=true` 一律 `Deny(SwitchToFullDesktop)`。
- **优先级**：安全桌面 > 跨进程弹窗 > IL 不足。跨进程弹窗 `Deny(WindowOutOfScope)`（设计 §4.1 第一版不支持）。
- **UI 文案唯一来源**：4 个 key（`SwitchToFullDesktop` / `AdminNeedsHostLaunch` / `WindowOutOfScope` / `DetachSuggestFull`）落档 `ui/STATES.md` §7，代码只返回 key 不硬编码中文。
- 8 项单测全过。真机验收（对 UAC 窗口 attach 返回明确错误）未做。

### 协议-状态映射表（✅ 纯逻辑，A 阶段收尾）
- `appstream/src/session.rs`：`ProtocolSession` 把 12 种 `AppMessage` 映射到 `ProtocolEffect`（Attach/Detach/ForwardInput/FocusEnter/FocusLeave/SwitchFull/Launch/Publish/...）+ `SessionArbiter` 三态迁移。bridge 接入时只按本表分发，避免各处置出不一致状态。
- **非法迁移 fail-closed**：未挂载就 focus/input、挂载其他窗口时 attach、重复 detach、RemoteFull 下 focus_enter 一律 `Reject` 且**零副作用**（快照不变）。
- **双 seq 水位**：协议层统一 `last_seq`（attach/detach 不经过 arbiter），focus 调 arbiter 后用其返回值判定真实迁移；RemoteFull 下 `focus_enter` 被 arbiter 拒绝时如实 `Reject`，不返回假 `FocusEnter`。
- 12 项单测全过（含拒绝零副作用、RemoteFull 丢输入、stale seq）。
- `tests/f-acceptance.ps1`：F15 验收脚本骨架，12 项断言点 + 前置检查（bridge 30 分钟内改动则 SKIP、无 launcher/appstream 运行时则 SKIP）。**ASCII-only**（Windows PowerShell 5.1 + UTF-8 无 BOM 会乱码破坏字符串）；中文文案在 `docs/F-ACCEPTANCE-CHECKLIST.md`。实测退出码 2 = SKIP，符合预期，不冒充真机通过。

### F3 bridge 路由接入（✅ 已接入，B 阶段）
- D10 会话收尾后（`2acc8f8` D59 根因修复 + D10 端到端真机通过、`e3a85c5` 文档收口）接入。
- `bridge/src/app_router.rs`：`AppRouter` 复用 `AppMessage` 12 种类型 + `ProtocolSession` 状态机；解析失败回 `app_error` 不改状态；重复 seq 回 `app_error(reason=duplicate_or_stale_seq)`。
- `bridge/src/lib.rs`：`handle_client` 在解析 `BridgeMessage` 前探测 `type` 前缀，`app_*` 消息走**独立路由早退**，用独立 seq 水位——**不推进 KVM 的 last_seq、不触发物理注入**（G1 零回归，集成测试 `app_message_does_not_advance_kvm_seq_watermark` 断言）。
- 回包遵 D59 纪律：best-effort 写入，失败不中断读取循环。
- **effect 当前只记日志**：采集端（WGC）未接入，不冒充已执行。
- 6 单测 + 4 集成测试全过；bridge 全套 33 项全绿。

### WGC WinRT interop 薄壳（✅ 两个缺口已接通并编译验证，真机抓帧未验收）
- `appstream/src/capture.rs`（纯逻辑，7 测试）：`CaptureSession` 三态机（Idle/Capturing/HeldMinimized/Stopped）、`CaptureConfig`（fps/帧池容量由策略层推导）、`CaptureError` 分类。独占全屏 → Stopped + 提示；最小化保持/恢复；非法配置零副作用。
- `appstream/src/wgc_native.rs`（`#[cfg(all(windows, feature="wgc-real"))]`，3 测试）：按 windows 0.101.0 源码逐条核实并 stable 编译验证。
- **windows-rs 升级 0.62.2 → 0.101.0**（2026-11-30，rust-version 1.85）：Cargo.lock 现存两个 windows 版本（0.62.2 属其他依赖，0.101.0 归 appstream），互不影响。
- **上一轮"两个缺口"判定的纠正**：0.62.2 其实已公开 `RoGetActivationFactory`（在 `Win32::System::WinRT`，上一轮只查了 `Win32::System::Com` 而漏判）与 `CreateDirect3D11DeviceFromDXGIDevice`（在 `Win32::System::WinRT::Direct3D11`）。升级不是解决缺口的必要条件，但按用户要求执行升级，并用新版 API 接通。
- **已接通的 interop 链**：
  1. `capture_item_for_window`：activation factory（class id `"Windows.Graphics.Capture.GraphicsCaptureItem"`，依据 windows 源码 `RuntimeName` + C++/WinRT 官方 sample + MS discussion #4193）→ `IGraphicsCaptureItemInterop::CreateForWindow`。空 HWND 在调 WinRT 前拒绝。
  2. `to_winrt_device`：`ID3D11Device` → `IDXGIDevice`（COM cast）→ `CreateDirect3D11DeviceFromDXGIDevice` → `IDirect3DDevice`（WinRT cast）。跨适配器黑屏（§4.5）仍需真机选对 LUID。
- **breaking change 已修**：0.101 的 `HWND` 内部从 `isize` 改为 `*mut c_void`，构造处已按新版改写。
- **工具链分段**：`wgc-real` feature 需 stable 1.85+；默认 1.84 路径靠 optional feature 完全不碰 windows 依赖，两条路径均验证全绿（stable 97 项 / 默认 1.84 全套 171 项）。
### FrameArrived 回调 + 纹理读取（✅ 调用链编译验证，真机抓帧未验收）
- `appstream/src/frame.rs`（纯逻辑，11 测试）：`FramePixels`（紧凑 BGRA8）、`extract_bgra_rows`（从 D3D11 Map 的带 RowPitch 内存提取紧凑行，末行无需 padding）、`FrameReadError`（InvalidPitch/Truncated/Overflow/EmptyFrame fail-closed）、`FrameQueue<T>` + `FrameDropPolicy`（DropOldest 低延迟 / DropNewest 保序）。
- `wgc_native.rs` 扩展（wgc-real 共 5 测试）：
  - `register_frame_arrived`：TypedEventHandler 闭包内 `TryGetNextFrame` → `read_frame_pixels` → `mpsc::Sender<WinResult<FramePixels>>`。`FrameArrivedRegistration` 持 token，Drop 时 best-effort `RemoveFrameArrived`（遵 D59 纪律）。
  - `read_frame_pixels`：`frame.Surface()` → `IDirect3DSurface.cast::<ID3D11Texture2D>()` → staging texture（单采样/CPU_READ）→ `CopyResource` → `Map(READ)` → `extract_bgra_rows` → `Unmap`（即使出错也 Unmap）。
  - 三处 fail-closed：① 像素格式只接受 8bit/4 字节（BGRA8/RGBA8/BGRX8 含 sRGB）；② MSAA 源（Count>1）拒绝（需 ResolveSubresource，本版不做）；③ `from_raw_parts` 长度取最小需求 `pitch*(h-1)+width*4`，不越过 Map 实际分配。
- **breaking change 已修**：0.101 的 `CPUAccessFlags` 是 `D3D11_CPU_ACCESS_FLAG` 新类型，需 `.0 as u32`。
- **未做**：编码/渲染、真机抓帧（需 GUI 会话 + 目标窗口）。本模块只保证调用链编译正确，不拿编译通过冒充真抓帧。

### F3 真窗口枚举 + app_list 真实清单（✅ 端到端验证，真机枚举未跑）
- `appstream/src/enum_windows.rs`（纯逻辑，7 测试）：`RawWindow`（hwnd/title/pid/exe/rect/dpi/visible/minimized/secure_desktop/z/owner/popup）、稳定 `WindowId`（HWND 数值，仅本机有效）、`to_candidate` → `build_window_list`（去重 → 去无标题 → 转候选 → 四级过滤 + 白名单）。
- `appstream/src/enum_windows_win.rs`（`wgc-real` feature）：按 windows 0.101 源码核实并编译验证 `EnumWindows` / `DwmGetWindowAttribute(DWMWA_EXTENDED_FRAME_BOUNDS)` / `GetWindowTextW` / `GetWindowRect` / `GetWindowLongPtrW(GWL_STYLE, GW_OWNER)` / `GetDpiForWindow` / `OpenProcess + QueryFullProcessImageNameW`。单窗口读取失败跳过（fail-safe），DWM 失败降级 GetWindowRect。
- `bridge/src/app_router.rs`：`WindowListProvider` trait（纯 trait，不把 Win32 依赖带进 bridge）+ `FnWindowListProvider`。`app_list` 有 provider 回 `app_windows`（真实清单），无 provider 回 `app_error(no_window_provider)`——**fail-closed，不返回空清单冒充"没有窗口"**。
- `bridge/src/lib.rs`：新增 `serve_with_app_provider`，既有 `serve*` 入口默认 None（零回归）。TCP 端到端测试验证 `app_list` 带 provider 回真实清单，KVM seq 水位零回归断言保留。

### launcher 接线 + 可点开入口（✅ 接线完成，真机端到端未验收）
- `launcher/src-tauri/Cargo.toml`：新增 `kvm-appstream` 依赖（默认 features，纯逻辑，不引入 windows-rs，不影响 launcher 的 stable 工具链）。
- `launcher/src-tauri/src/app_panel.rs`（7 项单测）：面板数据层。座位表 → 对端选择器（seat 0 本机 + 排序 + 真实 connected）；复用 `PanelState` 的挂载唯一性 / PID 消歧 / 跨端提示；`parse_app_reply` 只认当前 seq，非法/串包零副作用；**fail-closed**：没收到真实 `app_windows` 前 `list_state=unavailable`，`mount()` 一律拒绝，不伪造空清单或假挂载；UI 文案只返回 key（`AppListNoProvider`），中文在 `app-panel.html` 的 `COPY`。
- `launcher/src-tauri/src/app_transport.rs`（4 项单测）：launcher → bridge 的 app_* JSON-lines 传输。2s 连接 / 3s IO 超时、最多 32 行防刷屏、`nodelay`；`request_windows` / `send_and_confirm` 一律 fail-closed（对端拒绝/无清单/不可达都返回 Err）。地址由 `peer_address:38117` 拼出，空地址直接拒绝。TCP 假 bridge 单测验证真实回包读取与 `no_window_provider` 错误透传。
- `launcher/src-tauri/src/main.rs`：新增 6 个命令 —— `app_panel_open`（创建/聚焦独立面板窗口）、`app_panel_view`（纯读）、`app_panel_select_peer`（切对端先清清单防串台）、`app_panel_refresh`（真实 TCP 拉清单）、`app_panel_mount` / `app_panel_unmount`（有真实清单才发协议，失败如实报错）；面板独立 Mutex，不与看门狗/更新共享锁。
- `ui-product/index.html`：KVM 连接区新增「应用映射」次按钮（位置对应 `ui/STATES.md` §1.3 已连接态）。
- `ui-product/app-panel.html`（新文件）：独立面板页，文案严格照 `ui/STATES.md` §2 —— 对端选择器（编号·名字·地址·状态）、`{name}上的窗口` + 数量、刷新、常驻说明、挂载在别台提示、空态/离线条、挂载/✓ 已挂载按钮、取消挂载确认框（读 `no_unmount_confirm`）、页脚。所有用户输入经 HTML 转义。
- **诚实边界**：面板"可点开"= 入口与数据链路已接通；控制口 38117、帧口 38118、渲染口 38119 现均可由被控端显式开启 LAN 绑定（`--control-lan` / `--frame-lan` / `--render-lan`，由 launcher 的 `lan_control` 开关驱动，默认关闭），控制口带私网准入（公网连接直接拒绝），MSI 三条防火墙规则均限定 `localSubnet`。本机 GUI 会话点「刷新」已能拿到真实窗口（见下节生产注入）；跨机仍需在被控端开启开关并完成两机真机联调后才算验证通过，当前尚未做跨机联调，不写成"已验证跨机可用"。WGC 抓帧 / 输入注入 / 编码渲染仍未接线。
- 验证：launcher 129 项（lib 29 + 集成 100）全绿；默认四 crate 191 项全绿；`cargo check --bins` 通过。

### bridge 生产进程注入 Win32 真枚举 provider（✅ 本机 GUI 会话实测通过）
- **动机**：上一批 launcher 接线后，生产 `kvm-bridge.exe` 仍只调 `serve_with_injector` / `serve_with_seats_and_injector`，从未注入 provider，所以点「刷新」必然回 `no_window_provider`。本批补上生产注入。
- `bridge/src/window_provider.rs`（4 项单测，纯逻辑，1.84 可编译）：`FilteringWindowProvider` 把「枚举闭包 → `build_window_list` 四级过滤 + 白名单」封装成 `WindowListProvider`。每次 `list_windows()` 重新枚举（刷新有意义），空清单是真实结果（区别于 `no_window_provider` 失败）。
- `bridge/src/lib.rs`：新增 `serve_with_seats_and_app_provider`（座位表 + provider 组合入口），TCP 端到端测试验证组合下 `app_list` 回真实清单、`switch_to` 受座位表约束（G7 零回归）。
- `bridge/Cargo.toml`：新增 `app-windows` feature 透传 `kvm-appstream/wgc-real`。**默认关闭**，bridge 保持 1.84 纯逻辑编译；MSI 构建用 stable + `--features app-windows`。
- `bridge/src/native_provider.rs`（`app-windows` feature）：`production_window_provider()` 注入 `enumerate_top_level_windows`，复用 `FilteringWindowProvider`；白名单 V1 空白（全量，系统进程过滤仍生效）。
- `bridge/src/main.rs`：有/无座位表两条启动路径都在 `#[cfg(all(windows, feature="app-windows"))]` 下注入真 provider；其余情况返回 `None`（fail-closed）。
- **本机实测**：stable + `--features app-windows` 构建的 bridge，用 TCP 客户端发真实 `app_list`，在本机 GUI 会话枚举出 11 个真实窗口（WorkBuddy / Chrome / 设置等），`app_ack` + `app_windows` 回包正常。这是本批唯一一次真机 GUI 验证；跨机通道（F5/F7）未实现，真机跨端刷新仍未验收。
- 验证：默认 1.84 bridge 40 项（+5）/ 四 crate 196 项全绿；stable wgc-real appstream 116 项 / bridge 41 项全绿。

### F6 帧传输通道运行时（✅ 独立 TCP，1000 帧回环实测通过）
- **动机**：`transport.rs` 已有帧头编解码（36B magic/window_id/seq/cw/ch/dpi/payload_len）与粘包半包组装，但缺真正与 socket 打交道的薄壳；F6 是 F5 编码 / F7 渲染的前置，验收项「回环 1000 帧」可离线闭环。
- `appstream/src/frame_channel.rs`（6 项单测，纯逻辑，1.84 可编译）：
  - `send_frame`：帧头 `payload_len` 必须与实际 payload 字节数一致，否则 `InvalidInput` 且写出零字节（fail-closed）；超 `MAX_FRAME_BYTES`（32 MiB）拒绝。
  - `FrameReader<R: Read>`：包住 `FrameStream`，阻塞读直到组装出完整帧或 EOF，半包/粘包/畸形头 resync 全在内部，调用方只见完整帧。
  - `serve_connection`（单连接，测试用）与 `serve_frames`（永久 accept 循环，生产用）分层——避免测试 join 永久 accept 死锁。
- **1000 帧回环实测**：本机 TCP 回环发 1000 帧，逐帧校验 seq 连续、payload 逐字节一致，无乱序无丢帧（0.02s）。这是 F6 设计验收项。
- **诚实边界**：只是传输层，帧源（WGC 抓帧 → F5 编码）与帧汇（F7 B 端渲染）尚未接入 bridge/launcher，独立端口也未在 MSI 防火墙规则中开放；暂不能在真机上"看到画面"。
- 验证：默认 1.84 appstream 112→118 项 / 四 crate 202 项全绿；stable wgc-real appstream 116→122 项 / bridge 41 项全绿。

### F6 帧通道端口、防火墙与 attach 接线（✅ 真机冒烟通过）
- **端口**：`appstream::FRAME_PORT = 38118`（TCP），与控制通道 38117 分离——大帧不得阻塞按键消息。`frame_endpoint.rs` 有 6 项单测锁住：默认端口 38118、与控制通道不同、`host:port` 解析 fail-closed（拒端口 0 / DNS 名 / 越界端口）。
- **绑定策略**：`FrameBindMode::Loopback`（默认，`127.0.0.1:38118`）/ `Lan`（`0.0.0.0:38118`，需显式 `--frame-lan`）。CLI 另有 `--frame-bind <ip:port>`、`--no-frame`；互斥组合与非法地址在 `parse_argv` 直接报错，不静默降级。
- **对端准入**（通道当前**无鉴权**，这是硬事实）：回环绑定只认同机；LAN 绑定只认同机 + 私网/链路本地（10/8、172.16/12、192.168/16、169.254/16、IPv6 ULA/link-local），公网来源直接关连接、不读帧。`serve_frames_gated` 承担闸门，单连接读错误不再终止整条通道。
- **防火墙**：`installer/Longrel.wxs` 新增 `FirewallRule38118`（`Scope="localSubnet"`，MSI 提权写入、卸载自动回滚），规则文本与 `FRAME_PORT` 对齐；XML 已校验，两条规则（21118 / 38118）节点齐全。**未实跑 MSI 安装**。
- **attach 接线**：`bridge/src/frame_session.rs`（7 项单测）持有唯一挂载窗口；`ProtocolEffect::Attach/Detach` 落到注册表；帧通道只接受当前挂载窗口的帧，异窗/未挂载/`WindowId(0)` 一律丢弃计数。`app_attach` 前置检查帧通道状态——未启用或绑定失败回 `app_error: frame_channel_disabled` / `frame_channel_bind_failed`，**不出现"挂上却回 ack 但没画面"的假成功**。
- **诊断**：`{"type":"app_stats"}`（bridge 级只读消息，不推进协议 seq 水位）回 `frame.status/port/mounted/accepted/dropped`，F15 验收与排障都用它。
- **真机冒烟**（本批唯一真机验证，真实 `kvm-bridge.exe` + 两条真实 TCP）：启动日志 `帧通道端点 127.0.0.1:38118` → `attach(42)` 回 `app_ack`、`mounted=42` → 推 window 42 帧 `accepted=1` → 推 window 7 帧 `dropped=1` → `detach(42)` 后推帧 `dropped=2`、`mounted=null`。临时进程已停，38117/38118 均已释放。
- 验证：默认 1.84 appstream 126 / bridge lib 25 + 集成 26 项；stable wgc-real appstream 130 / bridge 26 项，全绿。
- **诚实边界**：帧源（WGC→F5 编码）与帧汇（F7 渲染）仍未接入，所以 `accepted` 只代表"准入通过并计数"，不代表 B 端看到画面。跨机真机（两台物理机 + `--frame-lan`）未跑。

### F5 帧源：WGC 采集 → 帧通道发布（✅ 真机端到端通过）
- **动机**：上一批把帧通道（端口/准入/attach）接通后，通道里没有真实数据——`accepted` 只能靠手工构造帧头验证。本批让采集端真正产出像素并推过去。
- **分层**（保持默认 1.84 可测）：
  - `appstream/src/frame_publisher.rs`（10 项单测，纯逻辑）：`FrameCodec` trait + `CodecError`；`RawBgraCodec`（直通，长度自洽校验 + 超 `MAX_FRAME_BYTES` fail-closed）；`FramePublisher`（TCP connect 带超时、写超时、`seq` 从 1 单调递增且**只在成功写出后**推进）；`publish_frames` 循环。
  - `appstream/src/wgc_publisher.rs`（wgc-real）：编排 `window_framing`(DWM 实测宽高+DPI) → D3D11 device → capture item → frame pool/session → FrameArrived → `StartCapture` → 发布线程。
  - `appstream/examples/wgc_publish.rs`：验收工具（`--example wgc_publish -- <hwnd> [秒数]`），可被 F15 脚本复用。
- **背压策略**：回调 → 发布走 `sync_channel(2)` 有界队列，满了直接丢（绝不阻塞帧池回调线程）；发布端再按"**先丢旧保新、再限速**"处理——积压只发最新一帧（计入 `dropped_stale`），间隔不足 `1/fps` 的计入 `dropped_rate`。三个丢弃原因分别计数，不混为一谈。
- **两个真机才暴露的缺陷（编译期与纯逻辑测试都发现不了）**：
  1. **COM 未初始化**：`RoGetActivationFactory` 返回 `0x800401F0 (CO_E_NOTINITIALIZED)`，报错文本"尚未调用 CoInitialize"。修法：采集入口加 `ComMtaGuard`（`CoInitializeEx(COINIT_MULTITHREADED)` + Drop 配对 `CoUninitialize`），并声明在结构体最后释放。
  2. **纹理接口取法错误**：`IDirect3DSurface::cast::<ID3D11Texture2D>()` 返回 `0x80004002 (E_NOINTERFACE)`。修法：改走 `IDirect3DDxgiInterfaceAccess::GetInterface::<ID3D11Texture2D>()`——这才是 WGC surface 取底层 D3D11 纹理的官方路径。
- **真机端到端实测**（真实 `kvm-bridge.exe` + 真实 Chrome 窗口 2560×1392）：`app_list` 拿真实 hwnd → `app_attach` → example 采集推帧。8 秒结果：采集端 `sent=38 / bytes=541,655,040 / dropped_rate=58 / 采集错误=0`；bridge 侧 `app_stats` 由 `accepted=1` 累加到 **`accepted=39`（= 1+38）、`dropped=0`**，与发送端帧数完全对上。单帧 14,254,080 B 恰为 2560×1392×4。
- **`RawBgraCodec` 不是 F5 的最终方案**（必须说清）：无压缩直通，1080p 一帧 8.29 MB、30fps ≈ 249 MB/s；实测 2560×1392 下 8 秒只成功推出 38 帧（≈4.75 fps），瓶颈是内存拷贝与带宽。它只用于把链路跑通。F5 的 NVENC/QSV 硬编码是同一 `FrameCodec` 接口下的另一个实现，调用方无需改动。
- 验证：默认 1.84 appstream 126→136 项 / 四 crate 全绿；stable wgc-real appstream 130→140 项全绿。
- **诚实边界**：帧只到 bridge 计数为止——**B 端仍看不到画面**（F7 渲染未做）；跨机（`--frame-lan` 两机）未跑；launcher 尚未把这个采集入口接到「挂载」动作上，当前仍需手动跑 example。

## 下一步（剩余硬骨头）
1. ~~bridge 路由接入~~ ✅ 已完成（见上）。D10 会话已收尾，D59 根因修复 + D10 端到端真机通过（`2acc8f8`）。
2. ~~launcher 接线 + 可点开入口~~ ✅ 已完成（见上）。~~给 `kvm-bridge.exe` 注入 `WindowListProvider`~~ ✅ 已完成（见上，本机 GUI 会话实测枚举真实窗口）。下一步：F5/F7 跨机数据通道，让控制面板能拿到对端窗口。
3. ~~F4 两个 interop 缺口~~ ✅ 已接通（windows 0.101 升级）。~~FrameArrived + 纹理读取~~ ✅ 已接通（见上）。~~F3 真枚举 + app_list 清单~~ ✅ 已端到端验证。下一步：F5/F7 编码 + 渲染，真抓帧需 GUI 会话验收。
4. ~~F6 帧传输通道运行时~~ ✅ 已完成（见上，1000 帧回环实测）。~~F6 帧通道端口/防火墙/attach 接线~~ ✅ 已完成（见上，真机冒烟通过）。~~F5 帧源（WGC→通道）~~ ✅ 已完成（见上，真机 39 帧准入 0 丢弃）。下一步：F5 硬编码（NVENC/QSV 零 B 帧，替换 `RawBgraCodec`）+ F7 B 端无边框窗口渲染——`FrameCodec` 接口已就位，只缺实现与渲染端。
5. F8/F9 运行时：SendInput 物理注入 + 与 handoff 修饰键释放联动（状态机已备）。
6. ~~F16 UI 面板窗口~~ ✅ 已接线（launcher 独立窗口 + 主窗口入口）；剩余：Windows 托盘入口。
7. F10 运行时：枚举端采集 `owner`/`z`/`popup` 元数据喂给 `compose_tree`；`diff_tree` 驱动 WGC item 增删；真机验证「另存为」对话框可点击/输入/关闭（树合成算法已备 12 项单测）。
8. F11/F13 运行时：把 `BoundaryMachine` / `evaluate_attach` 接入 attach 流程；枚举端采集 IL / secure_desktop / cross_process 属性；按 `UiHint` key 从 STATES.md 取文案显示 toast。真机验证最小化保持、全屏降级、UAC 拒绝（状态机与判定单测已备）。
