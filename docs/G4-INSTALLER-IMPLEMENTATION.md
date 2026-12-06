# G4 安装包实现说明（2026-12-06）

> 状态：G4 已完成（MSI 产物可编译、内容静态校验通过）。真机管理员安装验证待用户在有管理员权限的会话执行，见 §5。
> 产物：`installer/out/Longrel.msi`（46MB，含 RustDesk 官方包 + 自研组件 + Qt 运行时）。
> 本文供 G6（日志诊断）/G8（协同更新）消费。

## 1. 技术选型与踩坑

**最终选 WiX v6 MSI**（不是 NSIS）。理由：
- `FirewallException` 是 MSI 原生提权自定义动作，卸载自动回滚——正好满足"含提权执行防火墙规则"，且比 NSIS 手写 netsh 更可靠（普通权限 netsh 必失败，见 G3 文档 §5）。
- 提权模型：`Scope="perMachine"` → Windows Installer 安装事务自动要求管理员；防火墙规则在 SYSTEM 上下文执行。

**工具链获取踩坑**（重要，供复现）：
- 本机无 NSIS / WiX / Inno Setup，无 .NET SDK（只有 8/9 运行时），无 Tauri CLI。
- WiX 官方 `dotnet tool install --global wix` 需要 .NET SDK → 不可用。
- **解法**：直接从 NuGet 下 `wix` 6.0.2 的 nupkg，解压后用 `dotnet wix.dll` 执行，无需 SDK。`installer/fetch-wix.sh` 已固化此流程。
- NSIS 下载受阻：SourceForge 的 downloads 镜像在代理下超时（见工作日志），故放弃该路线。
- NuGet 走代理 `http://127.0.0.1:59508` 可达（环境变量默认代理 59508 对 SourceForge 返回 502，但 NuGet/GitHub API 正常）。`fetch-wix.sh` 用 `WIX_PROXY` 参数可覆盖。

## 2. 产物清单

| 文件 | 职责 |
|---|---|
| `installer/Longrel.wxs` | 主 WXS：Package（perMachine 提权）、防火墙规则、快捷方式、RustDesk 静默安装 CustomAction、WixUI_InstallDir 向导 |
| `installer/generate_wxs.py` | 扫描组件产物生成 `LongrelFiles.wxs`，UUID5 稳定 GUID 保证增量升级组件身份不变 |
| `installer/LongrelFiles.wxs` | 自动生成的文件清单（18 文件：3 exe + Qt6 DLL + 插件 + RustDesk 包 + 许可证） |
| `installer/fetch-wix.sh` | 下载 WiX CLI + Firewall/UI/Util 扩展（无需 SDK） |
| `installer/build.sh` | 一键构建：校验源文件 → 生成清单 → 编译 MSI |
| `installer/license.rtf` | 安装向导许可证页（含直连开关提示） |
| `installer/third-party-notices/` | GPL 合规：RustDesk AGPL-3.0 全文、Deskflow GPL-2.0 + OpenSSL Exception、Longrel MIT、README（源码获取方式 + D9 patch 声明） |
| `installer/out/Longrel.msi` | 最终产物（46MB） |

## 3. MSI 内容（反编译校验通过）

用 `wix msi decompile` 反编译产物确认：

| 校验项 | 结果 |
|---|---|
| 防火墙规则 | `FirewallException Name="Longrel KVM Direct (21118)" Port="21118" Protocol="tcp" Profile="all" Scope="localSubnet"` ✅ |
| 三个核心 exe | kvm-launcher.exe / kvm-bridge.exe / deskflow-core.exe 全在 INSTALLFOLDER 根目录 ✅ |
| RustDesk 官方包 | rustdesk-1.5.3-x86_64.exe 在 vendor/ 子目录 ✅ |
| 快捷方式 | 桌面 + 开始菜单（含卸载入口）✅ |
| 静默安装 | `InstallRustDesk` CustomAction，deferred + Impersonate=no（SYSTEM 上下文），`/quiet /norestart` ✅ |
| 许可证 | WixUI_InstallDir + WixUILicenseRtf ✅ |

## 4. 提权执行防火墙规则（G4 核心需求）

**实现**：`FirewallException` 元素 + `RegistryKey`（HKLM 标记位，KeyPath）。
- WiX 生成 `Wix5SchedFirewallExceptionsInstall_X86` / `Wix5ExecFirewallExceptionsInstall_X86` 动作，在 InstallExecuteSequence 的提权阶段运行。
- 卸载时 `FirewallException` 自动移除规则（MSI 事务回滚保证）——不需手写卸载逻辑。
- `Scope="localSubnet"`：只放行局域网，避免公网暴露（安全考量）。

**实测证据**（安装日志）：
```
Action start: Wix5SchedFirewallExceptionsInstall_X86
SchedFirewallExceptions: Scheduling firewall exception (...21118...)
Action start: Wix5ExecFirewallExceptionsInstall_X86
```
→ 防火墙自定义动作确实被调度执行（本次因进程非管理员被 Windows 拒绝，见 §5）。

## 5. 验证结果与限制（如实标注）

### 5.1 已验证
- `bash installer/build.sh` 一键构建成功，exit 0，无警告。
- `wix msi decompile` 反编译确认所有元素在包内（§3）。
- 本机静默安装 `msiexec /i Longrel.msi /qn` 触发 Error 1925（权限不足）——**这本身证明 perMachine 提权门槛真实生效**：Windows 拒绝非管理员进程为所有用户安装。
- 失败后**零残留**：无 Program Files\Longrel、无注册表卸载项、无防火墙规则（回滚干净）。

### 5.2 未验证 / 待执行
- **真机管理员安装**：当前 agent 进程 `IsAdmin=False`（用户 `天选5PRO\long`），无法完成 perMachine 安装。需用户在管理员会话执行：
  ```
  msiexec /i installer\out\Longrel.msi /qn /norestart
  ```
  然后验证：`netsh advfirewall firewall show rule name="Longrel KVM Direct (21118)"` 应显示规则；卸载后规则消失。
- **RustDesk 静默安装开关**：官方包是 WiX Burn bundle，用 `/quiet /norestart`（Burn 标准），但反编译无法确认该版本是否完全支持。真机安装后需确认 RustDesk 是否装上；若失败，CustomAction 设了 `Return="ignore"` 不回滚 MSI，用户可手动装。
- **ICE validate**：`wix msi validate` 在本机报"Windows Installer Service could not be accessed"（沙箱限制），非 MSI 本身错误。

## 6. 与 G3 的跨阶段不一致（已由 G9 修复，见 `docs/G9-PATH-RESOLUTION.md`）

- G3 的 `orchestrator.rs` 期望 `rustdesk.exe` 在安装根目录（`install_dir\rustdesk.exe`），但 MSI 把官方包放在 `vendor\` 子目录并由 Burn 静默装到系统位置（通常 `C:\Program Files\RustDesk\`）。**两者路径不一致**——G3 的 `kvm_start` 在 MSI 安装环境下会找不到 rustdesk.exe。
- 修法已落地（G9）：orchestrator 从环境变量候选 + 注册表卸载项解析真实路径；MSI 侧修掉 CustomAction 里 MSI Property 与 cmd 环境变量混淆的判断。详见 `docs/G9-PATH-RESOLUTION.md`。以下原始记录保留作为背景。
- 防火墙规则已由安装包放行（21118），但 C17 发现的"RustDesk GUI 手动开直连开关"限制仍存在——MSI 无法替用户点 GUI 开关，此限制已在前端 warnings 与合规 README 中提示。

## 7. 构建复现步骤

```bash
# 1) 前置组件（已有产物则跳过）
cd launcher/src-tauri && cargo build -p kvm-launcher
cd bridge && cargo build

# 2) 下载 WiX 工具（首次，需代理时设 WIX_PROXY）
bash installer/fetch-wix.sh

# 3) 一键构建 MSI
bash installer/build.sh
# 产物：installer/out/Longrel.msi
```

真机安装（管理员）：
```
msiexec /i installer\out\Longrel.msi /qn /norestart
```
