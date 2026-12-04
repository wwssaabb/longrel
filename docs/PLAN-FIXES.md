# PLAN.md 修正清单（可直接执行）

> 配套 `docs/REVIEW.md`。本文件给出每处问题的**精确替换内容**，改完 PLAN.md 即可消除阻断项。
> 标注：🔴 P0 阻断 / 🟠 P1 重要 / 🟡 P2 建议

---

## 🔴 P0-1｜修正 C9 期望值 + C10 删除 DPI 双重缩放

### C9 改动

任务 C9 的测试断言：

```rust
#[test]
fn maps_client_to_second_monitor() {
    let d = VirtualDesktop::from_json(r#"{"monitors":[
      {"id":"a","rect":{"x":0,"y":0,"w":1920,"h":1080},"dpi":96,"primary":true},
      {"id":"b","rect":{"x":1920,"y":0,"w":1920,"h":1080},"dpi":144,"primary":false}
    ]}"#);
    let vp = Viewport { width: 1920, height: 540 };
    let p = client_to_host(&d, vp, 1500.0, 270.0).unwrap();
    assert_eq!(p, (3000, 0));   // ← 改为 (3000, 540)
}
```

**改为**：`assert_eq!(p, (3000, 540));`

推导：bounds 3840×1080，视口 1920×540，scale=0.5，offset=(0,0)；
`(1500, 270) → ((1500-0)/0.5, (270-0)/0.5) = (3000, 540)`，落在显示器 b 内。

### C10 改动

任务 C10 的实现，**删除 DPI 缩放段**：

```rust
pub fn client_to_host(d: &VirtualDesktop, vp: Viewport, px: f64, py: f64) -> Option<(i32, i32)> {
    let t = fit_transform(d.bounds(), vp);
    let vx = ((px - t.offset_x) / t.scale) as i32 + d.bounds().x;
    let vy = ((py - t.offset_y) / t.scale) as i32 + d.bounds().y;
    let m = d.monitor_at(vx, vy)?;
    let scale = m.dpi as f64 / 96.0;                          // ← 删掉这三行
    Some((((vx - m.rect.x) as f64 / scale) as i32 + m.rect.x,  // ← DPI 双重缩放
          ((vy - m.rect.y) as f64 / scale) as i32 + m.rect.y))
}
```

**改为**：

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

注意：`bounds()` 在此处缓存为局部变量 `b`，避免每次调用重复遍历（C10 原实现调了 3 次 `d.bounds()`）。

同时把 C10 的自检行改为：`自检：返回值即为虚拟桌面物理像素，不做 DPI 缩放`。

---

## 🔴 P0-2｜修正 C11 测试用例

C11 原用例单屏 1920×1080 + 视口 1920×1080，等比无黑边，点击必然有效，断言 `None` 永远失败。

**替换为有黑边的布局**：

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

**C12 相应删除**：越界判定已合并进上面 P0-1 的 `client_to_host` 实现，C12 无需再单独插入代码。任务改为"验证越界用例转绿"，避免与 C10 重复劳动。

---

## 🔴 P0-3｜新增任务 C16：SendInput 归一化

在阶段 C 末尾（C15 之后）新增：

### 任务 C16：实现物理像素 → SendInput 归一化坐标（全程 TDD）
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

> 不要断言"中点映射到 32768"：归一化把 `[0, w-1]` 映射到 `[0, 65535]`，
> 几何中点 `(1920, 540)` 实际得到 `(32776, 32798)`。用边界 + 单调性断言更稳。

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
- 验证：`cd mapping && cargo test` 全绿
- 自检：用 `i64` 防止 `3840 * 65535` 溢出；四舍五入而非截断；clamp 兜底越界

### 同步修正规格第 153 行

原文：
> 注入 API（SendInput）期望的是**被控端物理像素坐标**，因此采集端与注入端必须共用同一个 `VirtualDesktop` 矩阵，不能各算各的。

**改为**：
> 采集端与注入端必须共用同一个 `VirtualDesktop` 矩阵，不能各算各的。
> `rect` 为虚拟桌面物理像素坐标；注入时 SendInput 需要 0..=65535 归一化绝对坐标，
> 由 `to_sendinput()` 统一换算（见任务 C16），调用方须同时设置
> `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`。

---

## 🟠 P1-1｜B4 改为硬件编码优先

原文 B4：
> 定位编码配置（`grep -rn 'BFrames\|bframes\|RC_METHOD\|CBR' ...`），把 B 帧设为 0、码控设 CBR、GOP 设为 30，写成 patch 文件

**替换为**：

### 任务 B4：确认硬件编码链路生效（延迟优化主路径）
- 文件路径：`docs/baseline.md`
- 要做的：
  1. 被控端 RustDesk「设置 → 显示」启用 H.264 / H.265 硬件编码，记录编码器型号（NVENC / AMF / QSV）
  2. 记录显卡型号与驱动版本
  3. 若硬件编码不可用，记录降级原因，任务 B5 改走软件编码参数调优
- 验证：`docs/baseline.md` 含「硬件编码」小节且写明编码器型号
- 说明：RustDesk 的 hwcodec（NVENC/AMF/QSV）官方标注 latency-free，
  1080p 单帧编码 1–3ms；软件 x264 约十几毫秒。这是延迟的最大单项收益，
  优先级高于 B 帧/码控等软件编码参数。
- 注意：`BFrames` / `RC_METHOD` 是 FFmpeg/x264 符号，RustDesk 走 hwcodec 封装，
  直接 grep 可能搜不到，不要在此处耗时。

---

## 🟠 P1-2｜A8 增加分段延迟拆解

在 A8 的"延迟测量方法"后追加：

```markdown
## 分段延迟拆解（软件侧，用于定位瓶颈）
1. 抓屏延迟：DXGI Desktop Duplication 取帧耗时
2. 编码延迟：hwcodec 编码单帧耗时（硬件编码应 < 3ms）
3. 传输延迟：局域网 RTT（ping 目标机，20 次取中位数）
4. 解码渲染延迟：控制端解码 + 呈现耗时
5. 输入注入延迟：SendInput 调用到目标窗口响应
- 记录方式：RustDesk QoS 统计面板 + 抓包 RTT
- 录像数帧法（120fps，±8ms 误差）仅用于端到端交叉验证，不作为优化是否生效的唯一依据
```

---

## 🟠 P1-3｜IPC 幂等保护（阶段 D）

### D2 改动：`switch()` 加 seq 参数

```rust
pub struct Handoff {
    pub owner: Owner,
    pub modifiers: Modifiers,
    pub clipboard_owner: Owner,
    last_seq: u64,          // ← 新增
}

impl Handoff {
    /// 返回 Some(new_owner) 表示已切换；None 表示重复 seq，已忽略。
    pub fn switch(&mut self, seq: u64) -> Option<Owner> {
        if seq == self.last_seq { return None; }   // 幂等：重发包直接忽略
        self.last_seq = seq;
        self.owner = match self.owner {
            Owner::Local => Owner::Remote,
            Owner::Remote => Owner::Local,
        };
        Some(self.owner)
    }
}
```

D1 的测试相应改为：
```rust
#[test]
fn switch_flips_owner() {
    let mut h = Handoff::new();
    assert_eq!(h.switch(1), Some(Owner::Remote));
    assert_eq!(h.switch(2), Some(Owner::Local));
}

#[test]
fn duplicate_seq_is_ignored() {   // ← 新增，覆盖重发场景
    let mut h = Handoff::new();
    assert_eq!(h.switch(5), Some(Owner::Remote));
    assert_eq!(h.switch(5), None);              // 重发，不重复切换
    assert_eq!(h.owner, Owner::Remote);
}
```

### D3 改动：`&'static str` → 虚拟键码

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key { Ctrl, Alt, Shift, Win }   // ← 补 Win 键

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffEvent {
    InjectKeyUp(Key),     // ← 从 &'static str 改为枚举，可映射到 VK 码
    ReleaseMouseButtons,  // ← 新增：处理按住鼠标按键时的切换
    RestoreFocus,
}
```

实现侧加映射：
```rust
impl Key {
    pub fn to_vk(self) -> u16 {
        match self {
            Key::Ctrl => 0x11,   // VK_CONTROL
            Key::Alt => 0x12,    // VK_MENU
            Key::Shift => 0x10,  // VK_SHIFT
            Key::Win => 0x5B,    // VK_LWIN
        }
    }
}
```

### D8 改动：换掉 `nc`

验证命令改为用 PowerShell 或 Rust 自测：
```bash
# 方案 A：写一个最小集成测试 tests/bridge_smoke.rs，用 std::net::TcpStream 发包断言 ack
# 方案 B：PowerShell
powershell -Command "$c=New-Object System.Net.Sockets.TcpClient('127.0.0.1',38117);$s=$c.GetStream();$w=New-Object System.IO.StreamWriter($s);$w.WriteLine('{\"type\":\"switch\",\"to\":\"remote\",\"seq\":1}');$w.Flush();$r=New-Object System.IO.StreamReader($s);$r.ReadLine()"
```

---

## 🟠 P1-4｜补平台兼容性任务（阶段 C 新增）

### 任务 C17：权限与 DPI 感知基线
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

## Windows 版本
- Win10 与 Win11 虚拟桌面行为差异
```
- 验证：`test -s docs/platform-notes.md && grep -c '^## ' docs/platform-notes.md` 输出 ≥4

---

## 🟡 P2｜工期重估

| 阶段 | 原估 | 建议 | 理由 |
|---|---|---|---|
| A | 1h | 2–3h | RustDesk 首次 release 编译 20–40min，Deskflow 15–30min |
| B | 2h | 3h | 硬件编码验证 + 延迟基线 |
| C | 4h | 8–12h | 15 个 TDD 任务 + C14/C15 改 RustDesk 源码并重编译 |
| D | 3h | 4–5h | 幂等改造 + 平台适配 |
| E | 2h | 2–3h | 保持 |
| **合计** | **12h** | **19–26h** | 约 4–5 个工作日 |

---

## 🟡 P2｜工程加固

### 编译缓存
阶段 A 新增：
```bash
cargo install sccache
set RUSTC_WRAPPER=sccache    # 或写入项目 .cargo/config.toml
```
理由：B5、C15、D10 各需重编译 RustDesk，无缓存时每次 20–40min。

### 最小 CI
新建 `.github/workflows/ci.yml`：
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

### patch 重放预案
在"执行纪律"追加第 6 条：
> 6. `git apply` 失败时，先记录冲突文件与上游 commit，评估是适配还是放弃该 patch；
>    不做强行 `--3way` 或手工改 vendor 源码。patch 冲突超过 2 个任务未解决则停下汇报。

---

## 修订后任务数

原 43 个 → 修正后 **46 个**（新增 C16 归一化、C17 平台兼容；C12 合并入 C10）
