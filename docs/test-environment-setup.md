# 测试环境搭建指南（B1–B5 / C17 / C15）

> 目标：用现有这台机器（Win11 + RTX 4060 + VMware Workstation + 向日葵虚拟显示器）
> 提供真实双机 / 双屏环境，覆盖剩余 10 项任务中的 9 项。仅 E1–E4 公网验收需额外资源。
> 探测依据（2026-12-05 本机实测）：
> - GPU：NVIDIA GeForce RTX 4060 Laptop（驱动 32.0.16.2114，支持 NVENC）+ AMD Radeon 610M
> - 显示器：物理屏 2560×1600；`PerMonitorSettings` 含 `SIMULATED_*` 条目 → 已有虚拟显示器能力
> - 虚拟化：VMware Workstation 已装（`C:\Program Files (x86)\VMware\VMware Workstation`）
> - 网络：`WLAN 192.168.0.38`（桥接候选）；VMware VMnet1/VMnet8 已就绪
> - 编译产物：`vendor/rustdesk/target/release/rustdesk.exe`（35.9MB）、`vendor/deskflow/build/bin/deskflow.exe`

---

## 前置：补一个缺失组件（必须）

**现状**：仓库只有 RustDesk 客户端源码，**没有 hbbs（ID 服务）/ hbbr（中继服务）二进制**，
本机也未安装 RustDesk 服务。B1 要求"两台机器分别启动 id 服务与中继服务"，
指的就是 rustdesk-server 的 hbbs + hbbr。

**怎么补（二选一）**：

1. **推荐 · 下载官方预编译**（省 20–40min 编译）：
   到 `https://github.com/rustdesk/rustdesk-server/releases` 下载 `rustdesk-server-win64.zip`，
   解压出 `hbbs.exe` / `hbbr.exe`，放到 `C:\kvm-server\`。
2. **自行编译**：clone `rustdesk/rustdesk-server`，用本机已装的 Rust 1.84 + MSVC 编译
   （注意 `/MT` 与 SDK `shared` 路径，见 `baseline.md` A6 模板）。

> 若只想先跳过中继：RustDesk 支持**直连 IP**（控制端填被控端 IP:21116），
> 可先跑通 B2–B5 与 C15；B1 单独补中继后再做。这是更快的路径。

---

## 步骤 1：VMware 虚拟机（提供"第二台机器"）

1. 打开 VMware Workstation → 新建虚拟机 → 安装 **Windows 10 或 11**（iso 自备）。
2. 网络适配器设为 **桥接模式（Bridged）** → 虚拟机拿到同网段 IP（如 `192.168.0.x`）。
   - 验证：虚拟机里 `ipconfig` 的 IPv4 与宿主机 `192.168.0.38` 同段，互相 `ping` 通。
3. 把 `vendor/rustdesk/target/release/rustdesk.exe` 复制进虚拟机（作为控制端）。
4. 宿主机保留另一份 rustdesk.exe 作为被控端。

**为什么这样分工**：宿主机有 RTX 4060，必须当**被控端**才能测 B4 硬件编码；
虚拟机显卡是虚拟的，适合当控制端。

---

## 步骤 2：双屏 + 混合 DPI（C15 / C17）

**方案 A · 向日葵虚拟显示器（零成本，推荐先试）**

本机已装向日葵虚拟显示器驱动（`OrayIddDriver Device`）。操作：
1. 打开向日葵客户端 → 设置 → 虚拟显示器 → 添加一块虚拟屏。
2. Windows 设置 → 系统 → 屏幕 → 把物理屏和虚拟屏设为**扩展模式**（非复制）。
3. 分别设置缩放：物理屏 100%，虚拟屏 150%（或 125%/175%），制造混合 DPI。
4. 验证：被控端进程调用 `EnumDisplayMonitors` 能看到 2 块屏，DPI 不同。

**方案 B · 物理外接第二屏**（若向日葵虚拟屏不满足）
接一台物理显示器到 RTX 4060 或 AMD 610M 接口，同样设扩展 + 不同缩放。
物理屏的 DPI 语义最真实，C17-01/02/06 的结论更可信。

> ⚠️ 虚拟屏 vs 物理屏：DPI 虚拟化行为可能不同。若 C17-02 在虚拟屏上测出偏移，
> 建议用物理屏复核一次再决定是否改 vendor（避免误判）。

---

## 步骤 3：启动被控端与控制端（B1/B2）

**被控端（宿主机）**：
```
rustdesk.exe --server --install    # 安装为服务（若权限允许）
```
或用临时方式直接运行 rustdesk.exe，进入"无人值守"设置固定密码。

**控制端（虚拟机）**：
- 方式一（直连，最快）：输入宿主机 IP `192.168.0.38:21116` 连接。
- 方式二（自建中继，B1 完整路径）：
  1. 在宿主机启动 `hbbs.exe`（监听 21115/21116/21117）和 `hbbr.exe`（21117）。
  2. 两端 RustDesk 设置 → 网络 → ID/中继服务器填 `192.168.0.38`，Key 留空或自设。
  3. 控制端能列出被控端 ID → B1 通过。

**B2 无人值守**：被控端设置固定密码 → 断开控制端 → 重连，无需被控端点击确认。
密码存放：`KVM_PEER_PASSWORD` 环境变量（仅本机）。

---

## 步骤 4：执行顺序（依赖链，别乱序）

```
① C17 现场核查表（docs/c17-field-checklist.md，11 项）   ← 先做，否则后面白调试
   ├─ C17-03 权限：被控端是否 LocalSystem → 决定 C17-04
   ├─ C17-01/02 DPI：需双屏混合 DPI（步骤 2）
   └─ C17-08/09 拓扑：若场景涉及热插拔才需实现，否则标"不适用"
        ↓ 全勾满
② B1 中继 → B2 无人值守 → B3 延迟基线（20 次中位数）
        ↓
③ B4 硬件编码（RTX 4060 NVENC，被控端设置 → 显示 → H.264/H.265）
        ↓
④ B5 复测（若 B4 生效只记录；否则改软件编码参数 + 重编）
        ↓
⑤ C15 双屏冒烟（应用 C14 patch → 跨屏点击 → 延迟 ≤30ms）
        ↓
⑥ E1–E4 公网（需云服务器或打洞环境，后置）
```

**关键**：C17 必须在 C15 前完成——权限/DPI 问题会伪装成坐标映射 bug。

---

## 你实际需要做的事（清单）

| # | 动作 | 谁做 | 预计 |
|---|---|---|---|
| 1 | 下载 rustdesk-server（hbbs/hbbr）或确认走直连跳过 B1 | 你 | 5min |
| 2 | 新建 Win10/11 VMware 虚拟机，桥接网络，ping 通宿主机 | 你 | 20–30min |
| 3 | 用向日葵添加虚拟显示器，设扩展 + 100%/150% 缩放 | 你 | 10min |
| 4 | 启动被控端（宿主机）+ 控制端（虚拟机），跑通连接 | 你 | 10min |
| 5 | 填 `docs/c17-field-checklist.md` 的 11 项 | 你（我可协助解读结果） | 30–60min |
| 6 | 各任务产出写回 `docs/baseline.md` 对应小节 | 我 | 即时 |

**我能远程协助的**：解读 C17 实测结果、判断是否需要 DPI V2 patch、
根据你测出的延迟数值决定是否走 B5 软件编码、写回文档并提交。
**必须你操作的**：GUI 点击、虚拟机安装、显示器设置、连接密码配置。

---

## 验收锚点（写回 baseline 的格式）

- B1：`docs/baseline.md` 含「启动命令」小节 + hbbs/hbbr 命令
- B2：断网重连后一次连接成功，密码仅存 `KVM_PEER_PASSWORD`
- B3：`docs/baseline.md` 含 `阶段 B 基线` + 数字 + `ms`
- B4：`docs/baseline.md` 含「硬件编码」小节 + `NVENC` + 驱动 `32.0.16.2114`
- B5：`docs/baseline.md` 含 `阶段 B 调优后` + 数值 ≤ 基线
- C15：`docs/baseline.md` 含「阶段 C 多屏」+ 跨屏无跳变 + ≤30ms
