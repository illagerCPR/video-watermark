// SPDX-License-Identifier: GPL-3.0-or-later
//! M3 命令行验收：参数契约、配置打印、错误退出码、串并字节一致。
//!
//! 通过 `CARGO_BIN_EXE_video-watermark` 直接运行编译好的可执行文件；
//! 没有内嵌 ffmpeg 时相关用例跳过（CI 会先执行 `scripts/fetch-ffmpeg.sh`）。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use vw_core::encoder;

fn binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_video-watermark"))
}

fn run(args: &[&str]) -> Output {
    Command::new(binary())
        .args(args)
        .output()
        .expect("启动 video-watermark 失败")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// 预热并返回内置 ffmpeg；未内嵌时返回 None 以便跳过。
fn ffmpeg_ready() -> Option<PathBuf> {
    if !vw_core::ffbin::embedded_available() {
        eprintln!("跳过：构建未内嵌 ffmpeg（先运行 scripts/fetch-ffmpeg.sh）");
        return None;
    }
    Some(vw_core::ffbin::ensure_embedded_ffmpeg().expect("解包内置 ffmpeg 失败"))
}

fn font_ready() -> bool {
    vw_core::font::default_font_name().is_some()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("vw_cli_it_{tag}_{}_{}", std::process::id(), nonce));
        fs::create_dir_all(&path).expect("创建测试临时目录");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sample_video(ffmpeg: &Path, dir: &TempDir) -> PathBuf {
    let path = dir.path().join("sample.mp4");
    encoder::generate_sample_video(ffmpeg, &path, (320, 180), 0.8, 15, true).expect("生成样片");
    path
}

fn config_from_stdout(output: &Output) -> serde_json::Value {
    let text = stdout(output);
    let start = text.find('{').expect("输出中应有 JSON 配置");
    serde_json::from_str(&text[start..]).expect("配置 JSON 应可解析")
}

#[test]
fn version_and_help_are_available() {
    let version = run(&["--version"]);
    assert!(version.status.success());
    let expected = format!("video-watermark {}", env!("CARGO_PKG_VERSION"));
    assert!(
        stdout(&version).contains(&expected),
        "版本输出：{}",
        stdout(&version)
    );

    let help = run(&["--help"]);
    assert!(help.status.success());
    let text = stdout(&help);
    for flag in [
        "--input",
        "--output",
        "--set",
        "--print-config",
        "--parallel",
        "--hw-encoder",
        "--no-hw-decode",
    ] {
        assert!(text.contains(flag), "帮助缺少 {flag}");
    }
}

#[test]
fn usage_errors_exit_with_two() {
    assert_eq!(run(&["--no-such-flag"]).status.code(), Some(2));
    assert_eq!(run(&["--mode", "bogus"]).status.code(), Some(2));
    assert_eq!(run(&["--input", "only-input.mp4"]).status.code(), Some(2));
}

#[test]
fn print_config_defaults_and_overrides() {
    if ffmpeg_ready().is_none() {
        return;
    }
    let output = run(&["--print-config"]);
    assert!(output.status.success(), "stderr={}", stderr(&output));
    let text = stdout(&output);
    assert!(
        text.starts_with("ffmpeg: "),
        "应先打印 ffmpeg 解析行：{text}"
    );
    let cfg = config_from_stdout(&output);
    assert_eq!(cfg["kind"], "text");

    let forced = run(&["--print-config", "--ffmpeg", "internal"]);
    assert!(forced.status.success(), "stderr={}", stderr(&forced));
    assert!(stdout(&forced).contains("内置"));
    assert_eq!(cfg["mode"], "tiled");
    assert_eq!(cfg["font_size"], 48);
    assert_eq!(cfg["text"], "CONFIDENTIAL");

    let output = run(&[
        "--print-config",
        "--mode",
        "motion",
        "--trajectory",
        "circle",
        "--angle",
        "-30",
        "--image",
        "logo.png",
        "--set",
        "font_size=64",
        "--set",
        "text_color=1,2,3",
        "--set",
        "motion_rotate=yes",
    ]);
    assert!(output.status.success(), "stderr={}", stderr(&output));
    let cfg = config_from_stdout(&output);
    assert_eq!(cfg["mode"], "motion");
    assert_eq!(cfg["trajectory"], "circle");
    assert_eq!(cfg["angle"], -30.0);
    assert_eq!(cfg["kind"], "image");
    assert_eq!(cfg["image_path"], "logo.png");
    assert_eq!(cfg["font_size"], 64);
    assert_eq!(cfg["text_color"], serde_json::json!([1, 2, 3]));
    assert_eq!(cfg["motion_rotate"], true);
}

#[test]
fn config_file_is_loaded_before_cli_overrides() {
    if ffmpeg_ready().is_none() {
        return;
    }
    let dir = TempDir::new("config");
    let config = dir.path().join("cfg.json");
    fs::write(
        &config,
        r#"{"text":"来自配置","font_size":30,"mode":"motion","trajectory":"figure8"}"#,
    )
    .unwrap();
    let output = run(&[
        "--print-config",
        "--config",
        config.to_str().unwrap(),
        "--set",
        "font_size=52",
    ]);
    assert!(output.status.success(), "stderr={}", stderr(&output));
    let cfg = config_from_stdout(&output);
    assert_eq!(cfg["text"], "来自配置");
    assert_eq!(cfg["font_size"], 52);
    assert_eq!(cfg["mode"], "motion");
    assert_eq!(cfg["trajectory"], "figure8");
}

#[test]
fn invalid_set_values_exit_with_one() {
    if ffmpeg_ready().is_none() {
        return;
    }
    let output = run(&["--print-config", "--set", "no_such_field=1"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("未知配置字段"));

    let output = run(&["--print-config", "--set", "font_size=48.5"]);
    assert_eq!(output.status.code(), Some(1));

    let output = run(&["--print-config", "--set", "novalue"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("k=v"));
}

#[test]
fn explicit_unavailable_hw_encoder_is_reported() {
    let Some(ffmpeg) = ffmpeg_ready() else {
        return;
    };
    if !font_ready() {
        eprintln!("跳过：系统没有可用字体");
        return;
    }
    let dir = TempDir::new("hw_reject");
    let input = sample_video(&ffmpeg, &dir);
    let output = dir.path().join("hw.mp4");
    // d3d12va 只支持 HEVC：请求 H.264 必然不可用，与机器有没有 GPU 无关。
    let result = run(&[
        "--input",
        input.to_str().unwrap(),
        "--output",
        output.to_str().unwrap(),
        "--hw-encoder",
        "d3d12va",
        "--hw-codec",
        "h264",
        "--no-hw-decode",
    ]);
    assert_eq!(result.status.code(), Some(1), "stderr={}", stderr(&result));
    let text = stderr(&result);
    assert!(
        text.contains("Microsoft D3D12VA 硬件编码器不可用"),
        "错误应说明具体编码器：{text}"
    );
    assert!(!output.exists(), "失败时不应留下输出文件");
}

#[test]
fn serial_and_parallel_outputs_are_byte_identical() {
    let Some(ffmpeg) = ffmpeg_ready() else {
        return;
    };
    if !font_ready() {
        eprintln!("跳过：系统没有可用字体");
        return;
    }
    let dir = TempDir::new("pipeline");
    let input = sample_video(&ffmpeg, &dir);
    let serial = dir.path().join("serial.mp4");
    let parallel = dir.path().join("parallel.mp4");

    let common = [
        "--mode",
        "tiled",
        "--text",
        "M3 流水线\n第二行",
        "--angle",
        "20",
        "--set",
        "text_opacity=180",
        "--set",
        "stroke_width=2",
        "--crf",
        "23",
        "--preset",
        "medium",
        "--hw-encoder",
        "none",
        "--no-hw-decode",
    ];

    let mut serial_args: Vec<&str> = vec!["--input", input.to_str().unwrap()];
    serial_args.extend(["--output", serial.to_str().unwrap()]);
    serial_args.extend(common);
    serial_args.extend(["--parallel", "1"]);
    let result = run(&serial_args);
    assert!(result.status.success(), "串行失败：{}", stderr(&result));
    assert!(stdout(&result).contains("完成:"));
    assert!(stdout(&result).contains("编码器: libx264"));

    let mut parallel_args: Vec<&str> = vec!["--input", input.to_str().unwrap()];
    parallel_args.extend(["--output", parallel.to_str().unwrap()]);
    parallel_args.extend(common);
    parallel_args.extend(["--parallel", "4"]);
    let result = run(&parallel_args);
    assert!(result.status.success(), "并行失败：{}", stderr(&result));

    let serial_bytes = fs::read(&serial).expect("读取串行输出");
    let parallel_bytes = fs::read(&parallel).expect("读取并行输出");
    assert!(
        serial_bytes == parallel_bytes,
        "串行/并行输出不一致：{} vs {} 字节",
        serial_bytes.len(),
        parallel_bytes.len()
    );

    let meta = vw_core::probe::probe(&ffmpeg, &serial).expect("探测输出");
    assert_eq!((meta.width, meta.height), (320, 180));
    assert_eq!(meta.frames, 12, "0.8s @ 15fps 应为 12 帧");
    assert!(meta.has_audio, "输出应保留音轨");
}

#[test]
fn scale_option_resizes_output() {
    let Some(ffmpeg) = ffmpeg_ready() else {
        return;
    };
    if !font_ready() {
        eprintln!("跳过：系统没有可用字体");
        return;
    }
    let dir = TempDir::new("scale");
    let input = sample_video(&ffmpeg, &dir);
    let output = dir.path().join("scaled.mp4");
    let result = run(&[
        "--input",
        input.to_str().unwrap(),
        "--output",
        output.to_str().unwrap(),
        "--scale",
        "0.5",
        "--set",
        "text_opacity=255",
        "--hw-encoder",
        "none",
        "--no-hw-decode",
        "--parallel",
        "2",
    ]);
    assert!(result.status.success(), "stderr={}", stderr(&result));
    let meta = vw_core::probe::probe(&ffmpeg, &output).expect("探测缩放输出");
    assert_eq!((meta.width, meta.height), (160, 90));
    assert!(meta.has_audio);
}

#[test]
fn tui_without_terminal_fails_cleanly() {
    // 测试进程的 stdin/stdout 是管道而不是终端：TUI 应给出明确提示并退出 1，
    // 而不是进入原始模式或 panic。真实终端交互由 src/tui 的 TestBackend 用例覆盖。
    let output = run(&["--tui"]);
    assert_eq!(output.status.code(), Some(1), "stderr={}", stderr(&output));
    assert!(
        stderr(&output).contains("交互式终端"),
        "stderr={}",
        stderr(&output)
    );
}
