# 测试基线（2026-12-08 22:45 实测，2026-12-10 修正）

> 这是闸门 0 的交付物：所有后续 Rust 改动必须在此基础上验证，不得引入回归。

## 环境

- Rust：`stable-x86_64-pc-windows-gnu` 1.100.1（GNU host，非 MSVC）
- 链接器：MSYS2 mingw-w64 gcc 16.2.0（`C:/msys64/mingw64/bin/gcc.exe`）
  - 注意：文档曾写 `/c/msys64/...`（MSYS 路径），cargo 需要 `C:/msys64/...`（Windows 路径），照 MSYS 路径会报 linker not found
- Cargo 镜像：USTC sparse index

## 命令

```bash
cd <repo root>
export PATH="/c/msys64/mingw64/bin:$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="C:/msys64/mingw64/bin/gcc.exe"
cargo test --workspace --no-fail-fast
```

## 结果

- **2026-12-09 复测实测**：523 passed / 4 failed（4 个失败为"需求已改、测试没跟"的回归，已于 2026-12-10 修复，见 `PROJECT-AUDIT-2026-12-09-RETEST.md` §1）
- **2026-12-20 审查修复后实跑**：`cargo test --workspace --no-fail-fast` → **491 passed / 50 failed / 3 ignored**（`kvm-appstream` 194/15、`kvm-bridge` lib 45、`kvm-launcher` lib 62/5、其余集成套件 0 failed）。50 个失败全部依赖 `127.0.0.1` 回环连接，在本机执行环境被系统拒绝（原生进程 loopback 超时 WSA 10060），与修复前失败集合完全一致，非代码回归；需在 CI/正常机器复跑确认 0 failed。详见 `docs/REVIEW-FIXES-2026-12-20.md` §3
- **2026-12-20 优化批次后实跑**：`cargo test --workspace --no-fail-fast` → **500 passed / 49 failed / 3 ignored**（`kvm-appstream` 197/15、`kvm-bridge` lib 47、`kvm-launcher` lib 65/4、launcher bin 1/0、其余集成套件 0 failed）。新增 9 条单测通过；`runtime_health::tcp_probe_detects_real_listener_and_closed_port` 因健康检查改为查 TCP 监听表、不再依赖本机被拒的回环连接而转通过（50→49）；其余 49 个失败与上一轮失败集合一致，全部依赖 `127.0.0.1` 回环（WSA 10060），非回归。详见 `docs/REVIEW-FIXES-2026-12-20.md` §4.3
- **2026-12-10 修正后**：以最近一次实跑输出为准，通过数 ≥ 实测基线、失败数必须为 0
- 历史数字（525 / 537）均为不同时刻的手写记录，从未在最终代码状态上复核，**不再作为基线引用**
- 主要 crate：`kvm-appstream` 197、`kvm-bridge` 47（lib）、`kvm-launcher` 65（lib）+ 1（bin）等（以 2026-12-20 优化批次实跑为准）

## 已知限制（本机验证环境不完整）

- `cargo build -p kvm-launcher` **在本机失败**：GNU target 下 build script 走 MSVC host，缺 `link.exe`（无 VCTools）。installer 端到端（`installer/build.sh`）从未真正跑通，相关修复仅代码级验证
- `kvm-appstream` 的 `wgc-real` feature 测试、真机多屏/混合 DPI/UAC/安全桌面、延迟测量：均无对应环境，未运行

## 已知警告（2026-12-20 已清零）

- 2026-12-20：`cargo fmt --all -- --check` 通过；`cargo clippy --workspace --all-targets -- -D warnings` 通过（0 警告）；`cargo build -p kvm-bridge --features app-windows` 通过。
- 历史上 `kvm-bridge` 的 `dead_code` warning 与 `cargo fmt --check` 的既存格式差异已随本轮修复清零（补齐 `Default` 实现、去掉未使用导入/可变绑定、统一格式等）。

## 回归判定

任何后续改动后重跑上述命令：
- 通过数应 ≥ 上次实测通过数（新增测试会增加）
- 失败数必须为 0
- 若出现新 warning 或测试减少，需查明原因
- 测试总数以实跑输出为准，**禁止在 commit message 或文档中手写估计值**
