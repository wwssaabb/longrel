# IPC 协议（localhost TCP 127.0.0.1:38117，换行分隔 JSON）

桥接层（RustDesk ↔ Deskflow）之间的控制通道。监听地址固定 `127.0.0.1:38117`，
仅本机可达，不监听 `0.0.0.0`。每条消息是**一行 JSON**（`\n` 分隔），不以 NUL 结尾。

## 消息类型

- 控制端 → 被控端：`{"type":"switch","to":"remote","seq":1}`、`{"type":"keyup","key":"ctrl","seq":2}`
- **定向切换（D12）**：`{"type":"switch_to","seat":2,"seq":3}`，`seat` 为 `u8`；`0` = 本机，`1..N` = 按连接顺序的被控端
- 被控端 → 控制端：`{"type":"state","owner":"local|remote","seat":2,"seq":1}`、`{"type":"clipboard","owner":"local|remote","seq":2}`
  - `seat` 字段自 D12 起新增；`owner` 保留兼容（seat 0 → local，>0 → remote），旧客户端可忽略 `seat`
- 所有消息带 `"seq": <u64>`，接收方回 `{"type":"ack","seq":<u64>}`，超时 200ms 重发一次
- **回包是 best-effort，写入失败绝不可中断消息处理**（D59）：D9 Deskflow hook 在一条连接里发完 hello/keyup/switch 后即 `close`、从不读响应；接收方写 ack 遇到 `WSAECONNABORTED`/BrokenPipe 时必须吞掉错误、继续 `read_line` 处理同一连接缓冲里的后续消息。否则 keyup/switch 被丢弃、残留修饰键无法释放（真机 Ctrl 粘键）。物理注入不依赖 socket，回包失败时照常执行。
- **接收方必须按 seq 去重**：重复 seq 直接回 ack，不重复执行（见 `handoff::switch` 的幂等保护）
- 连接建立后先发 `{"type":"hello","role":"controller|controlled"}`，用于识别对端角色
  - `hello` 的 `seq` 为 `0` 表示**新控制会话**（Deskflow hook 每次进程启动都会发）：接收方重置 KVM 通道的 seq 水位，使重启后从 1 开始的 `keyup/switch` 不被误判为重复。带递增 `seq` 的 `hello` 视为同一会话，不重置。

## 仲裁规则

同一时刻只有一方持有控制权；热键触发后先发 keyup 释放修饰键，再发 switch，收到 ack 后切焦点。
收到未知 seq 或重复 seq 时，只回 ack，不改变状态。

## 传输注意

- 必须设置 `TCP_NODELAY`：键鼠事件是小包，Nagle 会引入约 40ms 延迟
- 200ms 重发对 KVM 切换偏长，若实测感知明显可下调到 50–80ms（记录到 baseline.md）

## seq 去重要点

`seq` 单调递增，接收方维护 `last_seq`：`seq <= last_seq` 视为重发，只回 ack 不执行动作。
这与 `kvm-handoff::Handoff::switch(seq)` 的幂等语义一致（`None` 表示重复包已忽略），
桥接层不应在收到重复 switch 时再次翻转 owner。

**状态作用域（D10 冒烟修正）**：发送方允许**每条消息新建一条 TCP 连接**（D9 Deskflow hook
即如此实现，连接失败时静默丢弃以不中断切换）。因此 `last_seq` 与 `Handoff` 必须保存在
**服务端全局（serve 级）**，不能放在单连接处理器内——否则每条连接都会重置去重与 owner，
导致重复 seq 再次翻转控制权。**验收必须覆盖跨连接重发**，仅测"同一连接重发"会漏掉此缺陷。

## 实现映射

- `switch` 消息 → `Handoff::on_switch_with_modifiers(seq)`（二值翻转，旧客户端兼容），返回的 `HandoffEvent` 逐条发回对端
- `switch_to` 消息 → `Handoff::on_switch_to_with_modifiers(seq, seat)`（定向到座位）；缺 `seat` 或座位越界只回 ack、不改状态
- `keyup` 消息 → 先标记对应修饰键到 `Handoff::modifiers`；后续 `switch` 时由
  `on_switch_with_modifiers` 统一回送 `{"type":"keyup","key":"ctrl","seq":<switch seq>}`，
  供执行端经 `Key::to_vk()`（Windows VK 码）+ SendInput 释放残留修饰键。
  仅回 `ack` 而不回送 keyup 事件会导致粘键（D10 冒烟实测确认）。
- **物理释放执行端（D10 阻塞 2 修复）**：keyup 事件不能只回送给发送方连接——
  D9 Deskflow hook 发完即关、不读响应，无人消费。bridge 在生成 `InjectKeyUp`
  事件时通过 `KeyInjector` 就地执行 `SendInput(VK_* , KEYEVENTF_KEYUP)`，释放
  **bridge 所在机**（热键被按住的那台，即控制端）的残留修饰键——这正是粘键
  发生的机器。生产进程用 `Win32Injector`，测试用 `RecordingInjector` 断言调用
  时机与 seq 幂等；注入失败不中断 bridge 状态机（与 D9 hook 同纪律）。
  注：术语"被控端"在旧文档里措辞不准——修饰键物理状态在执行热键的本机，
  不在远控意义上的被控端。
- `clipboard` 消息 → `Handoff::on_clipboard_changed(writer)`，更新归属

## 应用映射消息（阶段 F，类型已定义、bridge 路由待接入）

`appstream/src/protocol.rs` 定义 12 种 `AppMessage`，与本文件 KVM 消息共用 `127.0.0.1:38117` JSON-lines 通道与 seq/ack 纪律：

| 方向 | 类型 | 载荷 |
|---|---|---|
| B→A | `app_list` / `app_attach` / `app_detach` / `app_input` / `app_focus` / `app_launch` / `app_published` | 见 `appstream/src/protocol.rs` |
| A→B | `app_windows` / `app_attached` / `app_frame_meta` / `app_launched` / `app_launch_failed` | 同上 |

- 全部带 `seq`，接收方回 ack、按 seq 去重（沿用 §seq 去重要点与跨连接全局状态纪律）。
  例外：高频 `app_input` **不回 ack**（错误仍回 `app_error`）——launcher 的输入长连接只写不读，
  逐条 ack 会填满客户端接收缓冲并最终堵死 bridge 的写调用；输入是"最新状态覆盖"语义，不需要确认。
- `app_attach/detach/launch` 的幂等由 seq 去重保护，重发不得重复启停捕获或重复 CreateProcess。
- `RemoteFull` 下 `app_input` 一律丢弃，避免双路注入（设计 §4.6）。
- **状态**：类型与编解码已实现并有 12 项测试；bridge 路由因并发 D10 工作暂缓，未接入前这些消息会被 bridge 当作未知类型忽略。
