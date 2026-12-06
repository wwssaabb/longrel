# G9 联调：MSI 安装后 RustDesk 路径不一致 — 修复说明

日期：2026-12-06　范围：`launcher/src-tauri/src/orchestrator.rs`、`src/main.rs`、`installer/Longrel.wxs`
问题来源：`docs/G4-INSTALLER-IMPLEMENTATION.md` §6（G4 如实记录、未强行抹平的跨阶段不一致）。

## 1. 问题与查证

- G3 编排固定用 `install_dir\rustdesk.exe`；MSI 把官方包放在 `vendor\` 并由 Burn 静默装到系统位置，安装根目录没有 `rustdesk.exe` → `kvm_start` 必然找不到文件。
- 查证（不是猜）：
  - RustDesk 官方 Windows 安装器写 `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\RustDesk` 的 `InstallLocation` / `DisplayIcon`（源码 `res/setup.nsi` 与官方讨论均可核对），默认安装位置 `C:\Program Files\RustDesk\rustdesk.exe`。
  - G4 的 MSI 已用同一注册表键做 `RegistrySearch`，键名正确；缺的是编排层的路径发现。
  - 本机实际情况：`C:\Users\long\AppData\Local\RustDesk\rustdesk.exe` 存在，但注册表里**没有**任何 RustDesk 卸载项（免安装部署）。因此只查注册表不够，必须同时查环境变量候选。

## 2. 修复内容

**orchestrator.rs**
- `resolve_rustdesk_path(install_dir, extra_dirs)`：`install_dir\rustdesk.exe` 优先（开发/绿色部署），再逐个检查候选目录里的 `rustdesk.exe`；全找不到时回退根目录。
- `build_launch_plan_with_rustdesk(config, install_dir, rustdesk_path)`：把解析出的真实路径写进 `ProcessSpec.program`；未找到时给 warning「未找到 RustDesk：请重新安装 Longrel……」，但**不阻塞 dry-run**（不破坏 G3 的预览语义）。
- `collect_rustdesk_locations()`：环境变量 `ProgramFiles` / `ProgramFiles(x86)` / `LOCALAPPDATA`（含 `Programs\` 子目录） + HKLM/HKCU 卸载项的 `InstallLocation` / `DisplayIcon`。`DisplayIcon` 指向 exe 时自动取父目录。
- `parse_reg_value()`：纯函数解析 `reg query` 输出，只认 `InstallLocation` / `DisplayIcon`，支持 `REG_SZ` 与 `REG_EXPAND_SZ`，路径含空格也能取全。
- 所有系统查询集中在边界层；`build_launch_plan` 保持原签名与纯逻辑，G3 既有测试不受影响。

**main.rs**
- `kvm_plan_from()`（被 `kvm_plan` / `kvm_start` 共用）改为：收集候选 → 解析真实路径 → 生成计划。dry-run 看到的就是启动将使用的路径。

**installer/Longrel.wxs**
- 修掉 `if not defined RUSTDESK_PRESENT`：`RUSTDESK_PRESENT` 是 MSI Property，不会导出为 cmd 环境变量，ExeCommand 里这个判断恒真（重复安装）。已安装跳过仍由序列的 `Condition="NOT Installed AND NOT RUSTDESK_PRESENT"` 保证。删掉冗余判断后重建 MSI。

## 3. 验证结果

- launcher **88 条测试全过**（新增 G9 路径解析 10 条：注册表输出解析、MSI 布局模拟、根目录优先、缺失回退、连接参数保留）。
- 构建成功；5 秒启动冒烟正常终止、无残留进程。
- 现场探针 `cargo run --example g9_msi_layout_probe`：模拟 MSI 布局（安装根目录无 rustdesk.exe）后，解析到**本机真实安装** `C:\Users\long\AppData\Local\RustDesk\rustdesk.exe`，计划中 `rustdesk.program` 与之相同，且无缺失 warning：
  ```
  [3] 解析结果: C:\Users\long\AppData\Local\RustDesk\rustdesk.exe（本机真实安装）
  [4] 启动计划中的 rustdesk.exe: C:\Users\long\AppData\Local\RustDesk\rustdesk.exe
  [✓] MSI 路径不一致修复验证通过
  ```
- MSI 用 `installer/build.sh` 重建成功（46MB）；反编译确认 `if not defined` 已消失、防火墙规则 `Longrel KVM Direct (21118)` 仍在包内。

## 4. 已知边界（如实标注）

- 本 agent 沙箱禁止启动 `reg.exe`；`collect_rustdesk_locations()` 对它做了优雅降级（查询失败就只用环境变量候选），现场验证正是靠环境变量候选找到 RustDesk。**注册表分支在真机 MSI 静默安装后尚未现场验证**，只做了纯函数解析测试。
- 本机是免安装版、注册表无卸载项，因此注册表路径只按官方安装器格式实现，未在本机端到端验证。
- G4 的 MSI 真机管理员安装仍未执行（agent 非管理员，Error 1925），Burn 静默安装结果需届时确认。
- 本次只做 G9 的**路径联调项**；G3 文档登记的另两项 G9 待办（热键写入 deskflow INI、座位表喂给 bridge 参数）已由 **G7** 完成（2026-12-06），见 `docs/G7-SELF-UPDATE-IMPLEMENTATION.md` §2/§3。

## 5. 交叉更新

- `docs/G4-INSTALLER-IMPLEMENTATION.md` §6：改为"已由 G9 修复，见本文"。
- `docs/G6-DIAGNOSTICS-IMPLEMENTATION.md` §6：同步移除"路径不一致仍在"的陈述。
- `PLAN.md`：G 表新增 G9 路径联调完成行，并注明 G9 其余配置扩展待办仍在。
