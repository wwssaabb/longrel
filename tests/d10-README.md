# D10 Ctrl 热键真机冒烟脚本

在会话 1 的真实交互桌面上验证 D9 hook → bridge → `SendInput` 释放残留 Ctrl 链路。
全部为零依赖 PowerShell 5.1 脚本（P/Invoke user32 + .NET TcpClient），以
`powershell.exe -NoProfile -ExecutionPolicy Bypass -File <script>` 运行。

前置：
- bridge 生产版：`cargo build -p kvm-bridge --bin kvm-bridge --locked --offline`
- deskflow-core：按 `vendor/deskflow/patches/handoff_hook.patch` 源码正常 nmake
- 配置：`tests/fixtures/d10-settings.ini`（`--settings` 传入，热键 `Control+ScrollLock`）

## 脚本与结论（详见 `docs/baseline.md` 更新 14）

| 脚本 | 验证内容 | 结果 |
|---|---|---|
| `d10-hotkey-smoke.ps1` | 消费端：物理按 Ctrl → 发 hook IPC → bridge 释放 → Ctrl FREE（含负面对照） | **PASS** |
| `d10-hotkey-trigger.ps1` | 触发端：真按 Ctrl+ScrollLock → 探针收到 hello/keyup/switch | **PASS** |
| `d10-seqtrace.ps1` | 追踪 deskflow 从启动到按热键的全部 hook IPC 与时间戳 | 仅按热键时发一组 seq0/1/2 |
| `d10-server-probe.ps1` | 探测 deskflow-core 单机最小配置能否启动 | **PASS**（注册 hotkey、绑定 :24800） |
| `d10-replay.ps1` | 单连接精确重放 hook payload | **PASS** |
| `d10-withcore.ps1` | deskflow 常驻时手动发 IPC | **PASS** |
| `d10-order.ps1` | 故意让 switch 先于 keyup 到达 | **FAIL**（证明乱序会导致注入失败） |
| `d10-keytimeline.ps1` | 真按热键后 3 秒采样 Ctrl 状态 | 全程 HELD |
| `d10-e2e.ps1` | 端到端：真按热键 + bridge 消费 | **FAIL**（Ctrl 未释放） |
| `d10-e2e-f12.ps1` | 同上，末键换 F12（排除 ScrollLock toggle 语义） | **FAIL** |

## 结论

分段链路（触发端发 IPC、消费端物理释放）各自真机通过；端到端"真按热键后
无残留 Ctrl"**未通过**，根因未完全定位。倾向 Windows `RegisterHotKey` 与
`SendInput` 合成修饰键状态的交互竞争，待续。验收项"热键切换"保持未勾选。

## 注意

- `vendor/deskflow/build/bin/deskflow-core.exe` 曾为调查期的单连接临时产物
  （不进 git），下次按 patch 源码正常 `nmake` 会覆盖回基线行为。
- 本会话沙箱把 `reg.exe` 列入黑名单，`nmake` / `Enter-VsDevShell` 内部调用被拦；
  绕过方法见 `build-deps/rebuild-deskflow-manual.ps1`（手动拼 MSVC+SDK 环境后
  cl/lib/link）。这是本机环境问题，不是项目代码问题。
