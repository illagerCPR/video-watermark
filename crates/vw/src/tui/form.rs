// SPDX-License-Identifier: GPL-3.0-or-later
//! TUI 表单：字段定义、取值校验与 `WatermarkConfig` 往返。
//!
//! 字段顺序、默认值与校验规则对齐 0.x 的 Textual 表单（`app/tui.py`），
//! 错误文案也保持一致（例如 `「字号」需为整数，当前："abc"`）。

use std::fmt;

use vw_core::config::{KIND_IMAGE, KIND_TEXT, MODE_MOTION, MODE_TILED, WatermarkConfig};

use super::input::TextInput;

/// 预设轨迹下拉项：`(显示名, 值)`。
pub const TRAJECTORY_CHOICES: [(&str, &str); 7] = [
    ("水平往返", "horizontal"),
    ("垂直往返", "vertical"),
    ("对角线往返", "diagonal"),
    ("圆周运动", "circle"),
    ("8 字形（竖向）", "figure8"),
    ("∞ 形（横向双环）", "infinity"),
    ("正弦波漂移", "sine"),
];

/// 模式下拉项。
pub const MODE_CHOICES: [(&str, &str); 2] = [("平铺水印", MODE_TILED), ("移动水印", MODE_MOTION)];

/// 水印来源下拉项。
pub const KIND_CHOICES: [(&str, &str); 2] = [("文字水印", KIND_TEXT), ("图片水印", KIND_IMAGE)];

/// libx264 预设。
pub const PRESET_CHOICES: [(&str, &str); 9] = [
    ("ultrafast", "ultrafast"),
    ("superfast", "superfast"),
    ("veryfast", "veryfast"),
    ("faster", "faster"),
    ("fast", "fast"),
    ("medium", "medium"),
    ("slow", "slow"),
    ("slower", "slower"),
    ("veryslow", "veryslow"),
];

/// 硬件编码器下拉项。
pub const HW_ENCODER_CHOICES: [(&str, &str); 7] = [
    ("自动（推荐）", "auto"),
    ("关闭（纯 CPU）", "none"),
    ("NVIDIA NVENC", "nvenc"),
    ("Intel QSV", "qsv"),
    ("AMD AMF", "amf"),
    ("Microsoft D3D12VA", "d3d12va"),
    ("MediaFoundation", "mf"),
];

/// 硬件编码的视频编码。
pub const HW_CODEC_CHOICES: [(&str, &str); 2] = [("H.264", "h264"), ("HEVC (H.265)", "hevc")];

/// 批量输出格式。
pub const BATCH_FORMAT_CHOICES: [(&str, &str); 4] = [
    ("MP4（推荐）", "mp4"),
    ("MOV", "mov"),
    ("MKV", "mkv"),
    ("AVI", "avi"),
];

/// 表单校验错误（文案直接展示给用户）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormError(pub String);

impl fmt::Display for FormError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FormError {}

fn err(message: impl Into<String>) -> FormError {
    FormError(message.into())
}

/// 字段控件类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    Text,
    MultilineText,
    Select,
    Checkbox,
}

/// 表单字段（顺序即 Tab 导航顺序）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    InputPath,
    OutputPath,
    Kind,
    Text,
    ImagePath,
    FontName,
    FontSize,
    TextColor,
    TextOpacity,
    StrokeWidth,
    StrokeColor,
    ImgScale,
    ImgOpacity,
    ImgRadius,
    Mode,
    Angle,
    TileDx,
    TileDy,
    OffsetX,
    OffsetY,
    Trajectory,
    Speed,
    MotionScale,
    MotionOpacity,
    MotionRotate,
    StartSec,
    EndSec,
    PreviewTime,
    Crf,
    Preset,
    Scale,
    HwEncoder,
    HwCodec,
    HwDecode,
    Parallel,
    ConfigPath,
}

/// 全部字段（按界面顺序）。
pub const FIELDS: [Field; 36] = [
    Field::InputPath,
    Field::OutputPath,
    Field::Kind,
    Field::Text,
    Field::ImagePath,
    Field::FontName,
    Field::FontSize,
    Field::TextColor,
    Field::TextOpacity,
    Field::StrokeWidth,
    Field::StrokeColor,
    Field::ImgScale,
    Field::ImgOpacity,
    Field::ImgRadius,
    Field::Mode,
    Field::Angle,
    Field::TileDx,
    Field::TileDy,
    Field::OffsetX,
    Field::OffsetY,
    Field::Trajectory,
    Field::Speed,
    Field::MotionScale,
    Field::MotionOpacity,
    Field::MotionRotate,
    Field::StartSec,
    Field::EndSec,
    Field::PreviewTime,
    Field::Crf,
    Field::Preset,
    Field::Scale,
    Field::HwEncoder,
    Field::HwCodec,
    Field::HwDecode,
    Field::Parallel,
    Field::ConfigPath,
];

/// 界面分组：`(标题, 字段列表)`。
pub const SECTIONS: &[(&str, &[Field])] = &[
    ("视频文件", &[Field::InputPath, Field::OutputPath]),
    ("水印来源", &[Field::Kind, Field::Text, Field::ImagePath]),
    (
        "文字样式",
        &[
            Field::FontName,
            Field::FontSize,
            Field::TextColor,
            Field::TextOpacity,
            Field::StrokeWidth,
            Field::StrokeColor,
        ],
    ),
    (
        "图片样式",
        &[Field::ImgScale, Field::ImgOpacity, Field::ImgRadius],
    ),
    ("模式", &[Field::Mode]),
    (
        "平铺参数",
        &[
            Field::Angle,
            Field::TileDx,
            Field::TileDy,
            Field::OffsetX,
            Field::OffsetY,
        ],
    ),
    (
        "移动参数",
        &[
            Field::Trajectory,
            Field::Speed,
            Field::MotionScale,
            Field::MotionOpacity,
            Field::MotionRotate,
        ],
    ),
    ("出现时间范围（秒）", &[Field::StartSec, Field::EndSec]),
    ("预览", &[Field::PreviewTime]),
    (
        "输出与编码",
        &[
            Field::Crf,
            Field::Preset,
            Field::Scale,
            Field::HwEncoder,
            Field::HwCodec,
            Field::HwDecode,
            Field::Parallel,
        ],
    ),
    ("配置文件", &[Field::ConfigPath]),
];

/// 渲染用行：分组标题或字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormLine {
    Header(&'static str),
    Field(Field),
}

/// 展开后的界面行（用于计算滚动位置）。
pub fn layout() -> Vec<FormLine> {
    let mut lines = Vec::new();
    for (title, fields) in SECTIONS {
        lines.push(FormLine::Header(title));
        lines.extend(fields.iter().copied().map(FormLine::Field));
    }
    lines
}

impl Field {
    /// 输入框字段的存储下标（非文本字段返回 `None`）。
    pub fn text_index(self) -> Option<usize> {
        Some(match self {
            Field::InputPath => 0,
            Field::OutputPath => 1,
            Field::Text => 2,
            Field::ImagePath => 3,
            Field::FontName => 4,
            Field::FontSize => 5,
            Field::TextColor => 6,
            Field::TextOpacity => 7,
            Field::StrokeWidth => 8,
            Field::StrokeColor => 9,
            Field::ImgScale => 10,
            Field::ImgOpacity => 11,
            Field::ImgRadius => 12,
            Field::Angle => 13,
            Field::TileDx => 14,
            Field::TileDy => 15,
            Field::OffsetX => 16,
            Field::OffsetY => 17,
            Field::Speed => 18,
            Field::MotionScale => 19,
            Field::MotionOpacity => 20,
            Field::StartSec => 21,
            Field::EndSec => 22,
            Field::PreviewTime => 23,
            Field::Crf => 24,
            Field::Scale => 25,
            Field::Parallel => 26,
            Field::ConfigPath => 27,
            _ => return None,
        })
    }

    /// 下拉框字段的存储下标（非下拉字段返回 `None`）。
    pub fn select_index(self) -> Option<usize> {
        Some(match self {
            Field::Kind => 0,
            Field::Mode => 1,
            Field::Trajectory => 2,
            Field::Preset => 3,
            Field::HwEncoder => 4,
            Field::HwCodec => 5,
            _ => return None,
        })
    }

    pub fn kind(self) -> FieldKind {
        if self == Field::Text {
            FieldKind::MultilineText
        } else if self.text_index().is_some() {
            FieldKind::Text
        } else if self.select_index().is_some() {
            FieldKind::Select
        } else {
            FieldKind::Checkbox
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Field::InputPath => "输入视频",
            Field::OutputPath => "输出视频",
            Field::Kind => "来源",
            Field::Text => "文字内容",
            Field::ImagePath => "图片路径",
            Field::FontName => "字体",
            Field::FontSize => "字号",
            Field::TextColor => "颜色 RGB",
            Field::TextOpacity => "不透明度",
            Field::StrokeWidth => "描边宽度",
            Field::StrokeColor => "描边色 RGB",
            Field::ImgScale => "图片缩放",
            Field::ImgOpacity => "图片不透明度",
            Field::ImgRadius => "图片圆角",
            Field::Mode => "模式",
            Field::Angle => "角度(°)",
            Field::TileDx => "水平间距",
            Field::TileDy => "垂直间距",
            Field::OffsetX => "水平偏移",
            Field::OffsetY => "垂直偏移",
            Field::Trajectory => "轨迹",
            Field::Speed => "速度",
            Field::MotionScale => "移动幅度",
            Field::MotionOpacity => "移动不透明度",
            Field::MotionRotate => "移动水印自转",
            Field::StartSec => "开始秒",
            Field::EndSec => "结束秒",
            Field::PreviewTime => "预览时间(s)",
            Field::Crf => "质量 CRF",
            Field::Preset => "编码预设",
            Field::Scale => "分辨率缩放",
            Field::HwEncoder => "硬件编码",
            Field::HwCodec => "视频编码",
            Field::HwDecode => "硬件解码",
            Field::Parallel => "并行数",
            Field::ConfigPath => "配置路径",
        }
    }

    /// 下拉框选项表。
    pub fn choices(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Field::Kind => &KIND_CHOICES,
            Field::Mode => &MODE_CHOICES,
            Field::Trajectory => &TRAJECTORY_CHOICES,
            Field::Preset => &PRESET_CHOICES,
            Field::HwEncoder => &HW_ENCODER_CHOICES,
            Field::HwCodec => &HW_CODEC_CHOICES,
            _ => &[],
        }
    }
}

/// 导出参数（`encoder::process` 的非水印参数）。
#[derive(Debug, Clone, PartialEq)]
pub struct ExportParams {
    pub crf: u8,
    pub preset: String,
    pub scale: f64,
    pub hw_encoder: String,
    pub hw_codec: String,
    pub hw_decode: bool,
    pub parallel: usize,
}

const TEXT_FIELD_COUNT: usize = 28;
const SELECT_COUNT: usize = 6;

/// 表单状态。
#[derive(Debug, Clone)]
pub struct FormState {
    inputs: [TextInput; TEXT_FIELD_COUNT],
    selects: [usize; SELECT_COUNT],
    motion_rotate: bool,
    hw_decode: bool,
}

impl Default for FormState {
    fn default() -> Self {
        let mut state = Self {
            // 文字内容支持多行，其余是单行。
            inputs: std::array::from_fn(|index| {
                if index == 2 {
                    TextInput::multiline("")
                } else {
                    TextInput::new("")
                }
            }),
            selects: [0; SELECT_COUNT],
            motion_rotate: false,
            hw_decode: true,
        };
        // 与 0.x TUI 的默认值一致。
        state.set_text(Field::FontSize, "48");
        state.set_text(Field::TextColor, "255,255,255");
        state.set_text(Field::TextOpacity, "90");
        state.set_text(Field::StrokeWidth, "0");
        state.set_text(Field::StrokeColor, "0,0,0");
        state.set_text(Field::ImgScale, "0.3");
        state.set_text(Field::ImgOpacity, "128");
        state.set_text(Field::ImgRadius, "0");
        state.set_text(Field::Angle, "30");
        state.set_text(Field::TileDx, "260");
        state.set_text(Field::TileDy, "160");
        state.set_text(Field::OffsetX, "0");
        state.set_text(Field::OffsetY, "0");
        state.set_text(Field::Speed, "1");
        state.set_text(Field::MotionScale, "0.2");
        state.set_text(Field::MotionOpacity, "200");
        state.set_text(Field::StartSec, "0");
        state.set_text(Field::PreviewTime, "1");
        state.set_text(Field::Crf, "23");
        state.set_text(Field::Scale, "1");
        state.set_text(Field::Parallel, "0");
        // 默认下拉项：文字 / 平铺 / 水平往返 / medium / auto / h264。
        state.selects = [0, 0, 0, 5, 0, 0];
        state
    }
}

impl FormState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn input(&self, field: Field) -> Option<&TextInput> {
        field.text_index().map(|index| &self.inputs[index])
    }

    pub fn input_mut(&mut self, field: Field) -> Option<&mut TextInput> {
        field.text_index().map(|index| &mut self.inputs[index])
    }

    pub fn text_value(&self, field: Field) -> &str {
        self.input(field).map(TextInput::value).unwrap_or("")
    }

    /// 设置文本字段；下拉/复选字段按值设置（未知值保持不变）。
    pub fn set_text(&mut self, field: Field, value: impl AsRef<str>) {
        let value = value.as_ref();
        if let Some(index) = field.text_index() {
            self.inputs[index].set_value(value);
            return;
        }
        if let Some(index) = field.select_index() {
            if let Some(pos) = field
                .choices()
                .iter()
                .position(|(_, choice)| *choice == value)
            {
                self.selects[index] = pos;
            }
            return;
        }
        if self.bool_value(field).is_some() {
            self.set_bool(field, matches!(value, "true" | "1" | "yes" | "on"));
        }
    }

    pub fn select_value(&self, field: Field) -> &'static str {
        let Some(index) = field.select_index() else {
            return "";
        };
        let choices = field.choices();
        choices
            .get(self.selects[index])
            .map(|(_, value)| *value)
            .unwrap_or_else(|| choices.first().map(|(_, value)| *value).unwrap_or(""))
    }

    pub fn select_label(&self, field: Field) -> &'static str {
        let Some(index) = field.select_index() else {
            return "";
        };
        field
            .choices()
            .get(self.selects[index])
            .map(|(label, _)| *label)
            .unwrap_or("")
    }

    /// 下拉框循环切换（`delta` 为 ±1，会环绕）。
    pub fn cycle_select(&mut self, field: Field, delta: i32) {
        let Some(index) = field.select_index() else {
            return;
        };
        let count = field.choices().len();
        if count == 0 {
            return;
        }
        let current = self.selects[index] as i32;
        let next = (current + delta).rem_euclid(count as i32);
        self.selects[index] = next as usize;
    }

    pub fn bool_value(&self, field: Field) -> Option<bool> {
        match field {
            Field::MotionRotate => Some(self.motion_rotate),
            Field::HwDecode => Some(self.hw_decode),
            _ => None,
        }
    }

    pub fn set_bool(&mut self, field: Field, value: bool) {
        match field {
            Field::MotionRotate => self.motion_rotate = value,
            Field::HwDecode => self.hw_decode = value,
            _ => {}
        }
    }

    pub fn toggle_bool(&mut self, field: Field) {
        if let Some(value) = self.bool_value(field) {
            self.set_bool(field, !value);
        }
    }

    // ------------------------------------------------------------------
    // 取值校验（文案对齐 0.x）
    // ------------------------------------------------------------------

    fn int(
        &self,
        field: Field,
        name: &str,
        lo: Option<i64>,
        hi: Option<i64>,
    ) -> Result<i64, FormError> {
        let raw = self.text_value(field).trim();
        let value: i64 = raw
            .parse()
            .map_err(|_| err(format!("「{name}」需为整数，当前：{raw:?}")))?;
        if lo.is_some_and(|lo| value < lo) || hi.is_some_and(|hi| value > hi) {
            let range = match (lo, hi) {
                (Some(lo), Some(hi)) => format!("{lo}~{hi}"),
                (Some(lo), None) => format!("≥{lo}"),
                (None, Some(hi)) => format!("≤{hi}"),
                (None, None) => "有效范围".to_string(),
            };
            return Err(err(format!("「{name}」需在 {range}，当前：{value}")));
        }
        Ok(value)
    }

    fn uint(&self, field: Field, name: &str, lo: u64, hi: u64) -> Result<u64, FormError> {
        let value = self.int(field, name, Some(lo as i64), Some(hi as i64))?;
        Ok(value as u64)
    }

    fn float(
        &self,
        field: Field,
        name: &str,
        lo: Option<f64>,
        hi: Option<f64>,
    ) -> Result<f64, FormError> {
        let raw = self.text_value(field).trim();
        let value: f64 = raw
            .parse()
            .map_err(|_| err(format!("「{name}」需为数字，当前：{raw:?}")))?;
        if !value.is_finite() {
            return Err(err(format!("「{name}」需为有限数字，当前：{raw:?}")));
        }
        if lo.is_some_and(|lo| value < lo) || hi.is_some_and(|hi| value > hi) {
            let range = match (lo, hi) {
                (Some(lo), Some(hi)) => format!("{lo}~{hi}"),
                (Some(lo), None) => format!("≥{lo}"),
                (None, Some(hi)) => format!("≤{hi}"),
                (None, None) => "有效范围".to_string(),
            };
            return Err(err(format!("「{name}」需在 {range}，当前：{value}")));
        }
        Ok(value)
    }

    fn rgb(&self, field: Field, name: &str) -> Result<[u8; 3], FormError> {
        let raw = self.text_value(field).trim();
        let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
        if parts.len() != 3 {
            return Err(err(format!(
                "「{name}」需为 R,G,B 三段（如 255,255,255），当前：{raw:?}"
            )));
        }
        let mut rgb = [0u8; 3];
        for (index, part) in parts.iter().enumerate() {
            let value: i64 = part
                .parse()
                .map_err(|_| err(format!("「{name}」含非整数分量：{raw:?}")))?;
            if !(0..=255).contains(&value) {
                return Err(err(format!("「{name}」分量需在 0~255：{raw:?}")));
            }
            rgb[index] = value as u8;
        }
        Ok(rgb)
    }

    fn opt_float(&self, field: Field, name: &str) -> Result<Option<f64>, FormError> {
        let raw = self.text_value(field).trim();
        if raw.is_empty() {
            return Ok(None);
        }
        let value: f64 = raw
            .parse()
            .map_err(|_| err(format!("「{name}」需为数字或留空，当前：{raw:?}")))?;
        if !value.is_finite() {
            return Err(err(format!("「{name}」需为有限数字或留空，当前：{raw:?}")));
        }
        Ok(Some(value))
    }

    /// 收集 `WatermarkConfig`（全字段；不合法返回 [`FormError`]）。
    pub fn collect_config(&self) -> Result<WatermarkConfig, FormError> {
        Ok(WatermarkConfig {
            kind: self.select_value(Field::Kind).to_string(),
            text: self.text_value(Field::Text).to_string(),
            image_path: self.text_value(Field::ImagePath).trim().to_string(),
            font_name: self.text_value(Field::FontName).trim().to_string(),
            font_size: self.uint(Field::FontSize, "字号", 1, 500)? as u32,
            text_color: self.rgb(Field::TextColor, "文字颜色")?,
            text_opacity: self.uint(Field::TextOpacity, "文字透明度", 0, 255)? as u8,
            stroke_width: self.uint(Field::StrokeWidth, "描边宽度", 0, 100)? as u32,
            stroke_color: self.rgb(Field::StrokeColor, "描边颜色")?,
            img_scale: self.float(Field::ImgScale, "图片缩放比例", Some(0.01), Some(10.0))?,
            img_opacity: self.uint(Field::ImgOpacity, "图片透明度", 0, 255)? as u8,
            img_radius: self.uint(Field::ImgRadius, "图片圆角", 0, 500)? as u32,
            mode: self.select_value(Field::Mode).to_string(),
            angle: self.float(Field::Angle, "平铺角度", Some(-180.0), Some(180.0))?,
            tile_dx: self.uint(Field::TileDx, "横向间距", 1, u32::MAX as u64)? as u32,
            tile_dy: self.uint(Field::TileDy, "纵向间距", 1, u32::MAX as u64)? as u32,
            offset_x: i32::try_from(self.int(Field::OffsetX, "偏移 X", None, None)?)
                .map_err(|_| err("「偏移 X」超出范围"))?,
            offset_y: i32::try_from(self.int(Field::OffsetY, "偏移 Y", None, None)?)
                .map_err(|_| err("「偏移 Y」超出范围"))?,
            trajectory: self.select_value(Field::Trajectory).to_string(),
            speed: self.float(Field::Speed, "移动速度", Some(0.01), Some(20.0))?,
            motion_scale: self.float(
                Field::MotionScale,
                "移动水印宽度比例",
                Some(0.01),
                Some(10.0),
            )?,
            motion_opacity: self.uint(Field::MotionOpacity, "移动水印透明度", 0, 255)? as u8,
            motion_rotate: self.motion_rotate,
            start_sec: self.float(Field::StartSec, "开始时间", Some(0.0), None)?,
            end_sec: self.opt_float(Field::EndSec, "结束时间")?,
        })
    }

    /// 收集导出参数（编码 / 解码 / 并行）。
    pub fn collect_export_params(&self) -> Result<ExportParams, FormError> {
        Ok(ExportParams {
            crf: self.uint(Field::Crf, "CRF", 0, 51)? as u8,
            preset: self.select_value(Field::Preset).to_string(),
            scale: self.float(Field::Scale, "分辨率缩放", Some(0.1), Some(10.0))?,
            hw_encoder: self.select_value(Field::HwEncoder).to_string(),
            hw_codec: self.select_value(Field::HwCodec).to_string(),
            hw_decode: self.hw_decode,
            parallel: self.uint(Field::Parallel, "并行 worker 数", 0, 64)? as usize,
        })
    }

    /// 用配置回填表单（与 0.x `fill_from_config` 对齐）。
    pub fn fill_from_config(&mut self, cfg: &WatermarkConfig) {
        self.set_text(Field::Kind, &cfg.kind);
        self.set_text(Field::Text, &cfg.text);
        self.set_text(Field::ImagePath, &cfg.image_path);
        self.set_text(Field::FontName, &cfg.font_name);
        self.set_text(Field::FontSize, cfg.font_size.to_string());
        self.set_text(Field::TextColor, format_rgb(&cfg.text_color));
        self.set_text(Field::TextOpacity, cfg.text_opacity.to_string());
        self.set_text(Field::StrokeWidth, cfg.stroke_width.to_string());
        self.set_text(Field::StrokeColor, format_rgb(&cfg.stroke_color));
        self.set_text(Field::ImgScale, format_float(cfg.img_scale));
        self.set_text(Field::ImgOpacity, cfg.img_opacity.to_string());
        self.set_text(Field::ImgRadius, cfg.img_radius.to_string());
        self.set_text(Field::Mode, &cfg.mode);
        self.set_text(Field::Angle, format_float(cfg.angle));
        self.set_text(Field::TileDx, cfg.tile_dx.to_string());
        self.set_text(Field::TileDy, cfg.tile_dy.to_string());
        self.set_text(Field::OffsetX, cfg.offset_x.to_string());
        self.set_text(Field::OffsetY, cfg.offset_y.to_string());
        self.set_text(Field::Trajectory, &cfg.trajectory);
        self.set_text(Field::Speed, format_float(cfg.speed));
        self.set_text(Field::MotionScale, format_float(cfg.motion_scale));
        self.set_text(Field::MotionOpacity, cfg.motion_opacity.to_string());
        self.set_bool(Field::MotionRotate, cfg.motion_rotate);
        self.set_text(Field::StartSec, format_float(cfg.start_sec));
        self.set_text(
            Field::EndSec,
            cfg.end_sec.map(format_float).unwrap_or_default(),
        );
    }
}

fn format_rgb(rgb: &[u8; 3]) -> String {
    format!("{},{},{}", rgb[0], rgb[1], rgb[2])
}

fn format_float(value: f64) -> String {
    let text = format!("{value}");
    if text == "-0" { "0".to_string() } else { text }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_config() -> WatermarkConfig {
        WatermarkConfig {
            kind: KIND_TEXT.to_string(),
            text: "机密文件\n第二行".to_string(),
            image_path: "logo.png".to_string(),
            font_name: String::new(),
            font_size: 32,
            text_color: [0, 0, 0],
            text_opacity: 100,
            stroke_width: 2,
            stroke_color: [255, 0, 0],
            img_scale: 0.4,
            img_opacity: 111,
            img_radius: 8,
            mode: MODE_MOTION.to_string(),
            angle: -45.5,
            tile_dx: 100,
            tile_dy: 50,
            offset_x: 3,
            offset_y: -4,
            trajectory: "circle".to_string(),
            speed: 2.5,
            motion_scale: 0.35,
            motion_opacity: 150,
            motion_rotate: true,
            start_sec: 1.5,
            end_sec: Some(8.0),
        }
    }

    #[test]
    fn default_form_collects_legacy_defaults() {
        let form = FormState::new();
        let cfg = form.collect_config().expect("默认值应通过校验");
        // TUI 的文字内容默认留空（旧版 TextArea 只有占位符），其余字段与
        // WatermarkConfig::default() 一致。
        let mut expected = WatermarkConfig::default();
        expected.text.clear();
        assert_eq!(cfg, expected);
        let params = form.collect_export_params().expect("默认导出参数");
        assert_eq!(params.crf, 23);
        assert_eq!(params.preset, "medium");
        assert_eq!(params.scale, 1.0);
        assert_eq!(params.hw_encoder, "auto");
        assert_eq!(params.hw_codec, "h264");
        assert!(params.hw_decode);
        assert_eq!(params.parallel, 0);
    }

    #[test]
    fn fill_from_config_roundtrips_every_field() {
        let mut form = FormState::new();
        let cfg = sample_config();
        form.fill_from_config(&cfg);
        assert_eq!(form.collect_config().expect("往返校验"), cfg);
    }

    #[test]
    fn invalid_values_report_actionable_messages() {
        let mut form = FormState::new();

        form.set_text(Field::FontSize, "abc");
        assert!(
            form.collect_config()
                .unwrap_err()
                .0
                .contains("「字号」需为整数")
        );

        form.set_text(Field::FontSize, "48");
        form.set_text(Field::Angle, "200");
        assert!(form.collect_config().unwrap_err().0.contains("180"));

        form.set_text(Field::Angle, "30");
        form.set_text(Field::TextColor, "999,0,0");
        assert!(
            form.collect_config()
                .unwrap_err()
                .0
                .contains("分量需在 0~255")
        );

        form.set_text(Field::TextColor, "255,0");
        assert!(form.collect_config().unwrap_err().0.contains("R,G,B 三段"));

        form.set_text(Field::TextColor, "255,255,255");
        form.set_text(Field::EndSec, "abc");
        assert!(
            form.collect_config()
                .unwrap_err()
                .0
                .contains("需为数字或留空")
        );
    }

    #[test]
    fn selects_cycle_and_checkboxes_toggle() {
        let mut form = FormState::new();
        assert_eq!(form.select_value(Field::Mode), MODE_TILED);
        form.cycle_select(Field::Mode, 1);
        assert_eq!(form.select_value(Field::Mode), MODE_MOTION);
        form.cycle_select(Field::Mode, 1);
        assert_eq!(form.select_value(Field::Mode), MODE_TILED);

        assert!(!form.bool_value(Field::MotionRotate).unwrap());
        form.toggle_bool(Field::MotionRotate);
        assert!(form.bool_value(Field::MotionRotate).unwrap());
    }

    #[test]
    fn section_layout_covers_every_field_once() {
        let lines = layout();
        let fields: Vec<Field> = lines
            .iter()
            .filter_map(|line| match line {
                FormLine::Field(field) => Some(*field),
                FormLine::Header(_) => None,
            })
            .collect();
        assert_eq!(fields, FIELDS);
    }
}
