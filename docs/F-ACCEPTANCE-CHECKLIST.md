# 阶段 F 应用映射验收清单（骨架）

> 依据 `docs/APP-MAPPING-DESIGN.md` §0 目标 G1–G5、F15 双模式集成验收。
> **规则**：勾选只代表"已有可复核证据并通过"，不填假数据、不以单测冒充真机。
> 状态：骨架（2026-12-07）。当前实现进度见 `docs/F-APP-MAPPING-IMPLEMENTATION.md`。

## 0. 判定口径

- **单测通过** ≠ **真机通过**：本阶段纯逻辑已有 112 项单测 + bridge 路由 35 项全绿（wgc-real feature 114 项），但 WGC 抓帧（interop + FrameArrived + 纹理读取调用链已编译验证，未真机跑）、真窗口枚举（Win32 调用链已编译验证，未真机跑）、SendInput 注入、焦点仲裁均需真机现场确认。
- 前置检查可用 `powershell -ExecutionPolicy Bypass -File tests/f-acceptance.ps1`（脚本骨架，ASCII-only 以兼容 PowerShell 5.1；前置不满足退出码 2 = SKIP，不自动勾选）。
- 延迟目标：映射窗口操作端到端中位数 ≤ 50ms（设计 §7 F15）；采样方法沿用 `docs/LATENCY-MEASUREMENT-DESIGN.md`，用自有时间戳，不用不足样本造数。
- 前置条件：~~D10 并发会话收尾~~ ✅、~~bridge 路由接入~~ ✅、~~WGC interop 缺口~~ ✅、~~FrameArrived + 纹理读取~~ ✅（调用链编译验证）、GUI 通道恢复。未满足前，下列真机项一律不勾选。

## 1. 目标验收（G1–G5）

- [ ] **G1 现有 KVM 功能零回归**
  - 判定：C15/D10 既有验收结果不因应用映射改动变化；`cargo test -p kvm-handoff -p kvm-bridge` 全绿；KVM 热键切换、跨 DPI 无跳变复测通过。
  - 证据要求：复测记录 + 测试输出；当前 KVM 基线见 `docs/baseline.md` 更新 8/13。

- [ ] **G2 指定应用窗口映射可交互**
  - 判定：A 机打开记事本 → B 面板挂载 → B 看到实时画面；点击/键盘作用于 A 的窗口，B 本机应用不受影响。
  - 前置：F4 WGC 真抓帧 + F6 帧传输 + F7 渲染 + F8 输入注入。
  - 当前：**部分已验（2026-12-28 VM 跨机）**：A（VM Win11 记事本）`app_attach` 真实 HWND → `wgc_publish` 真实采集 → 跨机帧通道 → 主机渲染端口收到 758×514 实拍帧并核对；**B→A 真实点击/键盘注入与面板交互未验**（见 `VERIFY-2026-12-28-VM-CROSS-MACHINE.md`）。

- [ ] **F10 子窗口跟随（设计 §4.1，最大难点）**
  - 判定：A 机记事本打开「另存为」对话框 → B 端映射窗口内可见该对话框并可点击/输入/关闭；二级确认框同样可见；下拉菜单可见。
  - 前置：F4 WGC 真抓帧 + 枚举端提供 `owner`/`z`/`popup` 元数据 + `diff_tree` 驱动 WGC item 增删 + F8 注入。
  - 边界：跨进程弹窗（系统文件对话框由 explorer 宿主）第一版明确不支持，应给出「该窗口不在映射范围」提示而非静默丢失。
  - 当前：`compose_tree` / `owner_reaches_root` / `union_bounds` / `hit_test` / `canvas_to_client` / `diff_tree` 12 项单测通过；**真机未做**。

- [ ] **G3 焦点即切换**
  - 判定：焦点进入映射窗口 → 输入去 A；焦点离开 → 本地处理，无需热键；按住 Ctrl 切焦点，A 无残留 Ctrl。
  - 前置：F9 仲裁运行时接入 + handoff 修饰键释放联动。
  - 当前：`SessionArbiter` 状态机单测通过（7 项），运行时未接。

- [ ] **G4 与 KVM 热键共存**
  - 判定：KVM 热键切到 RemoteFull 时 appstream 输入被硬丢弃；切回 Local 时挂载恢复。热键与焦点切换交替 10 轮无串扰。
  - 当前：`remote_full_drops_app_input` 单测通过；10 轮交替真机未做。

- [x] **G5 被遮挡仍可见**（2026-12-28 VM 跨机）
  - 判定：A 机目标窗口被其他窗口盖住，B 画面不受影响（WGC 抓 DWM 合成前内容）。
  - 当前核验：VM 内另一记事本置顶 1020×760 完全盖住目标记事本（目标缩至 600×400），`wgc_publish` 仍采到 590×395 JPEG，主机 `frame_view_probe` 带配对码经渲染口收到并核对画面完整。证据：`out/verify-2026-12-28/vm_occluded_capture.jpg`、`docs/VERIFY-2026-12-28-VM-CROSS-MACHINE.md`；B 端为探针而非 launcher GUI。

## 2. 启动交互验收

- [ ] **V1 面板 Attach（F16）**：B 面板列 A 机窗口，点选挂载，延迟 ≤ 50ms；关闭映射窗口 → detach。
- [ ] **V2 白名单（F18）**：配置 `published.json` 后面板只显示白名单项；空白名单退化为全量。
- [ ] **V3 快捷方式 Launch（F17）**：B 双击 `.kvmapp` → A 启动应用 → B 自动出现映射窗口；重复同 seq 不开第二个进程；三种失败路径（不存在/需提权/超时）有明确提示。

## 3. 多对端验收（R-APP-1/2/3）

- [ ] **R-APP-1**：seat 1 与 seat 2 间切换对端选择器，窗口清单随之变化。
- [ ] **R-APP-2**：seat 1 挂载后切 seat 2，出现「切过去」提示；点击后回到 seat 1 且挂载仍在；同名窗口显示 `(PID n)` 消歧。
- [ ] **R-APP-3**：取消挂载弹确认；勾选不再询问后设置页可改回。

## 4. 边界与风险项

- [ ] **子窗口跟随（F10）**：A 机打开「另存为」对话框，B 端可见可交互（限同进程窗口）。
- [ ] **最小化保持（F11）**：A 目标最小化后 B 画面保持；WGC 仍出帧。
  - 2026-12-28 VM 实测：`SW_MINIMIZE` 后 `wgc_publish` 6 秒 `sent=0 bytes=0`（不出帧、不推黑帧，B 不会收到黑屏）；「保持上一帧」依赖渲染端保留最后有效帧，**未走 launcher 验证**；若判定要求最小化后仍持续出新帧，则当前不满足，待产品确认。
- [ ] **独占全屏降级（F11）**：目标进入独占全屏 → 自动 detach + 提示切 RemoteFull。
- [ ] **UAC 提示（F13）**：安全桌面 / UAC 弹窗 attach 返回明确拒绝提示（`SwitchToFullDesktop`）而非黑屏；高完整性普通窗口默认 `WarnButAllow`（C17-04 实测可注入），严格模式才拒绝；跨进程弹窗提示 `WindowOutOfScope`。设计稿原「IL 低于当前进程则拒绝」方向写反，已按 UIPI 纠偏。
  - 2026-12-28 VM 跨机已验：explorer 宿主 `#32770`「运行」对话框 attach → `app_error: attach_denied: cross_process` 且未挂载；High IL 记事本默认放行（`WarnButAllow` 允许，但 bridge 尚未把该提示回传客户端）。**UAC 安全桌面弹窗仍未验证**（非交互通道无法触发/枚举安全桌面），见 `VERIFY-2026-12-28-VM-CROSS-MACHINE.md`。
- [ ] **混合 DPI 精度（F8）**：DPI 96/144 下点击误差 ≤ 2px。注意 F12 已纠偏——RustDesk 侧锁 system（C15 实测），appstream 侧独立声明 V2。

## 5. 当前状态小结（如实）

- **已完成**：纯逻辑层 112 项单测（arbiter 7 / boundary 6 / capture 7 / capture_policy 5 / enum_windows 7 / filter 5 / frame 11 / launcher 8 / panel 6 / permission 8 / protocol 5 / publish 5 / session 12 / transport 6 / window_tree 12 / wgc_native 1 / 基础 2）+ bridge 路由 35 项（app_router 8 / app_messages 5 / 原有 22），部分覆盖 G3/G4 的**状态决策**，非运行时。wgc-real feature 下 114 项（wgc_native 5 项 + enum_windows_win 编译验证）。
- **未完成**：真机项（G1 复测、G2 交互侧、G3/G4 运行时、启动交互、多对端、边界）。2026-12-28 已在 VMware Win11 VM × 本机完成跨机验证：G5 勾选；G2 采/传/显部分、F13 跨进程拒绝与高完整性放行、F11 最小化行为已有 VM 证据（见 `VERIFY-2026-12-28-VM-CROSS-MACHINE.md`）；UAC 安全桌面、多屏/混合 DPI、B→A 注入、延迟仍待真机。
- **不勾选理由**：WGC 采集全链（interop + FrameArrived + 纹理读取）与真窗口枚举已编译验证但未真机跑、SendInput 未注入、托盘 UI 未做、bridge effect 除 app_list 外只记日志未驱动采集端。D10、bridge 路由、interop、FrameArrived、真枚举五项前置已完成。不以单测或配置就绪冒充通过。

## 6. 勾选流程

每项勾选时必须同时满足：
1. 有真机操作记录（时间、环境、步骤）；
2. 有可复核证据（截图/日志/延迟采样文件）；
3. 证据路径写进该项"当前核验"行；
4. 延迟类指标写明样本数与中位数，不用单次结果。
