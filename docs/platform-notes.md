# 平台权限与 DPI 感知基线（C17）

> 记录原则：区分「源码已验证」（可从 vendor 源码直接确认）与「待实测」（需真实双屏 /
> 管理员窗口 / 混合 DPI 环境，CI 无法覆盖）。**待实测项不得当作已通过**。
> 本机环境：Windows 11（内核 10.0.26200），工具链 MSVC 14.44 / Rust 1.84。

## DPI 感知

**源码已验证**：
- `vendor/rustdesk/src/main.rs:27` 调用 `winapi::um::shellscalingapi::SetProcessDpiAwareness(2)`
  （`PROCESS_PER_MONITOR_DPI_AWARE`）。注意：这是**旧 API**，`2` 等价于
  `PER_MONITOR_AWARE`，**不是 `PER_MONITOR_AWARE_V2`**（V2 需
  `SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)`）。
  PLAN 要求声明 V2，当前实现存在差距——若实测出现坐标偏移，优先排查此处。
- `vendor/rustdesk/libs/enigo/src/win/win_impl.rs` 的 `to_absolute()` 已用 i64 防溢出、
  clamp 到 `0..=65535`，且 `mouse_move_to` 带 `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`
  标志，与 C16 的归一化约定一致。

**待实测**：
- `GetDpiForWindow(hwnd)` 返回值是否与各显示器实际 DPI 一致（需双屏 + 不同缩放比例）。
- 若进程未声明 V2，Windows 是否对该进程做系统级坐标缩放（表现为副屏点击偏移）。

## 输入注入边界

**源码已验证**：
- RustDesk 有独立 service 入口（`src/service.rs` → `start_os_service()`），
  但**运行账户权限需实测确认**（是否 LocalSystem）。

**待实测**：
- 管理员完整性级别窗口（任务管理器、UAC 弹窗）：普通权限 SendInput 无法注入，
  需确认服务端是否以 SYSTEM 权限运行；若否，记录为已知限制。
- 安全桌面（Ctrl+Alt+Del、锁屏）：无法注入，预期为已知限制，需实测记录。
- 多用户会话：确认输入归属当前交互会话（RDP / 本地切换场景）。

## 混合 DPI

**待实测**（需真实 125% / 150% / 175% 混合布局）：
- 边界取整行为：`to_absolute()` 用整数除法 `(v - origin) * 65535 / extent`，
  在缩放边界可能有 ±1 像素误差，需量化记录。
- 竖屏（90°/270°）：`rect` 语义与坐标方向是否与横向一致。

## 拓扑变更检测

**源码已验证**：
- `mapping/src/lib.rs` 的 `VirtualDesktop::from_json` 可从新布局重算 bounds/mapping
  （C13 已测），但**不负责检测**系统拓扑变化事件。

**待实测 / 待实现（属 C17 后续集成）**：
- 监听方式：`WM_DISPLAYCHANGE` / `RegisterDeviceNotification` 二选一，尚未接入。
- 重协商瞬间的坐标跳变处理：切换期间丢弃输入事件，避免光标瞬移 —— 尚未实现。

## Windows 版本

**源码已验证**：
- 本机内核 10.0.26200（Win11 24H2 之后版本）；A7 Deskflow 1.27.0、
  A6 RustDesk 1.5.3 均在此版本编译通过。

**待实测**：
- Win10 与 Win11 虚拟桌面行为差异（任务视图 / 多桌面切换时输入归属）。

## 与 C15 的关系

C15（真实双屏冒烟）**必须在本文件所有「待实测」项完成后执行**，
否则权限/DPR 类问题会伪装成坐标映射 bug。当前状态：**未满足前置**，
C15 暂停等待真实双屏 + 混合 DPI 测试环境。

> **现场执行入口**：`docs/c17-field-checklist.md` 把本文件所有「待实测」项整理为
> 11 项可勾选核查表（含执行方法、判定标准、DPI V2 修复路径）。环境就绪时从该表逐项填。
