// SPDX-License-Identifier: GPL-3.0-or-later
//! VideoWatermark 主程序入口。
//!
//! 单个可执行文件承载三种模式（与 0.x 的 exe 行为一致）：
//!
//! - 无参数：图形界面（GUI）
//! - `--tui`：终端界面（TUI）
//! - `--input` / `--output` 等：命令行（M3）
//! - `--selftest`：打包自检（M1 起）
//!
//! Windows 下本程序是**控制台子系统**程序：cmd / PowerShell 会等它退出，
//! 因此 TUI 能独占键盘，无需额外的启动器垫片。代价是双击时会短暂出现一个
//! 控制台窗口——GUI（无参数）模式一进入就 `FreeConsole` 把它关掉（见
//! `console.rs`），只在启动瞬间闪一下。

mod app;
mod cli;
#[cfg(windows)]
mod console;
mod gui;
mod tui;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    #[cfg(windows)]
    {
        // 无参数即 GUI：双击启动时立刻脱离控制台，关掉那一闪而过的黑窗。
        if args.is_empty() {
            console::detach_for_gui();
        }
    }

    std::process::exit(app::run(&args));
}
