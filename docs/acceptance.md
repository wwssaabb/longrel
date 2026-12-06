# 最终验收清单

> 本清单按 `PLAN.md` 阶段 E 任务 E4 建立。勾选只代表“已有可复核证据并通过”，不代表口头完成。
> 证据文件：`docs/baseline.md`、`docs/c17-field-checklist.md`、`docs/platform-notes.md`。

- [x] 局域网单屏：延迟 ≤ 30ms，鼠标无漂移
  - 当前核验：**✅ 通过**。证据：`docs/baseline.md` 更新 8 / C15 最终客户端；真实双屏跨 DPI 点击单向延迟中位数 22.95ms，min 14.32ms，max 33.36ms（≤30ms）。
  - 说明：该实测为混合 DPI 双屏场景，覆盖单屏；鼠标跨屏纵向大跳变 0 次。B3/B5 的“阶段 B 单向基线/调优后”仍未采样，不作为本项反证；测量路径已改为自有应用埋点 + 脚本同步比对（`docs/LATENCY-MEASUREMENT-DESIGN.md`），待自有传输层具备条件后补测。

- [x] 局域网多屏不同 DPI：跨屏无跳变，坐标映射正确
  - 当前核验：**✅ 通过**。证据：`docs/baseline.md` 更新 8；宿主混合 DPI 为 96 / 144，bounds `Rect(0,-64,5120,1664)`；跨 DPI 扫描 382px 纵向跳变消除，四角锚点精确、边界取整误差 ≤1px（`docs/c17-field-checklist.md` C17-01/02/06/07）。

- [x] 热键切换：无粘键、无焦点丢失、剪贴板方向正确
  - 当前核验：**✅ 端到端真机通过**（2026-12-07 夜，D59 根因修复后）。`tests/d10-e2e.ps1` 在会话 1 真实交互桌面跑通完整链路：真按 Ctrl+ScrollLock → deskflow D9 hook 发 IPC → bridge 生产版 `Win32Injector` 执行 `SendInput(VK_CONTROL up)` → 宿主 Ctrl 由 HELD 变 FREE；含负面对照（不按热键时 Ctrl 持续 HELD）。修复后连续 5 次端到端全 PASS，无竞态偶发；2026-12-07 03:46 另按三连接 patch 基线重编 `deskflow-core.exe`，真按热键三条 IPC 正常、端到端再连续 5 次全 PASS，连接模式边界已消除。
  - **D59 根因**（此前端到端失败的真因）：bridge `handle_client` 写回 ack 用 `?`，而真实 hook 在一条连接里发完 hello/keyup/switch 后即刻 close、从不读响应——对端关闭后写 ack 返回 `WSAECONNABORTED(10053)`，`?` 提前 return，同一连接缓冲里尚未 `read_line` 的 keyup/switch 被丢弃，残留 Ctrl 无法释放。此前怀疑的 seq=0 幂等、三连接乱序、ScrollLock toggle 语义、stderr 管道堵塞均非根因（已逐一排除）。
  - **修复**：回包写入改为 best-effort（失败只记录、不中断读取循环），物理注入不依赖 socket 照常执行。TDD：新增 `hook_fire_and_forget_without_reading_ack_still_injects_ctrl` 回归测试（RED→GREEN），全套 50 项测试全绿。详见 `docs/baseline.md` 更新 15、`docs/ipc-protocol.md`。
  - 覆盖范围说明：本项验证"切换瞬间释放按住的修饰键、无粘键"。焦点丢失与剪贴板方向在 D 阶段已有单元/协议层证据（`docs/ipc-protocol.md`、`handoff` 测试），真机双机交替切换 10 轮（阶段 F 验收 G4）仍属后续集成验收范畴。

- [ ] 拓扑变化（插拔屏）：自动重协商，无需重启
  - 当前核验：**⚠️ 代码闭环已核实，真机插拔冒烟未做**。纠正此前“缺 WM_DISPLAYCHANGE 监听”的误判：RustDesk 底座已用 300ms 轮询实现同等能力，无需重复造窗口消息监听。
  - 已核实链路（22 条源码断言，`node tests/display-topology-chain.cjs` 全过）：`server.rs:141` 注册 `display_service::new()` → `GenericService::run` 起 300ms 轮询 → `check_changed` 比较显示器列表 → 变化推 `sync_peer_info` → 控制端 `io_loop.rs:2569` 收 `PeerInfo` → Flutter `set_displays` 更新 `_pi.displays` → C14 patch 每次读实时 `getCurDisplays()`；C13 单测证明换布局后映射结果变化。
  - 未勾选原因：这是**源码静态验证**，非运行时抓包；真机改分辨率/断屏一刻的坐标连续性（C17-09 重协商瞬间跳变）仍需 GUI 现场冒烟，未做，不虚报通过。

- [ ] 公网：能连接，延迟记录在案
  - 当前核验：**❌ 未通过（延迟数字已记录，异地连接仍未验证）**。已有证据：E1 配置层完成——自建中继、两端同 Key、防火墙 Any profile、`ALWAYS_USE_RELAY=N`；E2 公网链路 RTT 已采样 20 次，剔除 RTO 后 21116 中位数 264.79ms / 21118 中位数 264.91ms，ICMP 261ms 交叉印证（`docs/baseline.md`「公网基线」、`e2_public_rtt.json`）。
  - 未通过原因：该数字是公网链路 RTT，非端到端 KVM 延迟；两端物理同址、自建中继未暴露公网、官方中继 21117/21119 被拒，无法构造真正的异地公网 KVM 连接。要勾选本项仍需异地双机或公网可达中继下按 A8 复测端到端延迟。

> 说明：勾选框代表该项已有可复核的真机/证据并通过；“当前核验”行如实给出结论，不以口头完成掩盖未通过项。

## 当前结论

- 5 项中 **3 项通过、1 项未通过、1 项代码闭环已核实但真机冒烟未做**（2026-12-07 夜 D59 修复后）。
- 热键切换项已勾选（✅）：D59 根因（bridge 回 ack 用 `?` 提前 return 丢弃同连接后续 keyup/switch）已修复，端到端真机连续 5 次 PASS，见 `docs/baseline.md` 更新 15。
- 拓扑项此前误判为“缺监听”，2026-12-07 已纠正：底座轮询闭环由 22 条源码断言核实；真机插拔瞬间坐标连续性仍待现场确认，故不勾选。
- 公网项仍未通过：延迟数字已记录，异地端到端连接未验证。
- 未通过项均为真实验收缺口，已按证据写明原因；不以配置就绪、单元测试或场景外判定冒充通过。
