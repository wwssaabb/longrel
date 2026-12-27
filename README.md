# Longrel（remote-desktop-kvm）

面向普通用户的 Windows 双机 KVM 工具：一套键鼠在控制端与被控端之间切换，并可把被控端的单个应用窗口映射到控制端直接操作。目标用户不懂技术——装上、点一下就能用，全程不应感知 RustDesk / Deskflow / bridge 的存在（产品设计见 `docs/PRODUCT-DELIVERY.md`，产品名 **Longrel**）。

> 当前状态：开发中（workspace 版本 0.1.4），未发布安装包。已知问题与未收口项以 `docs/PROJECT-AUDIT-2026-12-09-RETEST.md` 为准。

## 架构一句话

上游复用 + 两点自研：RustDesk 提供画面与输入底座（`vendor/rustdesk/patches/` 打补丁），Deskflow 提供跨机键鼠切换（`vendor/deskflow/patches/`），自研 Rust 只做两者不管的部分——`bridge` + `handoff` 做控制权仲裁，`appstream` 做应用级窗口映射，`launcher`（Tauri 2.x）做配置、进程编排与界面。

三条核心链路：画面流（RustDesk 视频通道，被控端→控制端）、输入事件（控制端→被控端）、控制权切换（双向，bridge 本地 TCP JSON + handoff 状态机）。目标架构图见 `docs/ARCHITECTURE.md`；**实际实现状态**以 `PLAN.md` 第 948 行起的实现进度和 `docs/F-*-IMPLEMENTATION.md` 为准。

## 目录结构

| 路径 | 内容 |
|---|---|
| `mapping/` | `kvm-mapping`：把控制端视口像素坐标映射成被控端可用的归一化绝对坐标 |
| `handoff/` | `kvm-handoff`：控制权状态机 + seq 幂等 |
| `bridge/` | `kvm-bridge`：本地 TCP JSON 控制通道（127.0.0.1:38117）；`app-windows` feature 承载应用映射与输入注入 |
| `appstream/` | `kvm-appstream`：被控端窗口采集（WGC）与投递到控制端 |
| `launcher/src-tauri/` | `kvm-launcher`：Longrel 启动器（Tauri 2.x），配置、进程编排、自更新/组件更新、应用映射面板 |
| `ui/` | UI 评审原型（含"评审面板"，不随产品发布） |
| `ui-product/` | 产品前端页面（`index` / `app-panel` / `app-mapped`） |
| `installer/` | WiX 安装包脚本（`build.sh`、`generate_wxs.py`、`publish_release.py`） |
| `vendor/` | 上游：`rustdesk/`、`deskflow/` 只入库 patches + COMMIT；旧克隆 `rustdesk-old/` 已于 P2-28 清理，静态测试所需 5 个源文件抽为 `tests/fixtures/rustdesk-src/` |
| `tests/`、`tools/` | 静态链路验证脚本、真机冒烟 PowerShell 脚本；辅助工具 |
| `docs/` | 设计、实现与审计文档（入口见文末） |

## 构建

环境（2026-12-08 实测）：Rust `stable-x86_64-pc-windows-gnu`、MSYS2 mingw-w64 gcc、Cargo 走 USTC 镜像，详见 `docs/BUILD-ENVIRONMENT.md`。开发机没有 MSVC VCTools，**走 GNU 而非 MSVC**。

```bash
export PATH="/c/msys64/mingw64/bin:$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="C:/msys64/mingw64/bin/gcc.exe"
cargo build --workspace
```

注意：

- 链接器变量必须写 Windows 路径 `C:/msys64/...`；照 MSYS 的 `/c/msys64/...` 写会报 linker not found（`docs/TEST-BASELINE-2026-12-08.md`）。
- 本机 GNU 下 `cargo build -p kvm-launcher` 会失败：其 build script 走 MSVC host，缺 `link.exe`。启动器由 CI（`windows-latest` 默认工具链）构建，见 `.github/workflows/ci.yml`。
- 上游 RustDesk / Deskflow 源码不入库，需按 `vendor/*/COMMIT` 自行克隆并应用 `vendor/*/patches/*.patch`。

## 测试

```bash
cargo test --workspace --no-fail-fast
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
node tests/display-topology-chain.cjs   # 只读 tests/fixtures/rustdesk-src 源码，22 PASS / 0 FAIL
node tests/tokens-sync.cjs              # design/tokens.css 与两份 tokens.css 一致性
node tests/ui-hotkey-navguard.cjs       # 无头 Chrome/Edge + CDP：快捷键页未保存改动拦截
```

回归判定见 `docs/TEST-BASELINE-2026-12-08.md`：失败数必须为 0，通过数不得低于上次实测；测试数字以实跑输出为准，不要手写估计值。

## 已知限制

- **安装包未端到端跑通**：GNU 产物与 MSVC ABI 不同，`installer/` 需要 MSVC 版二进制；本机缺 WiX 与 Deskflow 构建产物，`installer/build.sh` 未完整运行过。
- **真机场景未验证**：多屏 + 混合 DPI 鼠标坐标、热键真机冒烟、拓扑插拔、两机跨机联调、延迟目标（≤30ms / ≤50ms）均无环境实测；清单见 `docs/USER-TODO-2026-12-09.md`、`docs/F-ACCEPTANCE-CHECKLIST.md`。
- **整屏坐标映射**：`mapping` crate 的生产调用仍为 0，整屏远程由 RustDesk 原生处理，只在 Dart 侧加了 `_kvmPointOnMonitor` 坐标空洞校验（`docs/C14-MAPPING-WIRING.md`）。
- **UI 有两套**：`ui/` 是评审原型（托盘菜单 `tray-menu.html`、主窗口等目前只在这里）；产品前端是 `ui-product/`。两套不自动同步。
- **审计未收口项**：`docs/PROJECT-AUDIT-2026-12-09-RETEST.md` §4.2 仍列 32 条（安全、健壮性、性能）；2026-12-28 已收口 P1-1（三端口配对码鉴权）、P1-2（attach 权限真枚举）与 P2-21/28/29/30/31，其余见该文档状态更新。
- **跨机配对码**：被控端开启「允许同一 Wi-Fi 的电脑连入」后，可在设置页填写配对码（勾选时自动生成 32 位十六进制），控制端填同一个值；非回环连接须通过握手，回环本机进程豁免。配对码留空时沿用私网准入、不鉴权。
- 本机 `kvm-appstream` 的 `wgc-real` feature 测试从未运行。

## 文档入口

- `docs/ARCHITECTURE.md` — 目标架构与模块职责
- `docs/BUILD-ENVIRONMENT.md` — 工具链与踩坑记录
- `docs/TEST-BASELINE-2026-12-08.md` — 测试基线与回归判定
- `docs/PROJECT-AUDIT-2026-12-09-RETEST.md` — 最近一次审计复测
- `docs/PRODUCT-DELIVERY.md` — 产品化交付设计
- `CONTRIBUTING.md` — 贡献流程与红线
