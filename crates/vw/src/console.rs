// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows 控制台处理（控制台子系统程序）。
//!
//! 主程序以**控制台子系统**构建，因此 cmd / PowerShell 会等待它退出，TUI
//! 可以独占键盘，不需要单独的控制台启动器。代价是双击时会短暂出现一个控制台
//! 窗口：无参数的 GUI 模式在启动时调用 [`detach_for_gui`] 把它关掉（只闪一下）。
//!
//! 区分两种启动场景：
//!
//! 1. 双击（Explorer 启动）：系统为本进程新分配控制台，`GetConsoleProcessList`
//!    返回 1——此时 `FreeConsole` 会关掉那个黑窗，随后把标准流指向 `NUL`，
//!    避免 GUI 里残留的打印宏因句柄失效而 panic；
//! 2. 从终端启动（`video-watermark` 无参数也是 GUI）：控制台由 shell 持有，
//!    `GetConsoleProcessList` 返回 > 1——保留控制台，不打扰 shell。

#[cfg(windows)]
mod imp {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Foundation::{
        GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Console::{
        FreeConsole, GetConsoleProcessList, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
    };

    fn handle_is_valid(handle: HANDLE) -> bool {
        !handle.is_null() && handle != INVALID_HANDLE_VALUE
    }

    fn wide(value: &str) -> Vec<u16> {
        OsStr::new(value)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn open_nul() -> HANDLE {
        let name = wide("NUL");
        // SAFETY: 传入以 NUL 结尾的宽字符串；安全属性为空、模板句柄为空。
        unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        }
    }

    /// 当前控制台上挂着的进程数（本进程计入）；失败或没有控制台时返回 0。
    fn console_process_count() -> u32 {
        let mut list = [0u32; 8];
        // SAFETY: list 是 [u32; 8] 的有效切片，长度与 buffer 匹配。
        unsafe { GetConsoleProcessList(list.as_mut_ptr(), list.len() as u32) }
    }

    /// 无控制台可用时把 stdout/stderr 指向 NUL，避免打印宏 panic。
    fn silence_stdio() {
        let nul = open_nul();
        if !handle_is_valid(nul) {
            return;
        }
        // SAFETY: 句柄有效；SetStdHandle 只更新本进程标准句柄表。
        unsafe {
            SetStdHandle(STD_OUTPUT_HANDLE, nul);
            SetStdHandle(STD_ERROR_HANDLE, nul);
        }
    }

    /// GUI 模式启动时调用：双击分配的控制台直接关闭；从终端启动则不动。
    pub fn detach_for_gui() {
        // 控制台被多个进程共享（shell 持有）：从终端运行 GUI，保留即可。
        if console_process_count() > 1 {
            return;
        }
        // SAFETY: FreeConsole 只解除本进程与控制台的关联，不影响其它进程。
        unsafe {
            FreeConsole();
        }
        silence_stdio();
    }
}

#[cfg(windows)]
pub use imp::detach_for_gui;

#[cfg(not(windows))]
pub fn detach_for_gui() {}
