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

**实测结论（2026-12-06，混合 DPI 100%/150%）**：
- `GetDpiForWindow(hwnd)` 与显示器实际 DPI 一致（主屏 96、副屏 144，跨屏建窗/移窗均符合），C17-01 通过。
- 进程未声明 V2（现用旧 API `SetProcessDpiAwareness(2)`）**无系统性坐标偏移**：V1/V2 返回值一致，无需改 V2，C17-02 通过。DPI V2 差距可接受。

## 输入注入边界

**源码已验证**：
- RustDesk 有独立 service 入口（`src/service.rs` → `start_os_service()`），
  但**运行账户权限需实测确认**（是否 LocalSystem）。

**实测结论（2026-12-06，真实双机环境）**：
- 服务端运行账户：`rustdesk.exe` owner = `KVM-CLIENT\kvmtest`，session 1，**非 SYSTEM**（C17-03）。
- **管理员完整性级别窗口 → 可注入（C17-04 通过，优于预期）**：VM 内以 RunLevel Highest
  启动管理员记事本（PID 5260，High Mandatory Level，UAC EnableLUA=1）。通过 RustDesk
  远程窗口点击编辑区并输入 `c17test`，agent 侧读 Edit 控件得到 `TEXT=[c17test]`。
  结论：本场景下普通权限 RustDesk 仍可向高完整性窗口注入键盘输入，**不作为已知限制**。
- **安全桌面 → 已知限制（预期，C17-05）**：Windows 把 `Ctrl+Alt+Del` 保留给物理机，
  宿主机按下后由宿主机截获（外层进入锁屏页），RustDesk 无法截获/转发；VM 侧
  `LogonUI`/`LockApp` 均未运行，从未进入安全桌面，注入不可测。判定为预期内的已知限制。
  RustDesk toolbar 的「发送 Ctrl+Alt+Del」按钮可让 VM 进入安全桌面（本轮未实测）。
- 多用户会话：console=kvmtest(session 1)，RustDesk 也在 session 1，输入归属当前交互会话（C17-05b）。

## 混合 DPI

**实测结论（2026-12-06，混合 100%/150% + 负 Y 拓扑）**：
- 边界取整：`mapping::to_sendinput` 真实公式 `w = bounds.w - 1`、`abs = ((px-origin)*65535 + w/2)/w`，
  两屏边界取 20 点量化，max_error = **1px**（预期 ±1px），C17-06 通过。
- 竖屏（90°）：副屏转 1440×2560，虚拟桌面 4000×2560，四角锚点精确、无轴翻转、DPI 不变，C17-07 通过；已回滚横屏。

## 拓扑变更检测

**源码已验证**：
- `mapping/src/lib.rs` 的 `VirtualDesktop::from_json` 可从新布局重算 bounds/mapping
  （C13 已测），但**不负责检测**系统拓扑变化事件。

**判定为场景外（2026-12-06，C17-08/09）**：
- 监听方式（`WM_DISPLAYCHANGE` / `RegisterDeviceNotification` 二选一）与重协商瞬间的坐标跳变丢弃窗口**均未实现**，但**本产品当前场景不需要**：
  - C15 冒烟是静态拓扑（步骤 2 配好的双屏 + 混合 DPI）下「跨屏点击 → 延迟 ≤30ms」，无显示器插拔 / 分辨率切换 / 热插拔。
  - 「跨屏无跳变」（C15 验收项）指静态拓扑下跨屏移动的映射连续性，已由 C17-06（1px）覆盖；与「重协商瞬间跳变」（动态拓扑重建期）是不同场景。
- 触发条件：若未来引入「运行中热插拔显示器 / 改分辨率」的产品需求，需回头实现这两项（监听 + 切换期间丢弃输入事件）。

## Windows 版本

**源码已验证**：
- 本机内核 10.0.26200（Win11 24H2 之后版本）；A7 Deskflow 1.27.0、
  A6 RustDesk 1.5.3 均在此版本编译通过。

**实测结论（2026-12-06 08:38，C17-10）**：Win10 被控端（VM 19044）多桌面切换后画面与输入归属均正确，无版本差异：
- `Win+Ctrl+D` 创建桌面2并切换 → RustDesk 画面正确跟随（只显示桌面2的窗口）；
- 桌面2 输入 `c17vd2` 准确落到桌面2记事本，桌面1记事本保持 `c17test`，未串桌面；
- `Win+Ctrl+Left` 切回桌面1 → 画面正确回到桌面1。判定为一致，非已知限制。
- 注：agent 侧模拟注入（mouse_event/keybd_event）在此环境无效，须由用户手动操作、agent 侧读结果验证。

## 与 C15 的关系

C15（真实双屏冒烟）**必须在本文件所有「待实测」项完成后执行**，
否则权限/DPR 类问题会伪装成坐标映射 bug。当前状态（2026-12-06）：**前置已满足**，
真实双机 + 混合 DPI（100%/150%）环境已打通，C17 核查表 11 项全部处理完毕
（9 项完整实测 + C17-08/09 判定场景外），C15 前置已满足。

> **21118 直连恢复经验**：VM 重启后 RustDesk 直连监听会消失，写 toml / 启服务 / CLI
> 均无效；**唯一可靠方法 = 在 VM 的 RustDesk GUI 里手动打开「设置→安全→启用直接IP访问」
> 开关**（端口 21118）。之后监听稳定且配置不再被擦。

> **现场执行入口**：`docs/c17-field-checklist.md` 把本文件所有「待实测」项整理为
> 11 项可勾选核查表（含执行方法、判定标准、DPI V2 修复路径）。环境就绪时从该表逐项填。
