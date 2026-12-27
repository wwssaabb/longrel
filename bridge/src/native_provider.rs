//! 阶段 F：生产侧 Win32 真窗口枚举 provider（feature `app-windows`）。
//!
//! 仅在 `#[cfg(all(windows, feature = "app-windows"))]` 下编译——默认 1.84 工具链
//! 不含 windows 0.101，不编译本模块；生产构建（stable + --features app-windows）
//! 才把 `EnumWindows` 真枚举注入 bridge。
//!
//! 复用 `window_provider::FilteringWindowProvider` 把 appstream 的枚举函数接到
//! 四级过滤流水线：`EnumWindows` → `build_window_list` → `WindowInfo`。
//!
//! P1-2：同时提供 attach 前权限真枚举（完整性级别 / 安全桌面 / 系统对话框宿主），
//! 通过 `ServeOptions.attach_permissions` 注入 `BridgeState`，替换旧的 `None` 占位。

use std::sync::Arc;

use kvm_appstream::enum_windows_win::enumerate_top_level_windows;
use kvm_appstream::{IntegrityLevel, WindowId, WindowPermission};

use crate::app_router::WindowListProvider;
use crate::window_provider::FilteringWindowProvider;

/// 构造生产窗口清单 provider：Win32 真枚举 + 默认白名单（V1 全量，系统进程过滤仍生效）。
///
/// 白名单文件（F18 published.json）当前由 appstream 纯逻辑管理，运行时加载尚未接线；
/// 第一版按设计「空列表 = V1 全量」运行，不误伤可见窗口。
pub fn production_window_provider() -> Arc<dyn WindowListProvider> {
    Arc::new(FilteringWindowProvider::new(enumerate_top_level_windows))
}

/// P1-2：生产 attach 权限提供者。按 HWND 实时查询目标窗口所在进程的完整性级别、
/// 是否位于非默认（安全）桌面、以及是否为 explorer 宿主的系统对话框。
pub fn production_attach_permissions() -> Arc<dyn Fn(WindowId) -> WindowPermission + Send + Sync> {
    Arc::new(query_window_permission)
}

/// 完整性 RID → 级别（Microsoft `SECURITY_MANDATORY_*_RID`）。
/// 纯函数，便于单测；非 Windows 也能编译验证。
pub fn integrity_from_rid(rid: u32) -> IntegrityLevel {
    match rid {
        0x0000 => IntegrityLevel::Untrusted,
        0x1000..=0x1FFF => IntegrityLevel::Low,
        0x2000..=0x20FF => IntegrityLevel::Medium,
        0x2100..=0x2FFF => IntegrityLevel::MediumPlus,
        0x3000..=0x3FFF => IntegrityLevel::High,
        0x4000..=0x4FFF => IntegrityLevel::System,
        _ => IntegrityLevel::Protected,
    }
}

#[cfg(windows)]
fn query_window_permission(id: WindowId) -> WindowPermission {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND};
    use windows_sys::Win32::Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel,
        TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::StationsAndDesktops::{
        GetThreadDesktop, GetUserObjectInformationW, UOI_NAME,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetWindowThreadProcessId};

    /// 打开目标进程令牌并读取完整性级别。
    unsafe fn process_integrity(pid: u32) -> Option<IntegrityLevel> {
        let process: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
            CloseHandle(process);
            return None;
        }
        let mut needed: u32 = 0;
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            std::ptr::null_mut(),
            0,
            &mut needed,
        );
        let mut raw = vec![0usize; (needed as usize).div_ceil(std::mem::size_of::<usize>())];
        let ok = if raw.is_empty() {
            0
        } else {
            GetTokenInformation(
                token,
                TokenIntegrityLevel,
                raw.as_mut_ptr() as *mut c_void,
                needed,
                &mut needed,
            )
        };
        let result = if ok != 0 && raw.len() * std::mem::size_of::<usize>() >= 16 {
            let label = &*(raw.as_ptr() as *const TOKEN_MANDATORY_LABEL);
            let sid = label.Label.Sid;
            if sid.is_null() {
                None
            } else {
                let count_ptr = GetSidSubAuthorityCount(sid);
                if count_ptr.is_null() {
                    None
                } else {
                    let count = *count_ptr as u32;
                    if count == 0 {
                        None
                    } else {
                        let rid_ptr = GetSidSubAuthority(sid, count - 1);
                        if rid_ptr.is_null() {
                            None
                        } else {
                            Some(integrity_from_rid(*rid_ptr))
                        }
                    }
                }
            }
        } else {
            None
        };
        CloseHandle(token);
        CloseHandle(process);
        result
    }

    /// 目标窗口所属线程的桌面名不是 Default → 视为安全桌面（Winlogon 等）。
    unsafe fn desktop_is_secure(tid: u32) -> bool {
        if tid == 0 {
            return false;
        }
        let hdesk = GetThreadDesktop(tid);
        if hdesk.is_null() {
            return false;
        }
        let mut buf = [0u16; 64];
        let mut needed: u32 = 0;
        let ok = GetUserObjectInformationW(
            hdesk as HANDLE,
            UOI_NAME,
            buf.as_mut_ptr() as *mut c_void,
            (buf.len() * 2) as u32,
            &mut needed,
        );
        if ok == 0 {
            return false;
        }
        let len = ((needed as usize) / 2).min(buf.len());
        let name = String::from_utf16_lossy(&buf[..len])
            .trim_end_matches('\0')
            .to_string();
        !name.is_empty() && !name.eq_ignore_ascii_case("Default")
    }

    /// 系统对话框（#32770）且宿主进程是 explorer.exe → 跨进程弹窗，第一版不支持映射。
    unsafe fn is_system_dialog(hwnd: HWND, pid: u32) -> bool {
        let mut class_buf = [0u16; 64];
        let n = GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32);
        if n <= 0 {
            return false;
        }
        let class = String::from_utf16_lossy(&class_buf[..n as usize]);
        if class != "#32770" {
            return false;
        }
        process_image_name(pid)
            .map(|name| name.eq_ignore_ascii_case("explorer.exe"))
            .unwrap_or(false)
    }

    unsafe fn process_image_name(pid: u32) -> Option<String> {
        let process: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut buf = [0u16; 260];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut size);
        CloseHandle(process);
        if ok == 0 || size == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..(size as usize).min(buf.len())]);
        Some(
            full.rsplit(['\\', '/'])
                .next()
                .unwrap_or(full.as_str())
                .to_string(),
        )
    }

    let fallback = WindowPermission {
        integrity: IntegrityLevel::Medium,
        secure_desktop: false,
        cross_process: false,
    };
    if id.0 == 0 {
        return fallback;
    }
    unsafe {
        let hwnd = id.0 as usize as HWND;
        let mut pid: u32 = 0;
        let tid = GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            // 窗口句柄已失效：交给后续 attach 流程报错，这里不额外误伤。
            return fallback;
        }
        let integrity = process_integrity(pid).unwrap_or(IntegrityLevel::Medium);
        let secure_desktop = desktop_is_secure(tid);
        let cross_process = is_system_dialog(hwnd, pid);
        WindowPermission {
            integrity,
            secure_desktop,
            cross_process,
        }
    }
}

#[cfg(not(windows))]
fn query_window_permission(_id: WindowId) -> WindowPermission {
    WindowPermission {
        integrity: IntegrityLevel::Medium,
        secure_desktop: false,
        cross_process: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_is_constructible_and_lists_without_panic() {
        // 真机 GUI 会话下会枚举到窗口；无GUI/测试会话返回空清单也算合法（不伪造）。
        // 这里只验证接线本身不 panic、类型正确——真机枚举验收在实机列表里单独标记。
        let p = production_window_provider();
        let _ = p.list_windows();
    }

    #[test]
    fn integrity_rid_maps_to_expected_levels() {
        assert_eq!(integrity_from_rid(0x0000), IntegrityLevel::Untrusted);
        assert_eq!(integrity_from_rid(0x1000), IntegrityLevel::Low);
        assert_eq!(integrity_from_rid(0x2000), IntegrityLevel::Medium);
        assert_eq!(integrity_from_rid(0x2100), IntegrityLevel::MediumPlus);
        assert_eq!(integrity_from_rid(0x3000), IntegrityLevel::High);
        assert_eq!(integrity_from_rid(0x4000), IntegrityLevel::System);
        assert_eq!(integrity_from_rid(0x5000), IntegrityLevel::Protected);
    }

    #[test]
    fn attach_permission_provider_returns_permission_for_invalid_window() {
        // 无效 HWND 不得 panic；返回保守默认值（后续交由 attach 流程判定）。
        let get = production_attach_permissions();
        let p = get(WindowId(0xBEEF));
        assert_eq!(p.integrity, IntegrityLevel::Medium);
        assert!(!p.secure_desktop);
        assert!(!p.cross_process);
    }
}
