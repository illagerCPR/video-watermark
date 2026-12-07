// SPDX-License-Identifier: GPL-3.0-or-later
//! 移动水印的 7 种预设轨迹。
//!
//! 公式与 0.x 的 `app/core/motion.py` 逐行对应，坐标系为帧左上角原点：
//!
//! 1. `horizontal` 水平往返（三角波）
//! 2. `vertical`   垂直往返（三角波）
//! 3. `diagonal`   对角线往返
//! 4. `circle`     圆周运动
//! 5. `figure8`    8 字形（竖向，李萨如 `x=sin(2a), y=sin(a)`）
//! 6. `infinity`   ∞ 形（横向双环，李萨如 `x=sin(a), y=sin(2a)`）
//! 7. `sine`       正弦波漂移（水平往返 + 纵向两周期起伏）
//!
//! 输出的是水印**左上角**坐标，四周保留 8 像素边距，保证水印完整落在
//! 画面内；未知轨迹回退为水平往返（与旧版一致）。

use crate::config::{TRAJECTORIES, WatermarkConfig, trajectory_label};

/// 一个完整轨迹周期的基础时长（秒），`speed` 倍率放大/缩小。
pub const BASE_CYCLE_SECONDS: f64 = 8.0;
/// 轨迹四周的边界留白（像素）。
const MARGIN: f64 = 8.0;

/// 三角波：`phase ∈ [0, 1)` → `[0, 1]`，起点 0、中点 1、回到 0。
fn tri(phase: f64) -> f64 {
    1.0 - (2.0 * phase.rem_euclid(1.0) - 1.0).abs()
}

/// 当前轨迹相位 `[0, 1)`。
fn phase(cfg: &WatermarkConfig, t: f64) -> f64 {
    (t * cfg.speed / BASE_CYCLE_SECONDS).rem_euclid(1.0)
}

/// 返回 `t` 时刻水印左上角坐标 `(x, y)`。
pub fn position_at(
    cfg: &WatermarkConfig,
    t: f64,
    frame_w: u32,
    frame_h: u32,
    wm_w: u32,
    wm_h: u32,
) -> (f64, f64) {
    let x_lo = MARGIN;
    let x_hi = (frame_w as f64 - wm_w as f64 - MARGIN).max(MARGIN + 1.0);
    let y_lo = MARGIN;
    let y_hi = (frame_h as f64 - wm_h as f64 - MARGIN).max(MARGIN + 1.0);
    let cx = (x_lo + x_hi) / 2.0;
    let cy = (y_lo + y_hi) / 2.0;
    let rx = (x_hi - x_lo) / 2.0;
    let ry = (y_hi - y_lo) / 2.0;

    let phase = phase(cfg, t);
    let angle = 2.0 * std::f64::consts::PI * phase;

    match cfg.trajectory.as_str() {
        "vertical" => (cx, y_lo + (y_hi - y_lo) * tri(phase)),
        "diagonal" => {
            let k = tri(phase);
            (x_lo + (x_hi - x_lo) * k, y_lo + (y_hi - y_lo) * k)
        }
        "circle" => {
            let radius = rx.min(ry);
            (cx + radius * angle.cos(), cy + radius * angle.sin())
        }
        "figure8" => {
            // 李萨如：x 一个周期跑两圈、y 一圈 -> 8 字形（竖向 8）。
            let radius = rx.min(ry * 1.4);
            (
                cx + radius * (2.0 * angle).sin(),
                cy + radius * 0.6 * angle.sin(),
            )
        }
        "infinity" => {
            // 李萨如：x 一圈、y 两圈 -> 横向 ∞（左右双环，中心自交）。
            (cx + rx * angle.sin(), cy + ry * 0.5 * (2.0 * angle).sin())
        }
        "sine" => (
            x_lo + (x_hi - x_lo) * tri(phase),
            cy + ry * 0.9 * (2.0 * std::f64::consts::PI * 2.0 * phase).sin(),
        ),
        // "horizontal" 与未知轨迹。
        _ => (x_lo + (x_hi - x_lo) * tri(phase), cy),
    }
}

/// 移动水印随时间自转的角度（每周期转一圈）；`motion_rotate` 为假时恒为 0。
pub fn motion_angle(cfg: &WatermarkConfig, t: f64) -> f64 {
    if !cfg.motion_rotate {
        return 0.0;
    }
    360.0 * phase(cfg, t)
}

/// 轨迹名是否受支持（未知值会回退水平往返）。
pub fn is_known_trajectory(name: &str) -> bool {
    TRAJECTORIES.contains(&name)
}

/// 轨迹的中文显示名。
pub fn label(name: &str) -> &'static str {
    trajectory_label(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME_W: u32 = 640;
    const FRAME_H: u32 = 360;
    const WM_W: u32 = 160;
    const WM_H: u32 = 60;

    fn cfg_for(trajectory: &str) -> WatermarkConfig {
        WatermarkConfig {
            trajectory: trajectory.to_string(),
            ..WatermarkConfig::default()
        }
    }

    fn approx(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-6,
            "期望 {expected}，实际 {actual}"
        );
    }

    /// 采样一个完整周期，检查所有位置都落在画面内（含 8px 留白）。
    #[test]
    fn all_trajectories_stay_inside_margins() {
        let x_hi = (FRAME_W - WM_W) as f64 - MARGIN;
        let y_hi = (FRAME_H - WM_H) as f64 - MARGIN;
        for name in TRAJECTORIES {
            let cfg = cfg_for(name);
            for step in 0..=240 {
                let t = BASE_CYCLE_SECONDS * step as f64 / 240.0;
                let (x, y) = position_at(&cfg, t, FRAME_W, FRAME_H, WM_W, WM_H);
                assert!(
                    x >= MARGIN - 1e-6 && x <= x_hi + 1e-6,
                    "{name} 在 t={t} 越界：x={x}，允许 {MARGIN}..={x_hi}"
                );
                assert!(
                    y >= MARGIN - 1e-6 && y <= y_hi + 1e-6,
                    "{name} 在 t={t} 越界：y={y}，允许 {MARGIN}..={y_hi}"
                );
            }
        }
    }

    #[test]
    fn horizontal_moves_left_to_right_and_back() {
        let cfg = cfg_for("horizontal");
        let cy = (8.0 + (FRAME_H - WM_H) as f64 - 8.0) / 2.0;
        let (x0, y0) = position_at(&cfg, 0.0, FRAME_W, FRAME_H, WM_W, WM_H);
        approx(x0, 8.0);
        approx(y0, cy);
        let (x_mid, _) = position_at(&cfg, 4.0, FRAME_W, FRAME_H, WM_W, WM_H);
        approx(x_mid, (FRAME_W - WM_W) as f64 - 8.0);
        let (x_end, _) = position_at(&cfg, 8.0, FRAME_W, FRAME_H, WM_W, WM_H);
        approx(x_end, 8.0);
    }

    #[test]
    fn vertical_moves_top_to_bottom_and_back() {
        let cfg = cfg_for("vertical");
        let (x0, y0) = position_at(&cfg, 0.0, FRAME_W, FRAME_H, WM_W, WM_H);
        let cx = (8.0 + (FRAME_W - WM_W) as f64 - 8.0) / 2.0;
        approx(x0, cx);
        approx(y0, 8.0);
        let (_, y_mid) = position_at(&cfg, 4.0, FRAME_W, FRAME_H, WM_W, WM_H);
        approx(y_mid, (FRAME_H - WM_H) as f64 - 8.0);
    }

    #[test]
    fn diagonal_moves_both_axes_together() {
        let cfg = cfg_for("diagonal");
        let (x0, y0) = position_at(&cfg, 0.0, FRAME_W, FRAME_H, WM_W, WM_H);
        approx(x0, 8.0);
        approx(y0, 8.0);
        let (x_mid, y_mid) = position_at(&cfg, 4.0, FRAME_W, FRAME_H, WM_W, WM_H);
        approx(x_mid, (FRAME_W - WM_W) as f64 - 8.0);
        approx(y_mid, (FRAME_H - WM_H) as f64 - 8.0);
    }

    #[test]
    fn circle_starts_at_rightmost_point() {
        let cfg = cfg_for("circle");
        let rx = ((FRAME_W - WM_W) as f64 - 16.0) / 2.0;
        let ry = ((FRAME_H - WM_H) as f64 - 16.0) / 2.0;
        let radius = rx.min(ry);
        let cx = (8.0 + (FRAME_W - WM_W) as f64 - 8.0) / 2.0;
        let cy = (8.0 + (FRAME_H - WM_H) as f64 - 8.0) / 2.0;
        let (x, y) = position_at(&cfg, 0.0, FRAME_W, FRAME_H, WM_W, WM_H);
        approx(x, cx + radius);
        approx(y, cy);
    }

    #[test]
    fn figure8_and_infinity_have_different_loci() {
        let fig = cfg_for("figure8");
        let inf = cfg_for("infinity");
        let (fx, fy) = position_at(&fig, 2.0, FRAME_W, FRAME_H, WM_W, WM_H);
        let (ix, iy) = position_at(&inf, 2.0, FRAME_W, FRAME_H, WM_W, WM_H);
        // 1/4 周期：8 字回到横向中线、下探；∞ 横向到右端、回到纵向中线。
        assert!(ix > fx, "∞ 在 1/4 周期应更靠右");
        assert!(fy > iy, "8 字在 1/4 周期应下探到中线以下");
    }

    #[test]
    fn sine_oscillates_twice_per_cycle() {
        let cfg = cfg_for("sine");
        let cy = (8.0 + (FRAME_H - WM_H) as f64 - 8.0) / 2.0;
        // 1/8 周期：纵向最低点（y 最大）；3/8 周期：纵向最高点。
        let (_, y_low) = position_at(&cfg, 1.0, FRAME_W, FRAME_H, WM_W, WM_H);
        let (_, y_high) = position_at(&cfg, 3.0, FRAME_W, FRAME_H, WM_W, WM_H);
        assert!(y_low > cy, "1/8 周期应在中线下方");
        assert!(y_high < cy, "3/8 周期应在中线上方");
        let (_, y_back) = position_at(&cfg, 2.0, FRAME_W, FRAME_H, WM_W, WM_H);
        approx(y_back, cy);
    }

    #[test]
    fn speed_multiplies_phase() {
        let slow = cfg_for("circle");
        let fast = WatermarkConfig {
            speed: 2.0,
            ..cfg_for("circle")
        };
        let (sx, sy) = position_at(&slow, 2.0, FRAME_W, FRAME_H, WM_W, WM_H);
        let (fx, fy) = position_at(&fast, 1.0, FRAME_W, FRAME_H, WM_W, WM_H);
        approx(sx, fx);
        approx(sy, fy);
    }

    #[test]
    fn rotation_is_off_by_default_and_one_turn_per_cycle() {
        let cfg = cfg_for("circle");
        approx(motion_angle(&cfg, 2.0), 0.0);
        let rotating = WatermarkConfig {
            motion_rotate: true,
            ..cfg_for("circle")
        };
        approx(motion_angle(&rotating, 0.0), 0.0);
        approx(motion_angle(&rotating, 2.0), 90.0);
        approx(motion_angle(&rotating, 4.0), 180.0);
    }

    #[test]
    fn unknown_trajectory_falls_back_to_horizontal() {
        let unknown = cfg_for("spiral");
        let horizontal = cfg_for("horizontal");
        for t in [0.0, 1.3, 4.0, 7.9] {
            assert_eq!(
                position_at(&unknown, t, FRAME_W, FRAME_H, WM_W, WM_H),
                position_at(&horizontal, t, FRAME_W, FRAME_H, WM_W, WM_H)
            );
        }
        assert!(!is_known_trajectory("spiral"));
    }

    #[test]
    fn watermark_taller_than_frame_is_pinned_to_margin() {
        let cfg = cfg_for("vertical");
        let (x, y) = position_at(&cfg, 0.0, 320, 180, 10, 400);
        assert!(x.is_finite() && y.is_finite());
        approx(x, (8.0 + 320.0 - 10.0 - 8.0) / 2.0);
        approx(y, 8.0);
    }
}
