// SPDX-License-Identifier: GPL-3.0-or-later
//! 命令行入口：一次处理一个视频（GUI/TUI 之外的脚本化用法）。
//!
//! 参数、`--set k=v` 的类型转换、`--print-config`、退出码与输出文案都
//! 对齐 0.x 的 `app/cli.py`；`--tui` 与 `--selftest` 在此统一分发。

use std::fs;
use std::io::Write;
use std::path::PathBuf;

use clap::Parser;
use vw_core::VERSION;
use vw_core::compositor::WatermarkFilter;
use vw_core::config::WatermarkConfig;
use vw_core::encoder::{self, EncodeSettings, ProcessOptions};
use vw_core::ffbin;
use vw_core::probe;

/// 命令行参数（与 0.x 的 argparse 一一对应）。
#[derive(Debug, Parser)]
#[command(
    name = "video-watermark",
    version = VERSION,
    about = "视频水印工具（命令行）",
    disable_help_subcommand = true
)]
struct Cli {
    /// 输入视频（--tui 模式下可省略）
    #[arg(long)]
    input: Option<PathBuf>,

    /// 输出视频（--tui 模式下可省略）
    #[arg(long)]
    output: Option<PathBuf>,

    /// 进入 TUI 交互模式（v0.5.0 起；忽略 input/output）
    #[arg(long)]
    tui: bool,

    /// JSON 配置（可选）
    #[arg(long)]
    config: Option<PathBuf>,

    /// 平铺 / 移动
    #[arg(long, value_parser = ["tiled", "motion"])]
    mode: Option<String>,

    /// 文字 / 图片水印
    #[arg(long, value_parser = ["text", "image"])]
    kind: Option<String>,

    /// 文字内容（\n 换行）
    #[arg(long)]
    text: Option<String>,

    /// 图片水印路径
    #[arg(long)]
    image: Option<PathBuf>,

    /// 平铺旋转角度
    #[arg(long, allow_hyphen_values = true)]
    angle: Option<f64>,

    /// 移动轨迹
    #[arg(long)]
    trajectory: Option<String>,

    /// 覆盖字段：--set k=v（可重复）
    #[arg(long = "set", value_name = "k=v", action = clap::ArgAction::Append)]
    set: Vec<String>,

    /// H.264 CRF
    #[arg(long, default_value_t = 23)]
    crf: u8,

    /// libx264 preset
    #[arg(long, default_value = "medium")]
    preset: String,

    /// 输出缩放比例（1.0 = 原尺寸）
    #[arg(long, default_value_t = 1.0)]
    scale: f64,

    /// 硬件编码器：auto / none / nvenc / qsv / amf / d3d12va / mf
    #[arg(
        long = "hw-encoder",
        default_value = "auto",
        value_parser = ["auto", "none", "nvenc", "qsv", "amf", "d3d12va", "mf"]
    )]
    hw_encoder: String,

    /// 硬件编码的视频编码：h264 / hevc（仅硬件编码时生效）
    #[arg(long = "hw-codec", default_value = "h264", value_parser = ["h264", "hevc"])]
    hw_codec: String,

    /// 禁用硬件解码（默认启用 -hwaccel auto，失败自动回退）
    #[arg(long = "no-hw-decode")]
    no_hw_decode: bool,

    /// 帧流水线并行 worker 数：0=自动、1=串行、N=指定
    #[arg(long, default_value_t = 0)]
    parallel: usize,

    /// 指定 ffmpeg 可执行文件路径（internal=强制内置）
    #[arg(long)]
    ffmpeg: Option<String>,

    /// 打印最终配置后退出
    #[arg(long = "print-config")]
    print_config: bool,

    /// 打包自检（内置 ffmpeg + 编码链路）
    #[arg(long)]
    selftest: bool,
}

/// 命令行运行入口，返回进程退出码。
pub fn run(args: &[String]) -> i32 {
    let mut argv: Vec<String> = Vec::with_capacity(args.len() + 1);
    argv.push("video-watermark".to_string());
    argv.extend_from_slice(args);
    let cli = match Cli::try_parse_from(&argv) {
        Ok(cli) => cli,
        Err(err) => {
            let _ = err.print();
            return err.exit_code();
        }
    };

    if cli.selftest {
        return crate::app::selftest();
    }

    // --ffmpeg 写入环境变量，由 ffbin 解析层统一生效（须在任何 ffmpeg 调用前）。
    // SAFETY: 程序刚启动、尚未创建任何线程，写环境变量不会与并发读取竞争。
    if let Some(ffmpeg) = &cli.ffmpeg {
        unsafe {
            std::env::set_var("VIDEO_WATERMARK_FFMPEG", ffmpeg);
        }
    }

    // TUI 交互模式：进入终端全屏界面，忽略 input/output/print-config（同 0.x）。
    if cli.tui {
        return crate::tui::run(cli.config.clone());
    }

    let ffbin_info = match ffbin::resolve(None) {
        Ok(info) => info,
        Err(err) => {
            eprintln!("ffmpeg 解析失败：{err}");
            return 1;
        }
    };
    if ffbin_info.note.is_empty() {
        println!(
            "ffmpeg: {}  [{}]",
            ffbin_info.exe.display(),
            ffbin_info.source.label()
        );
    } else {
        println!(
            "ffmpeg: {}  [{}]  {}",
            ffbin_info.exe.display(),
            ffbin_info.source.label(),
            ffbin_info.note
        );
    }

    let cfg = match build_config(&cli) {
        Ok(cfg) => cfg,
        Err(message) => {
            eprintln!("{message}");
            return 1;
        }
    };
    if cli.print_config {
        println!("{}", cfg.to_json());
        return 0;
    }

    let (Some(input), Some(output)) = (cli.input.as_deref(), cli.output.as_deref()) else {
        eprintln!("错误：--input 与 --output 为必填（或使用 --tui 进入交互模式）");
        return 2;
    };

    let meta = match probe::probe(&ffbin_info.exe, input) {
        Ok(meta) => meta,
        Err(err) => {
            eprintln!("探测输入视频失败：{err}");
            return 1;
        }
    };
    println!(
        "输入: {}  {}x{}  {:.2}fps  ~{:.1}s  ({}帧)",
        input.display(),
        meta.width,
        meta.height,
        meta.fps,
        meta.duration_sec,
        meta.frames
    );

    let (out_w, out_h) = encoder::output_size(meta.width, meta.height, cli.scale);
    let filter = match WatermarkFilter::new(&cfg, out_w, out_h) {
        Ok(filter) => filter,
        Err(err) => {
            eprintln!("准备水印失败：{err}");
            return 1;
        }
    };

    // 硬件编码参数直接交给引擎解析：auto 探测失败回退 libx264，显式指定
    // 不可用则在编码开始前报错（退出码 1，不静默回退）。
    let settings = EncodeSettings {
        crf: cli.crf,
        preset: cli.preset.clone(),
        scale: cli.scale,
        parallel: cli.parallel,
        hw_decode: !cli.no_hw_decode,
        hw_encoder: cli.hw_encoder.clone(),
        hw_codec: cli.hw_codec.clone(),
        ..EncodeSettings::default()
    };
    let started = std::time::Instant::now();
    let progress = Box::new(|done: u64, total: u64| {
        let Some(percent) = done.saturating_mul(100).checked_div(total) else {
            return;
        };
        let seconds = started.elapsed().as_secs_f64();
        let rate = if seconds > 0.0 {
            done as f64 / seconds
        } else {
            0.0
        };
        print!("\r  进度 {percent:3}%  ({done}/{total})  {rate:.1} 帧/秒");
        let _ = std::io::stdout().flush();
    });
    let options = ProcessOptions {
        ffmpeg: &ffbin_info.exe,
        input,
        output,
        settings,
        cancel: None,
        progress: Some(progress),
    };

    println!("开始处理...");
    match encoder::process(options, &filter) {
        Ok(stats) => {
            println!();
            println!(
                "完成: {}  {}x{}  {} 帧  {:.1} 帧/秒  (编码器: {})",
                output.display(),
                stats.width,
                stats.height,
                stats.frames,
                stats.processing_fps(),
                stats.codec
            );
            0
        }
        Err(err) => {
            println!();
            eprintln!("处理失败：{err}");
            1
        }
    }
}

/// 按旧版优先级组装最终配置：默认值 -> JSON -> 快捷参数 -> `--set`。
fn build_config(cli: &Cli) -> Result<WatermarkConfig, String> {
    let mut cfg = WatermarkConfig::default();
    if let Some(path) = &cli.config {
        let text = fs::read_to_string(path)
            .map_err(|err| format!("读取配置失败：{}：{err}", path.display()))?;
        cfg = WatermarkConfig::from_json(&text).map_err(|err| err.to_string())?;
    }
    if let Some(mode) = &cli.mode {
        cfg.mode = mode.clone();
    }
    if let Some(kind) = &cli.kind {
        cfg.kind = kind.clone();
    }
    if let Some(text) = &cli.text {
        cfg.text = text.clone();
    }
    if let Some(trajectory) = &cli.trajectory {
        cfg.trajectory = trajectory.clone();
    }
    if let Some(angle) = cli.angle {
        cfg.angle = angle;
    }
    if let Some(image) = &cli.image {
        cfg.image_path = image.display().to_string();
        cfg.kind = "image".to_string();
    }
    for pair in &cli.set {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(format!("--set 需形如 k=v：{pair}"));
        };
        cfg.set_field(key, value).map_err(|err| err.to_string())?;
    }
    Ok(cfg)
}

/// 供测试复用：给定参数返回退出码（不真正启动外部进程）。
#[cfg(test)]
pub fn parse_exit_code(args: &[&str]) -> i32 {
    let mut argv = vec!["video-watermark".to_string()];
    argv.extend(args.iter().map(|arg| (*arg).to_string()));
    match Cli::try_parse_from(&argv) {
        Ok(_) => 0,
        Err(err) => err.exit_code(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn cli_with(args: &[&str]) -> Cli {
        let mut argv = vec!["video-watermark".to_string()];
        argv.extend(args.iter().map(|arg| (*arg).to_string()));
        Cli::try_parse_from(&argv).expect("参数应解析成功")
    }

    #[test]
    fn parses_all_legacy_arguments() {
        let cli = cli_with(&[
            "--input",
            "in.mp4",
            "--output",
            "out.mp4",
            "--mode",
            "motion",
            "--kind",
            "image",
            "--text",
            "机密",
            "--image",
            "logo.png",
            "--angle",
            "-45.5",
            "--trajectory",
            "circle",
            "--set",
            "speed=2",
            "--set",
            "motion_rotate=yes",
            "--crf",
            "18",
            "--preset",
            "slow",
            "--scale",
            "0.5",
            "--hw-encoder",
            "none",
            "--hw-codec",
            "hevc",
            "--no-hw-decode",
            "--parallel",
            "4",
            "--ffmpeg",
            "internal",
        ]);
        assert_eq!(cli.input.as_deref(), Some(Path::new("in.mp4")));
        assert_eq!(cli.output.as_deref(), Some(Path::new("out.mp4")));
        assert_eq!(cli.mode.as_deref(), Some("motion"));
        assert_eq!(cli.kind.as_deref(), Some("image"));
        assert_eq!(cli.text.as_deref(), Some("机密"));
        assert_eq!(cli.angle, Some(-45.5));
        assert_eq!(cli.set.len(), 2);
        assert_eq!(cli.crf, 18);
        assert_eq!(cli.preset, "slow");
        assert_eq!(cli.scale, 0.5);
        assert_eq!(cli.hw_encoder, "none");
        assert_eq!(cli.hw_codec, "hevc");
        assert!(cli.no_hw_decode);
        assert_eq!(cli.parallel, 4);
        assert_eq!(cli.ffmpeg.as_deref(), Some("internal"));
    }

    #[test]
    fn config_precedence_matches_legacy_cli() {
        let dir = std::env::temp_dir().join(format!(
            "vw_cli_cfg_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cfg.json");
        fs::write(
            &path,
            r#"{"text":"配置文件","font_size":30,"mode":"motion","trajectory":"circle"}"#,
        )
        .unwrap();

        let cli = cli_with(&[
            "--config",
            path.to_str().unwrap(),
            "--text",
            "参数覆盖",
            "--set",
            "font_size=64",
            "--set",
            "text_color=1,2,3",
        ]);
        let cfg = build_config(&cli).expect("配置应组装成功");
        assert_eq!(cfg.text, "参数覆盖");
        assert_eq!(cfg.font_size, 64);
        assert_eq!(cfg.mode, "motion");
        assert_eq!(cfg.trajectory, "circle");
        assert_eq!(cfg.text_color, [1, 2, 3]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn image_flag_forces_image_kind() {
        let cfg = build_config(&cli_with(&["--image", "logo.png"])).unwrap();
        assert_eq!(cfg.kind, "image");
        assert_eq!(cfg.image_path, "logo.png");
    }

    #[test]
    fn bad_set_is_reported() {
        let cli = cli_with(&["--set", "font_size=48.5"]);
        assert!(build_config(&cli).is_err());
        let cli = cli_with(&["--set", "no_such=1"]);
        assert!(build_config(&cli).is_err());
        let cli = cli_with(&["--set", "novalue"]);
        assert!(build_config(&cli).is_err());
    }

    #[test]
    fn usage_errors_exit_with_two() {
        assert_eq!(parse_exit_code(&["--mode", "bogus"]), 2);
        assert_eq!(parse_exit_code(&["--no-such-flag"]), 2);
        assert_eq!(parse_exit_code(&["--help"]), 0);
        assert_eq!(parse_exit_code(&["--version"]), 0);
    }
}
