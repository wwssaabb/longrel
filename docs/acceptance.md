# 最终验收清单

> 本清单按 `PLAN.md` 阶段 E 任务 E4 建立。勾选只代表“已有可复核证据并通过”，不代表口头完成。
> 证据文件：`docs/baseline.md`、`docs/c17-field-checklist.md`、`docs/platform-notes.md`。

- [ ] 局域网单屏：延迟 ≤ 30ms，鼠标无漂移
  - 当前核验：**✅ 通过**。证据：`docs/baseline.md` 更新 8 / C15 最终客户端；真实双屏跨 DPI 点击单向延迟中位数 22.95ms，min 14.32ms，max 33.36ms（≤30ms）。
  - 说明：该实测为混合 DPI 双屏场景，覆盖单屏；鼠标跨屏纵向大跳变 0 次。B3/B5 的“阶段 B 单向基线/调优后”仍未采样，不作为本项反证；测量路径已改为自有应用埋点 + 脚本同步比对（`docs/LATENCY-MEASUREMENT-DESIGN.md`），待自有传输层具备条件后补测。

- [ ] 局域网多屏不同 DPI：跨屏无跳变，坐标映射正确
  - 当前核验：**✅ 通过**。证据：`docs/baseline.md` 更新 8；宿主混合 DPI 为 96 / 144，bounds `Rect(0,-64,5120,1664)`；跨 DPI 扫描 382px 纵向跳变消除，四角锚点精确、边界取整误差 ≤1px（`docs/c17-field-checklist.md` C17-01/02/06/07）。

- [ ] 热键切换：无粘键、无焦点丢失、剪贴板方向正确
  - 当前核验：**❌ 未通过**。已有证据：`handoff` / `bridge` 单测 42 项全过（`--locked --offline`）、`docs/ipc-protocol.md` 定义 seq 幂等/修饰键释放/座位号；D10 无 GUI 部分已完成——patch 应用核对通过、hook 编译进 `deskflow-core.exe`（22:23 > patch 20:41）、`nmake deskflow` 退出码 0（见 `PLAN.md` D10 进度）。
  - 未通过原因（2026-12-07 探查+修复更新）：真机 Ctrl 切换冒烟未做。三处阻塞中 **② 已修复**——bridge 现通过 `KeyInjector` + `Win32Injector` 在生成 `InjectKeyUp` 时真正执行 `SendInput(VK_* up)`（7 条新测试全绿、SendInput 运行时自检返回 1，见 `docs/baseline.md` 更新 13）；仍开放：① deskflow 双机切换环境未搭建（无 screens 配置、VM 内无 client、24800 未连通）；③ GUI 自动化通道不可用。前置条件未全部补齐，端到端"无残留 Ctrl"未现场确认，故不勾选。

- [ ] 拓扑变化（插拔屏）：自动重协商，无需重启
  - 当前核验：**⚠️ 代码闭环已核实，真机插拔冒烟未做**。纠正此前“缺 WM_DISPLAYCHANGE 监听”的误判：RustDesk 底座已用 300ms 轮询实现同等能力，无需重复造窗口消息监听。
  - 已核实链路（22 条源码断言，`node tests/display-topology-chain.cjs` 全过）：`server.rs:141` 注册 `display_service::new()` → `GenericService::run` 起 300ms 轮询 → `check_changed` 比较显示器列表 → 变化推 `sync_peer_info` → 控制端 `io_loop.rs:2569` 收 `PeerInfo` → Flutter `set_displays` 更新 `_pi.displays` → C14 patch 每次读实时 `getCurDisplays()`；C13 单测证明换布局后映射结果变化。
  - 未勾选原因：这是**源码静态验证**，非运行时抓包；真机改分辨率/断屏一刻的坐标连续性（C17-09 重协商瞬间跳变）仍需 GUI 现场冒烟，未做，不虚报通过。

- [ ] 公网：能连接，延迟记录在案
  - 当前核验：**❌ 未通过（延迟数字已记录，异地连接仍未验证）**。已有证据：E1 配置层完成——自建中继、两端同 Key、防火墙 Any profile、`ALWAYS_USE_RELAY=N`；E2 公网链路 RTT 已采样 20 次，剔除 RTO 后 21116 中位数 264.79ms / 21118 中位数 264.91ms，ICMP 261ms 交叉印证（`docs/baseline.md`「公网基线」、`e2_public_rtt.json`）。
  - 未通过原因：该数字是公网链路 RTT，非端到端 KVM 延迟；两端物理同址、自建中继未暴露公网、官方中继 21117/21119 被拒，无法构造真正的异地公网 KVM 连接。要勾选本项仍需异地双机或公网可达中继下按 A8 复测端到端延迟。

> 说明：五个基础勾选框保留未勾选，便于真机最终验收时逐项打勾；“当前核验”行如实给出证据结论，不以勾选框状态掩盖未通过项。

## 当前结论

- 5 项中 **2 项通过、2 项未通过、1 项代码闭环已核实但真机冒烟未做**。
- 拓扑项此前误判为“缺监听”，2026-12-07 已纠正：底座轮询闭环由 22 条源码断言核实；真机插拔瞬间坐标连续性仍待现场确认，故不勾选。
- 未通过项均为真实验收缺口，已按证据写明原因；不以配置就绪、单元测试或场景外判定冒充通过。
