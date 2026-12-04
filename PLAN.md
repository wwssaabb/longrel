# 远程桌面 KVM 实施计划

> 拆到 2-5 分钟粒度。每个任务含精确文件路径、可粘贴代码或明确改法、验证命令。
> 执行纪律：先写失败测试（RED）→ 写最少代码通过（GREEN）→ 提交。不得跳过测试。

## 0. 规格摘要（已由 grill 确认，不再变更）

| 项 | 决策 |
|---|---|
| 形态 | 两者都要：先单向远控打底，再叠加双向热键无缝切换 |
| 路线 | 开源改造：RustDesk（远控底座）+ Deskflow（跨机切换），自研只攻两处薄弱点 |
| 平台 | Windows ↔ Windows 先跑通 |
| 网络 | 局域网优先交付，公网打洞/中继后置 |
| 显示 | 按多屏 + 不同 DPI 设计，单屏作为特例 |
| 自研核心 | ① 分辨率协商 + 鼠标坐标映射 ② 切换瞬间状态一致性 |

### 目标 / 非目标

- **目标**：局域网内，一套键鼠在两台 Windows 间用热键无缝切换；远端多屏不同 DPI 下鼠标无漂移、无粘键。
- **非目标（本轮不做）**：macOS/Linux、公网中继质量调优、音频、文件传输、移动端。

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
```
- 验证：`grep -c '延迟测量方法' docs/baseline.md` 输出 `1`

---

## 阶段 B：单向远控打底

### 任务 B1：启动 RustDesk 自建中继（局域网）
- 文件路径：`docs/baseline.md`
- 要做的：按 A6 产出的二进制，在两台机器分别启动 id 服务与中继服务，记录启动命令到 `docs/baseline.md` 的「启动命令」小节
- 验证：控制端能列出被控端 ID；`docs/baseline.md` 含「启动命令」

### 任务 B2：配置无人值守访问
- 文件路径：`docs/baseline.md`
- 要做的：在被控端设置固定密码，控制端免交互连接；把密码存放方式记录为「仅本机环境变量 `KVM_PEER_PASSWORD`」
- 验证：断网重连后一次连接成功，无需被控端点击确认

### 任务 B3：跑通首次延迟基线
- 文件路径：`docs/baseline.md`
- 要做的：按 A8 方法测 20 次，把中位数写入「阶段 B 基线」小节
- 验证：`docs/baseline.md` 含 `阶段 B 基线` 且后面跟一个数字 + `ms`

### 任务 B4：调优编码参数（无 B 帧）
- 文件路径：`vendor/rustdesk/patches/low_latency.patch`（新建，记录改法，不改 vendor 源码本体）
- 要做的：定位编码配置（执行 `grep -rn 'BFrames\|bframes\|RC_METHOD\|CBR' vendor/rustdesk/src vendor/rustdesk/libs | head -20`），把 B 帧设为 0、码控设 CBR、GOP 设为 30，写成 patch 文件
- 验证：`test -s vendor/rustdesk/patches/low_latency.patch && echo OK`

### 任务 B5：应用 patch 并复测延迟
- 文件路径：`vendor/rustdesk/`
- 要做的：`git -C vendor/rustdesk apply patches/low_latency.patch`，重新执行 A6 编译，按 A8 复测，写入「阶段 B 调优后」小节
- 验证：编译退出码 0；`docs/baseline.md` 含「阶段 B 调优后」且数值 ≤ 基线

### 任务 B6：单屏坐标映射冒烟
- 文件路径：`tests/fixtures/single_1080p.json`（新建）
- 要做的：写入以下 JSON
```json
{
  "monitors": [
    { "id": "single", "rect": { "x": 0, "y": 0, "width": 1920, "height": 1080 }, "dpi": 96, "primary": true }
  ]
}
```
- 验证：`python -c "import json;json.load(open('tests/fixtures/single_1080p.json'));print('OK')"`

---

## 阶段 C：多屏坐标映射（自研核心 ①，全程 TDD）

> 坐标系约定：被控端 Windows 虚拟桌面坐标（主屏左上为原点，副屏可为负坐标）。
> 注入 API（SendInput）期望的是**被控端物理像素坐标**，因此采集端与注入端必须共用同一个 `VirtualDesktop` 矩阵，不能各算各的。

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

### 任务 C9：为客户端→被控端坐标映射写失败测试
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
    assert_eq!(p, (3000, 0));
}
```
- 验证：`cd mapping && cargo test` 失败（RED）

### 任务 C10：实现 client_to_host 并转绿
- 文件路径：`mapping/src/lib.rs`
- 要做的：
```rust
pub fn client_to_host(d: &VirtualDesktop, vp: Viewport, px: f64, py: f64) -> Option<(i32, i32)> {
    let t = fit_transform(d.bounds(), vp);
    let vx = ((px - t.offset_x) / t.scale) as i32 + d.bounds().x;
    let vy = ((py - t.offset_y) / t.scale) as i32 + d.bounds().y;
    let m = d.monitor_at(vx, vy)?;
    let scale = m.dpi as f64 / 96.0;
    Some((((vx - m.rect.x) as f64 / scale) as i32 + m.rect.x,
          ((vy - m.rect.y) as f64 / scale) as i32 + m.rect.y))
}
```
- 验证：`cd mapping && cargo test` 全绿（GREEN）
- 自检：DPI 缩放只在 monitor 内、加回 `m.rect.x/y` 的偏移，不做跨屏累加

### 任务 C11：为越界与黑边点击写失败测试
- 文件路径：`mapping/src/lib.rs`
- 要做的：追加
```rust
#[test]
fn letterbox_click_returns_none() {
    let d = VirtualDesktop::from_json(r#"{"monitors":[
      {"id":"a","rect":{"x":0,"y":0,"w":1920,"h":1080},"dpi":96,"primary":true}
    ]}"#);
    let vp = Viewport { width: 1920, height: 1080 };
    assert_eq!(client_to_host(&d, vp, 100.0, 10.0), None);
}
```
- 验证：`cd mapping && cargo test` 失败（RED）

### 任务 C12：实现越界判定
- 文件路径：`mapping/src/lib.rs`
- 要做的：在 `client_to_host` 计算 `vx/vy` 后、`monitor_at` 之前插入
```rust
let b = d.bounds();
if vx < b.x || vy < b.y || vx >= b.x + b.w as i32 || vy >= b.y + b.h as i32 {
    return None;
}
```
- 验证：`cd mapping && cargo test` 全绿（GREEN）

### 任务 C13：写拓扑变化重协商测试
- 文件路径：`mapping/src/lib.rs`，夹具 `tests/fixtures/topology_changed.json`
- 要做的：夹具写一个单屏 1280x720、dpi 120 的布局；追加测试断言 `bounds()` 与 `client_to_host()` 在换布局后结果变化
- 验证：`cd mapping && cargo test` 全绿；`grep -c topology_changed mapping/src/lib.rs` 输出 ≥1

### 任务 C14：把 mapping 接入 RustDesk 事件处理
- 文件路径：`vendor/rustdesk/patches/mapping_integration.patch`
- 要做的：定位输入事件入口（`grep -rn 'on_mouse\|handle_mouse\|mouse_event' vendor/rustdesk/src | head -20`），把原始坐标替换为 `kvm_mapping::client_to_host(&desktop, vp, x, y)` 的返回值；写成 patch
- 验证：`test -s vendor/rustdesk/patches/mapping_integration.patch && echo OK`

### 任务 C15：应用 patch 并做真实多屏冒烟
- 文件路径：`vendor/rustdesk/`、`docs/baseline.md`
- 要做的：`git -C vendor/rustdesk apply patches/mapping_integration.patch`，重新编译，按 A8 复测，写入「阶段 C 多屏」小节
- 验证：编译退出码 0；`docs/baseline.md` 含「阶段 C 多屏」；真实两屏下鼠标跨屏无跳变、延迟 ≤ 30ms

---

## 阶段 D：切换状态一致性（自研核心 ②，全程 TDD）

### 任务 D1：定义切换状态机失败测试
- 文件路径：`handoff/Cargo.toml`、`handoff/src/lib.rs`（新建）
- 要做的：Cargo.toml 同 C1（去掉 serde_json，保留 serde 可选）；lib.rs 写入
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner { Local, Remote }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side { Left, Right }

#[derive(Debug, Clone, Default)]
pub struct Modifiers { pub ctrl: bool, pub alt: bool, pub shift: bool }

pub struct Handoff {
    pub owner: Owner,
    pub modifiers: Modifiers,
    pub clipboard_owner: Owner,
}

impl Handoff {
    pub fn new() -> Self { unimplemented!() }
    pub fn switch(&mut self) -> Owner { unimplemented!() }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn switch_flips_owner() {
        let mut h = Handoff::new();
        assert_eq!(h.switch(), Owner::Remote);
        assert_eq!(h.switch(), Owner::Local);
    }
}
```
- 验证：`cd handoff && cargo test` 失败（RED）

### 任务 D2：实现状态机基础
- 文件路径：`handoff/src/lib.rs`
- 要做的：
```rust
impl Handoff {
    pub fn new() -> Self {
        Self { owner: Owner::Local, modifiers: Modifiers::default(), clipboard_owner: Owner::Local }
    }
    pub fn switch(&mut self) -> Owner {
        self.owner = match self.owner { Owner::Local => Owner::Remote, Owner::Remote => Owner::Local };
        self.owner
    }
}
```
- 验证：`cd handoff && cargo test` 全绿（GREEN）

### 任务 D3：为修饰键粘滞写失败测试
- 文件路径：`handoff/src/lib.rs`
- 要做的：追加
```rust
#[derive(Debug, Clone, PartialEq)]
pub enum HandoffEvent { InjectKeyUp(&'static str), RestoreFocus }

impl Handoff {
    pub fn on_switch_with_modifiers(&mut self) -> Vec<HandoffEvent> { unimplemented!() }
}

#[test]
fn releases_held_modifiers_on_switch() {
    let mut h = Handoff::new();
    h.modifiers.ctrl = true;
    h.modifiers.alt = true;
    let events = h.on_switch_with_modifiers();
    assert!(events.contains(&HandoffEvent::InjectKeyUp("ctrl")));
    assert!(events.contains(&HandoffEvent::InjectKeyUp("alt")));
    assert!(events.contains(&HandoffEvent::RestoreFocus));
    assert!(!h.modifiers.ctrl && !h.modifiers.alt);
}
```
- 验证：`cd handoff && cargo test` 失败（RED）

### 任务 D4：实现修饰键释放
- 文件路径：`handoff/src/lib.rs`
- 要做的：
```rust
pub fn on_switch_with_modifiers(&mut self) -> Vec<HandoffEvent> {
    let mut events = Vec::new();
    if self.modifiers.ctrl { events.push(HandoffEvent::InjectKeyUp("ctrl")); }
    if self.modifiers.alt { events.push(HandoffEvent::InjectKeyUp("alt")); }
    if self.modifiers.shift { events.push(HandoffEvent::InjectKeyUp("shift")); }
    self.modifiers = Modifiers::default();
    self.switch();
    events.push(HandoffEvent::RestoreFocus);
    events
}
```
- 验证：`cd handoff && cargo test` 全绿（GREEN）

### 任务 D5：为剪贴板方向写失败测试
- 文件路径：`handoff/src/lib.rs`
- 要做的：追加
```rust
pub fn on_clipboard_changed(&mut self, writer: Owner) -> Vec<HandoffEvent> { unimplemented!() }

#[test]
fn clipboard_follows_owner() {
    let mut h = Handoff::new();
    h.switch();
    let events = h.on_clipboard_changed(Owner::Remote);
    assert_eq!(h.clipboard_owner, Owner::Remote);
    assert!(events.is_empty());
}
```
- 验证：`cd handoff && cargo test` 失败（RED）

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

- 控制端 → 被控端：`{"type":"switch","to":"remote"}`、`{"type":"keyup","key":"ctrl"}`
- 被控端 → 控制端：`{"type":"state","owner":"local|remote"}`、`{"type":"clipboard","owner":"local|remote"}`
- 所有消息带 `"seq": <u64>`，接收方回 `{"type":"ack","seq":<u64>}`，超时 200ms 重发一次

## 仲裁规则
同一时刻只有一方持有控制权；热键触发后先发 keyup 释放修饰键，再发 switch，收到 ack 后切焦点。
```
- 验证：`test -s docs/ipc-protocol.md && echo OK`

### 任务 D8：实现桥接服务端骨架
- 文件路径：`bridge/src/main.rs`（新建）
- 要做的：写入最小 TCP 监听 + JSON 行解析（用 `std::net::TcpListener`，绑定 `127.0.0.1:38117`），收到 `switch` 后调用 `handoff::Handoff::on_switch_with_modifiers()`，把返回的事件逐条发回对端
- 验证：`cd bridge && cargo build` 退出码 0；`echo '{"type":"switch","to":"remote","seq":1}' | nc 127.0.0.1 38117` 能收到 ack

### 任务 D9：接入 Deskflow 热键
- 文件路径：`vendor/deskflow/patches/handoff_hook.patch`
- 要做的：定位热键处理（`grep -rn 'hotkey\|HotKey' vendor/deskflow/src/lib | head -20`），在切换回调里先向 bridge 发 keyup 事件再发 switch；写成 patch
- 验证：`test -s vendor/deskflow/patches/handoff_hook.patch && echo OK`

### 任务 D10：应用 patch 并冒烟切换
- 文件路径：`vendor/deskflow/`
- 要做的：`git -C vendor/deskflow apply patches/handoff_hook.patch`，重新执行 A7 编译
- 验证：编译退出码 0；按住 Ctrl 切到远端再切回，远端无残留 Ctrl 按下

---

## 阶段 E：公网与验收（后置）

### 任务 E1：开启 RustDesk 打洞
- 文件路径：`docs/baseline.md`
- 要做的：在两端配置同一中继服务器，关闭「仅局域网」限制，记录配置到「公网配置」小节
- 验证：两端异地（可用不同网络模拟）能建立连接

### 任务 E2：公网延迟复测
- 文件路径：`docs/baseline.md`
- 要做的：按 A8 方法在公网环境测 20 次，写入「公网基线」小节
- 验证：`docs/baseline.md` 含「公网基线」

### 任务 E3：自适应码率开关
- 文件路径：`vendor/rustdesk/patches/adaptive_bitrate.patch`
- 要做的：按 E2 延迟结果，定位码率配置（`grep -rn 'bitrate\|quality' vendor/rustdesk/src | head -20`），公网时启用自适应码率，写成 patch
- 验证：`test -s vendor/rustdesk/patches/adaptive_bitrate.patch && echo OK`

### 任务 E4：最终验收清单
- 文件路径：`docs/acceptance.md`（新建）
- 要做的：写入以下验收项并逐项打勾
```markdown
- [ ] 局域网单屏：延迟 ≤ 30ms，鼠标无漂移
- [ ] 局域网多屏不同 DPI：跨屏无跳变，坐标映射正确
- [ ] 热键切换：无粘键、无焦点丢失、剪贴板方向正确
- [ ] 拓扑变化（插拔屏）：自动重协商，无需重启
- [ ] 公网：能连接，延迟记录在案
```
- 验证：`grep -c '\- \[ \]' docs/acceptance.md` 输出 `5`

---

## 执行纪律

1. 严格按 A→B→C→D→E 顺序，每个 crate 先 RED 后 GREEN，不允许跳过失败测试。
2. `vendor/` 目录只读，所有改动写成 patch 文件，便于上游升级时重放。
3. 每完成一个任务立刻提交一次（`-m "阶段X 任务Y：一句话"`），不堆积未验证代码。
4. 同一问题连续 3 次未解决，停下汇报，不做试错式补丁。
5. 计划变更必须回头改本文件，不悄悄改实现。

## 预估工作量

- 阶段 A：约 1 小时（含 clone 和编译等待）
- 阶段 B：约 2 小时
- 阶段 C：约 4 小时（TDD 15 个任务，核心难点）
- 阶段 D：约 3 小时（TDD 10 个任务）
- 阶段 E：约 2 小时
- 合计：约 12 小时，可分 3 个工作日推进

## 已知限制

- 本计划不含 UI（沿用 RustDesk / Deskflow 现有界面）
- macOS / Linux / 音频 / 文件传输不在本轮范围
- 公网质量取决于中继带宽，本计划只保证可用，不保证低延迟

