// SPDX-License-Identifier: GPL-3.0-or-later
//! TUI 应用状态、按键处理与渲染。
//!
//! 采用"状态 → 渲染"的单向结构：所有交互都改 `TuiApp` 的状态，再由
//! [`TuiApp::render`] 画出来。因此测试可以完全脱离终端：用 ratatui 的
//! `TestBackend` 驱动同一个 `render`，用 [`TuiApp::handle_key`] 模拟按键。
//!
//! 后台任务（导出、预览、批量、硬件检测）跑在独立线程里，通过
//! crossbeam 通道把 [`Msg`] 送回主循环；UI 线程只做 `try_recv` + 渲染，
//! 不会被 ffmpeg 阻塞。

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use ratatui::Frame;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Gauge, Paragraph, Wrap};

use vw_core::batch::{self, BatchParams, BatchSummary, Job};
use vw_core::compositor::WatermarkFilter;
use vw_core::config::WatermarkConfig;
use vw_core::encoder::{self, EncodeSettings, ProcessOptions, ProcessStats};
use vw_core::ffbin::{self, FfbinInfo};
use vw_core::hwaccel;
use vw_core::probe;
use vw_core::subproc::CancelToken;

use super::form::{self, ExportParams, Field, FormState};
use super::input::{InputOutcome, TextInput};
use super::preview::{self};
use vw_core::preview::PreviewFrame;

/// 屏幕。
#[derive(Debug, Clone, PartialEq)]
pub enum Screen {
    Main,
    Json(String),
    Preview(PreviewState),
    Export(ExportState),
    Batch,
    Hardware(String),
}

/// 预览类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewKind {
    /// 视频帧 + 轨迹示意（F5）。
    FrameAndSketch,
    /// 只画轨迹示意（F6）。
    SketchOnly,
}

/// 预览屏数据。原始 RGBA 帧保留下来，渲染时按当前终端区域缩放成半块像素，
/// 这样终端大小变化、或帧图与轨迹图同时显示时都不会被挤没。
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewState {
    pub title: String,
    pub frame: Option<PreviewFrame>,
    pub sketch: Option<PreviewFrame>,
}

/// 导出屏数据。
#[derive(Debug, Clone, PartialEq)]
pub struct ExportState {
    pub total: u64,
    pub done: u64,
    pub info: String,
    pub finished: Option<(bool, String)>,
    pub cancel_requested: bool,
    started: Instant,
}

/// 渲染时记录的鼠标点击目标。
#[derive(Debug, Clone, Copy)]
enum ClickAction {
    Focus(Field),
    Cycle(Field),
    Toggle(Field),
    BatchFocus(BatchFocus),
    BatchSelect(usize),
    BatchStart,
    BatchCancel,
}

/// 批量屏焦点。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchFocus {
    Path,
    OutDir,
    Format,
    Parallel,
    List,
    Start,
    Cancel,
}

pub const BATCH_FOCUS_ORDER: [BatchFocus; 7] = [
    BatchFocus::Path,
    BatchFocus::OutDir,
    BatchFocus::Format,
    BatchFocus::Parallel,
    BatchFocus::List,
    BatchFocus::Start,
    BatchFocus::Cancel,
];

/// 批量屏状态。
#[derive(Debug, Clone)]
pub struct BatchState {
    pub focus: BatchFocus,
    pub inputs: Vec<PathBuf>,
    pub selected: usize,
    pub path_input: TextInput,
    pub out_dir: TextInput,
    pub format: usize,
    pub parallel: TextInput,
    pub running: bool,
    pub cancel: Option<CancelToken>,
    pub file_done: u64,
    pub frame_done: u64,
    pub frame_total: u64,
    pub log: Vec<String>,
    pub summary: Option<BatchSummary>,
    /// 每个文件首次收到帧进度的时间（并行时多个文件交错上报）。
    frame_started: HashMap<usize, Instant>,
    frame_index: Option<usize>,
    pub cfg: WatermarkConfig,
    pub params: ExportParams,
    pub ffmpeg: PathBuf,
}

impl BatchState {
    fn new(cfg: WatermarkConfig, params: ExportParams, ffmpeg: PathBuf) -> Self {
        Self {
            focus: BatchFocus::Path,
            inputs: Vec::new(),
            selected: 0,
            path_input: TextInput::new(""),
            out_dir: TextInput::new(""),
            format: 0,
            parallel: TextInput::new("0"),
            running: false,
            cancel: None,
            file_done: 0,
            frame_done: 0,
            frame_total: 0,
            log: Vec::new(),
            summary: None,
            frame_started: HashMap::new(),
            frame_index: None,
            cfg,
            params,
            ffmpeg,
        }
    }

    pub fn format_value(&self) -> &'static str {
        form::BATCH_FORMAT_CHOICES
            .get(self.format)
            .map(|(_, value)| *value)
            .unwrap_or("mp4")
    }

    fn push_log(&mut self, message: impl Into<String>) {
        self.log.push(message.into());
        if self.log.len() > 2000 {
            self.log.drain(..self.log.len() - 2000);
        }
    }
}

/// 后台任务送回 UI 的消息。
#[derive(Debug)]
pub enum Msg {
    ExportProgress {
        done: u64,
        total: u64,
    },
    ExportDone {
        result: Result<ProcessStats, String>,
    },
    PreviewReady {
        frame: Option<PreviewFrame>,
        sketch: Option<PreviewFrame>,
    },
    PreviewFailed(String),
    HardwareReady(String),
    BatchFrame {
        index: usize,
        done: u64,
        total: u64,
    },
    BatchFile {
        ok: bool,
        message: String,
    },
    BatchDone(Result<BatchSummary, String>),
}

const STATUS_KIND: Color = Color::Gray;
const OK_COLOR: Color = Color::Green;
const ERROR_COLOR: Color = Color::Red;
const HINT_COLOR: Color = Color::DarkGray;
const FOCUS_STYLE_BG: Color = Color::Rgb(38, 56, 82);

/// TUI 应用。
pub struct TuiApp {
    pub form: FormState,
    pub focus: usize,
    pub scroll: usize,
    pub screen: Screen,
    pub status: String,
    pub status_error: bool,
    pub quit: bool,
    pub ffmpeg: Result<FfbinInfo, String>,
    pub batch: Option<BatchState>,
    /// 最近一帧渲染出的可点击区域（鼠标点击按此命中）。
    clicks: RefCell<Vec<(Rect, ClickAction)>>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    cancel: Option<CancelToken>,
    job_running: bool,
}

impl TuiApp {
    /// 新建应用；`config_path` 为 `--config` 指定的初始配置。
    pub fn new(config_path: Option<PathBuf>) -> Self {
        let (tx, rx) = unbounded();
        let ffmpeg = ffbin::resolve(None).map_err(|err| err.to_string());
        let mut app = Self {
            form: FormState::new(),
            focus: 0,
            scroll: 0,
            screen: Screen::Main,
            status: "就绪 · Tab 切换字段 · F5/F6 预览 · F7 导出 · F8 批量 · F9 检测硬件"
                .to_string(),
            status_error: false,
            quit: false,
            ffmpeg,
            batch: None,
            clicks: RefCell::new(Vec::new()),
            tx,
            rx,
            cancel: None,
            job_running: false,
        };
        if let Some(path) = config_path {
            app.load_config_path(&path);
        }
        app
    }

    /// 当前 ffmpeg 可执行文件（未解析成功时返回错误提示）。
    fn ffmpeg_path(&self) -> Result<&Path, String> {
        match &self.ffmpeg {
            Ok(info) => Ok(&info.exe),
            Err(err) => Err(format!("ffmpeg 不可用：{err}")),
        }
    }

    pub fn set_status(&mut self, message: impl Into<String>, is_error: bool) {
        self.status = message.into();
        self.status_error = is_error;
    }

    fn ok_status(&mut self, message: impl Into<String>) {
        self.set_status(message, false);
    }

    fn error_status(&mut self, message: impl Into<String>) {
        self.set_status(message, true);
    }

    pub fn batch(&self) -> Option<&BatchState> {
        self.batch.as_ref()
    }

    pub fn export_state(&self) -> Option<&ExportState> {
        match &self.screen {
            Screen::Export(state) => Some(state),
            _ => None,
        }
    }

    /// 主循环每帧调用：把后台消息应用到状态。
    pub fn pump(&mut self) {
        while let Ok(message) = self.rx.try_recv() {
            self.apply(message);
        }
    }

    // ------------------------------------------------------------------
    // 按键
    // ------------------------------------------------------------------

    pub fn handle_key(&mut self, key: KeyEvent) {
        if key.kind != ratatui::crossterm::event::KeyEventKind::Press {
            return;
        }
        // 全局快捷键
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('q') => {
                    self.cancel_all();
                    self.quit = true;
                    return;
                }
                KeyCode::Char('s') => {
                    self.save_config();
                    return;
                }
                KeyCode::Char('l') => {
                    self.load_config_from_field();
                    return;
                }
                _ => {}
            }
        }

        match self.screen.clone() {
            Screen::Main => self.handle_main_key(key),
            Screen::Json(_) | Screen::Hardware(_) | Screen::Preview(_) => {
                if matches!(key.code, KeyCode::Esc | KeyCode::Char('q')) {
                    self.screen = Screen::Main;
                    self.ok_status("已返回主界面");
                }
            }
            Screen::Export(_) => self.handle_export_key(key),
            Screen::Batch => self.handle_batch_key(key),
        }
    }

    fn handle_main_key(&mut self, key: KeyEvent) {
        // 多行文字框里上下键先移动文本光标，到边界才切换字段。
        if matches!(key.code, KeyCode::Up | KeyCode::Down)
            && form::FIELDS[self.focus].kind() == form::FieldKind::MultilineText
        {
            let field = form::FIELDS[self.focus];
            let consumed = self
                .form
                .input_mut(field)
                .is_some_and(|input| matches!(input.handle_key(key), InputOutcome::Handled));
            if consumed {
                return;
            }
        }
        match key.code {
            KeyCode::F(4) => self.preview_json(),
            KeyCode::F(5) => self.start_preview(PreviewKind::FrameAndSketch),
            KeyCode::F(6) => self.start_preview(PreviewKind::SketchOnly),
            KeyCode::F(7) => self.start_export(),
            KeyCode::F(8) => self.open_batch(),
            KeyCode::F(9) => self.start_hardware_detect(),
            KeyCode::Tab => self.move_focus(1),
            KeyCode::BackTab => self.move_focus(-1),
            KeyCode::Up => self.move_focus(-1),
            KeyCode::Down => self.move_focus(1),
            KeyCode::PageUp => self.move_focus(-5),
            KeyCode::PageDown => self.move_focus(5),
            _ => self.handle_field_key(key),
        }
    }

    /// 粘贴整段文本（终端开启 bracketed paste 后由 `Event::Paste` 送达）。
    pub fn handle_paste(&mut self, text: &str) {
        if matches!(&self.screen, Screen::Main) {
            let field = form::FIELDS[self.focus];
            if matches!(
                field.kind(),
                form::FieldKind::Text | form::FieldKind::MultilineText
            ) && let Some(input) = self.form.input_mut(field)
            {
                input.insert_str(text);
            }
            return;
        }
        if matches!(&self.screen, Screen::Batch)
            && let Some(batch) = self.batch.as_mut()
        {
            match batch.focus {
                BatchFocus::Path => batch.path_input.insert_str(text),
                BatchFocus::OutDir => batch.out_dir.insert_str(text),
                BatchFocus::Parallel => batch.parallel.insert_str(text),
                _ => {}
            }
        }
    }

    /// 鼠标滚轮：主界面/JSON 滚动，批量列表移动选中项。
    pub fn handle_mouse(&mut self, mouse: MouseEvent) {
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
            let action = self
                .clicks
                .borrow()
                .iter()
                .rev()
                .find(|(rect, _)| hit_rect(*rect, mouse.column, mouse.row))
                .map(|(_, action)| *action);
            if let Some(action) = action {
                self.apply_click(action);
            }
            return;
        }
        let delta = match mouse.kind {
            MouseEventKind::ScrollUp => -3isize,
            MouseEventKind::ScrollDown => 3isize,
            _ => return,
        };
        if matches!(&self.screen, Screen::Main) {
            // 主界面以字段为滚动单位：滚轮移动焦点，保证目标字段可见。
            self.move_focus(if delta < 0 { -1 } else { 1 });
        } else if matches!(&self.screen, Screen::Json(_)) {
            self.scroll = self.scroll.saturating_add_signed(delta);
        } else if matches!(&self.screen, Screen::Batch)
            && let Some(batch) = self.batch.as_mut()
            && !batch.inputs.is_empty()
        {
            let max = batch.inputs.len() as isize - 1;
            batch.selected = (batch.selected as isize + delta).clamp(0, max) as usize;
        }
    }

    fn click_action(field: Field) -> ClickAction {
        match field.kind() {
            form::FieldKind::Text | form::FieldKind::MultilineText => ClickAction::Focus(field),
            form::FieldKind::Select => ClickAction::Cycle(field),
            form::FieldKind::Checkbox => ClickAction::Toggle(field),
        }
    }

    /// 执行鼠标点击对应的操作（与按键同一套状态变更）。
    fn apply_click(&mut self, action: ClickAction) {
        match action {
            ClickAction::Focus(field) => self.focus = field_index(field),
            ClickAction::Cycle(field) => {
                self.focus = field_index(field);
                self.form.cycle_select(field, 1);
            }
            ClickAction::Toggle(field) => {
                self.focus = field_index(field);
                self.form.toggle_bool(field);
            }
            ClickAction::BatchFocus(focus) => {
                if let Some(batch) = self.batch.as_mut() {
                    batch.focus = focus;
                }
            }
            ClickAction::BatchSelect(index) => {
                if let Some(batch) = self.batch.as_mut() {
                    batch.selected = index;
                    batch.focus = BatchFocus::List;
                }
            }
            ClickAction::BatchStart => {
                if self.batch.as_ref().is_some_and(|batch| !batch.running) {
                    self.batch_start();
                }
            }
            ClickAction::BatchCancel => self.batch_cancel(),
        }
    }

    /// 把按键交给当前字段（文本输入 / 下拉 / 复选）。
    fn handle_field_key(&mut self, key: KeyEvent) {
        let field = form::FIELDS[self.focus];
        match field.kind() {
            form::FieldKind::Text | form::FieldKind::MultilineText => {
                let Some(input) = self.form.input_mut(field) else {
                    return;
                };
                input.handle_key(key);
            }
            form::FieldKind::Select => match key.code {
                KeyCode::Left => self.form.cycle_select(field, -1),
                KeyCode::Right => self.form.cycle_select(field, 1),
                KeyCode::Enter | KeyCode::Char(' ') => self.form.cycle_select(field, 1),
                _ => {}
            },
            form::FieldKind::Checkbox => match key.code {
                KeyCode::Left | KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ') => {
                    self.form.toggle_bool(field)
                }
                _ => {}
            },
        }
    }

    /// 移动焦点（环绕）。
    pub fn move_focus(&mut self, delta: i32) {
        let count = form::FIELDS.len() as i32;
        self.focus = (self.focus as i32 + delta).rem_euclid(count) as usize;
        self.ensure_focus_visible();
    }

    fn ensure_focus_visible(&mut self) {
        // 由渲染时的 body 高度决定；这里给一个保守值，渲染阶段会再次修正。
    }

    // ------------------------------------------------------------------
    // 配置 JSON / 保存 / 加载
    // ------------------------------------------------------------------

    pub fn preview_json(&mut self) {
        match self.form.collect_config() {
            Ok(cfg) => {
                self.screen = Screen::Json(cfg.to_json());
                self.ok_status("配置 JSON 已生成（Esc 返回）");
            }
            Err(err) => self.error_status(err.0),
        }
    }

    pub fn save_config(&mut self) {
        let path = self.form.text_value(Field::ConfigPath).trim().to_string();
        if path.is_empty() {
            self.error_status("请先填写配置文件路径");
            return;
        }
        let cfg = match self.form.collect_config() {
            Ok(cfg) => cfg,
            Err(err) => {
                self.error_status(err.0);
                return;
            }
        };
        match std::fs::write(&path, cfg.to_json()) {
            Ok(()) => self.ok_status(format!("配置已保存：{path}")),
            Err(err) => self.error_status(format!("保存配置失败：{err}")),
        }
    }

    pub fn load_config_from_field(&mut self) {
        let path = self.form.text_value(Field::ConfigPath).trim().to_string();
        if path.is_empty() {
            self.error_status("请先填写配置文件路径");
            return;
        }
        let path = PathBuf::from(path);
        self.load_config_path(&path);
    }

    fn load_config_path(&mut self, path: &Path) {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) => {
                self.error_status(format!("读取配置失败：{}：{err}", path.display()));
                return;
            }
        };
        match WatermarkConfig::from_json(&text) {
            Ok(cfg) => {
                self.form.fill_from_config(&cfg);
                self.form
                    .set_text(Field::ConfigPath, path.display().to_string());
                self.ok_status(format!("配置已加载：{}", path.display()));
            }
            Err(err) => self.error_status(format!("配置解析失败：{err}")),
        }
    }

    // ------------------------------------------------------------------
    // 硬件检测
    // ------------------------------------------------------------------

    pub fn start_hardware_detect(&mut self) {
        let ffmpeg = match self.ffmpeg_path() {
            Ok(path) => path.to_path_buf(),
            Err(err) => {
                self.error_status(err);
                return;
            }
        };
        self.ok_status("检测中…（对候选硬件编码器做极短样片实测，需数秒）");
        let tx = self.tx.clone();
        thread::spawn(move || {
            let mut text = hwaccel::describe_available(&ffmpeg);
            if let Ok(info) = ffbin::resolve(None) {
                text.push_str(&format!(
                    "\n当前 ffmpeg：{}（{}）",
                    info.exe.display(),
                    info.source.label()
                ));
            }
            let _ = tx.send(Msg::HardwareReady(text));
        });
    }

    // ------------------------------------------------------------------
    // 预览
    // ------------------------------------------------------------------

    pub fn start_preview(&mut self, kind: PreviewKind) {
        let input = self.form.text_value(Field::InputPath).trim().to_string();
        if input.is_empty() {
            self.error_status("请先填写输入视频路径");
            return;
        }
        if !Path::new(&input).is_file() {
            self.error_status(format!("输入视频不存在：{input}"));
            return;
        }
        let cfg = match self.form.collect_config() {
            Ok(cfg) => cfg,
            Err(err) => {
                self.error_status(err.0);
                return;
            }
        };
        let t = match self
            .form
            .text_value(Field::PreviewTime)
            .trim()
            .parse::<f64>()
        {
            Ok(value) if value.is_finite() && value >= 0.0 => value,
            _ => {
                self.error_status("「预览时间点」需为不小于 0 的数字");
                return;
            }
        };
        let ffmpeg = match self.ffmpeg_path() {
            Ok(path) => path.to_path_buf(),
            Err(err) => {
                self.error_status(err);
                return;
            }
        };

        self.ok_status("生成预览…");
        let tx = self.tx.clone();
        let path = PathBuf::from(&input);
        thread::spawn(move || {
            let frame = if kind == PreviewKind::FrameAndSketch {
                match vw_core::preview::render_preview_frame(&ffmpeg, &path, &cfg, t, 960) {
                    Ok(raw) => Some(raw),
                    Err(err) => {
                        let _ = tx.send(Msg::PreviewFailed(format!("预览失败：{err}")));
                        return;
                    }
                }
            } else {
                None
            };
            let sketch = match vw_core::preview::sketch_trajectory(&cfg, 640, 360, 64) {
                Ok(sketch) => Some(sketch),
                Err(err) => {
                    let _ = tx.send(Msg::PreviewFailed(format!("轨迹示意图失败：{err}")));
                    return;
                }
            };
            let _ = tx.send(Msg::PreviewReady { frame, sketch });
        });
    }

    // ------------------------------------------------------------------
    // 导出
    // ------------------------------------------------------------------

    pub fn start_export(&mut self) {
        let ffmpeg = match self.ffmpeg_path() {
            Ok(path) => path.to_path_buf(),
            Err(err) => {
                self.error_status(err);
                return;
            }
        };
        if self.job_running {
            self.error_status("已有任务在运行，请先等待完成或取消");
            return;
        }
        let input = self.form.text_value(Field::InputPath).trim().to_string();
        if input.is_empty() {
            self.error_status("请先填写输入视频路径");
            return;
        }
        let input_path = PathBuf::from(&input);
        if !input_path.is_file() {
            self.error_status(format!("输入视频不存在：{input}"));
            return;
        }
        let cfg = match self.form.collect_config() {
            Ok(cfg) => cfg,
            Err(err) => {
                self.error_status(err.0);
                return;
            }
        };
        let params = match self.form.collect_export_params() {
            Ok(params) => params,
            Err(err) => {
                self.error_status(err.0);
                return;
            }
        };
        let mut output = self.form.text_value(Field::OutputPath).trim().to_string();
        if output.is_empty() {
            let stem = input_path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| "output".to_string());
            output = input_path
                .with_file_name(format!("{stem}_watermarked.mp4"))
                .display()
                .to_string();
        }
        let output_path = PathBuf::from(&output);
        if same_file(&input_path, &output_path) {
            self.error_status("输出路径不能与输入相同");
            return;
        }

        let meta = match probe::probe(&ffmpeg, &input_path) {
            Ok(meta) => meta,
            Err(err) => {
                self.error_status(format!("无法读取视频信息：{err}"));
                return;
            }
        };
        let (out_w, out_h) = encoder::output_size(meta.width, meta.height, params.scale);
        let filter = match WatermarkFilter::new(&cfg, out_w, out_h) {
            Ok(filter) => filter,
            Err(err) => {
                self.error_status(format!("准备水印失败：{err}"));
                return;
            }
        };
        let codec = hwaccel::resolve_encode(
            &ffmpeg,
            &params.hw_encoder,
            &params.hw_codec,
            params.crf,
            &params.preset,
            out_w,
            out_h,
            meta.fps,
        )
        .map(|(codec, _)| codec)
        .unwrap_or_else(|_| params.hw_encoder.clone());
        let decode = if params.hw_decode {
            "硬件解码优先（失败自动回退）"
        } else {
            "软件解码"
        };

        let settings = EncodeSettings {
            crf: params.crf,
            preset: params.preset.clone(),
            scale: params.scale,
            parallel: params.parallel,
            hw_decode: params.hw_decode,
            hw_encoder: params.hw_encoder.clone(),
            hw_codec: params.hw_codec.clone(),
            ..EncodeSettings::default()
        };
        let total = meta.frames;
        let cancel = CancelToken::new();
        self.cancel = Some(cancel.clone());
        self.job_running = true;
        self.screen = Screen::Export(ExportState {
            total,
            done: 0,
            info: format!("编码器 {codec} · {decode} · {out_w}x{out_h}"),
            finished: None,
            cancel_requested: false,
            started: Instant::now(),
        });
        let tx = self.tx.clone();
        thread::spawn(move || {
            let mut last = Instant::now() - Duration::from_secs(1);
            let progress_tx = tx.clone();
            let progress = Box::new(move |done: u64, total: u64| {
                if last.elapsed() >= Duration::from_millis(100) {
                    last = Instant::now();
                    let _ = progress_tx.send(Msg::ExportProgress { done, total });
                }
            });
            let options = ProcessOptions {
                ffmpeg: &ffmpeg,
                input: &input_path,
                output: &output_path,
                settings,
                cancel: Some(cancel),
                progress: Some(progress),
            };
            let result = encoder::process(options, &filter).map_err(|err| err.to_string());
            let _ = tx.send(Msg::ExportDone { result });
        });
        self.ok_status(format!("开始导出：{output}"));
    }

    fn handle_export_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                if let Some(cancel) = &self.cancel {
                    cancel.cancel();
                }
                if let Screen::Export(state) = &mut self.screen {
                    state.cancel_requested = true;
                }
                self.ok_status("正在取消导出…");
            }
            KeyCode::Enter
                if self
                    .export_state()
                    .is_some_and(|state| state.finished.is_some()) =>
            {
                self.screen = Screen::Main;
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------------
    // 批量
    // ------------------------------------------------------------------

    pub fn open_batch(&mut self) {
        let ffmpeg = match self.ffmpeg_path() {
            Ok(path) => path.to_path_buf(),
            Err(err) => {
                self.error_status(err);
                return;
            }
        };
        if self.job_running {
            self.error_status("已有任务在运行，请先等待完成或取消");
            return;
        }
        let cfg = match self.form.collect_config() {
            Ok(cfg) => cfg,
            Err(err) => {
                self.error_status(err.0);
                return;
            }
        };
        let params = match self.form.collect_export_params() {
            Ok(params) => params,
            Err(err) => {
                self.error_status(err.0);
                return;
            }
        };
        self.batch = Some(BatchState::new(cfg, params, ffmpeg));
        self.screen = Screen::Batch;
        self.ok_status("批量处理（使用当前表单参数）· a 添加路径 · Enter 开始 · Esc 返回");
    }

    /// 把路径展开成视频列表并追加到批量队列（供界面与测试调用）。
    pub fn batch_add_paths(&mut self, raw: &str) {
        let raw = raw.trim().to_string();
        if raw.is_empty() || self.batch.is_none() {
            return;
        }
        let found = batch::scan_videos(Path::new(&raw));
        if found.is_empty() {
            let message = format!("未找到视频文件：{raw}");
            if let Some(state) = self.batch.as_mut() {
                state.push_log(message.clone());
            }
            self.error_status(message);
            return;
        }
        let added = found.len();
        if let Some(state) = self.batch.as_mut() {
            state.inputs.extend(found);
            let total = state.inputs.len();
            state.push_log(format!("已添加 {added} 个文件，共 {total} 个待处理"));
        }
        self.ok_status(format!("已添加 {added} 个文件"));
    }

    fn batch_remove_selected(&mut self) {
        let Some(state) = self.batch.as_mut() else {
            return;
        };
        if state.inputs.is_empty() {
            return;
        }
        let index = state.selected.min(state.inputs.len() - 1);
        state.inputs.remove(index);
        state.selected = index.min(state.inputs.len().saturating_sub(1));
    }

    pub fn batch_start(&mut self) {
        if self.job_running {
            self.error_status("已有任务在运行，请先等待完成或取消");
            return;
        }
        let snapshot = {
            let Some(state) = self.batch.as_ref() else {
                return;
            };
            if state.running {
                return;
            }
            if state.inputs.is_empty() {
                Err("请先添加待处理的视频".to_string())
            } else {
                let out_dir = if state.out_dir.value().trim().is_empty() {
                    state
                        .inputs
                        .first()
                        .and_then(|path| path.parent().map(|parent| parent.join("水印输出")))
                        .unwrap_or_else(|| PathBuf::from("水印输出"))
                } else {
                    PathBuf::from(state.out_dir.value().trim())
                };
                let parallel_raw = state.parallel.value().trim().to_string();
                let parallel = if parallel_raw.is_empty() {
                    Ok(0)
                } else {
                    match parallel_raw.parse::<usize>() {
                        Ok(value) if value <= batch::MAX_PARALLEL => Ok(value),
                        _ => Err(format!(
                            "「并行数」需在 0~{}，当前：{parallel_raw:?}",
                            batch::MAX_PARALLEL
                        )),
                    }
                };
                parallel.map(|parallel| {
                    (
                        state.inputs.clone(),
                        out_dir,
                        parallel,
                        state.cfg.clone(),
                        state.params.clone(),
                        state.format_value(),
                        state.ffmpeg.clone(),
                    )
                })
            }
        };
        let (inputs, out_dir, parallel, cfg, params, format, ffmpeg) = match snapshot {
            Ok(values) => values,
            Err(message) => {
                if let Some(state) = self.batch.as_mut() {
                    state.push_log(message.clone());
                }
                self.error_status(message);
                return;
            }
        };
        if let Err(err) = std::fs::create_dir_all(&out_dir) {
            let message = format!("创建输出目录失败：{err}");
            if let Some(state) = self.batch.as_mut() {
                state.push_log(message.clone());
            }
            self.error_status(message);
            return;
        }

        let jobs: Vec<Job> = batch::plan_jobs(&inputs, &out_dir, format);
        let total = jobs.len();
        let token = CancelToken::new();
        let batch_params = BatchParams {
            ffmpeg,
            crf: params.crf,
            preset: params.preset.clone(),
            scale: params.scale,
            hw_encoder: params.hw_encoder.clone(),
            hw_codec: params.hw_codec.clone(),
            hw_decode: params.hw_decode,
            threads: None,
        };

        if let Some(state) = self.batch.as_mut() {
            state.running = true;
            state.cancel = Some(token.clone());
            state.file_done = 0;
            state.frame_done = 0;
            state.frame_total = 0;
            state.frame_started.clear();
            state.frame_index = None;
            state.summary = None;
            state.push_log(format!(
                "开始处理 {total} 个文件…（并行 {parallel}）→ {}",
                out_dir.display()
            ));
        }
        self.job_running = true;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let frame_tx = tx.clone();
            let file_tx = tx.clone();
            let summary = batch::run_batch(
                &jobs,
                &cfg,
                &batch_params,
                parallel,
                &token,
                move |index, done, total| {
                    let _ = frame_tx.send(Msg::BatchFrame { index, done, total });
                },
                move |finished| {
                    let _ = file_tx.send(Msg::BatchFile {
                        ok: finished.ok(),
                        message: finished.message(),
                    });
                },
            );
            let _ = tx.send(Msg::BatchDone(Ok(summary)));
        });
        self.ok_status(format!("开始批量处理 {total} 个文件"));
    }

    pub fn batch_cancel(&mut self) {
        let Some(state) = self.batch.as_mut() else {
            return;
        };
        if let Some(cancel) = &state.cancel {
            cancel.cancel();
        }
        state.push_log("正在取消…");
        self.ok_status("正在取消批量处理…");
    }

    fn handle_batch_key(&mut self, key: KeyEvent) {
        let Some(focus) = self.batch.as_ref().map(|state| state.focus) else {
            self.screen = Screen::Main;
            return;
        };
        let running = self.batch.as_ref().is_some_and(|state| state.running);
        if key.code == KeyCode::Esc {
            if running {
                self.batch_cancel();
            } else {
                self.screen = Screen::Main;
                self.ok_status("已返回主界面");
            }
            return;
        }
        match key.code {
            KeyCode::Tab => {
                self.batch_focus(1);
                return;
            }
            KeyCode::BackTab => {
                self.batch_focus(-1);
                return;
            }
            KeyCode::Up => {
                if focus == BatchFocus::List {
                    if let Some(state) = self.batch.as_mut() {
                        state.selected = state.selected.saturating_sub(1);
                    }
                } else {
                    self.batch_focus(-1);
                }
                return;
            }
            KeyCode::Down => {
                if focus == BatchFocus::List {
                    if let Some(state) = self.batch.as_mut()
                        && !state.inputs.is_empty()
                    {
                        state.selected = (state.selected + 1).min(state.inputs.len() - 1);
                    }
                } else {
                    self.batch_focus(1);
                }
                return;
            }
            _ => {}
        }
        match focus {
            BatchFocus::Path => {
                if key.code == KeyCode::Enter {
                    let raw = self
                        .batch
                        .as_ref()
                        .map(|state| state.path_input.value().trim().to_string())
                        .unwrap_or_default();
                    self.batch_add_paths(&raw);
                    if let Some(state) = self.batch.as_mut() {
                        state.path_input.clear();
                    }
                    return;
                }
                if let Some(state) = self.batch.as_mut() {
                    state.path_input.handle_key(key);
                }
            }
            BatchFocus::OutDir => {
                if let Some(state) = self.batch.as_mut() {
                    state.out_dir.handle_key(key);
                }
            }
            BatchFocus::Format => {
                if matches!(
                    key.code,
                    KeyCode::Left | KeyCode::Right | KeyCode::Char(' ')
                ) {
                    let count = form::BATCH_FORMAT_CHOICES.len();
                    if let Some(state) = self.batch.as_mut() {
                        state.format = (state.format as i32 + 1).rem_euclid(count as i32) as usize;
                    }
                }
            }
            BatchFocus::Parallel => {
                if let Some(state) = self.batch.as_mut() {
                    state.parallel.handle_key(key);
                }
            }
            BatchFocus::List => {
                if matches!(key.code, KeyCode::Delete | KeyCode::Char('d')) {
                    self.batch_remove_selected();
                }
            }
            BatchFocus::Start => {
                if matches!(key.code, KeyCode::Enter | KeyCode::Char(' ')) {
                    self.batch_start();
                }
            }
            BatchFocus::Cancel => {
                if matches!(key.code, KeyCode::Enter | KeyCode::Char(' ')) {
                    self.batch_cancel();
                }
            }
        }
    }

    fn batch_focus(&mut self, delta: i32) {
        let Some(state) = self.batch.as_mut() else {
            return;
        };
        let current = BATCH_FOCUS_ORDER
            .iter()
            .position(|focus| *focus == state.focus)
            .unwrap_or(0) as i32;
        let next = (current + delta).rem_euclid(BATCH_FOCUS_ORDER.len() as i32) as usize;
        state.focus = BATCH_FOCUS_ORDER[next];
    }

    // ------------------------------------------------------------------
    // 后台消息
    // ------------------------------------------------------------------

    fn apply(&mut self, message: Msg) {
        match message {
            Msg::ExportProgress { done, total } => {
                if let Screen::Export(state) = &mut self.screen {
                    state.done = done;
                    if total > 0 {
                        state.total = total;
                    }
                }
            }
            Msg::ExportDone { result } => {
                self.job_running = false;
                self.cancel = None;
                let (ok, message) = match result {
                    Ok(stats) => (
                        true,
                        format!(
                            "完成 {} 帧 · {}x{} · {:.1} 帧/秒 · 编码器 {}\n输出：{}",
                            stats.frames,
                            stats.width,
                            stats.height,
                            stats.processing_fps(),
                            stats.codec,
                            self.form.text_value(Field::OutputPath).trim()
                        ),
                    ),
                    Err(err) => (false, err),
                };
                if let Screen::Export(state) = &mut self.screen {
                    state.finished = Some((ok, message.clone()));
                    state.done = state.total;
                }
                self.set_status(message, !ok);
            }
            Msg::PreviewReady { frame, sketch } => {
                self.screen = Screen::Preview(PreviewState {
                    title: "视频帧预览（含水印）".to_string(),
                    frame,
                    sketch,
                });
                self.ok_status("预览已生成（Esc 返回）");
            }
            Msg::PreviewFailed(message) => self.error_status(message),
            Msg::HardwareReady(text) => {
                self.screen = Screen::Hardware(text);
                self.ok_status("硬件检测完成（Esc 返回）");
            }
            Msg::BatchFrame { index, done, total } => {
                if let Some(batch) = self.batch.as_mut() {
                    batch.frame_index = Some(index);
                    batch
                        .frame_started
                        .entry(index)
                        .or_insert_with(Instant::now);
                    batch.frame_done = done;
                    batch.frame_total = total;
                }
            }
            Msg::BatchFile { ok, message } => {
                if let Some(batch) = self.batch.as_mut() {
                    batch.file_done += 1;
                    batch.push_log(message);
                } else {
                    let _ = ok;
                }
            }
            Msg::BatchDone(result) => {
                self.job_running = false;
                if let Some(batch) = self.batch.as_mut() {
                    batch.running = false;
                    batch.cancel = None;
                    match result {
                        Ok(summary) => {
                            let mut message = format!(
                                "批量结束：成功 {}，失败 {}，平均 {:.1} 帧/秒",
                                summary.ok,
                                summary.fail,
                                summary.processing_fps()
                            );
                            if summary.cancelled {
                                message.push_str("（已取消）");
                            }
                            batch.push_log(message.clone());
                            batch.summary = Some(summary);
                            self.ok_status(message);
                        }
                        Err(err) => {
                            batch.push_log(format!("批量失败：{err}"));
                            self.error_status(format!("批量失败：{err}"));
                        }
                    }
                }
            }
        }
    }

    fn cancel_all(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
        if let Some(batch) = &self.batch
            && let Some(cancel) = &batch.cancel
        {
            cancel.cancel();
        }
    }

    // ------------------------------------------------------------------
    // 渲染
    // ------------------------------------------------------------------

    pub fn render(&self, frame: &mut Frame) {
        self.clicks.borrow_mut().clear();
        let area = frame.area();
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Min(1),
                Constraint::Length(2),
                Constraint::Length(1),
            ])
            .split(area);

        self.render_header(frame, chunks[0]);
        match &self.screen {
            Screen::Main => self.render_main(frame, chunks[1]),
            Screen::Json(json) => self.render_json(frame, chunks[1], json),
            Screen::Preview(state) => self.render_preview(frame, chunks[1], state),
            Screen::Export(state) => self.render_export(frame, chunks[1], state),
            Screen::Batch => self.render_batch(frame, chunks[1]),
            Screen::Hardware(text) => self.render_hardware(frame, chunks[1], text),
        }
        self.render_status(frame, chunks[2]);
        self.render_footer(frame, chunks[3]);
    }

    fn render_header(&self, frame: &mut Frame, area: Rect) {
        let source = match &self.ffmpeg {
            Ok(info) => {
                let note = if info.note.is_empty() {
                    String::new()
                } else {
                    format!(" {}", info.note)
                };
                format!(
                    "ffmpeg: {} [{}]{note}",
                    info.exe.display(),
                    info.source.label()
                )
            }
            Err(err) => format!("ffmpeg 不可用：{err}"),
        };
        let line = Line::from(vec![
            Span::styled(
                format!(" 视频水印工具 v{} · TUI ", vw_core::VERSION),
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" {source}"), Style::default().fg(HINT_COLOR)),
        ]);
        frame.render_widget(Paragraph::new(line), area);
    }

    fn render_main(&self, frame: &mut Frame, area: Rect) {
        let lines = form::layout();
        let body_height = area.height as usize;
        let focus_field = form::FIELDS[self.focus];
        let label_width = 14usize;
        let value_width = (area.width as usize).saturating_sub(label_width + 4);

        let mut all: Vec<Line> = Vec::new();
        let mut field_rows: Vec<(Field, usize, usize)> = Vec::new();
        for item in &lines {
            match item {
                form::FormLine::Header(title) => all.push(Line::from(Span::styled(
                    format!("  {title}"),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ))),
                form::FormLine::Field(field) => {
                    let start = all.len();
                    let field_lines =
                        self.field_lines(*field, *field == focus_field, label_width, value_width);
                    field_rows.push((*field, start, field_lines.len()));
                    all.extend(field_lines);
                }
            }
        }
        let focus_row = field_rows
            .iter()
            .find(|(field, _, _)| *field == focus_field)
            .map(|(_, row, _)| *row)
            .unwrap_or(0);

        // 保证焦点字段可见；多行文字框展开后按实际行号滚动。
        let mut scroll = self.scroll;
        if focus_row < scroll {
            scroll = focus_row;
        }
        if body_height > 0 && focus_row >= scroll + body_height {
            scroll = focus_row + 1 - body_height;
        }

        // 记录每个字段的可见点击区域（鼠标点击聚焦/切换）。
        let mut clicks = self.clicks.borrow_mut();
        for (field, start, height) in &field_rows {
            let top = area.y as i32 + *start as i32 - scroll as i32;
            let bottom = top + *height as i32;
            let top = top.max(area.y as i32);
            let bottom = bottom.min(area.y as i32 + area.height as i32);
            if bottom > top {
                clicks.push((
                    Rect::new(area.x, top as u16, area.width, (bottom - top) as u16),
                    Self::click_action(*field),
                ));
            }
        }
        drop(clicks);

        let rendered: Vec<Line> = all.into_iter().skip(scroll).take(body_height).collect();
        frame.render_widget(Paragraph::new(rendered), area);
    }

    /// 一个字段占用的所有行（多行文字框展开为多行）。
    fn field_lines(
        &self,
        field: Field,
        focused: bool,
        label_width: usize,
        value_width: usize,
    ) -> Vec<Line<'static>> {
        let marker = if focused { "▸" } else { " " };
        let label = format!("{marker} {:<width$}", field.label(), width = label_width);
        let label_style = if focused {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(HINT_COLOR)
        };

        if field.kind() == form::FieldKind::MultilineText {
            const ROWS: usize = 4;
            let indent = " ".repeat(label_width + 2);
            let rows = self
                .form
                .input(field)
                .map(|input| input.display_lines(value_width, focused, ROWS))
                .unwrap_or_default();
            let mut out = Vec::new();
            for (index, spans) in rows.into_iter().enumerate() {
                let mut row_spans = vec![Span::styled(
                    if index == 0 {
                        label.clone()
                    } else {
                        indent.clone()
                    },
                    label_style,
                )];
                row_spans.extend(spans.into_iter().map(|span| {
                    if focused {
                        span
                    } else {
                        Span::styled(span.content.into_owned(), Style::default())
                    }
                }));
                let mut line = Line::from(row_spans);
                if focused {
                    line = line.style(Style::default().bg(FOCUS_STYLE_BG));
                }
                out.push(line);
            }
            if out.is_empty() {
                out.push(Line::from(Span::styled(label, label_style)));
            }
            return out;
        }

        let mut spans = vec![Span::styled(label, label_style)];
        match field.kind() {
            form::FieldKind::Text => {
                let input = self.form.input(field);
                let mut value_spans = input
                    .map(|input| input.display_spans(value_width, focused))
                    .unwrap_or_default();
                if !focused {
                    value_spans = value_spans
                        .into_iter()
                        .map(|span| Span::styled(span.content.into_owned(), Style::default()))
                        .collect();
                }
                spans.extend(value_spans);
            }
            form::FieldKind::Select => {
                spans.push(Span::styled(
                    format!("◂ {} ▸", self.form.select_label(field)),
                    Style::default().fg(Color::Yellow),
                ));
            }
            form::FieldKind::Checkbox => {
                let checked = self.form.bool_value(field).unwrap_or(false);
                spans.push(Span::styled(
                    if checked { "[x]" } else { "[ ]" }.to_string(),
                    Style::default().fg(if checked { OK_COLOR } else { HINT_COLOR }),
                ));
            }
            form::FieldKind::MultilineText => unreachable!("多行字段已提前处理"),
        }
        let mut line = Line::from(spans);
        if focused {
            line = line.style(Style::default().bg(FOCUS_STYLE_BG));
        }
        vec![line]
    }

    fn render_json(&self, frame: &mut Frame, area: Rect, json: &str) {
        let block = ratatui::widgets::Block::default()
            .title(" 配置 JSON（F4 生成，Esc 返回） ")
            .borders(ratatui::widgets::Borders::ALL);
        let paragraph = Paragraph::new(json.to_string())
            .block(block)
            .scroll((self.scroll.min(u16::MAX as usize) as u16, 0))
            .wrap(Wrap { trim: false });
        frame.render_widget(paragraph, area);
    }

    fn render_preview(&self, frame: &mut Frame, area: Rect, state: &PreviewState) {
        let block = ratatui::widgets::Block::default()
            .title(format!(" {}（Esc 返回） ", state.title))
            .borders(ratatui::widgets::Borders::ALL);
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.width == 0 || inner.height == 0 {
            return;
        }

        // 帧与轨迹同时存在时垂直分配：轨迹占面板高度的 2/5（至少 6 行、并给
        // 帧区留出至少 4 行），剩余给帧。以前轨迹固定占 22 行，终端不高时
        // 会把帧挤成 0 行，看起来"只显示了轨迹"。
        let (frame_area, sketch_area) = match (&state.frame, &state.sketch) {
            (Some(_), Some(_)) => {
                let wanted = (inner.height * 2 / 5)
                    .max(6)
                    .min(inner.height.saturating_sub(4));
                let split = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([Constraint::Min(1), Constraint::Length(wanted)])
                    .split(inner);
                if split[0].height >= 3 {
                    (Some(split[0]), Some(split[1]))
                } else {
                    (Some(inner), None)
                }
            }
            (Some(_), None) => (Some(inner), None),
            (None, Some(_)) => (None, Some(inner)),
            (None, None) => (None, None),
        };

        if let (Some(image), Some(area)) = (&state.frame, frame_area) {
            frame.render_widget(preview_paragraph(image, area), area);
        }

        if let (Some(sketch), Some(area)) = (&state.sketch, sketch_area) {
            // 轨迹图下方原本自带一行标题；区域够高时保留，避免挤压画面。
            let reserve = if area.height >= 8 { 1 } else { 0 };
            let body = Rect {
                height: area.height.saturating_sub(reserve),
                ..area
            };
            let rows = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(1), Constraint::Length(reserve)])
                .split(area);
            frame.render_widget(preview_paragraph(sketch, body), body);
            if reserve > 0 {
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        " 移动轨迹示意",
                        Style::default().fg(Color::Cyan),
                    ))),
                    rows[1],
                );
            }
        }
    }

    fn render_export(&self, frame: &mut Frame, area: Rect, state: &ExportState) {
        let block = ratatui::widgets::Block::default()
            .title(" 导出（Esc 取消 / 完成后 Enter 返回） ")
            .borders(ratatui::widgets::Borders::ALL);
        let inner = block.inner(area);
        frame.render_widget(block, area);

        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(3),
                Constraint::Min(1),
            ])
            .split(inner);

        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!("  {}", state.info),
                Style::default().fg(HINT_COLOR),
            ))),
            rows[0],
        );
        let ratio = if state.total > 0 {
            (state.done as f64 / state.total as f64).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let status = if let Some((_, message)) = &state.finished {
            message.clone()
        } else if state.cancel_requested {
            "正在取消…".to_string()
        } else {
            let seconds = state.started.elapsed().as_secs_f64();
            if state.done > 0 && seconds > 0.0 {
                format!(
                    "第 {}/{} 帧  ≈{:.1} 帧/秒",
                    state.done,
                    state.total,
                    state.done as f64 / seconds
                )
            } else {
                format!("第 {}/{} 帧", state.done, state.total)
            }
        };
        frame.render_widget(
            Gauge::default()
                .ratio(ratio)
                .label(format!(" {:>3.0}%  {status}", ratio * 100.0)),
            rows[2],
        );
        if let Some((ok, message)) = &state.finished {
            let style = if *ok {
                Style::default().fg(OK_COLOR)
            } else {
                Style::default().fg(ERROR_COLOR)
            };
            frame.render_widget(
                Paragraph::new(message.clone())
                    .style(style)
                    .wrap(Wrap { trim: false }),
                rows[3],
            );
        }
    }

    fn render_batch(&self, frame: &mut Frame, area: Rect) {
        let Some(batch) = self.batch() else {
            return;
        };
        let block = ratatui::widgets::Block::default()
            .title(" 批量处理（Tab 切换 · a 添加 · Enter 开始 · Esc 取消/返回） ")
            .borders(ratatui::widgets::Borders::ALL);
        let inner = block.inner(area);
        frame.render_widget(block, area);

        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Min(5),
                Constraint::Length(4),
                Constraint::Length(2),
                Constraint::Min(6),
            ])
            .split(inner);

        let list_height = rows[0].height.saturating_sub(1) as usize;
        let mut lines = vec![Line::from(Span::styled(
            format!(
                " 待处理视频（{} 个）{}",
                batch.inputs.len(),
                if batch.running { " · 处理中" } else { "" }
            ),
            Style::default().fg(Color::Cyan),
        ))];
        let offset = batch.selected.saturating_sub(list_height.saturating_sub(1));
        for (index, path) in batch.inputs.iter().enumerate().skip(offset) {
            if lines.len() > list_height {
                break;
            }
            let focused = batch.focus == BatchFocus::List && index == batch.selected;
            let marker = if focused { "▸" } else { " " };
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            let mut line = Line::from(format!(
                "{marker} {:>3}. {name}    {}",
                index + 1,
                path.parent()
                    .map(|parent| parent.display().to_string())
                    .unwrap_or_default()
            ));
            if focused {
                line = line.style(Style::default().bg(FOCUS_STYLE_BG));
            }
            let row = rows[0].y.saturating_add(lines.len() as u16);
            if row < rows[0].y.saturating_add(rows[0].height) {
                self.clicks.borrow_mut().push((
                    Rect::new(rows[0].x, row, rows[0].width, 1),
                    ClickAction::BatchSelect(index),
                ));
            }
            lines.push(line);
        }
        frame.render_widget(Paragraph::new(lines), rows[0]);

        let field_style = |focus: BatchFocus| {
            if batch.focus == focus {
                Style::default().bg(FOCUS_STYLE_BG)
            } else {
                Style::default()
            }
        };
        let path_value = batch.path_input.display_spans(
            rows[1].width.saturating_sub(14) as usize,
            batch.focus == BatchFocus::Path,
        );
        let out_value = batch.out_dir.display_spans(
            rows[1].width.saturating_sub(14) as usize,
            batch.focus == BatchFocus::OutDir,
        );
        let mut field_lines = Vec::new();
        let mut line = Line::from(vec![
            Span::styled(" 添加路径    ", field_style(BatchFocus::Path)),
            Span::styled("", Style::default()),
        ]);
        line.spans.extend(path_value);
        field_lines.push(line);
        let mut line = Line::from(vec![Span::styled(
            " 输出目录    ",
            field_style(BatchFocus::OutDir),
        )]);
        line.spans.extend(out_value);
        field_lines.push(line);
        let mut line = Line::from(vec![Span::styled(
            format!(" 格式 {} ▸   并行数 ", batch.format_value()),
            field_style(BatchFocus::Format),
        )]);
        line.spans.extend(batch.parallel.display_spans(
            rows[1].width.saturating_sub(30) as usize,
            batch.focus == BatchFocus::Parallel,
        ));
        field_lines.push(line);
        let buttons = Line::from(vec![
            Span::styled(
                if batch.running {
                    " [处理中] "
                } else {
                    " [开始 Enter] "
                },
                field_style(BatchFocus::Start),
            ),
            Span::styled(" ", Style::default()),
            Span::styled("[取消 Esc]", field_style(BatchFocus::Cancel)),
        ]);
        field_lines.push(buttons);
        {
            let mut clicks = self.clicks.borrow_mut();
            let width = rows[1].width;
            let left = 18.min(width);
            clicks.push((
                Rect::new(rows[1].x, rows[1].y, width, 1),
                ClickAction::BatchFocus(BatchFocus::Path),
            ));
            clicks.push((
                Rect::new(rows[1].x, rows[1].y.saturating_add(1), width, 1),
                ClickAction::BatchFocus(BatchFocus::OutDir),
            ));
            clicks.push((
                Rect::new(rows[1].x, rows[1].y.saturating_add(2), left, 1),
                ClickAction::BatchFocus(BatchFocus::Format),
            ));
            clicks.push((
                Rect::new(
                    rows[1].x.saturating_add(left),
                    rows[1].y.saturating_add(2),
                    width.saturating_sub(left),
                    1,
                ),
                ClickAction::BatchFocus(BatchFocus::Parallel),
            ));
            let button_y = rows[1].y.saturating_add(3);
            clicks.push((
                Rect::new(rows[1].x, button_y, 14.min(width), 1),
                ClickAction::BatchStart,
            ));
            clicks.push((
                Rect::new(
                    rows[1].x.saturating_add(14.min(width)),
                    button_y,
                    16.min(width.saturating_sub(14)),
                    1,
                ),
                ClickAction::BatchCancel,
            ));
        }
        frame.render_widget(Paragraph::new(field_lines), rows[1]);

        let file_ratio = if batch.inputs.is_empty() {
            0.0
        } else {
            (batch.file_done as f64 / batch.inputs.len() as f64).clamp(0.0, 1.0)
        };
        let frame_ratio = if batch.frame_total == 0 {
            0.0
        } else {
            (batch.frame_done as f64 / batch.frame_total as f64).clamp(0.0, 1.0)
        };
        let bar_rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(1), Constraint::Length(1)])
            .split(rows[2]);
        frame.render_widget(
            Gauge::default().ratio(file_ratio).label(format!(
                " 文件 {}/{}",
                batch.file_done,
                batch.inputs.len()
            )),
            bar_rows[0],
        );
        let seconds = batch
            .frame_index
            .and_then(|index| batch.frame_started.get(&index))
            .map(|started| started.elapsed().as_secs_f64())
            .unwrap_or(0.0);
        let rate_hint = if batch.running && batch.frame_done > 0 && seconds >= 0.5 {
            format!("  ≈{:.1} 帧/秒", batch.frame_done as f64 / seconds)
        } else {
            String::new()
        };
        let file_label = batch
            .frame_index
            .map(|index| format!("文件 {} ", index + 1))
            .unwrap_or_default();
        frame.render_widget(
            Gauge::default().ratio(frame_ratio).label(format!(
                " {file_label}帧进度 {}/{}{rate_hint}",
                batch.frame_done, batch.frame_total
            )),
            bar_rows[1],
        );

        let log_height = rows[3].height as usize;
        let log_lines: Vec<Line> = batch
            .log
            .iter()
            .rev()
            .take(log_height)
            .rev()
            .map(|message| {
                let style = if message.starts_with("失败") {
                    Style::default().fg(ERROR_COLOR)
                } else {
                    Style::default()
                };
                Line::from(Span::styled(format!(" {message}"), style))
            })
            .collect();
        frame.render_widget(Paragraph::new(log_lines), rows[3]);
    }

    fn render_hardware(&self, frame: &mut Frame, area: Rect, text: &str) {
        let block = ratatui::widgets::Block::default()
            .title(" 硬件检测（Esc 返回） ")
            .borders(ratatui::widgets::Borders::ALL);
        frame.render_widget(
            Paragraph::new(text.to_string())
                .block(block)
                .wrap(Wrap { trim: false }),
            area,
        );
    }

    fn render_status(&self, frame: &mut Frame, area: Rect) {
        let style = if self.status_error {
            Style::default().fg(ERROR_COLOR)
        } else {
            Style::default().fg(STATUS_KIND)
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(format!(" {}", self.status), style)))
                .wrap(Wrap { trim: false }),
            area,
        );
    }

    fn render_footer(&self, frame: &mut Frame, area: Rect) {
        let hints = match self.screen {
            Screen::Main => {
                "Tab 切换字段 · F4 JSON · F5 预览 · F6 轨迹 · F7 导出 · F8 批量 · F9 检测 · ^S 保存 · ^L 加载 · ^Q 退出"
            }
            Screen::Export(_) => "Esc 取消导出 · Enter 返回（完成后）",
            Screen::Batch => "Tab 切换 · 路径 Enter 添加 · Delete 移除 · Esc 取消/返回",
            _ => "Esc 返回",
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(" {hints}"),
                Style::default().fg(HINT_COLOR),
            ))),
            area,
        );
    }
}

fn same_file(left: &Path, right: &Path) -> bool {
    let left = std::fs::canonicalize(left).unwrap_or_else(|_| left.to_path_buf());
    let right = std::fs::canonicalize(right).unwrap_or_else(|_| right.to_path_buf());
    left == right
}

/// 把预览帧按目标区域缩放成半块像素，拼成可渲染的多行文本。
///
/// 缩放发生在渲染时而非后台线程里：终端尺寸变化、帧与轨迹同时显示时，
/// 每块区域都能拿到与自己高度匹配的像素，不会再出现"区域只有 0~1 行、
/// 画面被整块裁掉"的情况。
fn preview_paragraph(frame: &PreviewFrame, area: Rect) -> Paragraph<'static> {
    let image = preview::half_blocks(frame, area.width, area.height);
    let mut lines = Vec::with_capacity(image.rows as usize);
    for row in 0..image.rows as usize {
        let mut spans = Vec::with_capacity(image.cols as usize);
        for col in 0..image.cols as usize {
            if let Some(cell) = image.cell(row, col) {
                spans.push(Span::styled("▀", Style::default().fg(cell.fg).bg(cell.bg)));
            }
        }
        lines.push(Line::from(spans));
    }
    Paragraph::new(lines)
}

fn hit_rect(rect: Rect, column: u16, row: u16) -> bool {
    column >= rect.x
        && column < rect.x.saturating_add(rect.width)
        && row >= rect.y
        && row < rect.y.saturating_add(rect.height)
}

fn field_index(field: Field) -> usize {
    form::FIELDS
        .iter()
        .position(|candidate| *candidate == field)
        .unwrap_or(0)
}
