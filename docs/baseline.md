RUSTDESK_BIN=rustdesk
# 延迟基线与测量记录

## 延迟测量方法
1. 被控端窗口播放 60fps 秒表画面（本机生成，不联网）
2. 控制端用 OBS 或手机 120fps 录像，同时拍到秒表和本地鼠标点击瞬间
3. 逐帧数：点击发生帧 → 被控端画面变化帧，取 20 次中位数
4. 记录单位 ms，目标：阶段 B 结束 ≤ 50ms，阶段 C 结束 ≤ 30ms

## 分段延迟拆解（软件侧，用于定位瓶颈）
1. 抓屏延迟：DXGI Desktop Duplication 取帧耗时
2. 编码延迟：hwcodec 编码单帧耗时（硬件编码应 < 3ms）
3. 传输延迟：局域网 RTT（ping 目标机，20 次取中位数）
4. 解码渲染延迟：控制端解码 + 呈现耗时
5. 输入注入延迟：SendInput 调用到目标窗口响应
- 记录方式：RustDesk QoS 统计面板 + 抓包 RTT
- 录像数帧法（120fps，单帧 8.3ms，误差占 30ms 目标约 27%）仅用于端到端交叉验证，
  不作为「优化是否生效」的唯一依据

## 构建入口说明（A5）
- 实际 `Cargo.toml` 的 `[[bin]]` 只有 `naming` / `service` 两个辅助程序；
- 主程序由 `default-run = "rustdesk"` + `src/main.rs` 隐式定义，故标记 `$RUSTDESK_BIN=rustdesk`。
- RustDesk 版本 1.5.3，`rust-version = 1.75`，与工具链 1.84 兼容。

## 编译缓存
- 已安装 sccache 0.20.1（winget 独立二进制，避免 rustc 1.84 与新版 cargo install 的版本冲突）。
- 配置：`.cargo/config.toml` 设置 `rustc-wrapper = "sccache"`。
- 验证：`sccache --show-stats` 输出非空。
