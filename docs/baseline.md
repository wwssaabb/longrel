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
- 验证：`sccache --show-stats` 输出非空。
- **状态：已禁用**（见更新 3）——sccache 0.20.1 对 rustc 1.84 返回 exit code 5，`.cargo/config.toml` 中的 `rustc-wrapper` 已注释掉，待兼容版本再恢复。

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

### 更新 3（MSVC 已安装，2026-12-05 05:xx）

**环境突破（本轮全部已验证）**：
1. **MSVC 工具链已装好**：用户以管理员 PowerShell 执行 `setup.exe modify ... --channelId VisualStudio.17.Release --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended --passive --norestart` 成功。验证：`cl.exe`/`link.exe`/`nmake.exe` 位于 `C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Tools\MSVC\14.44.35207`，Windows SDK `10.0.26100.0`，`vcvars64.bat` 存在。
   - **GUI Installer 白屏的教训**：白屏只是 WPF 界面渲染卡住，安装引擎在后台正常（日志显示 manifest 下载成功、exit 0）。绕开 GUI 用命令行 `setup.exe modify` 即可。关键参数：`--channelId VisualStudio.17.Release` 必填，`--wait` 不能传给 setup.exe（只 bootstrapper 支持，传了报 exit 87）。
2. **WinHTTP 代理已配置**：`netsh winhttp set proxy 127.0.0.1:7897`（需管理员），VS Installer 与 vcpkg 下载走此通道。注意终端环境变量代理是 56483（连微软返回 502），系统 IE 代理 7897 才可用。
3. **LLVM 23.1.7 已装**（winget `LLVM.LLVM`）：提供 `C:\Program Files\LLVM\bin\libclang.dll`，解决 bindgen 的 `LIBCLANG_PATH` 缺失。
4. **sccache 已禁用**：sccache 0.20.1 作为 rustc-wrapper 时对 rustc 1.84 返回 exit code 5（大量 crate 编译失败）。已在 `.cargo/config.toml` 注释掉 `rustc-wrapper`，改用原生 MSVC 编译。**待办**：升级 sccache 或确认兼容版本后恢复。
5. **opus 1.6.1 已手动编译安装**：vcpkg 工具因 VS 实例检测问题无法使用（它检查 Community 路径而非 BuildTools），改为直接用 CMake + MSVC 编译 opus 源码（禁用 intrinsics 以避开 `intsafe.h` 问题），产物置于 `C:\vcpkg\installed\x64-windows-static\lib\opus.lib`（1.1MB）+ include 头文件。RustDesk 的 `magnum-opus` 已能找到它。

**编译进展**：RustDesk 从最初的链接器错误，已推进到 `scrap` crate 阶段（大量依赖 crate 编译通过）。

| 任务 | 状态 | 当前阻塞 |
|---|---|---|
| A6 编译 RustDesk | ⏳ 推进中 | 剩 `scrap` 需要 `libvpx` + `libyuv` 静态库（vcpkg 期望路径 `C:\vcpkg\installed\x64-windows-static`）。libvpx 只有 configure 脚本（需 MSYS2），libyuv 源码在 googlesource（502 拦截），继续需引入更多工具链。 |
| A7 编译 Deskflow | ⏳ 推进中 | CMake 用 MSVC 配置成功；缺 Qt6 ≥ 6.7.0 开发包（winget 无此 SDK，需 Qt 账号安装）。 |

**编译命令模板**（A6，在 PowerShell 中设置 MSVC 环境后执行）：
```powershell
$msvc = "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Tools\MSVC\14.44.35207"
$sdk = "C:\Program Files (x86)\Windows Kits\10"; $sdkver = "10.0.26100.0"
$env:PATH = "C:\Users\long\.cargo\bin;$msvc\bin\Hostx64\x64;$sdk\bin\$sdkver\x64;C:\Program Files\LLVM\bin;$env:PATH"
$env:INCLUDE = "$msvc\include;$sdk\include\$sdkver\ucrt;$sdk\include\$sdkver\um;$sdk\include\$sdkver\winrt;$sdk\include\$sdkver\cppwinrt"
$env:LIB = "$msvc\lib\x64;$sdk\Lib\$sdkver\ucrt\x64;$sdk\Lib\$sdkver\um\x64"
$env:LIBCLANG_PATH = "C:\Program Files\LLVM\bin"
$env:VCPKG_ROOT = "C:\vcpkg"
cd C:\workspace\default\remote-desktop-kvm\vendor\rustdesk
cargo build --release --bin rustdesk
```
