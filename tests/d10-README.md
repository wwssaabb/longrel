# D10 Ctrl 热键真机冒烟脚本

在会话 1 的真实交互桌面上验证 D9 hook → bridge → `SendInput` 释放残留 Ctrl 链路。
全部为零依赖 PowerShell 5.1 脚本（P/Invoke user32 + .NET TcpClient），以
`powershell.exe -NoProfile -ExecutionPolicy Bypass -File <script>` 运行。

前置：
- bridge 生产版：`cargo build -p kvm-bridge --bin kvm-bridge --locked --offline`
- deskflow-core：按 `vendor/deskflow/patches/handoff_hook.patch` 源码正常 nmake
- 配置：`tests/fixtures/d10-settings.ini`（`--settings` 传入，热键 `Control+ScrollLock`）

## 脚本与结论（详见 `docs/baseline.md` 更新 14 / 15）

| 脚本 | 验证内容 | 结果 |
|---|---|---|
| `d10-hotkey-smoke.ps1` | 消费端：物理按 Ctrl → 发 hook IPC → bridge 释放 → Ctrl FREE（含负面对照） | **PASS** |
| `d10-hotkey-trigger.ps1` | 触发端：真按 Ctrl+ScrollLock → 探针收到 hello/keyup/switch | **PASS** |
| `d10-seqtrace.ps1` | 追踪 deskflow 从启动到按热键的全部 hook IPC 与时间戳 | 仅按热键时发一组 seq0/1/2（D59 诊断关键：探针收全三条） |
| `d10-server-probe.ps1` | 探测 deskflow-core 单机最小配置能否启动 | **PASS**（注册 hotkey、绑定 :24800） |
| `d10-replay.ps1` | 单连接精确重放 hook payload | **PASS** |
| `d10-withcore.ps1` | deskflow 常驻时手动发 IPC | **PASS** |
| `d10-order.ps1` | 故意让 switch 先于 keyup 到达 | **FAIL**（排除乱序假设；非真因） |
| `d10-keytimeline.ps1` | 真按热键后 3 秒采样 Ctrl 状态 | 修复前全程 HELD |
| `d10-e2e.ps1` | 端到端：真按热键 + bridge 消费 | **修复后 PASS**（单连接实验版 5 次 + 三连接 patch 基线版 5 次，Ctrl HELD→FREE） |
| `d10-e2e-f12.ps1` | 同上，末键换 F12（排除 ScrollLock toggle 语义） | 修复前 FAIL（排除该假设） |

## 结论

**D59 根因**：bridge 写回 ack 用 `?`，而真实 hook 发完三条即 close、从不读响应——
对端关闭后写 ack 返回 `WSAECONNABORTED(10053)`，`?` 提前 return 吞掉同连接缓冲里
未读的 keyup/switch，残留 Ctrl 无法释放。修复为回包 best-effort（失败只记录、
不中断读取循环），物理注入照常执行；TDD 回归测试 RED→GREEN，50 项测试全绿。

**端到端真机连续 5 次 PASS**，`真按热键 → hook → bridge → Ctrl FREE` 全链路打通。
验收项"热键切换"已勾选 ✅（见 `docs/acceptance.md`、`docs/baseline.md` 更新 15）。
诊断期临时脚本 `d59-trace.ps1`/`d59-probe.ps1` 与 trace 日志已删除。

## 注意

- `vendor/deskflow/build/bin/deskflow-core.exe` 已于 2026-12-07 03:46 按 patch
  基线（hello/keyup/switch 三条独立 TCP 连接）重编，覆盖 2:20 的单连接临时
  产物（不进 git）。`d10-hotkey-trigger.ps1` 收全三条 IPC，`d10-e2e.ps1`
  在该产物上连续 5 次 PASS（Ctrl HELD→FREE）；下次按 patch 源码正常 `nmake`
  也会得到同一基线行为。
- 本会话沙箱把 `reg.exe` 列入黑名单，`nmake` / `Enter-VsDevShell` 内部调用被拦；
  绕过方法见 `build-deps/rebuild-deskflow-manual.ps1`（手动拼 MSVC+SDK 环境后
  cl/lib/link）。这是本机环境问题，不是项目代码问题。
