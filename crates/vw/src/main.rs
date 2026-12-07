// SPDX-License-Identifier: GPL-3.0-or-later
//! VideoWatermark 主程序入口。
//!
//! 单个可执行文件承载三种模式（与 0.x 的 exe 行为一致）：
//!
//! - 无参数 / `--gui`：图形界面（M7）
//! - `--tui`：终端界面（M6）
//! - `--input` / `--output` 等：命令行（M3）
//! - `--selftest`：打包自检（M1 起）
//!
//! Windows 下本程序是 GUI 子系统程序（双击不弹控制台）；TUI/CLI 模式由
//! `console.rs` 附加到宿主控制台并重绑标准流（M1 实现）。
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(app::run(&args));
}
