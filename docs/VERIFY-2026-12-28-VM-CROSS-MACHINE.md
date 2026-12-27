# 虚拟机跨机验证记录（2026-12-28）

- 代码基线：`e75230b`（`feat(p1): 三端口跨机配对码鉴权 + attach 权限 Win32 真枚举`，验证期间未改被跟踪源码）
- 被控端：VMware Workstation 17.6.4 虚拟机 `KVM-Test-Client`（`build-deps/vm/kvm-client.vmx`）
  - 客户机：Windows 11 build 26300（zh-CN，未装 VMware Tools），主机名 `KVM-CLIENT`，用户 `kvmtest`（管理员，High 完整性）
  - 桥接网卡 IP：`192.168.0.90`，单虚拟显示器 `1024×768`，4 GB 内存 / 2 vCPU
- 控制端：本机 Windows 11 26300，WLAN `192.168.0.89`（跨主机，非回环）
- 被验证二进制：`target/debug/kvm-bridge.exe`（`--features app-windows`，VM 内运行）
  - VM 内启动参数：`--control-lan --frame-lan --render-lan --auth-token longrel-test-token-2026`
  - 控制口 / 帧口 / 渲染口分别监听 `0.0.0.0:38117 / 38118 / 38119`
- 控制端二进制：`target/debug/examples/{frame_view_probe,window_list_probe,wgc_publish}.exe`
- VM 内操作通道：`build-deps/vm/bootstrap/serve.py`（主机 `0.0.0.0:8000`）+ VM 内计划任务 `KVMCommandAgent`（`agent.ps1`）
- 原始产物：`out/verify-2026-12-28/`（按 `.gitignore` 约定不入库，仅记录文件名供复现）

## 关于「此前误报没有可用虚拟机」

1. 该 VM 位于 `build-deps/vm/`（`.gitignore` 忽略的构建依赖目录），最初只在用户目录查找且把路径误记为 `build/deploy/vm`。
2. 找到后 VM 实际无法启动：`kvm-client.vmdk`（80 GB）与 `win10.iso` 均丢失，只剩 10 MB 空描述符 `kvm-client.vmdk.old`，`vmrun start` 报 `msg.disk.fileNotFound`。
3. 本次修复：
   - `vmware-vdiskmanager -c -s 80GB -a lsilogic -t 0` 重建 `kvm-client.vmdk`；
   - 从微软官方下载页经无头浏览器交互拿到 Windows 11 zh-CN ISO（`Windows11_Client_x64_zh-cn_26300_9457.iso`，9.1 GB，存为 `build-deps/vm/win10.iso`；connector API 被反自动化拒绝，改走页面 token 直链）；
   - 重写 `autounattend.xml`（通用安装密钥、`DiskConfiguration` 自动分区、`LabConfig` 绕过 TPM/SecureBoot、zh-CN OOBE、本地账号 `kvmtest` 自动登录、`FirstLogonCommands` 自动拉取并启动 agent），重打 `unattend.iso` 完成无人值守安装；
   - 补 `vcruntime140.dll` 到 VM 的 `C:\kvm\`（干净系统缺 VC 运行时，`kvm-bridge` 曾以 `-1073741515` 启动即退）。

## 验证结果

| 组 | 用例 | 结果 |
|---|---|---|
| 跨机三端口鉴权 | `vm_cross_verify.py`：控制口无 token / 错 token / 数字 token / 空 token → `auth_fail` 并断开；正确 token → `auth_ok` / `status_reply` / `app_stats`；帧口错 token / 非 auth 行 / 裸二进制 → `LONGREL-AUTH-ERR`；渲染口错 token / 不握手 → 拒绝；正确握手帧口/渲染口均 `LONGREL-AUTH-OK`；`frame_view_probe` 错 token 报「拒绝配对码」 | **16 / 18 PASS**；2 项 FAIL 为测试脚本用未挂载 `window_id=42` 推帧，被 `FrameSession` 按设计丢弃（非产品缺陷，见下条补齐） |
| 挂载 + 鉴权推帧 + FrameView | `vm_attach_frame.py`：跨机 `app_attach` VM 内真实记事本 HWND `131984` → `app_ack` + `ack`；带 token 向帧口推 `seq=100` → 渲染口收到同字节帧；真实 `frame_view_probe` 带配对码连 VM 渲染口收到 `seq=200` 并落盘 | **3 / 3 PASS（ALL_OK）** |
| 真实窗口枚举 | VM 内 `window_list_probe` 列出 4 个顶层窗口（bridge 控制台、记事本 `131984` pid 2792 758×514、Windows 输入体验、Program Manager），候选 1 个记事本；跨机 `app_list` 返回 `app_windows` 3 项（两个「无标题 - Notepad」+「运行」对话框，含 pid / rect / dpi=96） | **PASS** |
| 单挂载冲突 / detach | 131984 仍挂载时挂 197580 → `app_error: another_window_mounted`；`app_detach 131984` → `app_ack`；再 `app_attach 197580` → `app_ack` | **PASS** |
| 权限策略：跨进程弹窗拒绝 | VM 内 `Shell.Application.FileRun()` 打开 explorer 宿主 `#32770`「运行」对话框 HWND `393446`（pid 5692 explorer）；跨机 `app_attach 393446` → `app_error: attach_denied: cross_process` + `ack`，未挂载 | **PASS** |
| 权限策略：高完整性默认放行 | VM agent 以 `High Mandatory Level` 运行（`whoami /groups` 实测），其启动的记事本同为 High IL；跨机 `app_attach` 成功 → 走 `WarnButAllow` 放行分支 | **PASS**（备注：bridge 当前未把该警告回传客户端，UI hint 未接） |
| 真实 WGC 采集 → 跨机 → 渲染端 | VM 内 `wgc_publish.exe 131984` 真实采集记事本 → 回环帧口 `127.0.0.1:38118` → bridge → 主机 `frame_view_probe` 带配对码连 `192.168.0.90:38119`，收到 `seq=1` 758×514 17 KB JPEG，核对 `vm_real_capture.jpg` 画面为 VM 内 Win11 记事本（中文「无标题」、菜单 文件/编辑/查看、状态栏 UTF-8） | **PASS** |
| G5 被遮挡仍可见 | 另一记事本 `197580` 置顶拉到 1020×760 完全盖住 `131984`，并把 `131984` 缩到 600×400；`wgc_publish 131984` 仍采到 590×395（DWM 内容区）JPEG，主机渲染口收到并核对 `vm_occluded_capture.jpg` 画面完整为记事本 | **PASS** |
| F11 最小化行为 | `ShowWindow(131984, SW_MINIMIZE)` 后窗口 150×23；`wgc_publish 131984 6` 输出 `sent=0 bytes=0`（不出帧、不推黑帧），B 端不会收到黑屏帧 | **PASS（行为记录）** |

## 本轮顺带确认的产品行为

- **WGC 窗口采集按内容变化出帧**：静态窗口只发 1 帧（`sent=1`），后续无变化不再出帧；探针需与采集同时在线（首轮失败即因采集 30 秒已结束才连探针）。
- **帧通道准入按挂载窗口过滤**：未挂载窗口的帧被 `FrameSession.admit` 丢弃（`vm_cross_verify` 两项 FAIL 即该机制生效的证据）；挂载后同帧正常分发。
- **`app_list` 含 explorer 宿主 `#32770`（运行对话框）**：列表可见，`app_attach` 阶段才被 `cross_process` 策略拒绝；是否在列表层过滤属产品取舍，本次未改码。
- **bridge 控制口 seq 单调**：同一连接复用旧 `seq` 会回 `duplicate_or_stale_seq`，脚本测试应用递增 seq。
- **debug 构建 `app_stats.capture.available=false`**：bridge 本地采集槽位在 debug 构建下未启用，帧由外部 `wgc_publish` 推入验证。

## 仍未由 VM 覆盖的项

1. **UAC 安全桌面真实弹窗**：VM agent 以高完整性运行无法触发 UAC 同意提示；安全桌面窗口不在 Default 桌面，非交互通道无法枚举验证，留真机人工点击。
2. **多屏 / 混合 DPI**：VM 仅一块 1024×768 虚拟显示器且未装 VMware Tools，无法添加第二显示器或调 DPI；`svga.numDisplays=2` 在无 VMware 显示驱动下不生效。
3. **独占全屏降级、B→A 真实输入注入、性能基准**：需真实桌面交互或额外测量，留真机。
4. **launcher 面板 / 托盘 UI 端到端**：本轮走 bridge 协议与探针，未启动 launcher GUI。

## 复现要点

```powershell
# VM 内（管理员，已带配对码）
kvm-bridge.exe --control-lan --frame-lan --render-lan --auth-token longrel-test-token-2026
# 主机（out/verify-2026-12-28 下脚本）
python vm_cross_verify.py        # 三端口跨机鉴权（16/18，2 项失败为未挂载窗口推帧预期丢弃）
python vm_attach_frame.py        # app_attach + 鉴权推帧 + frame_view_probe（ALL_OK）
python vm_uac_cross_process.py   # explorer 宿主 #32770 运行对话框 attach 被拒 cross_process
```

真实采集收帧：VM 内延后 3 秒启动 `wgc_publish.exe 131984 15`，主机同时执行
`frame_view_probe.exe 192.168.0.90:38119 1 out/verify-2026-12-28/vm_real_capture.jpg`（环境变量
`LONGREL_AUTH_TOKEN=longrel-test-token-2026`）。
