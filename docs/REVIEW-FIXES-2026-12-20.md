# 代码审查与修复记录（2026-12-20）

> 来源：2026-12-20 全仓代码审查（只读）→ 用户授权「优先修改代码层面的缺陷」→ 实施 → 自检 → 记录；
> 随后按用户确认的优先级 **1 → 2 → 3 → 6 → 4 → 5** 实施优化批次，见 §4。
> 状态说明：✅ 已修并复核 ｜ ⚠️ 部分处理 / 仍有设计缺口 ｜ ⏳ 未做（需设计或真机验证）。
> 全部改动尚未提交（工作树包含 2026-12-10 批次的未提交改动）。

---

## 1. 自检（对本轮改动的复核）

复核方式：逐项回读实现 + 重新 `cargo fmt` / `cargo clippy -D warnings` / 编译 / 测试 + 推演并发与顺序。

### 1.1 自检中发现并当场修正的问题

1. **高频输入线程会无限积压**（本轮引入，已修）：最初实现为无界 `mpsc` 队列。bridge 不可达时每个事件要等 connect 超时（2s），旧事件会排成长队，重连后补发陈旧输入、内存持续增长。已改为「最新状态单槽覆盖」信箱：输入消息是绝对状态快照（bridge 端 `plan_input` 按状态 diff 注入），只保留最新一帧即可得到正确的最终状态，同时单线程串行发送仍保证顺序。
2. **`app_mapped_window_fit` 锁顺序**（本轮引入，已修）：原先先锁 `state.frame` 再取配置快照；已改为先 `config_snapshot` 再锁 `frame`，避免嵌套锁顺序与其它命令不一致。
3. **注释与冗余字段**（本轮引入，已修）：`FramePublisher` 里重复取两次节拍时间戳、注释仍写「1 槽可替换」；已合并为单一时钟并更新注释；`bridge` 的 P2-16 注释同步说明 `app_input` 不回 ack。

### 1.2 复核确认正确的关键点

- **输入顺序**：`app_input_send` 恢复为同步快速命令（只做校验 + 写入信箱），TCP 发送在单线程工作线程串行执行；前端 `ensureFocus()` 会 `await app_input_focus` 后才发输入，焦点命令与输入不会倒序。
- **配置缓存一致性**：全仓 `save_config` 仅两处调用（`config_save`、组件更新迁移），两处都同步更新 `state.config`；`save_config` 内部强制 `validate_config`，校验失败不更新缓存。
- **会话状态**：`ProtocolSession` 只有一份（AppRouter 内部）；KVM 切整屏 → `RemoteFull` → `should_forward` 拒绝 app 输入；切回座位 0 → `Local`，需重新 focus 才恢复转发；`app_focus` 仍要求 `mounted == window`。
- **双水位**：`SessionArbiter` 拆为 `focus_seq` / `kvm_seq`；`hello(seq=0)` 只重置 KVM 水位，不动 app 水位；带递增 seq 的 hello 不重置（保持既有协议测试语义）。
- **帧发布循环**：每拍只提交一个编码任务并等待其结果，编码与节拍等待重叠；等待带 30s 超时；编码 panic 由 `catch_unwind` 转为单帧失败；`sender_gone` 正常收尾；节拍时间戳取发送开始前一刻。
- **鉴权代码移除的影响**：`LONGRELK_BRIDGE_TOKEN` 全仓仅剩说明性注释（grep 确认），不存在「设了环境变量就断开所有客户端」的悬空行为。
- **前端**：菜单打开期间由菜单独占键盘；菜单打开前已按住的键，keyup 仍会放行（防远端粘键）；菜单项可聚焦、Esc 关闭并还原焦点；app-panel 模态具备初始焦点、Tab 循环与焦点还原。
- **失败测试归因**：50 个失败用例与修复前失败集合一致，全部依赖 `127.0.0.1` 回环连接，本机原生进程回环被系统拒绝（WSA 10060），非代码回归。

---

## 2. 已修复清单

### 2.1 高优先级

| # | 问题 | 修复 | 状态 |
|---|---|---|---|
| 1 | 输入长连接只写不读 + bridge 每条 `app_input` 回 ack → 接收缓冲填满、写调用被堵、输入周期性卡死 | `bridge/src/lib.rs`：`app_input` 不回 ack（错误仍回 `app_error`）；控制口连接加 3s 写超时。`launcher/.../app_transport.rs`：每条输入连接配后台排空线程，连接死亡后自动重建。`docs/ipc-protocol.md` 同步说明 | ✅ |
| 2 | `app_input_send` 同步命令跑主线程、每事件读盘、connect/write 最坏 5s 冻结窗口 | `launcher/.../main.rs`：输入事件只做校验 + 覆盖写单槽信箱，单线程工作线程串行发送；`config_snapshot` 内存快照；面板/输入/启停命令 `#[tauri::command(async)]` | ✅ |
| 3 | 编码线程实际串行、codec panic/退出会让发布线程永久 `wait()` | `appstream/src/frame_publisher.rs`：编码与节拍等待重叠（等待期间收帧进 `pending`）；结果等待 30s 超时；编码 panic 由 `catch_unwind` 兜底；注释更新为实际行为 | ✅ |
| 4 | AIMD 上限 90 覆盖用户档位，smooth/balanced 数秒内升到 90 | `aimd_adjust(quality, delta, ceiling)`：上限 = 用户档位（55/70/85），下限 40；新增单测 `aimd_respects_tier_ceiling_and_floor` | ✅ |
| 5 | 重连后发布统计归零 | `FramePublisher::restore_stats`，重连时继承 seq 与统计 | ✅ |
| 6 | 两份 `ProtocolSession` 不同步；`switch` 不看座位表在线；`hello` 不重置水位（Deskflow 重启后热键失效）；`switch` 显式座位不校验 | `bridge/src/app_router.rs` 新增 `handle_kvm_switch` / `reset_kvm_seq`；`bridge/src/lib.rs` 删除 `app_kvm`，KVM 切换驱动同一会话；`seat_usable` 统一 `switch`/`switch_to` 在线校验；`hello(seq=0)` 重置 KVM 水位；新增 4 条单测 | ✅ |
| 7 | `SessionArbiter` 单水位被 app 焦点与 KVM 热键共用 | `appstream/src/arbiter.rs` 拆 `focus_seq` / `kvm_seq`，`reset_kvm_seq`；新增 3 条单测（含隔离与重置） | ✅ |
| 8 | `LONGRELK_BRIDGE_TOKEN` 鉴权悬空：launcher 不注入、客户端不握手，误设即全断 | 删除 bridge 侧悬空 token 校验与握手代码；保留私网准入闸门 + 写超时；鉴权本身标记为「待配对设计」 | ⚠️ |
| 9 | `attach_permissions` 恒为 `None`，权限检查实际只按 Medium 放行 | 本轮未注入真枚举提供者（需宿主侧 Win32 权限枚举）；`evaluate_attach` 已在生产路径真实执行 | ⚠️ |
| 10 | 死代码 / 未接线：`wait_ports_ready`、`FrameView::set_config`、`app_frame_open` 吞画质错误 | 删除 `wait_ports_ready`；`set_config` 接到 `app_mapped_window_fit`（按窗口物理宽度在档位上限内收紧渲染宽度）；`app_frame_open` 画质非法改为显式报错；`app_mapped_window_open` 等改用配置快照 | ✅ |
| 11 | `image_quality` 未校验、空值/非法值行为不一致 | `config.rs`：`validate_config` 校验枚举；`config_from_json` 空值归一为 `balanced` | ✅ |
| 12 | `SystemSpawner::spawn` 回读磁盘配置注入环境变量 | `ProcessSpec` 新增 `env` 字段，计划层注入 `LONGREL_IMAGE_QUALITY`，spawn 只消费计划；`tests/orchestrator.rs` 构造点同步 | ✅ |
| 13 | `local_capture` 持槽位锁 join 采集线程 | `begin`/`end`/`shutdown` 把 `stop_running` 移出锁 | ✅ |

### 2.2 中低优先级 / 稳定性与体验

| # | 问题 | 修复 | 状态 |
|---|---|---|---|
| 14 | 启动器 GUI 子系统下 netsh/netstat/tasklist 弹黑框；tasklist 非 CSV 行被当成进程名 | `main.rs` / `runtime_health.rs` 统一 `CREATE_NO_WINDOW`；只解析以 `"` 开头的 CSV 行 | ✅ |
| 15 | 托盘左键 / 「打开主窗口」不还原最小化窗口 | 两处补 `unminimize()` 再 `show()` + `set_focus()` | ✅ |
| 16 | app-mapped：菜单键盘操作同时注入远端、菜单项不可聚焦、Esc 不还焦点 | 菜单打开时独占键盘、HUD/菜单开关键不透传、菜单项 `tabindex="-1"` + `:focus` 样式、Esc 关闭并还原 canvas 焦点；已按住键的 keyup 仍放行 | ✅ |
| 17 | app-panel 模态无初始焦点/Tab 陷阱/焦点还原 | `showConfirm`/`hideConfirm` + Tab 循环 + Esc + 关闭后还原焦点 | ✅ |
| 18 | CI 门禁实际为红：fmt 差异、编译警告、clippy `-D warnings` 多处 lint | 全仓 `cargo fmt`；修复 unused_mut / unused import / dead_code / `new_without_default` / `SendInput` 可变引用 / `is_multiple_of` / `div_ceil` / `field_reassign_with_default` 等；补回丢失的 `#[test]`（`app_attach_roundtrip`） | ✅ |
| 19 | 桥接 `app_input` 仍三次 JSON 解析（P2-6） | 上一批次已改为 `&probe` 零拷贝反序列化，本轮复核保留（`bridge/src/lib.rs` ForwardInput 分支） | ✅ |

### 2.3 明确未做（不计入已修）

- **三端口跨机鉴权**（P1-1 本体）：需要双机配对/共享密钥方案；本轮仅清除悬空实现，避免「设了 env 就全断」的陷阱。
- **`attach_permissions` 真枚举提供者**（P1-2 收尾）：需在宿主侧接 Win32 窗口权限/完整性级别查询。
- **`mapping` crate 生产调用为 0**、**`vendor/deskflow` hook 仍发旧 `to:"remote"` 协议**。
- **`filter.rs` 白名单损坏仍 `unwrap_or_default()` 放行**（P2-37）等审查报告中的中低优先级项。
- **真机验证**：多屏/混合 DPI/UAC/安全桌面/延迟、安装器端到端、launcher GNU 构建限制（本机无 `link.exe`）均未运行。
- `node tests/ui-hotkey-navguard.cjs` 本机 Chrome 调试端口未就绪未能运行（且该脚本针对 `ui/` 原型，本轮改的是 `ui-product/`）。

---

## 3. 验证结果（2026-12-20 第一轮实跑）

> 优化批次后的最新实跑数字见 §4.3（500 passed / 49 failed / 3 ignored）。本节保留第一轮历史数字。

| 检查 | 结果 |
|---|---|
| `cargo fmt --all -- --check` | 通过（exit 0） |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过，0 警告 |
| `cargo build -p kvm-bridge --features app-windows` | 通过 |
| `cargo test --workspace --no-fail-fast` | **491 passed / 50 failed / 3 ignored** |
| 内联脚本语法（`node --check`，ui-product 三个 HTML） | 通过 |
| `node tests/ui-hotkey-navguard.cjs` | 未运行（Chrome 调试端口未就绪） |

说明：

- 修复前基线实跑为 485 passed / 50 failed / 3 ignored；本轮新增 6 条单测通过（`kvm-appstream` 190 → 194、`kvm-bridge` lib 43 → 45），失败集合与修复前完全一致。
- 50 个失败全部依赖 `127.0.0.1` 回环连接（`frame_channel` / `frame_publisher` 网络用例、bridge 集成测试、launcher 的 TCP 探测与请求测试），本机原生进程回环连接被系统拒绝（WSA 10060 `connection timed out`），**非代码回归**；需在 CI 或正常机器复跑确认 0 failed。
- 测试环境：`stable-x86_64-pc-windows-gnu` 1.100.1，`CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=C:/msys64/mingw64/bin/gcc.exe`，`CARGO_TARGET_DIR=target-security-fix`。

---

## 4. 优化批次（1 → 2 → 3 → 6 → 4 → 5）

> 用户确认按建议顺序实施，每项完成后自检、跑测试并记录。

### 4.1 实施内容

| # | 优化项 | 实现 | 测试 |
|---|---|---|---|
| 1 | 输入热路径降频 + 几何缓存 | `ui-product/app-mapped.html`：`mousemove` 不再每事件直接 `invoke`，改为只更新 `lastNx/lastNy` 后 `queueInput()`，按 rAF 合并（≤ 显示刷新率）；`bridge/src/input_executor.rs`：新增 150ms TTL 几何缓存，**按键按下（拖动窗口）时绕过缓存**每次现查，避免用旧 rect 映射；查不到几何仍逐次 fail-closed、不缓存失败 | 新增 `geometry_is_cached_for_hover_and_bypassed_while_button_held`、`geometry_ttl_zero_disables_cache` |
| 2 | 健康检查去 TCP 连接与子进程 | `launcher/.../runtime_health.rs`：Windows 用 `GetExtendedTcpTable(TCP_TABLE_OWNER_PID_LISTENER)` 查 **IPv4+IPv6** 监听表判断端口（只读系统调用，不建连、不触发 38119 订阅）；`enrich_owners` 用监听表 PID + `QueryFullProcessImageNameW` 取代 `netstat`/`tasklist` 子进程；非 Windows 保留原 TCP 探测；`Cargo.toml` 增 `Win32_NetworkManagement_IpHelper` / `Win32_Networking_WinSock` / `Win32_System_Threading` features | 新增 `listener_table_reports_real_port_and_owner_pid`（含 IPv6）；`tcp_probe_detects_real_listener_and_closed_port` 仍通过 |
| 3 | 防火墙规则启动缓存 | `launcher/.../main.rs`：`%APPDATA%\Longrel\firewall-rules.cache` 保存「版本 + 规则名」签名，TTL 7 天；命中时跳过 3 次 `netsh show` 查询；规则不存在仍执行 `add`；**全部规则确认/添加成功才写标记**，失败下次照常重试；规则名/清单变化时签名失效 | 新增 launcher bin 单测 `firewall_cache_tests::cache_is_fresh_only_with_matching_signature_and_ttl` |
| 6 | 可观测性（日志 + 指标） | ① `supervisor.rs`：`SystemSpawner::spawn` 把子进程 stdout/stderr 追加到 `%APPDATA%\Longrel\logs\<exe>.log`（与启动器日志同目录），单文件超 2 MiB 下次启动轮转为 `.log.1`；打不开日志不影响启动。② `frame_publisher.rs`：`PublisherStats` 增 `encode_ms`/`encode_ms_max`/`send_ms`，编码线程回报单帧编码耗时；发布循环每 10 秒（`LONGREL_PUB_STATS=1` 时 2 秒）打印区间收帧率、编码均/峰、发送均、累计丢帧。③ `frame_view.rs`：`RenderStats.last_ingest` + `FrameView::latest_age_ms()`；`FrameStatusView.frame_age_ms` 暴露给诊断接口 | 新增 `child_log_rotates_when_over_limit`、`latest_age_tracks_last_ingest`；发布循环统计字段为纯增量 |
| 4 | 帧编码减少每帧分配 | `frame_view.rs`：新增 `downscale_bgra_into`（清空并复用 RGB 缓冲容量），`downscale_bgra` 复用其实现；`frame_publisher.rs`：`JpegCodec` 持有 `rgb: Vec<u8>` 跨帧复用，编码输出不变 | 新增 `downscale_into_reuses_buffer_capacity`、`jpeg_codec_reuses_rgb_buffer_and_output_is_identical` |
| 5 | app-panel 差量渲染与轮询收敛 | `ui-product/app-panel.html`：按 `JSON.stringify` 签名分块（view / peer 下拉 / 窗口列表）跳过未变化 DOM 重建，列表未变时焦点自然保留；`autoRefresh` 连续 3 次无变化 3s→6s、有变化立刻回 3s；`pollFrameInfo` 连续 5 次帧数不变 600ms→2s；补上原本空实现的 `visibilitychange` 监听（切回面板立刻刷新）；两个轮询加防重入，隐藏时不发 IPC | 内联脚本 `node --check` 通过；`display-topology-chain.cjs` 22 PASS / 0 FAIL |

### 4.2 自检（优化批次）

自检中发现并当场修正：

1. **app-panel 定时器双链风险**：`visibilitychange` 若直接 `setTimeout` 会与在途的 `autoRefresh` 各起一条定时器链；改为 `autoRefresh` 防重入（`autoPolling`）+ 可见时调用它立即刷新，`pollFrameInfo` 同样加 `framePolling` 防重入；删除重复的 `silentRefresh`。
2. **几何缓存与拖动冲突**：无条件缓存会让拖动窗口时最长 150ms 仍按旧 rect 映射；改为仅悬停（`buttons == 0`）走缓存，按键按下期间逐次现查。
3. **监听表只查 IPv4 的漏报风险**：双栈监听可能只出现在 IPv6 表；`tcp_listeners` 合并 IPv4 + IPv6 两张监听表，并补 IPv6 断言（系统未启用 IPv6 时该断言自动跳过）。
4. **日志轮转测试句柄未释放**：Windows 上句柄未 drop 会导致临时目录删除失败；测试中显式 `drop(handles)` 后再清理。

复核确认的关键点：

- 输入 diff 语义未变：缓存只影响「几何查询频率」，`plan_input`/`InputDelta` 状态机与动作序列未改；按键/滚轮/焦点路径仍走原逻辑。
- 健康检查不再建立任何 TCP 连接，不会在 38119 等端口制造会话/订阅副作用；端口判断不依赖本机回环是否可用。
- 防火墙缓存只在全部规则成功时写入；`netsh` 失败路径仍返回原告警并且不会写标记。
- 帧发布 seq、AIMD、重连与超时逻辑未改；新增统计只在成功发出后累加。
- 前端菜单键盘独占、模态 Tab/Esc 焦点管理逻辑未改动；差量渲染只跳过内容相同的重建。

### 4.3 验证结果（优化批次实跑）

| 检查 | 结果 |
|---|---|
| `cargo fmt --all -- --check` | 通过（exit 0） |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过，0 警告 |
| `cargo build -p kvm-bridge --features app-windows` | 通过 |
| `cargo test --workspace --no-fail-fast` | **500 passed / 49 failed / 3 ignored** |
| ui-product 三个 HTML 内联脚本 `node --check` | 通过 |
| `node tests/display-topology-chain.cjs` | 22 PASS / 0 FAIL |
| `node tests/ui-hotkey-navguard.cjs` | 未运行（Chrome 调试端口未就绪，且脚本针对 `ui/` 原型） |

说明：

- 第一轮实跑 491 passed / 50 failed / 3 ignored → 本轮 **500 passed / 49 failed / 3 ignored**：新增 9 条单测通过（`kvm-appstream` 194→197、`kvm-bridge` lib 45→47、`kvm-launcher` lib 62→65、launcher bin 0→1）；原 `runtime_health::tcp_probe_detects_real_listener_and_closed_port` 因改查监听表、不再依赖被本机拒绝的回环连接而转通过（50→49）。
- 其余 49 个失败与第一轮失败集合一致，全部依赖 `127.0.0.1` 回环（appstream `frame_channel`/`frame_publisher` 网络用例、bridge 集成测试、launcher `app_transport`），本机原生进程回环被拒（WSA 10060 `connection timed out`），**非代码回归**；需在 CI 或正常机器复跑确认 0 failed。

### 4.4 本轮未做 / 后续候选

- **跨机端到端帧头时间戳**：两端时钟未同步，直接写采集时间戳会得到带时钟偏移的假延迟；按 `docs/LATENCY-MEASUREMENT-DESIGN.md` 的 NTP 式四时间戳方案，待自有传输层落地后再做。本轮只提供可测的本机分段指标（采集端编码/写出耗时、渲染端最近帧龄）。
- **bridge/appstream 的 `eprintln!` 无时间戳前缀**：日志已落盘可见，但跨进程时序关联仍靠猜；可在桥内统一加毫秒时间戳（下一轮低风险项）。
- **前端 `innerHTML + escapeHtml` 渲染方式**未改为 DOM/textContent（项目规范倾向 textContent）；本轮只做差量重建，未改渲染机制。
- 第一轮未做项保持不变（三端口跨机鉴权、`attach_permissions` 真枚举、`mapping` 零接线、`vendor/deskflow` hook 旧协议、真机多屏/DPI/UAC/延迟、installer 端到端、launcher GNU 构建限制）。
- 所有改动仍未提交。
