# G6 日志与诊断 + 崩溃自动重启定时器 — 实现说明

日期：2026-12-06　范围：`launcher/src-tauri/`（核心逻辑）+ `ui-product/index.html`（产品前端）
设计依据：`docs/PRODUCT-DELIVERY.md` §G6、`PLAN.md` G6；用户追加要求「崩溃自动重启定时器」。

## 1. 交付内容

| 模块 | 文件 | 职责 |
|---|---|---|
| 日志 | `src/diagnostics.rs` · `FileLogger` | `%APPDATA%\Longrel\logs\longrel.log` 结构化日志；1MB 轮转保留 3 份；`tail(n)` 供诊断读取 |
| 诊断 | `src/diagnostics.rs` · `DiagnosticReport` | 配置脱敏 + 运行快照 + 看门狗状态 + 最近 50 行日志 + 系统信息；导出 JSON 到 `%APPDATA%\Longrel\diagnostics\` |
| 自动重启 | `src/watchdog.rs` | 注入时钟的纯逻辑定时器：指数退避、稳定窗口、次数上限、放弃与重置 |
| 接线 | `src/main.rs` | `Arc<Mutex<Runtime>>` 单一锁 + 后台线程每 2 秒 tick；5 个新命令 |
| 前端 | `ui-product/index.html` | 自动恢复状态展示、「导出诊断包」按钮与路径提示 |

> 2026-12-20 追加：子进程（`kvm-bridge` / `deskflow-core` / `rustdesk`）的 stdout/stderr 也落盘到 `%APPDATA%\Longrel\logs\<exe>.log`（单文件超 2 MiB 在下次 spawn 前轮转为 `.log.1`），不再因 GUI 隐藏控制台而丢失；bridge 帧发布循环每 10 秒写一行区间收帧率、编码均/峰、发送均与累计丢帧（`LONGREL_PUB_STATS=1` 时 2 秒）。诊断包 `recent_logs` 仍只含启动器 `longrel.log` 尾部，子进程日志需单独查看上述文件。

## 2. 诊断包脱敏（硬性验收）

设计稿的验收条件是「诊断包不含密码明文」。实现采取三层防御：

1. `redact_config()`：把配置里所有键名含 `password` / `secret` / `token` 的字段替换为 `[REDACTED]`。DPAPI blob 存在 `passwordEncrypted`，必然命中。
2. `sanitize_log_line()`：二次过滤已知 blob 与 `password=` / `密码=` / `token=` 形态的行内值。
3. `build_report()` 只接收已脱敏的 `Value` 与过滤后的日志行，从不直接序列化原始 `AppConfig`。

测试 `diagnostic_report_never_contains_password` 明确断言：即使配置里放已知 blob、日志里出现已知密码串，生成的报告文本与导出文件都不含它们；同时保留对端 IP 等非敏感字段便于排障。系统信息只采 OS / 架构 / 可执行文件路径，不采用户名与机器名。

## 3. 崩溃自动重启策略

- **前置条件**：只有 `RunState::Running` 才检查健康。用户主动停止（`Idle`）或启动失败（`Failed`）不会被定时器「复活」。
- **首次崩溃立即重启**；之后按 `base(2s) → 4s → 8s → … → max(30s)` 指数退避，避免抖动风暴。
- **稳定窗口**：连续运行 60 秒无崩溃后清零计数，长期运行不会因偶发崩溃被误判为反复崩溃。
- **次数上限**：默认 5 次；达到后 `disabled=true`，停止自动干预，UI 提示「请检查连接后重新点启动」。用户重新点启动或停止时 `reset()` 解除。
- **时钟注入**：`tick_at(..., now: Instant)` 供测试使用，11 条看门狗测试零 sleep、零真实进程。

后台线程每 2 秒拿一次 runtime 锁，只在 `plan` 存在时 tick；每次非 Noop  outcome 写一条日志。

## 4. 接线要点与踩坑

- **单一锁避免死锁**：`Runtime` 用一个 `Mutex` 包住 supervisor / watchdog / plan / logger；`LauncherState` 用 `Arc` 字段克隆给后台线程，命令侧仍是 `tauri::State<LauncherState>`。
- **MutexGuard 重复可变借用**：`rt.watchdog.tick(&mut rt.supervisor, ...)` 编译报 E0499（方法调用会对 `rt` 整体 autoref）。解法是显式解构 `let Runtime { supervisor, watchdog, logger, .. } = &mut *rt;`。
- **State 所有权转移**：两个诊断命令不能互相传 `tauri::State`（非 Copy），抽出内部函数 `build_diagnostic_report(&LauncherState)` 共用。
- **`tauri::State` 不查健康**：`kvm_state` 改为只读快照；原本它调用 `check_health()` 会把 `Running` 提前改成 `Failed`，导致看门狗的前置条件永远不成立。
- **脱敏函数死循环（真实踩坑）**：初版 `while let Some(pos) = out.find(marker)` 只替换 value、保留 marker，`rest` 未推进，`sanitize_log_line("password=xxx")` 永不返回，lib 测试卡死 60s+。已改为单次扫描 + 游标推进，并用 `timeout` 包裹重跑确认。教训：字符串脱敏循环必须证明每轮都消耗输入。
- **`Lines` 迭代限制**：`str::Lines` 不是 `ExactSizeIterator`，`rev().take(n).rev()` 不编译；改为收集到 `Vec` 再切尾。
- **时间戳**：自实现 civil-from-days 输出 UTC ISO8601，未引入 chrono；测试用 `date -u` 核对闰日常量。

## 5. 验证结果

- `cargo test -p kvm-launcher`：**78 条全过**（lib 10 + config 8 + config_effective 3 + config_io 6 + crypto 6 + diagnostics 8 + orchestrator 15 + supervisor 11 + watchdog 11）。
- `cargo build -p kvm-launcher`：成功。
- 启动冒烟 5 秒正常终止、无残留进程；`%APPDATA%\Longrel\logs\longrel.log` 实际写入后台线程就绪日志，例如：
  `[2026-12-06T06:02:09Z][INFO][watchdog] 自动恢复就绪：每 2 秒检查一次进程`
- 诊断导出与脱敏由集成测试在真实临时文件系统上验证（写文件 → 读回 → 断言无敏感串）。

## 6. 已知边界

- 真正让某个子进程崩溃并观察自动重启，需要在装有三个组件的机器上人工验证；本次用 FakeSpawner 注入崩溃，逻辑链路完整但没做真机故障注入。
- 看门狗不会自动修复 `disable` 状态，必须用户重新点启动——这是有意的防抖设计，避免无限重启掩盖根因。
- G4 记录的 RustDesk 路径不一致已由 G9 联调修复（见 `docs/G9-PATH-RESOLUTION.md`）；本阶段未触碰该问题。
- 诊断包里的 `recent_logs` 依赖「写日志时不传凭据」的调用纪律；`sanitize_log_line` 只是纵深防御，无法识别无模式的任意明文。
