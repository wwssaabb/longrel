# 应用映射叠加设计（KVM 整屏 + RemoteApp 双模式）

> 目标：在**不削弱现有 KVM 整屏能力**的前提下，新增「把 A 机应用窗口映射到 B 机桌面」的模式。
> 两种模式共存，由统一的输入仲裁层决定键鼠去向。
> 状态：设计稿（2026-12-06），未进入实施。所有关键技术事实已核实，来源见文末。
> **多对端扩展**：UI 最终稿（v0.5）已把应用面板扩展为「按座位号选择对端」，挂载绑定 `(dev,id)`，跨端有「切过去」提示。对应需求 R-APP-1/2/3 与后端缺口 B4/B5（建议任务 F19/F20）登记在 `docs/UI-DRIVEN-REQUIREMENTS.md`。本文下述 F1–F18 为单对端基线，多对端为其上的增量，**待拍板后实施**。

---

## 0. 目标与非目标

### 0.1 目标

| 编号 | 目标 | 验收含义 |
|---|---|---|
| G1 | 现有 KVM 功能零回归 | C15/D10 验收结果不因本功能变化 |
| G2 | A 机指定应用的窗口出现在 B 机桌面，可交互 | 点击/键盘作用于 A 的窗口，B 本机应用不受影响 |
| G3 | 焦点即切换 | 焦点在映射窗口 → 输入去 A；焦点在 B 其他窗口 → 本地处理，无需热键 |
| G4 | 与 KVM 热键共存 | 热键切到整屏时应用映射暂停，切回时恢复 |
| G5 | 被遮挡仍可见 | A 机上被其他窗口盖住，B 机画面不受影响 |

### 0.2 非目标（第一版明确不做）

- 音频重定向（A 的应用声音在 B 播放）
- 多窗口同时映射（第一版单窗口）
- 剪贴板/文件传输的窗口级增强（沿用 RustDesk 现有）
- 跨系统（macOS / Linux）映射，第一版仅 Windows ↔ Windows
- UAC / 锁屏安全桌面内的窗口（系统限制，见 §4.5）
- 文件扩展名关联启动（双击 .docx 用 A 的 Word 打开）——V4，见 §2.4 阶段说明
- Web 门户发布（RemoteApp 的 TS Web Access 等价物）——需要服务端，超出本机双机范围

---

## 1. 双模式架构

### 1.1 模式定义

在 `handoff` 的 `Owner` 之上引入**会话模式**，形成三态：

```
Local ──── 热键 ───▶ RemoteFull ──── 热键 ───▶ Local
  │                      │
  │ 焦点进入映射窗口      │ 焦点离开映射窗口
  ▼                      ▼
RemoteApp ◀──────────────┘
```

| 模式 | 输入去向 | 画面来源 | 触发方式 |
|---|---|---|---|
| `Local` | B 本机 | B 桌面 | 默认 / KVM 热键切回 |
| `RemoteFull` | A 整屏 | RustDesk 视频通道 | KVM 热键 |
| `RemoteApp` | A 的指定窗口 | **appstream 独立通道** | 焦点进入映射窗口 |

**关键设计**：`RemoteApp` 是 `Local` 的子态——B 桌面始终可见可用，只有一个窗口是"通往 A 的窗口"。这与 `RemoteFull`（整屏被 A 占据）语义完全不同，必须在状态机上区分。

### 1.2 两种模式共存的架构

```
┌──────────────────────── B 机（控制端）────────────────────────┐
│                                                                │
│  B 桌面                                                        │
│  ┌──────────────┐  ┌────────────────────┐  ┌──────────────┐  │
│  │ B 本机应用    │  │ 映射窗口 (透明渲染)  │  │ RustDesk 全屏 │  │
│  │              │  │  ┌──────────────┐  │  │   (RemoteFull)│  │
│  │              │  │  │ A 的应用画面  │  │  │              │  │
│  │              │  │  └──────────────┘  │  │              │  │
│  └──────────────┘  └─────────┬──────────┘  └──────┬───────┘  │
│                              │ 焦点事件              │         │
│                    ┌─────────▼──────────┐          │         │
│                    │  arbiter (焦点仲裁) │◀─────────┘         │
│                    │  扩展自 handoff    │   KVM 热键           │
│                    └─────────┬──────────┘                     │
│                              │                                │
│         ┌────────────────────┼────────────────────┐           │
│         ▼                    ▼                    ▼           │
│   appstream 输入通道   RustDesk 输入通道     本地输入           │
└─────────┼────────────────────┼────────────────────┼───────────┘
          │                    │                    │
          │ 窗口帧 + 输入事件   │ 整屏帧 + 输入事件   │
┌─────────▼────────────────────▼────────────────────▼───────────┐
│                              A 机（应用宿主）                   │
│  ┌────────────────────┐   ┌──────────────────────────────┐   │
│  │ appstream 采集端    │   │ RustDesk 服务端（保持不变）   │   │
│  │  WGC → D3D11 → 编码 │   │  DXGI Desktop Duplication    │   │
│  │  SendInput 注入     │   │  enigo 注入                  │   │
│  └─────────┬──────────┘   └──────────────────────────────┘   │
│            │                                                  │
│            ▼                                                  │
│  ┌────────────────────┐                                       │
│  │ A 的目标应用 (HWND) │  ← 多一个"透明窗口"在 A 桌面最底层     │
│  └────────────────────┘                                       │
└────────────────────────────────────────────────────────────────┘
```

**为什么独立通道而不是改 RustDesk 视频通道**：

| 维度 | 改 RustDesk 视频通道 | 独立 appstream 通道（推荐） |
|---|---|---|
| 采集 API | RustDesk 绑死 DXGI Desktop Duplication，要改成 WGC 等于重写 `display_service.rs` | WGC 独立实现，互不干扰 |
| 回归风险 | 高——C14 已证明现有链路复杂，插入易冲突 | 低——只新增，不修改现有 |
| 开发量 | 前期少，调试多 | 前期多，边界清晰 |
| 模式共存 | 需要在同一会话里切换采集源 | 天然共存，两条通道并行 |

结论：**appstream 作为独立模块，只复用 `handoff`/`bridge` 做仲裁，不碰 RustDesk 的采集与视频通道。** 这也符合 C14 的教训——不要在有复杂既有链路的地方插入新逻辑。

---

## 2. 应用映射数据链路

### 2.1 画面流（A → B）

```
A: EnumWindows 选目标 HWND
   ↓ IGraphicsCaptureItemInterop::CreateForWindow(hwnd)   [Win10 1903+]
GraphicsCaptureItem
   ↓ Direct3D11CaptureFramePool (帧留在 GPU)
D3D11 Texture
   ↓ NVENC / QSV 硬件编码（复用 B4 验证结论）
H.264 包 + FrameMeta { window_id, cx, cy, cw, ch, dpi, seq }
   ↓ 独立 TCP/UDP 通道
B: 解码 → D3D11/GDI 渲染到无边框窗口
```

**关键参数**（基于已核实事实）：
- `IsCursorCaptureEnabled = false` —— 光标由 B 端本地绘制，避免双重光标和光标延迟
- `IsBorderRequired = false` —— 去 Win10 黄色采集边框（Win11 原生支持；需 `GraphicsCaptureAccess.RequestAccessAsync(Borderless)`）
- 帧率上限 = 目标窗口所在显示器刷新率（WGC 跟 DWM 合成，**不是**应用渲染帧率）
- 最小化窗口停止绘制 → 用 `SW_SHOWNOACTIVATE` + `HWND_BOTTOM` 技巧保持渲染但不可见（见 §4.3）

### 2.2 输入流（B → A）

```
B: 映射窗口客户区坐标 (lx, ly)
   ↓ 归一化 (lx/W, ly/H)
AppInput { window_id, nx, ny, buttons, keys, seq }
   ↓ bridge IPC（扩展消息类型）
A: 查 WindowInfo → 客户区像素 (cx + nx*cw, cy + ny*ch)
   ↓ ClientToScreen(hwnd, ...) → 屏幕坐标
   ↓ SetForegroundWindow(hwnd)  [焦点仲裁]
   ↓ to_sendinput(bounds, sx, sy) → 0..=65535
SendInput (MOUSEEVENTF_ABSOLUTE | VIRTUALDESK)
```

**为什么用 `SendInput` 而不是 `SendMessage`**：`SendMessage` 不经过系统输入队列，很多应用（尤其游戏、Chromium 内核）不响应；`SendInput` 产生真实输入，能触发焦点、Z-order、悬停等副作用，这与 RemoteApp 语义一致。

**坐标换算复用现有 `mapping` crate**：`to_sendinput()` 已实现物理像素 → 0..=65535 归一化（C16），直接复用；新增的只是「窗口客户区 → 虚拟桌面物理像素」这一步，它是 `client_to_host` 的变体。

### 2.3 控制消息（复用 bridge）

扩展 `docs/ipc-protocol.md`，新增消息类型：

| 方向 | 类型 | 载荷 | 说明 |
|---|---|---|---|
| B → A | `app_list` | — | 请求枚举 A 可映射窗口 |
| A → B | `app_windows` | `windows: [{id, title, pid, cx, cy, cw, ch}]` | 窗口清单 |
| B → A | `app_attach` | `window_id` | 开始捕获指定窗口 |
| B → A | `app_detach` | `window_id` | 停止捕获 |
| B → A | `app_input` | `window_id, nx, ny, buttons, keys, seq` | 输入事件 |
| A → B | `app_frame_meta` | `window_id, cw, ch, dpi, seq` | 布局变化通知 |
| B → A | `app_focus` | `window_id, focused: bool` | 焦点进出（驱动 arbiter） |

**沿用现有协议约束**：所有消息带 `seq`，接收方回 ack，200ms 重发一次，`handoff::switch(seq)` 的幂等机制保护 `app_attach/detach`（避免重发导致反复启停捕获）。

### 2.4 映射启动交互：用户到底点什么

这是 §2.3 的控制面缺口——协议只定义了"怎么发消息"，没定义"谁在什么时候发"。先破题：**"映射启动"有两个完全不同的语义，必须分开设计**：

| 语义 | 用户意图 | 触发方 | 链路 |
|---|---|---|---|
| **Attach** | A 上的应用已经开着，我要在 B 上用它 | B 机用户 | `app_list` → 点选 → `app_attach` |
| **Launch** | 我在 B 上，想打开 A 上的某个应用 | B 机用户 | 点图标 → `app_launch` → A 启动进程 → 自动 `app_attach` |

微软 RemoteApp 的四种发布/启动方式（RDP 文件双击、MSI 桌面图标、文件扩展名关联、Web 门户链接）本质都属于 **Launch**——先由管理员"发布"，用户再点图标。我们没有 RDS 的发布基础设施，所以自己定，分三阶段：

#### 阶段 V1 · B 机应用面板（对应 Attach，第一版必做）

这是最快能用的路径，直接复用 F3 的 `app_list`：

```
B 机托盘图标 / 快捷键 Ctrl+Alt+M
   ↓ 唤出「远程应用」面板
面板显示 A 机当前可映射窗口列表（图标 + 标题 + 进程名）
   ↓ 用户点选某个窗口
B 发 app_attach(window_id, seq)
   ↓
A 回 app_attached + frame_meta → B 创建映射窗口并渲染
   ↓
用户关闭映射窗口 → app_detach
```

**关键设计——过滤规则**：A 机可能有几十个窗口，不能全倒给用户。第一版按此顺序过滤：

1. 只列 `IsWindowVisible` 且非最小化的顶层窗口
2. 排除系统进程（explorer / dwm / svchost / csrss / SearchHost 等）
3. 排除 UAC / 安全桌面窗口（WGC 本来就抓不到，见 §4.5）
4. 可选白名单：`A:~/.kvm/published.json` 列出允许映射的 exe 路径，配置后只显示白名单内的窗口

**同名窗口消歧**：多个 Chrome 窗口标题相同时，显示 `标题 (PID 1234)` 并在面板里用序号区分。

#### 阶段 V2 · A 机托盘"发布"（可选，对应白名单管理）

A 机托盘图标 → 右键「发布应用到 B」→ 勾选当前窗口 → 写入 `published.json` → B 机面板只显示已发布项。

价值：A 机控制暴露面，符合 RemoteApp 的"发布"语义。若第一版用 V1 的全量列表，V2 可跳过。

#### 阶段 V3 · B 机快捷方式启动（对应 Launch，RemoteApp 体验）

这是你真正想要的"点图标就用"体验：

```
B 机桌面 / 开始菜单图标（.kvmapp 快捷方式）
   ↓ 双击
B 发 app_launch(exe_path, args, seq)
   ↓
A: CreateProcess(exe_path, args) → 拿 PID
   ↓ 轮询 EnumWindows 找该 PID 的主窗口（超时 5s）
   ↓ 找到后自动 app_attach(window_id)
A 回 app_launched(window_id, seq)
   ↓
B 创建映射窗口并渲染 —— 用户感觉像本地应用
```

**.kvmapp 文件格式**（JSON，纯文本，可手工编辑）：
```json
{
  "name": "A 机的 Word",
  "exe": "C:\\Program Files\\Microsoft Office\\root\\Office16\\WINWORD.EXE",
  "args": "",
  "icon": "C:\\Icons\\word.ico",
  "window_match": "main"
}
```

`icon` 是 B 机本地图标路径——不传输 A 机图标，避免额外协议。这与微软 `RemoteApplicationIcon` 的做法一致（图标放在客户端，RDP 文件只引用路径）。

**必须在 B 机生成快捷方式**：提供 `kvmapp add <name> <exe>` CLI，生成 `.kvmapp` 文件并调用 `IShellLink` 在桌面创建快捷方式。

#### 2.4.1 新增协议消息

| 方向 | 类型 | 载荷 | 说明 |
|---|---|---|---|
| B → A | `app_launch` | `exe, args, seq` | 请求 A 机启动应用并自动挂载 |
| A → B | `app_launched` | `window_id, pid, seq` | 启动成功并已 attach |
| A → B | `app_launch_failed` | `reason, seq` | exe 不存在 / 权限不足 / 超时 |
| B → A | `app_published` | `exes: [path]` | 更新白名单（V2） |

**幂等保护**：`app_launch` 必须带 seq——重发时若 A 机已启动该进程，回 `app_launched` 但**不再 CreateProcess**，否则双击一次会开两个应用。A 端维护 `HashMap<seq, window_id>` 缓存。

#### 2.4.2 失败路径

| 场景 | A 端行为 | B 端表现 |
|---|---|---|
| exe 路径不存在 | 回 `app_launch_failed(reason=not_found)` | 面板提示"应用不存在" |
| 应用需 UAC 提权 | CreateProcess 返回错误 740 | 提示"需管理员权限，请在 A 机启动后从面板挂载" |
| 5s 内窗口未出现 | 回 `app_launch_failed(reason=timeout)` | 提示"启动超时" |
| 应用开了多个窗口 | 只 attach 主窗口（`GetMainWindow`） | 其余窗口需从面板单独挂载 |

---

## 3. 与现有模块的复用与改造

| 模块 | 现状 | 本设计如何使用 | 改动量 |
|---|---|---|---|
| `handoff` | Owner 二态、seq 幂等、修饰键释放、剪贴板归属 | 扩展为三态模式；`on_switch_with_modifiers` 增加 `RemoteApp` 分支；焦点切换复用修饰键释放逻辑 | 中（新增模式枚举 + 2 个方法） |
| `bridge` | TCP JSON lines、跨连接共享状态、TCP_NODELAY | 新增 7 种消息类型的路由；`app_input` 走独立高优先路径 | 中 |
| `mapping` | `client_to_host`、`to_sendinput`、`monitor_at` | 新增 `window_to_host`（客户区 → 屏幕坐标）；复用 `to_sendinput` | 小（1 个新函数） |
| RustDesk | 已编译通过，整屏 KVM 链路 | **不改**，G1 零回归 | 无 |
| Deskflow | D9 patch 已就绪 | **不改**，热键仍走原有路径 | 无 |
| B4 硬件编码验证 | 已确认 hwcodec 路径 | 采集端直接复用 NVENC/QSV 配置 | 小 |

**新增模块**：`appstream`（Rust crate），内部划四个文件：

```
appstream/
  Cargo.toml
  src/
    lib.rs        # 公共类型：WindowId, WindowInfo, AppInput, FrameMeta
    capture.rs    # WGC 采集（#[cfg(windows)]）
    encode.rs     # 硬件编码封装
    transport.rs  # 帧传输 + 输入接收
    arbiter.rs    # 焦点仲裁，调用 handoff
```

**依赖**：`windows` crate（features: `Win32_Foundation`, `Win32_UI_WindowsAndMessaging`, `Win32_Graphics_Dwm`, `Win32_Graphics_Direct3D11`, `Win32_Graphics_Dxgi`, `Graphics_Capture`, `Graphics_Capture_Interop`）。RustDesk 已引入该 crate，可复用其版本锁。

---

## 4. 关键技术难点与对策

### 4.1 弹出窗口 / 子窗口跟随（最大难点）

**问题**：应用点开「另存为」对话框、下拉菜单、二级窗口，都是新 HWND。第一版只捕获主窗口，用户会看到对话框"消失在 A 的后台"——这是 RemoteApp 最经典的坑。

**对策（分阶段）**：
- 第一版：捕获**窗口树**——`EnumWindows` 找出目标 HWND 的同进程、可见、无 owner 或 owner 为目标的所有顶层窗口，把它们合成一张"逻辑画布"（按屏幕坐标摆放）。下拉菜单通常是 popup 且无 caption，也纳入。
- 第二版：动态监听 `EVENT_OBJECT_CREATE` / `EVENT_OBJECT_SHOW`（WinEvent Hook），新窗口出现时自动加入捕获。
- 明确不支持：跨进程弹窗（如系统文件对话框由 explorer 宿主）——第一版提示用户"该窗口不在映射范围"。

### 4.2 输入坐标换算与 DPI

**问题**：混合 DPI 下，B 窗口逻辑像素、A 窗口客户区物理像素、A 虚拟桌面坐标三者可能不同。

**对策**：
- A 进程声明 `Per-Monitor DPI Aware V2`（C17 已记录 `main.rs:27` 当前用的是旧 API，需修正——这是**前置项**）
- `WindowInfo` 携带 `dpi`，B 端按 dpi 换算显示尺寸
- 不使用 RustDesk 的 `useDisplayScale` 路径（Windows 下 `scale` 恒为 1.0，已在 C14 审计确认）

### 4.3 最小化窗口

**问题**：WGC 对最小化窗口通常返回黑帧或无更新。

**对策**：A 端 `attach` 时若目标已最小化，执行：
```
ShowWindow(hwnd, SW_SHOWNOACTIVATE)
SetWindowPos(hwnd, HWND_BOTTOM, 0,0,0,0, SWP_NOSIZE|SWP_NOMOVE|SWP_NOACTIVATE)
```
效果：窗口在 A 上"看起来收起了"，但 DWM 继续渲染，WGC 可捕获，且不抢焦点。

### 4.4 独占全屏

**问题**：独占全屏绕过 DWM，WGC 抓不到。

**对策**：检测到目标进入独占全屏 → 自动 `app_detach` 并提示用户切 `RemoteFull` 模式。这是 KVM 与应用映射互补的典型场景，正好验证 G4。

### 4.5 安全边界与权限

| 场景 | 现象 | 对策 |
|---|---|---|
| UAC 弹窗 | 运行在 integrity level 低的进程抓不到 | 与 C17 已记录的限制一致，明确不支持，UI 提示切 RemoteFull |
| A 窗口以管理员运行 | 普通权限进程无法注入 | A 端 appstream 进程需以管理员启动（安装时提权） |
| RDP/VM 环境 | DXGI Desktop Duplication 常失败；WGC 更稳 | 采集用 WGC 正好规避；测试环境已有 VM（见 `test-environment-setup.md`） |
| 跨显卡（独显渲染 + 核显采集） | 跨适配器拷贝可能黑屏 | 采集设备创建在目标窗口所在适配器上 |

### 4.6 焦点仲裁与修饰键残留

复用 `handoff::on_switch_with_modifiers(seq)`：焦点从映射窗口切走时，先释放 ctrl/alt/shift/win/鼠标键，再切模式。这与 D3/D4 是同一个问题，代码可直接复用，无需重写。

**仲裁规则**（写入 `docs/ipc-protocol.md`）：
1. KVM 热键优先级最高——任何时候按下立即切 `RemoteFull`，暂停 appstream 输入。
2. 焦点次之——焦点在映射窗口时输入去 A，否则本地。
3. `RemoteFull` 下 appstream 输入一律丢弃（避免双路注入）。

---

## 5. 任务拆解（阶段 F）

> 沿用项目 TDD 纪律：先 RED 后 GREEN。每个任务含精确路径、验证命令、依赖。
> 优先级：P0 = 阻断后续；P1 = 核心功能；P2 = 体验与边界。

### Wave F0：采集与编码（可并行于现有 C15/D10 收尾）

**F1 · 定义公共类型与失败测试** `appstream/Cargo.toml`、`appstream/src/lib.rs`
- 定义 `WindowId(u64)`、`WindowInfo { id, title, pid, rect, dpi }`、`FrameMeta`、`AppInput`
- 测试：`window_to_host` 的客户区换算（含 DPI=144 场景）
- 验证：`cd appstream && cargo test` 失败（RED）
- 优先级 P0 · 依赖：无 · 产出：类型骨架 + 失败测试

**F2 · 实现 window_to_host 并转绿** `mapping/src/lib.rs`
- 新增 `pub fn window_to_host(info: &WindowInfo, nx: f64, ny: f64) -> (i32, i32)`
- 验证：`cargo test -p kvm-mapping` 全绿（GREEN）
- 优先级 P0 · 依赖：F1 · 验收：DPI 96/144 两组用例通过，边界钳制正确

**F3 · 窗口枚举与清单协议** `appstream/src/capture.rs`、`bridge/src/lib.rs`
- `EnumWindows` + `DwmGetWindowAttribute(DWMWA_EXTENDED_FRAME_BOUNDS)` 枚举可见顶层窗口
- 按 §2.4 V1 的四级过滤规则排除系统进程/隐藏窗口/安全桌面；支持 `published.json` 白名单
- bridge 新增 `app_list` / `app_windows` 消息路由
- 验证：`cargo test -p kvm-bridge app_list` 通过；`nc` 替代用 `bridge/tests/smoke.rs` 集成测试
- 优先级 P0 · 依赖：F1 · 验收：返回窗口含标题/进程/PID/矩形；系统进程被过滤；白名单生效

**F4 · WGC 采集骨架（Windows）** `appstream/src/capture.rs`
- `IGraphicsCaptureItemInterop::CreateForWindow` + `Direct3D11CaptureFramePool`
- `IsCursorCaptureEnabled=false`、`IsBorderRequired=false`
- 验证：`#[cfg(windows)] cargo test -p kvm-appstream -- --nocapture` 能拿到 ≥2 帧；最小化为 `SW_SHOWNOACTIVATE` 后仍有帧
- 优先级 P0 · 依赖：F3 · 验收：连续 100 帧无崩溃，被遮挡窗口帧内容正确

**F5 · 硬件编码接入** `appstream/src/encode.rs`
- 复用 B4 的 NVENC/QSV 配置，零 B 帧、latency-free preset
- 验证：`cargo test -p kvm-appstream encode` 通过；单帧编码耗时 ≤ 3ms（RTX 4060 实测）
- 优先级 P1 · 依赖：F4 · 验收：编码延迟基线写入 `docs/baseline.md`

**F6 · 帧传输通道** `appstream/src/transport.rs`
- 独立 TCP 通道（先 TCP 后 UDP），帧头带 `window_id + seq + cw + ch + dpi`
- 验证：回环测试 1000 帧无乱序、无丢帧
- 优先级 P1 · 依赖：F4 · 验收：吞吐 ≥ 60fps@1080p（本机回环）

### Wave F1：显示端与输入（并行于 F0 后半段）

**F7 · B 端映射窗口渲染** `appstream/src/render.rs`
- 无边框透明窗口，解码帧直接绘制
- 验证：手动 attach 一个窗口，B 端可见实时画面
- 优先级 P1 · 依赖：F6 · 验收：画面无黑边、无双重光标

**F8 · 输入事件转发** `appstream/src/arbiter.rs`、`bridge/src/lib.rs`
- 映射窗口的鼠标/键盘事件 → `AppInput` → bridge → A 端 `window_to_host` → `to_sendinput` → `SendInput`
- 验证：`cargo test -p kvm-appstream input` 通过；冒烟：在 B 的映射窗口点击 A 的记事本，光标落在正确位置
- 优先级 P0 · 依赖：F2、F6 · 验收：点击误差 ≤ 2px（DPI 96）

**F9 · 焦点仲裁集成** `handoff/src/lib.rs`、`appstream/src/arbiter.rs`
- 扩展 `Owner` 为三态；焦点进出触发 `on_switch_with_modifiers`；`RemoteFull` 下丢弃 appstream 输入
- 验证：`cargo test -p kvm-handoff` 全绿；冒烟：按住 Ctrl 切焦点，A 无残留 Ctrl
- 优先级 P0 · 依赖：F8 · 验收：三种模式切换无输入串扰

**F10 · 子窗口跟随（第一版）** `appstream/src/capture.rs`
- 窗口树合成：纳入同进程可见 popup / owned windows，按屏幕坐标摆放
- 验证：打开记事本「另存为」对话框，B 端可见并可交互
- 优先级 P1 · 依赖：F7 · 验收：对话框可点击、可输入、可关闭

### Wave F2：边界与集成

**F11 · 最小化 / 独占全屏处理** `appstream/src/capture.rs`
- `SW_SHOWNOACTIVATE` + `HWND_BOTTOM`；独占全屏检测 → detach + 提示切 RemoteFull
- 验证：手动最小化目标窗口，B 端画面保持；独占全屏时自动降级
- 优先级 P2 · 依赖：F4 · 验收：两种边界场景不崩溃、有明确 UI 提示

**F12 · DPI V2 前置修正** `vendor/rustdesk/src/main.rs`（patch）
- `SetProcessDpiAwareness(2)` → `SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)`
- 验证：patch 文件生成且 `git apply --check` 通过
- 优先级 P0 · 依赖：无（**必须早于 F8 的混合 DPI 验收**） · 验收：混合 DPI 下点击误差 ≤ 2px

**F13 · 权限与 UAC 提示** `appstream/src/capture.rs`、UI 文案
- 检测目标窗口 integrity level，低于当前进程则拒绝并提示
- 验证：对 UAC 窗口 attach 返回明确错误而非黑屏
- 优先级 P2 · 依赖：F4 · 验收：错误提示可读、不崩溃

**F14 · 协议文档更新** `docs/ipc-protocol.md`
- 写入 §2.3 的 7 种消息类型与仲裁规则
- 验证：`grep -c 'app_attach' docs/ipc-protocol.md` ≥ 1
- 优先级 P1 · 依赖：F3、F8 · 验收：文档与实现一致

**F15 · 双模式集成验收** `docs/baseline.md`
- 依次验证 G1–G5；KVM 热键与焦点切换交替 10 轮
- 验证：写入「阶段 F 双模式」小节，附延迟中位数（目标 ≤ 50ms）
- 优先级 P0 · 依赖：F9、F10、F12、F16 · 验收：G1–G5 全部满足

### Wave F3：启动交互（决定"能不能用起来"）

**F16 · B 机应用面板（V1 Attach）** `appstream/src/panel.rs`（Windows 托盘 + 列表 UI）
- 托盘图标 + 快捷键 `Ctrl+Alt+M` 唤出面板；调 `app_list` 拉 A 机窗口清单并按 §2.4 渲染（图标/标题/PID）
- 点选 → `app_attach(window_id, seq)`；面板项显示「已挂载」状态；关闭映射窗口 → `app_detach`
- 验证：`cargo test -p kvm-appstream panel` 通过；冒烟：A 开记事本，B 面板可见并点击挂载
- 优先级 **P0**（没有它 F15 无法人工验收） · 依赖：F3、F7 · 验收：从 B 面板挂载 A 窗口，延迟 ≤ 50ms

**F17 · 快捷方式与 app_launch（V3 Launch）** `appstream/src/launcher.rs`、`bridge/src/lib.rs`
- 实现 `app_launch` / `app_launched` / `app_launch_failed`；A 端 `CreateProcess` + 轮询 `EnumWindows` 找 PID 主窗口（5s 超时）+ `HashMap<seq, window_id>` 幂等缓存
- `.kvmapp` JSON 解析 + `IShellLink` 桌面快捷方式生成 CLI
- 验证：`cargo test -p kvm-appstream launch` 通过；冒烟：B 双击快捷方式 → A 启动记事本 → B 自动出现映射窗口；重复发同一 seq 不开第二个进程
- 优先级 P1 · 依赖：F3、F16 · 验收：三种失败路径（不存在/需提权/超时）均有明确提示

**F18 · A 机发布白名单（V2，可选）** `appstream/src/publish.rs`
- A 机托盘右键「发布应用到 B」→ 勾选窗口 → 写 `published.json`；B 机面板只显示白名单项
- 验证：配置白名单后 `app_list` 只返回白名单内窗口
- 优先级 P2 · 依赖：F3 · 验收：白名单为空时退化为 V1 全量列表（不破坏第一版）

---

## 6. 依赖、优先级与并行度

```
F1 ─┬─ F2 ────────────── F8 ─┬─ F9 ─────┬─ F15
    ├─ F3 ──┬─ F4 ─┬─ F5 ─┐   │          │
    │       │      ├─ F6 ─┴─ F7 ─┴─ F10 ─┤
    │       │      └─ F11 ───────────────┤
    │       ├─ F14 ──────────────────────┤
    │       ├─ F16 ──────────────────────┤  ← V1 启动入口
    │       │   └─ F17 ──────────────────┤  ← V3 启动入口
    │       └─ F18 ──────────────────────┘  ← V2 可选
    └─ F12 ──────────────────────────────┘
                              F13 ───────┘
```

**必须先完成的前置项**：
1. **F12（DPI V2）必须早于 F8 的混合 DPI 验收**——否则 DPI 问题会伪装成坐标 bug，重演 C17 的教训。
2. **F2（window_to_host）必须早于 F8**——输入转发的数学基础。
3. **F3（窗口清单）必须早于 F4 和 F16**——WGC 和启动面板都需要 HWND 输入。
4. **F16（应用面板）必须早于 F15**——没有启动入口，F15 的人工验收无从下手。这是新增的硬前置。

**可并行的任务**：
- F0 采集链（F3–F6）与现有 C15/D10 收尾可并行——appstream 是独立模块，不碰 vendor。
- F12（DPI patch）可与 F1–F4 并行——它是 vendor patch，与其他任务无代码冲突。
- F16（面板 UI）可与 F8/F9 并行——它只依赖 F3 + F7，不碰仲裁逻辑。
- F17、F18 可在 F16 之后任意时点插入，均非关键路径。
- F11、F13、F14 是边界/文档任务，可在 F7 之后任意时点插入。

**关键路径**：F1 → F3 → F4 → F6 → F7 → F8 → F9 → F15（8 个任务）。F16 是 F15 的并行前置（不拉长关键路径，但缺了就验收不了）。

---

## 7. 工期与风险

### 7.1 工期估算

| Wave | 任务 | 估算 | 说明 |
|---|---|---|---|
| F0 | F1–F6 | 10–14h | WGC + WinRT interop 调试占比最大 |
| F1 | F7–F10 | 8–11h | 输入仲裁与子窗口跟随是难点 |
| F2 | F11–F15 | 5–7h | 边界 + 集成验收 |
| F3 | F16–F18 | 5–8h | 面板 UI + 快捷方式启动；F18 可选 |
| 合计 | 18 任务 | **28–40h** | 约 4–5 个工作日 |

**最小可用集**（只想先跑起来）：F1 + F2 + F3 + F4 + F6 + F7 + F8 + F16 ≈ 17–23h——有画面、有输入、有启动入口，跳过子窗口跟随和 Launch。V3 快捷方式启动（F17）再加 2–3h。

这是**增量工期**，在现有 19–26h（KVM 完工）之外。

### 7.2 主要风险

| 风险 | 概率 | 影响 | 缓解 |
|---|---|---|---|
| WGC WinRT interop 在 Rust 里调试成本超预期 | 中 | 高 | 先用 C#/WgcSharp 做原型验证可行性，再移植 Rust |
| 子窗口跟随做不干净 | 高 | 中 | 第一版限定同进程窗口，明确告知用户边界 |
| 混合 DPI 坐标误差 | 中 | 高 | F12 前置；用 C17 现场核查表逐项实测 |
| 焦点仲裁与 Deskflow 热键冲突 | 中 | 高 | 热键优先级最高，appstream 输入在 RemoteFull 下硬丢弃 |
| 双通道并行导致带宽翻倍 | 中 | 中 | 应用映射启用时暂停整屏编码（RemoteFull 才编码整屏） |

### 7.3 需要你拍板的决策点

1. **传输通道**：推荐独立 appstream 通道（§1.2 已论证）。是否认可？
2. **第一版窗口范围**：推荐单窗口 + 同进程子窗口，不做跨进程弹窗。是否接受？
3. **输入注入方式**：推荐 `SendInput`（真实输入，会改变 A 的 Z-order/焦点）。若希望"不打扰 A 的桌面"，需改用 `SendMessage`，但兼容性会大幅下降。
4. **是否先做 C# 原型**：WGC 的 WinRT interop 在 Rust 里风险较高，建议先用 2h 做 C# 验证再决定是否全 Rust。
5. **第一版启动入口选哪个**：推荐先做 V1 面板（F16，Attach 已运行窗口），V3 快捷方式（F17，Launch 新应用）紧随其后。若你只想要"点图标像本地应用一样用"，可反过来先做 F17——但它多一层 CreateProcess 和幂等，风险略高。
6. **是否要 A 机发布白名单**：V1 默认列 A 机所有可见窗口，简单但会暴露隐私（面板能看到 A 上开着什么）。若介意，V2（F18）需提前。

---

## 8. 核实来源

1. Microsoft Learn — `IGraphicsCaptureItemInterop::CreateForWindow`：最低 Win10 1903（build 18362），按 HWND 捕获。
2. Microsoft Learn — `GraphicsCaptureItem`：Win10 1803 引入，1809 加 `CreateFromVisual`，`TryCreateFromWindowId` 需更新版本。
3. `tropeai/trope-cua` 生产采集路径：`CreateForWindow` + D3D11 frame pool + `IsBorderRequired=false`，遮挡可抓、最小化行为因 OS build 而异。
4. `ryanpromax.github.io` 窗口采集对比：WGC 抓 DWM 合成前内容，遮挡不影响；最小化停止绘制；独占全屏抓不到；Win10 黄框 / Win11 可关。
5. `WgcSharp` 包说明：WGC 主路径 + DXGI 回退，HWND 捕获、遮挡/最小化/DirectX 窗口支持。
6. 项目内已核实：`C14-mapping-audit.md`（RustDesk 现有换算链路）、`platform-notes.md`（DPI 与权限基线）、`test-environment-setup.md`（VM + 双屏环境）。
7. Microsoft Learn — TS RemoteApp Step-by-Step Guide：RemoteApp 四种启动方式（RDP 文件双击 / MSI 桌面或开始菜单图标 / 文件扩展名关联 / TS Web Access 网页链接）；多个 RemoteApp 共享同一会话。
8. Microsoft Tech Community — 远程应用图标：`RemoteApplicationIcon` 与 `RemoteApplicationGuid` RDP 设置，图标文件放客户端本地、RDP 只引用路径——支撑 §2.4 V3 的 `.kvmapp` `icon` 字段设计。

---

## 9. 与现有计划的关系

- 本文档**不替换** `PLAN.md`，而是新增阶段 F。
- `PLAN.md` 的阶段 A–E 保持原样，G1（KVM 零回归）由 F15 验收。
- 任务编号 F1–F18 独立于 A–E 编号，避免混淆。
- 若采纳，建议在 `PLAN.md` 末尾追加一节「阶段 F：应用映射叠加（见 APP-MAPPING-DESIGN.md）」，不展开细节。
