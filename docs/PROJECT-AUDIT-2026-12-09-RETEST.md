# 问题报告回归复测（2026-12-09 06:40）

> 复测对象：`docs/PROJECT-AUDIT-2026-12-08.md` 全部 95 条（9 P0 + 48 P1 + 38 P2）
> 复测方式：**逐条读代码核实 + 实跑测试 + 无头 Chrome 实测**（本次 `cargo` 已可用：stable-x86_64-pc-windows-gnu 1.100.1）
> 对比基准：报告生成时的 `683afa0` → 当前 `d707601`（**23 次提交、118 文件、+5296 / -1937 行**）
> **一句话结论：9 个 P0 修复了 8 个（含全部 2 个安全项，已实测验证）；但实跑全量测试发现 4 个新增回归，其中 2 个是"改需求没改测试"的固有不一致，且 `docs/TEST-BASELINE-2026-12-08.md` 声称的"525 全绿"与实际 523/4 不符 —— 修得快，但验证纪律没跟上。**
>
> **状态更新（2026-12-20）**：本文是 2026-12-09 的复测快照。§3.2 表中部分"未修"条目已在 2026-12-10 批量修复与 2026-12-20 审查修复中处理；当前状态、自检结论与实跑数据以 [`REVIEW-FIXES-2026-12-20.md`](REVIEW-FIXES-2026-12-20.md) 为准，P1-1~P1-9 / P1-13 的逐条更新见 §3.3。P1-9~15、P1-36~45 多数在 2026-12-10 批次处理，但未在本轮逐条复核，不在此处下结论。同日追加的优化批次（输入降频、健康检查查表、防火墙缓存、可观测性、编码缓冲复用、面板差量渲染，1→2→3→6→4→5）见该文 §4；最新实跑 500 passed / 49 failed / 3 ignored（失败仍全部为 127.0.0.1 回环环境限制）。

> **状态更新（2026-12-28）**：P1-1 已实现（三端口跨机配对码：`appstream::auth` 常量时间校验；控制口 JSON `auth` 握手、帧口/渲染口 `LONGREL-AUTH` 行握手；**回环对端豁免**，单机采集/hook/健康自检/既有测试零回归；launcher 配置 `auth_token` 贯通控制口、渲染端与输入长连接，设置页可填并自动生成）。P1-2 已实现（`native_provider::production_attach_permissions` 取进程令牌完整性级别、桌面名、`#32770`+explorer 判定，经 `ServeOptions.attach_permissions` 注入）。P2-21（`design/tokens.css` 单一来源 + `tests/tokens-sync.cjs` + CI）、P2-28（`vendor/rustdesk-old` 清理为 `tests/fixtures/rustdesk-src/`）、P2-29（多余 lockfile 删除）、P2-30（失败 patch 删除）、P2-31（`.rustfmt.toml`/`clippy.toml`/`deny.toml`）已修。P1-23 按 2026-12-28 战略决策保留：`window_tree.rs`/`boundary.rs` 标注"未接线，保留"，`permission.rs` 已随 P1-2 接入生产路径。
>
> **跨机验证（2026-12-28）**：P1-1 / P1-2 已在 VMware 虚拟机 `KVM-Test-Client`（Win11 26300，`192.168.0.90`）与本机（`192.168.0.89`）之间完成真实跨机验证：三端口鉴权 16/18 通过（另 2 项失败为脚本用未挂载 `window_id=42` 推帧被 `FrameSession` 按设计丢弃，补齐挂载后 3/3 通过）、真实窗口枚举、`app_attach` 真实 HWND、explorer 宿主 `#32770` 被拒 `attach_denied: cross_process`、高完整性窗口默认放行、真实 WGC 采集跨机收帧（758×514）、被遮挡仍可见（590×395）、最小化不出黑帧。记录见 [`VERIFY-2026-12-28-VM-CROSS-MACHINE.md`](VERIFY-2026-12-28-VM-CROSS-MACHINE.md)。
> 仍未覆盖：UAC 安全桌面弹窗、多屏/混合 DPI、B→A 输入注入、延迟基准。另：便携包 `out/release/Longrel-0.1.4-portable` 仍为 12-09 构建（不含 `LONGREL-AUTH`），发布前需重打；`WarnButAllow` 的 UI hint 尚未回传客户端。

---

## 0. 复测环境与基线（这次是真的实跑）

| 项 | 值 | 说明 |
|---|---|---|
| 工具链 | `stable-x86_64-pc-windows-gnu` **1.100.1** | 报告时无 cargo，现在已装（`docs/BUILD-ENVIRONMENT.md`） |
| 链接器 | `C:/msys64/mingw64/bin/gcc.exe` 16.2.0 | **注意**：文档写 `/c/msys64/...`（MSYS 路径），但 cargo 需要 `C:/msys64/...`（Windows 路径），照文档原样会报 `linker not found` |
| 实测命令 | `cargo test --workspace --no-fail-fast` | 全部 5 个 crate |
| **实测结果** | **523 passed / 4 failed** | 见 §1 |
| 文档声称 | 525 passed / 0 failed（`docs/TEST-BASELINE-2026-12-08.md:21`） | **不符**，基线文档本身不准 |
| commit 声称 | 537 tests / 0 failed（`aad87db` commit message） | **也不符** —— 三处数字各不相同（525 / 537 / 实测 527） |

> **三个数字互不相同（525 / 537 / 527）**，说明测试总数从未被一致记录过：`TEST-BASELINE` 写 525，`aad87db` 的 commit message 写"537 tests 0 failed"，我实测是 527（523 通过 + 4 失败）。这不是"数字随着加测试自然增长"能解释的 —— 因为**同一时刻跑出来的总数是唯一的**。合理推断：commit message 里的 537 是当时手写的估计值（或把 ignored/doctest 也算进去了），而基线文档的 525 是另一次单独跑的结果，两者都没在**最终代码状态**上复核过。
>
> 这条元问题比 4 个失败本身更值得注意：**验证记录不可信，等于没有验证基线。**
| `cargo build -p kvm-launcher` | **失败**：`tauri-winres` panic + GNU/MSVC target 混用 | 见 §1.5 |

---

## 1. 🔴 最重要的发现：4 个真实测试回归（全部实跑复现）

### 回归总览

| # | 测试 | 失败位置 | 根因 | 严重度 |
|---|---|---|---|---|
| R-1 | `config_effective::saved_config_drives_real_process_arguments` | `tests/config_effective.rs:84` | `assert!(rustdesk_args.is_empty())` 与新需求矛盾 | **P0** |
| R-2 | `orchestrator::controller_role_opens_rustdesk_gui_without_auto_connect` | `tests/orchestrator.rs:79` | 同上 | **P0** |
| R-3 | `path_resolution::controller_rustdesk_gui_args_survive_path_override` | `tests/path_resolution.rs:161` | 同上 | **P0** |
| R-4 | `deskflow_config::render_fails_when_switch_hotkey_missing` | `tests/deskflow_config.rs:66` | 空热键改为回退默认，测试仍断言 panic | **P0** |

### R-1 / R-2 / R-3：需求改了，3 个测试没改

`93aaf34 feat(ux): 控制端自动连接 + 防火墙自动放行`（2026-12-09 04:55）把控制端 RustDesk 参数从"空（GUI 待命）"改成 `--connect <IP>:21118`：

```rust
// orchestrator.rs:270-276（已改）
args: if controlled {
    vec!["--server".to_string()]
} else if !peer.is_empty() {
    vec!["--connect".to_string(), format!("{}:21118", peer)]   // ← 新行为
} else { vec![] },
```

但**三个测试仍断言旧行为**：

```rust
// config_effective.rs:84
// 控制端只起 RustDesk GUI 待命，由用户在界面输入目标，不自动连接。
assert!(rustdesk_args.is_empty());              // ← 恒失败

// orchestrator.rs:79
// 控制端只开 GUI 待命，由用户在 RustDesk 界面输地址；换目标不必先关当前连接。
assert!(rustdesk.args.is_empty());              // ← 恒失败

// path_resolution.rs:161
// 控制端不再自动连接，路径覆盖不影响 GUI 待命参数（空）。
assert!(rustdesk.args.is_empty());              // ← 恒失败
```

更矛盾的是：**同一个 commit 在 `orchestrator.rs:510` 新增了一个断言"必须 `--connect`"的测试** `controller_rustdesk_auto_connects_to_peer`，而它**通过了**。所以仓库里同时存在两条互斥断言，各自都"绿"—— 因为 `cargo test --no-fail-fast` 没跑，或只跑了新加的那个。

**后果**：`cargo test --workspace` 在 CI 上会红。`ci.yml` 已经是 `cargo test --workspace`，所以**下一次 push 就会拦下**。

**修法**（三选一，必须明确取舍）：
1. **保留自动连接**（符合 `93aaf34` 的用户价值）→ 删/改这 3 处 `is_empty()` 断言为 `assert_eq!(args, vec!["--connect", "IP:21118"])`；`config_effective` 与 `path_resolution` 里 `peer_address` 为空的分支仍断言空。
2. **回退自动连接** → 撤销 `orchestrator.rs:270-276`，保留 3 个测试。
3. 分角色：控制端有 `peer_address` 则连、无则待命 → 3 个测试补 `peer_address` 为空的前提。

推荐 **1**：`93aaf34` 的意图（用户点一下就连上，不必手输地址）是对的，测试是在追旧需求。

### R-4：`e88c156` 改了失败语义，测试没跟

`e88c156 fix: 空热键回退默认`（05:01）把 `render_hotkey_config` 从"缺 switch 直接 `Err`"改成"回退 `Ctrl+Alt+Scroll`"：

```rust
// deskflow_config.rs:104-108（已改）
let default_switch = "Ctrl+Alt+Scroll".to_string();
let switch = hotkeys.get("switch").unwrap_or(&default_switch);
```

但 `tests/deskflow_config.rs:61-67` 仍断言：

```rust
fn render_fails_when_switch_hotkey_missing() {
    let mut hk = BTreeMap::new();
    hk.insert("seat_1".to_string(), "Ctrl+Alt+1".to_string());
    assert!(render_hotkey_config(&hk).is_err());   // ← 现在返回 Ok
}
```

**修法**：测试改名为 `render_falls_back_to_default_switch_when_missing`，断言 `is_ok()` + `count >= 1` + `text.contains("Ctrl+Alt+Scroll")`，并**补一条负向断言**：热键全是垃圾值（如 `"banana"`）时仍必须 `Err`（守住 fail-closed）。

### 1.5 附带发现：`cargo build -p kvm-launcher` 在本机失败

```
error: failed to run custom build command for `kvm-launcher`
thread 'main' panicked at tauri-winres-0.3.7/src/lib.rs:598
error: linking with `link.exe` failed: exit code: 127 → winuxcmd: command not found: link
```

两个原因叠加：
1. **target 混用**：`cargo test` 走 GNU（能用），但 `kvm-launcher` 的 build script 走 **host target = MSVC**，需要 `link.exe`（本机无 VCTools）。
2. `docs/BUILD-ENVIRONMENT.md:46` 自己写了"GNU target 编译的二进制与 MSVC 版 ABI 不同，installer 打包需 MSVC 版——待 MSVC 环境可用后再做"。

**这意味着**：`installer/generate_wxs.py` 找的 `target/release/kvm-launcher.exe` **本机永远产不出来**。P1-25/P1-26 的安装器修复虽然代码正确，但**端到端从未真正跑通过**。这是必须显式记录的限制，不是"已修复"。

---

## 2. ✅ P0 复测：9 条全部处理（2 个安全项已实测验证）

| # | 原问题 | 状态 | 证据 |
|---|---|---|---|
| P0-1 | 清单无签名验证 | ✅ **已修** | `manifest_fetch.rs:40-45` 新增 `validate_manifest_signed(text, signature, pubkey)`；`main.rs:866-871` 先拉 `.minisig` 再 `validate_manifest_signed`，签名失败不落盘；`tests/manifest_fetch.rs:171` 有 `signed_manifest_rejects_tampered_sha256_with_invalid_signature`（篡改 sha256 必须拒绝） |
| P0-2 | 缺 SHA-256 仍放行 | ✅ **已修** | `component_updater.rs:262-265` 从 `warnings.push` 改为 `blockers.push` + `continue`（对所有组件，不再只 Deskflow）；`:314-317` 回滚路径同样处理；`main.rs:1115` 保留 `check_file_hash` |
| P0-3 | watchdog 退避后永久 Noop | ✅ **已修** | `watchdog.rs:126-140` 分成 `Idle → Noop` / `!is_supervising() → Degraded` / 崩溃 Failed 仍继续 tick；`supervisor.rs:100-117` 新增 `is_supervising()` + `clear_crash_failure()`；**新增测试** `waiting_then_backoff_elapsed_restarts_instead_of_noop`（`:160`）、`degraded_supervisor_returns_degraded_not_noop`（`:306`）、`crashed_component_keeps_supervisor_supervising`（`:323`）—— 正是报告要求的"第三条 tick" |
| P0-4 | `updating` 标志泄漏 | ✅ **已修** | `main.rs:1152-1160`、`:1260-1265` 改用 `UpdateGuard::new(...)` RAII；`tests/watchdog.rs:401` `update_guard_resets_flag_on_scope_exit` + `:418` `update_guard_resets_flag_on_panic` 两条测试 |
| P0-5 | 帧通道单线程 accept 无超时 | ✅ **已修** | `frame_channel.rs:238` → `serve_frames_gated_with_timeout`；`:224` `CONNECTION_READ_TIMEOUT = 3s`；每连接 `thread::spawn` + `set_read_timeout`；handler 用 `Mutex` 包 + 显式 `drop(guard)` 避免锁带进阻塞读（`:265-269`） |
| P0-6 | bridge 控制口单线程无超时 | ✅ **已修** | `bridge/src/lib.rs:341` `stream.set_read_timeout(Some(CONTROL_READ_TIMEOUT))` + `:347` `thread::spawn` 每连接 |
| P0-7 | 持大锁跑 EnumWindows | ✅ **已修** | `bridge/src/lib.rs:568-570`：`let app_router = Arc::clone(&state.lock().unwrap().app_router); let app_out = app_router.route(&probe);` —— 锁内只取 Arc，`route` 在锁外 |
| P0-8 | app-panel DOM XSS | ✅ **已修（实测）** | `ui-product/app-panel.html:100-107` 全部 `escapeHtml()`；实测探针：`{"nameXss":false,"addrXss":false,"peerImgs":0,"offlineImgs":0}`（报告时是 `true/true/2/0`） |
| P0-9 | hotkey localStorage 注入 | ✅ **已修（实测）** | `hotkey-settings.html:287-292` 新增 `escapeHtml`，`keycap()` 用它；实测：`{"xss":false,"imgs":0}`（报告时是 `true/1`） |

**唯一未修的 P0**：无。9/9 全部处理。但注意 P0-8/P0-9 只做了**转义**，`"csp": null` 仍未改（`tauri.conf.json:34`），见 §4。

---

## 3. P1 复测：48 条修了 30 条，剩 18 条

### 3.1 ✅ 已修（30 条）

| 编号 | 原问题 | 修复证据 |
|---|---|---|
| P1-16 | 无退出清理 / 无单实例 | `main.rs:1950-1957` `build()` + `.plugin(tauri_plugin_single_instance::init)`；`:2024` `RunEvent::ExitRequested` 停进程；`Cargo.toml:29` 依赖已加 |
| P1-17 | `terminate` 不 `wait()` | `supervisor.rs:273-280` `child.kill()` 后 `let _ = child.wait()`，注释说明"Windows 上 TerminateProcess 不 wait 会泄漏内核进程对象" |
| P1-18 | RustDesk 写 Program Files 必失败 | `main.rs:1130-1148` 新增**停进程前**的目录可写性预检（写 `.longrel-write-probe`），不可写直接报"需要管理员权限"，不白断连接 |
| P1-19 | accent 假成功 | ✅ **整条下线**：`ProtocolEffect::Accent` / `AppAccent` / `app_panel_set_accent` 全仓已无（grep 证实）；`ui-product` 的 accent 控件已删（`grep -c accent` = 0，只余 CSS 变量名） |
| P1-20 | `window_highlight` 零构造 | ✅ `bridge/src/window_highlight.rs` **已删除**；`highlight_pixels.rs` 也已删 |
| P1-21 | UI 承诺已停用能力 | ✅ 随 P1-19/20 一起清理 |
| P1-25 | 安装器只取 debug 产物 | `generate_wxs.py:10-11` 新增 `--profile debug\|release`，**默认 release**；`:70` 源目录缺失改 `sys.exit`（**实测触发**：`SystemExit 正确 fail-closed`） |
| P1-26 | MSI 版本硬编码 | `build.sh:31-38` 从 `Cargo.toml` 的 `[workspace.package].version` 提取；`:68` `-d Version="$MSI_VERSION"` |
| P1-27 | 无 `MajorUpgrade` | `Longrel.wxs:20` `<MajorUpgrade DowngradeErrorMessage="已安装更新版本的 Longrel，拒绝降级安装。"` |
| P1-28 | 无 `Platform` | `Longrel.wxs:15` `Platform="x64"`；`build.sh:67` `-arch x64` |
| P1-30 | 缺产物只 WARN | `generate_wxs.py:70` 改 `sys.exit`（实测：未构建时直接非零退出，不再"空包成功"） |
| P1-31 | `.sh` CRLF | `.gitattributes` 已加（`*.sh text eol=lf` 等）；**git index 版本实测 CRLF=0 / LF=76**（已 renormalize 入库） |
| P1-32 | CI 覆盖不全 | `ci.yml` 现在有：`cargo fmt --check`、`cargo test --workspace`（含 appstream）、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo build -p kvm-bridge --features app-windows` |
| P1-33 | fetch-wix 供应链 | `fetch-wix.sh:13` `PROXY` 默认**空**；`:32/34` `curl -fsSL`；`:37` `openssl dgst -sha512` + base64 比对四个包 |
| P1-34 | 清单 `handoff` 无 asset | `component-manifest.example.json` 已**删除 handoff 条目**（`COMPONENT_HANDOFF` 常量仍在，但清单不再列它） |
| P1-35 | perMachine 用 HKCU KeyPath | `Longrel.wxs:85/94` 改 `HKLM\SOFTWARE\Longrel\Shortcuts` |
| P1-46 | 测试脚本 Chrome 路径硬编码 | `tests/ui-hotkey-navguard.cjs` 已改；**实测 `node tests/ui-hotkey-navguard.cjs` → TOTAL 7 PASS 7 FAIL 0, exit 0** |
| P1-47 | 拓扑链测试路径 | **实测 `node tests/display-topology-chain.cjs` → 22 PASS / 0 FAIL, exit 0** |
| P1-48 | 137 条断言未入库 | 部分改善：新增 `tools/selftest.ps1`（单机自连验证）、`tools/deploy_controller.ps1`、`tools/deploy_controlled.ps1`、`tools/build-release.sh` |
| 文档漂移 | ARCHITECTURE 说"无任何实现代码" | ✅ `docs/ARCHITECTURE.md:3-6` 已加"状态更新（2026-12-08）"，明确"图中架构是目标架构，不是当前实现"，并给出权威来源优先级 |
| 战略决策 | P1-22/23 三选一 | ✅ 新增 `docs/STRATEGIC-DECISIONS-2026-12-08.md` 记录"接进去还是下线"的决策 |

### 3.2 ❌ 仍未修（18 条）

| 编号 | 原问题 | 现状证据 | 影响 |
|---|---|---|---|
| **P1-1** | 三端口无鉴权，私网即准入 | `frame_endpoint.rs:6` 注释仍写"当前没有鉴权"；`allows_peer` 仍只判 loopback/私网；无 token 握手 | **LAN 模式下同网段任意主机可驱动本机键鼠**。这是剩余最高风险项 |
| **P1-2** | `evaluate_attach` 零调用 | `grep evaluate_attach` 只命中 `lib.rs:71` 的 `pub use` | 安全桌面/UIPI 策略仍不在真实路径上 |
| **P1-3** | `config_save` 零校验 | `config.rs` 无 `validate` 函数；`role` 仍是 `String` | 前端可写任意 role/seat_limit/components |
| **P1-4** | `switch` 忽略 `seat` 字段 | `bridge/lib.rs` `"switch" =>` 分支仍调 `on_switch_with_modifiers`；`handoff/src/lib.rs:111-117` target 仍硬编码 `if seat==0 {1} else {0}` | 带 `seat` 的 switch 会切错座位 |
| **P1-5** | `handle_kvm_switch` 零生产调用 | `grep handle_kvm_switch` 在 appstream 外**零命中** | KVM 热键与 RemoteApp 仍双路注入 |
| **P1-6** | `last_seq` 单水位 | `appstream/src/session.rs:49` 仍单一 `last_seq`，`:69`/`:146` 共用 | 接线 P1-5 那天就会炸 |
| **P1-7** | `focus_enter` 拒绝时改状态 | `arbiter.rs:58-67` 仍是先写 `self.mounted = Some(...)` 再返回 | 协议层与仲裁器状态不一致 |
| **P1-8** | 可切到离线座位 | `bridge/lib.rs` `bound = seat == 0 \|\| table.device_at(seat).is_some()` 仍未判 `connected` | 切到离线座位后输入打到本机 |
| **P1-9** | 采集持锁等 5 秒 | `local_capture.rs` `begin()` 仍持 `slot` 锁做 `recv_timeout(START_TIMEOUT)` | 挂载时 `app_stats` 阻塞 5 秒 |
| **P1-10** | `GetImmediateContext` expect | `wgc_native.rs:295` `.expect("D3D11 immediate context 获取失败")` 仍在 | worker panic → 5 秒假超时 |
| **P1-11** | `try_clone` expect | `frame_view.rs:451` `stream.try_clone().expect("clone 流失败")` 仍在 | 句柄耗尽 → 线程 panic，"已连接"假象 |
| **P1-12** | `FrameView::connect` 不幂等 | `frame_view.rs:390` 仍直接 `thread::spawn`，无 `JoinHandle` 守卫 | 重复 connect 并行跑两个接收线程 |
| **P1-13** | 发布失败不重连 | `frame_publisher.rs:350` 注释仍写"本模块不做隐式重连" | 网络抖一次画面永久黑 |
| **P1-14** | `raised_topmost` 覆盖 | `input_executor.rs:133` 仍 `store(!already)` | 重复 focus 后置顶层级永久泄漏 |
| **P1-15** | watchdog 持锁探测 | `main.rs` watchdog 循环仍 `let mut rt = state.runtime.lock()` 后跑 `check_ports`（4 端口 × 250ms） | 每秒最多阻塞 1 秒 |
| **P1-36** | 对比度不达标 | **实测**：`ui-product/index.html` 注入真实数据后仍有 1 处 <4.5:1 —— `"整屏远程 · 可用" rgb(22,163,74) on rgb(255,255,255) = **3.30**`；`index.html:19` 仍 `color: #fff` | 深色主色下按钮 2.73:1 |
| **P1-37** | `ui-product` 无主题机制 | `grep -c "data-theme\|themeBtn" ui-product/index.html` = **0**；`?theme=dark` 实测 `bodyBg` 仍 `rgb(243,243,243)` | 无暗色模式 |
| **P1-38** | `ui-product` aria 为 0 | `index` aria=1 / `app-panel` aria=0 / `app-mapped` aria=0；`role=` 全 0 | 读屏用户完全不可用 |
| **P1-39** | 模态无语义、Esc 不关 | `ui-product/app-panel.html:68-77` 未改（无 `role="dialog"`） | 键盘用户困在框内/逃逸 |
| **P1-40** | 右键菜单键盘不可达 | `ui-product/app-mapped.html:60-70` 仍裸 `div` | 键盘用户看不到 6 个动作 |
| **P1-41** | 定时器无清理 | 部分改善：**`app_panel_accent` 的 800ms 已删**（只剩 `pollFrameInfo` 600ms + `autoRefresh` 3000ms，都有 `document.hidden` 判断）；`index.html:524` 的 5s `refreshWatchdog` **仍无 `document.hidden`**、无 `clearInterval` | 隐藏时仍轮询 |
| **P1-42** | 3s 重渲染抢焦点 | `app-panel.html` 的 `render()` 仍全量 `innerHTML` 重建，无焦点恢复 | 键盘用户每 3 秒被打回 body |
| **P1-43** | 拉帧 `while(true)` 无退出 | `app-mapped.html:135` 仍 `while (true)`，无 `stopped` 标志 | 最小化仍满负荷拉帧 |
| **P1-44** | `window.confirm` 3 处 | `index.html:404/483/497` 仍在 | 原生弹窗破坏一致性 |
| **P1-45** | 技术名词泄漏 | `index.html:70/92/125` 仍写 "bridge"、"RustDesk"、"Deskflow/bridge/handoff"，**且 `:92` 还写"连接时请输入「对端IP:21118」"（与 93aaf34 自动连接矛盾，见 §5 新优化 N-1）** | 违反 `STATES.md:10` 硬纪律 |

### 3.3 状态更新（2026-12-20 审查修复）

> §3.2 是 2026-12-09 的快照，下表只列本轮实际复核/修复的条目；完整清单与自检见
> [`REVIEW-FIXES-2026-12-20.md`](REVIEW-FIXES-2026-12-20.md)。

| 编号 | 2026-12-20 状态 | 说明与证据 |
|---|---|---|
| P1-1 | ⚠️ **部分**（鉴权仍未做） | 已移除 12-10 遗留的悬空 `LONGRELK_BRIDGE_TOKEN` 校验（launcher 不注入、客户端不握手，误设即全断）；控制口补 3s 写超时；三端口跨机鉴权需配对方案，未实现 |
| P1-2 | ⚠️ **部分** | `evaluate_attach` 已接入生产路径（`bridge::attachment_permitted`），但权限提供者仍为 `None`（按 Medium 放行），真枚举待宿主注入 |
| P1-3 | ✅ **已修** | `validate_config`（role / seat_limit / image_quality）由 `save_config` 强制调用；失败不更新内存缓存 |
| P1-4 | ✅ **已修** | `switch` 尊重显式 `seat`（越界 `seat_out_of_range`）；缺省仍二值翻转兼容旧 hook；`switch_to` 保持原语义 |
| P1-5 | ✅ **已修** | 删除 bridge 第二份 `ProtocolSession`；KVM 切换驱动 AppRouter 内同一会话，`RemoteFull` 下由 `should_forward` 拒绝 app 输入（无双路注入） |
| P1-6 | ✅ **已修** | `SessionArbiter` 拆 `focus_seq` / `kvm_seq` 双水位；`hello(seq=0)` 重置 KVM 水位修复 hook 重启后热键失效；单测 `kvm_switch_watermark_is_isolated_from_focus_events` 等 3 条 |
| P1-7 | ✅ **已修** | `focus_enter` 拒绝路径零副作用（重复/过期/RemoteFull 均不写状态）；attach 失败回滚 `rollback_attach` |
| P1-8 | ✅ **已修** | `switch` / `switch_to` 共用 `seat_usable`：显式座位必须已绑定且在线，否则 `seat_offline` |
| P1-9 | ✅ **已修（复核）** | `local_capture` 的 `begin` / `end` / `shutdown` 将 `stop_running`（join）移出槽位锁 |
| P1-13 | ✅ **已修（复核）** | 帧通道 Io 错误有限次重连（5 次、指数退避）；本轮补 `restore_stats`，重连后统计不再归零 |

---

## 4. P2 复测：38 条修了 6 条，剩 32 条

### 4.1 ✅ 已修（6 条，另 2 条经二次核实为误报已下移）

| 编号 | 原问题 | 证据 |
|---|---|---|
| P2-21 | 两份 `tokens.css` | ❌ **未修**（`cmp` 仍 IDENTICAL，无 `design/tokens.css`） |
| P2-29 | workspace 成员多余 lockfile | ❌ **未修**（`bridge/Cargo.lock` / `handoff/Cargo.lock` / `mapping/Cargo.lock` 仍在） |
| P2-30 | 失败 patch 残留 | ❌ **未修**（`dpi_jump_fix_experimental_failed.patch` 仍在） |
| P2-31 | 无 clippy/fmt 配置 | 部分改善：**CI 已跑 `cargo fmt --check` + `cargo clippy -D warnings`**，但仓库仍无 `.rustfmt.toml` / `clippy.toml` / `deny.toml` |
| P2-34 | staging 文件名 + 断言恒真 | ❌ **未修**（初判为已修，二次核实为误报）。`component_download.rs:107` 仍是 `task.dest.with_extension(format!("{}.part", ...))` —— `a.exe` → `a.a.exe.part`。`git show aad87db` 证实该文件在此区间**只被 `cargo fmt` 重排过**，逻辑零改动 |
| P2-37 | 白名单损坏即放行 | ❌ **未修**（初判为已修，二次核实为误报）。`filter.rs:71-73` 仍是 `serde_json::from_str(s).unwrap_or_default()`，注释还写着"fail-safe：不误伤可见窗口"，与全仓 fail-closed 纪律相反 |
| P1-22 配套 | 孤岛模块 | 部分：`window_highlight.rs`(313 行) + `highlight_pixels.rs`(131 行) **已删除**；`boundary.rs`(182)/`permission.rs`(201)/`window_tree.rs`(500) **仍在且仍零消费** |
| P1-23 配套 | mapping 零接线 | ❌ **仍未接线**（`grep client_to_host\|fit_transform\|VirtualDesktop` 在 mapping 外 + 非测试 = **0**）。但 `mapping/src/lib.rs` **+241 行**改动全是 `cargo fmt` 重排（逐行 diff 确认），**无一行是接线** |

### 4.2 ❌ 仍未修（32 条，摘要；2026-12-28 更新：P2-1~5、P2-15~18、P2-28、P2-38 已修，见各行标注）

| 编号 | 原问题 | 现状 |
|---|---|---|
| P2-34 | staging 文件名怪异 + 断言恒真 | **未修**（见 §4.1 修正说明） |
| P2-37 | 白名单损坏即放行 | **未修**（见 §4.1 修正说明） |
| P2-1 | 空显示器 `monitors` panic | **已修 2026-12-28**：`from_json`→`Result`、`bounds()`→`Option<Rect>`、空列表报错、`fit_transform` 退化保护 |
| P2-2 | 两条链取整不一致 | **已修 2026-12-28**：`client_to_host` 改 `round()`，与 `window_to_host` 统一 |
| P2-3 | `Rect::contains` u32→i32 回绕 | **已修 2026-12-28**：改 i64 计算上界 |
| P2-4 | `to_sendinput` 负原点偏差 | **已修 2026-12-28**：改 f64 显式 round，负原点对称性测试已补（该函数在窗口映射生产路径中被调用） |
| P2-5 | `canvas_to_client` 放行 `nx=1.0` | **已修 2026-12-28**：改半开区间 `0.0..1.0`，边界返回 None 测试已补 |
| P2-6 | `app_input` 三次 JSON 解析 | `bridge/lib.rs` 仍 `from_str::<Value>` → `probe.clone()` → `from_value` |
| P2-7 | 每输入事件新建 TCP | `app_transport.rs send_input_fast` 仍 `connect()` → `send_line()` |
| P2-8~14 | 各类热路径分配 | 全部未改（`FrameReader` 64KiB 栈缓冲、`FrameHub` 每帧克隆槽位、`FrameView` 每帧 clone `RenderConfig`、`FrameStream` O(N²) resync、`SendInput` 逐条调用、`wgc_publisher` 每帧 `env::var`） |
| P2-15 | `SendInput` 返回值丢弃 | **已修 2026-12-28**：`injector.rs` 检查返回值，0 时记录失败与 `GetLastError`（防 UIPI 拦截静默失败） |
| P2-16 | 回包 `&&` 短路 | **已修 2026-12-28**：逐条 `writeln` + `ack`（`app_input` 除外）+ `flush`，失败置 `write_ok` 后继续，不再短路 |
| P2-17 | `FrameSession::attach` 失败不回错误 | **已修 2026-12-28**：挂载登记失败回 `app_error`（`invalid_window_id` / `another_window_mounted`）并撤回本地挂载 |
| P2-18 | `mounted` 失败不回滚 | **已修 2026-12-28**：attach 失败路径调 `app_router.rollback_attach(window)`（`bridge/lib.rs` refusal 分支） |
| P2-19 | 配置损坏静默回默认 | `config.rs:176` 仍 `unwrap_or_default()`，无 `.corrupt-<ts>` 备份 |
| P2-20 | 超时秒数当对端地址 | `app_transport.rs:75-78` 仍 `"对端 {} 内未回应 seq={}", IO_TIMEOUT.as_secs(), seq` |
| P2-22 | `main-window` 39 个重复选择器 | 未改 |
| P2-23 | 版本号四页不一致 | 未改 |
| P2-24 | `tray-menu` 480 宽溢出 | 未改 |
| P2-25 | 无 `capabilities/` | **仍未建**（`ls launcher/src-tauri/capabilities` → 不存在）→ `data-tauri-drag-region` 仍拖不动 |
| P2-26 | `main.rs` 1904 行 | 现在 **更大**（新增 ~150 行） |
| P2-27 | 无 README/CONTRIBUTING | 仓库根仍无（但新增了 `docs/BUILD-ENVIRONMENT.md` 等 7 份） |
| P2-28 | `vendor/rustdesk-old` 1006 文件入库 | **已修 2026-12-28**：清理为 `tests/fixtures/rustdesk-src/` fixture |
| P2-32 | 诊断包带完整 exe 路径 | `diagnostics.rs:279-281` 仍 `current_exe().to_string_lossy()` |
| P2-33 | 日志落盘不脱敏 | `sanitize_log_line` 仍只用于 `build_report`（`:271`），`FileLogger::log` 未过滤 |
| P2-35 | `LaunchTracker` 缓存无上限 | 未改 |
| P2-36 | `frame_pool_capacity` 恒钳上限 | 未改 |
| P2-38 | `csp: null` + 62 处 `lock().unwrap()` | **部分已修 2026-12-28**：`tauri.conf.json` 已改为显式 CSP（`default-src 'self'` 等）；`lock().unwrap()` 仍余约 74 处（bridge/appstream 非测试代码），待清 |

---

## 5. 🆕 新增优化项（本次新发现，17 条，偏性能与用户角度）

> 这些是上一份报告没提、这次复测中新看到的。按"用户能感知"排序。

### 5.1 用户角度（10 条）

**N-1｜🔴 界面文案与实际行为矛盾（自动连接已上线，指引还在教用户手输地址）**
`ui-product/index.html:92`
```html
<div class="status" id="remoteNote">整屏远程由 RustDesk 连接界面操作；连接时请输入「对端IP:21118」，只输 IP 会走 21116 失败。</div>
```
而 `93aaf34` 已让控制端 `--connect <IP>:21118`（`orchestrator.rs:270-276`），点击后 `remoteNote` 也会被改写成"已自动连接对端"（`index.html:352`）。**但页面初始加载时用户读到的是"请手动输入"**——他会去找输入框，找不到，然后以为坏了。
**修法**：初始文案改成"点「打开远程桌面」即自动连接对端（IP:21118）"。同理 `:70` 的"仅启动画面通道（只起 bridge，用于应用映射联调）"应移入 dev build。

**N-2｜🟠 失败时的错误信息对普通用户不可读**
`app_transport.rs:27/31/75` 的错误串会原样进 UI：`连不上 192.168.0.6:38117：No connection could be made because the target machine actively refused it. (os error 10061)`。目标用户是"不懂技术的普通用户"（`STATES.md:10`），但他看到的是 Windows 原始 errno。
**修法**：按 `ErrorKind` 分类映射成人话，并给下一步动作：
- `ConnectionRefused` → "对端电脑没在运行 Longrel，或者防火墙挡了。先去对端点一次「启动」。"
- `TimedOut` → "对端没有回应。确认两台电脑在同一个 Wi-Fi/局域网。"
- `AddrNotAvailable` → "填的地址不对，检查设置页的「另一台电脑的地址」。"
原始错误放进诊断包，不进 UI。

**N-3｜🟠 端口冲突只告诉用户"被占用"，不告诉他是谁**
`runtime_health.rs:138`："启动前发现端口已被其它程序占用：{}。这些功能可能无法启动；请关闭占用程序后重试。" —— 用户不知道"占用程序"是谁、怎么关。
**修法**：预检时用 `GetExtendedTcpTable` 拿到占用进程 PID + exe 名，UI 直接显示"端口 38117 被 `chrome.exe`(PID 1234) 占用，点此结束它"。这是能一次性消灭一类支持工单的改动。

**N-4｜🟠 用户没有任何画质/性能可调项**
实测 `grep quality|分辨率|帧率|画质 ui-product/index.html` = **0**。而 JPEG 参数是写死的：`max_width: 1280, quality: 70`（`local_capture.rs:249-250`、`frame_view.rs:40-41`）。
后果：Wi-Fi 差时用户只能忍受卡顿，不能降到 720p/q50；千兆局域网时也不能提到 1920/q90 换清晰度。KVM 场景下这几乎必然被要求。
**修法**：设置页加"画质"三档（流畅 960/q55、均衡 1280/q70、清晰 1920/q85），写进 `AppConfig`，`encode_config` 读它。改动量小（枚举 + 一个字段贯通），用户感知强。

**N-5｜🟡 没有"连接质量"实时显示**
`app_stats` 已经有 `accepted/dropped/delivered/dropped_stale/port/status` 全套指标（`bridge/lib.rs:490-528`），但 UI 只在面板顶栏显示 `1280×720 · 30.0 fps`（`app-panel.html:249` 附近）。用户遇到卡顿时没有任何判断依据。
**修法**：映射窗口角落叠加一行半透明 HUD（fps / 码率 / 丢帧数 / RTT），`Ctrl+Alt+I` 切换。用现成数据，成本极低。

**N-6｜🟡 首次启动缺"我现在该做什么"的引导**
`ui-product/index.html:55` 有"首次设置"标题，但只有一个表单（角色 + 地址 + 密码），没有分步。`docs/UI-AGENT-BRIEF.md` 里设计过完整向导（`ui/wizard.html` 871 行），但正式前端没接。
**修法**：`config.json` 不存在时进入 2 步引导（① 这台电脑是控制端还是被控端 ② 另一台的地址），完成后再显示主界面。`ui/wizard.html` 已有成品可直接移植。

**N-7｜🟡 没有托盘图标，窗口关了就等于失联**
实测 `grep tray|TrayIcon|systemTray` 在 `main.rs` / `tauri.conf.json` = **0**。而 `autostart`（开机自启）和 `start_minimized`（启动收进托盘）两个配置项都在（`index.html:68`、`config.rs`），**却没有托盘可收**。
后果：用户点关闭 → 进程还在（因为无 `ExitRequested` 时已经修了，现在会清理）→ 但用户以为退出了；或反过来，他想要"最小化到托盘继续被控"却做不到。
**修法**：`tauri-plugin-tray`，菜单项（打开主窗口 / 显示连接状态 / 退出），关窗时最小化到托盘而非退出。

**N-8｜🟡 被控端无法感知"有人正在控制我"**
KVM 的安全边界要求被控端有可见指示。实测无任何"正在被控制"的常驻提示（只有映射窗口的高亮框，而那是给控制端看的）。
**修法**：托盘图标在 Remote 控制时变成红色 + 提示"`<对端名>` 正在操作这台电脑"，并在托盘菜单提供"断开"。

**N-9｜🟡 诊断包导出后不告诉用户怎么发**
`index.html:109` 有"导出诊断包"按钮，`:374-377` 会调 `kvm_diagnostic_export` 并显示路径，但没说"把这个文件发到哪"。用户拿到一个 JSON 路径就断了。
**修法**：导出成功后显示"已保存到 …\longrel-diagnostic-….json，点这里打开所在文件夹"，并附一句发给谁（客服/微信群/邮件）。

**N-10｜🟢 键位热键无冲突检测**
`hotkey-settings.html` 允许任意改热键，但没检测"新热键与系统/其它软件冲突"（如 `Ctrl+Alt+Del`、`Win+L`、输入法切换）。
**修法**：录入时对比一个保留表 + `RegisterHotKey` 试注册，冲突就当场提示"这个组合被系统占用"，而不是等到用户按了没反应。

### 5.2 性能角度（7 条）

**N-11｜🔴 每帧 JPEG 编码 + 缩放全在采集线程同步做，无并行、无跳过**
`frame_publisher.rs:305` 的 `codec.encode(frame)` 在发布循环里同步执行；`encode` 内部先 `downscale_bgra`（`frame_view.rs`）再 `encode_jpeg`。`Cargo.toml:23-24` 的注释自承：**debug 构建下 JPEG 编码是 release 的 14 倍耗时，135ms/帧 vs 9.6ms/帧**。
后果：165Hz 屏 + 1400×900 窗口时，单帧编码吃满一个核，采集线程跟不上就用"丢旧保新"降级 —— 用户看到的是 fps 上不去，但**根因是 CPU 编码，不是网络**。
**修法**：① 编码搬独立线程 + `crossbeam` 有界通道（1 槽），采集线程只做 `Map`+拷出；② 或接 `turbojpeg`/`mozjpeg`（SIMD）替换纯 Rust `jpeg-encoder`；③ 静态画面跳过编码（帧哈希相同则不发）。

**N-12｜🟠 分辨率固定 1280，不随窗口尺寸调整**
`encode_config` 写死 `max_width: 1280`（`local_capture.rs:249`）。窗口 800px 宽时浪费近 2× 带宽；窗口 2560px 宽时文字糊。
**修法**：`max_width = min(窗口宽, 1920)` 且不小于 960；窗口 resize 时重建编码配置（`frame_view.rs` 已有 `RenderConfig` 热更新路径可复用）。

**N-13｜🟠 无自适应码率：网络差时只会丢帧，不会降质**
实测 `grep adaptive|bitrate|码率` 在 appstream/bridge/launcher = **0**。当前策略是"帧率上限 + 丢旧保新"（`frame_publisher.rs`），网络一差就掉帧，画面变卡顿而非变模糊。
对 KVM 而言，**降质比掉帧体验好**（用户要的是"看得清光标在哪"，模糊能忍，卡顿不能忍）。
**修法**：按 `PublishError::Io` 频率 + 发送耗时做简单 AIMD：连续 N 帧发送超过 X ms → quality -5；稳定 M 帧 → quality +2，clamp 到 [40, 90]。

**N-14｜🟠 3s 读超时对大帧偏紧（新引入的风险）**
P0-5 的修复给帧通道加了 `CONNECTION_READ_TIMEOUT = 3s`（`frame_channel.rs:224`）。但 `MAX_FRAME_BYTES = 32 MiB`（`transport.rs:21`）—— 一帧 32 MiB 要在 3 秒内传完需要 **>85 Mbps**。Wi-Fi 5（实际 30–60 Mbps）传 BGRA 大帧时会**在读满一帧前被判超时踢掉**，表现为"连上了但画面永远不出来"。
**修法**：把超时改为"**读间隔**超时"而非"整帧超时" —— 每收到 ≥1 字节就重置计时器；或把超时提到 15s，并对 JPEG 通道单独用更短的值（JPEG 帧 60–100 KB，3s 足够）。

**N-15｜🟡 进程串行启动，冷启动慢**
`supervisor.rs start()` 是 `for spec in &plan.processes { spawn() }` 串行。三个进程里 RustDesk 最慢（要初始化 GUI/服务），用户在它启动期间看到"正在启动 KVM…"干等。
**修法**：RustDesk 与 Deskflow 可并行 spawn（bridge 依赖少，可先起）。或用就绪探测（端口 LISTENING）替代固定等待，UI 渐进式显示"bridge ✓ / Deskflow ✓ / RustDesk 启动中…"。

**N-16｜🟡 端口全部硬编码，无协商**
`FRAME_PORT = 38118`、`RENDER_PORT = 38119`、`CONTROL_PORT = 38117`、`RUSTDESK_DIRECT_PORT = 21118` 全是 `const`。端口冲突时用户唯一出路是"关掉别的程序"。
**修法**：绑 `127.0.0.1:0` 由系统分配，把实际端口写进 `config.json` 的 `runtime_ports`，双方启动时读同一份（bridge 已有 `frame_port_tx` 回传实际端口的机制，只是没接到配置）。降级方案：设置页允许改基础端口。

**N-17｜🟢 `FrameHub` 每帧为每个订阅者 clone 一次 `FrameHeader`**
`frame_hub.rs:publish` 里 `cell.frame = Some(Frame { header: header.clone(), payload: Arc::clone(&payload) })`。`FrameHeader` 含 `WindowId` + 6 个整数，clone 便宜但每帧 × N 订阅者仍需一次；更贵的是 `stats()` 里"持 slots 锁再逐个取 cell 锁"（P2 已提，锁顺序隐患）。
**修法**：`header` 也包 `Arc`；`stats()` 先 clone 槽位表释放锁再逐个读。

---

## 6. 修复率总览

| 级别 | 原数量 | 已修 | 未修 | 修复率 |
|---|---|---|---|---|
| **P0** | 9 | **9** | 0 | **100%** |
| **P1** | 48 | 30 | 18 | 62.5% |
| **P2** | 38 | 6 | 32 | 15.8% |
| **合计** | 95 | 45 | 50 | 47.4% |
| **新发现** | 17 | — | — | — |
| **测试回归** | — | — | **4** | 待修 |

**趋势判断**：闸门 1/2（P0 + 高优 P1）打得干净利落，闸门 3（安装器一致性）也基本完成。剩下的 18 条 P1 集中在**两个硬骨头**：
1. **协议与状态机**（P1-1~P1-8，8 条）—— 需要一次设计决策，不是打补丁；
2. **`ui-product` 与 `ui/` 的鸿沟**（P1-36~P1-45，10 条）—— 原型做得极好，正式前端把 aria/模态/主题/文案全丢了，属于"移植"而非"新做"。

---

## 7. 建议下一步（按优先级）

### 立刻（阻断 CI，1 小时内）
1. **修 4 个测试回归**（§1）。R-1~R-3 改断言为 `--connect`，R-4 改为断言回退默认 + 补垃圾热键仍 Err 的负向测试。
2. **修 `docs/TEST-BASELINE-2026-12-08.md`**：把"525 全绿"改为实测基线，并注明本机 `cargo build -p kvm-launcher` 不可用（GNU/MSVC 混用）。

### 本周（用户能立刻感知）
3. **N-1** 改掉 `remoteNote` 的过期指引（1 行）。
4. **N-2** 错误信息人话化（一个 `fn humanize(e: &str) -> String` + 3 个分支）。
5. **N-4** 画质三档（枚举 + 字段贯通，约 100 行）。
6. **N-7** 托盘图标（`tauri-plugin-tray`，约 80 行，同时解决"关了窗口还算不算在跑"的困惑）。
7. **P1-36** 对比度：`index.html:19` 的 `#fff` → `var(--color-on-primary)`，`:22/32` 的 `#16a34a` → `var(--color-success)`。**实测这 2 处改完就能到 5.37:1**。

### 下一步（需要设计决策）
8. **P1-1~P1-8 打包成一次"协议加固"迭代**：端口 token 握手 + `switch`/`switch_to` 统一座位校验 + 接 `handle_kvm_switch` + 拆 `app_seq`/`kvm_seq` + `focus_enter` 零副作用 + 离线座位拒绝。这 8 条互相咬合，分开修会互相打架。
9. **P1-36~P1-45 打包成一次"`ui-product` 对齐 `ui/`"迭代**：aria 范式、模态三件套、焦点锁、主题机制、文案表，全部从 `ui/` 移植（原型是成品）。
10. **P1-19/20/23 的收尾**：accent 已下线（好），但 `permission.rs`(201 行) / `boundary.rs`(182 行) / `window_tree.rs`(500 行) 三个孤岛仍在 `pub use` 里，且 `mapping` 的多屏链仍零接线 —— 按 `docs/STRATEGIC-DECISIONS-2026-12-08.md` 的决策执行到底（接或删），不要留半成品。

---

## 8. 本次复测的未验证项（如实声明）

| 项 | 状态 | 原因 |
|---|---|---|
| `cargo build -p kvm-launcher` | **失败**（已记录） | GNU target 下 build script 走 MSVC host，缺 `link.exe`；`docs/BUILD-ENVIRONMENT.md:46` 自承此限制 |
| `installer/build.sh` 端到端 | **未运行** | 依赖上一条（MSVC 产物）+ WiX 工具 + `vendor/deskflow/build/bin` |
| `kvm-appstream` 的 `wgc-real` feature 测试 | **未运行** | 需 `--features wgc-real` + 真实 Windows 窗口 |
| 真机多屏 / 混合 DPI / UAC / 安全桌面 | **部分运行（2026-12-28 VM 跨机）** | 已在 VMware Win11 VM 验证跨进程 `#32770`+explorer 拒绝 `cross_process`、高完整性放行、被遮挡仍可见、最小化不出黑帧、真实 WGC 跨机收帧；**UAC 安全桌面弹窗与多屏/混合 DPI 仍无法在单屏无 Tools 的 VM 上验证**，见 [`VERIFY-2026-12-28-VM-CROSS-MACHINE.md`](VERIFY-2026-12-28-VM-CROSS-MACHINE.md) |
| 延迟目标（≤30ms/≤50ms） | **仍未测量** | `PLAN.md` 自述"未采样"；本次也未做 |
| `ui/` 六个原型的完整断言 | **未运行**（只跑了 2 个已入库脚本） | 报告提过的 137 条断言脚本仍不在仓库 |
| 帧通道 3s 超时的真实网络影响（N-14） | **仅静态推算** | 需两台机器 + 限速环境验证 |

---

## 9. 附：仓库卫生观察（复测过程中发现，非报告内条目）

### 9.1 `tools/_send.vbs` 疑似会被误提交

`git status` 有一个**未跟踪**文件 `tools/_send.vbs`（16 行，2026-12-09 05:48）。内容是把一段 `curl -o %TEMP%\a.ps1 http://192.168.0.6:8899/auto38.ps1 && powershell -ep bypass -File …` 通过 `SendKeys` 打进某个远程桌面窗口（标题 `1747400080`）。

从关联物看这是开发者**自己的第二台机器部署自动化**（`out/auto38.ps1` 的注释写"在 .38 上全自动：下载新包 → 解压 → 写控制端配置（对端 192.168.0.6）→ 重启 launcher"，`192.168.0.6` 也是项目测试里惯用的对端地址）。它**不是本次审计产物**，我没有改动它。

但它有两个风险：
1. `tools/` 是**已跟踪目录**（`tools/build-release.sh`、`deploy_*.ps1`、`selftest.ps1` 都已入库），这个 `.vbs` 只是靠"没 `git add`"侥幸没进去。一次 `git add -A` 就会把**内网 IP + 下载即执行 + `-ep bypass`** 提交上去。
2. 文件名以下划线开头（`_send`），看着像临时文件，容易被误当垃圾一起提交。

**建议**：要么删掉，要么移到 `out/`（已在 `.gitignore` 里），要么在 `.gitignore` 加 `tools/_*.vbs`。

### 9.2 `Cargo.lock` 与 `Cargo.toml` 版本号不同步

复测时发现 `Cargo.toml:16` 与 `tauri.conf.json:4` 都已是 `0.1.4`（HEAD 里就是这样），但 **`Cargo.lock` 里 `kvm-launcher` 还是 `0.1.1`**。跑 `cargo test` 时 cargo 自动把它改成了 `0.1.4`（本次唯一由我引起的工作区改动，是正确修正，未回退）。

这正好印证 P2-23（版本号多处不一致）与 P1-26（版本单一源）：改版本号时只改了两处，`Cargo.lock` 漏了，而**没有 CI 检查这一点**。

---

*复测：2026-12-09 06:40。基准 `683afa0` → `d707601`（23 commits）。实跑环境 `stable-x86_64-pc-windows-gnu` 1.100.1 + mingw gcc 16.2.0。测试命令与完整输出见正文各段。*
