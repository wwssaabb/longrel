# 战略决策清单（2026-12-08 审计产出）

> 这些不是 bug，是"半成品能力"的产品决策。代码写了但没接进生产路径，
> 修细节前必须先决定"接进去"还是"下线"，否则是在死代码上打磨。

## 决策 1：mapping 坐标映射链（17 个测试，生产调用为 0）

**事实**（2026-12-08 全仓 grep 核实）：
- `mapping/src/lib.rs` 导出 `client_to_host` / `fit_transform` / `VirtualDesktop`
- 除定义文件本身外，全仓自研代码零调用
- 整屏远程的当前实现依赖 RustDesk 原生坐标处理，未走自研 mapping
- 这是用户最初痛点（多屏 + 混合 DPI 鼠标漂移）的直接目标模块

**选项**：

| 选项 | 内容 | 代价 | 收益 |
|---|---|---|---|
| A 接线（推荐） | 把 `client_to_host` 接进 RustDesk 输入路径（patch C14 已有框架） | 中：需真机多屏验证，可能重现 382px 跳变 | 真正解决最初痛点 |
| B 下线 | 删除 mapping crate 与相关 patch，文档改为"由 RustDesk 原生处理" | 低 | 代码库少 17 个测试 + 1 crate 的维护负担 |
| C 保留待定 | 维持现状，标记 experimental | 零 | 债务持续 |

**需要你拍板**：A / B / C？

> **结论更新（2026-12-28）**：**取消 B 下线，资产保留**。依据：① `docs/SELF-FULLSCREEN-DESIGN.md`（自研整屏方案，未开工）仍以多屏映射为方向；② `docs/USER-TODO-2026-12-09.md` 记载 `mapping_integration.patch` 已应用、待真机双屏+混合 DPI 验证；③ mapping crate 的窗口级类型与 `window_to_host`/`to_sendinput` 已被 appstream/bridge 13 个文件生产调用，原本就不能整删。处置：保留整屏段（`Monitor`/`VirtualDesktop`/`fit_transform`/`client_to_host`）与 `mapping_integration.patch`；P2-1~4 已于 2026-12-28 修复；`window_tree.rs`/`boundary.rs` 保留并标注"未接线，随方向定"。

## 决策 2：应用窗口高亮链（444 行，零构造点）

**事实**：
- `bridge/src/window_highlight.rs`（313 行）+ `highlight_pixels.rs`（131 行）
- `lib.rs:34` 仅 `pub mod window_highlight;` 模块声明，全仓无构造调用
- 强调色链路：UI 有选择器、`config` 存 `mapped_accent`、`app_transport::send_accent` 发消息，
  但后端 highlight 模块没被实例化 → UI 承诺了"映射强调色"却无实际高亮

**选项**：

| 选项 | 内容 | 代价 |
|---|---|---|
| A 接线 | 在 bridge 收到 `accent` 消息时构造 WindowHighlight 并作用到渲染帧 | 中：需和 frame_view 渲染路径联动 |
| B 下线 | 删除两个模块 + UI 强调色选择器 + 配置项 | 低 |
| C 保留待定 | UI 标注"实验功能，暂不生效" | 零 |

**需要你拍板**：A / B / C？

## 决策 3：ci.yml 推送权限

**事实**：PAT 无 `workflow` scope，推送 `.github/workflows/ci.yml` 被 GitHub 拒绝。
CI 修复已写入本地工作区（未提交），内容已就绪。

**选项**：
- A：为 PAT 补 `workflow` scope 后我重新推送（推荐）
- B：你手动把本地 `ci.yml` 改动提交推送
- C：放弃 CI 改动（不推荐——CI 当前漏测 appstream 206 个测试）

**需要你拍板**：A / B / C？
