# launcher 主窗口白屏（未解决，待专项）

**状态**：已确认存在、已定位到边界、**尚未修复**。发现于 2026-12-07 做 F17 点击实机
验证时（用户反馈「我看到的应用是空白的，没有内容」）。

## 现象

- `kvm-launcher.exe` 启动后，主窗口（480×620，标题 `Longrel`）内容区纯白，无任何 DOM 渲染。
- 进程存活、窗口响应正常（`Responding=True`），CPU 近 0（等待态，不是死循环）。

## 已确认的事实（逐条有证据）

| 事实 | 证据 |
|---|---|
| WebView 已挂到窗口上 | `EnumChildWindows` 得到 `WRY_WEBVIEW 480×620`、`Chrome_WidgetWin_0/1`、`Intermediate D3D Window` |
| WebView2 环境起来了 | 有 `msedgewebview2.exe --embedded-browser-webview=1` 子进程（父进程即 launcher） |
| 但**没有 renderer 子进程** | 同一时间其他应用的 WebView2 都有 `--type=renderer`，我们这份没有 |
| 页面从未导航 | CDP `/json` 里该页面 `url=""`、`title=""`（即 `about:blank`）；WebView2 日志（`--enable-logging --v=1`）里没有任何导航记录 |
| **`.setup()` 从未执行** | 在 `main` 开头与 `setup` 首行各写一条落盘标记，只出现 `pre-builder` |
| `cfg!(dev) == false` | 落盘标记 `pre-builder dev=false`（用 `--features tauri/custom-protocol` 构建） |
| 资源确实嵌入了 | `target/debug/build/kvm-launcher/*/out/tauri-codegen-assets/` 里 3 个文件（index/app-panel/tokens.css）内容齐全 |

Tauri 源码（`tauri-2.13.0/src/app.rs:1531`）里 `setup` 是在事件循环的
`RuntimeRunEvent::Ready` 里调用的。所以结论是：**事件循环从未到达 Ready**，
卡在窗口/WebView 创建阶段。

## 已排除

- 不是 dev 模式缺 devUrl（`cfg!(dev)=false` 仍然白）。
- 不是资源没嵌进去（3 个文件都在、大小合理）。
- 不是 WebView2 缓存损坏（把 `com.longrel.launcher\EBWebView` 改名重建后依旧）。
- 不是 GPU/驱动注入（`--disable-gpu --disable-gpu-compositing` 依旧）。
- 不是本次 F17/F7 改动引入（G8 时期的旧构建同样白屏）。
- 不是 codegen 读写缓存损坏（`target/debug/build/kvm-launcher` 目录 ACL 坏掉导致
  `failed to write asset ... 拒绝访问 (os error 5)`，清理重建后编译恢复，但白屏依旧）。
- 不是缺少 `withGlobalTauri`（前端用的是 `window.__TAURI_INTERNALS__.invoke`，v2 恒注入）。

## 排查过程中踩到的两个环境坑（会伪装成"产品 bug"）

1. **运行中的 exe 会锁住构建产物**：不先 `Stop-Process` 就 `cargo build`，会得到
   `拒绝访问 (os error 5)`，看起来像 codegen 坏了。
2. **`TaskStop` 只结束 shell，不结束 GUI 子进程**：会留下陈旧窗口，让人误判"新构建
   还是白屏"。判断前务必 `Get-Process kvm-launcher | Stop-Process` 核对。

## 下一步建议（需要交互式调试器）

1. 用 WinDbg / Visual Studio attach 到卡住的进程，抓主线程栈，看阻塞在
   `CreateCoreWebView2Controller` 还是 `wait_for_async_operation`。
2. 对照实验：用 `cargo create-tauri-app` 生成一个同版本最小应用，在本机跑；若最小
   应用也白屏 → 环境/运行时问题；若正常 → 逐项对比 `tauri.conf.json`（本项目的
   `bundle`/`updater` 插件是差异点，可先注释 updater 插件试）。
3. 优先怀疑点：`tauri-plugin-updater` 初始化、`WebviewWindowBuilder` 的
   `inner_size/resizable` 组合、以及 window `label` 缺省。

## 影响

- 所有「点击路径」验收（F11 面板、F7 画面显示）都无法在真机上完成。
- 已发布的 v0.1.1 MSI 安装后大概率也是白屏——**这一点必须先告知用户**，
  在修复前不应宣传 UI 可用。

## 2026-12-07 更新：启动方式本身会造出白屏

复查时发现一个必须先控制掉的变量：**从 agent 的沙箱 shell 启动启动器
（Start-Process），主窗口就是 about:blank 纯白**（CDP 里 url 为空、页面目标
不响应 Runtime.evaluate）；同一份二进制改从资源管理器启动，则正常渲染设置页。

- 证据：同一构建、同一 WebView2 用户数据目录，两种启动方式一次白一次正常，
  重复 3 次一致；清空/改名 EBWebView 后仍然只受启动方式影响。
- 结论：白屏至少有两个来源，一个是产品问题，一个是**启动环境**问题。
  以后复现白屏必须写明启动方式；真机验收一律用资源管理器启动（等价双击）。
- 另一个相关坑：PrintWindow 对 WebView2（DirectComposition）只返回纯白图，
  判断"是否白屏"必须 BitBlt 屏幕 DC，不能用 PrintWindow。
