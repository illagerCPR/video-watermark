// SPDX-License-Identifier: GPL-3.0-or-later
//! TUI 预览：把 `PreviewFrame` 缩放到终端单元格，合并成半块像素（`▀`）。
//!
//! 每个字符格显示上下两个像素：上像素为前景色、下像素为背景色，等于把
//! 纵向分辨率翻倍（与 0.x 的 `tui_preview.py` 同一做法）。

use image::imageops::FilterType;
use ratatui::style::Color;
use vw_core::preview::PreviewFrame;

/// 一个半块像素格：上像素前景、下像素背景。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HalfCell {
    pub fg: Color,
    pub bg: Color,
}

/// 半块像素图。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HalfBlockImage {
    pub cols: u16,
    pub rows: u16,
    /// 行优先，长度 = `rows * cols`。
    pub cells: Vec<HalfCell>,
}

impl HalfBlockImage {
    pub fn cell(&self, row: usize, col: usize) -> Option<&HalfCell> {
        if row >= self.rows as usize || col >= self.cols as usize {
            return None;
        }
        self.cells.get(row * self.cols as usize + col)
    }
}

/// 把预览帧缩放到最多 `max_cols × max_rows` 个字符格，转成半块像素。
pub fn half_blocks(frame: &PreviewFrame, max_cols: u16, max_rows: u16) -> HalfBlockImage {
    let width = frame.width.max(1);
    let height = frame.height.max(1);
    let max_w = max_cols.max(1) as f64;
    let max_h = (max_rows.max(1) as f64) * 2.0;

    let ratio = (max_w / width as f64).min(max_h / height as f64);
    let cols = ((width as f64 * ratio).round() as u32)
        .clamp(1, max_cols as u32)
        .min(width);
    let mut pixel_rows = ((height as f64 * ratio).round() as u32)
        .clamp(2, max_rows as u32 * 2)
        .min(height.max(2));
    if pixel_rows % 2 == 1 {
        pixel_rows -= 1;
    }

    let image = image::RgbaImage::from_raw(width, height, frame.rgba.clone())
        .expect("预览帧数据长度与尺寸一致");
    let resized = image::DynamicImage::ImageRgba8(image)
        .resize_exact(cols, pixel_rows, FilterType::Lanczos3)
        .to_rgba8();

    let mut cells = Vec::with_capacity((cols * (pixel_rows / 2)) as usize);
    for y in (0..pixel_rows).step_by(2) {
        for x in 0..cols {
            let top = resized.get_pixel(x, y);
            let bottom = resized.get_pixel(x, y + 1);
            cells.push(HalfCell {
                fg: Color::Rgb(top[0], top[1], top[2]),
                bg: Color::Rgb(bottom[0], bottom[1], bottom[2]),
            });
        }
    }
    HalfBlockImage {
        cols: cols as u16,
        rows: (pixel_rows / 2) as u16,
        cells,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: u32, height: u32) -> PreviewFrame {
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                rgba.extend_from_slice(&[
                    (x * 7 % 256) as u8,
                    (y * 11 % 256) as u8,
                    ((x + y) % 256) as u8,
                    255,
                ]);
            }
        }
        PreviewFrame {
            width,
            height,
            rgba,
        }
    }

    #[test]
    fn half_blocks_keep_aspect_and_even_rows() {
        let preview = half_blocks(&frame(320, 180), 78, 36);
        assert!(preview.cols >= 1 && preview.rows >= 1);
        assert_eq!(
            preview.cells.len(),
            preview.cols as usize * preview.rows as usize
        );
        // 320x180 在 78x36 的格子里按宽度受限：78 列、约 22 行。
        assert_eq!(preview.cols, 78);
        assert!((20..=23).contains(&preview.rows), "rows={}", preview.rows);
    }

    #[test]
    fn tiny_images_are_clamped_to_one_cell() {
        let preview = half_blocks(&frame(1, 1), 80, 40);
        assert_eq!((preview.cols, preview.rows), (1, 1));
        assert_eq!(preview.cells.len(), 1);
    }

    #[test]
    fn cell_colors_follow_top_and_bottom_pixels() {
        // 4x2 图：上排红、下排蓝。
        let mut rgba = Vec::new();
        for _y in 0..2 {
            for _x in 0..4 {
                if _y == 0 {
                    rgba.extend_from_slice(&[255, 0, 0, 255]);
                } else {
                    rgba.extend_from_slice(&[0, 0, 255, 255]);
                }
            }
        }
        let preview = half_blocks(
            &PreviewFrame {
                width: 4,
                height: 2,
                rgba,
            },
            4,
            1,
        );
        assert_eq!((preview.cols, preview.rows), (4, 1));
        for cell in &preview.cells {
            assert_eq!(cell.fg, Color::Rgb(255, 0, 0));
            assert_eq!(cell.bg, Color::Rgb(0, 0, 255));
        }
    }
}
