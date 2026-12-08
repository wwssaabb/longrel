# G7 自更新 + 热键/座位表联调实现记录

日期：2026-12-06。范围：启动器自更新（Ed25519 验签 + 密钥离线生成）、
把 `longrel.hotkeys` 写进 deskflow-core 可读取的 INI、把座位表喂给 bridge。
另外修掉了 G3/G4/G6/G9 文档里登记的两项遗留待办。

## 1. 自更新（launcher/src-tauri/src/updater.rs）

- 依赖 `tauri-plugin-updater` 2.14（2.12 语义版本），`minisign` 0.10。
- `tauri.conf.json` 的 `plugins.updater`：
  - endpoint：`https://github.com/wwssaabb/longrel/releases/latest/download/latest.json`；
  - `pubkey` 是实际 minisign base64 公钥字符串（不是文件路径）；
  - `dialog: true`，Windows `installMode: passive`（带进度、能提权，不用 quiet）；
  - 未启用任何 `dangerous_*` 开关，HTTPS 强制。
- 新增两个 Tauri 命令：
  - `kvm_update_check`：构建 updater → `check()`，返回版本/当前版本/说明/target，不下载；
  - `kvm_update_install`：检查 → `download()` → **独立 `verify_signature` 二次验签** → `install()`；
    公钥先经 `validate_pubkey` 校验（拒绝空串/占位符）。任一验签失败即拒绝安装（fail-closed）。
- `updater.rs` 纯函数：`parse_manifest` / `select_asset` / `compare_versions` /
  `is_newer`（不允许降级）/ `validate_pubkey` / `verify_signature`。
- 产品前端加「检查更新 / 安装更新」区，安装前有确认对话框。

### 密钥管理（强制项，已落地）

- `examples/generate_signing_key.rs`：生成**加密**私钥，输出目录必须在仓库之外，
  密码只从 `LONGREL_SIGNING_PASSWORD` 读取（至少 16 字符，不进命令行历史）。
- 本次生成的是**开发用密钥**：
  - 私钥：`C:\Users\long\.longrel-signing\longrel.key`（仓库外，已加密）；
  - 密码：`C:\Users\long\.longrel-signing\password.txt`（**应与私钥分开离线备份**，不要同上云盘）；
  - 公钥已写进 `tauri.conf.json`。
- `examples/sign_update.rs`：读私钥 + 环境变量密码 → 签 `.zip` 得 `.sig` → 生成
  Tauri 格式 `latest.json` → 用运行时同一个 `verify_signature` 自检。已用现有 46MB MSI
  端到端跑通（生成 `installer/out/Longrel.sig` 与 `latest.json`，自检通过）。
- **生产发布前必须重新生成密钥对并替换公钥**，把私钥与密码分别离线备份（含接替人）。
  私钥丢失 = 现有用户再也收不到更新，这是不可恢复故障。

## 2. 热键写进 deskflow INI（launcher/src-tauri/src/deskflow_config.rs）

查证依据（不是猜测，均来自 vendor/deskflow 1.27.0 源码）：
- `apps/deskflow-core/CoreArgs.h`：`--settings <file>`（或 `-s`）是唯一合法配置参数；
  `--config` 会报 Unknown option 并回退到 ProgramData 默认配置，随后 FATAL。
- `lib/common/Settings.cpp::serverConfigFile()`：server 读的是 `server/externalConfigFile`
  指向的文件，默认 `C:/ProgramData/Deskflow/deskflow-server.conf`。
- `lib/server/Config.cpp::readSectionOptions()`：热键行格式是
  `keystroke(Control+Alt+ScrollLock) = switchToNextScreen`。
- `lib/server/InputFilter.cpp`：`SwitchToNextComputerAction::perform` 调用 D9 hook
  `kvmNotifySwitch()` —— 所以必须选 `switchToNextScreen`。

实现（2026-12-08 修正，此前 QSettings INI + `--config` 的写法是错的）：
- `parse_hotkey` 把 `Ctrl+Alt+Scroll` 之类映射成 Qt 键码做校验；未知键报 Err。
- `render_hotkey_config` 生成 deskflow 原生 `section: options` 文本，`switch` 必需；
  其它键解析失败则跳过并给 warning，不让一个坏键废掉全部热键。
- `write_config` 原子写**两份**文件：`longrel.conf`（`--settings` 入口，含 `[server]`
  段指向 server.conf）与 `server.conf`（真正的 `section: options` 热键配置）。
- `build_launch_plan_with_runtime_paths` 只在**被控端 server 模式**给 deskflow 加
  `--settings <longrel.conf>`；控制端 client 模式不加。
- `kvm_start` 启动前写文件；渲染失败则拒绝启动。

## 3. 座位表喂给 bridge（bridge/src/seats.rs + bridge/src/lib.rs）

- `kvm-bridge --seats <path> [--seat-limit N]`：从 `%APPDATA%\Longrel\seats.json`
  恢复 `SeatTable`（`with_limit` + `restore`），并使 `Handoff::with_seat_limit` 同步上限。
- 注入座位表后 `switch_to` 只能切到**已绑定设备**的座位（seat 0 本机除外）；
  未绑定座位只回 ack、不切状态。文件损坏/缺失时 bridge **拒绝启动**（不静默降级成"谁都能切"）。
- `state` 响应新增 `seat_limit` 与 `seats` 数组，便于 UI/远端核对绑定。
- 未传 `--seats` 时保持 D11–D13 旧行为，老客户端与旧测试不受影响。
- launcher 侧 `config::write_seats_file` 原子写 `seats.json`（seat_limit + seats），
  `kvm_plan` 展示路径，`kvm_start` 启动前落盘。

## 4. 验证

- launcher **105 条测试全过**（新增 deskflow_config 7 + runtime_paths 4 + updater 6）；
  自研 crate（handoff/bridge/mapping）全部通过，其中 bridge 新增座位表 5 条。
  - 真签名验证通过；篡改 payload、错误公钥均被拒绝；
  - `unbound_seat_is_rejected` / `bound_seat_switches_and_state_exposes_seat_table`
    证明座位约束与 state 回显真实生效。
- `cargo build -p kvm-launcher` 成功；5 秒启动冒烟正常终止、无残留进程，
  后台日志实际落盘。
- 签名工具链端到端跑通：`sign_update` 生成签名与 manifest 并用运行时函数自检通过。

## 5. 已知边界（如实标注）

- **热键 D9 hook 未做真人按键验证**：2026-12-08 已实测 `deskflow-core server --settings ...`
  持续运行不 FATAL、`0.0.0.0:21118` 正常监听；但热键真正触发 `kvmNotifySwitch()` 仍需
  真机按下 Ctrl+Alt+Scroll 验证。
- **更新安装未真机执行**：v0.1.1 已实际上传（release + 6 资产，2026-12-07），
  仓库转公开后 `latest.json`、签名与 MSI 直链匿名可访问（HTTP 200）。
  但"旧版检出新版 → 下载 → 验签 → 安装"的端到端流程仍未在真机跑过，需实机验证。
- G4 的 MSI 管理员安装验证仍未执行（agent 非管理员，Error 1925），保持原状。
- Windows 安装后 `installMode: passive` 会触发 UAC；无人值守场景需改用 `quiet`（本版不用）。
- 首次全量测试遇到一次 `tauri-codegen-assets` 拒绝访问（并行构建目录竞争），串行重试即通过，
  非代码问题。
