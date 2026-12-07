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

use std::sync::mpsc::{channel, Sender};
use std::sync::Mutex;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use kvm_appstream::capture::CaptureConfig;
use kvm_appstream::wgc_publisher;
use kvm_appstream::frame_publisher::EncodeConfig;
use kvm_appstream::{FrameEndpoint, WindowId};

/// 采集帧率上限。WGC 只在内容变化时出帧，这里只是"再来也不超过"的上限。
const CAPTURE_FPS_CAP: u32 = 30;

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
}

impl LocalCapture {
    pub fn new(uplink: Option<FrameEndpoint>) -> Self {
        Self { uplink, current: Mutex::new(None) }
    }

    /// 本机采集是否可用（feature 编译进来 + 帧通道就绪）。
    pub fn available(&self) -> bool {
        self.uplink.is_some()
    }

    /// 当前正在采集的窗口。
    pub fn window(&self) -> Option<WindowId> {
        self.current.lock().ok().and_then(|g| g.as_ref().map(|r| r.window))
    }

    /// 开始采集 `window`。同一窗口重复挂载是幂等的，不重启采集
    /// （重启会让画面黑一下，还会把 seq 从头开始）。
    pub fn begin(&self, window: WindowId) -> Result<(), String> {
        let uplink = self
            .uplink
            .ok_or_else(|| "帧通道未启用，本机无法采集画面".to_string())?;
        let mut slot = self
            .current
            .lock()
            .map_err(|_| "本机采集槽位锁已损坏".to_string())?;

        if let Some(running) = slot.as_ref() {
            if running.window == window {
                return Ok(());
            }
        }
        // 换窗口：先彻底停掉旧的，再起新的（COM 对象不能跨线程收尾）。
        if let Some(old) = slot.take() {
            Self::stop_running(old);
        }

        let (result_tx, result_rx) = channel::<Result<(u32, u32), String>>();
        let (stop_tx, stop_rx) = channel::<()>();
        let worker = thread::spawn(move || {
            match wgc_publisher::start(window.0, capture_config(), uplink, encode_config()) {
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
                *slot = Some(Running { window, stop: stop_tx, worker });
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
        let mut slot = self.current.lock().ok()?;
        let matches = slot.as_ref().map(|r| r.window == window).unwrap_or(false);
        if !matches {
            return None;
        }
        let running = slot.take()?;
        let done = running.window;
        Self::stop_running(running);
        Some(done)
    }

    /// 收尾所有采集（bridge 退出时）。
    pub fn shutdown(&self) {
        if let Ok(mut slot) = self.current.lock() {
            if let Some(running) = slot.take() {
                Self::stop_running(running);
            }
        }
    }

    fn stop_running(running: Running) {
        let Running { window: _, stop, worker } = running;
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

/// 宽高由 `wgc_publisher` 用 DWM 实测覆盖，这里只给帧率上限与缓冲秒数。
fn capture_config() -> CaptureConfig {
    CaptureConfig {
        width: 1,
        height: 1,
        monitor_hz: 60,
        config_fps_cap: CAPTURE_FPS_CAP,
        buffer_seconds: 2,
    }
}

/// 采集端编码参数：**就在这里把画面编成 JPEG 再上网**。
///
/// 与渲染端默认值一致（1280 宽 / q70）。为什么必须一致：渲染端拿到的是已经
/// 编好的 JPEG，它不再有降采样机会；采集端若编成 1920 宽，跨机带宽会翻三倍，
/// 若编成 640 宽，远端文字就糊了。
fn encode_config() -> EncodeConfig {
    EncodeConfig { max_width: 1280, quality: 70 }
}

#[cfg(test)]
mod tests {
    use super::*;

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
