# C14 映射链路审计

> 结论：PLAN 原定的「在服务端插入 `client_to_host` + `to_sendinput`」**会导致三重换算**，
> 已改为客户端侧「显示器命中校验」。本文记录完整证据链与改动理由。
>
> 审计范围：`vendor/rustdesk` @ `57d3124`、`vendor/deskflow` @ `554230c`。
> 审计日期：2026-12-05。

## 1. 原计划设计与实际链路的冲突

PLAN 任务 C14 要求：在 RustDesk 输入事件入口把原始坐标替换为
`kvm_mapping::client_to_host(&desktop, vp, x, y)` 的返回值，再经 `to_sendinput()`
归一化后写入 `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`。

实际链路中这两层换算**都已经存在**：

| 环节 | 位置 | 已有实现 |
|---|---|---|
| 视口 → 远端坐标 | `flutter/lib/models/input_model.dart:2347-2404` | `imageWidth = rect.width * canvas.scale` → 减 letterbox 居中偏移 → `/ canvas.scale` → `+ rect.left/top` |
| 物理像素 → 0–65535 | `libs/enigo/src/win/win_impl.rs:145-168` | `GetSystemMetrics(SM_*VIRTUALSCREEN)` + `to_absolute()` + `MOUSEEVENTF_ABSOLUTE \| MOUSEEVENTF_VIRTUALDESK` |

`to_absolute()` 已用 i64 防溢出并 clamp 到 `0..=65535`，与 C16 的 `to_sendinput()` 等价
（C17 `docs/platform-notes.md` 已记录「与 C16 一致」）。

**若按原计划插入，会造成三重换算**：视口坐标被当作远端坐标再缩放一次，光标必然乱飞。

## 2. RustDesk 已具备跨屏连续映射

PLAN 假设「RustDesk 只覆盖当前选中的单个显示器」，该假设**不成立**：

1. 服务端上报每个显示器的真实虚拟桌面坐标
   （`src/server/display_service.rs:872-883`，`x/y` 取自 DXGI `DesktopCoordinates`，物理像素）。
2. 客户端 `evtToDisplay` 解析为 `Display{x,y,width,height}`（`models/model.dart:1426`）。
3. 客户端已有「全部显示器」模式：`kAllDisplayValue = -1`（`consts.dart:16`），
   此时 `getCurDisplays()` 返回全部显示器（`model.dart:4593`）。
4. `displaysRect()` 计算的是所有显示器的**并集 bounds**
   （`model.dart:184` + `_getDisplaysRect` 的 min/max 循环），
   等价于 `mapping::VirtualDesktop::bounds()`。

因此 `rect` 在「全部显示器」模式下已是虚拟桌面 bounds，现有换算已是跨屏连续映射。

## 3. 真实缺口：bounding box 内的「空洞」

`getPointInRemoteRect`（`input_model.dart:2390`）只校验坐标是否落在 `rect` 内，
**不校验是否落在某个实际显示器内**。

非矩形布局下会产生问题。例如两屏高度不同：

```
显示器 a: (0,0) 1920x1080      显示器 b: (1920,0) 1920x1440
并集 bounds: (0,0) 3840x1440
```

区域 `x∈[0,1920), y∈[1080,1440)` 在 bounds 内，但**不属于任何显示器**。
点击该区域的流程：

1. `getPointInRemoteRect` 判定在 `rect` 内 → 事件放行
2. 坐标发往服务端
3. enigo 按 `SM_*VIRTUALSCREEN` 归一化 → 落在无显示器区域

表现为光标跳变或点击失效。`mapping::client_to_host` 用 `d.monitor_at(vx, vy)?`
处理了这种情况，RustDesk 没有对应逻辑——**这是 C14 的真实缺口**。

## 4. 本次改动（`vendor/rustdesk/patches/mapping_integration.patch`）

在 `_handlePointerDevicePos` 输出坐标前插入显示器命中校验，
语义对齐 `mapping::client_to_host` 的 `monitor_at`：

- 新增 `_kvmDisplays` getter：取 `pi.getCurDisplays()`，与 `mapping::VirtualDesktop::monitors` 语义一致
- 新增 `_kvmPointOnMonitor(x, y)`：判断点是否落在任一显示器内
- 在 `return getPointInRemoteRect(...)` 前调用，未命中则丢弃事件

两条保护措施：

- **单屏不校验**：`displays.length <= 1` 时直接返回 `true`，保持既有行为，避免回归。
- **mouse-up 例外**：拖拽释放时不能吞掉事件，否则远端会残留按下状态
  （与上游 `getPointInRemoteRect` 的 mouse-up 处理一致）。

改动量：38 行新增，无删除，无行为变更于既有路径（单屏 + 矩形布局下与原逻辑等价）。

## 5. 未采纳的改动及理由

**DPI 取值修正**：`displaysRect()` 传 `useDisplayScale = false`、`globalDisplaysRect()` 传 `true`，
看似分歧。但服务端 `display_service.rs:855-866` 的 `scale` 仅在 macOS / Linux 填充，
**Windows 恒为 1.0**。故该参数在 Windows 路径下无实际影响，不做修改。

**服务端坐标校验**：服务端 `enigo` 使用 `SM_*VIRTUALSCREEN`（整个虚拟桌面），
只要收到的坐标已是虚拟桌面坐标即正确。在客户端侧丢弃空洞坐标即可，
服务端无需重复校验。

## 6. 与 C17 待实测项的关系

本次改动**不解决**以下 C17 记录的待实测项，需在 C15 真实双屏环境验证：

- `main.rs:27` 使用 `SetProcessDpiAwareness(2)`（PER_MONITOR_AWARE），**非 V2**
- 管理员完整性级别窗口（UAC、任务管理器）SendInput 无法注入
- 安全桌面（Ctrl+Alt+Del、锁屏）无法注入
- 混合 DPI 下 `to_absolute()` 整数除法的 ±1 像素边界误差
- 竖屏（90°/270°）的 `rect` 语义

## 7. 验证状态

| 项 | 状态 |
|---|---|
| patch 语法可应用（`git apply --check`） | ✅ 已验证 |
| vendor 还原干净（无残留改动） | ✅ 已验证 |
| 标识符可达性（`Display` / `getCurDisplays` / 常量） | ✅ 已核对源码 |
| Dart 静态分析 | ✅ Flutter 3.24.5 `flutter analyze` 0 error（313 warning/info，补丁行无问题） |
| Flutter 桌面编译 | ✅ 2026-12-06 `python build.py --flutter --skip-portable-pack` 退出码 0 |
| patch 进入产物 | ✅ `data/app.so` 可检出 `_kvmPointOnMonitor` / `_kvmDisplays` 标识 |
| 真实双屏行为 | ✅ C15 最终通过：C14 patch 已进产物；跨 DPI 跳变由 manifest 改 `system` DPI 感知消除（`move_max_step=104` 为 x 采样间隔，纵向大跳变 0 次）；单向延迟中位数 22.95ms（≤30ms）。详见 `docs/baseline.md` 更新 8。 |

**未验证项不得当作已通过。** 本轮完成了 Flutter 工具链安装、桥接生成、编译和真实双机/双屏冒烟；
延迟与产物验证通过，但**跨屏无跳变未通过**——C14 空洞命中 patch 只解决 bounding-box 空洞点击，
未覆盖混合 DPI 下 RustDesk 原生坐标换算在显示器边界的分段跳变（详见 `docs/baseline.md` 更新 7）。
