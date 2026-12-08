# 项目架构梳理

> 状态更新（2026-12-08）：本文写于 2026-12-05 的纯计划阶段，图中架构是**目标架构**，不是当前实现。
> 截至 2026-12-08，仓库已有约 22,998 行自研 Rust、5 个 workspace crate（mapping / handoff / bridge / appstream / launcher）、Tauri 启动器与 9 个 HTML 页面；阶段 A–F 大部分任务已落地，G 阶段产品化交付进行中。
>
> **当前实现的权威来源**（按优先级）：
> - `PLAN.md` 第 948 行起的实现进度更新（逐阶段实际状态）
> - `docs/F-APP-MAPPING-IMPLEMENTATION.md`（F 阶段窗口映射实现）
> - `docs/F7-RENDER-IMPLEMENTATION.md`（渲染链实现）
> - `docs/ARCHITECTURE.md` 以下的"目标架构"部分仅作设计意图参考
>
> 已知架构偏差（2026-12-08 审计）：`mapping` 的坐标映射函数生产调用为 0（整屏靠 RustDesk），`window_highlight` 无构造点，强调色后端写死 `border: None`；这些模块是尚未接线的半成品，不是已交付能力。详见 `docs/PROJECT-AUDIT-2026-12-08.md`。

---

## 一、整体架构

项目采用**上游复用 + 两点自研**的策略：RustDesk 提供远程控制底座，Deskflow 提供跨机键鼠切换，自研只攻两个薄弱环节。

```
┌─────────────────────────────────────────────────────────────────┐
│                          控制端 (PC-A)                            │
│                                                                  │
│  ┌──────────────┐   热键    ┌──────────────┐                    │
│  │  Deskflow    │──────────▶│   bridge     │                    │
│  │  (C++/CMake) │  patch    │  (Rust TCP)  │                    │
│  └──────────────┘  D9       └──────┬───────┘                    │
│                                     │                           │
│  ┌──────────────┐                   │ IPC 127.0.0.1:38117       │
│  │  RustDesk    │                   │ (JSON lines + seq/ack)     │
│  │  客户端 UI    │                   │                           │
│  └──────┬───────┘                   │                           │
└─────────┼───────────────────────────┼───────────────────────────┘
          │                           │
          │ 画面流 (视频编码/传输)      │ 控制权消息
          │ 输入事件 (反向)            │
          │                           │
┌─────────┼───────────────────────────┼───────────────────────────┐
│         ▼                           ▼        被控端 (PC-B)       │
│  ┌──────────────┐           ┌──────────────┐                    │
│  │  RustDesk    │           │   bridge     │                    │
│  │  服务端      │           │  (Rust TCP)  │                    │
│  │              │           └──────┬───────┘                    │
│  │  ┌────────┐  │                  │                            │
│  │  │mapping │◀─┼── patch C14      │                            │
│  │  │(自研)  │  │                  │                            │
│  │  └────────┘  │           ┌──────▼───────┐                    │
│  │              │           │   handoff    │                    │
│  │  SendInput   │           │   (自研)     │                    │
│  │  ↓ 注入键鼠   │           │  状态机+幂等  │                    │
│  └──────────────┘           └──────────────┘                    │
└─────────────────────────────────────────────────────────────────┘
```

**三条核心链路**：

| 链路 | 方向 | 载体 | 关键模块 |
|---|---|---|---|
| 画面流 | 被控端 → 控制端 | RustDesk 视频通道（TCP/KCP） | hwcodec 硬件编码 |
| 输入事件 | 控制端 → 被控端 | RustDesk 输入通道 | **mapping**（坐标映射） |
| 控制权切换 | 双向 | bridge（localhost TCP JSON） | **handoff**（状态机） |

---

## 二、核心模块

### 2.1 mapping（自研核心 ①，Rust crate）

**职责**：把控制端视口像素坐标，映射成被控端 SendInput 可用的归一化绝对坐标。

**类型与接口**：

| 接口 | 签名 | 说明 |
|---|---|---|
| `Rect::contains` | `(x: i32, y: i32) -> bool` | 半开区间判定 |
| `VirtualDesktop::from_json` | `(&str) -> Self` | 解析显示器布局 |
| `VirtualDesktop::bounds` | `() -> Rect` | 虚拟桌面包围盒，支持负原点 |
| `VirtualDesktop::monitor_at` | `(x, y) -> Option<&Monitor>` | 线性查找命中显示器 |
| `fit_transform` | `(bounds, vp) -> Transform` | letterbox 等比缩放 + 居中偏移 |
| `client_to_host` | `(&d, vp, px, py) -> Option<(i32,i32)>` | 视口 → 虚拟桌面物理像素；越界/黑边返回 None |
| **`to_sendinput`** | `(bounds, px, py) -> Normalized` | **物理像素 → 0..=65535 归一化（CH-05 新增）** |

**数据流**：

```
视口像素 (px, py)
  │ fit_transform(bounds, viewport)      → scale, offset_x, offset_y
  ▼
虚拟桌面物理像素 (vx, vy)
  │ monitor_at(vx, vy)                   → 命中显示器 or None(黑边)
  ▼
client_to_host 返回 (vx, vy)
  │ to_sendinput(bounds, vx, vy)         → 0..=65535
  ▼
SendInput { dx, dy, dwFlags: ABSOLUTE | VIRTUALDESK | MOVE }
```

**关键约束**：
- `rect` 存的是**物理像素**，链路中**不做任何 DPI 换算**（DPI 只影响 rect 的采集来源）
- `client_to_host` 热路径会多次调 `bounds()`，实现时缓存为局部变量

### 2.2 handoff（自研核心 ②，Rust crate）

**职责**：控制权状态机，保证切换瞬间的键鼠状态一致性。

**类型与接口**：

| 接口 | 签名 | 说明 |
|---|---|---|
| `Handoff::new` | `() -> Self` | 初始 owner=Local, last_seq=0 |
| `Handoff::switch` | `(seq: u64) -> Option<Owner>` | **带 seq 幂等**；重复 seq 返回 None |
| `on_switch_with_modifiers` | `(seq: u64) -> Vec<HandoffEvent>` | 生成修饰键释放 + 焦点恢复事件序列 |
| `on_clipboard_changed` | `(writer: Owner) -> Vec<HandoffEvent>` | 记录剪贴板归属 |
| `Key::to_vk` | `(self) -> u16` | 映射 Windows 虚拟键码 |

**状态与事件**：

```
Owner:      Local ⇄ Remote            （控制权归属）
Modifiers:  ctrl / alt / shift / win / mouse_left / mouse_right
last_seq:   u64                        （幂等去重）

HandoffEvent:
  InjectKeyUp(Key)      → 释放按住的修饰键
  ReleaseMouseButtons   → 释放按住的鼠标键（防拖拽残留）
  RestoreFocus          → 恢复焦点
```

**幂等机制（CH-09）**：

```
收到 switch(seq=5)
  ├─ seq == last_seq ?  → 回 ack，不执行（重发包）
  └─ seq != last_seq ?  → 执行切换，last_seq = 5，回 ack
```

### 2.3 bridge（自研，Rust 二进制）

**职责**：RustDesk ↔ Deskflow 之间的 IPC 桥接。

| 项 | 值 |
|---|---|
| 传输 | localhost TCP `127.0.0.1:38117` |
| 编码 | 换行分隔 JSON |
| 可靠性 | seq + ack + 200ms 重发（接收方必须按 seq 去重） |
| 依赖 | `std::net::TcpListener`、`handoff` crate |
| 必设 | `TCP_NODELAY`（小包避免 Nagle 引入约 40ms 延迟） |

**消息类型**：

| 方向 | 消息 | 示例 |
|---|---|---|
| 控制端 → 被控端 | switch / keyup | `{"type":"switch","to":"remote","seq":1}` |
| 被控端 → 控制端 | state / clipboard / ack | `{"type":"ack","seq":1}` |

### 2.4 vendor（只读，patch 分离）

| 上游 | 语言 | 角色 | patch |
|---|---|---|---|
| **RustDesk** | Rust + Flutter | 远控底座：画面编码传输、输入注入 | `low_latency.patch`(B5)、`mapping_integration.patch`(C14)、`adaptive_bitrate.patch`(E3) |
| **Deskflow** | C++ / CMake | 跨机键鼠切换、热键 | `handoff_hook.patch`(D9) |

**策略**：`vendor/` 源码进 `.gitignore`，只提交 `patches/*.patch` 与 `COMMIT` 锁文件。上游升级时重放 patch。

---

## 三、关键依赖

### 3.1 工具链

| 依赖 | 版本 | 用途 | 备注 |
|---|---|---|---|
| Rust | 1.84+ stable | mapping / handoff / bridge | — |
| MSVC | 2022 | Windows C++ 工具链 | RustDesk / Deskflow 编译 |
| CMake | 3.30+ | Deskflow 构建 | — |
| Git | — | vendor clone + patch | — |
| **sccache** | — | 编译缓存（A9 新增） | 避免三次重编译 RustDesk |

### 3.2 crate 依赖

| crate | 依赖 | 说明 |
|---|---|---|
| mapping | `serde` + `serde_json` | 布局 JSON 解析 |
| handoff | `serde`（可选） | 无强制依赖 |
| bridge | `handoff` | 状态机 |

### 3.3 Windows API

| API | 用途 | 风险点 |
|---|---|---|
| `SendInput` | 键鼠注入 | 需 0–65535 归一化；权限限制 |
| `EnumDisplayMonitors` / `GetMonitorInfo` | 采集显示器布局 | DPI 感知模式影响结果 |
| `GetDpiForWindow` | 校验 DPI 感知 | 需声明 Per-Monitor V2 |
| `WM_DISPLAYCHANGE` / `RegisterDeviceNotification` | 拓扑变更监听 | C13 未覆盖检测机制 |

### 3.4 RustDesk 内建能力（易被忽略）

| 能力 | 说明 | 计划覆盖情况 |
|---|---|---|
| **hwcodec** | NVENC / AMF / QSV 硬件编码，官方标注 latency-free | B4 已改为验证此项（CH-07） |
| QoS 统计面板 | 延迟/帧率/码率实时指标 | A8 分段延迟拆解依赖它 |
| KCP over UDP | 局域网传输可选，避免 TCP 队头阻塞 | ⚠️ 计划未评估 |
| 自适应码率 | 按网络状况动态调整 | E3 |

---

## 四、调用与数据关系

### 4.1 鼠标移动（高频热路径）

```
用户移动鼠标
  → 控制端 RustDesk 采集视口坐标 (px, py)
  → 网络传输
  → 被控端 RustDesk 输入事件处理 [patch C14]
      → mapping::client_to_host(&desktop, vp, px, py)
          ├─ bounds() 缓存为局部变量
          ├─ fit_transform() 算 scale / offset
          ├─ 越界判定 → None 则丢弃
          └─ monitor_at() 命中检查
      → mapping::to_sendinput(bounds, vx, vy)   ← CH-05 新增，缺了会漂移
      → SendInput(ABSOLUTE | VIRTUALDESK | MOVE)
```

### 4.2 热键切换（低频但要求强一致）

```
用户按热键 (如 Ctrl+Alt+→)
  → Deskflow 热键回调 [patch D9]
  → bridge 发送 {"type":"keyup",...} 释放修饰键
  → bridge 发送 {"type":"switch","to":"remote","seq":N}
  → 对端 bridge 收到
      → handoff::on_switch_with_modifiers(N)
          ├─ seq == last_seq ? → 跳过（重发包）
          └─ 生成事件序列：
              InjectKeyUp(Ctrl/Alt/Shift/Win)
              ReleaseMouseButtons
              RestoreFocus
      → 逐条注入被控端
      → 回 ack
  → 收到 ack 后切焦点
```

### 4.3 拓扑变更

```
插拔显示器 / 改分辨率
  → WM_DISPLAYCHANGE 或 RegisterDeviceNotification   ← C13 未覆盖
  → 重新采集显示器布局
  → VirtualDesktop::from_json 重建
  → 重协商期间丢弃输入事件（防光标瞬移）            ← C17 新增覆盖
```

---

## 五、当前难点

### 5.1 技术难点

| 难点 | 位置 | 说明 |
|---|---|---|
| **SendInput 归一化** | C16 | 归一化把 `[0, w-1]` 映射到 `[0, 65535]`，几何中点不等于 32768；需四舍五入 + clamp |
| **DPI 语义辨析** | 阶段 C | `rect` 已是物理像素，不能再做 DPI 换算；DPI 只影响采集源。这是最容易写错的地方 |
| **幂等与重发的时序** | D1/D2/D7 | seq 去重、ack 超时、重发窗口三者要自洽，否则控制权来回跳 |
| **跨进程状态一致性** | bridge | 两个独立进程（RustDesk / Deskflow）通过 JSON 协议同步，任何一方崩溃都要能恢复 |
| **混合 DPI 边界取整** | C17 | 125%/150%/175% 混合布局下，不同屏的取整方向可能不一致 |

### 5.2 工程难点

| 难点 | 说明 |
|---|---|
| **vendor 编译耗时** | RustDesk 首次 release 编译 20–40min，B5/C15/D10 各需重编译一次 → 必须配 sccache（A9） |
| **patch 重放冲突** | 上游更新后 patch 可能失效，需要适配或放弃的决策流程（执行纪律第 6 条） |
| **真实多屏环境** | 单屏/双屏/混合 DPI 需要真实硬件，CI 无法覆盖 → C15 是人工卡点 |
| **平台权限问题伪装** | UAC / 安全桌面导致的注入失败，会表现为"鼠标不动"，容易被误判为映射 bug（C17 前置） |

---

## 六、技术风险

| 编号 | 风险 | 概率 | 影响 | 缓解 |
|---|---|---|---|---|
| R1 | 管理员权限窗口无法注入输入 | 高 | 高 | C17 实测；确认 RustDesk 服务端是否 SYSTEM 权限；必要时提权 |
| R2 | 安全桌面（Ctrl+Alt+Del / 锁屏）无法注入 | 确定 | 中 | 明确为已知限制，不在本轮范围 |
| R3 | DPI 感知声明缺失导致坐标被系统缩放 | 中 | 高 | C17 验证 `Per-Monitor DPI Aware V2` |
| R4 | 上游 patch 重放冲突 | 中 | 高 | 执行纪律第 6 条；锁 COMMIT |
| R5 | 30ms 延迟目标不达成 | 中 | 中 | B4 硬件编码验证；A8 分段拆解定位瓶颈 |
| R6 | 拓扑变更瞬间光标瞬移 | 中 | 中 | C17 重协商期间丢弃事件 |
| R7 | IPC 重发导致控制权错乱 | 已识别 | 高 | CH-09 seq 幂等（已修入计划） |
| R8 | 120fps 录像法测量误差 ±8ms | 确定 | 中 | A8 分段拆解为主，录像法仅交叉验证 |
| R9 | 局域网传输走 TCP 产生队头阻塞 | 中 | 中 | ⚠️ 计划未评估，建议 B 阶段记录 RustDesk 实际协议 |

---

## 七、阻塞项

### 7.1 当前阻塞（需外部条件）

| 项 | 说明 | 解决方 |
|---|---|---|
| **真实双屏环境** | C15 真实多屏冒烟需要两台 Windows + 双屏 + 不同 DPI | 需硬件或远程环境 |
| **被控端权限确认** | R1 需要确认 RustDesk 服务端运行权限 | 需实测（C17） |
| **上游版本锁定** | A3/A4 clone 后锁 COMMIT，但上游仍在演进 | 锁版本即可，不阻塞 |

### 7.2 已解除的阻塞

| 项 | 原状 | 解决 |
|---|---|---|
| C9/C10 算法矛盾 | C10 实现通不过 C9 测试 | CH-01/CH-02 已修 |
| C11 测试永真失败 | 等比布局无黑边 | CH-03 已修 |
| SendInput 归一化缺失 | 43 个任务无人负责 | CH-05 新增 C16 |
| IPC 无幂等 | 重发导致控制权错乱 | CH-09 已修 |
| 硬件编码被绕开 | B4 只调软件编码参数 | CH-07 已改 |
| `&'static str` 无法映射扫描码 | D9 接入时暴露 | CH-10 已改 |

---

## 八、模块边界与所有权

| 目录 | 所有权 | 可修改 | 提交策略 |
|---|---|---|---|
| `mapping/` | 自研 | ✅ | 直接提交 |
| `handoff/` | 自研 | ✅ | 直接提交 |
| `bridge/` | 自研 | ✅ | 直接提交 |
| `vendor/rustdesk/` | 上游 | ❌ | 只提交 `patches/` + `COMMIT` |
| `vendor/deskflow/` | 上游 | ❌ | 只提交 `patches/` + `COMMIT` |
| `docs/` | 文档 | ✅ | 直接提交 |
| `tests/fixtures/` | 测试夹具 | ✅ | 直接提交 |
