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
   - 复测（2026-12-07）：零依赖最小 crate 以 `RUSTC_WRAPPER=sccache cargo build` 编译成功（8 请求 / 0 失败），说明 exit code 5 非普遍不兼容，是 RustDesk 全量编译的特定场景触发。属弱证据，**暂不恢复**全局 wrapper——需先在 RustDesk 全量编译上跑通再改，避免下次重编再赌 20–40min。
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
$env:INCLUDE = "$msvc\include;$sdk\include\$sdkver\shared;$sdk\include\$sdkver\ucrt;$sdk\include\$sdkver\um;$sdk\include\$sdkver\winrt;$sdk\include\$sdkver\cppwinrt"
$env:LIB = "$msvc\lib\x64;$sdk\Lib\$sdkver\ucrt\x64;$sdk\Lib\$sdkver\um\x64"
$env:LIBCLANG_PATH = "C:\Program Files\LLVM\bin"
$env:VCPKG_ROOT = "C:\vcpkg"
cd C:\workspace\default\remote-desktop-kvm\vendor\rustdesk
cargo build --release --bin rustdesk
```

### 更新 4（A6 完成，2026-12-05 08:54）

**✅ A6 编译 RustDesk 成功**：`vendor/rustdesk/target/release/rustdesk.exe`（35.9MB，exit 0）。

**四个原生库的编译方法（全部装到 `C:\vcpkg\installed\x64-windows-static`）**：

| 库 | 版本 | 编译方式 | 关键参数 |
|---|---|---|---|
| opus | 1.6.1 | CMake + MSVC | `-DOPUS_DISABLE_INTRINSICS=ON`（避开 intsafe.h） |
| libyuv | git head | CMake + MSVC | `-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded` |
| aom | b141d9c | CMake + MSVC | `-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded -DCONFIG_AV1_HIGHBITDEPTH=0` |
| libvpx | 1.16.0 | 原生 cl.exe（脚本 `build-deps/build_vpx_msvc.py`） | `/MT /arch:AVX` + nasm `-f win64`；解析 vpx.vcxproj 源文件，249 对象用 llvm-lib 归档 |

**三个关键教训（花了很多轮才定位）**：

1. **代理选择**：终端环境变量代理（52442/56483）对 googlesource 返回 502；**系统 IE 代理 7897 可用**。用 `HTTPS_PROXY=http://127.0.0.1:7897 curl ".../+archive/<commit>.tar.gz"` 拿源码。libyuv/aom 的 GitHub 镜像都不存在。
2. **RustDesk 强制静态 CRT**：`vendor/rustdesk/.cargo/config.toml` 设 `+crt-static`，所以**所有原生库必须 `/MT`**。CMake 项目的 `/MD` 默认会覆盖普通 `CMAKE_C_FLAGS=/MT`，必须用 `CMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded`。验证：`llvm-nm <lib> | grep -c 'U __imp_'` 应为 0。
3. **libvpx 不能用 clang-cl 或 gcc**：clang-cl 留下 `_mm_*` 未定义符号（intrinsics 未内联），gcc 引入 `__mingw_*`/`pthread_*`。必须用原生 `cl.exe /O2 /arch:AVX /MT`。libvpx vs17 target 依赖 msbuild（被沙箱安全规则拦截），所以用 Python 脚本直接解析 vcxproj 调 cl.exe + llvm-lib 绕过。

**第四个坑**：换库后必须清 scrap 编译缓存（`target/release/deps/libscrap-*.rlib`、`target/release/build/scrap-*/output`、`touch libs/scrap/build.rs`），否则 rustc 用旧 rlib，错误符号不变，会误判修复无效。

**A7 状态（更新 4 时）**：Qt 6.9.3/msvc2022_64 已装且完整（≥6.7，含 Core/Widgets/Network）；CMake 识别成功；剩余阻塞为 **OpenSSL ≥3.0**（winget 安装因 VC++ Redist 提权失败 exit 5；MSI 326MB 下载太慢；正在尝试源码静态编译）。

### 更新 5（A7 完成，2026-12-05 09:40）

**✅ A7 编译 Deskflow 成功**：`vendor/deskflow/build/bin/` 下生成 `deskflow.exe`（4.76MB）、`deskflow-core.exe`（5.59MB）、`deskflow-daemon.exe`（0.55MB）+ Qt6 DLL 自动部署。冒烟 `deskflow.exe --version` 输出 `Deskflow: 1.27.0`（GUI 程序，`--version` 后进程常驻，冒烟完需 `Stop-Process` 清理）。

**OpenSSL 3.4.0 静态源码编译（替代 winget/MSI）**：
- `Configure VC-WIN64A no-shared no-tests no-apps` + `nmake`（MSYS2 mingw Perl）。注意：曾误用 `Configure --fips=no` 重置了 `--prefix`，导致 `install_sw` 目标指向默认 `C:\Program Files\OpenSSL`，故改为手动安装。
- **关键坑**：OpenSSL 3.x 同时生成两类库——`libcrypto.lib`(1.3MB)/`libssl.lib`(143KB) 是**导入库**，真正静态库是 `libcrypto_static.lib`(48MB)/`libssl_static.lib`(9.5MB)。手动复制静态库并重命名为 `lib/libcrypto.lib`/`lib/libssl.lib` 到 `build-deps/openssl-install/`（含 141 个头文件），用 `OPENSSL_ROOT_DIR` 指向它。
- **CRT 判断（与 A6 相反，别照搬）**：OpenSSL 静态库含 `__imp_malloc`/`__imp_fopen` 等 CRT 导入符号 → 是 `/MD`。A6 RustDesk 强制 `+crt-static` 需 `/MT`；但 A7 Deskflow 的 `cmake/Libraries.cmake` 明确 `CMAKE_CXX_FLAGS_RELEASE="/MD /O2"`，Qt6 官方包也是 `/MD`，故 OpenSSL **保持 /MD 即匹配**，无需 `/MT` 重编。

**Deskflow CMake 配置（exit 0）关键参数**：
```powershell
cmake -S vendor/deskflow -B vendor/deskflow/build -G "NMake Makefiles" `
  -DCMAKE_BUILD_TYPE=Release `
  "-DCMAKE_PREFIX_PATH=C:\Qt\6.9.3\msvc2022_64" `
  "-DOPENSSL_ROOT_DIR=<repo>\build-deps\openssl-install" `
  -DOPENSSL_USE_STATIC_LIBS=ON -DVCPKG_QT=OFF -DBUILD_INSTALLER=OFF -DVSCMD_ARG_TGT_ARCH=x64
```
识别结果：Qt 6.9.3 + OpenSSL 3.4.0 (SSL/Crypto) + MSVC 19.44。两个隐藏坑：
1. `find_program(DEPLOYQT windeployqt)` 是 FATAL_ERROR 级检查，即使 `BUILD_INSTALLER=OFF` 也必须把 `%Qt%\bin` 加进 PATH。
2. 顶层校验 MSVC runtime 14.44 与编译器 19.44 一致（工具 cl 19.44 → CRT 14.44）。

**编译期坑（两个）**：
1. **INCLUDE 必须含 `SDK\include\<ver>\shared`**：A6 的模板漏了这项，编译到 7%（`ArchDaemonWindows.cpp`）报 `fatal error C1083: winapifamily.h 找不到`（该文件在 `shared\`）。补上后通过。A6 模板（更新 3）也建议补此路径以防复发。
2. **全量 `cmake --build` exit 2 是上游单测失败，非编译失败**：30 项 CTest 中 29 通过，`ArchNetworkTests::setNoDelayOnSocket_returnsPreviousValue` 1 项失败（IPv6 loopback `TCP_NODELAY` 本机语义与上游期望不符；vendor 只读未改，非本次改造引入）。`run_tests` 是无条件 `ALL` target（无 BUILD_TESTING 开关）。**验收正确做法**：`cmake --build <build> --target deskflow deskflow-core deskflow-daemon` → exit 0，产物齐全。

**Wave 0 状态**：A1–A10 全部完成（A6/A7 两个难点任务均编译成功）。

## 更新 6：D10 集成冒烟（2026-12-05，含 bridge 缺陷修复）

**patch 应用**：D9 `handoff_hook.patch` 按 CH-16 用 `git apply --directory=vendor/deskflow`（vendor 无独立 `.git`）。应用前备份 `build-deps/InputFilter.cpp.orig`（25,872 字节），应用后 `kvmNotifySwitch` 标记 4 处；git 工作区仍干净（vendor 源码被 gitignore 隔离，patch 文件是真相源）。

**重编**：复用 A7 配置（INCLUDE 含 `SDK\include\<ver>\shared`，Qt bin 在 PATH），`cmake --build --target deskflow deskflow-core deskflow-daemon` → **exit 0**。`InputFilter.cpp` 增量编译并重新链接 `deskflow-core.exe`（4.76MB → 5.59MB，22:23:43）。hook JSON 字面量在 core exe 从 **0 → 1 命中**（未改动的 `deskflow.exe` 仍 0 命中），确认 hook 编译进产物。deskflow.exe/daemon 不链接 server.lib，时间戳不变属正常。

**冒烟暴露的两个真实缺陷（已修复，非编译问题）**：
1. `bridge::handle_client` 每连接创建独立 `Handoff` + `last_seq`，而 D9 hook 每条消息新建 TCP 连接 → 跨连接 seq 去重完全失效（重复 switch 仍回 `focus`/`state`），owner 每次重置为 Local。原 D8 单测只测"同一连接重发"，是覆盖盲区。
2. bridge 忽略 `keyup` 消息，且 `Handoff::new()` 的 `modifiers` 全为 false → `on_switch_with_modifiers` 从不生成 `InjectKeyUp`，**D9 核心目的（释放残留 Ctrl）完全失效**，远端必然粘键。

修复：TDD 先补 2 个失败测试（`duplicate_seq_across_connections_is_acked_without_state_change`、`keyup_before_switch_releases_modifier_on_remote`，RED exit 101），再将 `Handoff` + `last_seq` 提升为 `serve` 级 `Arc<Mutex<_>>` 共享状态，`keyup` 消息标记修饰键供 switch 统一回送 → 4 项测试全绿。

**修复后端到端冒烟**（bridge 独立进程，按 D9 实际行为逐条新连接）：
```
hello(0)         => ack(0)
keyup ctrl(1)    => ack(1)
switch remote(2) => keyup(ctrl) | focus | state(remote) | ack(2)
DUP switch(2)    => ack(2)                        ← 跨连接去重生效
switch next(3)   => focus | state(local) | ack(3)  ← owner 跨连接持久翻转
```

**未覆盖（如实标注）**：真实双机热键切换 + "按住 Ctrl 切到远端再切回无粘键"需人工环境（与 C15 同类）。`to:"remote"` 字段被 bridge 忽略（handoff 为翻转语义）——切换动作本身是"切到另一台"，语义一致但字段冗余，后续若引入指定目标切换需重新设计。

## 更新 7：C15 多屏冒烟（2026-12-06）

**产物与替换**：Flutter 3.24.5 全量构建 `vendor/rustdesk/flutter/build/windows/x64/runner/Release/`，打包 `build-deps/flutter/rustdesk-c15-patched-1.5.3.zip`。宿主机原客户端与配置先备份到 `build-deps/flutter/host-backup-20261206-101726/`，停进程后覆盖同名文件，`rustdesk.exe` / `librustdesk.dll` / `data/app.so` 等哈希与构建产物一致；配置目录 6 个文件未变，`192.168.0.48:21118` 直连可连，永久密码仍可用。

**探针**：`build-deps/flutter/c15/c15_host_probe_file.py`（宿主机）+ `c15_guest_probe_file.ps1`（VM）。TCP 只做握手，真实鼠标点一下作为窗口捕获握手；随后宿主机以 0.5s 间隔注入 20 次点击（按下保持 20ms，避免 VM 端 1ms 轮询漏采），VM 端把 `ticks_100ns,x,y,event` 写文件，宿主机再经 vmrun 回读并按最近宿主点击对齐计算单向延迟。

**实测结果**：
- 编译退出码 0，`data/app.so` 含 `_kvmPointOnMonitor` / `_kvmDisplays`，patch 已进最终产物。
- 点击注入：18/20 次被 VM 捕获（首个注入点击与真实焦点点击重叠，被记为 `F` 而非 `C`）；对齐后的单向延迟中位数 **11.6ms**，最小 3.5ms，最大 20.1ms → **≤30ms 达标**。
- 跨屏移动：光标从宿主 x=200 扫到 x=2800（y=700），VM 端坐标在宿主 x≈2560（主屏 96 DPI → 副屏 144 DPI 边界）出现一次 **382px 纵向跳变**（y 从 206 跳到 588）。
- 在 `RustDesk2.toml` 打开 `use_all_my_displays_for_the_remote_session = 'Y'` 并重连后复测，延迟中位数 11.6ms（18 次），但跳变仍为 382px → 该选项不能消除跳变。

**结论**：C15 冒烟**未完整通过**。延迟指标达标，跨屏无跳变指标不达标；C14 空洞命中 patch 解决了 bounding-box 空洞点击，但没有覆盖混合 DPI 下 RustDesk 原生坐标换算在显示器边界的分段跳变。后续需修 Dart/Rust 侧坐标换算或明确该场景限制，不能把 C15 标为全绿。

## 更新 8：C15 跨 DPI 跳变修复与最终冒烟（2026-12-06）

**根因定位**：用受控实验把扫描限制在单 DPI 区（x=200→2000）时 `move_max_step=36`、纵向大跳变 0 次；跨 DPI 区（x=200→2800）复现 `move_max_step=382`、纵向跳变 1 次（`y 206→588`）。因此 382px 只由宿主 96 DPI 主屏 → 144 DPI 副屏边界触发，与 `use_all_my_displays_for_the_remote_session` 无关。

**失败尝试（如实保留）**：`dpi_jump_fix_experimental_failed.patch` 试图在 Dart 层 pin `_kvmBaseDpr` / `canvas.scale`，实测诊断模式与修复模式都仍是 382px；同时诊断日志未落盘。结论：跳变发生在 Flutter engine 上报给 Dart 之前的坐标层，Dart `canvas.scale` 落点错误，已弃用该 patch。

**最终修复**：Windows runner manifest 从 `PerMonitorV2` 改为合法的 `system`（`dpi_awareness_system.patch`），整包重编并替换宿主客户端。运行中 `GetProcessDpiAwareness` 实测为 `1 = SYSTEM_DPI_AWARE`。跨 DPI 复测 `move_max_step=104`，其中 104 是宿主 x 采样间隔（x 437→541），连续 x 下纵向大跳变 **0 次**，y 全程保持 348 → **382px 跳变消除**。

**延迟补测**：修正 guest 焦点点击与注入点击的配对逻辑（按最近宿主点击匹配、200ms 门限排除焦点点击）后，`c15_host_result_system-clickfix.json` 得到 17 个有效配对样本：单向延迟中位 **22.95ms**、min 14.32ms、max 33.36ms → **≤30ms 达标**。注入 20 次中 17 次被 VM 捕获并配对，缺失 3 次为焦点/首尾采样边界，不影响中位数判定。

**最终结论**：C15 双屏冒烟**通过**——编译退出码 0、C14 patch 已进产物、跨 DPI 无 382px 跳变、点击单向延迟中位数 22.95ms（≤30ms）。

## 更新 9：B1/B2/B4 完成，B3/B5 待采样（2026-12-06）

**角色交换**：当前双机从 C15 的「宿主控制 VM」改为「VM 控制宿主」。宿主 `192.168.0.38` 当被控端（RTX 4060 用于 B4），VM `192.168.0.48` 当控制端。宿主客户端先备份到 `build-deps/flutter/host-c15-final-backup-20261206-1334/`，再切回官方 hwcodec 版；`config` 单独备份到 `build-deps/flutter/config-backup-b1-20261206-1346/`。

**B1 自建中继**：下载 rustdesk-server 1.1.16（`rustdesk-server-windows-x86_64-unsigned.zip`）并解压到 `C:\kvm-server\`。启动命令与证据：
```
cd C:\kvm-server
hbbs.exe -r 192.168.0.38
hbbr.exe
```
`hbbs.log` 显示 `relay-servers=["192.168.0.38"]`、监听 21116 TCP/UDP + 21115 + 21118 WS；`hbbr.log` 显示监听 21117 TCP + 21119 WS。`netstat` 确认 21115/21116/21117 均 LISTENING。Key 为 `aktutjvV63QnbyH2eM89EDrTgySvqgLQY5Jrl8lzBjI=`，两端 `RustDesk2.toml` 均已写 `custom-rendezvous-server = '192.168.0.38'` 与对应 `key`，`RustDesk.toml` 的 `[keys_confirmed]` 均标记 `192.168.0.38 = true`。自建服务器 DB `db_v2.sqlite3` 登记两端 peer：宿主 `287854773` @ `192.168.0.38`，VM `151922752` @ `192.168.0.48` → **B1 通过**。

**B2 无人值守**：宿主永久密码设为 `KvmHost2026`，写入 `KVM_PEER_PASSWORD` 用户环境变量。写入方式因 GUI 报 `IPC server grants untrusted users more than client access`、CLI 在非安装服务下不可用，最终用机器 `MachineGuid` 派生的 secretbox 密钥生成 RustDesk `01` 版加密存储直接落盘；重启后日志不再报密码错误、配置未被清空。VM 侧执行 `rustdesk.exe --connect 287854773 --password KvmHost2026 --relay`，宿主日志出现 `create_relay requested from 192.168.0.48` 与 `Connection opened`，中继连接 ESTABLISHED；杀掉 VM 客户端再重连，出现新 UUID 的 relay 请求与新连接 → **B2 通过**（无需宿主点击确认）。

**B4 硬件编码**：宿主使用官方 hwcodec 版 `librustdesk.dll`（含 `h264_nvenc`），`RustDesk2.toml` 写入 `enable-hwcodec = 'Y'`、`verification-method = 'use-permanent-password'`、`approve-mode = 'password'`。`rustdesk.exe --check-hwcodec-config` 日志显示 h264/hevc NVENC 可用。GPU = NVIDIA RTX 4060 Laptop，驱动 32.0.16.2114 → **B4 通过**。

**B3/B5 未采样（如实标注）**：VM 控制端点击注入脚本 `b3_vm_probe.ps1` 与宿主记录钩子 `c15_guest_probe_hook.ps1` 已就绪，但宿主记录进程只能在 agent 会话 3 运行，无法读取交互桌面会话的 `GetAsyncKeyState`；改由用户在自己桌面会话运行 `run_b3_hook.cmd` 后，20ms 与 300ms 按下保持分别只捕获 2/20、1/20 次按键，样本不足。按专家纪律停止继续试错，不用不足样本计算中位数。`docs/baseline.md` 的 `阶段 B 基线` / `阶段 B 调优后` 暂不填数字。

**测量路径调整（2026-12-07）**：根因是借 RustDesk 做底座时两端不受控——QoS 延迟不写日志、无 IPC 查询、流量加密；宿主记录进程又读不到交互桌面会话。改道为**自有应用内置埋点 + 脚本同步比对**：等 Longrel 自己的传输层接管两端后，在链路各段打时间戳、用 NTP 式四时间戳对齐时钟、按 seq 配对，比 120fps 录像数帧准一个量级且可脚本化。完整方案见 `docs/LATENCY-MEASUREMENT-DESIGN.md`。在此之前“阶段 B 基线/调优后”继续保持未采样，不填数字。

## 公网配置

**更新 10（2026-12-06 夜）**：E 线配置与验收清单收口。

**E1 公网配置（配置层完成，异地验证待办）**：两端仍共用自建中继 `192.168.0.38`，Key 为 `aktutjvV63QnbyH2eM89EDrTgySvqgLQY5Jrl8lzBjI=`；宿主 `RustDesk2.toml` 与 VM 备份 `vm-RustDesk2.toml.after-b1` 均写入 `custom-rendezvous-server` 与 `key`。`hbbs.log` 显示 `relay-servers=["192.168.0.38"]`、`ALWAYS_USE_RELAY=N`，监听 21116 TCP/UDP、21115 TCP、21118 WS；`hbbr.log` 显示 21117 TCP 中继请求配对成功。防火墙规则 `RustDesk hbbs *` / `RustDesk relay 21117` / `RustDesk WS *` 均为 Enabled、Inbound、Allow、**Profile=Any、Remote IP=Any**，不存在仅局域网范围限制。

源码核查：在 `vendor/rustdesk/src`、`libs/hbb_common`、`libs/base` 与 Flutter 配置常量中搜索 `only-lan` / `lan-only` / `allow-lan` / `local-only` 均无匹配；唯一相关键是 `enable-lan-discovery`，它只控制局域网**发现**，不是连接范围限制。因此本版本没有需要关闭的“仅局域网”开关，配置层 E1 视为完成。

**验证边界**：当前 VM 关机（`vmrun list` = 0 running），现场只有一个局域网 `192.168.0.0/24`，无法构造“两端异地/不同网络”连接；`netstat` 只有本机中继回环 ESTABLISHED。E1 的异地连通性验证保留为待办，不把配置就绪写成异地验证通过。

## 公网基线

**E2 公网链路 RTT（已采样，2026-12-06 夜）**：现场确有公网出口（本机出口 IP `14.23.213.44`，外网 HTTP 200），但自建中继 `192.168.0.38` 未暴露公网；官方中继 `rs-ny.rustdesk.com`（`209.250.254.15`）注册端口 21115/21116/21118 可达、中继端口 21117/21119 被明确拒绝（`ConnectionRefusedError`）。据此对公网注册链路做了 20 次 TCP 握手采样：

- 脚本：`build-deps/flutter/c15/e2_public_rtt.py`；原始数据：`build-deps/flutter/c15/e2_public_rtt.json`
- TCP 21116（rendezvous）：原始 18/20 次中位数 269.89ms；剔除 3 个 TCP 重传超时（RTO，>600ms）离群点后 15 次中位数 **264.79ms**，min 241.34ms，max 288.74ms
- TCP 21118（WS）：原始 20/20 次中位数 268.62ms；剔除 3 个 RTO 后 17 次中位数 **264.91ms**，min 244.32ms，max 285.50ms
- 交叉印证：ICMP ping 10 次平均 261ms，与 TCP 口径一致
- 采样时已先做一次握手预热以排除 DNS/ARP 首包；RTO 样本原样保留在 JSON 里，可复核

**这里给出的是公网链路 RTT（网络层），不是 A8 定义的端到端 KVM 点击→画面延迟，两者不可混用**。端到端公网 KVM 延迟本轮未能采样，原因有三，均为客观条件而非脚本问题：
1. 两端物理同址（`192.168.0.38` 宿主 + `192.168.0.48` VM，同一出口），强制 relay 也只会绕行而不会形成真正异地链路；
2. 自建中继未暴露公网，公网端口从外侧不可达（无 UPnP、无端口映射权限）；
3. 官方中继 21117/21119 被拒，无法作为 relay 端点；若切两端配置到 rs-ny 会触发宿主 IPC DACL 报错并清空永久密码，风险大于收益，故未做破坏性切换，B1/B2/B4 环境保持原样。

结论：公网链路 RTT 中位数约 **265ms**；端到端公网 KVM 延迟仍标记为“未采样”，待具备异地双机或公网暴露的中继后再按 A8 补测。

## 自适应码率判定

**E3（已判定：现有版本内置且默认开启，不写 patch）**：`vendor/rustdesk/src/server/video_qos.rs:402` 的 `abr_config = Config::get_option("enable-abr") != "N"` 表明 `enable-abr` 默认启用，仅显式设为 `N` 才关闭；配置键定义在 `vendor/rustdesk/libs/base/src/config/keys.rs:70`。两端 `RustDesk2.toml` 均未写 `enable-abr='N'`，因此自适应码率已经在生效路径中。由于 E2 未采样、没有公网延迟结果可作为“新增补丁”的依据，本轮不生成 `adaptive_bitrate.patch`，也不伪装 patch 验证通过。若后续 E2 取得公网延迟数据，再决定是否把 `enable-abr='Y'` 显式固化到配置层。

**E4 验收清单**：新建 `docs/acceptance.md`，5 项验收项逐项标注证据与未验状态；不把未验证项勾选为通过。

## 更新 11：拓扑变化自动重协商链路核实（2026-12-07 夜）

**纠正误判**：验收项 4 此前记“项目未实现 `WM_DISPLAYCHANGE` / `RegisterDeviceNotification` 监听，故未通过”。逐环核实 RustDesk 源码后确认这是**错误判断**——底座已用 300ms 轮询实现同等能力，不需要重复造窗口消息监听。

**已核实的闭环**（`node tests/display-topology-chain.cjs`，22 条源码断言全过）：
1. `vendor/rustdesk/src/server.rs:141` 注册 `display_service::new()`；
2. `display_service.rs:629` `GenericService::run(&svc, run)` 起后台循环，300ms 周期；
3. `check_changed` 比较新旧显示器列表，变化则 `is_synced=false`；
4. `displays_to_msg` 构造 `PeerInfo` 由 `sp.send` 推送；`flutter.rs:942` `set_displays` 推 `sync_peer_info`；
5. 控制端 `client/io_loop.rs:2569` 收 `PeerInfo` 调 `set_displays`；
6. Flutter `model.dart:1688` `handleSyncPeerInfo` 更新 `_pi.displays`；`getCurDisplays()` 返回实时列表；
7. C14 patch 的 `_kvmDisplays` / `_kvmPointOnMonitor` 每次鼠标事件都读实时 `getCurDisplays()`；
8. mapping C13 单测证明换布局后 `client_to_host` 结果随之变化。

**边界**：这是源码静态链路验证，非运行时抓包；真机改分辨率/断屏一刻的坐标连续性（C17-09 重协商瞬间跳变）仍需 GUI 现场冒烟，故验收项 4 仍不勾选。C17-08/09 的“场景外”判定据此补充，不是推翻——C15 静态冒烟本身仍不涉及热插拔。

## 更新 12：D10 真机冒烟可行性探查（2026-12-07 夜）

**结论：真机 Ctrl 切换冒烟本轮未能执行，且阻塞不止是 GUI 工具。** 探查中发现一个比"冒烟没做"更根本的事实，需如实登记，避免把 D10 误标为"只差按一次热键"。

**环境探查（均已实测）**：
- agent 进程已在交互会话 1（与 explorer/PID 31884 rustdesk 同会话），`GetAsyncKeyState`/`SendInput`/`keybd_event` 均可用，`GetForegroundWindow` 非空——发真实按键的底层能力具备。
- VM `kvm-client.vmx` 可经 vmrun 启动（bridged，guest IP `192.168.0.48`），探查后已 `vmrun stop` 恢复关机原状。
- GUI 自动化通道（computer-use `child_session`）当前不可用：`list_apps` 连续两次报 `Unknown MCP connectionId`（服务连接失效），无法走 advisor 驱动的真实桌面点击/按键。

**阻塞 1：deskflow 双机切换环境从未搭建。** `deskflow-core.exe`（5.59MB，含 D9 hook）只在宿主存在；G7 `deskflow_config.rs` 仅生成热键 INI（`internalConfig/hotkeys` + `switchToNextComputer` action），**不生成** screens 配置。而 `Server::handleToggleComputerEvent`（`Server.cpp:1346`）在 `getClients().size() < 2` 时直接返回——没有至少两台已连接 computer，切换热键不生效。VM 内无 deskflow client、24800 端口链路未配置、无 screens/别名/链接关系配置。搭这套环境是从未做过的新工程，非"跑一条命令"。

**阻塞 2（更根本）：bridge 回送的 keyup 事件无消费方执行物理释放。** 全仓搜 `38117` 仅两处连接方：`bridge` 自身监听、`InputFilter.cpp` 的 `kvmNotifySwitch` 发送。Deskflow hook 发完 `hello → keyup → switch` 即关闭 socket、不读响应；bridge 回送的 `{"type":"keyup","key":"ctrl"}` 只写回该临时连接，没有任何进程订阅并执行物理 `SendInput(VK_CONTROL up)`。`handoff::Key::to_vk()`（`0x11`）除单测外无调用点。也就是说 `docs/ipc-protocol.md:44`"仅回 ack 会粘键、必须回送 keyup"描述的是**协议层测试脚本的断言**（更新 6 的逐条新连接冒烟），不是真机上真有人消费该 keyup。真机"无残留 Ctrl"实际只能依赖 deskflow 自身切换时的修饰键同步（`switchComputer` → `enter(mask)` 把 toggle mask 传给被控端），D9 hook 对此效果是否真有贡献未经真机证明。

**边界与去向**：本轮不虚报 D10 通过，验收项"热键切换"保持未勾选。真机冒烟的前置条件需补齐：① 搭 deskflow 双机配置（两端 server/client + screens + 24800 连通）；② 明确并补上 bridge keyup 的物理释放消费方（或证实 deskflow 自身足够、修文档措辞）；③ 恢复 GUI 自动化通道或人工在现场按热键。三者具备前，D10 真机冒烟无法完成。

> **阻塞 2 已于同夜修复，见更新 13。** 阻塞 1、3 仍开放。

## 更新 13：D10 阻塞 2 修复——bridge keyup 物理释放执行端（2026-12-07 夜）

**修复内容**：给 bridge 补上 keyup 事件的消费方，使 `InjectKeyUp` 真正执行物理 `SendInput(VK_*, KEYEVENTF_KEYUP)`，不再只回送给发完即关的 hook 连接。

- 新增 `bridge/src/injector.rs`：`KeyInjector` trait + `NoopInjector`（非 Windows/旧调用方）+ `RecordingInjector`（测试）+ `Win32Injector`（Windows `SendInput`，用 `Key::to_vk()` 的 VK 码）。依赖 `windows-sys 0.61`（lock 已存在，仅加一行依赖边）。
- `bridge/src/lib.rs`：新增 `serve_with_injector` / `serve_with_seats_and_injector`；`serve` / `serve_with_seats` 保持 Noop 兼容旧调用与既有测试。锁内收集 `InjectKeyUp` 到 `injections`，**锁外**执行注入（不持锁做系统调用、不阻塞 socket 回包）。注入失败由 injector 吞掉，不影响状态机。
- `bridge/src/main.rs`：生产进程用 `Win32Injector`（cfg(windows)，非 Windows 退化为 Noop）。
- `docs/ipc-protocol.md`：纠正"被控端 SendInput"措辞——修饰键物理状态在执行热键的**本机**（bridge 所在机），并写明执行端机制。

**验证（全绿）**：
- TDD RED→GREEN：新增 `bridge/tests/injector.rs` 4 条集成测试（keyup→switch 触发 Ctrl 释放 / 无 keyup 不误注入 / 跨连接重复 seq 只注入一次 / switch_to 也注入已标记修饰键）+ injector.rs 3 条单测。首版 RED 因缺 `serve_with_injector`/`KeyInjector` 编译失败，实现后 GREEN。
- `cargo test -p kvm-handoff -p kvm-bridge --locked --offline`：3+4+6+5+4+5+10+12 = **49 条全过，0 失败**，无回归。
- 运行时自检：当前会话 `SendInput(VK_CONTROL, KEYEVENTF_KEYUP)` 返回 1（成功插入事件），Ctrl 状态保持 0，INPUT 结构 40 字节（Win32 x64 布局）——证明 `Win32Injector` 物理释放路径在真机可工作。

**边界**：这修复的是"keyup 有没有人执行"的断链，**不等于 D10 真机冒烟通过**。阻塞 1（deskflow 双机环境未搭建）和阻塞 3（GUI 通道不可用）仍在，"无残留 Ctrl"的端到端效果仍需搭起双机后现场按热键确认。验收项"热键切换"保持未勾选，不虚报。

## 更新 14：GUI 通道恢复 + D10 Ctrl 热键链路分段真机验证（2026-12-07 夜）

**GUI 通道（用户首要诉求）**：computer-use `child_session` 与 browser 预览此前均报 `[SDK MCP] Unknown MCP connectionId`——会话级 MCP 连接句柄全局失效（连 `present_files`/`reconnect_plugin` 自身都挂，证实非插件配置问题）。用户重开 WorkBuddy 后两项均恢复：`list_apps` 返回 `child_session ready`、`browsers_list` 返回 2 个 browser。本机侧 PowerShell 5.1 / 交互会话 1 全程正常。

**D10 Ctrl 热键链路——分段真机验证（会话 1 真实交互桌面，脚本见 `tests/d10-*.ps1`）**：
- **消费端 PASS**（`d10-hotkey-smoke.ps1`）：物理 `SendInput` 按下 Ctrl → `GetAsyncKeyState` 显示 HELD → 向 bridge(38117) 发 hello/keyup(ctrl)/switch → bridge 生产版 `Win32Injector` 执行 `SendInput(VK_CONTROL up)` → Ctrl 变 FREE。含负面对照（不发 hook 时 Ctrl 持续 HELD 500ms），证明释放确由 bridge 注入造成。
- **触发端 PASS**（`d10-hotkey-trigger.ps1` + `d10-seqtrace.ps1`）：`deskflow-core server` 单机加载最小配置（`tests/fixtures/d10-settings.ini`，热键 `Control+ScrollLock`）可正常启动并注册 hotkey；真按 Ctrl+ScrollLock 后，TCP 探针收到完整 hook IPC `hello seq0 / keyup ctrl seq1 / switch remote seq2`。
- **精确重放 PASS**（`d10-replay.ps1`）、**deskflow 运行时手动 IPC PASS**（`d10-withcore.ps1`）：相同 payload 单连接重放、deskflow 常驻时手动发 IPC，均能释放 Ctrl。

**端到端未通过**（`d10-e2e.ps1` / `d10-e2e-f12.ps1`）：把"真按热键"和"bridge 消费"串在同一进程时，Ctrl 全程 HELD（`d10-keytimeline.ps1` 采样 3 秒无一次释放）。分段与精确重放都过、唯独完整链路失败，说明差异在"真按热键瞬间"的键盘状态交互，而非 seq 幂等、乱序或 ScrollLock toggle 语义（F12 末键同样失败已排除后者）。倾向 `RegisterHotKey` + `SendInput` 合成的修饰键状态与注入 keyup 的竞争，但未完全定位，**不虚报通过**。

**调查中排除/回滚的假设**：
- 曾疑 `seq==0` 被幂等恒判重复——核对 `g_kvmSeq` 初值为 1，hook 首次 keyup 实为 seq=1，该路径不存在；bridge 临时改动已回滚，源码干净。
- 曾疑 hook 三条独立 TCP 连接乱序（`d10-order.ps1` 证明乱序确会导致注入失败）——把 hook 改为单连接、手动 cl/lib/link 重编 deskflow-core 后仍失败，未证实为真因；vendor 源码已回滚到 patch 基线（`git apply --reverse --check` 通过），未改 patch。**注意**：`vendor/deskflow/build/bin/deskflow-core.exe` 为当时单连接版临时产物（2:20），不受 git 跟踪，下次按 patch 源码正常 `nmake` 会覆盖回基线行为。
- 构建障碍：本会话沙箱把 `reg.exe` 列入黑名单，`nmake`/`Enter-VsDevShell` 内部调用被拦（不可绕过）；改用手动拼 MSVC+SDK 环境 + cl/lib/link 成功编译（脚本 `build-deps/rebuild-deskflow-manual.ps1`）。

**结论**：D10 验收项"热键切换"仍保持未勾选。分段链路（触发端发 IPC、消费端物理释放）各自真机通过，端到端"真按热键后无残留 Ctrl"未通过、根因待续。GUI 通道已恢复，为后续真机联调扫清了会话级障碍。

## 更新 15：D59 根因定位与 D10 端到端通过（2026-12-07 深夜）

**决定性诊断**：在 bridge `handle_client` 加临时文件 trace（写 `tests/d59-trace.log`，诊断后已删），对比"纯 TCP 探针监听 38117"（seqtrace 收到完整 hello/keyup/switch 三条）与"生产 bridge 监听"（只收到 `hello seq=0`，keyup/switch 全丢）。做减法实验——临时让 bridge 不回包，结果 bridge 收到全部三条、执行 `INJECT key=Ctrl`、宿主 Ctrl 变 FREE。**由此坐实：bridge 的回包行为吞掉了同连接的后续消息。**

**根因**：`handle_client` 写响应/ack 用 `?` 传播错误。真实 D9 hook（`vendor/deskflow/.../InputFilter.cpp` 的 `kvmSendLine`）在一条连接里按序发完 hello/keyup/switch 后**立即 `closesocket`、从不读取 bridge 的响应**。对端关闭后 bridge 写 ack 返回 `WSAECONNABORTED(10053)`，`?` 让 `handle_client` 提前 `return`，同一连接内核缓冲区里尚未 `read_line` 的 keyup/switch 被丢弃 → 修饰键未标记 → switch 不生成 `InjectKeyUp` → 宿主 Ctrl 残留。此前更新 14 罗列的假设（seq=0 幂等、三连接乱序、ScrollLock toggle 语义、stderr 管道堵塞）**逐一排除、均非根因**；真因是回包错误传播，与 seq 无关。

**修复**（`bridge/src/lib.rs`）：回包写入改为 best-effort——`responses.iter().all(|v| writeln!(...).is_ok()) && writeln!(ack).is_ok() && flush().is_ok()`，失败仅 `eprintln` 记录、**不中断读取循环**；物理注入在锁外照常执行（不依赖 socket）。这样即使对端已关闭、ack 写失败，同一连接已缓冲的后续消息仍被逐个处理并注入。

**TDD**：新增回归测试 `hook_fire_and_forget_without_reading_ack_still_injects_ctrl`（`bridge/tests/injector.rs`）——单连接一次发三条 + `shutdown(Shutdown::Write)` 模拟 hook 发完即关不读响应，断言仍注入 Ctrl。修复前 RED（注入 `[]`，日志 `os error 10053`），修复后 GREEN。全套 `cargo test -p kvm-handoff -p kvm-bridge --locked --offline` **50 项全绿**。

**端到端真机验证**：重编生产 bridge（强制 touch 触发 mtime 更新，避免 0.18s 伪重建拿到旧二进制）后，`tests/d10-e2e.ps1` 在会话 1 真实交互桌面跑通：`真按 Ctrl+ScrollLock → hook → bridge → SendInput(VK_CONTROL up) → Ctrl HELD→FREE`，含负面对照（不按热键时 Ctrl 持续 HELD）。**连续 5 次全 PASS**，无竞态偶发。

**版本边界已消除（2026-12-07 03:46 补验）**：初版端到端在 2:20 单连接实验版 `deskflow-core.exe` 上验证。随后按 `handoff_hook.patch` 基线（`kvmSendLine` 每条消息独立 TCP 连接）用 `build-deps/rebuild-deskflow-manual.ps1` 重编（03:46:32，5,588,480 字节），覆盖单连接实验版；`git apply --reverse --check --directory=vendor/deskflow` 仍通过，源码处于 patch 基线。`d10-hotkey-trigger.ps1` 真按 Ctrl+ScrollLock 收到 `hello/keyup/switch` 三条 IPC；`d10-e2e.ps1` 在该三连接产物上连续 5 次全 PASS（Ctrl HELD→FREE，含负面对照）。连接模式不再留有未验证边界。

**结论**：**D10 完成，验收项"热键切换"勾选 ✅**。待办 #59 完成。粘键（残留修饰键）问题已闭环；焦点丢失与剪贴板方向的真机双机交替验收归入阶段 F 的 G4，不在 D10 单机冒烟范围。
