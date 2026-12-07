# F7：B 端渲染（画面到显示）实现说明

阶段 F 的第十三～十四批把「采集端 → bridge → 渲染端」的数据通路打通，但帧到 bridge
就只做计数。本批（F7）补齐最后一段：**帧真正落到 B 端屏幕上**。

## 1. 三层端口，方向不能混

| 端口 | 方向 | 用途 |
|---|---|---|
| 38117 | B ↔ A（JSON-lines） | 控制：握手、挂载、窗口清单、诊断 |
| 38118 | 采集端 → bridge | 上行帧：WGC 采集进程推原始 BGRA |
| 38119 | bridge → 渲染端 | 下行帧：bridge 广播给 B 机 |

为什么必须分开上下行：bridge 是唯一知道「当前挂载哪个窗口」的一侧，由它做窗口准入再
广播，渲染端就不可能看到未挂载窗口的画面。若让采集端直连渲染端，A 机内网的采集进程
与 B 机的连接关系会纠缠不清，而且窗口准入判定要复制一份到采集端。

默认都只绑回环；跨机必须显式开 `--frame-lan` / `--render-lan`，对端准入仍是「本机或私网」，
公网来源一律拒绝（帧通道当前无鉴权）。

## 2. bridge 内部：FrameHub 广播

`appstream/src/frame_hub.rs`：

- `FrameHub::publish(header, payload)`：像素装进 `Arc<Vec<u8>>`，每个订阅者只增引用计数。
  一帧 14 MB，若每个渲染端各持一份，两个客户端就是 28 MB/帧。
- 每个订阅者是**单槽**：槽位里已有未取走的帧时，新帧覆盖旧的并计 `dropped_stale`。
  排队会让延迟越堆越长；远程应用要的是「当前画面」，不是「错过的每一帧」。
- 订阅者上限 `MAX_SUBSCRIBERS = 4`，超出直接关连接（无鉴权通道不能任人连）。
- 不做准入判断：是否属于挂载窗口由 `FrameSession` 决定，`publish` 只分发已放行的帧。

`appstream/src/frame_channel.rs::serve_render_channel`：accept → 准入 → 每连接一个线程 →
订阅 hub → `poll(500ms)` 取帧 → `send_frame` 写出。写失败即断连并自动退订。

## 3. 编码与渲染端：采集端 JPEG → 收帧透传

`appstream/src/frame_view.rs`。**必须压缩**：2560×1392 BGRA 单帧约 14 MB，60 fps 是
840 MB/s，原始 BGRA 跨机推不动，canvas 每帧重建 ImageData 也扛不住。当前编码在采集端
（`frame_publisher.rs::JpegCodec`，帧头 `PayloadCodec::Jpeg` + `LRMJ` 魔数）降到 1280 宽 +
JPEG(q70)，bridge 透传、渲染端不再编，约 56 KB/帧。

- `downscale_bgra`：最近邻 + BGRA→RGB，源比目标窄时不放大。长度/尺寸不自洽直接拒绝。
- `encode_jpeg`：`jpeg-encoder` 0.6（纯 Rust、无 C 依赖、1.84 可用；0.7 需 1.89+）。
- `FrameView::next(after_seq, timeout)`：只在有**更新**的帧时返回，同一 seq 不重复投递。
- 断线自动重连（1s 退避），读超时 500ms 用于周期性检查停止标志。

## 4. launcher 与 UI

命令：`app_frame_open` / `app_frame_close` / `app_frame_status` / `app_frame_next`。

`app_frame_next` 是 `#[tauri::command(async)]`（等帧会阻塞到 timeout，放主线程会卡窗口），
返回 `tauri::ipc::Response`（二进制 Raw）。字节布局：`seq(8) + 宽(4) + 高(4) + JPEG`，
空数组表示「这段时间没有新帧」，不是错误。

`ui-product/app-panel.html`：挂载成功后自动开始接收，`pump()` 循环取帧 →
`createImageBitmap(blob)` → 画到 canvas；显示尺寸、fps、当前帧号；取消挂载时停止。

## 5. 验证

- 纯逻辑单测：`frame_hub` 11 项（含慢消费者只拿最新帧、退订、上限、不补发历史帧）、
  `frame_view` 13 项（RGB 顺序、不放大、长度不自洽拒绝、JPEG SOI/EOI、不重复投递、
  坏帧不污染管线）。
- 三条 TCP 端到端：`bridge/tests/render_stream.rs` 3 项（挂载窗口的帧到渲染端、
  非挂载窗口的帧不进下行、无渲染端时只计数不报错、下行关闭不阻止挂载）。
- 真机：真实 bridge（`--features app-windows`）+ 真实 WGC 采集（Chrome 2560×1392）+
  `frame_view_probe`，得到 seq=1、1280×696、JPEG 56 KB 的真实画面（人工核验内容可读、
  无 B/R 通道错位）；`app_stats` 三处计数一致：`frame.accepted=1`、
  `render.published=1`、`render.delivered=1`、`subscribers=1`。

## 6. 边界与状态（按当前代码核实；标注"已实现"的不再是边界）

- **UI 点击路径未在真机点过**：canvas 出画依赖 Tauri 二进制响应 → `ArrayBuffer`，
  类型链已核对（`InvokeResponseBody::Raw`），并做了 ArrayBuffer/视图/数组三种形态的
  兼容兜底，但「点挂载 → 看见画面」没有实机点按记录。
- 采集端只在窗口内容变化时出帧（WGC 语义），静止窗口只会推 1 帧，不是丢帧。
- **JPEG 压缩编码已实现（288aa3d）**：采集端 `frame_publisher.rs::JpegCodec`（168–205 行，
  `EncodeConfig` 默认 1280/q70，帧头写 `PayloadCodec::Jpeg` + `LRMJ` 魔数）编码，bridge
  透传，渲染端 `frame_view.rs::to_render_frame`（224 行起）按 `Jpeg` 直接透传、不再编码；
  `RawBgraCodec` 仅作兼容/测试直通。实测 1446×910 单帧 62 KB、采集端编码约 10 ms。
- **WGC 帧池 resize 已实现（fc65b92 引入，288aa3d 修正拖拽限速）**：
  `wgc_publisher.rs::ResizeCtl::sync_size`（65–176 行，`Recreate` 在 151–156 行）在
  `PublisherSink::deliver`（191–205 行）每帧用 `window_framing(hwnd)` 实测窗口尺寸，
  与池尺寸相差 >1px 即触发；尺寸连续两次相同（用户停手）或距上次重建 ≥200ms（拖拽中）
  才重建，重建/冷却帧丢弃。不能用帧尺寸判断变化——WGC 的 surface 恒等于池尺寸。
  跨机两机联调仍未跑；38119 的 MSI 防火墙规则已加（`installer/Longrel.wxs`）。

## 2026-12-07 补充：帧率被发布端节拍量化

用户报「帧率没优化」，实测拆成两层：

1. **构建档位**：debug 下「降采样 + JPEG 编码」135 ms/帧（release 9.6 ms），
   30 fps 目标只能跑 5.7。workspace 给 `[profile.dev] opt-level=1`、
   `jpeg-encoder` 单独 opt-level=3 后降到 13.45 ms，debug 也能跑满 30。
2. **发布端节拍**（真因）：`publish_frames` 原来是「离上一帧不足 min_interval 就丢
   这一帧」。丢一帧后要再等下一帧才够间隔，速率被量化成 1/3——60Hz 源稳定出
   55 帧/秒，目标 30 fps 实跑 18.3（2 秒收到 109、发出 37、限速丢 72）。
   改成「等到节拍再发、睡醒补吸队列只发最新」，并且节拍以**发送开始时刻**计时
   （原来是编码完成后计时，编码耗时叠在间隔上 ⇒ 33+10 ms ⇒ 23 fps）。

实测（60Hz 动画窗口，8 秒，`examples/fps_probe`）：debug 29.5 fps / release 29.6 fps，
均帧 36 KB；发布端 `[pub]` 日志「收到 = 发出、限速丢 = 0」。30 fps 是
`CAPTURE_FPS_CAP` 的设计上限，不是当前瓶颈。

排障入口：`LONGREL_PUB_STATS=1` 每 2 秒打印「收到/发出/限速丢/积压丢/均帧」。

## 2026-12-07 补充：165Hz 显示器下的 55fps 天花板

用户确认显示器为 2560×1440 / 165Hz，但实测始终 53~55fps。逐层拆开后有三层原因：

1. **代码硬上限**：`bridge/src/local_capture.rs` 把 `monitor_hz` 与
   `CAPTURE_FPS_CAP` 都写死 60。改为用 `MonitorFromWindow` + `GetMonitorInfoW` +
   `EnumDisplaySettingsW(ENUM_CURRENT_SETTINGS)` 按窗口所在显示器实测刷新率，
   配置上限放宽到 240（`min(刷新率, 上限)` 才是目标帧率）。探测失败回退 60。
2. **WGC 帧池容量**：旧策略按 `fps × buffer_seconds` 算容量，60×2=120 时
   `CreateFreeThreaded` 直接 `E_INVALIDARG`，165×1 更会崩。改成钳在
   `MAX_FRAME_POOL_FRAMES=8`（回调内同步拷纹理，8 帧足够）。
3. **WGC 默认 16ms 最小更新间隔**（真因，Windows 11 24H2+）：距上一帧不足
   16ms 的合成帧被系统丢掉。165Hz 一拍 6.06ms，16ms 后的第一拍是 18.18ms
   （3 个刷新周期），所以任何源都被量化成 165/3 = **55fps**。
   `build_frame_pool_and_session` 里调用
   `session.SetMinUpdateInterval(TimeSpan { duration: 10_000 })`（1ms）解除；
   老系统没有 `IGraphicsCaptureSession5` 接口时忽略错误。

顺带把 `FrameReader` 的 staging 纹理与 immediate context 改成按尺寸复用：
旧实现每帧 `CreateTexture2D` 一张数 MB 纹理，现在读帧平均 0.86~0.89ms，
不再是采集端瓶颈。

实测（`fps_probe` 8 秒，165Hz 屏，release）：
- 原生高频重绘源（`examples/high_freq_source`，WM_PAINT 约 605/s）：
  **1179 帧 / 8s = 147.3 fps**，平均单帧 15KB。
- 浏览器 CSS 动画源（`out/fps-anim.html`）：**953 帧 / 8s = 119.1 fps**，
  平均单帧 32KB。修复前两者都是 53~55fps。
- bridge 日志：`目标=165fps 帧池=8`、`限速丢=0 编码丢=0`；
  源 600fps 时积压丢约 100 帧是"丢旧保新"的正常行为。

排障入口补充：`LONGREL_WGC_STATS=1` 每 120 帧打印一次读帧平均耗时，用来区分
「WGC 给的帧少」与「回调处理太慢」；`LONGREL_CAPTURE_FPS_CAP` 可临时压上限。

## 真实窗口外围的框：关掉 WGC 黄框 + 自绘可配置色框

用户说的"映射框颜色"指的是**套在真实被采集窗口外围**那圈线（色弱/色盲用户
靠它一眼认出哪个窗口被映射了），不是画面内部的框，也不是面板预览的框。
之前几轮一直改 `frame_view::draw_border_rgb`（画进 JPEG 画面里的框），方向就错了。

根因：WGC 默认在 `GraphicsCaptureSession` 上开 `IsBorderRequired`，Windows 会在
被采集窗口外围画一圈**系统黄框**做隐私提示，颜色不可配。设计文档
`APP-MAPPING-DESIGN.md` §8 早写了正确做法 `IsBorderRequired=false`，但实现时漏了。

修法两步：

1. `appstream/src/wgc_native.rs` 建 session 后调 `SetIsBorderRequired(false)`，
   关掉系统黄框（无 capability 的普通 Win32 进程上系统可能忽略，需真机确认）。
2. `bridge/src/window_highlight.rs` 新建透明置顶窗口，矩形用
   `DwmGetWindowAttribute(DWMWA_EXTENDED_FRAME_BOUNDS)` 跟随目标窗口，80ms 轮询；
   用 `UpdateLayeredWindow` + 32bpp DIB 逐像素 alpha 画 4px 边框（边框 alpha=255、
   内部 alpha=0），颜色与画面框共用同一个 `Arc<AtomicU32>`，改色下一轮 tick 生效。

踩过的坑：分层窗口两种更新方式互斥——先调 `SetLayeredWindowAttributes(LWA_ALPHA)`
会让 `UpdateLayeredWindow` 的 per-pixel alpha 失效（整块盖住目标窗口）。只能二选一。

生命周期：挂在 `LocalCapture::begin` 成功后启动，`end`/`shutdown` 时随采集一起停；
窗口关闭/最小化时框自动隐藏，窗口回来再出现。

实测（165Hz 屏，挂载 WorkBuddy 窗口）：
- 设红 `#ff0000`：顶边 y=587..590 与左边 x=25..28 均为纯 `(255,0,0)`，内部像素不变；
  窗口外侧 y=580..586 / x=20..24 无黄线 ⇒ 系统黄框已消失。
- 挂载中改成绿 `#00ff00`：同一位置变 `(0,255,0)`，无需重挂。
排障入口：`LONGREL_HL_DIAG=1` 打印框矩形、颜色、`UpdateLayeredWindow` 结果。
