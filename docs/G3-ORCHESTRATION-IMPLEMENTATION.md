# G3 进程编排实现说明（2026-12-06）

> 状态：G3 已完成。本文记录编排设计、配置生效闭环、C17 降级路径与验证结果，供 G4（安装包）/G6（日志）/G8（协同更新）消费。

## 1. 产物清单

| 文件 | 职责 |
|---|---|
| `launcher/src-tauri/src/orchestrator.rs` | 纯逻辑：`build_launch_plan` 配置→有序进程计划、直连 toml 生成、防火墙命令生成 |
| `launcher/src-tauri/src/supervisor.rs` | `ProcessSpawner` trait + `Supervisor<S>`：顺序启停、失败回滚、崩溃检测/重启、`RuntimeStatus` |
| `launcher/src-tauri/src/config.rs` | 新增 `peer_address` 字段（`#[serde(default)]` 向后兼容），G3 编排消费 |
| `launcher/src-tauri/src/main.rs` | 4 个 G3 命令：`kvm_plan`/`kvm_start`/`kvm_stop`/`kvm_state`；`tauri::State` 持有监督器 |
| `launcher/src-tauri/tests/orchestrator.rs` | 计划生成/直连/防火墙测试（15 条） |
| `launcher/src-tauri/tests/supervisor.rs` | 启停/回滚/崩溃重启测试（11 条，FakeSpawner 无副作用） |
| `launcher/src-tauri/tests/config_effective.rs` | **配置生效闭环**测试（3 条） |
| `launcher/src-tauri/examples/g3_config_effective.rs` | 现场验证程序：真实 config_path 保存→加载→编排→断言→还原 |
| `ui-product/index.html` | 产品前端加对端地址输入 + KVM 控制区（预览/启动/停止） |

## 2. 配置生效闭环（本次核心验收）

用户问"配置生效没"——G3 用三层证据回答：

1. **单元层**：`build_launch_plan(&AppConfig, install_dir)` 把角色/对端地址/热键/座位上限翻译成进程参数。
   - 控制端 `peer=192.168.0.48` → deskflow `client 192.168.0.48` + rustdesk `--connect 192.168.0.48:21118`
   - 被控端 → deskflow `server`，rustdesk 无参数；对端地址字段被忽略
   - 控制端缺对端地址 → `ready=false` + blocker，监督器拒绝启动
2. **集成层**：`config_effective.rs` 把配置 `save_config` 到临时文件，`load_config` 重新读入，构建计划，交给 `Supervisor<RecordingSpawner>` 真实"启动"，断言进程参数与配置一致。覆盖角色切换与缺地址阻塞。
3. **现场层**：`cargo run -p kvm-launcher --example g3_config_effective` 在真实 `%APPDATA%\Longrel\config.json` 上走完整链路，跑完还原。实测输出：

```
[2] 重启后从磁盘加载：role=controller, peer='192.168.0.48', switch=Ctrl+Alt+Scroll
[3] 生成的启动计划 (ready=true):
    Bridge   kvm-bridge.exe     args=[]
    Deskflow deskflow-core.exe args=["client", "192.168.0.48"]
    Rustdesk rustdesk.exe      args=["--connect", "192.168.0.48:21118"]
[✓] 配置生效验证通过
```

**结论：配置生效。** 用户在 UI 保存的 `peer_address` 重启后仍在，并进入 rustdesk.exe 的真实启动参数。

## 3. 进程编排设计

### 3.1 启动顺序（依赖顺序，不可颠倒）

```
1. kvm-bridge.exe       监听 127.0.0.1:38117（控制权仲裁）
2. deskflow-core.exe    server（被控）/ client <peer>（控制），热键切换
3. rustdesk.exe         （被控无参）/ --connect <peer>:21118（控制），远控画面
```

停止时反序：rustdesk → deskflow → bridge，保证依赖方先退出。

### 3.2 失败回滚

`Supervisor::start` 逐个 spawn；任一步失败，反序 terminate 已起进程，状态置 `Failed(reason)`，不留半启动状态。测试 `spawn_failure_rolls_back_started_processes_in_reverse` 覆盖"最后一个失败"场景。

### 3.3 崩溃检测与重启

`kvm_state` 命令调用 `check_health()`（真实实现用 `Child::try_wait()`），发现死亡组件置 `Failed`；`restart(&[component], &plan)` 先清旧句柄再按计划重起，健康进程不动。测试覆盖"只重启崩溃组件、停止后无残留"。

### 3.4 进程注入抽象

`ProcessSpawner` trait 把 spawn/terminate/is_alive 抽象出来：
- 生产 `SystemSpawner` 用 `std::process::Command`（句柄 `Mutex<Child>`，因 `try_wait` 需 `&mut`）。
- 测试用 `FakeSpawner`（存活标志 `Arc<AtomicBool>`），全程不真起进程，CI 可跑。

## 4. C17 降级路径（必须如实处理）

**设计稿原文**：G3 "自动写 `RustDesk2.toml` 直连配置（解决 C15 踩过的坑）"。

**C17 实测结论**（`docs/c17-field-checklist.md`、`docs/platform-notes.md`）：VM 重启后 21118 监听消失，写 toml / 启服务 / CLI **均无效**；唯一可靠方式是用户在 RustDesk GUI 手动打开「设置→安全→启用直接 IP 访问」开关。

**本实现处理**：
- `build_rustdesk_direct_toml` 仍生成 `direct-server='Y'` 片段（保留能力，供 G8 有需要时落盘），但**不宣称它一定生效**。
- `build_launch_plan` 的 `warnings` 字段**始终携带 C17 提示**，前端 `ui-product/index.html` 的 `warn` 区直接展示，用户连接失败时能看到正确操作路径。
- 这是"如实标注限制"而非"假装配置生效"——与项目工程纪律一致。

## 5. 防火墙命令（幂等）

`build_firewall_plan(port, rule)` 生成两步：
1. `netsh advfirewall firewall show rule name="Longrel KVM 直连"`（查询是否存在）
2. `netsh advfirewall firewall add rule name="Longrel KVM 直连" dir=in action=allow protocol=TCP localport=21118`（不存在时添加）

当前只生成命令字符串（纯函数、可测），**未在 G3 自动执行**——需管理员权限，放 G4 安装包以提权方式执行，或 G6 诊断包提供一键命令。理由：启动器在普通用户权限下静默跑 netsh 会失败并误导用户；明确交给提权路径更可靠。

## 6. Tauri 命令

| 命令 | 用途 | 副作用 |
|---|---|---|
| `kvm_plan` | dry-run 预览计划，从磁盘重读配置 | 无 |
| `kvm_start` | 按配置构建计划并启动三进程 | 起进程 |
| `kvm_stop` | 反序停止所有进程 | 停进程 |
| `kvm_state` | 查询状态 + 崩溃检测 | 只读 + try_wait |

`config_save` 同步刷新内存快照（G2 补充），保证下一次 `kvm_plan` 立即看到新配置。

## 7. 验证结果

- launcher 测试：**49 条全过**（lib 3 + config 8 + config_io 6 + crypto 6 + orchestrator 15 + supervisor 11 + config_effective 3）。
- 构建：`cargo build -p kvm-launcher` 成功，exe 13.1MB。
- 启动冒烟：6 秒无崩溃，无残留进程（timeout 124 正常终止）。
- 现场配置生效：`cargo run --example g3_config_effective` 通过，peer 地址进入 deskflow `client` 参数；
  2026-12-08 起控制端 RustDesk 不再自动 `--connect`，只开 GUI 待命由用户输地址（现场已还原）。

## 8. 已知限制 / 后续

- ~~**热键未接 deskflow settings**~~：**G7 已实现、2026-12-08 修正**。`deskflow_config.rs` 写两份配置（`longrel.conf` 作 `--settings` 入口、`server.conf` 为 `section: options` 热键文本），被控端 server 加 `--settings`；真机启动不 FATAL 已验证，D9 hook 实际触发待按键验证，见 `docs/G7-SELF-UPDATE-IMPLEMENTATION.md` §5。
- **UDP 端口 21116 未放行**：RustDesk 打洞/发现仍用 21116，本版只处理直连 21118（路径 A 默认直连）。
- **防火墙未自动执行**：见 §5，待 G4/G6 提权路径。
- ~~**座位表尚未喂给 bridge**~~：**G7 已修**（2026-12-06）。bridge 支持 `--seats <json>` 恢复座位表，注入后 `switch_to` 只允许已绑定座位；launcher 启动前原子写 `seats.json`。
- ~~**崩溃自动重启未挂定时器**~~：**G6 已修**（2 秒后台 tick + 指数退避 + 次数上限）。
