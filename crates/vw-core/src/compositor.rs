// SPDX-License-Identifier: GPL-3.0-or-later
//! 逐帧合成：把水印叠加到视频帧上。
//!
//! 与 0.x 的 `app/core/compositor.py` 对应：
//!
//! - 平铺模式：整帧瓦片一次 alpha 合成；
//! - 移动模式：单张单元格按轨迹坐标合成，`motion_rotate` 时逐帧旋转；
//! - `start_sec` / `end_sec` 控制水印出现的时间范围。
//!
//! 一次处理全程复用同一个合成器：瓦片 / 单元格只渲染一次。单元格与瓦片
//! 都是 `tiny-skia` 的**预乘 alpha** RGBA，叠加到不透明 RGB 帧时使用
//! `out = src + dst * (1 - alpha)`。

use tiny_skia::Pixmap;

use crate::config::{MODE_MOTION, WatermarkConfig};
use crate::encoder::{FrameFilter, FrameMeta};
use crate::render::{self, RenderError};
use crate::trajectory::{motion_angle, position_at};

/// 判断时刻 `t`（秒）是否在水印出现时间范围内。
pub fn in_time_range(cfg: &WatermarkConfig, t: f64) -> bool {
    if t < cfg.start_sec - 1e-6 {
        return false;
    }
    if let Some(end) = cfg.end_sec {
        if t > end + 1e-6 {
            return false;
        }
    }
    true
}

/// 合成器错误。
#[derive(Debug, thiserror::Error)]
pub enum ComposeError {
    #[error("帧数据长度 {actual} 与帧尺寸 {width}x{height} 不匹配（应为 {expected}）")]
    FrameSize {
        width: u32,
        height: u32,
        expected: usize,
        actual: usize,
    },
}

/// 一次视频处理全程复用的水印合成器。
pub struct WatermarkCompositor {
    cfg: WatermarkConfig,
    frame_w: u32,
    frame_h: u32,
    layer: Layer,
}

enum Layer {
    /// 平铺模式：与帧等大的透明瓦片。
    Tiled(Pixmap),
    /// 移动模式：未旋转的单元格。
    Motion(Pixmap),
}

impl WatermarkCompositor {
    /// 预渲染水印层；平铺模式生成整帧瓦片，移动模式只渲染单元格。
    pub fn new(cfg: &WatermarkConfig, frame_w: u32, frame_h: u32) -> Result<Self, RenderError> {
        let layer = if cfg.mode == MODE_MOTION {
            Layer::Motion(render::render_cell(cfg, frame_w, frame_h)?)
        } else {
            Layer::Tiled(render::make_tile(cfg, frame_w, frame_h)?)
        };
        Ok(Self {
            cfg: cfg.clone(),
            frame_w,
            frame_h,
            layer,
        })
    }

    /// 帧宽。
    pub fn frame_w(&self) -> u32 {
        self.frame_w
    }

    /// 帧高。
    pub fn frame_h(&self) -> u32 {
        self.frame_h
    }

    /// 水印是否在 `t` 时刻出现。
    pub fn in_time_range(&self, t: f64) -> bool {
        in_time_range(&self.cfg, t)
    }

    /// 把水印叠加到一帧 rgb24 数据上（原地修改）。
    pub fn apply(&self, frame: &mut [u8], t: f64) -> Result<(), ComposeError> {
        let expected = self.frame_w as usize * self.frame_h as usize * 3;
        if frame.len() != expected {
            return Err(ComposeError::FrameSize {
                width: self.frame_w,
                height: self.frame_h,
                expected,
                actual: frame.len(),
            });
        }
        if !self.in_time_range(t) {
            return Ok(());
        }

        match &self.layer {
            Layer::Tiled(tile) => {
                blend_pixmap(frame, self.frame_w, self.frame_h, tile, 0, 0);
            }
            Layer::Motion(cell) => {
                let rotated = if self.cfg.motion_rotate {
                    let angle = motion_angle(&self.cfg, t);
                    if angle != 0.0 {
                        Some(render::rotate_cell(cell, angle))
                    } else {
                        None
                    }
                } else {
                    None
                };
                let layer = rotated.as_ref().unwrap_or(cell);
                let (x, y) = position_at(
                    &self.cfg,
                    t,
                    self.frame_w,
                    self.frame_h,
                    layer.width(),
                    layer.height(),
                );
                // 与旧版 int(x) 一致：向零截断。
                blend_pixmap(frame, self.frame_w, self.frame_h, layer, x as i32, y as i32);
            }
        }
        Ok(())
    }
}

/// 把预乘 alpha 的像素层叠加到不透明 RGB 帧上。
fn blend_pixmap(
    frame: &mut [u8],
    frame_w: u32,
    frame_h: u32,
    source: &Pixmap,
    offset_x: i32,
    offset_y: i32,
) {
    let source_w = source.width() as i32;
    let source_h = source.height() as i32;
    let frame_w_i32 = frame_w as i32;
    let frame_h_i32 = frame_h as i32;
    let data = source.data();

    for source_y in 0..source_h {
        let dest_y = offset_y + source_y;
        if dest_y < 0 || dest_y >= frame_h_i32 {
            continue;
        }
        for source_x in 0..source_w {
            let dest_x = offset_x + source_x;
            if dest_x < 0 || dest_x >= frame_w_i32 {
                continue;
            }
            let source_index = ((source_y as u32 * source.width() + source_x as u32) * 4) as usize;
            let alpha = data[source_index + 3] as u32;
            if alpha == 0 {
                continue;
            }
            let frame_index = ((dest_y as u32 * frame_w + dest_x as u32) * 3) as usize;
            for channel in 0..3 {
                let destination = frame[frame_index + channel] as u32;
                // source 通道已是预乘值：out = src + dst * (1 - a)。
                let blended =
                    data[source_index + channel] as u32 + (destination * (255 - alpha) + 127) / 255;
                frame[frame_index + channel] = blended.min(255) as u8;
            }
        }
    }
}

/// 把 [`WatermarkCompositor`] 接入编码帧管道。
pub struct WatermarkFilter {
    compositor: WatermarkCompositor,
}

impl WatermarkFilter {
    pub fn new(cfg: &WatermarkConfig, frame_w: u32, frame_h: u32) -> Result<Self, RenderError> {
        Ok(Self {
            compositor: WatermarkCompositor::new(cfg, frame_w, frame_h)?,
        })
    }
}

impl FrameFilter for WatermarkFilter {
    fn apply(&mut self, frame: &mut [u8], meta: FrameMeta) -> Result<(), String> {
        self.compositor
            .apply(frame, meta.timestamp)
            .map_err(|err| err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::KIND_IMAGE;

    fn solid_frame(width: u32, height: u32, value: u8) -> Vec<u8> {
        vec![value; (width * height * 3) as usize]
    }

    struct TempPng(std::path::PathBuf);

    impl TempPng {
        fn solid(width: u32, height: u32, color: [u8; 4]) -> Self {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let path =
                std::env::temp_dir().join(format!("vw_comp_{}_{}.png", std::process::id(), nonce));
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

    fn changed_pixels(before: &[u8], after: &[u8]) -> usize {
        before
            .chunks_exact(3)
            .zip(after.chunks_exact(3))
            .filter(|(a, b)| a != b)
            .count()
    }

    #[test]
    fn time_range_gates_start_and_end() {
        let cfg = WatermarkConfig {
            start_sec: 1.0,
            end_sec: Some(2.0),
            ..WatermarkConfig::default()
        };
        assert!(!in_time_range(&cfg, 0.5));
        assert!(in_time_range(&cfg, 1.0));
        assert!(in_time_range(&cfg, 1.5));
        assert!(in_time_range(&cfg, 2.0));
        assert!(!in_time_range(&cfg, 2.5));

        let no_end = WatermarkConfig {
            start_sec: 0.5,
            end_sec: None,
            ..WatermarkConfig::default()
        };
        assert!(!in_time_range(&no_end, 0.0));
        assert!(in_time_range(&no_end, 100.0));
    }

    #[test]
    fn tiled_mode_marks_frame_only_inside_time_range() {
        if crate::font::default_font_name().is_none() {
            eprintln!("跳过：系统没有可用字体");
            return;
        }
        let cfg = WatermarkConfig {
            text: "M2".to_string(),
            font_size: 24,
            angle: 0.0,
            tile_dx: 80,
            tile_dy: 60,
            start_sec: 1.0,
            end_sec: Some(2.0),
            ..WatermarkConfig::default()
        };
        let comp = WatermarkCompositor::new(&cfg, 240, 160).expect("合成器");
        let original = solid_frame(240, 160, 0);

        let mut outside = original.clone();
        comp.apply(&mut outside, 0.5).expect("时间范围外应直接返回");
        assert_eq!(outside, original, "时间范围外不应修改帧");

        let mut inside = original.clone();
        comp.apply(&mut inside, 1.5).expect("时间范围内应合成");
        let changed = changed_pixels(&original, &inside);
        assert!(changed > 300, "平铺水印覆盖像素过少：{changed}");
    }

    #[test]
    fn rejects_frame_with_wrong_length() {
        let cfg = WatermarkConfig::default();
        let comp = WatermarkCompositor::new(&cfg, 64, 64).expect("合成器");
        let mut short = vec![0u8; 10];
        assert!(matches!(
            comp.apply(&mut short, 0.0),
            Err(ComposeError::FrameSize { .. })
        ));
    }

    #[test]
    fn motion_mode_places_cell_at_trajectory_start() {
        let png = TempPng::solid(60, 40, [255, 0, 0, 255]);
        let cfg = WatermarkConfig {
            kind: KIND_IMAGE.to_string(),
            image_path: png.0.display().to_string(),
            mode: MODE_MOTION.to_string(),
            trajectory: "horizontal".to_string(),
            motion_scale: 0.2,
            img_opacity: 255,
            start_sec: 0.0,
            end_sec: None,
            ..WatermarkConfig::default()
        };
        let width = 320;
        let height = 180;
        let comp = WatermarkCompositor::new(&cfg, width, height).expect("合成器");
        let original = solid_frame(width, height, 255);
        let mut frame = original.clone();
        comp.apply(&mut frame, 0.0).expect("合成");

        // 单元格宽度 = 320 * 0.2 = 64，高 = 64 * 40/60 ≈ 42（截断）。
        let (x, y) = position_at(&cfg, 0.0, width, height, 64, (40.0f64 * 64.0 / 60.0) as u32);
        assert_eq!((x as i32, y as i32), (8, 69));
        let center_x = x as u32 + 32;
        let center_y = y as u32 + 21;
        let index = ((center_y * width + center_x) * 3) as usize;
        assert_eq!(frame[index], 255, "中心应为图片的红色");
        assert_eq!(frame[index + 1], 0);
        assert_eq!(frame[index + 2], 0);
        // 单元格之外的左上角不应被修改。
        assert_eq!(frame[0], 255);
        assert_eq!(frame[1], 255);
        assert_eq!(frame[2], 255);
    }

    #[test]
    fn motion_rotation_keeps_watermark_visible() {
        if crate::font::default_font_name().is_none() {
            return;
        }
        let cfg = WatermarkConfig {
            mode: MODE_MOTION.to_string(),
            trajectory: "circle".to_string(),
            motion_rotate: true,
            motion_scale: 0.3,
            ..WatermarkConfig::default()
        };
        let comp = WatermarkCompositor::new(&cfg, 320, 180).expect("合成器");
        let original = solid_frame(320, 180, 0);
        for t in [0.0, 1.0, 2.0, 3.9] {
            let mut frame = original.clone();
            comp.apply(&mut frame, t).expect("旋转合成");
            assert!(
                changed_pixels(&original, &frame) > 50,
                "t={t} 时旋转水印不可见"
            );
        }
    }

    #[test]
    fn watermark_filter_uses_frame_timestamp() {
        if crate::font::default_font_name().is_none() {
            return;
        }
        let cfg = WatermarkConfig {
            text: "F".to_string(),
            font_size: 20,
            angle: 0.0,
            ..WatermarkConfig::default()
        };
        let mut filter = WatermarkFilter::new(&cfg, 160, 90).expect("过滤器");
        let meta = FrameMeta {
            index: 3,
            timestamp: 0.2,
            width: 160,
            height: 90,
            fps: 15.0,
        };
        let mut frame = solid_frame(160, 90, 0);
        filter.apply(&mut frame, meta).expect("过滤一帧");
        assert!(frame.iter().any(|value| *value != 0), "帧应被加上水印");
    }
}
