# C14 mapping 接线说明（2026-12-09）

## 背景

`mapping` crate 的多屏坐标链（`client_to_host` / `fit_transform` / `VirtualDesktop`）
此前全仓零生产调用——整屏远程的输入坐标由 RustDesk 原生处理，多屏+混合 DPI
下存在"并集 bounding box 空洞"坐标被发给服务端、光标跳变的痛点。

## 接线内容

`vendor/rustdesk/patches/mapping_integration.patch` 修改 RustDesk 的
`flutter/lib/models/input_model.dart`：

1. `_kvmDisplays`：取当前参与映射的显示器列表（与 `mapping::VirtualDesktop::monitors` 语义一致）
2. `_kvmPointOnMonitor(x, y)`：判断远端坐标是否落在某个实际显示器内——
   命中"并集 bounding box 内但不属于任何显示器"的空洞坐标时返回 false
3. 输入处理入口：`!_kvmPointOnMonitor(x, y)` 时丢弃事件（mouse-up 例外，
   拖拽释放不能吞，否则远端残留按下状态）

语义对齐 `mapping::client_to_host` 的 `monitor_at`；单屏或拿不到列表时
不做校验（`displays.length <= 1` 直接放行），避免回归。

## 应用方式

RustDesk 源码按 `vendor/rustdesk/COMMIT`（57d3124）克隆到 `vendor/rustdesk/src`
（blobless 浅克隆，约 30MB），然后：

```bash
cd vendor/rustdesk/src
git apply ../patches/mapping_integration.patch
```

**已验证**：patch 对 57d3124 干净应用（`git apply --check` 通过），
应用后 `input_model.dart` 含 `_kvmPointOnMonitor`（2 处引用）。

## 当前状态

- `vendor/rustdesk/src`：已克隆 + patch 已应用（本地开发态，gitignore 保护不进仓库）
- `window_to_host`（单窗口映射）：早已接线（appstream arbiter/input_inject/window_tree 在用）
- 整屏多屏坐标校验：patch 落地，待真机验证（双屏+混合 DPI）

## 发版注意

重建 RustDesk 组件时需重新应用 patch（src 目录若被清理）：
`cd vendor/rustdesk/src && git apply ../patches/mapping_integration.patch`
