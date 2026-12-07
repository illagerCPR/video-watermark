// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows 控制台附加（GUI 子系统程序在 CLI/TUI/自检模式下需要标准流）。
//!
//! 主程序以 `windows_subsystem = "windows"` 构建，双击不弹控制台；但从
//! cmd / PowerShell 启动 CLI、TUI 或 `--selftest` 时，`println!` 需要宿主
//! 终端。做法参照 0.x（`app/main.py::_setup_tui_console`）：
//!
//! 1. 标准输出已是控制台句柄 → 直接用；
//! 2. 标准输出是重定向的文件/管道句柄 → 保留（不要用控制台覆盖，否则
//!    `> log.txt` 会失效）；
//! 3. 否则沿 Toolhelp32 快照的祖先链逐个 `AttachConsole(pid)`，跳过
//!    PyInstaller 式"无控制台引导器"这类中间进程；
//! 4. 附加成功后打开 `CONOUT$`/`CONIN$` 并 `SetStdHandle` 三件套。
//!    Rust 标准库每次读写都会调用 `GetStdHandle`，因此无需重建 `std::io`。
//!
//! 都失败时把标准输出/错误指向 `NUL`，避免 `println!` 因无效句柄 panic。

#[cfg(windows)]
mod imp {
    use std::collections::HashMap;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
        INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Console::{
        AttachConsole, CONSOLE_MODE, GetConsoleMode, GetStdHandle, STD_ERROR_HANDLE,
        STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;

    /// 调试日志环境变量（沿用 0.x 的 TUI 调试开关）。
    const DEBUG_ENV: &str = "VIDEO_WATERMARK_TUI_DEBUG";

    fn handle_is_valid(handle: HANDLE) -> bool {
        !handle.is_null() && handle != INVALID_HANDLE_VALUE
    }

    fn std_handle(kind: u32) -> HANDLE {
        // SAFETY: GetStdHandle 只读取当前进程的标准句柄表。
        unsafe { GetStdHandle(kind) }
    }

    fn is_console_handle(handle: HANDLE) -> bool {
        if !handle_is_valid(handle) {
            return false;
        }
        let mut mode: CONSOLE_MODE = 0;
        // SAFETY: GetConsoleMode 对非控制台句柄返回 0，不写越界内存。
        unsafe { GetConsoleMode(handle, &mut mode) != 0 }
    }

    fn wide(value: &str) -> Vec<u16> {
        OsStr::new(value)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn open_console_device(name: &str) -> HANDLE {
        let name = wide(name);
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

    /// 祖先链（从直接父进程开始），用于跳过没有控制台的中间引导进程。
    fn ancestor_chain() -> Vec<(u32, String)> {
        // SAFETY: 快照句柄由本函数创建并关闭；PROCESSENTRY32W 按文档初始化 dwSize。
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if !handle_is_valid(snapshot) {
                return Vec::new();
            }
            let mut table: HashMap<u32, (u32, String)> = HashMap::new();
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut ok = Process32FirstW(snapshot, &mut entry) != 0;
            while ok {
                let name_end = entry
                    .szExeFile
                    .iter()
                    .position(|unit| *unit == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..name_end]);
                table.insert(entry.th32ProcessID, (entry.th32ParentProcessID, name));
                ok = Process32NextW(snapshot, &mut entry) != 0;
            }
            CloseHandle(snapshot);

            let mut pid = GetCurrentProcessId();
            let mut chain = Vec::new();
            for _ in 0..10 {
                let Some((parent, name)) = table.get(&pid) else {
                    break;
                };
                chain.push((pid, name.clone()));
                pid = *parent;
            }
            // 排除自身，只返回祖先。
            chain.into_iter().skip(1).collect()
        }
    }

    fn debug_log(ok: bool, details: &[String]) {
        if std::env::var(DEBUG_ENV).is_err() {
            return;
        }
        let path = std::env::temp_dir().join("video_watermark_tui_debug.log");
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            use std::io::Write as _;
            let _ = writeln!(file, "ok={ok} {}", details.join(" | "));
        }
    }

    pub fn attach() -> bool {
        let mut details = Vec::new();

        let stdout = std_handle(STD_OUTPUT_HANDLE);
        if is_console_handle(stdout) {
            details.push("stdout 已是控制台句柄".to_string());
            debug_log(true, &details);
            return true;
        }
        if handle_is_valid(stdout) {
            // 已重定向到文件/管道：保留用户重定向，不附加控制台。
            if !handle_is_valid(std_handle(STD_ERROR_HANDLE)) {
                // 只重定向了 stdout 时给 stderr 一个可用句柄，避免 eprintln! panic。
                // SAFETY: stdout 句柄有效；SetStdHandle 只更新本进程标准句柄表。
                unsafe {
                    SetStdHandle(STD_ERROR_HANDLE, stdout);
                }
            }
            details.push("stdout 已重定向，保留原句柄".to_string());
            debug_log(true, &details);
            return true;
        }
        details.push("stdout 非控制台句柄".to_string());

        let mut attached = false;
        let mut already_has_console = false;
        for (pid, name) in ancestor_chain() {
            // SAFETY: AttachConsole 只影响本进程的控制台关联。
            if unsafe { AttachConsole(pid) } != 0 {
                details.push(format!("AttachConsole 成功：{name}({pid})"));
                attached = true;
                break;
            }
            // SAFETY: GetLastError 读取当前线程最近一次错误码。
            let error = unsafe { GetLastError() };
            if error == ERROR_ACCESS_DENIED {
                details.push(format!("已有控制台（ACCESS_DENIED @ {name}({pid})）"));
                already_has_console = true;
                break;
            }
            details.push(format!("跳过 {name}({pid})（错误码 {error}）"));
        }

        if !attached && !already_has_console {
            details.push("祖先链中未找到可附加的控制台".to_string());
            debug_log(false, &details);
            return false;
        }

        let conout = open_console_device("CONOUT$");
        let conin = open_console_device("CONIN$");
        if !handle_is_valid(conout) || !handle_is_valid(conin) {
            details.push(format!("打开控制台设备失败（out={conout:?} in={conin:?}）"));
            debug_log(false, &details);
            return false;
        }
        // SAFETY: 句柄有效；SetStdHandle 只更新本进程标准句柄表。
        unsafe {
            SetStdHandle(STD_OUTPUT_HANDLE, conout);
            SetStdHandle(STD_ERROR_HANDLE, conout);
            SetStdHandle(STD_INPUT_HANDLE, conin);
        }
        details.push("已重绑标准句柄".to_string());
        debug_log(true, &details);
        true
    }

    /// 无控制台可用时把 stdout/stderr 指向 NUL，避免打印宏 panic。
    pub fn silence_stdio() {
        let nul = open_console_device("NUL");
        if !handle_is_valid(nul) {
            return;
        }
        // SAFETY: 句柄有效；SetStdHandle 只更新本进程标准句柄表。
        unsafe {
            SetStdHandle(STD_OUTPUT_HANDLE, nul);
            SetStdHandle(STD_ERROR_HANDLE, nul);
        }
    }
}

#[cfg(windows)]
pub use imp::{attach as attach_parent_console, silence_stdio};

#[cfg(not(windows))]
pub fn attach_parent_console() -> bool {
    true
}

#[cfg(not(windows))]
pub fn silence_stdio() {}
