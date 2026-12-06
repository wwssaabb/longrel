# Longrel 第三方组件声明（GPL 合规）

Longrel 分发包内含以下第三方组件。按各自许可证要求，随包提供许可证全文与源码获取方式。

## 1. RustDesk 1.5.3

- **来源**：官方发布包 `rustdesk-1.5.3-x86_64.exe`
- **许可证**：GNU Affero General Public License v3.0（AGPL-3.0）
- **许可证全文**：见 `RustDesk-AGPL-3.0.txt`
- **源码获取**：https://github.com/rustdesk/rustdesk （tag `1.5.3`，精确 commit `95cca3f661f635b3cc85c04935fe8d96d8f432ef`；已用 `git ls-remote --tags` 核对）
- **修改情况**：本包使用官方原版二进制，**未修改源码**。
- **运行时配置**：Longrel 不修改 RustDesk 配置文件；直连开关需用户在 RustDesk GUI 手动打开（见下）。

## 2. Deskflow 1.27.0（带 D9 patch 本地重编）

- **来源**：`vendor/deskflow`（基于 Deskflow 1.27.0）
- **许可证**：GPL-2.0-only WITH OpenSSL-Exception
- **许可证全文**：见 `Deskflow-GPL-2.0.txt`
- **源码获取**：https://github.com/deskflow/deskflow （基线 tag `v1.27.0` = `90376dfaba2c28dd61c5d4453ae5641c6edec5a3`；本地实际编译用的是其后的 master commit `554230c8fd885af8b54f1ba54bbce61f4be2f5c0`，见 `vendor/deskflow/COMMIT`，已用 GitHub API 核对）+ 本仓库 D9 patch（`vendor/deskflow/patches/handoff_hook.patch`）
- **修改说明**：`vendor/deskflow/patches/handoff_hook.patch` 在 `InputFilter.cpp` 的 `perform()` 调用点注入 `kvmNotifySwitch()` hook，用于热键切换时经 localhost bridge 仲裁。patch 全文随源码仓库提供，改动点已在该文件注释标注。
- **二进制**：`deskflow-core.exe`（本地重编，含 patch）；`deskflow.exe` / `deskflow-daemon.exe` 为上游原版。
- **Qt 运行时**：LGPL-3.0 / GPL-3.0，随包提供 Qt6 DLL 与插件，源码获取见 https://www.qt.io/download

## 3. 自研组件（Longrel）

- `kvm-launcher.exe`（Tauri 2.x 启动器）、`kvm-bridge.exe`（控制权仲裁）：本仓库源码，MIT 许可（见仓库根目录 LICENSE）。

## 重要提示：RustDesk 直连开关

Longrel 依赖 RustDesk 的 21118 直连端口。安装包已通过 MSI 提权放行该端口的防火墙入站规则，但 **C17 实测发现**：RustDesk 的直连监听在部分机器上写配置文件无效，必须在 RustDesk GUI 里手动打开「设置 → 安全 → 启用直接 IP 访问」开关。首次使用若连接失败，请按此路径检查。此限制已如实写入产品文档。

## 发版合规清单

每次分发或更新包发布前，必须逐项核对 `CHECKLIST.md`，勾满才发版。启动器设置页的「合规自检」会检查本目录文件是否齐全；`component-manifest.json` 的 GPL 组件源码声明由同一自检校验。
