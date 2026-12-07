// SPDX-License-Identifier: GPL-3.0-or-later
//! 端到端测试：内置 ffmpeg -> lavfi 样片 -> probe -> 编码 -> 音轨 / 取消。
//!
//! 没有内嵌 ffmpeg（未运行 `scripts/fetch-ffmpeg.sh` 的 debug 构建）时整体
//! 跳过；CI 会先执行 fetch 脚本，因此这里是真正的验收测试。

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use vw_core::encoder::{self, EncodeError, EncodeSettings, IdentityFilter, ProcessOptions};
use vw_core::ffbin;
use vw_core::probe;
use vw_core::subproc::{self, CancelToken};

/// 测试用临时目录，Drop 时递归删除。
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("vw_it_{tag}_{}_{}", std::process::id(), nonce));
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

/// 取内置 ffmpeg；未内嵌时返回 None 以便跳过测试。
fn embedded_ffmpeg() -> Option<PathBuf> {
    if !ffbin::embedded_available() {
        eprintln!("跳过：构建未内嵌 ffmpeg（先运行 scripts/fetch-ffmpeg.sh）");
        return None;
    }
    Some(ffbin::ensure_embedded_ffmpeg().expect("解包内置 ffmpeg 失败"))
}

fn run_ffmpeg(exe: &Path, args: &[OsString]) -> subproc::Captured {
    let captured = subproc::run_capture(exe, args, Duration::from_secs(180))
        .unwrap_or_else(|err| panic!("运行 ffmpeg 失败：{err}"));
    assert!(
        captured.status.success(),
        "ffmpeg 退出码 {:?}：{}",
        captured.status.code(),
        captured.stderr_tail(1000)
    );
    captured
}

fn has_temp_files(dir: &Path) -> bool {
    fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().starts_with(".vw_tmp_"))
        })
        .unwrap_or(false)
}

#[test]
fn embedded_ffmpeg_extracts_and_runs() {
    let Some(exe) = embedded_ffmpeg() else {
        return;
    };
    let metadata = fs::metadata(&exe).expect("内置 ffmpeg 文件存在");
    assert!(
        metadata.len() > 20 * 1024 * 1024,
        "内置 ffmpeg 体积异常：{} 字节",
        metadata.len()
    );
    let captured =
        subproc::run_capture(&exe, ["-version"], Duration::from_secs(60)).expect("执行 -version");
    assert!(captured.status.success());
    assert!(captured.stdout_lossy().contains("ffmpeg version"));
    assert!(!ffbin::embedded_build().is_empty());
}

#[test]
fn sample_roundtrip_preserves_audio() {
    let Some(exe) = embedded_ffmpeg() else {
        return;
    };
    let dir = TempDir::new("roundtrip");
    let sample = dir.path().join("sample.mp4");
    let output = dir.path().join("output.mp4");

    encoder::generate_sample_video(&exe, &sample, (320, 180), 0.5, 15, true).expect("生成样片");
    let before = probe::probe(&exe, &sample).expect("探测样片");
    assert_eq!((before.width, before.height), (320, 180));
    assert!((before.fps - 15.0).abs() < 1e-6);
    assert!(before.has_audio, "样片应带音轨");

    let settings = EncodeSettings {
        hw_decode: false,
        ..EncodeSettings::default()
    };
    let stats = encoder::process(
        ProcessOptions {
            ffmpeg: &exe,
            input: &sample,
            output: &output,
            settings,
            cancel: None,
            progress: None,
        },
        &IdentityFilter,
    )
    .expect("编码流程成功");

    assert!(stats.frames > 0, "至少编码一帧");
    assert_eq!((stats.width, stats.height), (320, 180));
    let size = fs::metadata(&output).expect("输出存在").len();
    assert!(size > 1000, "输出过小：{size} 字节");

    let after = probe::probe(&exe, &output).expect("探测输出");
    assert!(after.has_audio, "输出必须保留音轨");
    assert_eq!((after.width, after.height), (320, 180));
    assert!(
        after.frames.abs_diff(before.frames) <= 1,
        "音轨保留且时长基本不变（输入 {} 帧，输出 {} 帧）",
        before.frames,
        after.frames
    );

    assert!(!has_temp_files(dir.path()), "不应残留 .vw_tmp_ 临时文件");
}

#[test]
fn cancel_midway_stops_and_cleans_temp_files() {
    let Some(exe) = embedded_ffmpeg() else {
        return;
    };
    let dir = TempDir::new("cancel");
    let sample = dir.path().join("sample.mp4");
    let output = dir.path().join("output.mp4");

    if std::env::var_os("VW_PIPELINE_TRACE").is_some() {
        eprintln!("[vw-test] generating sample");
    }
    encoder::generate_sample_video(&exe, &sample, (640, 360), 2.0, 30, true).expect("生成样片");
    if std::env::var_os("VW_PIPELINE_TRACE").is_some() {
        eprintln!("[vw-test] sample ready, process start");
    }

    let token = CancelToken::new();
    let cancel_from_callback = token.clone();
    let settings = EncodeSettings {
        hw_decode: false,
        ..EncodeSettings::default()
    };
    let result = encoder::process(
        ProcessOptions {
            ffmpeg: &exe,
            input: &sample,
            output: &output,
            settings,
            cancel: Some(token.clone()),
            progress: Some(Box::new(move |done, _total| {
                if done >= 2 {
                    cancel_from_callback.cancel();
                }
            })),
        },
        &IdentityFilter,
    );

    if std::env::var_os("VW_PIPELINE_TRACE").is_some() {
        eprintln!("[vw-test] process returned: {result:?}");
    }
    match result {
        Err(EncodeError::Cancelled { done, .. }) => assert!(done >= 2, "取消前的进度应保留"),
        other => panic!("应返回取消错误，实际：{other:?}"),
    }
    assert!(!output.exists(), "取消后不应产生输出文件");
    assert!(
        !has_temp_files(dir.path()),
        "取消后临时文件必须在 writer 关闭后删除"
    );
}

#[test]
fn cancelled_before_start_returns_immediately() {
    let Some(exe) = embedded_ffmpeg() else {
        return;
    };
    let dir = TempDir::new("cancel_before");
    let sample = dir.path().join("sample.mp4");
    let output = dir.path().join("output.mp4");
    encoder::generate_sample_video(&exe, &sample, (160, 90), 0.5, 15, false).expect("生成样片");

    let token = CancelToken::new();
    token.cancel();
    let settings = EncodeSettings {
        hw_decode: false,
        ..EncodeSettings::default()
    };
    let result = encoder::process(
        ProcessOptions {
            ffmpeg: &exe,
            input: &sample,
            output: &output,
            settings,
            cancel: Some(token),
            progress: None,
        },
        &IdentityFilter,
    );
    assert!(matches!(
        result,
        Err(EncodeError::Cancelled { done: 0, .. })
    ));
    assert!(!output.exists());
}

#[test]
fn audio_copy_falls_back_to_aac_for_incompatible_container() {
    let Some(exe) = embedded_ffmpeg() else {
        return;
    };
    let dir = TempDir::new("audio_fallback");
    let input = dir.path().join("pcm_input.mkv");
    let output = dir.path().join("output.mp4");

    // WavPack 音轨在 mkv 里合法，但拷进 mp4 会失败，触发 AAC 回退。
    let args: Vec<OsString> = [
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=duration=0.5:size=160x90:rate=15",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:duration=0.5",
        "-c:v",
        "libx264",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "wavpack",
        "-strict",
        "experimental",
        "-shortest",
    ]
    .iter()
    .map(OsString::from)
    .chain(std::iter::once(input.as_os_str().to_owned()))
    .collect();
    run_ffmpeg(&exe, &args);

    let before = probe::probe(&exe, &input).expect("探测输入");
    assert!(before.has_audio, "mkv 应带 WavPack 音轨");

    let settings = EncodeSettings {
        hw_decode: false,
        ..EncodeSettings::default()
    };
    encoder::process(
        ProcessOptions {
            ffmpeg: &exe,
            input: &input,
            output: &output,
            settings,
            cancel: None,
            progress: None,
        },
        &IdentityFilter,
    )
    .expect("编码 + 音频回退成功");

    let after = probe::probe(&exe, &output).expect("探测输出");
    assert!(after.has_audio, "回退后仍应有音轨");

    let captured = subproc::run_capture(
        &exe,
        [
            std::ffi::OsStr::new("-hide_banner"),
            std::ffi::OsStr::new("-i"),
            output.as_os_str(),
        ],
        Duration::from_secs(60),
    )
    .expect("探测输出音轨编码");
    let stderr = captured.stderr_tail(4000);
    assert!(
        stderr.contains("Audio: aac"),
        "应回退为 AAC 音轨，实际：{stderr}"
    );
}
