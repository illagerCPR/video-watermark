// SPDX-License-Identifier: GPL-3.0-or-later
//! 视频信息探测：解析 `ffmpeg -i` 写入 stderr 的媒体信息。
//!
//! 解析规则与 0.x（`app/core/encoder.py::probe`）保持一致：
//!
//! - 尺寸：stderr 中第一个 `\d{2,5}x\d{2,5}`；
//! - 帧率：`<数字> fps`，缺失时退回 `<数字> tbr`；
//! - 时长：`Duration: H:MM:SS.ss`；
//! - 帧数：`round(时长 × 帧率)`（近似值，仅用于进度显示）；
//! - 音轨：出现 `Audio:` 且后面跟非空白字符。
//!
//! 没有采用正则库：规则简单且固定，手写扫描能减少依赖并便于逐条对照旧实现。

use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;

use crate::subproc::{self, SubprocError};

/// 媒体信息。
#[derive(Debug, Clone, PartialEq)]
pub struct MediaInfo {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration_sec: f64,
    /// 近似总帧数（时长 × 帧率四舍五入）；未知时为 0。
    pub frames: u64,
    pub has_audio: bool,
}

/// 探测错误。
#[derive(Debug, thiserror::Error)]
pub enum ProbeError {
    #[error("无法运行 ffmpeg 探测视频信息：{0}")]
    Run(#[from] SubprocError),
    #[error("无法解析视频信息：{path}\n{tail}")]
    Parse { path: String, tail: String },
}

/// 用指定 ffmpeg 探测媒体信息。
pub fn probe(ffmpeg: &Path, path: &Path) -> Result<MediaInfo, ProbeError> {
    let captured = subproc::run_capture(
        ffmpeg,
        [
            OsStr::new("-hide_banner"),
            OsStr::new("-i"),
            path.as_os_str(),
        ],
        Duration::from_secs(60),
    )?;
    let stderr = String::from_utf8_lossy(&captured.stderr);
    parse_stderr(&stderr).ok_or_else(|| ProbeError::Parse {
        path: path.display().to_string(),
        tail: tail_chars(&stderr, 500),
    })
}

/// 解析 `ffmpeg -i` 的 stderr；无法得到宽或帧率时返回 `None`。
pub fn parse_stderr(stderr: &str) -> Option<MediaInfo> {
    let (width, height) = find_size(stderr)?;

    let fps = find_number_before(stderr, " fps")
        .or_else(|| find_number_before(stderr, " tbr"))
        .unwrap_or(0.0);
    if width == 0 || fps == 0.0 {
        return None;
    }

    let duration_sec = find_duration(stderr).unwrap_or(0.0);
    let frames = if duration_sec > 0.0 {
        (duration_sec * fps).round() as u64
    } else {
        0
    };

    Some(MediaInfo {
        width,
        height,
        fps,
        duration_sec,
        frames,
        has_audio: has_audio(stderr),
    })
}

/// 取字符串末尾至多 `max_chars` 个字符（按字符而非字节，避免切坏 UTF-8）。
fn tail_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    text.chars().skip(count - max_chars).collect()
}

fn is_digit(byte: u8) -> bool {
    byte.is_ascii_digit()
}

/// 与旧版 `(\d{2,5})x(\d{2,5})` 的"首个匹配"语义一致。
fn find_size(text: &str) -> Option<(u32, u32)> {
    let bytes = text.as_bytes();
    for start in 0..bytes.len() {
        if !is_digit(bytes[start]) {
            continue;
        }
        let mut width_len = 0;
        while width_len < 5 && start + width_len < bytes.len() && is_digit(bytes[start + width_len])
        {
            width_len += 1;
        }
        if width_len < 2 {
            continue;
        }
        let x_pos = start + width_len;
        if x_pos >= bytes.len() || bytes[x_pos] != b'x' {
            continue;
        }
        let height_start = x_pos + 1;
        let mut height_len = 0;
        while height_len < 5
            && height_start + height_len < bytes.len()
            && is_digit(bytes[height_start + height_len])
        {
            height_len += 1;
        }
        if height_len < 2 {
            continue;
        }
        let width = text[start..x_pos].parse().ok()?;
        let height = text[height_start..height_start + height_len].parse().ok()?;
        return Some((width, height));
    }
    None
}

/// 找到 `<数字><suffix>` 中的数字（suffix 形如 `" fps"`、`" tbr"`）。
fn find_number_before(text: &str, suffix: &str) -> Option<f64> {
    for (idx, _) in text.match_indices(suffix) {
        let bytes = text.as_bytes();
        let mut start = idx;
        while start > 0 && (is_digit(bytes[start - 1]) || bytes[start - 1] == b'.') {
            start -= 1;
        }
        let token = &text[start..idx];
        // 去掉前导小数点后按 `<整数>[.<整数>]` 校验，模拟 `\d+(?:\.\d+)?`。
        let token = token.trim_start_matches('.');
        let mut parts = token.split('.');
        let int_part = parts.next().unwrap_or("");
        let frac_part = parts.next();
        if int_part.is_empty() || !int_part.bytes().all(is_digit) {
            continue;
        }
        if let Some(frac) = frac_part {
            if frac.is_empty() || !frac.bytes().all(is_digit) {
                continue;
            }
        }
        if parts.next().is_some() {
            continue;
        }
        if let Ok(value) = token.parse::<f64>() {
            return Some(value);
        }
    }
    None
}

/// 解析 `Duration: 00:01:02.34`。
fn find_duration(text: &str) -> Option<f64> {
    let idx = text.find("Duration:")?;
    let rest = text[idx + "Duration:".len()..].trim_start();
    let bytes = rest.as_bytes();
    let mut cursor = 0usize;
    let mut values = [0.0f64; 3];
    for (i, value) in values.iter_mut().enumerate() {
        let start = cursor;
        while cursor < bytes.len() && is_digit(bytes[cursor]) {
            cursor += 1;
        }
        if cursor == start {
            return None;
        }
        let integral: f64 = rest[start..cursor].parse().ok()?;
        if i < 2 {
            if cursor >= bytes.len() || bytes[cursor] != b':' {
                return None;
            }
            cursor += 1;
            *value = integral;
            continue;
        }
        // 秒部分允许小数（旧版正则：`\d+(?:\.\d+)?`）。
        if cursor < bytes.len() && bytes[cursor] == b'.' {
            cursor += 1;
            let frac_start = cursor;
            while cursor < bytes.len() && is_digit(bytes[cursor]) {
                cursor += 1;
            }
            if cursor == frac_start {
                return None;
            }
            *value = rest[start..cursor].parse().ok()?;
        } else {
            *value = integral;
        }
    }
    Some(values[0] * 3600.0 + values[1] * 60.0 + values[2])
}

/// 是否含音轨：`Audio:` 后必须还有非空白字符（`Audio:\s*\S+`）。
fn has_audio(text: &str) -> bool {
    text.match_indices("Audio:")
        .any(|(idx, pat)| text[idx + pat.len()..].chars().any(|c| !c.is_whitespace()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STREAM_WITH_AUDIO: &str = r#"ffmpeg version 8.1.4 Copyright (c) 2000-2026 the FFmpeg developers
Input #0, mov,mp4,m4a,3gp,3g2,mj2, from '/tmp/sample.mp4':
  Metadata:
    major_brand     : isom
  Duration: 00:00:00.53, start: 0.000000, bitrate: 327 kb/s
  Stream #0:0[0x1](und): Video: h264 (High) (avc1 / 0x31637661), yuv420p(tv, bt709, progressive), 320x180 [SAR 1:1 DAR 16:9], 154 kb/s, 15 fps, 15 tbr, 15360 tbn (default)
  Stream #0:1[0x2](und): Audio: aac (LC) (mp4a / 0x6134706D), 44100 Hz, mono, fltp, 69 kb/s (default)
"#;

    #[test]
    fn parses_mp4_with_audio() {
        let info = parse_stderr(STREAM_WITH_AUDIO).expect("应能解析");
        assert_eq!(info.width, 320);
        assert_eq!(info.height, 180);
        assert!((info.fps - 15.0).abs() < 1e-9);
        assert!((info.duration_sec - 0.53).abs() < 1e-9);
        assert_eq!(info.frames, 8); // round(0.53 * 15) = 8
        assert!(info.has_audio);
    }

    #[test]
    fn falls_back_to_tbr_and_detects_no_audio() {
        let stderr = r#"ffmpeg version 8.1.4
Input #0, matroska,webm, from 'clip.mkv':
  Duration: 00:01:01.50, start: 0.000000, bitrate: 1000 kb/s
  Stream #0:0: Video: h264, yuv420p, 1920x1080, 29.97 tbr, 1k tbn
"#;
        let info = parse_stderr(stderr).expect("应能解析");
        assert_eq!((info.width, info.height), (1920, 1080));
        assert!((info.fps - 29.97).abs() < 1e-9);
        assert!((info.duration_sec - 61.5).abs() < 1e-9);
        assert_eq!(info.frames, 1843); // round(61.5 * 29.97) = 1843
        assert!(!info.has_audio);
    }

    #[test]
    fn finds_first_size_like_old_regex() {
        let stderr = "Metadata:\n  encoder         : Lavf61.7.100\n  \
                       Duration: 00:00:01.00\n  \
                       Stream #0:0: Video: h264, yuv420p, 640x360, 30 fps\n";
        let (w, h) = find_size(stderr).unwrap();
        assert_eq!((w, h), (640, 360));
    }

    #[test]
    fn rejects_missing_size_or_fps() {
        assert!(parse_stderr("Input #0, mov, from 'x.mp4':").is_none());
        assert!(parse_stderr("Stream #0:0: Video: h264, 640x360\n").is_none());
    }

    #[test]
    fn parses_duration_with_fraction() {
        assert!((find_duration("Duration: 01:02:03.25, start: 0").unwrap() - 3723.25).abs() < 1e-9);
    }

    #[test]
    fn audio_requires_non_whitespace_after_label() {
        assert!(has_audio("Stream #0:1: Audio: aac (LC)"));
        assert!(!has_audio("Stream #0:1: Audio: \n"));
        assert!(!has_audio("Output #0, mp4, to 'x.mp4'"));
    }

    #[test]
    fn tail_chars_handles_utf8() {
        let text = "帧".repeat(600);
        assert_eq!(tail_chars(&text, 500).chars().count(), 500);
    }
}
