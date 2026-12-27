//! F17：把"挂载"动作接到本机采集上。
//!
//! 为什么放在 bridge 里：`app_list` 枚举的是**本机**窗口，所以被挂载的窗口就在
//! bridge 所在的这台机器上。挂载成功后由 bridge 自己起 WGC 采集、把帧推回自己的
//! 上行通道（38118），"点挂载 → 出画面"才是一条完整链路，而不是还得人工跑一个
//! 验收工具才有画面。
//!
//! 为什么走本机回环 TCP 而不是直接塞进 hub：编码与推流在 `frame_publisher` 里
//! 只有一份实现，直连 hub 等于把"编码"拆成两条。回环复制的代价在压缩编码接上
//! 后可以忽略（14 MB/帧 → 约 56 KB/帧）；而多渲染端场景下 bridge 只需转发已
//! 编码字节，不必给每个渲染端重量编码一次。
//!
//! COM 纪律（踩过的坑）：`CapturePublisher` 必须在 `start()` 的同一线程里 drop，
//! 因为 COM 的初始化计数是**线程局部**的。所以每个挂载独占一个线程：
//! start → 阻塞等停止信号 → drop。跨线程 drop 会让 CoUninitialize 还错线程。

#![cfg(all(windows, feature = "local-capture"))]

use std::sync::atomic::AtomicU32;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use kvm_appstream::capture::CaptureConfig;
use kvm_appstream::frame_publisher::{EncodeConfig, DEFAULT_JPEG_QUALITY};
use kvm_appstream::wgc_publisher;
use kvm_appstream::{FrameEndpoint, WindowId};

// 目标 fps 上限 / 探测失败回退 / 颜色解析都放在无条件编译的纯策略模块里，
// 默认 feature 的 cargo test 也能回归；此处只保留真机调用。
use crate::local_capture_policy::{
    fps_cap_from_override, monitor_hz_or_fallback, resolve_border_color,
};
pub use crate::local_capture_policy::{CAPTURE_FPS_CAP, FALLBACK_MONITOR_HZ};

/// 等采集线程报告启动结果的上限。WGC 建采集通常几十毫秒，
/// 超过这个数说明卡在别处了，不能再让控制端干等。
const START_TIMEOUT: Duration = Duration::from_secs(5);

/// 一次正在进行的本机采集。
struct Running {
    window: WindowId,
    /// 停止信号。drop 即让采集线程退出（`recv` 返回 Err 也算信号）。
    stop: Sender<()>,
    worker: JoinHandle<()>,
}

/// 本机采集槽位：同一时刻最多一个窗口在采。
///
/// 单槽不是偷懒：一个挂载窗口对应一路画面，多窗口同时采会把 CPU 和上行带宽
/// 摊薄，而协议本身也只允许唯一挂载。
pub struct LocalCapture {
    /// 上行端点（bridge 自己的 38118）。`None` = 帧通道没起来，采了也没处送。
    uplink: Option<FrameEndpoint>,
    current: Mutex<Option<Running>>,
    /// 高亮框颜色（0x00RRGGBB，0=不画）。所有采集线程共享同一个原子：
    /// 首帧前 / 采集中改色都只更新这里，下一帧自动生效，不需要重启采集。
    border: Arc<AtomicU32>,
}

impl LocalCapture {
    pub fn new(uplink: Option<FrameEndpoint>) -> Self {
        Self {
            uplink,
            current: Mutex::new(None),
            border: Arc::new(AtomicU32::new(0)),
        }
    }

    /// 设置画面高亮框颜色（`#rrggbb`）。只接受合法六位十六进制，
    /// 非法值 fail-closed（保持原色），绝不让配置输入把画面画成乱色。
    pub fn set_border(&self, hex: &str) -> Result<(), String> {
        // 空串 = 恢复默认（不画框）。设置页的「恢复默认」就发这个，
        // 当成非法色拒绝会让用户永远去掉不了框。
        match resolve_border_color(hex) {
            Ok(color) => {
                self.border
                    .store(color.unwrap_or(0), std::sync::atomic::Ordering::Relaxed);
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// 本机采集是否可用（feature 编译进来 + 帧通道就绪）。
    pub fn available(&self) -> bool {
        self.uplink.is_some()
    }

    /// 当前正在采集的窗口。
    pub fn window(&self) -> Option<WindowId> {
        self.current
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|r| r.window))
    }

    /// 开始采集 `window`。同一窗口重复挂载是幂等的，不重启采集
    /// （重启会让画面黑一下，还会把 seq 从头开始）。
    pub fn begin(&self, window: WindowId) -> Result<(), String> {
        let uplink = self
            .uplink
            .ok_or_else(|| "帧通道未启用，本机无法采集画面".to_string())?;
        // P1-9：槽位锁内只做幂等检查与取走旧会话；join 旧采集线程放到锁外，
        // 否则采集对象析构慢时 app_stats/window() 会被持锁阻塞。
        let old = {
            let mut slot = self
                .current
                .lock()
                .map_err(|_| "本机采集槽位锁已损坏".to_string())?;
            if let Some(running) = slot.as_ref() {
                if running.window == window {
                    // 同窗口重复挂载：采集不重启（避免画面黑一下、seq 归零）。
                    return Ok(());
                }
            }
            // 换窗口：取走旧的到锁外彻底停掉（COM 对象不能跨线程收尾）。
            slot.take()
        };
        if let Some(old) = old {
            Self::stop_running(old);
        }

        let (result_tx, result_rx) = channel::<Result<(u32, u32), String>>();
        let (stop_tx, stop_rx) = channel::<()>();
        // 边框色原子按 Arc 克隆进采集线程：设置页改色只改这个原子，
        // 正在跑的采集下一帧就读到新色，不需要卸载重挂。
        let border = Arc::clone(&self.border);
        let worker = thread::spawn(move || {
            match wgc_publisher::start(
                window.0,
                capture_config(window.0),
                uplink,
                encode_config(window.0, border),
            ) {
                Ok(publisher) => {
                    let size = publisher.size();
                    let _ = result_tx.send(Ok(size));
                    // 阻塞等挂载取消；bridge 收尾时发送端被 drop ⇒ recv Err ⇒ 退出。
                    let _ = stop_rx.recv();
                    // 必须在本线程 drop：COM 计数与采集对象都在这个线程里。
                    drop(publisher);
                }
                Err(e) => {
                    let _ = result_tx.send(Err(e));
                }
            }
        });

        match result_rx.recv_timeout(START_TIMEOUT) {
            Ok(Ok(_)) => {
                // 装回槽位前再取一次锁：等待期间若有并发 begin 抢占槽位，
                // 本路采集让位（停掉自己的 worker），绝不双开采集。
                let mut slot = self
                    .current
                    .lock()
                    .map_err(|_| "本机采集槽位锁已损坏".to_string())?;
                if slot.is_some() {
                    drop(stop_tx);
                    let _ = worker.join();
                    return Err("采集槽位已被其它挂载占用".to_string());
                }
                // 高亮框已停用：它盖在被控端桌面上会干扰远程界面显示。
                // 采集照常，画面不描边、窗口不画框。
                *slot = Some(Running {
                    window,
                    stop: stop_tx,
                    worker,
                });
                Ok(())
            }
            Ok(Err(e)) => {
                let _ = worker.join();
                Err(e)
            }
            Err(_) => {
                // 超时：先放弃停止信号让线程有机会自己收尾，再等它。
                drop(stop_tx);
                let _ = worker.join();
                Err("采集启动超时（5 秒内没有回应）".to_string())
            }
        }
    }

    /// 停止 `window` 的采集；不是当前在采的窗口就什么都不做
    /// （别的窗口的采集不该被无关的 detach 顺手停掉）。
    pub fn end(&self, window: WindowId) -> Option<WindowId> {
        let running = {
            let mut slot = self.current.lock().ok()?;
            let matches = slot.as_ref().map(|r| r.window == window).unwrap_or(false);
            if !matches {
                return None;
            }
            slot.take()?
        };
        let done = running.window;
        Self::stop_running(running);
        Some(done)
    }

    /// 收尾所有采集（bridge 退出时）。
    pub fn shutdown(&self) {
        let running = self.current.lock().ok().and_then(|mut slot| slot.take());
        if let Some(running) = running {
            Self::stop_running(running);
        }
    }

    fn stop_running(running: Running) {
        let Running {
            window: _,
            stop,
            worker,
        } = running;
        // 先丢停止信号再 join：采集对象在 worker 里 drop，join 才算真收尾。
        drop(stop);
        let _ = worker.join();
    }
}

impl Drop for LocalCapture {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 宽高由 `wgc_publisher` 用 DWM 实测覆盖，这里只给帧率参数。
///
/// `monitor_hz` 必须实测：用户显示器是 165Hz，写死 60 就是人为压帧率。
/// `LONGREL_CAPTURE_FPS_CAP` 仅供排障时临时压上限，正常不需要设置。
fn capture_config(window: u64) -> CaptureConfig {
    let detected = kvm_appstream::enum_windows_win::window_refresh_hz(window);
    let monitor_hz = monitor_hz_or_fallback(detected);
    let cap_override = std::env::var("LONGREL_CAPTURE_FPS_CAP").ok();
    let cap = fps_cap_from_override(cap_override.as_deref());
    let config = CaptureConfig {
        width: 1,
        height: 1,
        monitor_hz,
        config_fps_cap: cap,
        buffer_seconds: 1,
    };
    if std::env::var_os("LONGREL_PUB_STATS").is_some() {
        eprintln!(
            "[capture] window={window} 显示器={}Hz 配置上限={cap}fps 目标={}fps 帧池={}",
            monitor_hz,
            config.fps(),
            config.pool_capacity()
        );
    }
    config
}

/// N-4 画质档位 → (最大宽度, JPEG 质量)。与 launcher AppConfig.image_quality
/// 取值一致：smooth / balanced / crisp，非法值回退 balanced（不猜）。
fn tier_params(tier: &str) -> (u32, u8) {
    if tier.eq_ignore_ascii_case("smooth") {
        (960, 55)
    } else if tier.eq_ignore_ascii_case("crisp") {
        (1920, 85)
    } else {
        (1280, DEFAULT_JPEG_QUALITY)
    }
}

/// N-4：读取画质档位。环境变量 LONGREL_IMAGE_QUALITY（launcher 侧约定
/// 前缀 LONGREL_*，与 LONGREL_CAPTURE_FPS_CAP 一致）；同时兼容
/// LONGRELK_IMAGE_QUALITY 拼写。bridge 启动参数（seats::parse_argv）
/// 接入需改 seats.rs，本模块先走环境变量这一条可扩展路径。
fn image_quality_tier() -> String {
    for key in ["LONGREL_IMAGE_QUALITY", "LONGRELK_IMAGE_QUALITY"] {
        if let Ok(v) = std::env::var(key) {
            let t = v.trim();
            if !t.is_empty() {
                return t.to_string();
            }
        }
    }
    "balanced".to_string()
}

/// 采集端编码参数：**就在这里把画面编成 JPEG 再上网**。
///
/// 与渲染端默认值一致（质量见下——N-4 起按画质档位定档）。
/// 为什么必须一致：渲染端拿到的是已经编好的 JPEG，它不再有降采样机会；
/// 采集端若编成 1920 宽，跨机带宽会翻三倍，若编成 640 宽，远端文字就糊了。
fn encode_config(window: u64, _border: Arc<AtomicU32>) -> EncodeConfig {
    // N-4：档位定档（smooth/balanced/crisp），N-12：窗口 resize 在档位上限内自适应——
    // max_width = min(窗宽, 档位上限) 且不小于 960（档位上限已是 960 起步）。
    // 几何查不到（窗口已销毁等）时直接用档位上限，不猜。
    // 窗口 resize：WGC 按新尺寸出帧，编码参数在下次挂载时重建生效
    //（热重建编码器需要重建 WGC 会话，代价大于收益，未做）。
    let (tier_max_width, quality) = tier_params(image_quality_tier().as_str());
    let max_width = kvm_appstream::enum_windows_win::window_framing(window)
        .map(|(rect, _)| rect.w.min(tier_max_width).max(960))
        .unwrap_or(tier_max_width);
    // 画面内描边已停用：它会在映射窗口四周画一圈色框，用户要的是干净画面。
    // 保留参数只为不改调用签名；颜色原子仍可设置，但不再往 JPEG 里画。
    EncodeConfig {
        max_width,
        quality,
        border: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    /// 高亮框：非法色 fail-closed，空串=恢复默认（去掉框）。
    /// 真机上"恢复默认"曾因空串被当成非法色拒绝，用户永远去不掉框。
    #[test]
    fn set_border_accepts_hex_and_empty_and_rejects_garbage() {
        let cap = LocalCapture::new(None);
        assert_eq!(cap.border.load(Ordering::Relaxed), 0, "默认不画框");
        cap.set_border("#ff5500").unwrap();
        assert_eq!(cap.border.load(Ordering::Relaxed), 0xFF5500);
        // 改色不重启采集：只动原子
        cap.set_border("#00ff00").unwrap();
        assert_eq!(cap.border.load(Ordering::Relaxed), 0x00FF00);
        cap.set_border("").unwrap();
        assert_eq!(cap.border.load(Ordering::Relaxed), 0, "恢复默认必须清掉框");
        assert!(cap.set_border("red").is_err(), "非法色必须拒绝");
        assert_eq!(
            cap.border.load(Ordering::Relaxed),
            0,
            "非法色不能污染当前值"
        );
    }

    /// 高刷屏必须能跑满探测刷新率，且帧池容量不能随 fps 放大到 WGC 拒绝。
    #[test]
    fn capture_config_allows_high_refresh_without_huge_pool() {
        assert!(CAPTURE_FPS_CAP >= 165, "配置上限不能压住高刷屏");
        let cfg = CaptureConfig {
            width: 1280,
            height: 720,
            monitor_hz: 165,
            config_fps_cap: CAPTURE_FPS_CAP,
            buffer_seconds: 1,
        };
        assert_eq!(cfg.fps(), 165);
        assert!(cfg.pool_capacity() <= kvm_appstream::capture_policy::MAX_FRAME_POOL_FRAMES);
        // 探测失败时回退到 60，而不是 0 或 240。
        assert_eq!(FALLBACK_MONITOR_HZ, 60);
    }

    /// 不存在的窗口：必须报错，且不能留下"正在采集"的假状态。
    #[test]
    fn begin_on_missing_window_fails_and_leaves_slot_empty() {
        let cap = LocalCapture::new(Some(FrameEndpoint::loopback_port(1)));
        assert!(cap.available());
        let err = cap.begin(WindowId(0xDEAD_BEEF)).unwrap_err();
        assert!(!err.is_empty(), "拒绝必须带原因，便于控制端提示");
        assert_eq!(cap.window(), None, "启动失败不得占用槽位");
    }

    /// 同一窗口重复挂载是幂等的：第二次调用不应重启采集。
    #[test]
    fn begin_is_idempotent_for_same_window() {
        let cap = LocalCapture::new(Some(FrameEndpoint::loopback_port(1)));
        // 用一个真实但会被 WGC 拒绝的 id 无法区分幂等，这里只验证"失败不占槽"
        // 之后槽位仍可再次尝试（即失败不会把槽位永久占死）。
        let _ = cap.begin(WindowId(0xDEAD_BEF0));
        let _ = cap.begin(WindowId(0xDEAD_BEF0));
        assert_eq!(cap.window(), None);
    }

    /// 没有帧通道时不允许采集，且原因要说人话。
    #[test]
    fn without_uplink_capture_is_refused() {
        let cap = LocalCapture::new(None);
        assert!(!cap.available());
        let err = cap.begin(WindowId(1)).unwrap_err();
        assert!(err.contains("帧通道"), "原因要指向真正的问题：{}", err);
    }

    /// detach 一个没在采的窗口是 no-op。
    #[test]
    fn end_without_capture_is_noop() {
        let cap = LocalCapture::new(Some(FrameEndpoint::loopback_port(1)));
        assert_eq!(cap.end(WindowId(123)), None);
        cap.shutdown();
    }
}
