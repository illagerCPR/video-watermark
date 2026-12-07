// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows 控制台垫片。
//!
//! cmd / PowerShell 启动 GUI 子系统程序时**不等待**其退出并继续读取控制台
//! 输入，与 TUI 抢键。本垫片是控制台子系统程序：shell 会等待它退出；它拉起
//! 同目录主程序的 `--tui`（或原样转发 CLI 参数）并等待，期间 TUI 独占键盘。
//!
//! 与 0.5.2 的行为一致：发布布局为 `VideoWatermarkTUI.exe` 与
//! `VideoWatermark.exe` 同目录。直接下载发布产物时两个文件名带平台后缀
//! （`VideoWatermark-windows-x86_64.exe` / `VideoWatermarkTUI-windows-x86_64.exe`），
//! 也一并识别，用户无需改名即可直接用垫片启动 TUI。

#[cfg(windows)]
fn main() {
    use std::path::PathBuf;

    fn find_main_exe() -> Option<PathBuf> {
        let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
        [
            "VideoWatermark.exe",
            "video-watermark.exe",
            "VideoWatermark-windows-x86_64.exe",
        ]
        .iter()
        .map(|name| dir.join(name))
        .find(|p| p.is_file())
    }

    let Some(exe) = find_main_exe() else {
        eprintln!(
            "未找到同目录的 VideoWatermark.exe（或带平台后缀的发布文件名）；\
             请将 VideoWatermarkTUI.exe 与主程序放在同一目录。"
        );
        std::process::exit(2);
    };

    let mut cmd = std::process::Command::new(&exe);
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if args.is_empty() {
        cmd.arg("--tui");
    } else {
        cmd.args(&args);
    }
    cmd.env("VIDEO_WATERMARK_TUI_PARENT_SHIM", "1");

    match cmd.status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(err) => {
            eprintln!("启动 {} 失败：{err}", exe.display());
            std::process::exit(1);
        }
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("VideoWatermarkTUI 仅用于 Windows；其他平台请直接运行主程序的 --tui。");
    std::process::exit(2);
}
