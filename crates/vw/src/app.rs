// SPDX-License-Identifier: GPL-3.0-or-later
//! 模式分发与自检。
//!
//! M1 只提供版本、帮助与真实打包自检；M3/M6/M7 分别落地 CLI / TUI / GUI。

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use vw_core::VERSION;
use vw_core::encoder::{self, IdentityFilter, ProcessOptions};
use vw_core::ffbin;
use vw_core::probe;
use vw_core::subproc;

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
        Some("--selftest") => selftest(),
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
    println!("  video-watermark --selftest      打包自检（内置 ffmpeg + 编码链路）");
    println!("  video-watermark --version       显示版本");
    println!();
    println!("环境变量：");
    println!("  VIDEO_WATERMARK_FFMPEG=<路径|internal>   指定 ffmpeg 二进制");
    println!("  VIDEO_WATERMARK_FFBIN_DEBUG=1            输出 ffmpeg 解析决策日志");
}

// ---------------------------------------------------------------------------
// 自检（打包完整性 + 端到端编码链路）
// ---------------------------------------------------------------------------

fn selftest() -> i32 {
    println!("VideoWatermark 自检 v{VERSION}");
    let mut ok = true;

    // 1) 内置 ffmpeg：必须存在、可解包、可运行。
    let embedded = match ffbin::ensure_embedded_ffmpeg() {
        Ok(path) => {
            println!(
                "[通过] 内置 ffmpeg 解包：{}（{}）",
                path.display(),
                ffbin::embedded_build()
            );
            Some(path)
        }
        Err(err) => {
            eprintln!("[失败] 内置 ffmpeg 不可用：{err}");
            ok = false;
            None
        }
    };

    if let Some(exe) = embedded.as_deref() {
        match subproc::run_capture(exe, ["-version"], Duration::from_secs(60)) {
            Ok(captured) if captured.status.success() => {
                let first_line = captured
                    .stdout_lossy()
                    .lines()
                    .next()
                    .unwrap_or("ffmpeg（版本信息为空）")
                    .to_string();
                println!("[通过] 内置 ffmpeg 可运行：{first_line}");
            }
            Ok(captured) => {
                eprintln!(
                    "[失败] 内置 ffmpeg 退出码 {:?}：{}",
                    captured.status.code(),
                    captured.stderr_tail(500)
                );
                ok = false;
            }
            Err(err) => {
                eprintln!("[失败] 无法运行内置 ffmpeg：{err}");
                ok = false;
            }
        }
    }

    // 2) 解析层信息（自动切换失败不影响内置自检，只做展示）。
    match ffbin::resolve(None) {
        Ok(info) => println!(
            "[信息] ffmpeg 解析：{}（{}；{}）",
            info.exe.display(),
            info.source.label(),
            info.note
        ),
        Err(err) => println!("[信息] ffmpeg 解析未成功：{err}"),
    }

    let Some(exe) = embedded else {
        println!("SELFTEST_FAIL");
        return 1;
    };

    // 3) 端到端：lavfi 样片 -> probe -> 编码 -> 音轨保留。
    let dir = selftest_dir();
    if let Err(err) = std::fs::create_dir_all(&dir) {
        eprintln!("[失败] 无法创建自检临时目录 {}：{err}", dir.display());
        println!("SELFTEST_FAIL");
        return 1;
    }
    let sample = dir.join("sample.mp4");
    let output = dir.join("output.mp4");
    match run_pipeline(&exe, &sample, &output) {
        Ok(()) => println!("[通过] 样片生成、探测、编码与音轨保留"),
        Err(err) => {
            eprintln!("[失败] {err}");
            ok = false;
        }
    }
    let _ = std::fs::remove_dir_all(&dir);

    if ok {
        let resolved = ffbin::resolve(None)
            .map(|info| info.exe.display().to_string())
            .unwrap_or_else(|_| "unknown".to_string());
        println!("SELFTEST_OK ffmpeg={resolved} (bundled={})", exe.display());
        0
    } else {
        println!("SELFTEST_FAIL");
        1
    }
}

fn run_pipeline(exe: &Path, sample: &Path, output: &Path) -> Result<(), String> {
    encoder::generate_sample_video(exe, sample, (320, 180), 0.5, 15, true)
        .map_err(|err| format!("生成样片失败：{err}"))?;
    let before = probe::probe(exe, sample).map_err(|err| format!("探测样片失败：{err}"))?;

    // 自检不依赖 GPU：固定软件解码，保证无显卡机器上结果一致。
    let settings = encoder::EncodeSettings {
        hw_decode: false,
        ..encoder::EncodeSettings::default()
    };
    let options = ProcessOptions {
        ffmpeg: exe,
        input: sample,
        output,
        settings,
        cancel: None,
        progress: None,
    };
    let stats =
        encoder::process(options, &mut IdentityFilter).map_err(|err| format!("编码失败：{err}"))?;

    let size = std::fs::metadata(output)
        .map_err(|err| format!("读取输出文件失败：{err}"))?
        .len();
    if size <= 1000 {
        return Err(format!("输出文件过小：{size} 字节（应大于 1000）"));
    }
    let after = probe::probe(exe, output).map_err(|err| format!("探测输出失败：{err}"))?;
    if before.has_audio && !after.has_audio {
        return Err("输入有音轨，但输出没有音轨".to_string());
    }
    if after.width != stats.width || after.height != stats.height {
        return Err(format!(
            "输出尺寸不符：探测 {}x{}，期望 {}x{}",
            after.width, after.height, stats.width, stats.height
        ));
    }
    println!(
        "[信息] 编码 {} 帧，{}x{} @ {:.3} fps，输出 {} 字节（输入 {} 帧，音轨 {}）",
        stats.frames,
        stats.width,
        stats.height,
        stats.fps,
        size,
        before.frames,
        if before.has_audio { "保留" } else { "无" }
    );
    Ok(())
}

fn selftest_dir() -> std::path::PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    std::env::temp_dir().join(format!("vw_selftest_{}_{}", std::process::id(), nonce))
}
