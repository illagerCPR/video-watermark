// SPDX-License-Identifier: GPL-3.0-or-later
//! 子进程封装。
//!
//! 全项目的 ffmpeg（以及其他外部程序）必须经本模块启动，原因：
//!
//! - Windows 下 GUI 子系统程序直接 `Command::new("ffmpeg")` 会闪出控制台窗口，
//!   这里统一加 `CREATE_NO_WINDOW`；
//! - 统一超时、stdout/stderr 排空与中文错误信息；
//! - 提供跨线程的取消令牌：`CancelToken::cancel()` 会立刻终止已登记的子进程，
//!   使阻塞在管道读写上的编码流程能马上退出。

use std::ffi::OsStr;
use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Windows：新进程不创建控制台窗口（GUI 程序必需；其他平台无副作用）。
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 创建一个已配置好平台细节的 `Command`。
///
/// 这是唯一允许构造外部命令的入口；业务代码不得直接 `Command::new`。
pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// 已捕获的子进程输出。
#[derive(Debug)]
pub struct Captured {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Captured {
    /// stderr 末尾若干字节（按 UTF-8 有损解码），用于错误信息与日志。
    pub fn stderr_tail(&self, max_bytes: usize) -> String {
        let start = self.stderr.len().saturating_sub(max_bytes);
        String::from_utf8_lossy(&self.stderr[start..]).into_owned()
    }

    pub fn stdout_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
}

/// 子进程封装层的错误。
#[derive(Debug, thiserror::Error)]
pub enum SubprocError {
    #[error("无法启动 {program}：{source}")]
    Spawn {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error("等待 {program} 时出错：{source}")]
    Wait {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error("{program} 超过 {} 秒未结束，已强制终止", timeout.as_secs())]
    Timeout { program: String, timeout: Duration },
}

/// 启动子进程并等待结束，捕获 stdout/stderr；超时则强杀。
///
/// 注意：ffmpeg 探测（`-i`）以非零退出码表示"已解析完输入"，调用方应自行
/// 判断 `status`，本函数只在启动/等待/超时失败时返回 `Err`。
pub fn run_capture<I, S>(
    program: impl AsRef<OsStr>,
    args: I,
    timeout: Duration,
) -> Result<Captured, SubprocError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let program_display = display_os(program.as_ref());
    let mut cmd = command(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|source| SubprocError::Spawn {
        program: program_display.clone(),
        source,
    })?;

    let stdout = child.stdout.take().expect("子进程 stdout 未按 piped 配置");
    let stderr = child.stderr.take().expect("子进程 stderr 未按 piped 配置");
    let out_thread = thread::spawn(move || read_all(stdout));
    let err_thread = thread::spawn(move || read_all(stderr));

    let status = wait_with_timeout(&mut child, &program_display, timeout)?;
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    Ok(Captured {
        status,
        stdout,
        stderr,
    })
}

fn wait_with_timeout(
    child: &mut Child,
    program: &str,
    timeout: Duration,
) -> Result<ExitStatus, SubprocError> {
    if timeout.is_zero() {
        return child.wait().map_err(|source| SubprocError::Wait {
            program: program.to_string(),
            source,
        });
    }
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {}
            Err(source) => {
                return Err(SubprocError::Wait {
                    program: program.to_string(),
                    source,
                });
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(SubprocError::Timeout {
                program: program.to_string(),
                timeout,
            });
        }
        // 短睡眠轮询：只在等待外部进程时使用，不影响调用线程的响应性上限。
        thread::sleep(Duration::from_millis(20));
    }
}

fn read_all(mut reader: impl Read) -> Vec<u8> {
    let mut buf = Vec::new();
    let _ = reader.read_to_end(&mut buf);
    buf
}

fn display_os(value: &OsStr) -> String {
    value.to_string_lossy().into_owned()
}

/// 立刻终止指定 PID 的进程（取消编码时使用）。
///
/// 进程已退出或权限不足时静默忽略：取消路径不因清理失败而改变错误类型。
pub fn terminate_pid(pid: u32) {
    #[cfg(unix)]
    {
        // SAFETY: kill(2) 只接收整数 PID 与信号编号，不涉及内存安全。
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_TERMINATE, TerminateProcess,
        };
        // SAFETY: OpenProcess/TerminateProcess/CloseHandle 均为 Win32 调用；
        // 句柄在本函数内关闭，不跨线程共享。
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !handle.is_null() {
                TerminateProcess(handle, 1);
                CloseHandle(handle);
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
    }
}

#[derive(Debug, Default)]
struct CancelInner {
    flag: AtomicBool,
    /// 已登记的子进程 PID；取消时逐个强杀。
    pids: Mutex<Vec<u32>>,
}

/// 跨线程取消令牌。
///
/// 典型用法：UI 线程持有克隆并调用 [`CancelToken::cancel`]，编码线程在
/// 每帧前检查 [`CancelToken::is_cancelled`]；编码线程把 reader/writer 的
/// 子进程 PID 登记进来后，阻塞的管道读写也会因进程被杀而立即返回。
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    inner: Arc<CancelInner>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    /// 置位取消标志并终止所有已登记的子进程（可重复调用）。
    pub fn cancel(&self) {
        self.inner.flag.store(true, Ordering::SeqCst);
        let pids = self
            .inner
            .pids
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for pid in pids.iter().copied() {
            terminate_pid(pid);
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.flag.load(Ordering::SeqCst)
    }

    /// 登记子进程 PID（内部使用）。
    pub(crate) fn register(&self, pid: u32) {
        let mut pids = self
            .inner
            .pids
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // 若取消已经发生，登记后立刻补杀，避免竞态漏杀。
        if self.inner.flag.load(Ordering::SeqCst) {
            drop(pids);
            terminate_pid(pid);
            return;
        }
        pids.push(pid);
    }

    /// 注销子进程 PID（内部使用）。
    pub(crate) fn unregister(&self, pid: u32) {
        let mut pids = self
            .inner
            .pids
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        pids.retain(|registered| *registered != pid);
    }
}

/// 判断路径是否存在且（Unix 下）具有可执行权限。
pub fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// 把 `Child` 的 PID 与取消令牌关联，进程结束/失败后自动注销。
pub(crate) struct ChildRegistration {
    token: Option<CancelToken>,
    pid: u32,
}

impl ChildRegistration {
    pub(crate) fn new(child: &Child, token: Option<&CancelToken>) -> Self {
        let pid = child.id();
        if let Some(token) = token {
            token.register(pid);
        }
        Self {
            token: token.cloned(),
            pid,
        }
    }
}

impl Drop for ChildRegistration {
    fn drop(&mut self) {
        if let Some(token) = &self.token {
            token.unregister(self.pid);
        }
    }
}
