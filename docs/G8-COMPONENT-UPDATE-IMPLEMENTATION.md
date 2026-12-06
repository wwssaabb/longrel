# G8 多组件协同更新实现记录

日期：2026-12-06（2026-12-07 补组件资产 HTTP 下载）。范围：版本清单、升级/回滚计划、
RustDesk 锁定与 C15 门、配置备份迁移回滚、二进制哈希校验与原子替换、官方版冲突检测、
GPL 合规自检、Tauri 命令与前端界面、发布资产下载。依赖 G7（启动器自更新）与 G3（进程编排）。

## 1. 纯逻辑层 `launcher/src-tauri/src/component_updater.rs`

不依赖 Tauri，便于单测。职责边界：只产出「要做什么」的数据与文件级原子操作，
进程停/启由命令层调用 supervisor 完成。

### 1.1 版本清单（`ComponentManifest`）

`component-manifest.json`（`config_dir()` 下，随更新发布、可被覆盖）：

```json
{
  "schema_version": 1,
  "release": "0.2.0",
  "components": {
    "rustdesk": { "version": "1.5.3", "auto_update": false, "source": {...} },
    "deskflow": { "version": "1.27.0-g8", "asset": "deskflow-core.exe",
                  "sha256": "<64 hex>", "source": {..., "patch": "..."} },
    "bridge":   { "version": "0.2.0", "asset": "kvm-bridge.exe" }
  },
  "notices": ["README.md", "CHECKLIST.md", ...]
}
```

模板见 `installer/component-manifest.example.json`；占位符 `PLACEHOLDER_*` 不会被放行
（`missing_source_info` / `check_file_hash` 都拒绝）。

### 1.2 升级/回滚计划

- `build_update_plan(current, desired, c15_verified)` → `UpdatePlan{actions, skipped, warnings, blockers, ready}`。
  - 版本相同跳过；目标更旧则记 `skipped`（拒绝降级，回滚走显式流程）。
  - `ready=false`（有 blocker）时命令层拒绝执行任何替换。
- `build_rollback_plan`：允许降级，回到备份清单里的已验证版本。
- 进程安全：`shutdown_order()` = `rustdesk → deskflow → bridge`（G3 启动序的反序），
  `restart_order()` = `bridge → deskflow → rustdesk`（G3 正序）。

### 1.3 RustDesk 锁定与 C15 门

- 锁定常量 `RUSTDESK_LOCKED_VERSION = "1.5.3"`。清单里 RustDesk 版本 ≠ 锁定值即 blocker，
  提示先在目标版本重跑 C15 直连验证再改锁定常量。
- 默认 `auto_update=false`：即使版本不同也只记 `skipped`，绝不静默跟随官方升级。
- 确需升级：清单置 `auto_update=true` **且**调用方传 `c15_verified=true`，才进 actions。
- 冲突检测 `detect_unmanaged_rustdesk`：候选位置有 `rustdesk.exe` 且不在受管目录集合内
  （MSI 静默安装位置由 G9 解析后传入），提示存在官方版，命令层拒绝覆盖。

### 1.4 配置迁移与回滚

- `backup_config`：升级前把 `config.json` 原样备份到 `%APPDATA%\Longrel\backups\config.<release>.<secs>.json.bak`；
  版本号做字符净化防目录穿越。`list_backups` 按修改时间倒序。
- `migrate_config`：用户字段（role/peer_address/seat_limit/hotkeys/autostart/
  start_minimized/no_unmount_confirm/seats/password）**一律保留当前值**；
  只有 `components` 与 `schema_version` 来自新版本。密码 blob 原样保留，不解密不重写。
- `restore_config`：从备份原子写回，失败不留临时文件。

### 1.5 二进制校验与替换

- `sha256_file` / `check_file_hash`：小写十六进制，大小写不敏感；占位符哈希直接拒绝。
- `replace_binary`：源资产先校验哈希 → 复制临时文件 → 旧文件改名 `.old` 保留 →
  原子 rename 新文件；任一步失败自动还原，不留半截状态。
- `restore_binary`：从 `.old` 还原，供回滚使用。
- 启动器自身（`launcher`）在计划里会出现，但命令层跳过——它归 G7 plugin-updater，
  运行中 exe 不能热替换。

## 2. Tauri 命令（`main.rs`）

| 命令 | 作用 |
|---|---|
| `kvm_component_plan(c15_verified)` | 只读预览：清单/当前版本/计划/冲突/GPL 自检 |
| `kvm_component_apply(c15_verified)` | 校验 → 停进程 → 备份配置 → 校验哈希并替换 → 迁移配置 → 按 G3 重启；失败回滚 |
| `kvm_component_rollback` | 从最近备份还原配置 + 各组件 `.old`，按 G3 重启 |
| `kvm_gpl_check` | GPL 声明文件与源码信息自检，返回问题数组 |

关键实现细节：

- `Runtime` 新增 `updating` 标志。更新期间 watchdog 线程跳过 tick，
  避免把刚停掉的进程又拉起来（这是 G6 自动重启与 G8 停进程之间的真实竞态）。
- 更新前 `supervisor.stop()` 反序停进程；替换成功后用迁移后的配置重建 `LaunchPlan`，
  `supervisor.start()` 正序重启，`watchdog.reset()` 清零计数。
- 失败路径：按已替换列表**反序**还原 `.old` → 还原配置 → 清 `updating` → 返回错误。
- GPL 合规是硬门：声明文件缺失或源码声明不合格，`apply` 直接拒绝，不分发更新。
- 路径辅助集中在 `lib.rs`：`component_manifest_path` / `component_staging_dir` /
  `config_backup_dir` / `notices_dir`；与测试共用，避免命令层硬编码路径。

## 3. GPL 合规（`installer/third-party-notices/`）

- 新增 `CHECKLIST.md`：随包文件、源码获取方式、分发渠道可见性、版本哈希、
  构建留痕、自检命令，六类逐项勾选；每次发版追加记录行，不覆盖历史。
- `README.md`：RustDesk tag `1.5.3` 与 Deskflow `1.27.0` 的精确 commit 列为**发版必填**，
  不再写「以官方为准」；明确 D9 patch 路径与影响文件。
- MSI 已通过 `generate_wxs.py` 把 `third-party-notices` 安装到 `[INSTALLFOLDER]licenses\`，
  运行时 `notices_dir()` 优先读该目录。
- **精确 commit 已核对填入**：RustDesk `95cca3f661f635b3cc85c04935fe8d96d8f432ef`
  （`git ls-remote --tags` 核对 tag 1.5.3）；Deskflow `554230c8fd885af8b54f1ba54bbce61f4be2f5c0`
  （`vendor/deskflow/COMMIT`，GitHub API 核对为 v1.27.0 tag `90376dfa…` 之后的真实 master commit，
  如实标注「基于 v1.27.0 之后的 commit」而非冒充 tag 本身）。

## 3.5 发布流程脚本（`installer/publish_release.py`）

把 G7 签名、G8 清单生成与 GitHub Releases 上传串成一条可重复执行的流程：

- `build_manifest(version)`：读 `component-manifest.example.json` → 用实际产物算
  `deskflow-core.exe` / `kvm-bridge.exe` 的 SHA-256 填入 → 设置 release/launcher/bridge/handoff 版本。
- `check_manifest`：任何 `PLACEHOLDER`/`FILL_ACTUAL`/`TBD`、空 version/commit/repo/patch 即 fail-closed。
- `--manifest-only`：只生成并校验，不收集上传资产。
- 默认 dry-run：打印资产清单但不联网、不上传。
- `--upload`：从 `GITHUB_TOKEN` / `GH_TOKEN` 读 token（不入库）；前置校验远端 tag 存在，
  否则提示先 `git tag && git push`；复用已有 release，同名 asset 先删再传（幂等）。
- 私钥不入库：脚本不读签名私钥；`latest.json` / `.sig` 由 G7 的 `sign_update.rs`
  在本地用环境变量密码生成后再交给脚本上传。

验证：`--manifest-only` 与完整 dry-run 均通过；生成清单零占位符；
篡改模板的 commit/version 为占位符会被 `check_manifest` 拒绝。**未执行真实上传**（无 token）。

## 4. 前端（`ui-product/index.html`）

软件更新区下新增「组件版本与协同更新」：刷新清单 / 检查组件更新 / 下载组件资产 /
协同更新 / 回滚配置 / 合规自检六个按钮，外加「已重跑 C15 直连验证」勾选框（对应 `c15_verified` 参数）。
协同更新与回滚均有二次确认；失败提示明确「已回滚」。

### 清单自动拉取（2026-12-07 补）

原来 `component-manifest.json` 需人工放到 `%APPDATA%\Longrel\`。现在改为自动获取：

- **启动自动拉取**：`main.rs` 的 `.setup()` 里用 `tauri::async_runtime::spawn` 后台拉一次
  `https://github.com/wwssaabb/longrel/releases/latest/download/component-manifest.json`，
  成功原子写本地清单，失败只写日志（Warn）不阻塞启动。
- **手动刷新**：前端「刷新清单」按钮调用 `kvm_component_fetch_manifest(force=true)`，
  允许同版本强制覆盖；网络抖动重试 4 次（0/2/5/10s），与组件下载/发布脚本一致。
- **纯逻辑 `manifest_fetch.rs`**（不依赖 Tauri）：`validate_manifest_bytes` 做解析 + 结构 +
  GPL 占位符 fail-closed；`should_replace` 防降级（线上版本低于本地时拒绝，force 也不绕过）；
  `save_manifest_atomic` 用临时文件 + 回读校验 + rename 原子落盘。13 项单测覆盖。
- 拉取到的清单仍受 `kvm_component_plan` 的合规自检约束（GPL 声明/源码信息不全则拒绝更新）。

## 5. 验证

- launcher **140 项测试全过**（G7 的 105 + G8 的 14 + 组件下载 8 + 清单自动拉取 13）：
  - 计划：版本升级/跳过/拒绝降级、RustDesk 锁定与 C15 门、Deskflow 缺哈希 blocker；
  - 文件：哈希篡改拒绝、原子替换保留 `.old`、失败还原；
  - 配置：备份/回滚保留 IP 与热键、`migrate_config` 保留全部用户字段；
  - 冲突：官方版识别、大小写路径归一化；
  - 合规：缺文件/缺源码声明/占位符 commit 与 sha256 均被拒绝；
  - 下载：下载计划跳过已缓存、资产名防路径穿越、哈希不符拒绝落盘、原子写入。
- 自研 crate（handoff/bridge/mapping）全过。
- `cargo check --lib` 与 `cargo check --bins` 均通过。
- 构建目录隔离到 `target/g8-test`、`target/g8-full` 并对 launcher 禁用增量编译，
  规避此前并行构建 `tauri-codegen-assets` / incremental 目录拒绝访问的问题。
- **v0.1.1 发布资产匿名可访问性实测（2026-12-07，仓库转公开后）**：
  仓库页、release 页、6 个资产直链全部 HTTP 200；匿名下载 `deskflow-core.exe`
  （5,588,992 B，sha256 `a202b3dcb820f6e4…`）与 `kvm-bridge.exe`
  （596,480 B，sha256 `0717ec19cbb24bba…`）均与 `component-manifest.json` 记录的哈希逐字节一致。
  G8 下载命令的 URL 推导与哈希校验前提成立。

## 6. 已知边界（如实标注）

- **未做真机协同更新**：没有把新资产上传到 staging 目录、也没有真实 MSI 升级包，
  `kvm_component_apply` 的端到端（停→替换→重启→回滚）只在单测层验证文件操作，
  进程编排部分靠 `cargo check` 与既有 G3/G6 测试覆盖，需真机执行确认。
- **v0.1.1 已实际发布（2026-12-07）**：`installer/publish_release.py --upload` 在有 token 环境跑通，
  release `v0.1.1` 含 6 个资产（manifest、MSI、sig、latest.json、deskflow-core.exe、kvm-bridge.exe）。
  仓库已转公开，匿名可访问（见 §5）。客户端已实现启动后台自动拉取 + 手动刷新清单（见 §4），
  拉取后点「下载组件资产」把组件拉到 `updates\`。**仍未做真机验证**：Tauri 命令的
  端到端调用（自动拉取 → 下载 → 协同更新）尚未在真机跑过。
- **精确 commit 已填入**：RustDesk `95cca3f…`（tag 1.5.3）、Deskflow `554230c8…`
  （v1.27.0 之后的真实 master commit），README / manifest 模板 / CHECKLIST 均已填实。
- **组件资产下载已实现（2026-12-07 补）**：`component_download.rs` 纯逻辑负责下载计划、
  文件名校验（拒绝路径穿越）、字节哈希与原子落盘；`kvm_component_download` Tauri 命令用
  reqwest 0.12（native-tls / Windows Schannel，与 tauri 自带的 0.13 共存）从
  `https://github.com/wwssaabb/longrel/releases/download/v<release>/` 拉取 `<asset>`，
  SHA-256 校验通过才落 `%APPDATA%\Longrel\updates\`，哈希不符/HTTP 非 2xx/网络失败一律 fail-closed。
  前端「下载组件资产」按钮触发，下载后再点「协同更新」。线上资产的匿名下载与哈希校验已实测通过（§5）；
  **Tauri 命令在真机上的端到端调用仍待验证**。
- **启动器自身更新仍归 G7**：G8 不会热替换正在运行的 `kvm-launcher.exe`。
- G4 的 MSI 管理员安装、G7 的真机更新安装仍未执行，保持原状。
