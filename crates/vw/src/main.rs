// SPDX-License-Identifier: GPL-3.0-or-later
//! VideoWatermark 主程序入口。
//!
//! 单个可执行文件承载三种模式（与 0.x 的 exe 行为一致）：
//!
//! - 无参数 / `--gui`：图形界面（M7）
//! - `--tui`：终端界面（TUI）
//! - `--input` / `--output` 等：命令行（M3）
//! - `--selftest`：打包自检（M1 起）
//!
//! Windows 下本程序是 GUI 子系统程序（双击不弹控制台）；CLI/TUI/自检模式
//! 需先附加宿主控制台并重绑标准流（见 `console.rs`）。M1 尚未实现 GUI，
//! 因此所有模式都尝试附加；M7 起无参数的 GUI 模式将跳过附加。

#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod cli;
#[cfg(windows)]
mod console;
mod tui;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    #[cfg(windows)]
    {
        if !console::attach_parent_console() {
            // 双击启动且没有可附加的控制台：把输出指到 NUL，
            // 避免 println! 因无效句柄 panic。
            console::silence_stdio();
        }
    }

    std::process::exit(app::run(&args));
}
