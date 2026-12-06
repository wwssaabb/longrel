# 阶段 F 应用映射实施记录（Wave F0 起步）

> 状态：F1/F2 完成、F3 纯逻辑与协议类型完成；F12 决策纠偏完成。WGC 采集/渲染/输入/面板待续。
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

## 下一步（F3 剩余 + F4 起）
1. 待 D10 并发会话收尾 → bridge 接入 `app_list/app_windows/app_attach/app_detach/app_input/app_focus` 路由 + 跨连接 seq 去重集成测试。
2. F4：`#[cfg(windows)]` WGC 采集骨架（IGraphicsCaptureItemInterop + D3D11 frame pool）。本机无 dotnet，C# 原型路线排除，直接 Rust。
3. F6/F7：帧传输通道 + B 端映射窗口渲染。
4. F8/F9：输入转发 + 三态焦点仲裁（含修饰键释放复用 handoff）。
5. F16：B 机应用面板（V1 Attach 启动入口）。
