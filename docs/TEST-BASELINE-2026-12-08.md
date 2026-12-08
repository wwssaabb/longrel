# 测试基线（2026-12-08 22:45 实测）

> 这是闸门 0 的交付物：所有后续 Rust 改动必须在此基础上验证，不得引入回归。

## 环境

- Rust：`stable-x86_64-pc-windows-gnu` 1.100.1（GNU host，非 MSVC）
- 链接器：MSYS2 mingw-w64 gcc 16.2.0（`/c/msys64/mingw64/bin/gcc.exe`）
- Cargo 镜像：USTC sparse index

## 命令

```bash
export PATH="/c/msys64/mingw64/bin:$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="/c/msys64/mingw64/bin/gcc.exe"
cargo test --workspace
```

## 结果

- **36 个测试套件，525 个测试全部通过，0 失败，2 ignored**
- `TEST_EXIT=0`
- 主要 crate：`kvm-appstream` 201、`kvm-bridge` 44、`kvm-launcher` 66 等

## 已知警告（非阻塞，本次不修）

- `kvm-bridge` lib 有 1 个 `dead_code` warning
- `cargo fmt --check` 有既存格式差异（examples 目录下的长行），本次不触碰

## 回归判定

任何后续改动后重跑上述命令：
- 通过数应 ≥ 525（新增测试会增加）
- 失败数必须为 0
- 若出现新 warning 或测试减少，需查明原因
