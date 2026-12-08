# 本机构建环境配置（2026-12-08 实测）

> 本机无 MSVC VCTools、无 gh CLI，官方源下载慢。本文记录已验证可用的工具链配置，
> 换机或重装时按此复现，不要再走 MSVC 路线。

## 工具链（已就绪）

| 组件 | 版本 | 安装方式 |
|---|---|---|
| Rust toolchain | `stable-x86_64-pc-windows-gnu` 1.100.1 | rustup + USTC 镜像 |
| MSYS2 / mingw-w64 gcc | gcc 16.2.0 | MSYS2 安装包 + USTC pacman 镜像 |
| cargo 镜像 | USTC sparse index | `~/.cargo/config.toml` |

### 为什么用 GNU 而非 MSVC

- 本机 VS 2022 Community 只装 IDE，无 VCTools workload
- VS bootstrapper 因 `aka.ms` 网络超时无法装 VCTools（退出码 144）
- rustc 自带 lld-link 但 MSVC target 仍缺 `kernel32.lib` 等 SDK 库
- GNU target 用 mingw-w64 的 `.a` 库，不需要 SDK，实测可用

## 每次跑测试的标准命令

```bash
cd remote-desktop-kvm
export PATH="/c/msys64/mingw64/bin:$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="/c/msys64/mingw64/bin/gcc.exe"
cargo test --workspace          # 全量基线
cargo clippy --workspace --all-targets -- -D warnings
```

## 镜像配置（关键）

- `~/.cargo/config.toml`：USTC sparse index（`sparse+https://mirrors.ustc.edu.cn/crates.io-index/`）
- `~/.rustup/settings.toml`：默认 toolchain `stable-x86_64-pc-windows-gnu`
- `C:\msys64\etc\pacman.d\mirrorlist.mingw`：`Server = https://mirrors.ustc.edu.cn/msys2/mingw/mingw64`
- `C:\msys64\etc\pacman.d\mirrorlist.msys`：`Server = https://mirrors.ustc.edu.cn/msys2/msys/$arch`
- `C:\msys64\etc\pacman.conf`：只启用 `[mingw64]` 和 `[msys]`，注释掉 mingw32/ucrt64/clang64/clangarm64（USTC 无这些仓库，404）

## 已踩坑（勿重蹈）

1. rustup 官方源下载 16 分钟超时 → 必须用 `RUSTUP_DIST_SERVER=https://mirrors.ustc.edu.cn/rust-static`
2. cargo crates.io 索引卡住 → 必须配 USTC sparse index
3. Cargo.lock 中 `cargo-platform 0.3.3` 需 edition2024 → Rust 1.84 不行，用 stable 1.100.1
4. MSYS2 安装器是 Qt Installer Framework 版（非 Inno Setup）：用 `msys2.exe install --root C:/msys64 --accept-licenses --accept-messages --confirm-command`；残留进程占 cache.lock 会导致 Installation canceled，先 taskkill
5. pacman 镜像路径是 `mingw/mingw64`（不是 `mingw/x86_64`）
6. 仅指定 `--target x86_64-pc-windows-gnu` 不够——build script 走 host target（msvc），必须把默认 toolchain 也切 gnu
7. GNU 链路需要 `CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER` 指向 mingw64 gcc.exe

## 已知限制

- GNU target 编译的二进制与 MSVC 版 ABI 不同，installer 打包（generate_wxs.py 找 `target/release/kvm-launcher.exe`）需 MSVC 版——待 MSVC 环境可用后再做安装器端到端验证
- 本机无真实多屏/混合 DPI 硬件，相关真机冒烟仍不可做
