# 全项目审视与测试报告（2026-12-08）

> 审视对象：`remote-desktop-kvm`（Longrel）全仓库 —— 5 个 workspace crate + 9 个 HTML 页面 + 交付脚本 + 39 份文档
> 审视方法：静态通读 + 关键路径实测（无头 Chrome 真实驱动 / Python 复算 / Node 脚本真实运行）+ 三路并行深审（Rust 内核 / Launcher 与交付链 / 前端 UI）
> **一句话结论：逻辑分层与 fail-closed 纪律是这个项目的真本事，测试底座（539 个测试函数、注入式时钟/进程/端口）也确实扎实；但"接线层"普遍没接完 —— 4 个 P0 缺陷全部集中在「协议与进程、锁与线程、清单与签名、两套前端与文档」的接缝处，而不是算法本身。**

---

## 0. 规模与基线事实（全部实测）

| 指标 | 数值 | 采集方式 |
|---|---|---|
| 自研 Rust 代码 | **22,998 行**（不含 `vendor/`、`target*`） | `find … wc -l` |
| 测试函数 | **539 个**（`#[test]`） | `grep -c` |
| 断言 | **1,504 处** | `grep -c assert` |
| 文档 | 39 份 / **440 KB** / 6,439 行 | `du`、`wc` |
| Git 提交 | 165 条，单分支 `main` | `git log` |
| 已跟踪文件 | 1,215 个，其中 **1,006 个在 `vendor/rustdesk-old/`** | `git ls-files` |
| 工具链 | 根 `1.84.0`，`launcher/src-tauri` 独立 `stable` | `toolchain.toml`、`rust-toolchain.toml` |
| 本机可验证性 | **无 `cargo`/`rustc`**（`cargo: command not found`，无 `.cargo`/`.rustup` 目录） | `command -v`、PATH 全量检索 |

**审视限制（必须声明）**：本机没有 Rust 工具链，因此 **`cargo build` / `cargo test` / `clippy` 全部未执行**。Rust 侧结论来自静态通读 + 全仓 `grep` 交叉验证（调用点缺失这类结论不依赖编译器），并在下文逐条标注「已验证 / 静态推断」。前端与脚本侧结论全部有真实运行输出。

---

## 1. P0 阻断级问题（9 条）

### P0-1 组件更新清单无签名验证 —— 整条 G8 更新链没有可信根

- `launcher/src-tauri/src/manifest_fetch.rs:26-33`
- `launcher/src-tauri/src/main.rs:777-784`

`validate_manifest_bytes()` 只做 `parse_manifest`（结构）与 `missing_source_info`（GPL 占位符自检），**没有 minisign 验签**；`fetch_manifest_core()` 拿到文本后直接 `save_manifest_atomic()` 覆盖本地清单。

对比之下 G7 对自己是验签的：`updater.rs:90` 的 `verify_signature()` + `main.rs:623` 的 `verify_signature(&bytes, &update.signature, &pubkey)`。

**后果链**：清单 URL 是 `https://github.com/wwssaabb/longrel/releases/latest/download/component-manifest.json`（`manifest_fetch.rs:16-17`）。仓库、账号、CDN、TLS 任一环节被拿下，攻击者即可写任意 `asset` + 任意 `sha256`。而 `kvm_component_apply` 的完整性校验是"文件 == 清单里的 sha256"，**参照物本身是攻击者写的** —— 哈希校验等于没有。

**修法**：清单随包发布 `component-manifest.json.minisig`；`validate_manifest_bytes` 增加 `verify_signature(bytes, sig, updater_pubkey)`（`main.rs:565` 已有现成取公钥的函数），验签失败不落盘。

---

### P0-2 缺 SHA-256 的组件仍被放行替换（只有 Deskflow 被硬拦）

- `launcher/src-tauri/src/component_updater.rs:256-265`
- `launcher/src-tauri/src/main.rs:1003-1005`、`main.rs:1030`

```rust
// component_updater.rs:256
if name == COMPONENT_DESKFLOW && entry.sha256.is_none() { blockers.push(...); continue; }
if entry.sha256.is_none() { warnings.push("组件 X 未提供 SHA-256…"); }   // ← 只是 warning
```

`bridge` / `handoff` / `launcher` 都不在硬拦名单里；`main.rs:1003` 用 `if let Some(h) = &action.sha256 { … }`，`None` 直接跳过；`main.rs:1030` 的 `replace_binary(source, dest, hash.as_deref())` 同样放过。`ready = blockers.is_empty()` 仍为 `true`。

**与 P0-1 组合成完整 RCE 链**：伪造清单时连哈希都不用编对，`asset` 留空 `sha256` 即可让 `kvm-bridge.exe` 未经任何校验落到安装目录并被执行。

**修法**：把 `:260` 的 `warnings.push` 改为 `blockers.push`（对所有走 `replace_binary` 的组件）；`main.rs:1003` 改成 `let expected = action.sha256.as_deref().ok_or_else(...)?`。

---

### P0-3 watchdog：第一次退避等待之后永久 Noop，崩溃不再被拉起

- `launcher/src-tauri/src/watchdog.rs:133`（守卫）、`:169-174`（Waiting 分支）
- `launcher/src-tauri/src/supervisor.rs:220-222`（`check_health` 立刻置 Failed）

```rust
// watchdog.rs:133
if *sup.state() != RunState::Running { return TickOutcome::Noop; }
```

时序（已验证代码路径）：
1. 首次崩溃 → `check_health` 置 `Failed` → `last_restart == None` 跳过退避 → `restart()` 成功 → `state = Running`，`attempts = 1`。
2. 退避窗内再崩 → `check_health` 置 `Failed` → `elapsed < needed` → 返回 `Waiting`（`:170`），**状态停在 Failed**。
3. 下一 tick（2 秒后）→ `state != Running` → **`Noop`，此后永远 Noop**。

`restart()` 返回 `Err` 时走 `TickOutcome::Failed`（`:186`），而 `restart()` 只有成功才置 Running（`supervisor.rs:239`），所以一次重启失败也会让守护永久停摆。

**测试为什么没抓到**：`tests/watchdog.rs:127-141` 断言到 `Waiting` 就结束，**没有第三次 tick**；`gives_up_after_max_attempts`（`:164-180`）把时间推进 `+10s` 刻意绕开退避窗，永远走不到 Waiting 分支。典型的"测试绿、真实路径没跑到"。

**修法**：`RunState` 拆出 `Crashed` / `Degraded` 与终态 `Failed`；或让 `check_health` 只返回死进程列表、不改 `state`。最小改动：`waiting` 分支前把 `self.state` 复位为 `Running`。**必须补一条"Waiting 之后再 tick 仍能 Restarted"的测试。**

---

### P0-4 `updating` 标志在 early-return 路径泄漏 → 更新失败后看门狗永久停摆

- `launcher/src-tauri/src/main.rs:1015`（置 true）、`1066`、`1070`（提前 `?` 返回）、`1086`（才复位）
- 回滚路径同型：`main.rs:1105`、`1110`、`1122`

```rust
rt.updating = true; rt.supervisor.stop()?; …   // 1015
replace_binary(...)?;                          // 1024
save_config(...)?;                             // 1032
let warnings = prepare_runtime_files(&new_config)?;   // 1066 ← 这里失败即泄漏
…
rt.updating = false;                           // 1086 只有走到这里才复位
```

`prepare_runtime_files`（`main.rs:528-562`）要写 `%APPDATA%\Longrel\seats.json`、deskflow 的 `server.conf` / `longrel.conf`、`RustDesk2.toml`。磁盘满、被杀软占用、配置只读都会让 `?` 提前返回 → `updating` 永远为 `true` → `spawn_watchdog_thread`（`main.rs:119-121`）每 2 秒 `continue`，守护彻底失效，**用户没有任何提示**。

**修法**：RAII guard（`impl Drop` 复位），或把 `(1015..1086)` 整段包进闭包并在出口无条件复位。

---

### P0-5 帧通道 accept 单线程串行 + 无读超时，一条僵死连接即让整条通道下线

- `appstream/src/frame_channel.rs:220-250`（`serve_frames_gated`）、`:192-204`（`serve_connection`）

`for stream in listener.incoming()` 之后**在当前线程内**同步调用 `serve_connection`，其内部 `read_frame` 是阻塞读且**全仓 `appstream/src` 无 `set_read_timeout`**（只在 `#[cfg(test)]` 里有）。任何连上 38118 却一个字节都不发的连接（健康探测、半开连接、恶意 `nc`）会永久占住 accept 循环 → 真正的采集端连不进来。

注释（`:218`）声称"单条连接的读错误不再终止 accept 循环"，但**阻塞在这里根本产生不了错误**。

**修法**：`accept` 后 `set_read_timeout(2s)`；`spawn` 每连接处理线程（`serve_render_channel:138` 已是这个范式，帧通道没跟上）。

---

### P0-6 bridge 控制口同样单线程串行 accept + 无读超时（实测复现）

- `bridge/src/lib.rs:315-337`（accept 循环）、`:444-462`（`handle_client`）

`handle_client` 在 `for stream in listener.incoming()` 内同步执行，直到该连接 EOF。内部含阻塞 `read_line`（无超时）、`capture.begin` 最长 5 秒、`SendInput`、socket 写。`bridge/src` 全目录 `set_read_timeout` 命中数 **0**。

**实测复现**（Python 模拟同构 accept 循环，不打真实端口）：

```
攻击者连上不发数据 → 正常客户端 connect 成功但 1.5s 内拿不到 ack
输出：正常客户端被堵：TimeoutError timed out
```

launcher 的 `app_transport.rs:51` 是"连上→发→读→3 秒超时"的长连接模式；一个面板开着，Deskflow 的短连接 hook 就连不进来 → 热键切换静默失效。

**修法**：`set_read_timeout` + 每连接 `thread::spawn` + 连接数上限。

---

### P0-7 持 `BridgeState` 大锁执行全量 `EnumWindows`，整机桥接被冻结数百毫秒

- `bridge/src/lib.rs:528-531` → `bridge/src/app_router.rs:110-118` → `appstream/src/enum_windows_win.rs:221`

```rust
let app_out = {
    let mut st = state.lock().unwrap();
    st.app_router.route(&probe)          // ← 内部对 app_list 直接 p.list_windows()
};
```

`list_windows` 是 `EnumWindows` + 逐窗口 `IsWindowVisible` / `GetWindowTextW` / `OpenProcess` + `QueryFullProcessImageNameW` / `DwmGetWindowAttribute ×2`。单次典型 50–500 ms。期间 `state` 锁被独占：KVM 的 `switch` / `keyup`（`:656`）、`app_stats`（`:475`）、新连接取 `frame` / `input_executor`（`:455`、`:457`）全部排队。

**用户现象**：点一次"刷新窗口列表"，跨机热键切换和键释放卡住，严重时 Ctrl 粘键。

**修法**：`route` 只做状态机；`RequestWindowList` 的枚举搬到锁外（锁内先取 `Arc<dyn WindowListProvider>`，释放后 `list_windows()`）；或改成后台线程定时刷新 + `app_list` 只读缓存。

---

### P0-8 `ui-product/app-panel.html` 已实测可执行的 DOM XSS（对端名称/地址直拼 innerHTML）

- `ui-product/app-panel.html:100-103`、`:106-107`、`:113-114`、`:173`

```js
$('peer').innerHTML = v.peers.map(p =>
  '<option value="' + p.seat + '"' + … + '>' + p.seat + ' ／ ' + p.name + ' ／ ' + p.address + …)
```

数据来源链：`launcher/src-tauri/src/app_panel.rs:81-86`（`name: seat.name.clone()`、`address: config.peer_address.clone()`）← `%APPDATA%\Longrel\config.json` 的 `seats[]` ← 设置页输入框（`ui-product/index.html:300`）← `config_save`（`main.rs:156`）**无任何格式校验**（`config.rs` 无 `validate` / `parse::<IpAddr>`）。

同时 `launcher/src-tauri/tauri.conf.json:33-35` 是 `"csp": null`（等于关掉 CSP），`launcher/src-tauri/capabilities/` 目录**不存在**。

**实测证据**（无头 Chrome + `Page.addScriptToEvaluateOnNewDocument` 注入桩 invoke）：

```json
{"nameXss":true,"addrXss":true,"peerImgs":2,"offlineImgs":0}
```

同一函数里 `:131` 的 `escapeHtml(w.label)` **成功挡住了**窗口标题注入（`__XSS_LABEL__` 未执行），形成清晰对照 —— **问题不是能力缺失，是这一处漏了**。

**升级路径**：`bridge/src/lib.rs:794-806` 的 `state` 响应已经回显 `seats[].name`。一旦 `SeatTable.register()` 接上对端上报的设备名（当前生产代码无调用点，仅 tests 调用），立刻从 self-XSS 升级为跨机 XSS。而拿到脚本执行后可直接 `invoke('config_get_password')`（`main.rs:196` 返回**解密后明文密码**）。

**修法**：`p.name` / `p.address` / `name` 全部走同文件已有的 `escapeHtml()`；`<option>` 改 `createElement` + `textContent`；`config_save` 增加 `peer_address` 格式校验；`csp` 配真实策略。

---

### P0-9 `ui/hotkey-settings.html` 已实测可执行的持久化注入（localStorage → innerHTML）

- `ui/hotkey-settings.html:302`（`row.keys.innerHTML = keysHTML(...)`）、`:290-296`（`keycap` 直拼）、`:248`（`readStore`）、`:601`（只校验 `Array.isArray` 与长度，**不校验元素类型**）

**实测证据**（先写 localStorage 再 reload）：

```
写入 localStorage['longrel.hotkeys'] = {toggle:['Ctrl','Alt','<img src=x onerror="window.__XSS2__=1">']}
刷新后：{"xss":true,"imgs":1}
```

对照：`ui/main-window.html:1147-1161` 的 `formatHotkey` 全用 `createElement` + `textContent`，`?hk=` URL 注入实测**未执行**（img 计数 0）。同一个仓库里两种写法并存。

**修法**：`keycap()` 改 DOM API；`readStore()` 逐元素校验 `typeof x === 'string' && x.length < 24`。

---

## 2. P1 重要问题（48 条）

### 2.1 安全与权限

| # | 位置 | 问题 | 修法 |
|---|---|---|---|
| P1-1 | `appstream/src/frame_endpoint.rs:109-114`、`bridge/src/lib.rs:327-330`、`appstream/src/wgc_native.rs:135` | 三端口（38117/38118/38119）**无鉴权**，"私网即准入"；`--control-lan` 后同网段任何人可 `app_attach` → `app_focus` → `app_input` 驱动本机键鼠。且 `window_id` **完全未校验**，可指定任意 HWND（含高完整性窗口） | ① 一次性 token/PAKE 握手；② `app_attach` 必须命中"最近一次 `app_list` 实际返回过的 WindowId 集合"（服务端持有，不信客户端）；③ 把 `permission::evaluate_attach` 接进 attach 路径 |
| P1-2 | `appstream/src/permission.rs:64-88`、`appstream/src/lib.rs:39-41` | `evaluate_attach` / `is_blocked` **零非测试调用点**（已 grep 确认）。注释承诺的"安全桌面硬拒绝"、"`strict_admin_gate`"都不在任何真实路径上 | 在 `bridge/src/lib.rs:548` 之前插入判定，`Deny` → 回 `app_error` |
| P1-3 | `launcher/src-tauri/src/main.rs:156-166` | `config_save(config: AppConfig)` 整份回写、**零校验**：`role` 是 `String`（拼成 `"Controlled"` 会静默当控制端）、`seat_limit` 无范围、`components` 可被前端写高版本号让某组件永不更新 | 加 `validate(&config)`：role 枚举化、seat_limit clamp、`components` 只允许 G8 自己写 |

### 2.2 状态机正确性

| # | 位置 | 问题 | 修法 |
|---|---|---|---|
| P1-4 | `bridge/src/lib.rs:677-685` vs `:686-708`；`handoff/src/lib.rs:84-95`、`:113-137` | `switch` 走 `on_switch_with_modifiers`，该方法把 target 硬编码成 `if seat == 0 { 1 } else { 0 }`，**忽略消息里的 `seat` 字段、也不经 `seat_table` 校验**；`switch_to` 有绑定校验。两条路径可达状态集不同。seq 幂等三处判据不一致：`handoff:85`/`:99` 用 `==`、`handoff:113` 用 `==`、`bridge:657` 用 `<=` | 删掉二值翻转语义，`switch` 也走 `on_switch_to_with_modifiers(seq, seat)` 并复用同一套座位校验；幂等统一成 `seq <= last_seq` |
| P1-5 | `bridge/src/lib.rs:677-685`；`appstream/src/session.rs:135-145` | `handle_kvm_switch` **全仓无生产调用者**（只有两个测试）。热键切整屏时 `arbiter.mode` 仍停在 `RemoteApp` → RustDesk 一路注入 + `app_input` 一路注入，**双路 SendInput 打同一桌面**（按键重复、鼠标乱跳） | `switch` / `switch_to` 分支同步调 `handle_kvm_switch`，`seat != 0` 时对当前挂载窗口 `release_focus()`；补端到端测试 |
| P1-6 | `appstream/src/session.rs:66-68` / `:135-137` | `handle()` 与 `handle_kvm_switch()` 共用同一个 `self.last_seq`，与 `bridge/src/lib.rs:121` 注释宣称的"独立 seq 水位"矛盾。一旦按 P1-5 接线，KVM `switch(seq=100)` 会让所有 `seq<=100` 的 `app_input` 被判 stale | 拆成 `app_seq` / `kvm_seq` 两个水位 |
| P1-7 | `appstream/src/arbiter.rs:58-67` | `focus_enter` 在被拒绝时**仍然修改 `mounted`**（`:63`），违反"拒绝零副作用"。协议层认为什么都没发生，仲裁器认为换人了 | 先判定后写入；跨窗口 focus 显式 `Reject` |
| P1-8 | `handoff/src/seat_table.rs:86-91` + `bridge/src/lib.rs:691-694` | `device_at` 返回 `(name, connected)`，但调用点只判 `.is_some()` —— **可切到已离线座位**。切过去后 `owner=Remote` 而无实际被控端，`geometry()` 拿到本机窗口 → "以为在控远端、实际在本机乱点" | 判据改成 `table.device_at(seat).map(|(_, c)| c).unwrap_or(false)`；离线座位回 `seat_offline` |

### 2.3 资源与并发

| # | 位置 | 问题 | 修法 |
|---|---|---|---|
| P1-9 | `bridge/src/local_capture.rs:95-155` | `begin()` **持槽位锁**做 `recv_timeout(5s)` 与 `worker.join()`。同锁被 `window()`（`:86`，`app_stats` 读路径）与 `end()` / `shutdown()` 使用 → 一次挂载阻塞 5 秒内所有 `app_stats` 与 detach | 锁内只 `take` 出旧值，释放后等待，最后重新取锁写回 |
| P1-10 | `appstream/src/wgc_native.rs:283-284` | `device.GetImmediateContext().expect(...)`，执行者是 `local_capture.rs:117` spawn 的 worker。panic 后 `result_tx` 永不发送 → `recv_timeout(5s)` 干等后返回**不含真实原因的"启动超时"**，worker 已死、槽位永久空转 | 改返回 `Result` 并通过 `result_tx` 回传；worker 闭包加 `catch_unwind` 兜底 |
| P1-11 | `appstream/src/frame_view.rs:419` | `stream.try_clone().expect("clone 流失败")` panic → `stats.connected` 卡在 `true`（`:414` 已置位），UI 显示"已连接"但永远无帧，`Drop` 只 `request_stop()` 没人重启 | 改成 `match`，失败置 `connected=false` 走退避重连 |
| P1-12 | `appstream/src/frame_view.rs:353-360` | `connect` **不幂等**，每次 `stop.store(false)` + `spawn`。两个线程共享同 `stop` 与同 `latest` → 各建一条 TCP、同帧计两次、退避互相干扰。目前靠调用方（`main.rs:1344` 注释）在 UI 层防住 | 加 `receiver: Mutex<Option<JoinHandle>>`，`compare_exchange` 后再 spawn |
| P1-13 | `appstream/src/frame_publisher.rs:408-413`；`wgc_publisher.rs:403-417`、`:303-305` | `publish_frames` 遇 IO 错误直接 `return Err` **不重连**；结果塞进 `outcome`，但 `CapturePublisher::stop()` **无任何调用者**，`first_capture_error()` **无读取点**。现象：网络抖动一次画面永久黑，`app_stats` 里 `capture.window` 还在（线程活、发布死） | 加有限次退避重连；`app_stats` 暴露 `capture.publish_error`；`Drop` 里读一次 `outcome` 打日志 |
| P1-14 | `bridge/src/input_executor.rs:124-134` | `self.raised_topmost.store(!already, …)`：第二次 focus 同一窗口时 `already=true` → 存 `false` → `unfocus` 的 `swap(false)` 拿到 `false` 直接 return → **窗口被永久钉在最前** | 改成只置位不清除：`if !already { store(true) }`；或 `focus` 开头 `if self.focused_hwnd == Some(hwnd) { return; }` 幂等 |
| P1-15 | `launcher/src-tauri/src/main.rs:110-132` | watchdog 线程**持 `state.runtime` 锁**做 `TcpPortProbe` 4 端口 × 250ms = 最坏 1 秒。这一秒内所有 `kvm_state` / `kvm_health` / `kvm_start` / `app_panel_*` 全部阻塞 | 锁内 clone 快照 → 释放 → 探测 → 再取锁写回；或把自检降频到 10 秒 |
| P1-16 | `launcher/src-tauri/src/main.rs:1827-1903` | `.run(generate_context!())` **无 `.build().run(|app, event|…)`、无 `RunEvent::ExitRequested`、无 `CloseRequested`**；也无 `single-instance` 插件。关窗口后三进程继续跑 → 重开启动器报"端口被占用"；双实例互相停对方进程 | 接 `RunEvent::ExitRequested` 做 `supervisor.stop()`；接 `tauri_plugin_single_instance` |
| P1-17 | `launcher/src-tauri/src/supervisor.rs:273-276` | `terminate` 只 `child.kill()` **不 `wait()`**。`kvm_component_apply`（`main.rs:1016` 停进程、`1029` 立刻 `replace_binary`）此时目标 exe 可能仍被占用 → `fs::rename` 失败 → 整轮回滚。且不清理进程树（`rustdesk.exe` 子进程存活） | `kill()` 后 `let _ = child.wait()`；强杀场景走 `taskkill /PID .. /T /F` |
| P1-18 | `launcher/src-tauri/src/component_updater.rs:405` | RustDesk 目标在 `C:\Program Files\RustDesk\`（`main.rs:657` 的 `resolve_rustdesk_path`），而 launcher **无 `requireAdministrator`**、Tauri NSIS 是按需提权 → `fs::copy` 必然 Access denied → 每次尝试都先停全部进程再失败回滚。用户感知"点更新 → 断一次 → 什么都没变" | RustDesk 改走无交互安装器 + `ShellExecuteW` `runas` 提权；或 apply 前检测目标目录可写，不可写就明确报"需管理员" |

### 2.4 功能空转（"看起来实现了"）

| # | 位置 | 问题 | 证据 |
|---|---|---|---|
| P1-19 | `bridge/src/local_capture.rs:227-231` | `encode_config(_border)` **直接写 `border: None`**，注释承认"保留参数只为不改调用签名"。`set_border` 存进 `self.border` 的颜色**从未被读**。`AppAccent` 对合法值回 `Ok` → 客户端收 `app_ack` 以为生效 | 已读源码确认 |
| P1-20 | `bridge/src/window_highlight.rs`（313 行）、`bridge/src/highlight_pixels.rs`（131 行） | 两个模块**零构造点**（全仓 `WindowHighlight::start` 无调用）。"自绘高亮框"既没画进 JPEG 也没画在桌面上 | 已 grep 确认 |
| P1-21 | `ui-product/index.html:76-79`、`launcher/src-tauri/src/main.rs:1790-1830` | UI 仍暴露"映射强调色 / 恢复默认"控件，`app_panel_set_accent` 仍写盘并回 `AccentResult { effective, remote: "synced" }` —— **整条链路承诺一个 P1-19/P1-20 已停用的能力** | 已读源码确认 |
| P1-22 | `appstream/src/arbiter.rs`、`boundary.rs`、`permission.rs`、`window_tree.rs`；`bridge/src/window_highlight.rs`、`highlight_pixels.rs` | **6 个孤岛模块共 1,164 行**（含 26 个测试）无任何生产消费者，只在 `appstream/src/lib.rs` 被 `pub use` 出去 | 已 grep 确认 |
| P1-23 | `mapping/src/lib.rs` 的 `client_to_host` / `fit_transform` / `VirtualDesktop` / `monitor_at` | **整屏 KVM 坐标映射链在自研代码里零生产调用**（非 mapping crate 内、非测试的引用数 = 0）。整屏链路实际完全由 RustDesk 承担，本仓库只在 Dart 层加了 `_kvmPointOnMonitor` 空洞校验（`vendor/rustdesk/patches/mapping_integration.patch`） | 已 grep 确认 |
| P1-24 | `launcher/src-tauri/src/main.rs:625-628`；`:63`、`:132` | `update-installed.pending` **只写不读**（设计里的"下次启动自检"没落地）；`health_summary` **只写不读**（`kvm_health` 自己重算，`main.rs:404-455`） | 已 grep 确认 |

### 2.5 交付链

| # | 位置 | 问题 | 修法 |
|---|---|---|---|
| P1-25 | `installer/generate_wxs.py:23-24`、`installer/publish_release.py:42` | 打包与发版**只取 `target/debug` 产物**。`build.sh:8` 的注释说"见 generate_wxs.py 选 debug/release"，但该文件**没有任何 debug/release 开关**。后果：交付未优化二进制，且 `main.rs:1` 的 `windows_subsystem` 在 debug 下不生效 → 双击弹控制台 | 加 `--profile {debug,release}`（默认 release）；release 模式缺产物 `sys.exit(1)` 而不是 WARN 跳过 |
| P1-26 | `installer/build.sh:52` | `-d Version=0.1.1.0` **硬编码**，与 `Cargo.toml:16`、`tauri.conf.json:4`、`publish_release.py --version` 四处版本源互不校验。发 0.2.0 时忘改 → MSI 仍是 0.1.1.0，与 `latest.json` 不符，且同版本号让 MSI 升级判定失效 | 从 `Cargo.toml` 提取版本；开头断言三处一致 |
| P1-27 | `installer/Longrel.wxs:13-15` | 有 `UpgradeCode` 但**无 `<MajorUpgrade>`**（已 grep 确认）。覆盖安装会提示"已安装另一个版本"或形成两套组件 | 加 `<MajorUpgrade DowngradeErrorMessage="…" Schedule="afterInstallValidate" />` |
| P1-28 | `installer/Longrel.wxs:13-21` | `Package` **无 `Platform` 属性**，`build.sh` 无 `-arch x64` → 按 x86 包编译 → `ProgramFiles6432Folder` 解析到 **Program Files (x86)**，而里面全是 64 位 exe | `<Package … Platform="x64">` 或 `-arch x64` |
| P1-29 | `installer/generate_wxs.py:26-31` | 缺 `msvcp140.dll` / `vcruntime140*.dll`（或 VC_redist 引导）→ 干净 Win10 上 `deskflow-core.exe` 直接"缺少 VCRUNTIME140.dll"；缺 `plugins/tls`、`plugins/imageformats`、`plugins/iconengines` | 递归收集 `plugins/` 全部子目录；补 VC++ 运行库 |
| P1-30 | `installer/generate_wxs.py:56-58` + `installer/Longrel.wxs:106` | 源目录不存在只 `print WARN` 并 `continue`（实测：`build-deps/vm` 缺失时 `collect()` 返回 6 个 license 文件、0 个 exe）；`build.sh:31-46` 的"校验源文件"只检查已写进 wxs 的 `Source=` → **永远通过**（实测 `missing: 0`）。而 `InstallRustDesk` 是 `Return="ignore"` → 装成功、无提示、整屏远程功能永久缺失 | `only` 里明确列出的文件缺失一律 `SystemExit`；改 `Return="check"` |
| P1-31 | `installer/build.sh`（CRLF）+ 仓库无 `.gitattributes` | 实测 `CRLF count: 60, LF total: 60`（100% CRLF）。bash 续行需 `\` 紧邻 LF，中间夹 CR 时**命令在该行就结束**，`-d Version=…` / `-ext …` 变成独立命令。MSYS/Linux 下 `build.sh` 在 `[4/4]` 阶段必炸 | 加 `.gitattributes`：`*.sh text eol=lf`、`*.py text eol=lf`、`*.yml text eol=lf`，并重新规范化 |
| P1-32 | `.github/workflows/ci.yml:10`、`:14` | 只跑 4 个 crate；**`kvm-appstream`（206 个测试、8,327 行）不在 CI**；无 `clippy`、无 `fmt --check`、无安装器 dry-run、不 `build --features app-windows`（缺该 feature 会让应用映射回 `no_window_provider`）→ **CI 绿了但发布产物是坏的** | 补 `-p kvm-appstream`；加 `clippy --workspace --all-targets -- -D warnings`；加 `build -p kvm-bridge --release --features app-windows` |
| P1-33 | `installer/fetch-wix.sh:19`、`:23`、`:32` | `curl -sS -L -x "$PROXY"`：无 `-f`（404 时把 HTML 存成 `.nupkg`）、**无哈希校验**、默认走本机代理 `127.0.0.1:59508`（别人机器必失败）；随后直接 `dotnet wix.dll` 执行下载来的 DLL | `curl -fsSL`；校验 NuGet `.sha512`；`PROXY` 默认置空 |
| P1-34 | `launcher/src-tauri/src/main.rs:1006-1008` + `installer/component-manifest.example.json:35` | 清单示例里 `"handoff": { "version": "0.2.0" }` **无 `asset`**。`build_update_plan` 对 `handoff` 不特判 → 生成 `Reinstall` 动作 → apply 的 preflight（`main.rs:992`）`ok_or_else("组件 handoff 未指定资产文件名")` → **用仓库自带示例清单发版，G8 协同更新 100% 失败** | `build_update_plan` 对无 `asset` 且无本地 exe 的组件直接 `skipped.push` |
| P1-35 | `installer/Longrel.wxs:81`、`:90` | `Scope="perMachine"` 的组件用 **HKCU** 做 KeyPath → 另一个用户登录时该组件"缺失"→ 每次启动触发 self-repair；卸载删的是第一个用户的键（ICE38/ICE43 类） | KeyPath 改 HKLM |

### 2.6 前端与可访问性

| # | 位置 | 问题 | 实测证据 |
|---|---|---|---|
| P1-36 | `ui-product/index.html:19`、`:22`-`:39` | `.btn { color: #fff }` 硬编码 → 深色主色下 **2.73:1**（`tokens.css:132` 有 `--color-on-primary: #08131b` = 6.86:1 却没用）；`.ok` / `.feature-ready .feature-name` 用 `#16a34a` → 白底 **3.30**、`#f3f3f3` 底 **2.97**（tokens 的 `--color-success: #107c10` 是 5.37） | 我复算：`#fff on #4fa3e3 = 2.73`、`#16a34a on #f3f3f3 = 2.97`、`#107c10 on #fff = 5.37` |
| P1-37 | `ui-product/index.html` | **完全没有主题机制**：`grep -c "data-theme\|themeBtn\|theme=dark"` = **0**。`?theme=dark` 实测 `bodyBg` 仍为 `rgb(243,243,243)`。而 `ui/` 五个页面全部支持（`ui/main-window.html` 实测 `rgb(20,20,20)`） | 无头 Chrome 实测 |
| P1-38 | `ui-product/*.html` | **aria 覆盖为 0**：`index` 1 处、`app-panel` 0、`app-mapped` 0；`role=` 全为 0。对照 `ui/main-window.html` 61 处、`ui/app-panel.html` 57 处（含 `aria-live` 播报区、`aria-modal`、焦点锁、`aria-current`） | `grep -o` 计数 |
| P1-39 | `ui-product/app-panel.html:68-77` | 取消挂载确认框**无模态语义**：`role`/`aria-modal`/`aria-labelledby` 全为 null，Esc 实测不关闭，Tab 前三步逃逸到模态外；`:72` 还是全仓唯一一处**嵌套 label**。而 `ui/app-panel.html:496-513` 的原型版本做得完全正确（实测 Tab 5 步 + Shift+Tab 2 步全锁在框内、Esc 关闭且焦点精确归还） | 无头 Chrome 实测 |
| P1-40 | `ui-product/app-mapped.html:60-70` | 右键菜单 6 个项 `focusable: 0`、`role` 全 null、`tabindex` 无 → 键盘与读屏用户永远看不到"置顶/透明度/最大化/关闭映射"；键盘 `ContextMenu` / `Shift+F10` 实测菜单**打不开** | 无头 Chrome 实测 |
| P1-41 | `ui-product/app-panel.html:266`、`:279`、`:290` | 三个 `setInterval`（600 / 800 / 3000ms）无清理；`:279` 不吃 `document.hidden`（实测 `hidden=true` 后仍在跑 `app_panel_accent`）；且 `app_panel_accent()`（`main.rs:1779`）每次 `load_config` **读盘** → 每秒 1.25 次磁盘 IO，**而 `:151` 的 `render()` 已会调 `applyAccent()`，这个定时器功能上多余** | 注入伪 invoke 统计：6 秒内 `app_panel_accent` 8 次 |
| P1-42 | `ui-product/app-panel.html:120`（`render` 里 `$('list').innerHTML = …`）+ `:290` 的 3s `autoRefresh` | 全量重建列表 → **正在聚焦的按钮每 3 秒被销毁**，焦点被打回 `body`，键盘用户 Tab 序列从头开始 | 实测：`{"focused":true,"text":"挂载"}` → 3.6s 后 `{"activeTag":"BODY","activeInList":false}` |
| P1-43 | `ui-product/app-mapped.html:132-173` | 拉帧 `while (true)` **无退出条件**、无视页面隐藏。`pumping` 只在入口防重入。最小化/被遮挡时照样每秒 `app_frame_next` + `createImageBitmap` + `drawImage` —— KVM 里最贵的一条循环 | 静态阅读 |
| P1-44 | `ui-product/index.html:471`、`:550`、`:564` | 三处 `window.confirm()` 原生弹窗，破坏无障碍一致性（原型 `ui/app-panel.html:496-513` 已有自建模态范式） | `grep` |
| P1-45 | `ui-product/index.html:70`、`:96`、`:129`、`:424` | 违反 `ui/STATES.md:10`「不出现 RustDesk / Deskflow / bridge / HWND / 进程名」的硬纪律：满屏 "只起 bridge"、"RustDesk 锁定 1.5.3"、"Deskflow/bridge/handoff 按清单校验哈希"。原型 `ui/` 抽查 20 条关键文案 **20/20 一致**，是 ui-product 独立演进后脱轨 | `grep` 对照 |

### 2.7 测试工程

| # | 位置 | 问题 | 实测证据 |
|---|---|---|---|
| P1-46 | `tests/ui-hotkey-navguard.cjs:11` | `const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe'` —— 本机 Chrome 实际在 `%LOCALAPPDATA%\Google\Chrome\Application`。**仓库原样运行必挂**，且 `spawn` 无 `.on('error')` → 走 unhandled `'error'` 崩栈，看不到可读提示 | 原样：`Error: spawn … ENOENT`，exit 1。把路径改成本机实际值后（`%TEMP%\navguard-fixed.cjs`）：**7 PASS / 0 FAIL** —— 测试逻辑本身完全正确，挂的只是路径 |
| P1-47 | `tests/display-topology-chain.cjs:16`、`:46`、`:48`、`:70`、`:78`、`:81` | 依赖 `vendor/rustdesk/src/…`，而 `.gitignore:11-14` 把 `vendor/rustdesk/*` 排除、只留 `patches/` 与 `COMMIT`。`:17` 的 `read()` 用裸 `readFileSync` **无 try/catch** → 第一个缺失文件就崩栈，**后面 22 条断言一条都不跑**，`passed/failed` 计数器永不打印 | 原样：`ENOENT … vendor\rustdesk\src\server.rs`，exit 1。改指向 `vendor/rustdesk-old/` 后：**22 PASS / 0 FAIL** |
| P1-48 | `MEMORY.md` 记录"三轮合计 137 条断言全过" | 仓库里只有 `ui-hotkey-navguard.cjs`（8 个 `check(`）与 `display-topology-chain.cjs`（23 个），**137 条断言的脚本没有入库**。这两个脚本也都不在 CI 里 | `grep -c "check("` + `ls tests/` |

---

## 3. P2 优化建议（38 条，按主题归并）

### 3.1 正确性精度

**P2-1**｜`mapping` 空显示器列表 panic：`mapping/src/lib.rs:77`（`from_json` 的 `.unwrap()`）、`:79-82`（四处 `min()/max().unwrap()`）。拓扑文件损坏 → panic 而非可诊断错误；`max_x - min_x` 无检查 `as u32`，负宽度回绕。**修法**：`from_json` 返回 `Result`，`bounds()` 返回 `Option<Rect>`，`fit_transform` 对 `bounds.w == 0` 早退（否则 `scale` 变 `inf`/`NaN`）。
**P2-2**｜两条坐标链取整规则不一致：`mapping/src/lib.rs:62` 用 `x.round()` vs `:110-111` 用 `(...) as i32` 向零截断。同一像素两个入口差 1px，且截断对负坐标不对称（`-0.5 → 0`、`0.5 → 0`）。混合 DPI 下累积成"点按钮边缘没反应"。
**P2-3**｜`Rect::contains` 的 u32→i32 回绕：`mapping/src/lib.rs:7-11`，`w > i32::MAX` 时上界小于下界 → `contains` 恒 false → `monitor_at` 找不到任何显示器。与 `to_sendinput`（`:124-133`）已用 `i64` 的写法不一致。
**P2-4**｜`to_sendinput` 的整数除法在负原点下有 1 单位偏差：我按 Rust 整除（向零截断）复算 `bounds.x = -1920, w = 3840`：`px=0` 得 `32776`，`px=-1` 得 `32759`，几何中点应为 `32767`。目前无生产调用（见 P1-23），但接线时会被当成"光标偏一格"的玄学 bug。
**P2-5**｜`canvas_to_client` 放行 `nx == 1.0` 但 `hit_test` 用严格 `<`：`appstream/src/window_tree.rs:175` vs `:159-166`。画布最右/最下一列像素点击**必然丢失**。

### 3.2 性能热路径

**P2-6**｜`app_input` 每消息三次 JSON 解析 + 两次深拷贝：`bridge/src/lib.rs:469`（`from_str::<Value>`）→ `:544-545`（`from_value(probe.clone())`）→ `app_router.rs:85`（`from_value(value.clone())`）。`AppInput` 只 6 个字段，开销比实际注入还大。**修法**：`app_input` 前缀快判断后直接 `from_str::<AppInput>(line)`。
**P2-7**｜每条输入事件新建一条 TCP 连接：`launcher/src-tauri/src/app_transport.rs:152-155`（`send_input_fast` → `connect` → 2s connect_timeout + 三次 `set_*option`）。前端按 rAF 合并后 60Hz 级别 → **每秒 60 次三次握手 + TIME_WAIT**，Windows 默认 16,384 动态端口几分钟即可耗尽。**修法**：按对端地址缓存长连接。
**P2-8**｜`FrameReader::read_frame` 每帧零初始化 64 KiB 栈缓冲：`appstream/src/frame_channel.rs:69-82`。
**P2-9**｜`FrameHub::publish` 每帧克隆 `Vec<Arc<Slot>>`**（`:141`）+ `stats()` 持 `slots` 锁再逐个取 `cell` 锁（`:167-170`，锁顺序与 `publish`/`close` 都不同 → "将来加一行就死锁"）。**修法：`ArcSwap` 或 `stats` 先克隆释放再逐个读。
**P2-10**｜`FrameView::ingest` 每帧 `clone()` 整个 `RenderConfig`（含 `String`）：`appstream/src/frame_view.rs:371`，实际只用到两个标量；`next()`（`:307`）每次 UI 拉帧克隆整个 JPEG。**修法**：只取标量；`latest: Mutex<Option<Arc<RenderFrame>>>` 零拷贝。
**P2-11**｜`FrameStream` 逐字节 resync + 每帧全量拷贝 + 缓冲无上限：`appstream/src/transport.rs:135`（`drain(..1)` 是 `memmove` → 对 N 字节垃圾 O(N²)，攻击者发随机字节即可烧满 CPU）、`:143`（每帧一次 `to_vec()`，BGRA 帧 5–14 MB）、`:117-119`（`push` 无上限，可被 32 MiB 假头长期占住）。
**P2-12**｜`SendInput` 一个动作一次系统调用：`bridge/src/input_executor.rs:339-341`。一次移动+按下+抬起 = 3 次；`SendInput` 支持批量数组且**天然保证同批事件不被其它进程插入**。`:338` 还有 `let mut input = input;` 绑定重影。
**P2-13**｜`wgc_publisher` 每帧查窗口几何 + 每帧读环境变量：`appstream/src/wgc_publisher.rs:198`、`:231-244`（即使 `LONGREL_DUMP_BGRA` 未设置也每帧 `env::var` + `String` 分配）。60–165fps 下是稳定的额外系统调用。
**P2-14**｜`enum_windows_win` 每窗口 64 KiB 栈缓冲：`appstream/src/enum_windows_win.rs:410-421`（`[0u16; 32768]`），枚举上百窗口时栈压力与清零开销都不小。

### 3.3 语义与可维护性

**P2-15**｜`SendInput` 返回值被丢弃：`bridge/src/injector.rs:63-68` 注释承诺"0 表示被 UIPI 拦截"，代码里返回值直接丢弃、无日志无计数；紧跟的 `let _ = TRUE;` 是为消警塞的死语句（`input_executor.rs:243` 同）。**后果**："Ctrl 没被释放"这类真机故障完全无迹可查。
**P2-16**｜回包写入用 `all(...) && … && flush()` 短路：`bridge/src/lib.rs:634-639`、`:733-735`。第一条写失败后**后续响应不再尝试、ack 不写、flush 不执行**。虽注释说"尽力而为"，但"尽力"应该是每条都尝试。
**P2-17**｜`FrameSession::attach` 失败只打日志不回错误包：`bridge/src/lib.rs:548-555`。`another_window_mounted` / `invalid_window_id` 只 `eprintln!`，响应里照旧 `app_out.responses`，客户端收 `app_ack` 以为成功。而 `local_capture_off` 构建下 `capture.available()` 恒 false → "挂载假成功"这条路径在**默认构建下完全敞开**，与 `lib.rs:214-215` 的承诺正相反。
**P2-18**｜`ProtocolSession.arbiter.mounted` 在 attach 失败后不回滚：`bridge/src/lib.rs:618` 只撤 `FrameSession`。重发 `app_attach` 得 `Accepted`（`session.rs:89`），`Accepted` 落到 `other =>` 只打日志 → **"重试挂载"永远黑屏**，只能先 detach 再 attach。
**P2-19**｜配置损坏静默回默认 + "选色即落盘"永久覆盖：`config.rs:192-197`（解析失败 `unwrap_or_default()`，无日志无备份）+ `main.rs:1794-1797`（`app_panel_set_accent` 会 `load_config` → 改色 → `save_config`）。用户点一下颜色就丢掉 `peer_address` / `seats` / 密码 / 热键。**修法**：解析失败先复制成 `config.json.corrupt-<ts>` 并记 Error，再返回默认值。
**P2-20**｜`app_transport.rs:71` 把超时秒数当对端地址打进错误：用户会看到"对端 **3** 内未回应 seq=7"。`read_until` 需要收 `addr` 参数。

### 3.4 工程卫生

**P2-21**｜两份完全相同的 `tokens.css`：`cmp ui/tokens.css ui-product/tokens.css` → **IDENTICAL**（md5 也一致）。没有漂移，但必须手工同步。**修法**：提到仓库根 `design/tokens.css`，构建时拷入，CI 加 `cmp` 校验。
**P2-22**｜`ui/main-window.html` 内联 665 行 CSS，其中 39 个单类选择器与 `components.css` 同名重复实现**（`.bar__meta` / `.seg` / `.capbtn` / `.input` / `.btn--primary` / `.spinner` / `.chip` / `.pagefoot` …）。其余 5 个页面与 `components.css` **零重复**，main-window 是唯一例外。
**P2-23**｜版本号四页不一致：`main-window` title `v0.2` / bar `v0.4`；`hotkey-settings` title `v0.5` / bar `v0.6`；`settings` title `v0.5` / bar `v0.7`；`tray-menu` title `v0.2` / bar `v0.4`；`STATES.md` 是 `v0.7`。**修法**：单一版本源，脚本注入。
**P2-24**｜`ui/tray-menu.html:21`、`:135` 在 480 宽真溢出：`.desk { width: 560px }` 硬宽 → 实测 `scrollWidth 520 > clientWidth 480`。其余 7 页在 480 都干净，这一页是漏的。
**P2-25**｜`vite` 无关：`launcher/src-tauri` 无 `capabilities/`**：`ui-product/app-mapped.html:57` 用了 `data-tauri-drag-region`，该属性需 `core:window:allow-start-dragging`（**不在 `core:window:default` 里**）。这个无边框映射窗口的 26px 拖拽区现在**拖不动**，而它是用户唯一能移动窗口的手段。**修法**：建 `capabilities/default.json`，`windows` 数组要写实际 label（`app-panel` / `app-mapped`）而非 `"main"`。
**P2-26**｜`main.rs` 1904 行巨型文件：Tauri 命令层与业务逻辑混在一起（46 个 `#[tauri::command]`）。`lib.rs` 已把纯逻辑下沉，但命令层仍在 `main.rs` 里堆到近 2000 行。
**P2-27**｜无 `README.md` / `CONTRIBUTING.md` / `CHANGELOG.md`：仓库根只有 `PLAN.md`（1,040 行）与 `docs/`（35 份，**无 `docs/README.md` 索引**）。新人入门成本 = 自己读 440 KB 文档找线索。
**P2-28**｜`vendor/rustdesk-old/` 1,006 个文件已入库，与 `.gitignore:11` 的 `vendor/rustdesk-old/` 声明冲突**（`git check-ignore` 验证：已被跟踪的文件不受 ignore 影响，但这说明 ignore 规则是后补的）。18 MB 第三方源码进仓库、`.git` 仅 11 MB（说明压缩得好），但仍是 1215 个跟踪文件中的 83%。
**P2-29**｜三个 workspace 成员各带一份自己的 `Cargo.lock`：`bridge/Cargo.lock`（2,848 B）、`handoff/Cargo.lock`（162 B）、`mapping/Cargo.lock`（2,776 B）—— workspace 成员不应有独立 lockfile，且它们与顶层 `Cargo.lock` 并存会造成"在子目录跑 cargo 用了旧 lock"的隐患。
**P2-30**｜`vendor/rustdesk/patches/dpi_jump_fix_experimental_failed.patch` 仍在：`docs/baseline.md:177` 已明确"已弃用"，但文件还留在 patches 目录，任何按 glob 重放 patch 的脚本都会把它应用上去。
**P2-31**｜无 `clippy` / `rustfmt` 配置，无 `.editorconfig`：全仓无 `.rustfmt.toml`、无 `clippy.toml`、无 `deny.toml`（依赖审计），CI 也不跑。
**P2-32**｜`DiagnosticReport` 带出完整 exe 路径：`diagnostics.rs:222-228` 注释写"不采集用户名、机器名等个人标识"，实际值是 `C:\Users\<用户名>\AppData\Local\Longrel\kvm-launcher.exe`（NSIS per-user 安装）。**修法**：只保留文件名 + 是否 under `Program Files`，或把用户名替换成 `[USER]`。
**P2-33**｜日志落盘不脱敏：`sanitize_log_line` 只在 `build_report`（`diagnostics.rs:258-261`）里对**报告副本**生效；`FileLogger::log`（`:119-137`）原样写盘。`tests/diagnostics.rs:103` 恰好证明了这点：把 `SuperSecret123!` 写进日志后只断言**报告**里没有，磁盘上的 `longrel.log` 明文一直在。
**P2-34**｜`staging` 临时文件名怪异 + 断言恒真：`component_download.rs:107` 用 `with_extension(format!("{}.part", asset))`，`a.exe` → `a.a.exe.part`（`with_extension` 是替换不是追加）；`:233` 断言 `!dir.join("a.exe.part").exists()` —— 这个名字根本不可能被创建，**断言恒真**，"原子落盘不留临时文件"其实没被测到。
**P2-35**｜`LaunchTracker` 缓存无上限：`appstream/src/launcher.rs:106-127` 的 `HashMap<u64, LaunchOutcome>` 永不过期；`arbiter::kvm_switch(seat=0)` 不清 `mounted`（`arbiter.rs:82-95`）→ 状态"Local 但 mounted = Some(w)"。
**P2-36**｜`frame_pool_capacity` 的两入参恒被钳成上限：`capture_policy.rs:281-284`，`fps >= 2 && buffer_seconds >= 4` 时恒等于 `MAX_FRAME_POOL_FRAMES`，`CaptureConfig::buffer_seconds` 事实上不再影响任何行为，但接口仍在暗示可调。
**P2-37**｜白名单"损坏即全量放行"：`appstream/src/filter.rs:63-65`（`from_str(s).unwrap_or_default()`）→ 空列表 → `accepts` 恒 true → 所有窗口可被映射。与仓库其它地方"配置损坏就拒绝启动"的纪律（`bridge/main.rs:76-79`）明显不一致。另外 `paths_equal` 只做大小写归一，`PROGRA~1` 短名可绕过。
**P2-38**｜JSON `csp: null` + 62 处 `lock().unwrap()`：`csp: null` 等于关掉 CSP（与 P0-8 叠加放大）；生产路径 62 处 `lock().unwrap()`（`bridge/lib.rs` 18、`frame_view.rs` 12、`frame_hub.rs` 11 …），任一线程 panic 后毒化会级联崩溃。

---

## 4. 文档与实现的漂移（这是本项目最特殊的风险）

| 文档声称 | 实际 | 影响 |
|---|---|---|
| `docs/ARCHITECTURE.md:3`「项目当前处于**纯计划阶段**——仓库仅有 `PLAN.md` / `LICENSE` / `.gitignore`…**无任何实现代码**」 | 22,998 行自研代码、165 次提交、5 个 crate 全部有实现 | 这份文档是**唯一一份覆盖全系统的架构说明**，却把读者指向一个不存在的仓库状态。新人按它理解项目会彻底跑偏 |
| `PLAN.md:35`「F/G 为**待拍板后实施**」、`:1006`「F/G 为后续扩展阶段，待拍板后另立纪律」 | `bridge/src/app_router.rs`、`appstream/src/wgc_native.rs`、`launcher/src-tauri/src/component_updater.rs` 全部存在且已接线；`PLAN.md` 自己后面又写「阶段 G：产品化交付（CH-20，**2026-12-06 已启动**）」、G1–G9 逐个标 ✅ 已完成 | 文档内部自相矛盾；任务状态与代码状态无法对应 |
| `PLAN.md` 阶段 F/G 任务索引 | 实际已完成的工作（WGC 采集、JPEG 编码搬到采集端、高刷解除 55fps 天花板、强调色、看门狗、协同更新）**大部分不在 A–G 的任务表里**，而是散落在 165 条 commit message 与 `.workbuddy/memory/` 日志里 | 无法从 PLAN 复现"现在到底做了什么、还差什么" |
| `docs/baseline.md`、`docs/LATENCY-MEASUREMENT-DESIGN.md` | `PLAN.md:215`、`:236` 都写「当前仍为未采样」 | 延迟目标（≤30ms / ≤50ms）**从未被测量验证**，但 `PLAN.md` 的验收锚点依赖它 |
| `MEMORY.md`「三轮合计 137 条断言全过」 | 仓库里只有 8 + 23 = 31 个 `check()`，其余脚本未入库 | 回归能力实际比记录弱得多 |
| `docs/ARCHITECTURE.md:?? ` 描述的 `mapping::client_to_host` / `to_sendinput` 是整屏 KVM 的热路径 | `client_to_host` 生产调用数 = **0**；`to_sendinput` 只被**窗口映射**（`input_inject.rs:157`、`arbiter.rs:26`）使用 | 架构图描述的输入链路在本仓库里不存在；整屏输入完全由 RustDesk 承担，本仓库只在 Dart 层加了一个空洞校验 patch |
| `ui/STATES.md:10`「不出现 RustDesk / Deskflow / bridge / 进程名」 | `ui/` 20/20 遵守；`ui-product/` 满屏违反（P1-45） | 纪律只在原型层执行 |
| `docs/ARCHITECTURE.md:?? `「高亮框画进画面」/ commit `eb9bbdb`「高亮框画进画面」 | `encode_config` 写死 `border: None`；`window_highlight.rs` 零构造点 | 已发布的能力描述与实际行为不符 |

**根本原因判断**：这个项目是"以文档驱动开发"推进的（`PLAN.md` 1040 行 + 39 份设计文档），但**文档只增量追加、从不回改过期段落**。结果是文档总量（440 KB）已经超过代码量级的一半，而其中相当一部分描述的是"曾经计划过"而非"现在是这样"。这比单纯的代码缺陷更贵 —— 它让每一次接手都要重新考古。

---

## 5. 做得好的地方（这些不要改坏）

1. **fail-closed 是真落地而不是口号**。`FrameSession::admit`（`bridge/src/frame_session.rs:63-77`）逐条计数后丢弃未挂载/零 HWND 的帧；`FrameChannelStatus::ensure_ready`（`bridge/src/lib.rs:75-81`）让"没有帧通道就拒绝挂载"成为显式分支；`transport::decode_header`（`appstream/src/transport.rs:83-103`）用魔数区分 BGRA/JPEG 并强制 `payload_len <= 32 MiB`；`manifest_fetch::should_replace` 的 `Ordering::Less → Err` 明确"force 也不绕过"（并有测试）。每条都有对应测试。

2. **注入式测试底座是真正的可维护性投资**。`ProcessSpawner` trait（`supervisor.rs:10-23`）+ `FakeSpawner`（`tests/supervisor.rs:17-57`）、`Watchdog::tick_at(now)` 注入时钟（`watchdog.rs:126-131`）、`PortProbe` trait（`runtime_health.rs:16-19`）、`RecordingSpawner` 验证"配置→进程参数"闭环（`tests/config_effective.rs:24-37`）。539 个测试零真实进程、零 `sleep`、零网络。**问题只在用例覆盖没跟上（P0-3 就是典型：底座正确，用例缺第三条 tick）。**

3. **纯逻辑层与平台薄壳的分层非常彻底**。`mapping`、`handoff`、`transport`、`frame`、`input_inject`、`filter`、`window_tree` 全部零 Win32 依赖；`to_sendinput` 用 `i64` 中间量避免 `u32 → i32` 回绕（`mapping/src/lib.rs:124-133`）；负数原点与 letterbox 有 fixture 覆盖。**这套分层让"没有 cargo 的环境下仍能靠阅读判断大部分行为"成为可能** —— 也是本报告能精确到行号的原因。

4. **unsafe 边界写得清楚，错误路径也成对**。`wgc_native.rs:355-375` 的 Map/Unmap 用闭包结构保证"即使中间 `?` 提前返回也 Unmap"；`ComMtaGuard`（`:75-94`）解释了 S_FALSE 仍需 `CoUninitialize` 的原因；`wgc_publisher.rs:276-278` 把 `_com` 声明在结构体最后以保证"先释放 COM 对象再反初始化"，`:98-103` 对 `unsafe impl Send/Sync` 给出了 agile 对象的论证。

5. **帧管线的内存与延迟设计是对的**。`FrameHub` 用 `Arc<Vec<u8>>` 共享像素 + 每订阅者单槽丢旧保新（`frame_hub.rs:8-14`、`:136-161`）；`publish_frames` 的"吸干队列取最新 + 等到节拍再发"（`frame_publisher.rs:371-404`）有实测数据支撑，避免了 14 MB/帧的复制和延迟堆积。

6. **原型的无障碍与文案纪律接近教科书级**。`ui/app-panel.html:496-513` 的 `role="dialog"` + `aria-modal` + `aria-labelledby` + `aria-describedby`，`:1125-1134` 的三元素焦点锁（正向/反向循环都对），`:1075` 的焦点归还 —— 实测 Tab 5 步 + Shift+Tab 2 步全部锁在框内、Esc 关闭后焦点精确回到触发按钮。`ui/STATES.md` 抽查 20 条关键文案 **20/20 一致**。六个页面都有 `aria-live` 播报区 + 统一 `announce()`。

7. **安全渲染有正确范式且被实际采用**。`ui/main-window.html:1147-1161` 的 `formatHotkey` 全用 `createElement` + `textContent`（`?hk=` 注入实测未执行）；`ui-product/index.html:143` 的 `escapeHtml` 在 `:131`、`:372-380` 正确使用；`config.rs:100-107` 的 `normalize_accent` 对色值做 `#rrggbb` + `is_ascii_hexdigit` 白名单，注释还写明了"不校验就等于允许配置文件往页面里注入任意 CSS"的原因。**问题不在能力缺失，在于个别文件没跟上。**

8. **横向溢出这条已知问题真的被守住了**。8 个页面 × 3 档宽度（480/900/1280）共 24 次扫描，`ui/` 与 `ui-product/` 的产品窗口页 `scrollWidth == clientWidth` 全部成立。`ui-product/index.html:12` 与 `app-panel.html:15` 都显式 `overflow-x: hidden` 并配注释说明兜底原因。唯一漏网是 `ui/tray-menu.html` 这个评审画布页。

9. **密码与诊断的纵深防御方向正确**。`crypto.rs` 走 DPAPI（`CryptProtectData` + `CRYPTPROTECT_UI_FORBIDDEN`）而非自研加密；`redact_config` 按 key 名脱敏 + `sanitize_log_line` 按 marker 二次过滤（还专门解决了"替换内容再次命中 marker"的死循环）。**问题只在落盘侧没套用同一套过滤（P2-33）。**

10. **路径穿越防线做在了正确的位置**。`component_download.rs:26-40` 的 `validate_asset_name` 白名单 `[A-Za-z0-9._-]` 并显式拒绝 `.` / `..`，在"下载计划生成阶段"就挡住 `../evil.exe`，且配了对应测试（`:143-150`）。这是整条更新链里少见的正确 fail-closed。

---

## 6. 建议修复路线（按投入产出排序）

### 批次 1：能立刻做、收益最大（约 1 天）

| 项 | 动作 | 验收 |
|---|---|---|
| P0-3 / P0-4 | watchdog 拆状态 + `updating` 改 RAII | 补"Waiting 之后再 tick 仍能 Restarted"测试；人为让 `prepare_runtime_files` 失败后验证守护仍在跑 |
| P0-8 / P0-9 | 两处 `innerHTML` 全改 `escapeHtml` / DOM API | 复跑本报告的 XSS 探针，`nameXss`/`addrXss`/`xss` 全为 false |
| P1-46 / P1-47 | Chrome 路径改自动探测 + `read()` 加 try/catch | `node tests/ui-hotkey-navguard.cjs` 与 `node tests/display-topology-chain.cjs` 在本机 exit 0 |
| P1-31 | 加 `.gitattributes` + 重新规范化 `*.sh`/`*.py`/`*.yml` | `build.sh` 在 MSYS bash 下续行正常 |
| P0-1 / P0-2 | 清单签名 + 缺哈希一律 blocker | 伪造清单（改一个 sha256）必须验签失败；缺 `sha256` 的 bridge 必须被拦 |

### 批次 2：影响可用性，需要设计（约 2–3 天）

| 项 | 动作 |
|---|---|
| P0-5 / P0-6 / P0-7 | 两个 accept 循环改成"每连接一线程 + 读超时"；`app_list` 的枚举搬出 `state` 锁 |
| P1-4 / P1-5 / P1-6 | 统一 `switch` / `switch_to` 的座位校验；接线 `handle_kvm_switch`；拆 `app_seq` / `kvm_seq` |
| P1-9 / P1-10 / P1-11 | 采集槽位锁外等待；`expect` 改 `Result` + `catch_unwind`；`try_clone` 失败走重连 |
| P1-16 / P1-17 / P1-18 | 接 `RunEvent::ExitRequested` + single-instance；`terminate` 后 `wait()`；RustDesk 更新改提权安装器 |
| P1-25 ~ P1-35 | 安装器 10 项（profile 开关、版本单一源、`MajorUpgrade`、`Platform=x64`、VC++ 运行库、缺失即 fail、`Return=check`、`fetch-wix` 校验、清单 `handoff` 特判、KeyPath 改 HKLM） |

### 批次 3：一致性与清理（约 2 天）

| 项 | 动作 |
|---|---|
| P1-19 ~ P1-24 | 强调色链路：**要么恢复 `border: Some(...)` 并接线 `WindowHighlight`，要么整条下线**（连 UI 一起）。当前"UI 承诺 + 后端 ack + 实际不画"是最坏的状态 |
| P1-22 / P1-23 | 6 个孤岛模块 + 整屏映射 API：删掉，或在 `lib.rs` 顶部标注 `// 未接线，仅作设计参考`，避免被当成已实现 |
| P1-36 ~ P1-45 | `ui-product` 对齐 `ui/`：把 `aria` 范式、模态、焦点锁、主题机制、tokens 语义色移植过来；删 `window.confirm`；把技术名词换成 STATES.md 文案 |
| P2-21 ~ P2-31 | tokens 单一源、main-window 去重 39 个选择器、版本号单一源、`.gitattributes`、`capabilities/default.json`、删多余 lockfile、删 `*_failed.patch` |
| 文档 | **重写 `docs/ARCHITECTURE.md`**（当前说"无任何实现代码"）；补 `README.md` 与 `docs/README.md` 索引；把 `PLAN.md` 里 F/G "待拍板"与实际"已启动/已完成"对齐 |

### 批次 4：性能与精度（按需）

P2-1 ~ P2-5（精度）、P2-6 ~ P2-14（热路径）、P2-15 ~ P2-20（语义）、P2-21 ~ P2-38（工程卫生）。这些在功能跑通前不值得投入，但 P2-1（空显示器 panic）与 P2-5（`nx=1.0` 丢点击）是潜在的真机 bug，建议提前。

### 必须补的 CI（横切所有批次）

```yaml
- cargo test -p kvm-mapping -p kvm-handoff -p kvm-bridge -p kvm-appstream -p kvm-launcher
- cargo clippy --workspace --all-targets --features app-windows -- -D warnings
- cargo fmt --all -- --check
- cargo build -p kvm-bridge --release --features app-windows
- python installer/generate_wxs.py --profile release   # 缺失产物必须非零退出
- python installer/publish_release.py --version 0.0.0 --manifest-only
- node tests/ui-hotkey-navguard.cjs && node tests/display-topology-chain.cjs
- cmp ui/tokens.css ui-product/tokens.css
```

---

## 7. 未验证项（如实声明）

| 项 | 状态 | 原因 |
|---|---|---|
| `cargo build` / `cargo test` / `clippy` | **未运行** | 本机无 Rust 工具链（`cargo: command not found`，无 `.cargo` / `.rustup`）。Rust 侧全部结论基于静态通读 + 全仓 `grep` 交叉验证 |
| `installer/build.sh` 完整构建 | **未运行** | 缺 WiX（`build-deps/wix/tools` 不存在）、缺 `vendor/deskflow/build/bin`、缺 `build-deps/vm` |
| `generate_wxs.py` 的 `collect()` | **已实测**（只跑收集逻辑，未生成 wxs）：返回 6 个 license 文件、0 个 exe，6 条 WARN | 产物目录不存在，正好验证了 P1-30 的 fail-open |
| Tauri 真实 IPC 联调 | **未运行** | 同上，无法 `cargo build` 出 exe。`__TAURI_INTERNALS__.invoke` 的真实调用、`data-tauri-drag-region` 的实测拖拽失败均未验证，P2-25 的结论基于官方文档 + 源码静态核对 |
| 真机多屏 / 混合 DPI / Ctrl+Alt+Del | **未运行** | 需两台 Windows + 双屏 + 不同 DPI 的真实硬件，本机不具备 |
| 延迟目标（≤30ms / ≤50ms） | **从未测量** | `PLAN.md:215`、`:236` 自述"当前仍为未采样" |
| WGC 采集 / JPEG 编码在真机的帧率 | **未验证** | 需 `wgc-real` feature + Windows 真窗口 |

---

*报告生成：2026-12-08。审视者：lead（+ 三路并行深审：rust-core-review / launcher-review / ui-review）。所有实测输出见对应段落，脚本位于系统临时目录未污染仓库。*
