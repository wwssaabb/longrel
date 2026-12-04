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

## Wave 0 编译状态（2026-12-05）

### 更新 2（代理就绪后重试）

- **网络阻塞已解除**：配置 git URL 重写后，`chromium.googlesource.com/webm/libwebm` 依赖已通过 GitHub 镜像 `webmproject/libwebm` 成功拉取。配置（全局 git config）：
  ```
  git config --global url."https://github.com/webmproject/libwebm".insteadOf "https://chromium.googlesource.com/webm/libwebm"
  ```
  注意：`webmproject/libwebm` 与 googlesource 的 commit hash 体系不同，镜像仅用于绕过网络封锁，若编译期出现 API 不匹配需重新评估。
- **编译推进到链接阶段**，但暴露共同根因：**本机无 MSVC 链接器**。`link.exe` 实际调用到 GNU coreutils 的 `/usr/bin/link`，报 `extra operand` 错误。A6 与 A7 现为同一阻塞。

| 任务 | 状态 | 阻塞原因（最新） |
|---|---|---|
| A6 编译 RustDesk | ❌ 阻塞 | 网络已解决；现缺 MSVC `link.exe`（调用到 GNU link）。需管理员提权安装 VS BuildTools 2022（VCTools workload + Windows SDK）。 |
| A7 编译 Deskflow | ❌ 阻塞 | 同 A6：缺 MSVC 工具链（`cl.exe`/`nmake`/Windows SDK）。winget 静默安装退出码 1602，无管理员权限无法完成。 |

**解除阻塞的方法（需用户在管理员 PowerShell 执行，或图形界面安装）**：
```powershell
winget install --id Microsoft.VisualStudio.2022.BuildTools -e --accept-source-agreements --accept-package-agreements
# 安装后在「Visual Studio Installer → 修改」勾选：
#   - C++ 生成工具 (MSVC v143)
#   - Windows 11 SDK
```
安装完成后重开终端使 PATH 生效，再重跑 A6/A7。
