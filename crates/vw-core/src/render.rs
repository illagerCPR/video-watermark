// SPDX-License-Identifier: GPL-3.0-or-later
//! 水印单元格渲染：文字 / 图片、旋转、全屏平铺瓦片。
//!
//! 与 0.x 的 `app/core/watermark.py` 对应：
//!
//! - 文字先按字号与换行渲染成透明 RGBA 单元格，移动模式下再缩放到目标宽度；
//! - 图片按目标宽度做 Lanczos 缩放，再应用圆角与整体透明度；
//! - 平铺模式把单元格按角度旋转后，以 `tile_dx/tile_dy` 间距铺满整帧，
//!   生成一张与帧等大的透明瓦片（每帧只需一次合成）。
//!
//! 栅格化使用 `tiny-skia`：输出像素为**预乘 alpha** 的 RGBA，
//! 合成到 RGB 帧时可直接用 `src + dst * (1 - alpha)`。

use std::path::Path;

use ab_glyph::{Font, FontVec, OutlineCurve};
use image::imageops::FilterType;
use tiny_skia::{
    Color, FillRule, FilterQuality, LineCap, LineJoin, Paint, Path as SkiaPath, PathBuilder,
    Pixmap, PixmapPaint, Shader, Stroke, Transform,
};

use crate::config::{KIND_IMAGE, MODE_MOTION, WatermarkConfig};
use crate::font::{self, FontError};

/// 渲染错误。
#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("图片水印不存在：{0}")]
    ImageNotFound(String),
    #[error("读取图片失败：{path}：{message}")]
    ImageLoad { path: String, message: String },
    #[error(transparent)]
    Font(#[from] FontError),
    #[error("无效的帧尺寸：{0}x{1}")]
    InvalidFrameSize(u32, u32),
    #[error("无法创建 {0}x{1} 的绘图缓冲区")]
    Canvas(u32, u32),
}

// ---------------------------------------------------------------------------
// 对外入口
// ---------------------------------------------------------------------------

/// 按当前配置渲染单个水印单元格（未旋转），并换算好目标宽度。
///
/// - 平铺-文字：按 `font_size` 自然尺寸
/// - 平铺-图片：宽度 = `frame_w * img_scale`
/// - 移动模式（文字/图片）：宽度 = `frame_w * motion_scale`
pub fn render_cell(
    cfg: &WatermarkConfig,
    frame_w: u32,
    frame_h: u32,
) -> Result<Pixmap, RenderError> {
    if frame_w == 0 || frame_h == 0 {
        return Err(RenderError::InvalidFrameSize(frame_w, frame_h));
    }
    if cfg.mode == MODE_MOTION {
        let target = scale_to_pixels(frame_w, cfg.motion_scale);
        if cfg.kind == KIND_IMAGE {
            render_image_cell(cfg, Some(target))
        } else {
            let force_size = (target as f64 * 0.9) as u32;
            render_text_cell(cfg, Some(target), Some(force_size.max(12)))
        }
    } else if cfg.kind == KIND_IMAGE {
        let target = scale_to_pixels(frame_w, cfg.img_scale);
        render_image_cell(cfg, Some(target))
    } else {
        render_text_cell(cfg, None, None)
    }
}

/// 渲染多行文字为透明 RGBA 图。
///
/// `target_width > 0` 时按目标宽度等比缩放（移动模式按比例控制大小）；
/// `force_size > 0` 时忽略 `cfg.font_size` 用指定字号。
pub fn render_text_cell(
    cfg: &WatermarkConfig,
    target_width: Option<u32>,
    force_size: Option<u32>,
) -> Result<Pixmap, RenderError> {
    let size = force_size.unwrap_or(cfg.font_size).max(1);
    let cell = render_text(
        &cfg.text,
        &cfg.font_name,
        size,
        cfg.text_color,
        cfg.text_opacity,
        cfg.stroke_width,
        cfg.stroke_color,
    )?;
    let Some(target) = target_width.filter(|width| *width > 0) else {
        return Ok(cell);
    };
    if cell.width() == target {
        return Ok(cell);
    }
    let ratio = target as f64 / cell.width() as f64;
    let height = ((cell.height() as f64 * ratio) as u32).max(1);
    Ok(resize_pixmap(&cell, target, height))
}

/// 加载图片并返回透明 RGBA 单元格。
///
/// `target_width > 0` 时按目标宽度缩放；圆角与透明度在此应用。
pub fn render_image_cell(
    cfg: &WatermarkConfig,
    target_width: Option<u32>,
) -> Result<Pixmap, RenderError> {
    let path = Path::new(&cfg.image_path);
    if !path.is_file() {
        return Err(RenderError::ImageNotFound(cfg.image_path.clone()));
    }
    let image = image::open(path)
        .map_err(|err| RenderError::ImageLoad {
            path: cfg.image_path.clone(),
            message: err.to_string(),
        })?
        .to_rgba8();
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return Err(RenderError::ImageLoad {
            path: cfg.image_path.clone(),
            message: "图片尺寸为 0".to_string(),
        });
    }

    let (new_width, new_height) = match target_width.filter(|target| *target > 0) {
        Some(target) => {
            let scaled = (height as f64 * target as f64 / width as f64) as u32;
            (target, scaled.max(1))
        }
        None => (width, height),
    };
    let resized = if (new_width, new_height) == (width, height) {
        image
    } else {
        image::imageops::resize(&image, new_width, new_height, FilterType::Lanczos3)
    };

    let radius = (cfg.img_radius as f32).min(new_width.min(new_height) as f32 / 2.0);
    let opacity = cfg.img_opacity as f32 / 255.0;
    let mut canvas =
        Pixmap::new(new_width, new_height).ok_or(RenderError::Canvas(new_width, new_height))?;
    let data = canvas.data_mut();
    for y in 0..new_height {
        for x in 0..new_width {
            let pixel = resized.get_pixel(x, y).0;
            let mut alpha = pixel[3] as f32 * opacity;
            if radius > 0.0 {
                alpha *= corner_coverage(x, y, new_width, new_height, radius);
            }
            let alpha = alpha.round().clamp(0.0, 255.0) as u32;
            let offset = ((y * new_width + x) * 4) as usize;
            data[offset] = (pixel[0] as u32 * alpha / 255) as u8;
            data[offset + 1] = (pixel[1] as u32 * alpha / 255) as u8;
            data[offset + 2] = (pixel[2] as u32 * alpha / 255) as u8;
            data[offset + 3] = alpha as u8;
        }
    }
    Ok(canvas)
}

/// 直接渲染一段文字（供轨迹示意图等内部使用）。
#[allow(clippy::too_many_arguments)]
pub fn render_text(
    text: &str,
    font_name: &str,
    size: u32,
    color: [u8; 3],
    opacity: u8,
    stroke_width: u32,
    stroke_color: [u8; 3],
) -> Result<Pixmap, RenderError> {
    let size = size.max(1);
    let loaded = font::load_font(font_name, size as f32)?;
    let scale = loaded.px_per_unit();
    let font = loaded.font();

    let effective_text = if text.is_empty() { " " } else { text };
    let lines: Vec<&str> = effective_text.split('\n').collect();
    let line_height = size as f32 * 1.25;
    let padding = (size / 4).max(4) as f32;

    let widths: Vec<f32> = lines
        .iter()
        .map(|line| measure_line(font, line, scale))
        .collect();
    let text_width = widths.iter().copied().fold(0.0f32, f32::max);
    let canvas_width = (text_width + padding * 2.0).ceil().max(1.0) as u32;
    let canvas_height = (line_height * lines.len() as f32 + padding * 2.0)
        .ceil()
        .max(1.0) as u32;
    let mut pixmap = Pixmap::new(canvas_width, canvas_height)
        .ok_or(RenderError::Canvas(canvas_width, canvas_height))?;

    let fill = Paint {
        shader: Shader::SolidColor(Color::from_rgba8(color[0], color[1], color[2], opacity)),
        anti_alias: true,
        ..Paint::default()
    };
    let stroke_paint = Paint {
        shader: Shader::SolidColor(Color::from_rgba8(
            stroke_color[0],
            stroke_color[1],
            stroke_color[2],
            255,
        )),
        anti_alias: true,
        ..Paint::default()
    };
    // Pillow 的描边从字形向外扩张 `stroke_width` 像素；tiny-skia 的描边
    // 以路径为中心，因此宽度取两倍，填充再覆盖内侧。
    let stroke = Stroke {
        width: stroke_width as f32 * 2.0,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };

    let ascent = font.ascent_unscaled() * scale;
    for (index, line) in lines.iter().enumerate() {
        let baseline = padding + ascent + index as f32 * line_height;
        // 与 Pillow 一致：用墨迹宽度居中，起点即字形原点。
        let start_x = (canvas_width as f32 - widths[index]) / 2.0;
        let Some(path) = build_line_path(font, line, start_x, baseline, scale) else {
            continue;
        };
        if stroke_width > 0 {
            pixmap.stroke_path(&path, &stroke_paint, &stroke, Transform::identity(), None);
        }
        pixmap.fill_path(&path, &fill, FillRule::Winding, Transform::identity(), None);
    }
    Ok(pixmap)
}

/// 旋转单元格（角度为 0 时原样返回）。
///
/// 角度方向与 Pillow `Image.rotate` 一致：正值逆时针。
pub fn rotate_cell(cell: &Pixmap, angle_deg: f64) -> Pixmap {
    if !angle_deg.is_finite() || angle_deg == 0.0 {
        return cell.clone();
    }
    let angle = angle_deg as f32;
    let radians = angle.to_radians();
    let (sin, cos) = radians.sin_cos();
    let width = cell.width() as f32;
    let height = cell.height() as f32;
    let new_width = (width * cos.abs() + height * sin.abs()).ceil().max(1.0) as u32;
    let new_height = (width * sin.abs() + height * cos.abs()).ceil().max(1.0) as u32;
    let Some(mut out) = Pixmap::new(new_width, new_height) else {
        return cell.clone();
    };
    let transform = Transform::from_translate(-width / 2.0, -height / 2.0)
        .post_concat(Transform::from_rotate(-angle))
        .post_concat(Transform::from_translate(
            new_width as f32 / 2.0,
            new_height as f32 / 2.0,
        ));
    out.draw_pixmap(
        0,
        0,
        cell.as_ref(),
        &PixmapPaint {
            quality: FilterQuality::Bicubic,
            ..PixmapPaint::default()
        },
        transform,
        None,
    );
    out
}

/// 生成覆盖整帧的透明平铺瓦片（RGBA，帧等大）。
///
/// 流程：渲染单元格 → 旋转 → 按间距行列平铺。
pub fn make_tile(cfg: &WatermarkConfig, frame_w: u32, frame_h: u32) -> Result<Pixmap, RenderError> {
    if frame_w == 0 || frame_h == 0 {
        return Err(RenderError::InvalidFrameSize(frame_w, frame_h));
    }
    let cell = render_cell(cfg, frame_w, frame_h)?;
    let cell = rotate_cell(&cell, cfg.angle);
    if cell.width() == 0 || cell.height() == 0 {
        return Err(RenderError::InvalidFrameSize(frame_w, frame_h));
    }

    let step_x = (cfg.tile_dx as i64).max(cell.width() as i64 + 8);
    let step_y = (cfg.tile_dy as i64).max(cell.height() as i64 + 8);

    let mut tile = Pixmap::new(frame_w, frame_h).ok_or(RenderError::Canvas(frame_w, frame_h))?;
    let pixel_paint = PixmapPaint::default();
    let transform = Transform::identity();

    let i_start = if cfg.offset_x != 0 {
        -1 - (cfg.offset_x as i64).div_euclid(step_x)
    } else {
        -1
    };
    let i_end = frame_w as i64 / step_x + 1;
    let j_start = if cfg.offset_y != 0 {
        -1 - (cfg.offset_y as i64).div_euclid(step_y)
    } else {
        -1
    };
    let j_end = frame_h as i64 / step_y + 1;
    let cell_width = cell.width() as i64;
    let cell_height = cell.height() as i64;

    for row in j_start..=j_end {
        let y = cfg.offset_y as i64 + row * step_y;
        if y > frame_h as i64 || y + cell_height < 0 {
            continue;
        }
        for column in i_start..=i_end {
            let x = cfg.offset_x as i64 + column * step_x;
            if x > frame_w as i64 || x + cell_width < 0 {
                continue;
            }
            let (Ok(x), Ok(y)) = (i32::try_from(x), i32::try_from(y)) else {
                continue;
            };
            tile.draw_pixmap(x, y, cell.as_ref(), &pixel_paint, transform, None);
        }
    }
    Ok(tile)
}

// ---------------------------------------------------------------------------
// 内部实现
// ---------------------------------------------------------------------------

/// `frame_w * ratio` 截断后至少 8 像素（旧版 `max(8, int(...))`）。
fn scale_to_pixels(frame_w: u32, ratio: f64) -> u32 {
    let scaled = (frame_w as f64 * ratio) as u32;
    scaled.max(8)
}

/// 一行文字的墨迹宽度（Pillow `textbbox` 的口径，不含左右留白）。
fn measure_line(font: &FontVec, line: &str, scale: f32) -> f32 {
    let mut pen_x = 0.0f32;
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut previous = None;
    for character in line.chars() {
        let glyph = font.glyph_id(character);
        if let Some(previous) = previous {
            pen_x += font.kern_unscaled(previous, glyph) * scale;
        }
        if let Some(outline) = font.outline(glyph) {
            min_x = min_x.min(pen_x + outline.bounds.min.x * scale);
            max_x = max_x.max(pen_x + outline.bounds.max.x * scale);
        }
        pen_x += font.h_advance_unscaled(glyph) * scale;
        previous = Some(glyph);
    }
    if max_x > min_x { max_x - min_x } else { 0.0 }
}

/// 把一行文字的字形轮廓拼成 tiny-skia 路径（像素坐标）。
fn build_line_path(
    font: &FontVec,
    line: &str,
    start_x: f32,
    baseline: f32,
    scale: f32,
) -> Option<SkiaPath> {
    let mut builder = PathBuilder::new();
    let mut pen_x = start_x;
    let mut previous = None;
    let mut last_end = (f32::NAN, f32::NAN);
    let mut has_curves = false;
    let mut contour_open = false;

    for character in line.chars() {
        let glyph = font.glyph_id(character);
        if let Some(previous) = previous {
            pen_x += font.kern_unscaled(previous, glyph) * scale;
        }
        if let Some(outline) = font.outline(glyph) {
            for curve in &outline.curves {
                let start = curve_start(curve);
                let end = curve_end(curve);
                let start_px = (pen_x + start.0 * scale, baseline - start.1 * scale);
                if !(last_end.0.is_finite()
                    && (start_px.0 - last_end.0).abs() < 0.01
                    && (start_px.1 - last_end.1).abs() < 0.01)
                {
                    // 新轮廓开始：先闭合上一段，否则描边会在接缝处留口。
                    if contour_open {
                        builder.close();
                    }
                    builder.move_to(start_px.0, start_px.1);
                    contour_open = true;
                }
                match *curve {
                    OutlineCurve::Line(_, to) => {
                        builder.line_to(pen_x + to.x * scale, baseline - to.y * scale);
                    }
                    OutlineCurve::Quad(_, control, to) => {
                        builder.quad_to(
                            pen_x + control.x * scale,
                            baseline - control.y * scale,
                            pen_x + to.x * scale,
                            baseline - to.y * scale,
                        );
                    }
                    OutlineCurve::Cubic(_, control1, control2, to) => {
                        builder.cubic_to(
                            pen_x + control1.x * scale,
                            baseline - control1.y * scale,
                            pen_x + control2.x * scale,
                            baseline - control2.y * scale,
                            pen_x + to.x * scale,
                            baseline - to.y * scale,
                        );
                    }
                }
                last_end = (pen_x + end.0 * scale, baseline - end.1 * scale);
                has_curves = true;
            }
        }
        pen_x += font.h_advance_unscaled(glyph) * scale;
        previous = Some(glyph);
    }

    if !has_curves {
        return None;
    }
    if contour_open {
        builder.close();
    }
    builder.finish()
}

fn curve_start(curve: &OutlineCurve) -> (f32, f32) {
    let point = match curve {
        OutlineCurve::Line(from, _) => from,
        OutlineCurve::Quad(from, _, _) => from,
        OutlineCurve::Cubic(from, _, _, _) => from,
    };
    (point.x, point.y)
}

fn curve_end(curve: &OutlineCurve) -> (f32, f32) {
    let point = match curve {
        OutlineCurve::Line(_, to) => to,
        OutlineCurve::Quad(_, _, to) => to,
        OutlineCurve::Cubic(_, _, _, to) => to,
    };
    (point.x, point.y)
}

fn resize_pixmap(source: &Pixmap, width: u32, height: u32) -> Pixmap {
    // 大幅缩小时先逐级减半，再做最后一次双三次缩放：单次 4x4 卷积在
    // 5 倍以上降采样时会漏掉笔画覆盖，逐级减半近似盒式滤波，观感更接近
    // Pillow 的 LANCZOS。
    let mut current = source.clone();
    while current.width() >= width.saturating_mul(2) && current.height() >= height.saturating_mul(2)
    {
        let next_width = (current.width() / 2).max(width);
        let next_height = (current.height() / 2).max(height);
        current = scale_pixmap_once(&current, next_width, next_height);
    }
    scale_pixmap_once(&current, width, height)
}

fn scale_pixmap_once(source: &Pixmap, width: u32, height: u32) -> Pixmap {
    let Some(mut out) = Pixmap::new(width, height) else {
        return source.clone();
    };
    let transform = Transform::from_scale(
        width as f32 / source.width() as f32,
        height as f32 / source.height() as f32,
    );
    out.draw_pixmap(
        0,
        0,
        source.as_ref(),
        &PixmapPaint {
            quality: FilterQuality::Bicubic,
            ..PixmapPaint::default()
        },
        transform,
        None,
    );
    out
}

/// 圆角覆盖率：像素中心到圆角圆心的距离，1 像素过渡。
fn corner_coverage(x: u32, y: u32, width: u32, height: u32, radius: f32) -> f32 {
    let px = x as f32 + 0.5;
    let py = y as f32 + 0.5;
    let cx = px.clamp(radius, width as f32 - radius);
    let cy = py.clamp(radius, height as f32 - radius);
    let dx = px - cx;
    let dy = py - cy;
    let distance = (dx * dx + dy * dy).sqrt();
    (radius - distance + 0.5).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn font_available() -> bool {
        font::default_font_name().is_some()
    }

    fn text_config() -> WatermarkConfig {
        WatermarkConfig {
            text: "AB".to_string(),
            font_size: 32,
            angle: 0.0,
            text_opacity: 255,
            ..WatermarkConfig::default()
        }
    }

    fn alpha_pixels(pixmap: &Pixmap) -> usize {
        pixmap.data().chunks_exact(4).filter(|px| px[3] > 0).count()
    }

    fn opaque_pixels(pixmap: &Pixmap) -> usize {
        pixmap
            .data()
            .chunks_exact(4)
            .filter(|px| px[3] > 200)
            .count()
    }

    struct TempPng(std::path::PathBuf);

    impl TempPng {
        fn solid(width: u32, height: u32, color: [u8; 4]) -> Self {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "vw_render_{}_{}.png",
                std::process::id(),
                nonce
            ));
            let image = image::RgbaImage::from_pixel(width, height, image::Rgba(color));
            image.save(&path).expect("写入测试 PNG");
            Self(path)
        }
    }

    impl Drop for TempPng {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn text_cell_contains_glyph_pixels() {
        if !font_available() {
            eprintln!("跳过：系统没有可用字体");
            return;
        }
        let cell = render_text_cell(&text_config(), None, None).expect("文字单元格");
        assert!(cell.width() > 0 && cell.height() > 0);
        let ink = alpha_pixels(&cell);
        assert!(ink > 20, "文字单元格几乎没有像素：{ink}");
        // 四角应当是透明的。
        assert_eq!(cell.data()[3], 0, "左上角应透明");
    }

    #[test]
    fn text_cell_scales_to_target_width() {
        if !font_available() {
            return;
        }
        let cell = render_text_cell(&text_config(), Some(100), None).expect("缩放单元格");
        assert_eq!(cell.width(), 100);
        assert!(cell.height() > 0);
        let unscaled = render_text_cell(&text_config(), None, None).unwrap();
        assert!(cell.height() >= unscaled.height(), "缩放后高度应保持比例");
    }

    #[test]
    fn multiline_text_is_taller_than_single_line() {
        if !font_available() {
            return;
        }
        let single = render_text_cell(&text_config(), None, None).unwrap();
        let multi = render_text_cell(
            &WatermarkConfig {
                text: "AB\nCD\nEF".to_string(),
                ..text_config()
            },
            None,
            None,
        )
        .unwrap();
        assert!(multi.height() > single.height() * 2);
    }

    #[test]
    fn stroke_adds_ink_around_glyphs() {
        if !font_available() {
            return;
        }
        let plain = render_text_cell(&text_config(), None, None).unwrap();
        let stroked = render_text_cell(
            &WatermarkConfig {
                stroke_width: 4,
                stroke_color: [0, 0, 0],
                ..text_config()
            },
            None,
            None,
        )
        .unwrap();
        assert!(
            alpha_pixels(&stroked) > alpha_pixels(&plain),
            "描边应增加覆盖像素"
        );
    }

    #[test]
    fn missing_image_reports_error() {
        let cfg = WatermarkConfig {
            kind: KIND_IMAGE.to_string(),
            image_path: "does-not-exist-logo.png".to_string(),
            ..WatermarkConfig::default()
        };
        assert!(matches!(
            render_image_cell(&cfg, Some(40)),
            Err(RenderError::ImageNotFound(_))
        ));
        assert!(matches!(
            render_cell(&cfg, 320, 180),
            Err(RenderError::ImageNotFound(_))
        ));
    }

    #[test]
    fn image_cell_scales_and_applies_opacity() {
        let png = TempPng::solid(4, 4, [255, 0, 0, 255]);
        let cfg = WatermarkConfig {
            kind: KIND_IMAGE.to_string(),
            image_path: png.0.display().to_string(),
            img_scale: 0.25,
            img_opacity: 128,
            img_radius: 0,
            ..WatermarkConfig::default()
        };
        let cell = render_cell(&cfg, 160, 90).expect("图片单元格");
        assert_eq!((cell.width(), cell.height()), (40, 40));
        let data = cell.data();
        let center = ((20 * 40 + 20) * 4) as usize;
        assert_eq!(data[center], 128, "预乘后的红色分量应约等于透明度");
        assert_eq!(data[center + 1], 0);
        assert_eq!(data[center + 3], 128);
    }

    #[test]
    fn rounded_corners_are_transparent() {
        let png = TempPng::solid(8, 8, [0, 255, 0, 255]);
        let cfg = WatermarkConfig {
            kind: KIND_IMAGE.to_string(),
            image_path: png.0.display().to_string(),
            img_scale: 0.5,
            img_opacity: 255,
            img_radius: 16,
            ..WatermarkConfig::default()
        };
        let cell = render_cell(&cfg, 160, 90).unwrap();
        let corner = cell.data()[3];
        assert!(corner < 32, "圆角处应接近透明，实际 alpha={corner}");
        let center = ((40 * 80 + 40) * 4 + 3) as usize;
        assert!(cell.data()[center] > 200, "中心应保持不透明");
    }

    #[test]
    fn rotation_expands_canvas_and_preserves_ink() {
        if !font_available() {
            return;
        }
        let cell = render_text_cell(&text_config(), None, None).unwrap();
        let ink_before = alpha_pixels(&cell);
        let rotated = rotate_cell(&cell, 30.0);
        assert!(rotated.width() > cell.width());
        assert!(rotated.height() > cell.height());
        let ink_after = alpha_pixels(&rotated);
        let ratio = ink_after as f64 / ink_before as f64;
        assert!(
            (0.5..1.8).contains(&ratio),
            "旋转后墨迹量应大致守恒（{ink_before} -> {ink_after}）"
        );
    }

    #[test]
    fn zero_rotation_is_identity() {
        if !font_available() {
            return;
        }
        let cell = render_text_cell(&text_config(), None, None).unwrap();
        let same = rotate_cell(&cell, 0.0);
        assert_eq!(same.width(), cell.width());
        assert_eq!(same.height(), cell.height());
        assert_eq!(same.data(), cell.data());
    }

    #[test]
    fn tile_fills_frame_with_repeated_marks() {
        if !font_available() {
            return;
        }
        let cfg = WatermarkConfig {
            tile_dx: 60,
            tile_dy: 40,
            angle: 0.0,
            ..text_config()
        };
        let tile = make_tile(&cfg, 240, 160).expect("平铺瓦片");
        assert_eq!((tile.width(), tile.height()), (240, 160));
        let ink = alpha_pixels(&tile);
        let cell = render_text_cell(&cfg, None, None).unwrap();
        let cell_ink = alpha_pixels(&cell);
        assert!(
            ink >= cell_ink * 4,
            "平铺瓦片应包含多个单元格（瓦片 {ink}，单元格 {cell_ink}）"
        );
    }

    #[test]
    fn tile_offset_changes_pattern() {
        if !font_available() {
            return;
        }
        let base = WatermarkConfig {
            tile_dx: 60,
            tile_dy: 40,
            angle: 0.0,
            ..text_config()
        };
        let shifted = WatermarkConfig {
            offset_x: 20,
            offset_y: 10,
            ..base.clone()
        };
        let a = make_tile(&base, 200, 120).unwrap();
        let b = make_tile(&shifted, 200, 120).unwrap();
        assert_ne!(a.data(), b.data(), "偏移应改变平铺图案");
    }

    #[test]
    fn motion_cell_uses_motion_scale() {
        if !font_available() {
            return;
        }
        let cfg = WatermarkConfig {
            mode: MODE_MOTION.to_string(),
            motion_scale: 0.5,
            ..text_config()
        };
        let cell = render_cell(&cfg, 400, 200).unwrap();
        assert_eq!(cell.width(), 200);
        assert!(opaque_pixels(&cell) > 0);
    }
}
