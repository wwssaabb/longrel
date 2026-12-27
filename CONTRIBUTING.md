# 贡献指南

## 动手前先读

| 文档 | 为什么读 |
|---|---|
| `docs/TEST-BASELINE-2026-12-08.md` | 本机环境、标准测试命令、回归判定——改代码前必读 |
| `docs/BUILD-ENVIRONMENT.md` | GNU 工具链、镜像与踩过的坑 |
| `docs/PROJECT-AUDIT-2026-12-09-RETEST.md` | 当前未修项（§4.2）与新发现，别把已知问题当新 bug 修 |
| `docs/STRATEGIC-DECISIONS-2026-12-08.md` | 半成品能力（如 mapping）的去留决策 |
| `docs/ARCHITECTURE.md`、`PLAN.md` | 架构与进度；ARCHITECTURE 前半是目标架构，实现状态以 PLAN.md 实现进度与 `docs/F-*-IMPLEMENTATION.md` 为准 |
| `docs/PRODUCT-DELIVERY.md` | 产品形态与目标用户（普通用户，不感知底层组件） |

## 测试必须全绿

```bash
export PATH="/c/msys64/mingw64/bin:$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="C:/msys64/mingw64/bin/gcc.exe"
cargo test --workspace --no-fail-fast
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

- 失败数必须为 0；通过数不得低于上次实测（新增测试只会让它增加）。
- 出现新 warning 或测试数减少，先查明原因再提交。
- 测试总数以实跑输出为准，**禁止在 commit message、文档或 PR 里手写估计值**。
- CI（`.github/workflows/ci.yml`）还会跑：`cargo test -p kvm-launcher`、`cargo build -p kvm-launcher`（在 `launcher/src-tauri` 下）、`cargo build -p kvm-bridge --features app-windows`。本机 GNU 下 launcher 构建因缺 `link.exe` 失败属已知限制，不要为绕过它去改构建配置。
- 非 Rust 脚本：`node tests/display-topology-chain.cjs`（22 PASS / 0 FAIL）、`node tests/ui-hotkey-navguard.cjs`。

## vendor/ 只读

- `vendor/rustdesk/`、`vendor/deskflow/` 只入库 `patches/*.patch` 与 `COMMIT`（其余被 `.gitignore` 排除）。**不要**直接改 vendor 源码再提交——改动写成 patch 放进对应 `patches/`，并同步 `COMMIT` 与说明文档。
- `vendor/rustdesk-old/` 旧克隆已于 P2-28 清理（1006 个跟踪文件移除）；`tests/display-topology-chain.cjs` 所需 5 个上游源文件已解耦为 `tests/fixtures/rustdesk-src/` 测试夹具，只读不改。
- `vendor/rustdesk/patches/dpi_jump_fix_experimental_failed.patch` 已删除（原失败实验记录见 `docs/baseline.md`），不要在新改动里重放或引用。

## 安全红线

- **不硬编码密钥**：密码、token、私钥、签名密钥一律不入源码、测试、文档或提交；发布签名走环境变量（`publish_release.py` 读 `MINISIGN_SECRET_KEY`，缺失直接拒绝）。
- 访问密码运行时由用户输入，经 DPAPI 落盘（`launcher/src-tauri/src/crypto.rs`），不得改成自研加密或明文存储。
- 日志与诊断必须脱敏：走 `redact_config` / `sanitize_log_line` 同一套过滤，不要新增绕过它们的输出口（审计 P2-33 尚未收口）。
- **不要静默失败**：禁止 `unwrap_or_default()` 吞掉损坏输入、只 `eprintln!` 后继续 这类 fail-open 写法；失败要回传给调用方与界面。
- 前端渲染对端/用户来源的文本用 `textContent`，不要用 `innerHTML` 拼接。

## UI 改动准入

- 产品前端只改 `ui-product/`；`ui/` 是评审原型（"评审面板"不随产品发布）。托盘菜单 `tray-menu.html` 目前只在 `ui/` 原型里，原生托盘由启动器实现。
- 先改 `tokens.css` 变量；页面与组件只引用变量，不写死颜色、字号、间距、圆角（仅评审画布底色可例外，须注释"不随产品发布"）。
- 不引入 npm / 构建步骤：页面保持单文件 + 相对路径，可双击打开。
- 每页在 480 / 900 / 1280 三档宽度下不得横向溢出（`scrollWidth == clientWidth`），浅色与深色（`?theme=dark`）都要过；改动后在 PR 里写明检查结果。
- 改 UI 后跑 `node tests/ui-hotkey-navguard.cjs`。
