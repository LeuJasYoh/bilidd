//! G5a 测试实例隔离（Tauri/Windows 特有问题；Argus 做法的 Tauri 适配版，自写）。
//!
//! 1. **单实例锁**：正常启动用命名互斥体保证单实例；`--test` 不拿锁，否则并行
//!    测试实例会互相转交/退出。
//! 2. **测试窗口不抢焦点**：窗口以 `visible(false)` + `focused(false)` 创建（WebView2
//!    不在创建时激活），随后 SetWindowPos(HWND_BOTTOM, SWP_SHOWWINDOW|SWP_NOACTIVATE)
//!    显示在最底层，并置 WS_EX_NOACTIVATE/WS_EX_TOOLWINDOW、去掉 WS_EX_APPWINDOW。
//!    **不能完全隐藏** WebView2（隐藏后可能暂停渲染，saveScreenshot 会空白）。
//!
//! 只能在没有用户可见副作用的前提下使用：仅 `--test` 调 apply_test_window。

/// 单实例锁名（Local 会话级；测试实例不拿锁，避免和正常实例互相干扰）。
const SINGLE_INSTANCE_MUTEX: &str = "Local\\com.bilidd.gui.single-instance";

/// 尝试拿单实例锁：true=本进程是唯一实例；false=已有实例在运行。
///
/// 拿到的互斥体句柄**故意不关闭**：句柄随进程退出由系统释放，正好表达进程级锁。
#[cfg(windows)]
pub fn acquire_single_instance() -> bool {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    let name: Vec<u16> = SINGLE_INSTANCE_MUTEX.encode_utf16().chain([0]).collect();
    // 不传 SECURITY_ATTRIBUTES、初始 owner=false：拿句柄即可，不改变进程行为。
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if handle.is_null() {
        // 创建失败（权限/资源）不阻止启动：单实例只是体验优化，不是正确性依赖。
        eprintln!("[gui] 单实例锁创建失败，按多实例继续");
        return true;
    }
    // 句柄故意泄漏到进程退出（见函数文档）。
    unsafe { GetLastError() != ERROR_ALREADY_EXISTS }
}

/// 非 Windows：无单实例锁（Tauri 移动/其它桌面平台不在本阶段验收范围）。
#[cfg(not(windows))]
pub fn acquire_single_instance() -> bool {
    true
}

/// 唤醒已运行的 bilidd 主窗口并前置（单实例检测到重复启动时调用）。
#[cfg(windows)]
pub fn focus_existing_instance() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };

    let title: Vec<u16> = "bilidd".encode_utf16().chain([0]).collect();
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        if !hwnd.is_null() {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            } else {
                ShowWindow(hwnd, SW_SHOW);
            }
            SetForegroundWindow(hwnd);
        }
    }
}

/// 非 Windows：无 Win32 窗口唤醒。
#[cfg(not(windows))]
pub fn focus_existing_instance() {}

/// 测试窗口：显示在最底层、不激活、不抢焦点、不进任务栏/Alt-Tab。
///
/// 调用时机：窗口 build 完成后（此时 WebView2 已创建但还没显示）。
#[cfg(windows)]
pub fn apply_test_window(window: &tauri::WebviewWindow) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, HWND_BOTTOM,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_SHOWWINDOW, WS_EX_APPWINDOW,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };

    let Ok(hwnd) = window.hwnd() else {
        eprintln!("[gui] 测试窗口取 HWND 失败，跳过隔离样式");
        return;
    };
    let hwnd = hwnd.0 as windows_sys::Win32::Foundation::HWND;
    unsafe {
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let ex_style = (ex_style | WS_EX_NOACTIVATE as isize | WS_EX_TOOLWINDOW as isize)
            & !(WS_EX_APPWINDOW as isize);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style);

        // 关键：SWP_SHOWWINDOW 而不是 hidden —— WebView2 完全隐藏可能暂停渲染，截图会空白。
        let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW;
        let ok = SetWindowPos(hwnd, HWND_BOTTOM, 0, 0, 0, 0, flags);
        if ok == 0 {
            eprintln!("[gui] 测试窗口 SetWindowPos 失败（继续运行，可能影响截图）");
        }
    }
}

/// 非 Windows：无 Win32 窗口样式，保持默认。
#[cfg(not(windows))]
pub fn apply_test_window(_window: &tauri::WebviewWindow) {}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn second_acquire_detects_existing_instance() {
        // 互斥体名固定，测试进程内两次 acquire：第二次应看到 ERROR_ALREADY_EXISTS。
        // 注意：本测试与其它测试共用进程，句柄泄漏到进程退出，不影响后续用例（同一实例）。
        assert!(acquire_single_instance());
        assert!(!acquire_single_instance());
    }
}
