// SPDX-License-Identifier: GPL-3.0-or-later
//! 模式分发。
//!
//! M0 只提供版本、帮助与占位自检；M1 起 `--selftest` 变成真实打包自检，
//! M3/M6/M7 分别落地 CLI / TUI / GUI。

use vw_core::VERSION;

/// 运行主程序，返回进程退出码。
pub fn run(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("--version" | "-V") => {
            println!("video-watermark {VERSION}");
            0
        }
        Some("--help" | "-h") => {
            print_help();
            0
        }
        Some("--selftest") => {
            // M1 起替换为：解包内置 ffmpeg -> 生成样片 -> 加水印 -> 校验输出
            println!("SELFTEST_OK v{VERSION}（M0 骨架）");
            0
        }
        Some(other) => {
            eprintln!("未知参数：{other}");
            eprintln!(
                "（v1.0.0 重写中，CLI/TUI/GUI 将于 M3/M6/M7 落地；当前可用：--version --help --selftest）"
            );
            2
        }
        None => {
            print_help();
            0
        }
    }
}

fn print_help() {
    println!("视频水印工具 v{VERSION}（Rust 重写中）");
    println!();
    println!("用法：");
    println!("  video-watermark                 启动图形界面（M7）");
    println!("  video-watermark --tui           启动终端界面（M6）");
    println!("  video-watermark --input <in> --output <out> ...  命令行处理（M3）");
    println!("  video-watermark --selftest      打包自检");
    println!("  video-watermark --version       显示版本");
}
