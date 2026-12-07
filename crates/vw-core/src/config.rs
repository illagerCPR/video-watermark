// SPDX-License-Identifier: GPL-3.0-or-later
//! 水印配置与 0.x JSON 的兼容解析。
//!
//! 字段名、默认值与语义全部沿用 `old` 分支的 `app/models.py`：
//!
//! - 未知字段忽略，缺失字段取默认值；
//! - 布尔字段接受 `"1" / "true" / "yes" / "on"` 等字符串；
//! - 数字字段接受数字或数字字符串（旧版 `int(value)` 语义）；
//! - 颜色字段接受 `[r, g, b]` 数组（旧版 JSON 用 list 保存 tuple）；
//! - `font_size`、`tile_dx`、`tile_dy` 至少为 1，透明度夹到 `0..=255`。
//!
//! 旧版枚举值（`mode` / `kind` / `trajectory`）不做校验：无法识别的值在
//! 渲染层按旧版规则回退（平铺 / 文字 / 水平往返）。

use serde::Serialize;
use serde_json::{Map, Value};

/// 平铺（全屏铺满）模式。
pub const MODE_TILED: &str = "tiled";
/// 移动（轨迹运动）模式。
pub const MODE_MOTION: &str = "motion";

/// 文字水印。
pub const KIND_TEXT: &str = "text";
/// 图片水印。
pub const KIND_IMAGE: &str = "image";

/// 预设轨迹（7 种，顺序与旧版一致）。
pub const TRAJECTORIES: [&str; 7] = [
    "horizontal",
    "vertical",
    "diagonal",
    "circle",
    "figure8",
    "infinity",
    "sine",
];

/// 轨迹的中文显示名（GUI 下拉框用）。
pub fn trajectory_label(name: &str) -> &'static str {
    match name {
        "horizontal" => "水平往返",
        "vertical" => "垂直往返",
        "diagonal" => "对角线往返",
        "circle" => "圆周运动",
        "figure8" => "8 字形（竖向）",
        "infinity" => "∞ 形（横向双环）",
        "sine" => "正弦波漂移",
        _ => "水平往返",
    }
}

/// 水印全部可调参数（默认值与 0.x 完全一致）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WatermarkConfig {
    // ---------- 来源 ----------
    /// `text` / `image`。
    pub kind: String,
    /// 文字水印内容，支持 `\n` 多行。
    pub text: String,
    /// 图片水印路径。
    pub image_path: String,

    // ---------- 文字样式 ----------
    /// 字体（空 = 自动选系统中文字体）。
    pub font_name: String,
    /// 字号（像素）。
    pub font_size: u32,
    /// 文字 RGB 颜色。
    pub text_color: [u8; 3],
    /// 文字透明度 0~255。
    pub text_opacity: u8,
    /// 描边宽度（0 = 无）。
    pub stroke_width: u32,
    /// 描边颜色。
    pub stroke_color: [u8; 3],

    // ---------- 图片样式 ----------
    /// 图片水印宽度 = 帧宽 × 此比例（平铺模式）。
    pub img_scale: f64,
    /// 图片透明度 0~255。
    pub img_opacity: u8,
    /// 图片圆角（像素，0 = 直角）。
    pub img_radius: u32,

    // ---------- 模式 ----------
    pub mode: String,

    // ---------- 平铺参数 ----------
    /// 整幅瓦片旋转角度 -180~180（度）。
    pub angle: f64,
    /// 平铺横向间距（像素）。
    pub tile_dx: u32,
    /// 平铺纵向间距（像素）。
    pub tile_dy: u32,
    /// 平铺整体偏移 X。
    pub offset_x: i32,
    /// 平铺整体偏移 Y。
    pub offset_y: i32,

    // ---------- 移动参数 ----------
    /// 轨迹名。
    pub trajectory: String,
    /// 移动速度倍率。
    pub speed: f64,
    /// 移动水印宽度 = 帧宽 × 此比例。
    pub motion_scale: f64,
    /// 移动水印透明度 0~255。
    ///
    /// 与 0.x 一致：**不参与渲染**（移动单元格实际用 `text_opacity` /
    /// `img_opacity`），保留字段仅为了旧配置可直接加载。
    pub motion_opacity: u8,
    /// 移动水印是否随时间自转（每周期转一圈）。
    pub motion_rotate: bool,

    // ---------- 出现时间范围（秒） ----------
    /// 开始时间，0 = 从开头。
    pub start_sec: f64,
    /// 结束时间，`None` = 直到结尾。
    pub end_sec: Option<f64>,
}

impl Default for WatermarkConfig {
    fn default() -> Self {
        Self {
            kind: KIND_TEXT.to_string(),
            text: "CONFIDENTIAL".to_string(),
            image_path: String::new(),
            font_name: String::new(),
            font_size: 48,
            text_color: [255, 255, 255],
            text_opacity: 90,
            stroke_width: 0,
            stroke_color: [0, 0, 0],
            img_scale: 0.3,
            img_opacity: 128,
            img_radius: 0,
            mode: MODE_TILED.to_string(),
            angle: 30.0,
            tile_dx: 260,
            tile_dy: 160,
            offset_x: 0,
            offset_y: 0,
            trajectory: TRAJECTORIES[0].to_string(),
            speed: 1.0,
            motion_scale: 0.2,
            motion_opacity: 200,
            motion_rotate: false,
            start_sec: 0.0,
            end_sec: None,
        }
    }
}

impl WatermarkConfig {
    /// 从旧版 JSON 恢复配置（未知字段忽略、缺失字段取默认值）。
    pub fn from_json(text: &str) -> Result<Self, ConfigError> {
        let value: Value = serde_json::from_str(text)?;
        let Value::Object(raw) = value else {
            return Err(ConfigError::InvalidField {
                field: "<root>",
                value: "配置必须是 JSON 对象".to_string(),
            });
        };
        Self::from_object(&raw)
    }

    /// 序列化为与旧版一致的 JSON（缩进 2 空格、中文不转义）。
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("配置结构总是可以序列化")
    }

    /// 按旧版 `--set k=v` 的类型转换规则设置单个字段。
    ///
    /// 字段名与旧版 `WatermarkConfig` 一致；颜色用 `255,255,255`，
    /// 布尔接受 `1/true/yes/on`（其余字符串为 `false`）。
    pub fn set_field(&mut self, key: &str, value: &str) -> Result<(), ConfigError> {
        match key {
            "kind" => self.kind = value.to_string(),
            "text" => self.text = value.to_string(),
            "image_path" => self.image_path = value.to_string(),
            "font_name" => self.font_name = value.to_string(),
            "font_size" => self.font_size = text_int("font_size", value)?.max(1) as u32,
            "text_color" => self.text_color = text_color("text_color", value)?,
            "text_opacity" => self.text_opacity = text_u8("text_opacity", value)?,
            "stroke_width" => {
                self.stroke_width = text_int("stroke_width", value)?.max(0) as u32;
            }
            "stroke_color" => self.stroke_color = text_color("stroke_color", value)?,
            "img_scale" => self.img_scale = text_float("img_scale", value)?,
            "img_opacity" => self.img_opacity = text_u8("img_opacity", value)?,
            "img_radius" => self.img_radius = text_int("img_radius", value)?.max(0) as u32,
            "mode" => self.mode = value.to_string(),
            "angle" => self.angle = text_float("angle", value)?,
            "tile_dx" => self.tile_dx = text_int("tile_dx", value)?.max(1) as u32,
            "tile_dy" => self.tile_dy = text_int("tile_dy", value)?.max(1) as u32,
            "offset_x" => self.offset_x = text_int("offset_x", value)? as i32,
            "offset_y" => self.offset_y = text_int("offset_y", value)? as i32,
            "trajectory" => self.trajectory = value.to_string(),
            "speed" => self.speed = text_float("speed", value)?,
            "motion_scale" => self.motion_scale = text_float("motion_scale", value)?,
            "motion_opacity" => self.motion_opacity = text_u8("motion_opacity", value)?,
            "motion_rotate" => self.motion_rotate = text_bool(value),
            "start_sec" => self.start_sec = text_float("start_sec", value)?,
            // 旧版只能设数值；这里额外接受 none/null 便于清空结束时间。
            "end_sec" => {
                self.end_sec = match value.trim().to_ascii_lowercase().as_str() {
                    "none" | "null" | "" => None,
                    _ => Some(text_float("end_sec", value)?),
                }
            }
            _ => return Err(ConfigError::UnknownField(key.to_string())),
        }
        Ok(())
    }

    fn from_object(raw: &Map<String, Value>) -> Result<Self, ConfigError> {
        let d = Self::default();
        Ok(Self {
            kind: read_string(raw, "kind", &d.kind)?,
            text: read_string(raw, "text", &d.text)?,
            image_path: read_string(raw, "image_path", &d.image_path)?,
            font_name: read_string(raw, "font_name", &d.font_name)?,
            font_size: read_i64(raw, "font_size", d.font_size as i64)?.max(1) as u32,
            text_color: read_color(raw, "text_color", d.text_color)?,
            text_opacity: read_u8(raw, "text_opacity", d.text_opacity)?,
            stroke_width: read_i64(raw, "stroke_width", d.stroke_width as i64)?.max(0) as u32,
            stroke_color: read_color(raw, "stroke_color", d.stroke_color)?,
            img_scale: read_f64(raw, "img_scale", d.img_scale)?,
            img_opacity: read_u8(raw, "img_opacity", d.img_opacity)?,
            img_radius: read_i64(raw, "img_radius", d.img_radius as i64)?.max(0) as u32,
            mode: read_string(raw, "mode", &d.mode)?,
            angle: read_f64(raw, "angle", d.angle)?,
            tile_dx: read_i64(raw, "tile_dx", d.tile_dx as i64)?.max(1) as u32,
            tile_dy: read_i64(raw, "tile_dy", d.tile_dy as i64)?.max(1) as u32,
            offset_x: read_i64(raw, "offset_x", d.offset_x as i64)? as i32,
            offset_y: read_i64(raw, "offset_y", d.offset_y as i64)? as i32,
            trajectory: read_string(raw, "trajectory", &d.trajectory)?,
            speed: read_f64(raw, "speed", d.speed)?,
            motion_scale: read_f64(raw, "motion_scale", d.motion_scale)?,
            motion_opacity: read_u8(raw, "motion_opacity", d.motion_opacity)?,
            motion_rotate: read_bool(raw, "motion_rotate", d.motion_rotate)?,
            start_sec: read_f64(raw, "start_sec", d.start_sec)?,
            end_sec: match raw.get("end_sec") {
                None | Some(Value::Null) => None,
                Some(value) => Some(to_f64(value).ok_or_else(|| invalid("end_sec", value))?),
            },
        })
    }
}

/// 配置解析错误。
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("配置 JSON 解析失败：{0}")]
    Json(#[from] serde_json::Error),
    #[error("配置字段 {field} 的取值无效：{value}")]
    InvalidField { field: &'static str, value: String },
    #[error("未知配置字段：{0}")]
    UnknownField(String),
}

fn text_int(field: &'static str, value: &str) -> Result<i64, ConfigError> {
    // 与旧版 `int(value)` 一致：不接受小数。
    value
        .trim()
        .parse::<i64>()
        .map_err(|_| ConfigError::InvalidField {
            field,
            value: value.to_string(),
        })
}

fn text_float(field: &'static str, value: &str) -> Result<f64, ConfigError> {
    value
        .trim()
        .parse::<f64>()
        .map_err(|_| ConfigError::InvalidField {
            field,
            value: value.to_string(),
        })
}

fn text_u8(field: &'static str, value: &str) -> Result<u8, ConfigError> {
    Ok(text_int(field, value)?.clamp(0, 255) as u8)
}

fn text_bool(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn text_color(field: &'static str, value: &str) -> Result<[u8; 3], ConfigError> {
    let parts: Vec<&str> = value.split(',').map(str::trim).collect();
    if parts.len() != 3 {
        return Err(ConfigError::InvalidField {
            field,
            value: value.to_string(),
        });
    }
    let mut rgb = [0u8; 3];
    for (index, part) in parts.iter().enumerate() {
        let channel = part.parse::<i64>().map_err(|_| ConfigError::InvalidField {
            field,
            value: value.to_string(),
        })?;
        rgb[index] = channel.clamp(0, 255) as u8;
    }
    Ok(rgb)
}

fn invalid(field: &'static str, value: &Value) -> ConfigError {
    ConfigError::InvalidField {
        field,
        value: value.to_string(),
    }
}

fn to_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        // 旧版对数字字段调用 int()/float()，字符串数字同样可用。
        Value::String(text) => text.trim().parse::<f64>().ok(),
        Value::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn to_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|v| v as i64)),
        Value::String(_) | Value::Bool(_) => to_f64(value).map(|v| v as i64),
        _ => None,
    }
}

fn to_bool(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(flag) => Some(*flag),
        Value::Number(number) => Some(number.as_f64().is_some_and(|v| v != 0.0)),
        // 旧版对字符串只认白名单，其余一律视为 false（不报错）。
        Value::String(text) => Some(matches!(
            text.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )),
        _ => None,
    }
}

fn color_from_value(value: &Value) -> Option<[u8; 3]> {
    let Value::Array(items) = value else {
        return None;
    };
    if items.len() < 3 {
        return None;
    }
    let mut rgb = [0u8; 3];
    for (index, slot) in rgb.iter_mut().enumerate() {
        let channel = to_i64(items.get(index)?)?.clamp(0, 255);
        *slot = channel as u8;
    }
    Some(rgb)
}

fn read_string(
    raw: &Map<String, Value>,
    key: &'static str,
    default: &str,
) -> Result<String, ConfigError> {
    match raw.get(key) {
        None => Ok(default.to_string()),
        Some(Value::String(text)) => Ok(text.clone()),
        Some(value) => Err(invalid(key, value)),
    }
}

fn read_i64(raw: &Map<String, Value>, key: &'static str, default: i64) -> Result<i64, ConfigError> {
    match raw.get(key) {
        None => Ok(default),
        Some(value) => to_i64(value).ok_or_else(|| invalid(key, value)),
    }
}

fn read_f64(raw: &Map<String, Value>, key: &'static str, default: f64) -> Result<f64, ConfigError> {
    match raw.get(key) {
        None => Ok(default),
        Some(value) => to_f64(value).ok_or_else(|| invalid(key, value)),
    }
}

fn read_u8(raw: &Map<String, Value>, key: &'static str, default: u8) -> Result<u8, ConfigError> {
    let value = read_i64(raw, key, default as i64)?;
    Ok(value.clamp(0, 255) as u8)
}

fn read_bool(
    raw: &Map<String, Value>,
    key: &'static str,
    default: bool,
) -> Result<bool, ConfigError> {
    match raw.get(key) {
        None => Ok(default),
        Some(value) => to_bool(value).ok_or_else(|| invalid(key, value)),
    }
}

fn read_color(
    raw: &Map<String, Value>,
    key: &'static str,
    default: [u8; 3],
) -> Result<[u8; 3], ConfigError> {
    match raw.get(key) {
        None => Ok(default),
        Some(value) => color_from_value(value).ok_or_else(|| invalid(key, value)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_legacy_model() {
        let cfg = WatermarkConfig::default();
        assert_eq!(cfg.kind, "text");
        assert_eq!(cfg.text, "CONFIDENTIAL");
        assert_eq!(cfg.font_size, 48);
        assert_eq!(cfg.text_color, [255, 255, 255]);
        assert_eq!(cfg.text_opacity, 90);
        assert_eq!(cfg.img_scale, 0.3);
        assert_eq!(cfg.img_opacity, 128);
        assert_eq!(cfg.mode, "tiled");
        assert_eq!(cfg.angle, 30.0);
        assert_eq!(cfg.tile_dx, 260);
        assert_eq!(cfg.tile_dy, 160);
        assert_eq!(cfg.trajectory, "horizontal");
        assert_eq!(cfg.speed, 1.0);
        assert_eq!(cfg.motion_scale, 0.2);
        assert_eq!(cfg.motion_opacity, 200);
        assert!(!cfg.motion_rotate);
        assert_eq!(cfg.start_sec, 0.0);
        assert_eq!(cfg.end_sec, None);
    }

    #[test]
    fn loads_legacy_json_with_all_fields() {
        let json = r#"{
            "kind": "image",
            "text": "内部资料",
            "image_path": "/tmp/logo.png",
            "font_name": "微软雅黑",
            "font_size": 72,
            "text_color": [10, 20, 30],
            "text_opacity": 180,
            "stroke_width": 3,
            "stroke_color": [1, 2, 3],
            "img_scale": 0.5,
            "img_opacity": 200,
            "img_radius": 12,
            "mode": "motion",
            "angle": -45.5,
            "tile_dx": 300,
            "tile_dy": 200,
            "offset_x": -30,
            "offset_y": 40,
            "trajectory": "figure8",
            "speed": 2.5,
            "motion_scale": 0.4,
            "motion_opacity": 120,
            "motion_rotate": true,
            "start_sec": 1.5,
            "end_sec": 9.25
        }"#;
        let cfg = WatermarkConfig::from_json(json).expect("旧版配置应可加载");
        assert_eq!(cfg.kind, "image");
        assert_eq!(cfg.text, "内部资料");
        assert_eq!(cfg.image_path, "/tmp/logo.png");
        assert_eq!(cfg.font_name, "微软雅黑");
        assert_eq!(cfg.font_size, 72);
        assert_eq!(cfg.text_color, [10, 20, 30]);
        assert_eq!(cfg.text_opacity, 180);
        assert_eq!(cfg.stroke_width, 3);
        assert_eq!(cfg.stroke_color, [1, 2, 3]);
        assert_eq!(cfg.img_scale, 0.5);
        assert_eq!(cfg.img_opacity, 200);
        assert_eq!(cfg.img_radius, 12);
        assert_eq!(cfg.mode, "motion");
        assert_eq!(cfg.angle, -45.5);
        assert_eq!(cfg.tile_dx, 300);
        assert_eq!(cfg.tile_dy, 200);
        assert_eq!(cfg.offset_x, -30);
        assert_eq!(cfg.offset_y, 40);
        assert_eq!(cfg.trajectory, "figure8");
        assert_eq!(cfg.speed, 2.5);
        assert_eq!(cfg.motion_scale, 0.4);
        assert_eq!(cfg.motion_opacity, 120);
        assert!(cfg.motion_rotate);
        assert_eq!(cfg.start_sec, 1.5);
        assert_eq!(cfg.end_sec, Some(9.25));
    }

    #[test]
    fn ignores_unknown_and_fills_missing_fields() {
        let cfg = WatermarkConfig::from_json(
            r#"{"text": "水印", "unknown_future_field": {"nested": true}}"#,
        )
        .expect("未知字段应忽略");
        let defaults = WatermarkConfig::default();
        assert_eq!(cfg.text, "水印");
        assert_eq!(cfg.font_size, defaults.font_size);
        assert_eq!(cfg.tile_dx, defaults.tile_dx);
        assert_eq!(cfg.end_sec, None);
    }

    #[test]
    fn accepts_string_bools_and_numeric_strings() {
        let cfg = WatermarkConfig::from_json(
            r#"{"motion_rotate": " YES ", "font_size": "64", "speed": "1.5", "text_opacity": "200"}"#,
        )
        .expect("字符串形式应兼容");
        assert!(cfg.motion_rotate);
        assert_eq!(cfg.font_size, 64);
        assert_eq!(cfg.speed, 1.5);
        assert_eq!(cfg.text_opacity, 200);

        let cfg =
            WatermarkConfig::from_json(r#"{"motion_rotate": "off"}"#).expect("off 应解析为 false");
        assert!(!cfg.motion_rotate);
        // 旧版对未识别的字符串一律按 false 处理。
        let cfg =
            WatermarkConfig::from_json(r#"{"motion_rotate": "2"}"#).expect("未知字符串按 false");
        assert!(!cfg.motion_rotate);
    }

    #[test]
    fn clamps_invalid_ranges_like_legacy_code() {
        let cfg = WatermarkConfig::from_json(
            r#"{"font_size": -5, "tile_dx": 0, "tile_dy": -9, "stroke_width": -2,
                "img_radius": -1, "text_opacity": 999, "img_opacity": -3,
                "text_color": [-1, 300, 128]}"#,
        )
        .expect("范围外的数值应被夹住");
        assert_eq!(cfg.font_size, 1);
        assert_eq!(cfg.tile_dx, 1);
        assert_eq!(cfg.tile_dy, 1);
        assert_eq!(cfg.stroke_width, 0);
        assert_eq!(cfg.img_radius, 0);
        assert_eq!(cfg.text_opacity, 255);
        assert_eq!(cfg.img_opacity, 0);
        assert_eq!(cfg.text_color, [0, 255, 128]);
    }

    #[test]
    fn reads_null_end_sec_as_none() {
        let cfg = WatermarkConfig::from_json(r#"{"end_sec": null}"#).expect("null 应解析成功");
        assert_eq!(cfg.end_sec, None);
    }

    #[test]
    fn roundtrip_through_json_preserves_all_fields() {
        let cfg = WatermarkConfig {
            kind: KIND_IMAGE.to_string(),
            text: "多行\n水印".to_string(),
            image_path: "logo.png".to_string(),
            font_size: 36,
            text_color: [1, 2, 3],
            text_opacity: 77,
            stroke_width: 2,
            stroke_color: [4, 5, 6],
            mode: MODE_MOTION.to_string(),
            angle: -12.5,
            tile_dx: 111,
            tile_dy: 99,
            offset_x: -7,
            offset_y: 8,
            trajectory: "infinity".to_string(),
            speed: 0.75,
            motion_scale: 0.35,
            motion_opacity: 210,
            motion_rotate: true,
            start_sec: 0.5,
            end_sec: Some(3.0),
            ..WatermarkConfig::default()
        };

        let restored = WatermarkConfig::from_json(&cfg.to_json()).expect("往返解析");
        assert_eq!(restored, cfg);
    }

    #[test]
    fn rejects_broken_json_and_bad_colors() {
        assert!(matches!(
            WatermarkConfig::from_json("{"),
            Err(ConfigError::Json(_))
        ));
        assert!(matches!(
            WatermarkConfig::from_json(r#""not an object""#),
            Err(ConfigError::InvalidField { .. })
        ));
        assert!(matches!(
            WatermarkConfig::from_json(r#"{"text_color": [1, 2]}"#),
            Err(ConfigError::InvalidField {
                field: "text_color",
                ..
            })
        ));
        assert!(matches!(
            WatermarkConfig::from_json(r#"{"tile_dx": "abc"}"#),
            Err(ConfigError::InvalidField {
                field: "tile_dx",
                ..
            })
        ));
    }

    #[test]
    fn set_field_coerces_like_legacy_cli() {
        let mut cfg = WatermarkConfig::default();
        cfg.set_field("text", "机密\n文件").unwrap();
        cfg.set_field("mode", "motion").unwrap();
        cfg.set_field("font_size", "72").unwrap();
        cfg.set_field("text_color", "1, 300, -5").unwrap();
        cfg.set_field("text_opacity", "999").unwrap();
        cfg.set_field("angle", "-45.5").unwrap();
        cfg.set_field("trajectory", "infinity").unwrap();
        cfg.set_field("speed", "2").unwrap();
        cfg.set_field("motion_rotate", "yes").unwrap();
        cfg.set_field("start_sec", "1.5").unwrap();
        cfg.set_field("end_sec", "9").unwrap();
        cfg.set_field("tile_dx", "-3").unwrap();
        cfg.set_field("stroke_width", "-2").unwrap();

        assert_eq!(cfg.text, "机密\n文件");
        assert_eq!(cfg.mode, "motion");
        assert_eq!(cfg.font_size, 72);
        assert_eq!(cfg.text_color, [1, 255, 0]);
        assert_eq!(cfg.text_opacity, 255);
        assert_eq!(cfg.angle, -45.5);
        assert_eq!(cfg.trajectory, "infinity");
        assert_eq!(cfg.speed, 2.0);
        assert!(cfg.motion_rotate);
        assert_eq!(cfg.start_sec, 1.5);
        assert_eq!(cfg.end_sec, Some(9.0));
        assert_eq!(cfg.tile_dx, 1);
        assert_eq!(cfg.stroke_width, 0);

        cfg.set_field("end_sec", "none").unwrap();
        assert_eq!(cfg.end_sec, None);
        cfg.set_field("motion_rotate", "no").unwrap();
        assert!(!cfg.motion_rotate);
    }

    #[test]
    fn set_field_rejects_unknown_and_malformed_values() {
        let mut cfg = WatermarkConfig::default();
        assert!(matches!(
            cfg.set_field("no_such_field", "1"),
            Err(ConfigError::UnknownField(name)) if name == "no_such_field"
        ));
        assert!(matches!(
            cfg.set_field("font_size", "48.5"),
            Err(ConfigError::InvalidField {
                field: "font_size",
                ..
            })
        ));
        assert!(matches!(
            cfg.set_field("text_color", "255,0"),
            Err(ConfigError::InvalidField {
                field: "text_color",
                ..
            })
        ));
        assert!(matches!(
            cfg.set_field("speed", "fast"),
            Err(ConfigError::InvalidField { field: "speed", .. })
        ));
    }

    #[test]
    fn trajectory_labels_cover_all_presets() {
        for name in TRAJECTORIES {
            assert!(!trajectory_label(name).is_empty());
        }
        assert_eq!(trajectory_label("horizontal"), "水平往返");
        assert_eq!(trajectory_label("unknown"), "水平往返");
    }
}
