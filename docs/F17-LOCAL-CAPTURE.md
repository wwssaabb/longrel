# F17：把「挂载」接到本机采集

## 为什么要有这一步

F7 打通了「帧能到 B 端并且能画出来」，但采起来源是人工跑的验收工具
（`cargo run --example wgc_publish`）。也就是说：**点挂载之后，画面不会自己出现**，
必须有人在 A 机上另起一个进程推帧。F17 把这个洞补上。

关键事实：`app_list` 枚举的是**本机**窗口，所以被挂载的窗口就在 bridge 所在的这台
机器上。因此「挂载成功 → 起采集」应该发生在 bridge 进程内部，而不是控制端。

## 设计

```
控制端（B）            bridge（A，窗口所在机器）                   渲染端（B）
  app_attach  ──────▶  ① FrameSession 登记准入
                       ② LocalCapture::begin(window)
                          └─ 采集线程: WGC → 编码 → 推 127.0.0.1:38118
                       ③ 回 app_ack
                                    ↓ 38118 准入 → FrameHub
                                                             ──▶ 38119 ──▶ canvas
```

### 为什么走本机回环 TCP，而不是直接把帧塞进 hub

编码与推流在 `frame_publisher` 里只有一份实现。直连 hub 等于把「编码」拆成两条代码
路径，测试面立刻翻倍。回环复制的代价在压缩编码接上后可以忽略（14 MB/帧 → 约
56 KB/帧）；而多渲染端场景下，bridge 只需转发已编码字节，不必为每个渲染端重量编码。

### COM 纪律（踩过的坑）

`CapturePublisher` 必须在 `start()` 的**同一线程**里 drop，因为 COM 的初始化计数是
线程局部量，跨线程释放会把计数还错线程。所以每个挂载独占一个线程：

```
thread: wgc_publisher::start(..) → 报告结果 → 阻塞 recv(停止信号) → drop(publisher)
```

`begin()` 等第一结果后才返回，因此采集失败能同步上抛，而不是「过一会儿才发现黑屏」。

### fail-closed：先落地 effect，再回 ack

改造前是「先回 ack / 再执行 effect」。采集起不来也已经 ack 了，控制端会显示「已挂载」
却永远黑屏——这是最坏的假成功。现在的顺序：

1. `FrameSession::attach`（准入登记）
2. `LocalCapture::begin`（真起采集）
3. 成功 → 回 `app_ack`；失败 → **回滚**准入登记 + 回 `app_error{reason}`

## 开关

| 场景 | 命令 | 行为 |
|---|---|---|
| 默认（1.84 纯逻辑 / 无采集部署） | `cargo build -p kvm-bridge` | 用占位实现，`available()==false`，挂载流程与 F7 完全一致 |
| 生产 / 本地验收 | `cargo +stable build -p kvm-bridge --features app-windows,local-capture` | 挂载即采集 |

`local-capture` 依赖 `app-windows`（同一条 stable 工具链）。用独立 feature 而不是
直接挂在 `app-windows` 上，是为了让默认测试矩阵与非采集部署保持纯逻辑、可离线跑。

启动日志会明确说自己是哪一种：

```
bridge: 本机采集已启用（挂载成功即开始抓帧）
bridge: 本机采集未编译（画面需外部采集端推 38118）
```

## 诊断字段

`app_stats` 增加 `capture` 段：

```json
"capture": { "available": true, "window": 28118222 }
```

`window` 有值表示采集线程正在跑；取消挂载后变回 `null`。

## 真机验证（2026-12-07）

| 检查 | 结果 |
|---|---|
| 挂载真实窗口（WorkBuddy 28118222） | `app_ack`；3 秒内 `accepted=92`（约 30 fps）、`dropped=0` |
| 采集状态 | `capture.available=true`、`capture.window=28118222` |
| 下行真出画 | probe 收到 seq=179/180，1280×696 JPEG 63 KB；人工核验画面颜色正常 |
| 取消挂载 | `capture.window=null`，计数冻结（挂载中 337 → 356 后不再增长） |
| 坏窗口挂载 | `app_error`「窗口 999999 不存在或尺寸为 0」，`mounted` 保持 `null` |
| 同一帧率下无堆积 | `published` 与 `accepted` 一致，`dropped_stale=0`（有渲染端订阅时才会计） |

测试：默认 1.84 —— `kvm-appstream` 164、`kvm-bridge` lib 28 + 集成 26/3/5；
stable + `local-capture` —— lib 32 全过。

## 未做 / 已知边界

1. **launcher 点击路径仍未实机点过**：受阻于一个**先于本次改动存在**的缺陷——launcher
   主窗口白屏（详见 `docs/LAUNCHER-BLANK-WINDOW.md`）。服务端这一半已经确证。
2. 窗口被用户关掉时采集线程不会主动收尾（WGC 会话自然结束，`end()` 时再回收）。
3. 采集失败只回报原因，不做自动重试。
4. 跨机（A/B 两台真机）未联调。
