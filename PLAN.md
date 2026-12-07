# 远程桌面 KVM 实施计划

> 拆到 2-5 分钟粒度。每个任务含精确文件路径、可粘贴代码或明确改法、验证命令。
> 执行纪律：先写失败测试（RED）→ 写最少代码通过（GREEN）→ 提交。不得跳过测试。

## 变更记录（v2，2026-12-05）

本版依据 `docs/REVIEW.md` 的审视结论修订，`docs/PLAN-FIXES.md` 给出逐项替换代码（已复算验证）。

| 编号 | 变更点 | 类型 | 影响范围 | 优先级 |
|---|---|---|---|---|
| CH-01 | C9 期望值 `(3000,0)` → `(3000,540)` | 修正错误 | 任务 C9 | 🔴 P0 |
| CH-02 | C10 删除 `dpi/96` 双重缩放，直接返回虚拟桌面物理像素 | 修正错误 | 任务 C10、C14 | 🔴 P0 |
| CH-03 | C11 换用有黑边的布局（原用例等比无黑边，断言永真失败） | 修正错误 | 任务 C11 | 🔴 P0 |
| CH-04 | C12 越界判定合并进 C10，C12 改为纯验证任务 | 结构调整 | 任务 C10、C12 | 🔴 P0 |
| CH-05 | 新增 C16：`to_sendinput()` 归一化（0–65535） | 新增任务 | 阶段 C 全局、C14 | 🔴 P0 |
| CH-06 | 规格第 153 行修正：SendInput 需归一化坐标，非物理像素 | 修正规格 | 规格摘要 | 🔴 P0 |
| CH-07 | B4 由「软件编码参数调优」改为「确认硬件编码链路」 | 方向调整 | 任务 B4、B5 | 🟠 P1 |
| CH-08 | A8 增加分段延迟拆解（抓屏/编码/传输/解码/注入） | 补充 | 任务 A8 | 🟠 P1 |
| CH-09 | D1/D2 `switch()` 增加 seq 参数与幂等保护 | 修正缺陷 | 任务 D1、D2、D4 | 🟠 P1 |
| CH-10 | D3/D4 `&'static str` 改为 `Key` 枚举，补 Win 键与鼠标按键 | 修正缺陷 | 任务 D3、D4、D9 | 🟠 P1 |
| CH-11 | D8 验证命令由 `nc` 改为 PowerShell / 集成测试 | 修正错误 | 任务 D8 | 🟠 P1 |
| CH-12 | 新增 C17：权限 / DPI 感知 / 混合 DPI 平台基线 | 新增任务 | 阶段 C 全局 | 🟠 P1 |
| CH-13 | A9 新增编译缓存（sccache）；A10 新增最小 CI | 新增任务 | 阶段 A、工程 | 🟡 P2 |
| CH-14 | 执行纪律增加第 6 条：patch 重放失败预案 | 补充 | 执行纪律 | 🟡 P2 |
| CH-15 | 工期由 12h 重估为 19–26h | 修正估算 | 预估工作量 | 🟡 P2 |
| CH-16 | D10 应用命令改用 `git apply --directory=vendor/deskflow`（deskflow 非 git 仓库） | 修正错误 | 任务 D10 | 🔴 P0 |
| CH-17 | C14 原设计作废（会致三重换算），改为客户端侧显示器命中校验 | 方向调整 | 任务 C14、C15 | 🔴 P0 |
| CH-18 | B6 夹具示例字段 `width`/`height` 改为 `w`/`h`（与 `mapping::Rect` 及现有夹具一致） | 修正错误 | 任务 B6 | 🟠 P1 |
| CH-19 | 新增阶段 F（应用映射）：KVM 整屏保留，叠加单窗口映射，F1–F18 | 扩展范围 | 新增阶段 F | 🟠 P1 |
| CH-20 | 新增阶段 G（产品化交付）：Tauri 2.x 启动器 + 安装包，G1–G8 | 扩展范围 | 新增阶段 G | 🟠 P1 |
| CH-21 | 扩展与第三方插件（阶段 H）暂不做，设计稿保留参考 | 范围决策 | 阶段 H 不排期 | 🟡 P2 |
| CH-22 | 已知限制「本计划不含 UI」作废：阶段 G 含自研启动器 UI | 修正过期 | 已知限制 | 🟠 P1 |

**任务数**：A–E 阶段 47 个（新增 C16、C17、A9、A10 共 4 个；C12 由实现任务转为验证任务，仍保留）；阶段 F 18 个、阶段 G 8 个。**合计 73 个任务**（F/G 为待拍板后实施，详见文末两阶段索引）。

**未变更**：A–E 阶段划分、自研核心两处、vendor 只读 + patch 策略、TDD 纪律。

---

## 0. 规格摘要（已由 grill 确认，不再变更）

| 项 | 决策 |
|---|---|
| 形态 | 两者都要：先单向远控打底，再叠加双向热键无缝切换 |
| 路线 | 开源改造：RustDesk（远控底座）+ Deskflow（跨机切换），自研只攻两处薄弱点 |
| 平台 | Windows ↔ Windows 先跑通 |
| 网络 | 局域网优先交付，公网打洞/中继后置 |
| 显示 | 按多屏 + 不同 DPI 设计，单屏作为特例 |
| 自研核心 | ① 分辨率协商 + 鼠标坐标映射 ② 切换瞬间状态一致性 |
| 机器规模 | **1 控制端 + 最多 8 被控端（共 9 台）**，座位号 0=本机、1..N 按连接顺序；2026-12-06 UI 最终稿确认，详见 `docs/UI-DRIVEN-REQUIREMENTS.md` |

### 目标 / 非目标

- **目标**：局域网内，一套键鼠在多台 Windows 间用热键无缝切换（轮换 + 编号直达 0–9）；远端多屏不同 DPI 下鼠标无漂移、无粘键。
- **非目标（本轮不做）**：macOS/Linux、公网中继质量调优、音频、文件传输、移动端。
- **需求增量**：UI 最终稿（v0.5）已落地多机拓扑、编号直达、对端选择器、设置页等规则；后端对应缺口与建议任务 D11–D13 / F19–F20 / G9 登记在 `docs/UI-DRIVEN-REQUIREMENTS.md`。**2026-12-06 决策**：第一版上限 3 台（状态机按 N 泛化，后续只改上限常量）、设备身份用自生成 GUID、直达键走 bridge 仲裁、跨端挂载保留手动提示。任务**待排期实施**（当前后端 Owner 仍为二值）。

### 后续扩展阶段（CH-19 / CH-20，待拍板后实施）

A–E 是**功能主体**。在此之上另有两阶段，已出设计稿但尚未启动：

| 阶段 | 目标 | 任务 | 估算 | 设计文档 |
|---|---|---|---|---|
| F | 保留 KVM 整屏，叠加单应用窗口映射（RemoteApp 式） | F1–F18 | 28–40h | `docs/APP-MAPPING-DESIGN.md` |
| G | 面向普通用户的启动器 + 安装包（Tauri 2.x） | G1–G8 | 24–36h | `docs/PRODUCT-DELIVERY.md` |

**阶段 H（扩展与第三方插件）暂不做**（2026-12-06 决策），设计稿见 `docs/EXTENSIBILITY-DESIGN.md`。
UI 设计任务说明见 `docs/UI-AGENT-BRIEF.md`，可与 G1 并行。

## 1. 项目布局

```
remote-desktop-kvm/
├── PLAN.md                    本计划
├── SPEC.md                    规格快照（由本计划第 0 节提炼）
├── docs/
│   ├── baseline.md            延迟基线测量记录
│   └── ipc-protocol.md        桥接协议定义
├── vendor/
│   ├── rustdesk/              git clone，只读，不直接改（改法记录在 patches/）
│   └── deskflow/              git clone，只读
├── mapping/                   自研 crate：多屏坐标映射（Rust）
├── handoff/                   自研 crate：控制权状态机（Rust）
├── bridge/                    自研：RustDesk ↔ Deskflow IPC 桥接（Rust）
└── tests/fixtures/            显示器布局 JSON 样本
```

### 版本假设

- Rust stable 1.84+、CMake 3.30+、MSVC 2022、Git
- RustDesk / Deskflow 均用默认分支最新 commit，clone 后把 commit hash 写入各自目录的 `COMMIT` 文件锁定

---

## 阶段 A：环境基线与骨架

### 任务 A1：锁定工具链版本
- 文件路径：`toolchain.toml`（新建）
- 要做的：写入以下内容
```toml
[versions]
rust = "1.84.0"
cmake = "3.30.0"
msvc = "2022"
```
- 验证：`rustc --version` 输出含 `1.84`；`cmake --version` 首行含 `3.30`

### 任务 A2：建立目录骨架
- 文件路径：`docs/`、`vendor/`、`mapping/src/`、`handoff/src/`、`bridge/src/`、`tests/fixtures/`
- 要做的：执行 `mkdir -p docs vendor mapping/src handoff/src bridge/src tests/fixtures`
- 验证：`ls -d docs vendor mapping/src handoff/src bridge/src tests/fixtures` 六行全部输出

### 任务 A3：拉取并锁定 RustDesk
- 文件路径：`vendor/rustdesk/`
- 要做的：执行 `git clone --depth 1 https://github.com/rustdesk/rustdesk.git vendor/rustdesk && git -C vendor/rustdesk rev-parse HEAD > vendor/rustdesk/COMMIT`
- 验证：`test -f vendor/rustdesk/Cargo.toml && test -s vendor/rustdesk/COMMIT && echo OK`

### 任务 A4：拉取并锁定 Deskflow
- 文件路径：`vendor/deskflow/`
- 要做的：执行 `git clone --depth 1 https://github.com/deskflow/deskflow.git vendor/deskflow && git -C vendor/deskflow rev-parse HEAD > vendor/deskflow/COMMIT`
- 验证：`test -f vendor/deskflow/CMakeLists.txt && test -s vendor/deskflow/COMMIT && echo OK`

### 任务 A5：确认 RustDesk 构建入口
- 文件路径：`vendor/rustdesk/Cargo.toml`
- 要做的：执行 `grep -n -A2 '^\[\[bin\]\]' vendor/rustdesk/Cargo.toml`，把找到的 `name = "..."` 记入 `docs/baseline.md` 首行，标记为 `$RUSTDESK_BIN`
- 验证：`docs/baseline.md` 首行含 `RUSTDESK_BIN=`

### 任务 A6：编译 RustDesk 基线
- 文件路径：`vendor/rustdesk/`
- 要做的：在 `vendor/rustdesk` 下执行 `cargo build --release --bin $RUSTDESK_BIN`（`$RUSTDESK_BIN` 取自 A5）
- 验证：命令退出码 0；`target/release/` 下存在同名可执行文件
- 失败处理：若缺 Flutter 依赖，改跑 `cargo build --release --lib` 先验证核心库，UI 构建后置到阶段 E

### 任务 A7：编译 Deskflow 基线
- 文件路径：`vendor/deskflow/build/`
- 要做的：依次执行
```bash
cmake -S vendor/deskflow -B vendor/deskflow/build -DCMAKE_BUILD_TYPE=Release
cmake --build vendor/deskflow/build --parallel
```
- 验证：两条命令退出码均为 0；`vendor/deskflow/build/bin/` 下存在 deskflow 可执行文件

### 任务 A8：记录延迟基线测量方法
- 文件路径：`docs/baseline.md`
- 要做的：追加以下测量步骤（后续每个优化任务都按它复测）
```markdown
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
```
- 验证：`grep -c '延迟测量方法' docs/baseline.md` 输出 `1`；`grep -c '分段延迟拆解' docs/baseline.md` 输出 `1`

### 任务 A9：配置编译缓存（CH-13 新增）
- 文件路径：`docs/baseline.md`
- 要做的：安装并启用 sccache，避免 B5 / C15 / D10 三次重编译 RustDesk 每次耗时 20–40min
```bash
cargo install sccache
# 写入项目 .cargo/config.toml
# [build]
# rustc-wrapper = "sccache"
```
- 验证：`sccache --show-stats` 输出非空；`docs/baseline.md` 含「编译缓存」
- 说明：RustDesk 与 Deskflow 的 target / build 目录在 vendor 下，注意缓存体积

### 任务 A10：建立最小 CI（CH-13 新增）
- 文件路径：`.github/workflows/ci.yml`（新建）
- 要做的：写入
```yaml
name: ci
on: [push, pull_request]
jobs:
  test:
    runs-on: windows-latest
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
      - run: cargo test --manifest-path mapping/Cargo.toml
      - run: cargo test --manifest-path handoff/Cargo.toml
      - run: cargo build --manifest-path bridge/Cargo.toml
```
- 验证：`test -s .github/workflows/ci.yml && grep -c 'cargo test' .github/workflows/ci.yml` 输出 ≥2
- 说明：CI 只覆盖三个自研 crate，不编译 vendor（避免 CI 超时）

---

## 阶段 B：单向远控打底

### 任务 B1：启动 RustDesk 自建中继（局域网）✅ 已完成（2026-12-06）
- 文件路径：`docs/baseline.md`
- 要做的：按 A6 产出的二进制，在两台机器分别启动 id 服务与中继服务，记录启动命令到 `docs/baseline.md` 的「启动命令」小节
- 验证：控制端能列出被控端 ID；`docs/baseline.md` 含「启动命令」

### 任务 B2：配置无人值守访问 ✅ 已完成（2026-12-06）
- 文件路径：`docs/baseline.md`
- 要做的：在被控端设置固定密码，控制端免交互连接；把密码存放方式记录为「仅本机环境变量 `KVM_PEER_PASSWORD`」
- 验证：断网重连后一次连接成功，无需被控端点击确认

### 任务 B3：跑通首次延迟基线（未采样；测量路径已调整）
- 文件路径：`docs/baseline.md`
- 要做的：按 A8 方法测 20 次，把中位数写入「阶段 B 基线」小节
- 验证：`docs/baseline.md` 含 `阶段 B 基线` 且后面跟一个数字 + `ms`
- 进度（2026-12-07）：借 RustDesk 采样因两端不受控受阻（详见 baseline 更新 9）。测量路径改为自有应用内置埋点 + 脚本同步比对，方案见 `docs/LATENCY-MEASUREMENT-DESIGN.md`；待自有传输层具备埋点条件后执行，当前仍为未采样。

### 任务 B4：确认硬件编码链路生效（CH-07，延迟优化主路径）✅ 已完成（2026-12-06）
- 文件路径：`docs/baseline.md`
- 要做的：
  1. 被控端 RustDesk「设置 → 显示」启用 H.264 / H.265 硬件编码
  2. 记录编码器型号（NVENC / AMF / QSV）、显卡型号与驱动版本到「硬件编码」小节
  3. 若硬件编码不可用，记录降级原因，任务 B5 改走软件编码参数调优
- 验证：`docs/baseline.md` 含「硬件编码」小节且写明编码器型号
- 依据：RustDesk 的 hwcodec（NVENC/AMF/QSV）官方标注 latency-free，1080p 单帧编码 1–3ms；
  软件 x264 约十几毫秒。这是延迟的最大单项收益，优先级高于 B 帧 / 码控等软件编码参数。
- 注意：`BFrames` / `RC_METHOD` / `CBR` 是 FFmpeg/x264 符号，RustDesk 走 hwcodec 封装，
  直接 grep 大概率搜不到，不要在此处耗时。

### 任务 B5：应用编码配置并复测延迟
- 文件路径：`vendor/rustdesk/`、`docs/baseline.md`
- 要做的：若 B4 硬件编码已生效，本任务仅复测并记录；若降级到软件编码，则按原方案
  定位编码配置（`grep -rn 'BFrames\|bframes\|RC_METHOD\|CBR' vendor/rustdesk/src vendor/rustdesk/libs | head -20`），
  把 B 帧设为 0、码控设 CBR、GOP 设为 30，写成 `vendor/rustdesk/patches/low_latency.patch` 后应用。
  重新执行 A6 编译，按 A8 复测，写入「阶段 B 调优后」小节
- 验证：编译退出码 0；`docs/baseline.md` 含「阶段 B 调优后」且数值 ≤ 基线
- 进度（2026-12-07）：与 B3 同路径调整——复测改在自有应用埋点方案下进行（`docs/LATENCY-MEASUREMENT-DESIGN.md`），当前未采样。

### 任务 B6：单屏坐标映射冒烟
- 文件路径：`tests/fixtures/single_1080p.json`（新建）
- 要做的：写入以下 JSON
```json
{
  "monitors": [
    { "id": "single", "rect": { "x": 0, "y": 0, "w": 1920, "h": 1080 }, "dpi": 96, "primary": true }
  ]
}
```
- 验证：`python -c "import json;json.load(open('tests/fixtures/single_1080p.json'));print('OK')"`

---

## 阶段 C：多屏坐标映射（自研核心 ①，全程 TDD）

> 坐标系约定：被控端 Windows 虚拟桌面坐标（主屏左上为原点，副屏可为负坐标）。
> `rect` 存放的**已是物理像素坐标**。注入时 SendInput 需要 0..=65535 归一化绝对坐标，
> 由 `to_sendinput()` 统一换算（见任务 C16），调用方须同时设置
> `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`。
> 采集端与注入端必须共用同一个 `VirtualDesktop` 矩阵，不能各算各的。
> ⚠️ 映射链路**不做任何 DPI 换算**：DPI 只影响 `rect` 的取值来源（由被控端采集时决定）。

### 任务 C1：建 mapping crate 并写第一个失败测试
- 文件路径：`mapping/Cargo.toml`、`mapping/src/lib.rs`（新建）
- 要做的：Cargo.toml 写入
```toml
[package]
name = "kvm-mapping"
version = "0.1.0"
edition = "2021"

[dependencies]
serde = { version = "1", features = ["derive"] }
serde_json = "1"
```
lib.rs 写入
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect { pub x: i32, pub y: i32, pub w: u32, pub h: u32 }

impl Rect {
    pub fn contains(&self, x: i32, y: i32) -> bool { unimplemented!() }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rect_contains_inside_point() {
        let r = Rect { x: 0, y: 0, w: 1920, h: 1080 };
        assert!(r.contains(100, 200));
        assert!(!r.contains(2000, 200));
    }
}
```
- 验证：`cd mapping && cargo test` **应失败**，错误含 `not implemented`（RED 确认）

### 任务 C2：实现 Rect::contains 让测试转绿
- 文件路径：`mapping/src/lib.rs`
- 要做的：把 `unimplemented!()` 替换为
```rust
x >= self.x && y >= self.y
    && x < self.x + self.w as i32
    && y < self.y + self.h as i32
```
- 验证：`cd mapping && cargo test` 全部通过（GREEN）

### 任务 C3：为多屏布局解析写失败测试
- 文件路径：`mapping/src/lib.rs`
- 要做的：在 lib.rs 追加类型定义（此时 methods 留 `unimplemented!()`）
```rust
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct Monitor {
    pub id: String,
    pub rect: Rect,
    pub dpi: u32,
    pub primary: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VirtualDesktop { pub monitors: Vec<Monitor> }

impl VirtualDesktop {
    pub fn from_json(s: &str) -> Self { unimplemented!() }
    pub fn bounds(&self) -> Rect { unimplemented!() }
    pub fn monitor_at(&self, x: i32, y: i32) -> Option<&Monitor> { unimplemented!() }
}
```
并在 tests 模块追加
```rust
#[test]
fn parses_dual_monitor_layout() {
    let d = VirtualDesktop::from_json(r#"{"monitors":[
        {"id":"a","rect":{"x":0,"y":0,"w":1920,"h":1080},"dpi":96,"primary":true},
        {"id":"b","rect":{"x":1920,"y":0,"w":2560,"h":1440},"dpi":144,"primary":false}
    ]}"#);
    assert_eq!(d.monitors.len(), 2);
    assert_eq!(d.bounds(), Rect { x: 0, y: 0, w: 4480, h: 1440 });
    assert_eq!(d.monitor_at(2000, 100).unwrap().id, "b");
}
```
- 验证：`cd mapping && cargo test` 失败（RED）

### 任务 C4：实现 VirtualDesktop 三个方法
- 文件路径：`mapping/src/lib.rs`
- 要做的：按此实现
```rust
impl VirtualDesktop {
    pub fn from_json(s: &str) -> Self { serde_json::from_str(s).unwrap() }
    pub fn bounds(&self) -> Rect {
        let min_x = self.monitors.iter().map(|m| m.rect.x).min().unwrap();
        let min_y = self.monitors.iter().map(|m| m.rect.y).min().unwrap();
        let max_x = self.monitors.iter().map(|m| m.rect.x + m.rect.w as i32).max().unwrap();
        let max_y = self.monitors.iter().map(|m| m.rect.y + m.rect.h as i32).max().unwrap();
        Rect { x: min_x, y: min_y, w: (max_x - min_x) as u32, h: (max_y - min_y) as u32 }
    }
    pub fn monitor_at(&self, x: i32, y: i32) -> Option<&Monitor> {
        self.monitors.iter().find(|m| m.rect.contains(x, y))
    }
}
```
- 验证：`cd mapping && cargo test` 全绿（GREEN）

### 任务 C5：为负坐标布局写失败测试
- 文件路径：`mapping/src/lib.rs`，测试夹具 `tests/fixtures/negative_origin.json`
- 要做的：夹具写入
```json
{"monitors":[
  {"id":"left","rect":{"x":-1920,"y":-200,"w":1920,"h":1080},"dpi":96,"primary":false},
  {"id":"main","rect":{"x":0,"y":0,"w":1920,"h":1080},"dpi":96,"primary":true}
]}
```
追加测试
```rust
#[test]
fn handles_negative_origin() {
    let s = std::fs::read_to_string("../tests/fixtures/negative_origin.json").unwrap();
    let d = VirtualDesktop::from_json(&s);
    assert_eq!(d.bounds(), Rect { x: -1920, y: -200, w: 3840, h: 1280 });
    assert_eq!(d.monitor_at(-1000, 0).unwrap().id, "left");
}
```
- 验证：`cd mapping && cargo test` 失败（RED）

### 任务 C6：修正测试夹具路径使负坐标用例转绿
- 文件路径：`mapping/src/lib.rs`
- 要做的：C4 的 `bounds()` 用 `max_x - min_x` 已正确处理负坐标，无需改实现；只需把 C5 测试里的 `read_to_string` 参数改为 `concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/fixtures/negative_origin.json")`，保证 cargo test 从任何工作目录都能找到夹具
- 验证：`cd mapping && cargo test` 全绿（GREEN）；若仍失败，读错误输出定位后一次修好，不做试错补丁

### 任务 C7：为视口缩放写失败测试（letterbox）
- 文件路径：`mapping/src/lib.rs`
- 要做的：追加
```rust
#[derive(Debug, Clone, Copy)]
pub struct Viewport { pub width: u32, pub height: u32 }

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform { pub scale: f64, pub offset_x: f64, pub offset_y: f64 }

pub fn fit_transform(bounds: Rect, vp: Viewport) -> Transform { unimplemented!() }

#[test]
fn letterbox_transform() {
    let t = fit_transform(Rect { x: 0, y: 0, w: 3840, h: 1080 }, Viewport { width: 1920, height: 1080 });
    assert_eq!(t.scale, 0.5);
    assert_eq!(t.offset_x, 0.0);
    assert_eq!(t.offset_y, 270.0);
}
```
- 验证：`cd mapping && cargo test` 失败（RED）

### 任务 C8：实现 fit_transform
- 文件路径：`mapping/src/lib.rs`
- 要做的：
```rust
pub fn fit_transform(bounds: Rect, vp: Viewport) -> Transform {
    let scale = (vp.width as f64 / bounds.w as f64)
        .min(vp.height as f64 / bounds.h as f64);
    let offset_x = (vp.width as f64 - bounds.w as f64 * scale) / 2.0;
    let offset_y = (vp.height as f64 - bounds.h as f64 * scale) / 2.0;
    Transform { scale, offset_x, offset_y }
}
```
- 验证：`cd mapping && cargo test` 全绿（GREEN）

### 任务 C9：为客户端→被控端坐标映射写失败测试（CH-01 修正）
- 文件路径：`mapping/src/lib.rs`
- 要做的：追加
```rust
pub fn client_to_host(d: &VirtualDesktop, vp: Viewport, px: f64, py: f64) -> Option<(i32, i32)> { unimplemented!() }

#[test]
fn maps_client_to_second_monitor() {
    let d = VirtualDesktop::from_json(r#"{"monitors":[
      {"id":"a","rect":{"x":0,"y":0,"w":1920,"h":1080},"dpi":96,"primary":true},
      {"id":"b","rect":{"x":1920,"y":0,"w":1920,"h":1080},"dpi":144,"primary":false}
    ]}"#);
    let vp = Viewport { width: 1920, height: 540 };
    let p = client_to_host(&d, vp, 1500.0, 270.0).unwrap();
    assert_eq!(p, (3000, 540));
}
```
- 验证：`cd mapping && cargo test` 失败（RED）
- 推导（已复算）：bounds 3840×1080，视口 1920×540 → scale=0.5，offset=(0,0)；
  `(1500,270) → (3000,540)`，落在显示器 b 内。
- ⚠️ 原期望值 `(3000, 0)` 是错的：`py=270` 经 scale=0.5 映射应得 `vy=540`。

### 任务 C10：实现 client_to_host 并转绿（CH-02 / CH-04 修正）
- 文件路径：`mapping/src/lib.rs`
- 要做的：
```rust
/// 视口像素坐标 → 被控端虚拟桌面物理像素坐标。
/// `rect` 已是物理像素（Windows 虚拟桌面坐标），SendInput 也需要物理像素，
/// 因此不做任何 DPI 换算。DPI 只影响 `rect` 的取值来源，不参与映射。
pub fn client_to_host(d: &VirtualDesktop, vp: Viewport, px: f64, py: f64) -> Option<(i32, i32)> {
    let b = d.bounds();
    let t = fit_transform(b, vp);
    let vx = ((px - t.offset_x) / t.scale) as i32 + b.x;
    let vy = ((py - t.offset_y) / t.scale) as i32 + b.y;
    if vx < b.x || vy < b.y || vx >= b.x + b.w as i32 || vy >= b.y + b.h as i32 {
        return None;
    }
    d.monitor_at(vx, vy)?;
    Some((vx, vy))
}
```
- 验证：`cd mapping && cargo test` 全绿（GREEN）
- 自检：返回值即为虚拟桌面物理像素，**不做 DPI 缩放**；`bounds()` 缓存为局部变量 `b`，避免重复遍历
- ⚠️ 原实现按 `dpi/96` 缩放是**双重缩放**：`rect` 与 SendInput 都用物理像素，再除一次会让
  144dpi 屏上的坐标偏到 `(2640, 360)`，与 C9 期望值永不匹配。

### 任务 C11：为越界与黑边点击写失败测试（CH-03 修正）
- 文件路径：`mapping/src/lib.rs`
- 要做的：追加
```rust
#[test]
fn letterbox_click_returns_none() {
    // 双屏横排 3840x1080，视口 1920x1080 → scale=0.5, offset_y=270
    // 上方 0..270 为黑边区，点击 py=10 落在黑边内，应返回 None
    let d = VirtualDesktop::from_json(r#"{"monitors":[
      {"id":"a","rect":{"x":0,"y":0,"w":1920,"h":1080},"dpi":96,"primary":true},
      {"id":"b","rect":{"x":1920,"y":0,"w":1920,"h":1080},"dpi":96,"primary":false}
    ]}"#);
    let vp = Viewport { width: 1920, height: 1080 };
    assert_eq!(client_to_host(&d, vp, 100.0, 10.0), None);
}
```
- 验证：`cd mapping && cargo test` 失败（RED）
- ⚠️ 原用例用单屏 1920×1080 + 视口 1920×1080，等比时**不存在黑边**，点击必然有效，
  断言 `None` 永远失败。必须用有黑边的布局。

### 任务 C12：验证越界用例转绿（CH-04，由实现任务转为验证任务）
- 文件路径：`mapping/src/lib.rs`
- 要做的：越界判定已合并进 C10 的 `client_to_host`，本任务**无需再改代码**，只做验证。
  若 C11 仍为 RED，读错误输出确认是越界判定缺失还是布局问题，一次修好，不做试错补丁
- 验证：`cd mapping && cargo test` 全绿（GREEN）；`grep -c 'vx < b.x' mapping/src/lib.rs` 输出 ≥1

### 任务 C13：写拓扑变化重协商测试
- 文件路径：`mapping/src/lib.rs`，夹具 `tests/fixtures/topology_changed.json`
- 要做的：夹具写一个单屏 1280x720、dpi 120 的布局；追加测试断言 `bounds()` 与 `client_to_host()` 在换布局后结果变化
- 验证：`cd mapping && cargo test` 全绿；`grep -c topology_changed mapping/src/lib.rs` 输出 ≥1
- ⚠️ 本任务只覆盖"换了布局后结果变化"。**检测拓扑变化**由 RustDesk 底座 `display_service`（300ms 轮询 + `sync_peer_info`）提供，2026-12-07 已用 `node tests/display-topology-chain.cjs` 逐环核实 22 条断言全过，确认不需另写 WM_DISPLAYCHANGE 监听（此前判断为误判）。重协商瞬间的坐标跳变（C17-09）仍属真机 GUI 冒烟范畴，未做。见任务 C17。

### 任务 C14：把 mapping 接入 RustDesk 事件处理 ✅ 已完成（2026-12-05，方案 A1 重新定义）
- 文件路径：`vendor/rustdesk/patches/mapping_integration.patch`、`docs/C14-mapping-audit.md`
- **原设计作废（CH-17）**：原计划要求插入 `client_to_host` + `to_sendinput`，
  但审计发现这两层换算 RustDesk 都已实现——客户端 `_handlePointerDevicePos`
  已做视口→远端换算（`input_model.dart:2347-2404`），服务端 `enigo::mouse_move_to`
  已做 0–65535 归一化（`win_impl.rs:145`）。按原计划插入会造成**三重换算**，光标乱飞。
  且 RustDesk 已有「全部显示器」模式（`kAllDisplayValue = -1`），
  `displaysRect()` 算的就是并集 bounds，跨屏连续映射本就具备。
- **改为（方案 A1）**：客户端侧补「显示器命中校验」，填补真实缺口——
  `getPointInRemoteRect` 只校验 `rect`（并集 bounding box），不校验点是否落在实际显示器内。
  非矩形布局（两屏高度不同）下 box 内存在「空洞」，命中空洞的坐标发给服务端后
  enigo 归一化会落在无显示器区域，表现为光标跳变/点击失效。
  语义对齐 `mapping::client_to_host` 的 `monitor_at`。
- **实现**：新增 `_kvmDisplays` getter + `_kvmPointOnMonitor(x, y)`，
  在 `return getPointInRemoteRect(...)` 前调用，未命中则丢弃事件。
  两处保护：单屏（`displays.length <= 1`）不校验以避免回归；mouse-up 例外以免远端残留按下状态。
  改动 38 行新增，无删除。
- **未采纳**：DPI `useDisplayScale` 取值修正——服务端 `scale` 在 Windows 恒为 1.0
  （仅 macOS/Linux 填充），该参数在 Windows 路径无实际影响。
- 验证：`test -s vendor/rustdesk/patches/mapping_integration.patch && echo OK`
  ✅ 已验证：`git apply --check` 通过，vendor 已还原干净，标识符可达性已核对源码。
  ⚠️ **Dart 静态分析未执行**（本机无 dart/flutter）；真实双屏行为属 C15。
- 依赖：C10、C16 完成
- 详见：`docs/C14-mapping-audit.md`（完整证据链与逐项对照）

### 任务 C15：应用 patch 并做真实多屏冒烟（✅ 完成）
- 文件路径：`vendor/rustdesk/`、`docs/baseline.md`
- 要做的：`git -C vendor/rustdesk apply patches/mapping_integration.patch`，重新编译，按 A8 复测，写入「阶段 C 多屏」小节
- 验证：编译退出码 0；`docs/baseline.md` 含「阶段 C 多屏」；真实两屏下鼠标跨屏无跳变、延迟 ≤ 30ms
- **进度（2026-12-06）**：
  - ✅ 第一步完成：patch 已应用；安装 Flutter 3.24.5 + 自定义 Windows 引擎 + frb 桥接生成，
    `python build.py --flutter --skip-portable-pack` 编译成功（CARGO 0 / Flutter build 0），
    `app.so` 中检出 `_kvmPointOnMonitor` / `_kvmDisplays`，确认 Dart patch 进入 AOT 产物。
  - ✅ 第二步完成：宿主客户端已替换为最终产物（C14 patch + manifest `system` DPI 感知），
    真实混合 DPI 双屏冒烟通过：跨屏 382px 跳变消除（纵向大跳变 0 次），
    点击单向延迟中位数 22.95ms（≤30ms）。见 `docs/baseline.md` 更新 8。
  - 详见 `.workbuddy/memory/2026-12-06.md` C15 路径 A 与 C15 跨屏跳变修复小节。

### 任务 C16：物理像素 → SendInput 归一化（CH-05 新增，全程 TDD）
- 文件路径：`mapping/src/lib.rs`
- 要做的：先写失败测试
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Normalized { pub x: u16, pub y: u16 }

/// 虚拟桌面物理像素 → SendInput 的 0..=65535 归一化绝对坐标。
/// 调用方必须同时设置 MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK。
pub fn to_sendinput(bounds: Rect, px: i32, py: i32) -> Normalized { unimplemented!() }

#[test]
fn normalizes_to_65535_range() {
    let b = Rect { x: 0, y: 0, w: 3840, h: 1080 };
    assert_eq!(to_sendinput(b, 0, 0), Normalized { x: 0, y: 0 });
    assert_eq!(to_sendinput(b, 3839, 1079), Normalized { x: 65535, y: 65535 });
}

#[test]
fn normalizes_monotonically() {
    let b = Rect { x: 0, y: 0, w: 3840, h: 1080 };
    let a = to_sendinput(b, 1000, 500);
    let c = to_sendinput(b, 2000, 600);
    assert!(c.x > a.x && c.y > a.y);
}

#[test]
fn normalizes_clamps_out_of_bounds() {
    let b = Rect { x: 0, y: 0, w: 3840, h: 1080 };
    assert_eq!(to_sendinput(b, -500, -500), Normalized { x: 0, y: 0 });
    assert_eq!(to_sendinput(b, 99999, 99999), Normalized { x: 65535, y: 65535 });
}

#[test]
fn normalizes_with_negative_origin() {
    let b = Rect { x: -1920, y: -200, w: 3840, h: 1280 };
    assert_eq!(to_sendinput(b, -1920, -200), Normalized { x: 0, y: 0 });
    assert_eq!(to_sendinput(b, 1919, 1079), Normalized { x: 65535, y: 65535 });
}
```
- 实现：
```rust
pub fn to_sendinput(bounds: Rect, px: i32, py: i32) -> Normalized {
    let w = (bounds.w as i64 - 1).max(1);
    let h = (bounds.h as i64 - 1).max(1);
    let x = ((px as i64 - bounds.x as i64) * 65535 + w / 2) / w;
    let y = ((py as i64 - bounds.y as i64) * 65535 + h / 2) / h;
    Normalized {
        x: x.clamp(0, 65535) as u16,
        y: y.clamp(0, 65535) as u16,
    }
}
```
- 验证：`cd mapping && cargo test` 全绿（GREEN）
- 自检：用 `i64` 防止 `3840 * 65535` 溢出；四舍五入而非截断；clamp 兜底越界
- ⚠️ 不要断言「中点映射到 32768」：归一化把 `[0, w-1]` 映射到 `[0, 65535]`，
  几何中点 `(1920, 540)` 实际得到 `(32776, 32798)`。用边界 + 单调性断言更稳。
- 依据：SendInput 在 `MOUSEEVENTF_ABSOLUTE` 下要求 dx/dy 为 0–65535 归一化值；
  直接传像素会被 Windows 当成相对位移，光标几乎不动 → 多屏 KVM 最典型的"鼠标漂移"症状。

### 任务 C17：平台权限与 DPI 感知基线（CH-12 新增）✅ 已完成（2026-12-06）
- 文件路径：`docs/platform-notes.md`（新建）
- 要做的：逐项实测并记录
```markdown
## DPI 感知
- 被控端进程必须声明 Per-Monitor DPI Aware V2，否则 Windows 会系统级缩放坐标，
  与 `rect` 物理像素不一致
- 验证：GetDpiForWindow 返回值与显示器实际 DPI 一致

## 输入注入边界
- 管理员权限窗口（任务管理器、UAC 弹窗）：SendInput 无法注入到更高完整性级别进程
  → 需确认 RustDesk 服务端是否以 SYSTEM 权限运行
- 安全桌面（Ctrl+Alt+Del、锁屏）：无法注入，属已知限制
- 多用户会话：确认输入归属当前交互会话

## 混合 DPI
- 125% / 150% / 175% 混合布局下的边界取整行为
- 竖屏（90°/270°）下 rect 语义与坐标方向

## 拓扑变更检测
- 监听方式：WM_DISPLAYCHANGE / RegisterDeviceNotification
- 重协商瞬间的坐标跳变处理：切换期间丢弃输入事件，避免光标瞬移

## Windows 版本
- Win10 与 Win11 虚拟桌面行为差异
```
- 验证：`test -s docs/platform-notes.md && grep -c '^## ' docs/platform-notes.md` 输出 ≥5
  ✅ 已验证：核查表 11 项全处理（9 项真机实测 + 2 项判定场景外），C15 前置=已满足。
  关键结论：混合 DPI（100%/150%）下 `GetDpiForWindow` 与显示器一致、V1/V2 无偏移（无需改 V2）、
  普通权限 RustDesk 仍可注入管理员窗口、边界取整 1px、竖屏语义一致、多桌面输入归属正确。
  已知限制：安全桌面（Ctrl+Alt+Del/锁屏）无法注入。详见 `docs/c17-field-checklist.md`。
- 优先级：🟠 P1。**必须在 C15 真实多屏冒烟前完成**，否则权限类问题会伪装成映射 bug

---

## 阶段 D：切换状态一致性（自研核心 ②，全程 TDD）

### 任务 D1：定义切换状态机失败测试（CH-09 修正）
- 文件路径：`handoff/Cargo.toml`、`handoff/src/lib.rs`（新建）
- 要做的：Cargo.toml 同 C1（去掉 serde_json，保留 serde 可选）；lib.rs 写入
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner { Local, Remote }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side { Left, Right }

#[derive(Debug, Clone, Default)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,        // ← CH-10：补 Win 键
    pub mouse_left: bool, // ← CH-10：补鼠标按键，防拖拽状态残留
    pub mouse_right: bool,
}

pub struct Handoff {
    pub owner: Owner,
    pub modifiers: Modifiers,
    pub clipboard_owner: Owner,
    last_seq: u64,        // ← CH-09：幂等保护
}

impl Handoff {
    pub fn new() -> Self { unimplemented!() }
    /// 返回 Some(new_owner) 表示已切换；None 表示重复 seq，已忽略。
    pub fn switch(&mut self, seq: u64) -> Option<Owner> { unimplemented!() }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn switch_flips_owner() {
        let mut h = Handoff::new();
        assert_eq!(h.switch(1), Some(Owner::Remote));
        assert_eq!(h.switch(2), Some(Owner::Local));
    }

    #[test]
    fn duplicate_seq_is_ignored() {
        let mut h = Handoff::new();
        assert_eq!(h.switch(5), Some(Owner::Remote));
        assert_eq!(h.switch(5), None);          // 重发，不重复切换
        assert_eq!(h.owner, Owner::Remote);
    }
}
```
- 验证：`cd handoff && cargo test` 失败（RED）
- 依据：IPC 协议（D7）规定 seq + ack + 200ms 重发。若 `switch()` 无 seq 去重，
  ack 丢失 → 重发 → 二次 switch → **控制权被意外切回**。

### 任务 D2：实现状态机基础（CH-09 修正）
- 文件路径：`handoff/src/lib.rs`
- 要做的：
```rust
impl Handoff {
    pub fn new() -> Self {
        Self {
            owner: Owner::Local,
            modifiers: Modifiers::default(),
            clipboard_owner: Owner::Local,
            last_seq: 0,
        }
    }

    pub fn switch(&mut self, seq: u64) -> Option<Owner> {
        if seq == self.last_seq {
            return None;   // 幂等：重发包直接忽略
        }
        self.last_seq = seq;
        self.owner = match self.owner {
            Owner::Local => Owner::Remote,
            Owner::Remote => Owner::Local,
        };
        Some(self.owner)
    }
}
```
- 验证：`cd handoff && cargo test` 全绿（GREEN）

### 任务 D3：为修饰键粘滞写失败测试（CH-10 修正）
- 文件路径：`handoff/src/lib.rs`
- 要做的：追加
```rust
#[derive(Debug, Clone, PartialEq)]
pub enum HandoffEvent { InjectKeyUp(Key), ReleaseMouseButtons, RestoreFocus }

impl Handoff {
    pub fn on_switch_with_modifiers(&mut self, seq: u64) -> Vec<HandoffEvent> { unimplemented!() }
}

#[test]
fn releases_held_modifiers_on_switch() {
    let mut h = Handoff::new();
    h.modifiers.ctrl = true;
    h.modifiers.alt = true;
    h.modifiers.win = true;
    h.modifiers.mouse_left = true;
    let events = h.on_switch_with_modifiers(1);
    assert!(events.contains(&HandoffEvent::InjectKeyUp(Key::Ctrl)));
    assert!(events.contains(&HandoffEvent::InjectKeyUp(Key::Alt)));
    assert!(events.contains(&HandoffEvent::InjectKeyUp(Key::Win)));
    assert!(events.contains(&HandoffEvent::ReleaseMouseButtons));
    assert!(events.contains(&HandoffEvent::RestoreFocus));
    assert!(!h.modifiers.ctrl && !h.modifiers.alt && !h.modifiers.win);
    assert!(!h.modifiers.mouse_left);
}
```
- 验证：`cd handoff && cargo test` 失败（RED）
- ⚠️ 原设计用 `&'static str` 只能承载编译期字面量，**无法运行时映射扫描码**，
  D9 接入 Deskflow 时会立刻暴露。改用 `Key` 枚举后可映射到 Windows 虚拟键码。
- 新增 `Key` 枚举定义见 D4。

### 任务 D4：实现修饰键释放（CH-10 修正）
- 文件路径：`handoff/src/lib.rs`
- 要做的：
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key { Ctrl, Alt, Shift, Win }

impl Key {
    /// 映射到 Windows 虚拟键码，供 SendInput 的 wVk 使用
    pub fn to_vk(self) -> u16 {
        match self {
            Key::Ctrl => 0x11,   // VK_CONTROL
            Key::Alt => 0x12,    // VK_MENU
            Key::Shift => 0x10,  // VK_SHIFT
            Key::Win => 0x5B,    // VK_LWIN
        }
    }
}

pub fn on_switch_with_modifiers(&mut self, seq: u64) -> Vec<HandoffEvent> {
    let mut events = Vec::with_capacity(6);
    if self.modifiers.ctrl  { events.push(HandoffEvent::InjectKeyUp(Key::Ctrl)); }
    if self.modifiers.alt   { events.push(HandoffEvent::InjectKeyUp(Key::Alt)); }
    if self.modifiers.shift { events.push(HandoffEvent::InjectKeyUp(Key::Shift)); }
    if self.modifiers.win   { events.push(HandoffEvent::InjectKeyUp(Key::Win)); }
    if self.modifiers.mouse_left || self.modifiers.mouse_right {
        events.push(HandoffEvent::ReleaseMouseButtons);
    }
    self.modifiers = Modifiers::default();
    self.switch(seq);
    events.push(HandoffEvent::RestoreFocus);
    events
}
```
- 验证：`cd handoff && cargo test` 全绿（GREEN）
- 自检：`Vec::with_capacity` 避免热路径多次重分配

### 任务 D5：为剪贴板方向写失败测试
- 文件路径：`handoff/src/lib.rs`
- 要做的：追加
```rust
pub fn on_clipboard_changed(&mut self, writer: Owner) -> Vec<HandoffEvent> { unimplemented!() }

#[test]
fn clipboard_follows_owner() {
    let mut h = Handoff::new();
    h.switch(1);
    let events = h.on_clipboard_changed(Owner::Remote);
    assert_eq!(h.clipboard_owner, Owner::Remote);
    assert!(events.is_empty());
}
```
- 验证：`cd handoff && cargo test` 失败（RED）
- 注意：`switch()` 已带 seq 参数（CH-09）

### 任务 D6：实现剪贴板归属
- 文件路径：`handoff/src/lib.rs`
- 要做的：
```rust
pub fn on_clipboard_changed(&mut self, writer: Owner) -> Vec<HandoffEvent> {
    self.clipboard_owner = writer;
    Vec::new()
}
```
- 验证：`cd handoff && cargo test` 全绿（GREEN）

### 任务 D7：写桥接协议文档
- 文件路径：`docs/ipc-protocol.md`（新建）
- 要做的：写入
```markdown
# IPC 协议（localhost TCP 127.0.0.1:38117，换行分隔 JSON）

- 控制端 → 被控端：`{"type":"switch","to":"remote","seq":1}`、`{"type":"keyup","key":"ctrl","seq":2}`
- 被控端 → 控制端：`{"type":"state","owner":"local|remote","seq":1}`、`{"type":"clipboard","owner":"local|remote","seq":2}`
- 所有消息带 `"seq": <u64>`，接收方回 `{"type":"ack","seq":<u64>}`，超时 200ms 重发一次
- **接收方必须按 seq 去重**：重复 seq 直接回 ack，不重复执行（见 handoff::switch 的幂等保护）
- 连接建立后先发 `{"type":"hello","role":"controller|controlled"}`，用于识别对端角色

## 仲裁规则
同一时刻只有一方持有控制权；热键触发后先发 keyup 释放修饰键，再发 switch，收到 ack 后切焦点。
收到未知 seq 或重复 seq 时，只回 ack，不改变状态。

## 传输注意
- 必须设置 `TCP_NODELAY`：键鼠事件是小包，Nagle 会引入约 40ms 延迟
- 200ms 重发对 KVM 切换偏长，若实测感知明显可下调到 50–80ms（记录到 baseline.md）
```
- 验证：`test -s docs/ipc-protocol.md && echo OK`；`grep -c 'seq' docs/ipc-protocol.md` 输出 ≥4

### 任务 D8：实现桥接服务端骨架（CH-11 修正）
- 文件路径：`bridge/src/main.rs`（新建）
- 要做的：写入最小 TCP 监听 + JSON 行解析（用 `std::net::TcpListener`，绑定 `127.0.0.1:38117`），
  设置 `TCP_NODELAY`，收到 `switch` 后调用 `handoff::Handoff::on_switch_with_modifiers(seq)`，
  把返回的事件逐条发回对端，并回 `ack`
- 验证：`cd bridge && cargo build` 退出码 0；冒烟方式二选一：
  - 集成测试：`bridge/tests/smoke.rs` 用 `std::net::TcpStream` 发包，断言收到 ack 与 state
  - PowerShell（Windows 无 `nc`）：
    ```bash
    powershell -Command "$c=New-Object System.Net.Sockets.TcpClient('127.0.0.1',38117);$s=$c.GetStream();$w=New-Object System.IO.StreamWriter($s);$w.WriteLine('{\"type\":\"switch\",\"to\":\"remote\",\"seq\":1}');$w.Flush();$r=New-Object System.IO.StreamReader($s);$r.ReadLine()"
    ```
- ⚠️ 原验证命令用了 `nc`，Windows 默认不自带；且实现描述里没提 seq/ack 处理，
  验证却要求"能收到 ack"，两者不匹配。

### 任务 D9：接入 Deskflow 热键 ✅ 已完成（2026-12-05）
- 文件路径：`vendor/deskflow/patches/handoff_hook.patch`
- 要做的：定位热键处理，在切换回调里先向 bridge 发 keyup 事件再发 switch；写成 patch
- **实际 hook 点**（不在 `onHotKey`，而在切换动作执行处 `src/lib/server/InputFilter.cpp`）：
  - `SwitchToComputerAction::perform`
  - `SwitchInDirectionAction::perform`
  - `SwitchToNextComputerAction::perform`

  三处均调用 `kvmNotifySwitch()`，按协议顺序发 `hello` → `keyup` → `switch`。
  patch 内含原生 socket 客户端（127.0.0.1:38117 + TCP_NODELAY），bridge 未启动时静默失败，
  不中断 Deskflow 自身切换流程。未改 CMake（`InputFilter.cpp` 已在编译列表）。
- 验证：`test -s vendor/deskflow/patches/handoff_hook.patch && echo OK`
  ✅ 已验证：patch 147 行 / 4 个 hunk / 3 个 hook 点；`git apply` 与 `--reverse` 均成功
- 注意：上游文件为 **CRLF**，patch 生成与还原时须保持换行符一致，否则整文件被判为差异

### 任务 D10：应用 patch 并冒烟切换
- 文件路径：`vendor/deskflow/`
- 要做的：`git apply --directory=vendor/deskflow vendor/deskflow/patches/handoff_hook.patch`，重新执行 A7 编译
- **命令修正（CH-16）**：`vendor/deskflow` **不是 git 仓库**（无 `.git`，仅 `COMMIT` 锁文件记录
  `554230c`），原计划的 `git -C vendor/deskflow apply` 会失败。改用主仓库
  `git apply --directory=vendor/deskflow`。
- 验证：编译退出码 0；按住 Ctrl 切到远端再切回，远端无残留 Ctrl 按下
- 进度（2026-12-07，无 GUI 部分完成）：patch 已应用（`git apply --reverse --check --directory=vendor/deskflow` 通过），源码 `InputFilter.cpp:89` 含 `htons(38117)` hook；在 VS 2022 BuildTools vcvars64 环境下重编，`deskflow-core.exe` 与 `InputFilter.cpp.obj` 于 patch 之后重新生成（22:23 > 20:41），主目标 `cmake --build ... deskflow` 退出码 0。`cargo test -p kvm-handoff -p kvm-bridge --locked --offline` 42 测试全过、无回归。
  - 边界：`deskflow.exe` 未重新链接（CMake 判为最新），hook 在 `deskflow-core.exe` 内；全量 nmake 卡在测试目标 `ServerProxyTests` 缺 `version.lib`（SDK 库路径问题，不影响主程序）。
  - 真机冒烟探查（2026-12-07）：agent 在交互会话 1、SendInput/GetAsyncKeyState 可用，VM 可经 vmrun 启动（探查后已关机复原）。当时记三处阻塞，现已全部解除/纠正，见下。
  - 阻塞 2 已修复（2026-12-07）：bridge 加 `KeyInjector` + `Win32Injector`，生成 `InjectKeyUp` 时就地 `SendInput(VK_* up)` 释放本机残留修饰键；新增 7 条测试（4 集成 + 3 单测）+ SendInput 运行时自检均绿，49 条 bridge/handoff 测试无回归。详见更新 13。
  - 阻塞 1 系误判、阻塞 3 已恢复（2026-12-07 夜）：① 查清 `kvmNotifySwitch()` 在 `SwitchToNextComputerAction::perform()` 中无条件调用，hook 发 IPC 不依赖"≥2 台 computer"判定，单机 server（最小配置 + `Control+ScrollLock`）即可触发，无需搭双机；③ GUI 自动化通道报 `Unknown MCP connectionId` 是会话级 MCP 句柄失效，用户重开 WorkBuddy 后 computer-use + 预览均恢复。详见更新 14。
  - 分段真机验证通过、端到端一度失败（2026-12-07 夜）：触发端、消费端、精确重放、deskflow 运行时手动 IPC 均真机通过；唯 `真按热键 → hook → bridge → 宿主 Ctrl 变 FREE` 失败，换 F12 末键同样失败。详见更新 14。
  - **D59 根因修复 + 端到端通过（2026-12-07 深夜）**：在 bridge 加临时文件 trace 抓到真相——hook 只送达 `hello seq=0`，keyup/switch 同连接后续消息全丢。根因：`handle_client` 写回 ack 用 `?`，而真实 hook 发完即 close、从不读响应，对端关闭后写 ack 返回 `WSAECONNABORTED(10053)`，`?` 提前 return 吞掉了缓冲里未读的 keyup/switch。此前怀疑的 seq=0 幂等、三连接乱序、ScrollLock toggle、stderr 管道堵塞均非根因（逐一排除）。修复：回包写入改 best-effort（失败只记录、不中断读取循环），物理注入不依赖 socket 照常执行。TDD 新增 `hook_fire_and_forget_without_reading_ack_still_injects_ctrl`（RED→GREEN），全套 50 测试全绿；`tests/d10-e2e.ps1` 端到端连续 5 次 PASS（Ctrl HELD→FREE，含负面对照）。**D10 完成，验收"热键切换"勾选 ✅**。详见 `docs/baseline.md` 更新 15。03:46 另按三连接 patch 基线重编 `deskflow-core.exe`，hook 三条 IPC 正常、端到端再连续 5 次 PASS，连接模式边界消除。
  - 遗留（非 D10 阻塞）：双机交替切换 10 轮、焦点丢失/剪贴板方向的真机集成验收，归入阶段 F 验收 G4，不在 D10 单机冒烟范围。

### 任务 D11：Owner 二值 → N 值 seat 泛化 ✅ 已完成（2026-12-06）
- 文件路径：`handoff/src/lib.rs`、`handoff/tests/seat.rs`
- 要做的：引入 `Seat`/`LOCAL_SEAT`/`DEFAULT_SEAT_LIMIT`；`Handoff` 加 `seat` 与可配 `seat_limit`；新增 `switch_to(seq, seat)`，保留旧 `switch(seq)` 二值兼容
- 验证：`cargo test -p kvm-handoff --test seat`（10 测试）+ 旧 lib 测试（5）全过；`switch_to` 越界/重复 seq 均返回 None
- 说明：对应需求缺口 B2。seat 0 = 本机，上限默认 3 台（本机 + 2 被控），`with_seat_limit()` 可配

### 任务 D12：bridge 协议支持带座位的切换 ✅ 已完成（2026-12-06）
- 文件路径：`bridge/src/lib.rs`、`bridge/tests/protocol.rs`、`docs/ipc-protocol.md`
- 要做的：新增 `{"type":"switch_to","seat":N,"seq":N}`；`state` 响应增加 `seat` 字段（保留 `owner` 兼容）；旧 `switch` 照常翻转
- 验证：`cargo test -p kvm-bridge --test protocol`（6 测试，含跨连接 seq 幂等、越界拒绝、keyup 联动）全过
- 说明：对应需求缺口 B3。缺 seat 或越界座位只回 ack、不改状态

### 任务 D13：座位表与自生成设备身份 ✅ 已完成（2026-12-06）
- 文件路径：`handoff/src/seat_table.rs`、`handoff/tests/seat_table.rs`
- 要做的：`SeatTable` 实现设备 GUID ↔ seat 绑定、掉线保号、同 GUID 重连恢复原号、上限可配；`new_device_id()` 生成进程内唯一 ID
- 验证：`cargo test -p kvm-handoff --test seat_table`（10 测试）全过；全 workspace 47 测试无回归
- 说明：对应需求缺口 B1。掉线座位**保留不复用**（否则原设备重连丢号）；GUID 当前为时间+计数器，G9 配置层可换 UUID v4

---

## 阶段 E：公网与验收（后置）

### 任务 E1：开启 RustDesk 打洞（配置层完成，异地验证待办）
- 文件路径：`docs/baseline.md`
- 要做的：在两端配置同一中继服务器，关闭「仅局域网」限制，记录配置到「公网配置」小节
- ✅ 已完成（2026-12-06）：自建中继、两端同 Key、防火墙 Any profile、`ALWAYS_USE_RELAY=N` 已核实并写入 `docs/baseline.md`「公网配置」。RustDesk 1.5.3 源码无 `only-lan` / `lan-only` 配置键，`enable-lan-discovery` 只控发现不控连接范围，故无“仅局域网”开关可关。
- 验证：配置层已验证；**异地/不同网络连通性待办**——现场 VM 关机且只有单一局域网，未构造异地环境，不把配置就绪写成异地验证通过。

### 任务 E2：公网延迟复测（链路 RTT 已采样，端到端未采样）
- 文件路径：`docs/baseline.md`
- 要做的：按 A8 方法在公网环境测 20 次，写入「公网基线」小节
- ✅ 已完成（2026-12-06 夜）：公网出口可达（`14.23.213.44`）；对官方中继 `rs-ny.rustdesk.com` 注册链路做了 20 次 TCP 握手采样，剔除 RTO 离群后 21116 中位数 264.79ms、21118 中位数 264.91ms，ICMP 261ms 交叉印证。脚本 `build-deps/flutter/c15/e2_public_rtt.py`、数据 `e2_public_rtt.json`。
- 边界：该数字是公网链路 RTT（网络层），非 A8 端到端 KVM 点击→画面延迟。端到端受限于两端物理同址、自建中继未暴露公网、官方中继 21117/21119 被拒，未采样，如实标注。
- 验证：`docs/baseline.md`「公网基线」含数字与采样边界说明。

### 任务 E3：自适应码率开关（判定完成，不写 patch）
- 文件路径：`vendor/rustdesk/patches/adaptive_bitrate.patch`
- 要做的：按 E2 延迟结果，定位码率配置，公网时启用自适应码率，写成 patch
- ✅ 已完成（2026-12-06）：`vendor/rustdesk/src/server/video_qos.rs:402` 显示 `enable-abr` 默认启用（仅 `N` 关闭），两端配置未写 `N`，故自适应码率已在生效路径。E2 未采样，无公网延迟结果可支撑新增 patch；本轮不生成 `adaptive_bitrate.patch`，也不伪装 patch 验证通过。详见 `docs/baseline.md`「自适应码率判定」。

### 任务 E4：最终验收清单 ✅ 已完成（2026-12-06）
- 文件路径：`docs/acceptance.md`（新建）
- 要做的：写入以下验收项并逐项打勾
```markdown
- [ ] 局域网单屏：延迟 ≤ 30ms，鼠标无漂移
- [ ] 局域网多屏不同 DPI：跨屏无跳变，坐标映射正确
- [ ] 热键切换：无粘键、无焦点丢失、剪贴板方向正确
- [ ] 拓扑变化（插拔屏）：自动重协商，无需重启
- [ ] 公网：能连接，延迟记录在案
```
- 验证：`grep -c '\- \[ \]' docs/acceptance.md` 输出 `5`。五项基础勾选框保留未勾选，逐项以“当前核验”行写明证据：2 项通过（局域网单屏、多屏 DPI）、2 项未通过（热键真机冒烟、公网）、1 项代码闭环已核实但真机冒烟未做（拓扑插拔，`node tests/display-topology-chain.cjs` 22 条断言全过），不以勾选框状态掩盖缺口。

---

## 阶段 F：应用映射（CH-19，实施中）

> **索引章节**。完整任务定义、代码骨架、依赖图与验收标准见 `docs/APP-MAPPING-DESIGN.md`，此处只列锚点。
> 前提：KVM 整屏能力（A–E）保留不删，F 是叠加不是替换。
> **2026-12-07 起步**：F1/F2 完成（公共类型下沉 mapping + window_to_host）；F3 纯逻辑与协议类型、F6 帧传输、F8/F9 输入与三态仲裁、F4 采集策略层、F16 面板数据层、F17 Launch 纯逻辑、F18 白名单管理、F10 窗口树合成、F11 边界状态机、F13 权限判定（含设计纠偏）、协议-状态映射表 + F15 验收脚本骨架、F3 bridge 路由接入、WGC WinRT interop 接通（windows 0.101 升级，两个缺口已解决并编译验证）、FrameArrived 回调 + staging 纹理读取、F3 真窗口枚举 + app_list 真实清单均完成（appstream 112 测试默认 / 114 测试 wgc-real、bridge 35 测试全过）；F12 经 C15 实测纠偏为"不产 vendor patch"；F13 三处设计错误已纠偏（UIPI 方向写反 / C17-04 实测推翻管理员窗口不可注入假设 / 安全桌面与 IL 无关）；F15 验收清单骨架见 `docs/F-ACCEPTANCE-CHECKLIST.md`。详见 `docs/F-APP-MAPPING-IMPLEMENTATION.md`。D10 会话已收尾（D59 根因修复 + D10 端到端真机通过）；F4 全链已接通（interop + FrameArrived + staging 纹理读取），F3 真枚举经 WindowListProvider 接入 app_list（无 provider fail-closed），真机枚举/抓帧仍待 GUI 会话验收。全套回归 191 项全绿。**2026-12-07 补充**：launcher 接线完成——`kvm-appstream` 依赖（纯逻辑）、面板数据层 + TCP 传输薄壳、6 个 app_* Tauri 命令、主窗口「应用映射」入口 + 独立面板窗口 `app-panel.html`（文案照 STATES.md §2，fail-closed 不伪造清单）；launcher 129 项 + 默认四 crate 191 项全绿。**2026-12-07 再补**：bridge 生产进程注入 Win32 真枚举 provider（`app-windows` feature 透传 wgc-real，默认 1.84 纯逻辑不变）；本机 GUI 会话实测 `app_list` 枚举出 11 个真实窗口，跨机仍受 F5/F7 未接限制。默认四 crate 196 项 / stable wgc-real appstream 116 + bridge 41 项全绿。**2026-12-07 再补**：F6 帧传输通道运行时完成（`frame_channel.rs` 独立 TCP + 1000 帧回环无乱序无丢帧实测）；默认四 crate 202 项 / stable wgc-real appstream 122 + bridge 41 项全绿。**2026-12-07 再补（帧通道定端口+防火墙+attach 接线）**：帧通道端口 `FRAME_PORT=38118`（与控制通道 38117 分离），`FrameEndpoint` 默认回环、`--frame-lan`/`--frame-bind` 显式开 LAN、对端准入只放本机+私网（通道无鉴权，公网 fail-closed）；MSI 新增 38118 localSubnet 入站规则（WiX XML 已校验，未实跑安装）；`bridge/src/frame_session.rs` 承接 attach/detach effect，帧只收当前挂载窗口，`app_attach` 在无可用帧通道时回 `app_error` 而非假成功；真机冒烟：真实 bridge + 两条 TCP，attach→推帧 accepted=1、异窗 dropped=1、detach 后 dropped=2。默认四 crate（appstream 126 / bridge lib 25 + 集成 26）/ stable wgc-real（appstream 130 / bridge 26）全绿。**2026-12-07 再补（F5 帧源接通）**：`frame_publisher.rs`（10 项单测，1.84 可测）提供 `FrameCodec` 抽象 + `RawBgraCodec` 直通 + `FramePublisher`（seq 单调、编码失败不占号）+ `publish_frames`（丢旧保新、限速、三类丢弃分别计数）；`wgc_publisher.rs`（wgc-real）编排 window_framing→D3D11→frame pool→FrameArrived→发布线程，回调走 `sync_channel(2)` 有界队列；`examples/wgc_publish.rs` 作为验收工具。**两个只有真机才暴露的缺陷已修**：① `CoInitializeEx(MTA)` 缺失导致 `RoGetActivationFactory` 返回 `0x800401F0`（加 `ComMtaGuard`）；② `IDirect3DSurface::cast::<ID3D11Texture2D>()` 返回 `0x80004002 E_NOINTERFACE`（改走 `IDirect3DDxgiInterfaceAccess::GetInterface`）。真机端到端（真实 bridge + 真实 Chrome 2560×1392 窗口）：8 秒采集端 sent=38 / 541 MB / 采集错误 0，bridge `app_stats` 由 accepted=1 累加到 **accepted=39、dropped=0**，与发送帧数完全对上。默认四 crate（appstream 136 / bridge lib 25 + 集成）/ stable wgc-real（appstream 140 / bridge 26）全绿。**`RawBgraCodec` 是链路验证用的无压缩直通，不是 F5 最终方案**（1080p≈249 MB/s，实测 2560×1392 仅约 4.75 fps）；F5 硬编码与 F7 渲染仍未做。**可点开 ≠ 跨机可用**：跨机数据通道未接，控制面板直连对端 38117 在多数网络不可达；帧只到 bridge 计数为止，B 端仍看不到画面；launcher 尚未把采集入口接到挂载动作；详见 `docs/F-APP-MAPPING-IMPLEMENTATION.md`。**2026-12-07 再补（F7 B 端渲染）**：端口分三层（38117 控制 / 38118 上行 / 38119 下行），`frame_hub.rs`（11 测试）像素 `Arc` 共享广播 + 每订阅者单槽丢旧保新 + 订阅上限 4，`serve_render_channel`（3 socket 测试）逐连接线程推帧；`frame_view.rs`（13 测试）BGRA→RGB 最近邻降采样 + `jpeg-encoder` 0.6 压缩（14 MB/帧原始直传跨机推不动，压缩后约 56 KB）+ `after_seq` 去重 + 断线重连；bridge ingest 准入后 `publish`，`app_stats` 增 render 段，CLI `--render-lan/--render-bind/--no-render`（下行不可用不阻止挂载）；launcher `app_frame_open/close/status/next`（async 命令 + `ipc::Response` 二进制），面板挂载后 canvas 自动出画。真机：真实 bridge + WGC 采集 Chrome 2560×1392 → probe 得 1280×696 JPEG 56 KB 真实画面（人工核验可读无通道错位），`app_stats` accepted/published/delivered 三处一致。默认四 crate 全绿（appstream 163 / bridge lib 27 + 集成 29 / launcher 152）。**边界**：UI 点击路径未真机点过（IPC 二进制链已核类型并做三种形态兜底）；跨机两机联调未跑。按当前代码核实已实现：`JpegCodec` 在采集端编码、渲染端透传（288aa3d）；WGC 帧池 resize（`fc65b92`，`wgc_publisher.rs::ResizeCtl::sync_size` 每帧用 `window_framing` 实测窗口尺寸，偏差 >1px 且尺寸稳定/冷却期满时 `Recreate`）；38119 MSI 防火墙规则已加。详见 `docs/F7-RENDER-IMPLEMENTATION.md`。

**核心架构**：`appstream` 独立模块，不碰 RustDesk 采集链路。A 端 WGC 抓单窗口 → D3D11 纹理 → NVENC/QSV 编码 → 独立通道 → B 端无边框窗口渲染。焦点决定输入去向，KVM 热键优先级最高（`RemoteFull` 下硬丢弃 appstream 输入）。

| Wave | 任务 | 说明 |
|---|---|---|
| F0 | F1–F6 | 采集链：WGC + WinRT interop、window_to_host、窗口清单、编码、传输、渲染 |
| F1 | F7–F10 | 输入仲裁、子窗口跟随、混合 DPI 验收、双模式集成 |
| F2 | F11–F15 | 边界/最小化/全屏降级、DPI V2 patch、平台基线、集成验收 |
| F3 | F16–F18 | 启动入口：B 机应用面板（V1）、桌面快捷方式（V3）、A 机白名单（V2） |

**硬前置**：
1. ~~F12（DPI V2 patch）必须早于 F8 混合 DPI 验收~~ **已纠偏（2026-12-07）**：C15 已把 RustDesk DPI 锁定为 `system` 并实测消除 382px 跳变；设计稿要求改成 V2 会重新引入 bug。F12 不产 vendor patch，appstream 侧 DPI 声明在 F4/F7 建 Windows 入口时处理。详见 `docs/F-APP-MAPPING-IMPLEMENTATION.md`。
2. F3（窗口清单）必须早于 F4 与 F16——WGC 与面板都需要 HWND 输入。（纯逻辑部分已完成；真枚举 + bridge 路由待续）
3. **F16 必须早于 F15**——没有启动入口，F15 的人工验收无从下手。

**最小可用集**：F1+F2+F3+F4+F6+F7+F8+F16（17–23h），先跳过快捷方式与子窗口跟随。

**验收锚点**：G1–G5（见设计文档）全部满足；双模式热键与焦点切换交替 10 轮；延迟中位数 ≤ 50ms。

**待拍板**：V1 面板 vs V3 快捷方式谁先做、是否要 A 机白名单、输入注入用 SendInput（推荐）还是 SendMessage、是否先做 C# 原型验证 WGC interop。

---

## 阶段 G：产品化交付（CH-20，2026-12-06 已启动）

> **索引章节**。完整任务定义、更新设计、风险表与 UI 参与度见 `docs/PRODUCT-DELIVERY.md`，此处只列锚点。
> 产品名已定为 Longrel；UI 任务说明见 `docs/UI-AGENT-BRIEF.md`，第三轮收尾说明见 `docs/UI-AGENT-ROUND3.md`。
> 工具链：launcher 独立用 stable（Tauri 2.x 依赖要求 Rust ≥1.92），见 `launcher/src-tauri/rust-toolchain.toml`；
> 全局默认 1.84 保留给 RustDesk 编译，两者互不干扰。

**目标形态**：用户下载 `Longrel-Setup.exe` → 一路下一步 → 桌面图标 → 双击打开启动器 → 填对端 IP → 点「启动 KVM」。RustDesk / Deskflow / bridge 三个进程藏在启动器后面自动拉起，用户不需要知道它们存在。

| 任务 | 内容 | 估算 |
|---|---|---|
| G1 | 启动器骨架（Tauri 2.x + WebView2 bootstrapper + 主窗口）✅ 已完成（2026-12-06） | 4–6h |
| G2 | 配置向导与持久化（DPAPI 加密）✅ 已完成（2026-12-06，含座位表接线） | 2–3h |
| G3 | 进程编排（起三个进程 + 失败回滚 + 崩溃检测；配置驱动启动计划）✅ 已完成（2026-12-06，含配置生效闭环验证） | 4–6h |
| G4 | 安装包制作（WiX 6 MSI + 提权防火墙规则 + RustDesk 静默安装）✅ 已完成（2026-12-06，MSI 静态校验通过；真机管理员安装待执行） | 3–5h |
| G5 | 应用映射整合（依赖 F16） | 2–3h |
| G6 | 日志与诊断 + 崩溃自动重启定时器（诊断包脱敏验收通过；定时器带指数退避/次数上限）✅ 已完成（2026-12-06） | 2–3h |
| G7 | 启动器自更新（Ed25519 验签 + 私钥离线备份）+ 热键 INI + 座位表喂 bridge ✅ 已完成（2026-12-06，见 `docs/G7-SELF-UPDATE-IMPLEMENTATION.md`；真机更新安装/热键触发待验证） | 3–4h |
| G8 | 多组件协同更新（版本清单 + 配置迁移 + GPL 合规）✅ 已完成（2026-12-06，见 `docs/G8-COMPONENT-UPDATE-IMPLEMENTATION.md`；119 测试全过；真机协同更新/精确 commit 待发版补齐） | 4–6h |
| G9（路径联调） | MSI 安装后 RustDesk 路径解析 + CustomAction 修正 ✅ 已完成（2026-12-06，见 `docs/G9-PATH-RESOLUTION.md`；G9 其余配置扩展待办仍在） | 1–2h |

**技术定案**：Tauri 2.x（排除 Electron，包体 3–15MB vs 85–200MB，逐帧延迟与启动器框架无关）；WebView2 bootstrapper 必备。

**关键约束**：
- **路径 A 为默认**（Flutter 工具链缺失，C14 patch 编不进 RustDesk）：官方原版 RustDesk + 带 D9 patch 的 Deskflow + 自研服务 + 启动器。路径 B（重编 RustDesk）额外 +8–12h。
- **GPL 合规**：RustDesk / Deskflow 是 GPL 系，分发必须附许可证与源码获取方式，见 `installer/third-party-notices/CHECKLIST.md`。
- **签名私钥**：G4 发版前生成并离线备份，丢失 = 现有用户永久收不到更新。

**验收锚点**：普通用户拿到安装包，从下载到按热键切换全程无需接触任何内部组件或配置文件。

---

## 执行纪律

1. 严格按 A→B→C→D→E 顺序，每个 crate 先 RED 后 GREEN，不允许跳过失败测试。F/G 为后续扩展阶段，待拍板后另立纪律；F 的前置项见阶段 F 索引。
2. `vendor/` 目录只读，所有改动写成 patch 文件，便于上游升级时重放。
3. 每完成一个任务立刻提交一次（`-m "阶段X 任务Y：一句话"`），不堆积未验证代码。
4. 同一问题连续 3 次未解决，停下汇报，不做试错式补丁。
5. 计划变更必须回头改本文件，不悄悄改实现。
6. **（CH-14 新增）** `git apply` 失败时，先记录冲突文件与上游 commit，评估是适配还是放弃该 patch；
   不做强行 `--3way` 或手工改 vendor 源码。patch 冲突超过 2 个任务未解决则停下汇报。
7. **（CH-14 新增）** 平台类问题（权限、DPI 感知、混合 DPI）先查 `docs/platform-notes.md`，
   避免把权限问题误判为映射 bug 反复调试。

## 预估工作量（CH-15 重估）

| 阶段 | 原估 | 修订 | 依据 |
|---|---|---|---|
| A | 1h | 2–3h | RustDesk 首次 release 编译 20–40min，Deskflow 15–30min |
| B | 2h | 3h | 硬件编码验证 + 延迟基线 |
| C | 4h | 8–12h | 15+2 个 TDD 任务；C14/C15 改 RustDesk 源码并重编译 |
| D | 3h | 4–5h | 幂等改造 + Deskflow 适配 |
| E | 2h | 2–3h | 保持 |
| **合计** | **12h** | **19–26h** | 约 4–5 个工作日 |

原 12h 估算未计入 vendor 编译耗时与真实多屏冒烟的调试时间。

**全链路估算（含后续阶段）**：功能主体 A–E 19–26h → 应用映射 F 28–40h → 产品化 G 24–36h ≈ **71–102h**，约 9–13 个工作日。F/G 待拍板后启动，不计入当前排期。

## 已知限制

- ~~本计划不含 UI（沿用 RustDesk / Deskflow 现有界面）~~ **已作废**（CH-22）：阶段 G 含自研 Tauri 启动器 UI，用户只看到启动器
- macOS / Linux / 音频 / 文件传输不在本轮范围
- 公网质量取决于中继带宽，本计划只保证可用，不保证低延迟
- **安全桌面（Ctrl+Alt+Del、锁屏）无法注入输入**，属平台限制（见 C17）
- **管理员权限窗口**：取决于 RustDesk 服务端运行权限，需在 C17 实测确认
- **Flutter 工具链缺失**：C14 的 Dart patch 无法编入 RustDesk，产品化默认走路径 A（官方原版 + 带 patch 的 Deskflow）
- **插件扩展暂不做**（CH-21）：阶段 H 设计稿保留参考，不排期

