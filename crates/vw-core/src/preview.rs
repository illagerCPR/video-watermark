// SPDX-License-Identifier: GPL-3.0-or-later
//! 预览：单帧水印效果与移动轨迹示意图。
//!
//! 与 0.x 的 `app/core/preview.py` 对应，GUI / TUI / CLI 共用：
//!
//! - [`render_preview_frame`] 解码输入视频指定时刻的一帧，叠加水印后
//!   可选缩放为预览尺寸；
//! - [`sketch_trajectory`] 画出一个完整周期的轨迹示意图（白底）。
//!
//! 输出统一为**非预乘** RGBA（便于直接交给 egui 等界面层）。

use std::path::Path;

use image::imageops::FilterType;
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Shader,
    Stroke, Transform,
};

use crate::compositor::WatermarkCompositor;
use crate::config::{MODE_MOTION, WatermarkConfig};
use crate::encoder::{EncodeError, RawFrameReader};
use crate::probe::ProbeError;
use crate::render::{self, RenderError};
use crate::trajectory::{BASE_CYCLE_SECONDS, position_at};

/// 预览帧（非预乘 RGBA，行优先）。
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl PreviewFrame {
    /// 转为 `image` 的 RGBA 图（供保存 PNG 等）。
    pub fn to_rgba_image(&self) -> image::RgbaImage {
        image::RgbaImage::from_raw(self.width, self.height, self.rgba.clone())
            .expect("预览帧数据长度与尺寸一致")
    }
}

/// 预览错误。
#[derive(Debug, thiserror::Error)]
pub enum PreviewError {
    #[error(transparent)]
    Probe(#[from] ProbeError),
    #[error(transparent)]
    Encode(#[from] EncodeError),
    #[error("读取视频帧失败：{0}")]
    ReadFrame(String),
    #[error("帧 {index} 超出视频范围（共约 {frames} 帧）")]
    FrameOutOfRange { index: u64, frames: u64 },
    #[error(transparent)]
    Render(#[from] RenderError),
    #[error("合成预览帧失败：{0}")]
    Compose(String),
    #[error("无效的预览尺寸：{0}x{1}")]
    InvalidSize(u32, u32),
}

/// 渲染输入视频在 `t_sec` 秒处叠加水印后的帧。
///
/// `max_width > 0` 且画面更宽时按 Lanczos 缩放到该宽度。
pub fn render_preview_frame(
    ffmpeg: &Path,
    input: &Path,
    cfg: &WatermarkConfig,
    t_sec: f64,
    max_width: u32,
) -> Result<PreviewFrame, PreviewError> {
    let (mut reader, meta) = RawFrameReader::open_for(ffmpeg, input, false)?;
    let frame_len = meta.width as usize * meta.height as usize * 3;
    let mut frame = vec![0u8; frame_len];

    let fps = if meta.fps > 0.0 { meta.fps } else { 25.0 };
    let target = (t_sec * fps).round().max(0.0) as u64;
    let mut index = 0u64;
    loop {
        match reader.read_frame(&mut frame) {
            Ok(true) => {
                if index == target {
                    break;
                }
                index += 1;
            }
            Ok(false) => {
                let _ = reader.close();
                return Err(PreviewError::FrameOutOfRange {
                    index: target,
                    frames: meta.frames,
                });
            }
            Err(message) => {
                let _ = reader.close();
                return Err(PreviewError::ReadFrame(message));
            }
        }
    }
    // 我们只读了一部分帧，ffmpeg 可能因管道关闭而报错；这里不当作失败。
    let _ = reader.close();

    let compositor = WatermarkCompositor::new(cfg, meta.width, meta.height)?;
    compositor
        .apply(&mut frame, t_sec)
        .map_err(|err| PreviewError::Compose(err.to_string()))?;

    let image = image::RgbImage::from_raw(meta.width, meta.height, frame)
        .ok_or(PreviewError::InvalidSize(meta.width, meta.height))?;
    let image = if max_width > 0 && meta.width > max_width {
        let height =
            ((meta.height as f64 * max_width as f64 / meta.width as f64).round() as u32).max(1);
        image::imageops::resize(&image, max_width, height, FilterType::Lanczos3)
    } else {
        image
    };
    let image = image::DynamicImage::ImageRgb8(image).into_rgba8();
    Ok(PreviewFrame {
        width: image.width(),
        height: image.height(),
        rgba: image.into_raw(),
    })
}

/// 绘制移动水印一个完整周期的轨迹示意图（白底）。
///
/// 非移动模式返回一张提示图。
pub fn sketch_trajectory(
    cfg: &WatermarkConfig,
    frame_w: u32,
    frame_h: u32,
    steps: u32,
) -> Result<PreviewFrame, PreviewError> {
    if frame_w == 0 || frame_h == 0 {
        return Err(PreviewError::InvalidSize(frame_w, frame_h));
    }
    let mut canvas =
        Pixmap::new(frame_w, frame_h).ok_or(PreviewError::InvalidSize(frame_w, frame_h))?;
    canvas.fill(Color::from_rgba8(250, 250, 250, 255));

    if cfg.mode != MODE_MOTION {
        // 没有可用字体时退化为纯提示底色，不影响轨迹图功能。
        if let Ok(hint) = render::render_text(
            "请在移动模式下查看轨迹",
            "",
            18,
            [120, 120, 120],
            255,
            0,
            [0, 0, 0],
        ) {
            draw_at_center(&mut canvas, &hint);
        }
        return Ok(to_preview(canvas));
    }

    let cell = render::render_cell(cfg, frame_w, frame_h)?;
    let steps = steps.max(1);
    let mut points = Vec::with_capacity(steps as usize + 1);
    for step in 0..=steps {
        let t = BASE_CYCLE_SECONDS * step as f64 / steps as f64;
        points.push(position_at(
            cfg,
            t,
            frame_w,
            frame_h,
            cell.width(),
            cell.height(),
        ));
    }

    // 轨迹线。
    if let Some(first) = points.first() {
        let mut builder = PathBuilder::new();
        builder.move_to(first.0 as f32, first.1 as f32);
        for point in &points[1..] {
            builder.line_to(point.0 as f32, point.1 as f32);
        }
        if let Some(path) = builder.finish() {
            let paint = solid_paint([232, 92, 92]);
            let stroke = Stroke {
                width: 3.0,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Stroke::default()
            };
            canvas.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    }

    // 起点 / 终点标记。
    let start = points.first().copied().unwrap_or((0.0, 0.0));
    let end = points.last().copied().unwrap_or((0.0, 0.0));
    fill_circle(&mut canvas, start, 5.0, [232, 92, 92]);
    fill_circle(&mut canvas, end, 5.0, [64, 128, 255]);

    // 水印起始位置示意。
    if let Some(rect) = Rect::from_xywh(
        start.0 as f32,
        start.1 as f32,
        cell.width() as f32,
        cell.height() as f32,
    ) {
        let path = PathBuilder::from_rect(rect);
        let paint = solid_paint([64, 128, 255]);
        let stroke = Stroke {
            width: 2.0,
            ..Stroke::default()
        };
        canvas.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }

    // 图例（字体缺失时省略）。
    if let Ok(hint) = render::render_text(
        "红色线 = 移动轨迹   蓝框 = 水印起始位置",
        "",
        16,
        [80, 80, 80],
        255,
        0,
        [0, 0, 0],
    ) {
        canvas.draw_pixmap(
            8,
            8,
            hint.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
    }

    Ok(to_preview(canvas))
}

fn solid_paint(rgb: [u8; 3]) -> Paint<'static> {
    Paint {
        shader: Shader::SolidColor(Color::from_rgba8(rgb[0], rgb[1], rgb[2], 255)),
        anti_alias: true,
        ..Paint::default()
    }
}

fn fill_circle(canvas: &mut Pixmap, center: (f64, f64), radius: f32, rgb: [u8; 3]) {
    let mut builder = PathBuilder::new();
    builder.push_circle(center.0 as f32, center.1 as f32, radius);
    if let Some(path) = builder.finish() {
        canvas.fill_path(
            &path,
            &solid_paint(rgb),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

fn draw_at_center(canvas: &mut Pixmap, overlay: &Pixmap) {
    let x = ((canvas.width() as i64 - overlay.width() as i64) / 2).max(0) as i32;
    let y = ((canvas.height() as i64 - overlay.height() as i64) / 2).max(0) as i32;
    canvas.draw_pixmap(
        x,
        y,
        overlay.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
}

/// 预乘 RGBA → 非预乘 RGBA（画面不透明时数值不变）。
fn to_preview(pixmap: Pixmap) -> PreviewFrame {
    let width = pixmap.width();
    let height = pixmap.height();
    let mut data = pixmap.take();
    for pixel in data.chunks_exact_mut(4) {
        let alpha = pixel[3] as u32;
        if alpha > 0 && alpha < 255 {
            for channel in &mut pixel[..3] {
                *channel = ((*channel as u32 * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    PreviewFrame {
        width,
        height,
        rgba: data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::MODE_TILED;

    fn font_available() -> bool {
        crate::font::default_font_name().is_some()
    }

    fn red_pixels(frame: &PreviewFrame) -> usize {
        frame
            .rgba
            .chunks_exact(4)
            .filter(|px| px[0] > 200 && px[1] < 150 && px[2] < 150)
            .count()
    }

    #[test]
    fn sketch_non_motion_mode_returns_hint_image() {
        if !font_available() {
            eprintln!("跳过：系统没有可用字体");
            return;
        }
        let cfg = WatermarkConfig {
            mode: MODE_TILED.to_string(),
            ..WatermarkConfig::default()
        };
        let frame = sketch_trajectory(&cfg, 320, 180, 32).expect("提示图");
        assert_eq!((frame.width, frame.height), (320, 180));
        assert_eq!(frame.rgba.len(), 320 * 180 * 4);
        // 背景是 250 灰。
        assert_eq!(&frame.rgba[0..3], &[250, 250, 250]);
    }

    #[test]
    fn sketch_motion_mode_draws_red_trajectory() {
        if !font_available() {
            return;
        }
        let cfg = WatermarkConfig {
            mode: MODE_MOTION.to_string(),
            trajectory: "circle".to_string(),
            ..WatermarkConfig::default()
        };
        let frame = sketch_trajectory(&cfg, 320, 180, 120).expect("轨迹图");
        assert_eq!((frame.width, frame.height), (320, 180));
        assert!(red_pixels(&frame) > 150, "轨迹线像素过少");
        // 蓝色终点标记存在。
        let blue = frame
            .rgba
            .chunks_exact(4)
            .filter(|px| px[2] > 200 && px[0] < 150 && px[1] < 200)
            .count();
        assert!(blue > 20, "蓝色标记像素过少：{blue}");
    }

    #[test]
    fn sketch_rejects_empty_frame() {
        let cfg = WatermarkConfig::default();
        assert!(matches!(
            sketch_trajectory(&cfg, 0, 180, 32),
            Err(PreviewError::InvalidSize(0, 180))
        ));
    }
}
