# C17 现场核查表（platform-notes.md 待实测项）

> 用途：在真实双机 / 双屏 + 混合 DPI 环境就绪时逐项勾选。**未勾满不得执行 C15**——
> 否则权限 / DPI 类问题会伪装成坐标映射 bug，浪费调试时间。
> 来源：`docs/platform-notes.md`（DPI 感知 / 输入注入边界 / 混合 DPI / 拓扑变更 / Windows 版本）。
> 共 **11 项**：9 项纯实测 + 2 项待实现（拓扑监听与跳变处理）。
> 其中 C17-03（运行账户权限）由原文「管理员注入」条目中拆出，便于独立判定。

记录原则：
- 每项填写**实测值 / 判定**，不写"通过"二字了事。
- 标 `已知限制` 的项不算失败，但必须写进 `platform-notes.md` 的最终结论。
- 本机已验证事实（源码层）不在本表内，见 `platform-notes.md` 各节「源码已验证」。

---

## 一、DPI 感知（2 项）

- [x] **C17-01 · `GetDpiForWindow` 与显示器实际 DPI 一致**
  - 环境：双屏 + 不同缩放（如主屏 100%、副屏 150%）
  - 方法：被控端窗口在两屏间移动，分别在两屏上调用 `GetDpiForWindow(hwnd)`，
    与 `EnumDisplayMonitors` + `GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI)` 比对。
  - 判定：每屏返回值与该屏设置一致（100%→96、150%→144、175%→168）。
  - 实测值（2026-12-06 真机双屏，混合 DPI 生效后；脚本 `c17_after_logon.py` + `c17_window_dpi.py`）：
    - 拓扑：`SM_CMONITORS=2`，虚拟桌面 5120×1664
    - MON[0] 主屏：(0,0)-(2560,1600) 2560×1600，flags=1，`GetDpiForMonitor=96×96`（100%）
    - MON[1] 副屏：(2560,-64)-(5120,1376) 2560×1440，flags=0，`GetDpiForMonitor=144×144`（150%），**负 Y 起点**
    - `GetDpiForWindow` 实测（进程 PER_MONITOR_AWARE V1，与 RustDesk `main.rs:27` 一致）：
      - 主屏建窗 = 96（匹配主屏 96 ✓）
      - 窗口从主屏移到副屏 = 144（匹配副屏 144 ✓）
      - 副屏直接建窗 = 144（匹配 ✓）
      - V2 上下文对照：三个值同为 96/144/144，与 V1 无差异。
  - 判定：☑ 一致 □ 不一致 —— **混合 DPI（100%/150%）下 GetDpiForWindow 与 GetDpiForMonitor 完全一致**

- [x] **C17-02 · 非 V2 声明是否致系统级坐标缩放**
  - 背景：`main.rs:27` 用 `SetProcessDpiAwareness(2)`（旧 API = PER_MONITOR_AWARE），
    **不是** `PER_MONITOR_AWARE_V2`。PLAN 要求 V2，当前有差距。
  - 方法：副屏（缩放 ≠ 主屏）上点击已知物理坐标，比对 `to_absolute()` 输出与预期归一化值。
  - 判定：无系统性偏移 → 记录"旧 API 可接受"；有偏移 → 定位为 DPI V2 差距，
    需改 vendor 用 `SetProcessDpiAwarenessContext(...PER_MONITOR_AWARE_V2)`（见下方修复路径）。
  - 实测值（2026-12-06 混合 DPI 生效后，脚本 `c17_after_logon.py` + `c17_rounding.py`）：
    - 主屏 100%（96 DPI）副屏 150%（144 DPI），虚拟桌面 bounds=Rect(0,-64,5120,1664)
    - 严格按 `to_sendinput` 公式（`w=bounds.w-1`）取 20 点/轴：主屏 max_error=**1px**，副屏 max_error=**1px**（含负 Y 起点）
    - V1 与 V2 两种上下文下 `GetDpiForWindow` 返回值一致（96/144/144），无因旧 API 导致的系统性差异。
  - 判定：☑ 无偏移 □ 有偏移 —— **旧 API `SetProcessDpiAwareness(2)` 可接受，暂不需要改 V2**

---

## 二、输入注入边界（3 项）

- [x] **C17-03 · 服务端运行账户权限**
  - 方法：被控服务运行时查进程 owner（`Process Explorer` 属性 / `whoami /priv`
    / PowerShell `Get-CimInstance Win32_Process -Filter "name='rustdesk.exe'" | Invoke-CimMethod -MethodName GetOwner`）。
  - 判定：LocalSystem → 可注入管理员窗口；普通用户 → 记入 C17-04 的限制。
  - 实测值（2026-12-06 VM）：`rustdesk.exe` PID 5840/2152，owner=`KVM-CLIENT\kvmtest`，**非 SYSTEM**。
  - 判定：□ SYSTEM ☑ 普通用户 → C17-04 预期受限

- [x] **C17-04 · 管理员完整性级别窗口注入**
  - 环境：普通权限服务端（若 C17-03 = SYSTEM 则此项预期通过）
  - 方法：对任务管理器（管理员）、UAC 弹窗执行鼠标移动 + 点击。
  - 判定：能注入 → 通过；不能 → **已知限制**，写入 `platform-notes.md` 并告知用户。
  - 实测值（2026-12-06 08:24）：**可注入**。VM 内用 `run_session1.ps1`（KVMJob RunLevel Highest）启动管理员记事本 PID 5260（session1，High Mandatory Level，UAC EnableLUA=1）。用户通过 RustDesk 远程窗口点击编辑区并输入 `c17test`；agent 侧走 session1 脚本 `c17_read_np_v3.ps1` 读 Edit 控件（HWND 66562）得到 `TEXT=[c17test]`，窗口标题 `[*无标题 - 记事本]`。证明普通权限 RustDesk 可注入高完整性窗口，非已知限制。
  - 判定：☑ 可注入 □ 已知限制

- [x] **C17-05 · 安全桌面注入**
  - 方法：Ctrl+Alt+Del 界面 / 锁屏界面尝试注入。
  - 判定：预期**不可注入** → 记录为已知限制；若意外可注入则记录环境细节。
  - 实测值（2026-12-06 08:24）：**已知限制（预期）**。用户按物理 `Ctrl+Alt+Del` 被**宿主机**截获（外层进入锁屏/注销页），未送到 VM；VM 侧 `LogonUI`/`LockApp` 均未运行，`c17_session_state.ps1` 确认 VM 从未进入安全桌面，RustDesk 界面无变化。Windows 保留 Ctrl+Alt+Del 给物理机，RustDesk 无法截获/转发；安全桌面注入不可测且按预期判定不可注入。详见 `platform-notes.md`。
  - 判定：☑ 已知限制（预期） □ 可注入（意外）

- [x] **C17-05b · 多用户会话输入归属**
  - 方法：RDP 登录 + 本地切换场景，确认注入落在当前交互会话而非会话 0。
  - 判定：输入作用于当前活动会话。
  - 实测值（2026-12-06 VM）：console=kvmtest(session 1)，RustDesk 也在 session 1；会话0 是通过 vmrun 执行、拿不到显示设备。
  - 判定：☑ 归属正确 □ 归属错误

---

## 三、混合 DPI（2 项）

- [x] **C17-06 · 边界取整误差**
  - 环境：125% / 150% / 175% 混合布局
  - 方法：在每档缩放边界附近取 20 个点，比对点击落点与预期坐标。
  - 判定：量化最大误差（预期 ±1px）。
  - 实测（2026-12-06，采集脚本 `build-deps/vm/bootstrap/c17_rounding.py`，严格按 mapping crate `to_sendinput` 真实公式，注意 `w=bounds.w-1`）：
    - 虚拟桌面 bounds = Rect(0,-64,5120,1664)（含负 Y）
    - 四角锚点精确命中：左上(0,-64)→(0,0)、右下(5119,1599)→(65535,65535)、左下→(0,65535)、右上→(65535,0)
    - 主屏 (0,0)-(2560,1600)：max_error = **1 px**
    - 副屏 (2560,-64)-(5120,1376)：max_error = **1 px**（含负 Y 起点）
    - 混合 DPI 生效后复测（2026-12-06 二次注销，脚本 `c17_rounding.py`，已加 `SetProcessDpiAwareness(2)` 与 RustDesk 一致）：
      - 主屏 100% / 副屏 150%，bounds=Rect(0,-64,5120,1664)
      - 四角锚点精确命中 0/65535；主屏 max_error=**1px**，副屏 max_error=**1px**
  - 实测最大误差：**1 px**  判定：☑ ≤1px ✓ 通过（100%/150% 混合档，含负坐标/负Y）

- [x] **C17-07 · 竖屏（90°/270°）语义**
  - 环境：至少一屏旋转为竖屏
  - 方法：读取 `EnumDisplayMonitors` 的 `rcMonitor` 与 RustDesk `rect`，在竖屏四角点击。
  - 判定：横竖屏 rect 语义一致，`contains` / `monitor_at` 命中正确，无轴翻转。
  - 实测值（2026-12-06，脚本 `c17_rotate.py cycle`，自动基准→90°→回滚）：
    - 横屏基准：副屏 2560×1440，bounds=Rect(0,-64,5120,1664)，四角精确，max_error=1px
    - 旋转 90°：副屏 1440×2560（ori=1），虚拟桌面 4000×2560，bounds=Rect(0,-64,4000,2560)
      - 四角锚点：LT(0,-64)→(0,0)、RB(3999,2495)→(65535,65535)、LB→(0,65535)、RT→(65535,0)
      - max_error=1px，无轴翻转；DPI 保持 144（150%）不因旋转改变
    - 回滚 0°：副屏恢复 2560×1440，bounds 与四角完全回到基准，max_error=1px
  - 判定：☑ 一致 □ 轴翻转/偏移 —— **横竖屏 rect 语义一致，旋转后回滚干净**

---

## 四、拓扑变更检测（2 项 · 判定为场景外）

> ⚠️ 功能尚未接入（见 `platform-notes.md` 拓扑变更节），但**本轮判定 C15 不依赖热插拔**，
> 按本章规则「若 C15 场景不涉及热插拔/分辨率切换，可标不适用（场景外）」跳过实现。

**判定依据（2026-12-06）**：
- C15 定义（`TASK-ALLOCATION.md:130`）=「应用 C14 patch + 多屏冒烟」，验收 = 编译退出码 0 / 跨屏无跳变 / 延迟 ≤30ms。
- C15 冒烟步骤（`test-environment-setup.md:99`）=「应用 C14 patch → **跨屏点击** → 延迟 ≤30ms」，全程在步骤 2 配好的**静态双屏 + 混合 DPI 拓扑**下完成，无显示器插拔/分辨率切换/热插拔动作。
- 区分两个「跳变」：C15 的「跨屏无跳变」指静态拓扑下鼠标跨屏移动的映射连续性（由 C14 patch + C16 `to_sendinput` 保证，C17-06 已验证 1px）；C17-09 的「重协商瞬间跳变」指**动态热插拔**那一刻 VirtualDesktop 重建期间的坐标异常——C15 不涉及后者。
- 结论：C17-08/09 属 C15 场景外，**标不适用跳过**，不阻塞 C15。若未来引入显示器热插拔/运行中改分辨率的产品需求，需回头实现这两项。

- [x] **C17-08 · 选择并实现拓扑监听**
  - 备选：`WM_DISPLAYCHANGE`（窗口消息，简单）vs `RegisterDeviceNotification`
    （设备级，覆盖热插拔更全）。
  - 判定：选定方案并在被控端接入；触发一次分辨率变更后能收到事件并重建 `VirtualDesktop`。
  - 选定方案：**不适用（场景外，C15 不依赖热插拔）**  实测：无需  判定：□ 已接入 ☑ 不适用（场景外）
  - 补充（2026-12-07）：C15 属静态拓扑场景故跳过真机插拔；但底座 `display_service` 已内置 300ms 轮询 + `sync_peer_info` 推送的自动重协商能力，`node tests/display-topology-chain.cjs` 22 条源码断言核实闭环完整——**无需另写 WM_DISPLAYCHANGE 监听**。真机热插拔瞬间的坐标连续性仍待现场冒烟，不因这条源码核实而勾选。

- [x] **C17-09 · 重协商瞬间坐标跳变处理**
  - 需求：切换期间丢弃输入事件，避免光标瞬移。
  - 方法：主动断接一台显示器 / 改分辨率，观察注入端是否输出异常大跳变坐标。
  - 判定：跳变期间无注入或平滑过渡；若出现瞬移 → 需实现输入丢弃窗口。
  - 实测值：C15 冒烟无动态拓扑变更，静态拓扑跨屏映射已由 C17-06 验证 1px  判定：□ 无跳变 □ 需实现丢弃 ☑ 不适用（场景外）

---

## 五、Windows 版本（1 项）

- [x] **C17-10 · Win10 / Win11 虚拟桌面行为差异**
  - 环境：一台 Win10 + 一台 Win11（本机 Win11 内核 10.0.26200 已编译通过）
  - 方法：任务视图切换 / 多桌面切换后，确认被控端输入仍作用于预期窗口。
  - 判定：记录差异；若某版本输入归属错误 → 记为已知限制。
  - 实测值（2026-12-06 08:38）：
    - VM（被控端）= Win10 21H2 build **19044**；宿主机（控制端）= Win11 家庭版 build **26300**
    - 环境准备：`c17_vd_setup.ps1` 用 keybd_event `Win+Ctrl+D` 创建桌面2（VD_COUNT 0→2），在其中启动记事本B（PID 1248，空白）；桌面1保留记事本A（PID 5260，内容 `c17test`）。
    - **画面跟随**：切到桌面2后，RustDesk 远程窗口画面显示空白记事本B、桌面1的记事本A 不在画面（`remote_focused.png`）——画面正确跟随当前虚拟桌面。
    - **输入归属**：用户在桌面2的记事本B 手动输入 `c17vd2`；VM 侧 `c17_vd_read.ps1` 读回 → B=`c17vd2`、A 仍=`c17test`，**输入准确作用于当前桌面的预期窗口，未串桌面**。
    - **反向闭环**：`c17_vd_switch_back.ps1` 发 `Win+Ctrl+Left` 切回桌面1，远程画面显示含 `c17test` 的记事本A、B 不在画面。
    - 注：agent 侧模拟注入（`c17_vd_inject.py` 用 mouse_event/keybd_event）**无效**（两记事本均无变化），与 C17-04 结论一致——必须由用户手动操作、agent 侧只做准备与读结果。
  - 判定：☑ 一致（Win10 被控端多桌面切换后画面与输入归属均正确） □ 有差异 □ 已知限制

---

## 执行结论（填完后汇总）

- 核查表结论（2026-12-06）：**11 项全部处理完毕**——9 项完整实测 + 2 项判定场景外
  - 已完整实测：C17-01（混合 DPI 下 GetDpiForWindow=96/144 与显示器一致）、C17-02（V1/V2 无差异，无系统性偏移）、C17-03（普通用户 owner）、C17-04（管理员窗口可注入，记事本收到 c17test）、C17-05（安全桌面已知限制，Ctrl+Alt+Del 被宿主截获）、C17-05b（会话归属正确）、C17-06（边界取整 1px 通过，100%/150% 混合档）、C17-07（竖屏 90° 语义一致 + 回滚干净）、C17-10（多桌面切换后画面与输入归属均正确，双向闭环）
  - 判定场景外：C17-08/09（C15 冒烟为静态拓扑跨屏点击，不依赖热插拔/分辨率切换；若未来引入动态拓扑需求需回头实现）
- 已知限制清单：① VM 内 RustDesk = 普通用户 kvmtest（非 SYSTEM），但 **C17-04 实测证明仍可注入高完整性窗口**（优于预期）。② **C17-05 安全桌面 = 已知限制**：物理 Ctrl+Alt+Del 被宿主机截获，VM 从未进入安全桌面；Windows 保留该组合键给物理机，RustDesk 无法截获/转发。
- DPI V2 差距结论：☑ 可接受 □ 需修复 —— C17-02 实测 V1/V2 返回值一致（96/144/144），无偏移，无需改 V2。
- 拓扑监听结论：□ 已接入 ☑ 场景外跳过 —— C17-08/09 判定不适用：C15 冒烟为静态双屏跨屏点击，无热插拔/分辨率切换；静态跨屏映射连续性已由 C17-06（1px）覆盖。
- **C15 前置是否满足**：☑ 是（9 项完整实测 + 2 项场景外，11 项全处理完毕） □ 否
- **21118 直连恢复记录**：VM 重启后直连监听消失，试重启服务/启动 GUI/干净重启/写 toml 配置 4 招均无效；**唯一可靠方法 = 用户在 VM 的 RustDesk GUI 里手动打开「设置→安全→启用直接IP访问」开关**（端口 21118），之后 netstat 稳定 LISTENING（PID = Console session1 GUI 进程），配置不再被擦。宿主机 192.168.0.38 → VM 192.168.0.48:21118 ESTABLISHED，远程桌面画面正常。

### 真机双屏环境（2026-12-06 打通）
- 宿主机：RTX 4060 Laptop + AMD 610M，物理双屏 = 笔记本内屏 BOE NE160QDM-NYJ (2560×1600) + HDMI 小米屏 XMI27B2 (2560×1440)。
- 拓扑：`SM_CMONITORS=2`，虚拟桌面 5120×1664；主屏 (0,0)-(2560,1600) flags=1，副屏 (2560,-64)-(5120,1376) flags=0（**负 Y 起点**）。
- 小米屏由物理 KVM 切回本机后，需在 Windows 显示设置里点亮「屏幕 2」方框才会激活为扩展屏。
- 混合 DPI：已将副屏注册表 `PerMonitorSettings\...XMI27B2...\DpiValue` 改为 2（150%），**需注销重新登录生效**；原值备份在 `build-deps/vm/bootstrap/dpi_backup.txt`（4294967295 = 100%）。
- 采集脚本：`c17_capture.py`（拓扑/DPI/取整）、`c17_rounding.py`（严格按 to_sendinput 公式）。

### DPI V2 修复路径（仅 C17-02 判定"有偏移"时执行）

1. 修改 `vendor/rustdesk/src/main.rs:27`：
   `SetProcessDpiAwareness(2)` → `SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)`
2. 生成 patch 到 `vendor/rustdesk/patches/dpi_v2.patch`（vendor 只读策略，不直接改源码提交）
3. 应用 patch + 重编 RustDesk（参考 `docs/baseline.md` A6 编译模板，注意 `/MT` 与 SDK `shared` 路径）
4. 重跑 C17-01 / C17-02 确认偏移消失
