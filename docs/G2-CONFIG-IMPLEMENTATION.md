# G2 配置持久化实现说明（2026-12-06）

> 状态：G2 已完成。本文记录接线设计、关键决策与踩坑，供 G3（进程编排）/G9（配置字段结构化）消费。

## 1. 产物清单

| 文件 | 职责 |
|---|---|
| `launcher/src-tauri/src/config.rs` | 配置结构 `AppConfig`、JSON 读写、座位表转换、密码加解密集成 |
| `launcher/src-tauri/src/crypto.rs` | DPAPI 加解密 + base64；非 Windows 可测试降级 |
| `launcher/src-tauri/src/main.rs` | 5 个 Tauri 命令：`app_meta` / `config_load` / `config_save` / `config_set_password` / `config_get_password` |
| `launcher/src-tauri/tests/config.rs` | 配置结构与座位表快照测试（8 条） |
| `launcher/src-tauri/tests/config_io.rs` | 磁盘读写、原子写、损坏恢复、密码加密落盘测试（6 条） |
| `launcher/src-tauri/tests/crypto.rs` | DPAPI 往返、密文无明文、base64 测试（6 条） |
| `ui-product/index.html` | 产品前端最小设置面板（角色/开关/密码），接配置命令 |

## 2. 配置字段与 UI localStorage 对齐

`%APPDATA%\Longrel\config.json` 字段一一对应 UI 的 `longrel.*` key：

| config.json 字段 | UI localStorage key | 默认值 |
|---|---|---|
| `role` | `longrel.role` | `controller` |
| `autostart` | `longrel.autostart` | `true` |
| `start_minimized` | `longrel.startMinimized` | `true` |
| `no_unmount_confirm` | `longrel.appmap.noUnmountConfirm` | `true` |
| `hotkeys` | `longrel.hotkeys` | switch + seat_0/1/2 |
| `seats` | （无，座位表为后端新增，D13） | `[]` |
| `passwordEncrypted` | （无，密码仅后端加密存储） | `null` |
| `components` | （无，G8 版本清单预留） | `{}` |
| `schema_version` | （无，迁移用） | `1` |

所有字段用 `#[serde(default)]`，旧配置缺字段自动补默认值——满足需求文档「升级不得覆盖用户已填字段」。

## 3. 座位表接线（D13 → G2）

- `SeatTable::export()` → `Vec<SeatSnapshot>`（跳过本机 seat 0 与空位）
- `SeatSnapshot` → `SeatEntry`（配置字段：`seat`/`device_id`/`name`/`connected`）
- `seats_from_config()` → `SeatTable::restore()`（忽略非法 seat 与重复 seat）
- **关键语义**：掉线座位**保留不复用**。若新设备抢占掉线座位，原设备重连会丢编号，违反 R-MULTI-2。
- `seat_limit` 从配置读取，G2 默认 3（本机 + 2 被控），后续扩 9 台只改配置值。

## 4. 密码加密（DPAPI）

- Windows：`CryptProtectData` / `CryptUnprotectData`，`CRYPTPROTECT_UI_FORBIDDEN` 标志，`LocalFree` 释放输出 blob；密文 base64 后存 `passwordEncrypted`。
- 密文只能被**同一 Windows 用户**解密，满足「密码不以明文出现在文件中」验收。
- 非 Windows：可逆转字节 + 固定前缀（仅测试/CI 用，产品只跑 Windows）。

### 踩坑记录（重要）

手写 FFI 第一版把 `CryptProtectData` 声明成 **6 个参数**，实际 Windows API 是 **7 个**（漏了第 6 个 `ppromptstruct`），导致参数错位：先报 `ERROR_INVALID_PARAMETER (87)`，改 NULL description 后变成 `STATUS_ACCESS_VIOLATION`。

**教训**：Windows Crypto API 的 FFI 不要手写。改用 `windows-sys` crate（已在依赖树，`Win32_Security_Cryptography` feature），其声明经过验证。另注意 `LocalFree` 参数是 `*mut c_void`，`CRYPT_INTEGER_BLOB.pbData` 是 `*mut u8`，需显式转换。

## 5. 工具链分段（必须遵守）

workspace 根默认工具链是 **1.84.0**（RustDesk 基线），Tauri 依赖链（crypto-common 0.2.2 等）需要 **edition2024 / ≥1.92**。因此：

- **自研 crate**（mapping/handoff/bridge）：从仓库根跑，`cargo test -p kvm-mapping -p kvm-handoff -p kvm-bridge`（1.84）
- **launcher**：从 `launcher/src-tauri/` 跑（局部 `rust-toolchain.toml` 指定 stable 1.100.1），`cargo test -p kvm-launcher && cargo build -p kvm-launcher`
- **禁止**从仓库根跑 `cargo test --workspace`——会用 1.84 解析 launcher 依赖并失败
- CI 已按此分段（`.github/workflows/ci.yml` 用 `working-directory: launcher/src-tauri`）

## 6. 验证结果

- 自研 crate：47 测试全过（bridge 6 + mapping 16 + handoff 5+10+12）
- launcher：23 测试全过（lib 3 + config 8 + config_io 6 + crypto 6）
- 编译：`cargo build -p kvm-launcher` 成功，exe 12.9MB
- 启动冒烟：持续运行 6 秒无崩溃（timeout 124 正常终止）
- 密码落盘验证：磁盘 config.json 不含明文密码，重新加载后能解密回原值

## 7. 已知限制 / 后续

- **G3 未接**：进程编排尚未消费配置（角色、座位表、热键）；`config_save` 目前只写文件，不触发进程重启或热键重绑。
- **DPAPI 与用户绑定**：换 Windows 用户后旧配置密码无法解密，`get_password` 会返回 Err（G3 需提示用户重设密码）。
- **原子写边界**：`rename` 在同盘符是原子的；若 APPDATA 跨盘（罕见），需改用 copy+rename。
- **G9**：配置字段已预留 `components` 与 `schema_version`，G9 结构化时直接填充，无需改结构。
