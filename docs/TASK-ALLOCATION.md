# 任务分配建议

> 基于 PLAN.md v2（47 个任务）。目标是让团队分工推进，明确**前置项**与**可并行项**。
> 优先级：🔴 P0 阻断 / 🟠 P1 重要 / 🟡 P2 建议

---

## 一、执行波次总览

```
Wave 0  前置基线（必须串行，全员等待）
   A1 → A2 → A3/A4(并行) → A5 → A6/A7(并行) → A8 → A9 → A10
   ⏱ 2–3h    🔴 关键路径

Wave 1  三路并行（映射 / 状态机 / 平台基线）
   ├─ 轨道 M（mapping）：C1 → C16            🔴 P0 核心
   ├─ 轨道 H（handoff）：D1 → D6             🟠 P1
   └─ 轨道 P（platform）：C17 + B4 硬件编码   🟠 P1
   ⏱ 4–6h    轨道 M 是关键路径

Wave 2  汇聚与集成（需 Wave 1 全部完成）
   ├─ C14 → C15（mapping 接入 RustDesk）      🔴 P0
   └─ D7 → D8 → D9 → D10（bridge + Deskflow）🟠 P1
   ⏱ 4–6h    两路可并行

Wave 3  公网与验收（后置）
   E1 → E2 → E3 → E4
   ⏱ 2–3h
```

---

## 二、Wave 0：前置基线（必须先完成）

**特征**：所有后续任务依赖这些产出，且大部分是等待编译，无法加速。**建议单人执行，团队并行准备 Wave 1 的代码骨架。**

| 任务 | 优先级 | 依赖 | 预期产出 | 验收标准 | 预估 |
|---|---|---|---|---|---|
| **A1** 锁定工具链 | 🔴 P0 | — | `toolchain.toml` | `rustc --version` 含 1.84；`cmake --version` 首行含 3.30 | 10min |
| **A2** 建目录骨架 | 🔴 P0 | A1 | 6 个目录 | `ls -d docs vendor mapping/src handoff/src bridge/src tests/fixtures` 六行输出 | 5min |
| **A3** 拉取 RustDesk | 🔴 P0 | A2 | `vendor/rustdesk/` + `COMMIT` | `test -f vendor/rustdesk/Cargo.toml && test -s vendor/rustdesk/COMMIT` | 15min |
| **A4** 拉取 Deskflow | 🔴 P0 | A2 | `vendor/deskflow/` + `COMMIT` | `test -f vendor/deskflow/CMakeLists.txt && test -s vendor/deskflow/COMMIT` | 10min |
| **A5** 确认构建入口 | 🔴 P0 | A3 | `docs/baseline.md` 首行 `RUSTDESK_BIN=` | 首行含 `RUSTDESK_BIN=` | 10min |
| **A6** 编译 RustDesk | 🔴 P0 | A5 | `target/release/$RUSTDESK_BIN` | 退出码 0；可执行文件存在 | **20–40min** |
| **A7** 编译 Deskflow | 🔴 P0 | A4 | `vendor/deskflow/build/bin/deskflow` | 两条 cmake 命令退出码 0 | **15–30min** |
| **A8** 延迟测量方法 | 🟠 P1 | A6,A7 | `docs/baseline.md` 测量 + 分段拆解 | `grep -c '延迟测量方法'` =1；`grep -c '分段延迟拆解'` =1 | 15min |
| **A9** 编译缓存 | 🟡 P2 | A6 | sccache 启用 | `sccache --show-stats` 非空 | 10min |
| **A10** 最小 CI | 🟡 P2 | A2 | `.github/workflows/ci.yml` | `grep -c 'cargo test'` ≥2 | 15min |

**并行提示**：
- **A3 / A4 可并行**（两个独立 clone）
- **A6 / A7 可并行**（RustDesk 与 Deskflow 编译互不依赖，CPU 够的话）
- A9 建议在 A6 **之后**立即做，否则 B5/C15/D10 三次重编译各 20–40min

**Wave 0 完成标志**：`docs/baseline.md` 含工具链版本、启动命令、延迟测量方法，且两个 vendor 都能编译。

---

## 三、Wave 1：三路并行

### 轨道 M：mapping crate（🔴 P0，关键路径）

**为什么是关键路径**：C14/C15 的集成依赖它，且它决定"鼠标准不准"这个核心指标。

| 任务 | 优先级 | 依赖 | 预期产出 | 验收标准 | 预估 |
|---|---|---|---|---|---|
| **C1** 建 crate + 首个失败测试 | 🔴 P0 | A2 | `mapping/Cargo.toml` + `lib.rs`（`Rect::contains` 为 `unimplemented!()`） | `cargo test` 失败，错误含 `not implemented` | 10min |
| **C2** 实现 `Rect::contains` | 🔴 P0 | C1 | 半开区间判定 | `cargo test` 全绿 | 5min |
| **C3** 布局解析失败测试 | 🔴 P0 | C2 | `Monitor` / `VirtualDesktop` 类型 + 测试 | `cargo test` 失败（RED） | 10min |
| **C4** 实现三个方法 | 🔴 P0 | C3 | `from_json` / `bounds` / `monitor_at` | `cargo test` 全绿 | 15min |
| **C5** 负坐标失败测试 | 🔴 P0 | C4 | `tests/fixtures/negative_origin.json` + 测试 | `cargo test` 失败（RED） | 10min |
| **C6** 修正夹具路径 | 🔴 P0 | C5 | 改用 `CARGO_MANIFEST_DIR` | `cargo test` 全绿 | 10min |
| **C7** 视口缩放失败测试 | 🔴 P0 | C6 | `Viewport` / `Transform` / `fit_transform` | `cargo test` 失败（RED） | 10min |
| **C8** 实现 `fit_transform` | 🔴 P0 | C7 | letterbox 等比缩放 | `cargo test` 全绿 | 10min |
| **C9** client_to_host 失败测试 | 🔴 P0 | C8 | 断言 `(3000, 540)`（CH-01 已修） | `cargo test` 失败（RED） | 10min |
| **C10** 实现 `client_to_host` | 🔴 P0 | C9 | **无 DPI 缩放**，含越界判定（CH-02/CH-04） | `cargo test` 全绿 | 15min |
| **C11** 黑边点击失败测试 | 🔴 P0 | C10 | 双屏布局 + 黑边点击（CH-03 已修） | `cargo test` 失败（RED） | 10min |
| **C12** 验证越界转绿 | 🔴 P0 | C11 | 无需改代码，纯验证 | `cargo test` 全绿；`grep -c 'vx < b.x'` ≥1 | 5min |
| **C13** 拓扑变化测试 | 🟠 P1 | C12 | `topology_changed.json` + 测试 | `cargo test` 全绿 | 15min |
| **C16** SendInput 归一化 | 🔴 P0 | C12 | `to_sendinput()` + 4 个测试（CH-05） | `cargo test` 全绿 | 20min |

**轨道 M 小计**：约 2.5–3h（不含调试）

**⚠️ 关键提醒**：
- **C10 绝不能加 DPI 缩放** —— `rect` 已是物理像素，SendInput 也要物理像素，再除一次是双重缩放
- **C16 不可跳过** —— 缺了它，mapping 输出无法直接注入，表现为"鼠标几乎不动"
- C9/C11 的期望值已修正，若照抄旧值会永远 RED

### 轨道 H：handoff crate（🟠 P1）

**可与轨道 M 完全并行**（无共享依赖）。

| 任务 | 优先级 | 依赖 | 预期产出 | 验收标准 | 预估 |
|---|---|---|---|---|---|
| **D1** 状态机失败测试 | 🟠 P1 | A2 | `handoff/Cargo.toml` + `lib.rs`（含 seq 幂等测试，CH-09） | `cargo test` 失败（RED） | 15min |
| **D2** 实现状态机 | 🟠 P1 | D1 | `switch(seq) -> Option<Owner>` 幂等 | `cargo test` 全绿（含 `duplicate_seq_is_ignored`） | 15min |
| **D3** 修饰键失败测试 | 🟠 P1 | D2 | `Key` 枚举 + `HandoffEvent`（CH-10） | `cargo test` 失败（RED） | 15min |
| **D4** 实现修饰键释放 | 🟠 P1 | D3 | `to_vk()` + 事件生成（含 Win 键 / 鼠标键） | `cargo test` 全绿 | 20min |
| **D5** 剪贴板失败测试 | 🟡 P2 | D4 | `on_clipboard_changed` | `cargo test` 失败（RED） | 10min |
| **D6** 实现剪贴板归属 | 🟡 P2 | D5 | 归属记录 | `cargo test` 全绿 | 5min |

**轨道 H 小计**：约 1.5h

### 轨道 P：平台基线（🟠 P1）

**为什么独立成轨**：C17 必须在 C15 之前完成，否则权限问题会伪装成映射 bug，反复调试浪费时间。

| 任务 | 优先级 | 依赖 | 预期产出 | 验收标准 | 预估 |
|---|---|---|---|---|---|
| **C17** 平台权限与 DPI 基线 | 🟠 P1 | A6 | `docs/platform-notes.md`（5+ 小节） | `grep -c '^## '` ≥5 | 45min |
| **B4** 确认硬件编码 | 🟠 P1 | A6 | `docs/baseline.md` 硬件编码小节 | 含编码器型号（NVENC/AMF/QSV） | 20min |

**C17 实测清单**（这是最容易漏的）：
- [ ] 被控端进程是否声明 `Per-Monitor DPI Aware V2`
- [ ] RustDesk 服务端运行权限（能否注入管理员窗口）
- [ ] 安全桌面（Ctrl+Alt+Del）行为 → 记录为已知限制
- [ ] 125%/150%/175% 混合 DPI 的边界取整
- [ ] 竖屏（90°/270°）rect 语义
- [ ] 拓扑变更监听方式（WM_DISPLAYCHANGE）

---

## 四、Wave 2：集成（需 Wave 1 完成）

### 轨道 I1：mapping 接入 RustDesk（🔴 P0）

| 任务 | 优先级 | 依赖 | 预期产出 | 验收标准 | 预估 |
|---|---|---|---|---|---|
| **C14** 写 integration patch | 🔴 P0 | C10, C16 | `vendor/rustdesk/patches/mapping_integration.patch` | patch 中同时出现 `client_to_host` 与 `to_sendinput` | 45min |
| **C15** 应用 patch + 多屏冒烟 | 🔴 P0 | C14, C17, A6 | `docs/baseline.md`「阶段 C 多屏」 | 编译退出码 0；跨屏无跳变；延迟 ≤30ms | **1–2h** |

**⚠️ C15 是人工卡点**：需要真实双屏 + 不同 DPI 环境，CI 无法覆盖。

### 轨道 I2：bridge + Deskflow（🟠 P1）

**可与 I1 并行**（依赖 handoff，不依赖 mapping）。

| 任务 | 优先级 | 依赖 | 预期产出 | 验收标准 | 预估 |
|---|---|---|---|---|---|
| **D7** 写 IPC 协议文档 | 🟠 P1 | D2 | `docs/ipc-protocol.md`（含 seq 去重 + TCP_NODELAY） | `grep -c 'seq'` ≥4 | 20min |
| **D8** 实现 bridge 骨架 | 🟠 P1 | D7, D4 | `bridge/src/main.rs` + smoke 测试 | `cargo build` 退出码 0；能收到 ack | 45min |
| **D9** 写 Deskflow hook patch | 🟠 P1 | D8 | `vendor/deskflow/patches/handoff_hook.patch` | patch 文件非空 | 45min |
| **D10** 应用 patch + 冒烟 | 🟠 P1 | D9, A7 | Deskflow 重新编译 | 编译退出码 0；切换无残留 Ctrl 按下 | **1h** |

**⚠️ D8 验证方式**：Windows 无 `nc`，用集成测试或 PowerShell（见 PLAN.md D8）。

---

## 五、Wave 3：公网与验收（后置）

| 任务 | 优先级 | 依赖 | 预期产出 | 验收标准 | 预估 |
|---|---|---|---|---|---|
| **E1** 开启打洞 | 🟡 P2 | Wave 2 | `docs/baseline.md`「公网配置」 | 两端异地能建立连接 | 30min |
| **E2** 公网延迟复测 | 🟡 P2 | E1 | 「公网基线」 | 20 次中位数记录在案 | 30min |
| **E3** 自适应码率 | 🟡 P2 | E2 | `adaptive_bitrate.patch` | patch 文件非空 | 45min |
| **E4** 最终验收清单 | 🟡 P2 | E3 | `docs/acceptance.md` | `grep -c '\- \[ \]'` =5 | 20min |

---

## 六、人员分配建议

### 方案 A：3 人团队（推荐）

| 角色 | Wave 0 | Wave 1 | Wave 2 | Wave 3 |
|---|---|---|---|---|
| **工程师 1**（核心） | A1–A10 主责 | 轨道 M（C1–C16） | 轨道 I1（C14–C15） | E3 |
| **工程师 2**（状态机） | 协助 A7 | 轨道 H（D1–D6） | 轨道 I2（D7–D10） | E1 |
| **工程师 3**（平台/测试） | A9/A10 + 环境准备 | 轨道 P（C17、B4）+ 准备多屏环境 | 协助 C15/D10 冒烟 | E2/E4 |

**关键**：工程师 3 在 Wave 1 期间除了 C17，还要**准备真实双屏 + 混合 DPI 测试环境**——这是 C15 的前置条件，最容易成为隐形阻塞。

### 方案 B：2 人团队

| 角色 | Wave 0 | Wave 1 | Wave 2 | Wave 3 |
|---|---|---|---|---|
| **工程师 1** | A1–A10 | 轨道 M | 轨道 I1 | E3 |
| **工程师 2** | 协助 A7 | 轨道 H + 轨道 P | 轨道 I2 | E1/E2/E4 |

**风险**：C17 与轨道 M 抢人，可能挤压关键路径。

### 方案 C：单人

严格串行 A→B→C→D→E，工期 19–26h。建议在 Wave 1 内部也串行（先 C1–C16，再 D1–D6，再 C17），避免上下文切换。

---

## 七、必须先完成的前置项（不可并行）

| 任务 | 为什么是前置 | 阻塞了谁 |
|---|---|---|
| **A1–A2** 工具链 + 骨架 | 无环境无法写代码 | 全部 |
| **A3–A4** vendor clone | mapping/handoff 的集成目标 | C14、D9 |
| **A5–A7** 编译通过 | 不编译成功无法验证 patch | C15、D10 |
| **A8** 延迟测量方法 | 没有基线，优化无法量化 | B3、B5、C15、E2 |
| **A9** 编译缓存 | 决定后续三次重编译是 20min 还是 2min | B5、C15、D10 |
| **C10** `client_to_host` | mapping 的核心 | C14、C15 |
| **C16** `to_sendinput` | **缺了它注入会漂移** | C14、C15 |
| **D2** 状态机幂等 | 缺了它重发会切回控制权 | D8 |
| **C17** 平台基线 | **在 C15 前完成，否则权限问题伪装成映射 bug** | C15 |

---

## 八、可并行分配的任务

| 并行组 | 任务 | 前提 |
|---|---|---|
| **G1** | A3 ∥ A4 | 都在 A2 之后 |
| **G2** | A6 ∥ A7 | 独立编译，CPU 充足 |
| **G3** | 轨道 M ∥ 轨道 H ∥ 轨道 P | 都只依赖 A2（Wave 0 骨架） |
| **G4** | C1–C13 ∥ C16 | C16 只依赖 C12 的类型定义 |
| **G5** | 轨道 I1 ∥ 轨道 I2 | Wave 1 全部完成后 |
| **G6** | D7 ∥ C14 | 协议文档与 integration patch 互不依赖 |

---

## 九、风险缓冲建议

| 风险 | 缓冲措施 | 触发条件 |
|---|---|---|
| C15 真实多屏环境不可用 | 准备 3 种配置：单屏 / 双屏同 DPI / 双屏混合 DPI | Wave 1 期间未就绪 |
| vendor 编译超时 | A9 sccache；首次编译放后台跑 | A6 超过 40min |
| patch 重放冲突 | 执行纪律第 6 条；锁 COMMIT | `git apply` 失败 |
| C17 权限问题无解 | 提前与用户确认是否接受"管理员窗口不可注入" | 实测失败 |
| 30ms 目标不达成 | B4 硬件编码验证；A8 分段拆解定位瓶颈 | C15 实测 >30ms |

---

## 十、里程碑检查点

| 里程碑 | 判据 | 建议评审 |
|---|---|---|
| **M0** 环境就绪 | vendor 编译通过，`baseline.md` 有工具链与测量方法 | ✅ 团队同步 |
| **M1** mapping 完成 | C1–C16 全绿，`to_sendinput` 测试通过 | ✅ 代码评审 |
| **M2** handoff 完成 | D1–D6 全绿，幂等测试通过 | ✅ 代码评审 |
| **M3** 平台基线完成 | `platform-notes.md` 5 小节齐备，权限结论明确 | ✅ 用户确认 |
| **M4** 单向远控可用 | B1–B6 完成，延迟 ≤50ms | ✅ 用户验收 |
| **M5** 多屏映射可用 | C15 通过，跨屏无跳变，延迟 ≤30ms | ✅ 用户验收 |
| **M6** 热键切换可用 | D10 通过，无粘键、无焦点丢失 | ✅ 用户验收 |
| **M7** 公网可用 | E1–E4 完成，`acceptance.md` 全勾 | ✅ 最终验收 |

**M3 是最容易被跳过、但最不该跳过的检查点** —— 权限结论会直接影响 M5 的调试方向。
