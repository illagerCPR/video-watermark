// SPDX-License-Identifier: GPL-3.0-or-later
//! GUI（M7）：egui/eframe 主窗。
//!
//! 与 0.x PySide6 版对齐：左侧参数面板（视频文件、水印来源、文字/图片样式、
//! 模式与平铺/移动参数、时间范围、编码设置），右侧预览画布 + 进度 + 生成/
//! 批量按钮；ffmpeg 来源设置持久化到 `gui.json`；预览帧、轨迹示意、硬件检测。
//!
//! 状态与渲染分离：交互只改 [`GuiApp`] 状态，[`GuiApp::ui`] 负责画。
//! headless 测试用 `egui::Context::run` 驱动同一套 UI，不需要窗口。

use std::collections::HashMap;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use eframe::egui::{self, Color32, Context, RichText, Ui};

use vw_core::batch::{self, BatchParams, BatchSummary, Job};
use vw_core::compositor::WatermarkFilter;
use vw_core::config::WatermarkConfig;
use vw_core::encoder::{self, EncodeSettings, ProcessOptions, ProcessStats};
use vw_core::ffbin::{self, FfbinInfo};
use vw_core::hwaccel;
use vw_core::probe;
use vw_core::subproc::{self, CancelToken};

use super::file_dialog::{DialogMode, FilePicker};
use super::settings::{FF_AUTO, FF_CUSTOM, FF_INTERNAL, GuiSettings};
use crate::tui::form::{self, ExportParams, Field, FormState};

/// 预览类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewKind {
    Frame,
    Sketch,
}

/// 预览像素数据（纹理在渲染时按需创建）。
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub label: String,
}

/// 导出状态。
pub struct ExportGui {
    pub total: u64,
    pub done: u64,
    pub info: String,
    pub finished: Option<(bool, String)>,
    pub cancel: CancelToken,
    pub samples: VecDeque<(u64, Instant)>,
    pub cancel_requested: bool,
}

impl ExportGui {
    pub fn running(&self) -> bool {
        self.finished.is_none()
    }

    pub fn ratio(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            (self.done as f32 / self.total as f32).clamp(0.0, 1.0)
        }
    }

    fn rate_eta(&self) -> Option<(f64, f64)> {
        let (first_done, first_at) = *self.samples.front()?;
        let (last_done, last_at) = *self.samples.back()?;
        let seconds = last_at.duration_since(first_at).as_secs_f64();
        if seconds <= 0.05 || last_done <= first_done {
            return None;
        }
        let rate = (last_done - first_done) as f64 / seconds;
        Some((rate, (self.total.saturating_sub(last_done)) as f64 / rate))
    }
}

/// 批量状态。
pub struct BatchGui {
    /// 每个文件首次收到帧进度的时间（并行时多个文件交错上报）。
    frame_started: HashMap<usize, Instant>,
    frame_index: Option<usize>,
    pub inputs: Vec<PathBuf>,
    pub selected: usize,
    pub out_dir: String,
    pub format: usize,
    pub parallel: String,
    pub running: bool,
    pub file_done: u64,
    pub frame_done: u64,
    pub frame_total: u64,
    pub log: Vec<String>,
    pub summary: Option<BatchSummary>,
    pub cancel: Option<CancelToken>,
    pub cfg: WatermarkConfig,
    pub params: ExportParams,
    pub ffmpeg: PathBuf,
}

impl BatchGui {
    fn push_log(&mut self, message: impl Into<String>) {
        self.log.push(message.into());
        if self.log.len() > 2000 {
            self.log.drain(..self.log.len() - 2000);
        }
    }

    fn format_value(&self) -> &'static str {
        form::BATCH_FORMAT_CHOICES
            .get(self.format)
            .map(|(_, value)| *value)
            .unwrap_or("mp4")
    }
}

/// 后台任务消息。
pub enum Msg {
    PreviewReady {
        kind: PreviewKind,
        frame: vw_core::preview::PreviewFrame,
    },
    PreviewFailed(String),
    ExportProgress {
        done: u64,
        total: u64,
    },
    ExportDone(Result<ProcessStats, String>),
    HardwareReady(String),
    BatchFrame {
        index: usize,
        done: u64,
        total: u64,
    },
    BatchFile {
        message: String,
    },
    BatchDone(Result<BatchSummary, String>),
}

/// 文件选择用途。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickPurpose {
    Input,
    Output,
    Image,
    SettingsFfmpeg,
    BatchOutDir,
    BatchAddFile,
    BatchAddFolder,
}

struct PickerState {
    purpose: PickPurpose,
    picker: FilePicker,
}

/// GUI 应用。
pub struct GuiApp {
    pub form: FormState,
    pub ffmpeg: Result<FfbinInfo, String>,
    pub settings: GuiSettings,
    pub status: String,
    pub status_error: bool,
    pub info: String,
    pub preview: Option<PreviewImage>,
    pub preview_texture: Option<egui::TextureHandle>,
    pub export: Option<ExportGui>,
    pub batch: Option<BatchGui>,
    pub batch_open: bool,
    pub settings_open: bool,
    pub hw_text: Option<String>,
    pub hw_busy: bool,
    pub preview_busy: bool,
    pub last_size: Option<[f32; 2]>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    picker: Option<PickerState>,
}

impl GuiApp {
    /// 创建应用（headless 测试也走这里）。
    pub fn new(settings: GuiSettings) -> Self {
        let _ = settings.apply_ffmpeg_env();
        let (tx, rx) = unbounded();
        let ffmpeg = ffbin::resolve(None).map_err(|err| err.to_string());
        Self {
            form: FormState::new(),
            ffmpeg,
            settings,
            status: "就绪：选择输入视频后即可预览或生成".to_string(),
            status_error: false,
            info: "请选择输入视频".to_string(),
            preview: None,
            preview_texture: None,
            export: None,
            batch: None,
            batch_open: false,
            settings_open: false,
            hw_text: None,
            hw_busy: false,
            preview_busy: false,
            last_size: None,
            tx,
            rx,
            picker: None,
        }
    }

    /// eframe 入口：安装中文字体后创建应用。
    pub fn new_with_ctx(cc: &eframe::CreationContext<'_>, settings: GuiSettings) -> Self {
        super::install_chinese_font(&cc.egui_ctx);
        Self::new(settings)
    }

    fn ffmpeg_path(&self) -> Result<&Path, String> {
        match &self.ffmpeg {
            Ok(info) => Ok(&info.exe),
            Err(err) => Err(format!("ffmpeg 不可用：{err}")),
        }
    }

    fn ok_status(&mut self, message: impl Into<String>) {
        self.status = message.into();
        self.status_error = false;
    }

    fn error_status(&mut self, message: impl Into<String>) {
        self.status = message.into();
        self.status_error = true;
    }

    fn refresh_ffmpeg(&mut self) {
        self.ffmpeg = ffbin::resolve(None).map_err(|err| err.to_string());
    }

    /// 主循环每帧调用：应用后台消息。
    pub fn pump(&mut self) {
        while let Ok(message) = self.rx.try_recv() {
            self.apply(message);
        }
    }

    fn apply(&mut self, message: Msg) {
        match message {
            Msg::PreviewReady { kind, frame } => {
                self.preview_busy = false;
                self.preview = Some(PreviewImage {
                    width: frame.width,
                    height: frame.height,
                    rgba: frame.rgba,
                    label: match kind {
                        PreviewKind::Frame => "视频帧预览（含水印）".to_string(),
                        PreviewKind::Sketch => "移动轨迹示意".to_string(),
                    },
                });
                self.preview_texture = None;
                self.ok_status("预览已生成");
            }
            Msg::PreviewFailed(message) => {
                self.preview_busy = false;
                self.error_status(message);
            }
            Msg::ExportProgress { done, total } => {
                if let Some(export) = self.export.as_mut() {
                    export.done = done;
                    if total > 0 {
                        export.total = total;
                    }
                    let now = Instant::now();
                    export.samples.push_back((done, now));
                    while export
                        .samples
                        .front()
                        .is_some_and(|(_, at)| now.duration_since(*at).as_secs_f64() > 2.0)
                    {
                        export.samples.pop_front();
                    }
                }
            }
            Msg::ExportDone(result) => {
                let (ok, message) = match result {
                    Ok(stats) => (
                        true,
                        format!(
                            "生成完成：{}×{}，共 {} 帧，{:.1} 帧/秒，编码器 {}",
                            stats.width,
                            stats.height,
                            stats.frames,
                            stats.processing_fps(),
                            stats.codec
                        ),
                    ),
                    Err(err) => (false, err),
                };
                if let Some(export) = self.export.as_mut() {
                    export.finished = Some((ok, message.clone()));
                    export.done = export.total;
                }
                self.status = message;
                self.status_error = !ok;
            }
            Msg::HardwareReady(text) => {
                self.hw_busy = false;
                self.hw_text = Some(text);
                self.ok_status("硬件检测完成");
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
            Msg::BatchFile { message } => {
                if let Some(batch) = self.batch.as_mut() {
                    batch.file_done += 1;
                    batch.push_log(message);
                }
            }
            Msg::BatchDone(result) => {
                if let Some(batch) = self.batch.as_mut() {
                    batch.running = false;
                    batch.cancel = None;
                    match result {
                        Ok(summary) => {
                            batch.summary = Some(summary);
                            let mut message =
                                format!("批量结束：成功 {}，失败 {}", summary.ok, summary.fail);
                            if summary.cancelled {
                                message.push_str("（已取消）");
                            }
                            batch.push_log(message.clone());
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

    // ------------------------------------------------------------------
    // 预览
    // ------------------------------------------------------------------

    pub fn start_preview(&mut self, kind: PreviewKind) {
        let input = self.form.text_value(Field::InputPath).trim().to_string();
        if input.is_empty() || !Path::new(&input).is_file() {
            self.error_status("请先选择输入视频");
            return;
        }
        if self.preview_busy {
            return;
        }
        let cfg = match self.form.collect_config() {
            Ok(cfg) => cfg,
            Err(err) => {
                self.error_status(err.0);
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
        let time = self
            .form
            .text_value(Field::PreviewTime)
            .trim()
            .parse::<f64>()
            .unwrap_or(0.0)
            .max(0.0);
        let path = PathBuf::from(input);
        let tx = self.tx.clone();
        self.preview_busy = true;
        self.ok_status("生成预览中…");
        thread::spawn(move || {
            let result = if kind == PreviewKind::Frame {
                vw_core::preview::render_preview_frame(&ffmpeg, &path, &cfg, time, 1280)
            } else {
                match probe::probe(&ffmpeg, &path) {
                    Ok(meta) => vw_core::preview::sketch_trajectory(
                        &cfg,
                        meta.width.max(320),
                        meta.height.max(180),
                        64,
                    ),
                    Err(err) => {
                        let _ = tx.send(Msg::PreviewFailed(format!("读取视频信息失败：{err}")));
                        return;
                    }
                }
            };
            match result {
                Ok(frame) => {
                    let _ = tx.send(Msg::PreviewReady { kind, frame });
                }
                Err(err) => {
                    let _ = tx.send(Msg::PreviewFailed(format!("预览失败：{err}")));
                }
            }
        });
    }

    // ------------------------------------------------------------------
    // 导出
    // ------------------------------------------------------------------

    pub fn start_export(&mut self) {
        if self.export.as_ref().is_some_and(ExportGui::running) {
            self.error_status("正在生成中，请稍候");
            return;
        }
        let ffmpeg = match self.ffmpeg_path() {
            Ok(path) => path.to_path_buf(),
            Err(err) => {
                self.error_status(err);
                return;
            }
        };
        let input = self.form.text_value(Field::InputPath).trim().to_string();
        if input.is_empty() || !Path::new(&input).is_file() {
            self.error_status("请先选择输入视频");
            return;
        }
        let input_path = PathBuf::from(&input);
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
                .with_file_name(format!("{stem}_水印.mp4"))
                .display()
                .to_string();
            self.form.set_text(Field::OutputPath, &output);
        }
        let output_path = PathBuf::from(&output);
        if same_file(&input_path, &output_path) {
            self.error_status("输出文件不能与输入相同");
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
            "硬件优先（失败自动回退）"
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
        let cancel = CancelToken::new();
        self.export = Some(ExportGui {
            total: meta.frames,
            done: 0,
            info: format!("编码器 {codec} · 解码 {decode} · {out_w}×{out_h}"),
            finished: None,
            cancel: cancel.clone(),
            samples: VecDeque::new(),
            cancel_requested: false,
        });
        if let Some(dir) = output_path.parent() {
            self.settings.last_output_dir = dir.display().to_string();
            self.settings.save();
        }
        let tx = self.tx.clone();
        thread::spawn(move || {
            let progress_tx = tx.clone();
            let mut last = Instant::now() - Duration::from_secs(1);
            let progress = Box::new(move |done: u64, total: u64| {
                if last.elapsed() >= Duration::from_millis(80) {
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
            let _ = tx.send(Msg::ExportDone(result));
        });
        self.ok_status("开始生成视频…");
    }

    pub fn cancel_export(&mut self) {
        if let Some(export) = self.export.as_mut() {
            export.cancel.cancel();
            export.cancel_requested = true;
        }
        self.ok_status("正在取消…");
    }

    // ------------------------------------------------------------------
    // 硬件检测
    // ------------------------------------------------------------------

    pub fn detect_hardware(&mut self) {
        if self.hw_busy {
            return;
        }
        let ffmpeg = match self.ffmpeg_path() {
            Ok(path) => path.to_path_buf(),
            Err(err) => {
                self.error_status(err);
                return;
            }
        };
        self.hw_busy = true;
        self.ok_status("检测中…（需数秒）");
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
        self.batch = Some(BatchGui {
            inputs: Vec::new(),
            selected: 0,
            out_dir: String::new(),
            format: 0,
            parallel: "0".to_string(),
            running: false,
            file_done: 0,
            frame_done: 0,
            frame_total: 0,
            frame_started: HashMap::new(),
            frame_index: None,
            log: Vec::new(),
            summary: None,
            cancel: None,
            cfg,
            params,
            ffmpeg,
        });
        self.batch_open = true;
        self.ok_status("批量处理（使用当前水印与编码设置）");
    }

    pub fn batch_add_paths_many(&mut self, paths: Vec<PathBuf>) {
        if self.batch.is_none() {
            self.open_batch();
        }
        let Some(batch) = self.batch.as_mut() else {
            return;
        };
        let mut added = 0;
        for path in paths {
            let found = batch::scan_videos(&path);
            added += found.len();
            batch.inputs.extend(found);
        }
        batch.push_log(format!(
            "已添加 {added} 个文件（共 {}）",
            batch.inputs.len()
        ));
    }

    pub fn batch_start(&mut self) {
        let Some(batch) = self.batch.as_mut() else {
            return;
        };
        if batch.running {
            return;
        }
        if batch.inputs.is_empty() {
            batch.push_log("请先添加待处理的视频");
            return;
        }
        let out_dir = if batch.out_dir.trim().is_empty() {
            batch
                .inputs
                .first()
                .and_then(|path| path.parent().map(|parent| parent.join("水印输出")))
                .unwrap_or_else(|| PathBuf::from("水印输出"))
        } else {
            PathBuf::from(batch.out_dir.trim())
        };
        if let Err(err) = std::fs::create_dir_all(&out_dir) {
            batch.push_log(format!("创建输出目录失败：{err}"));
            return;
        }
        let parallel = batch.parallel.trim().parse::<usize>().unwrap_or(0);
        if parallel > batch::MAX_PARALLEL {
            batch.push_log(format!("「并行数」需在 0~{}", batch::MAX_PARALLEL));
            return;
        }
        let jobs: Vec<Job> = batch::plan_jobs(&batch.inputs, &out_dir, batch.format_value());
        let total = jobs.len();
        let token = CancelToken::new();
        let cfg = batch.cfg.clone();
        let params = batch.params.clone();
        let batch_params = BatchParams {
            ffmpeg: batch.ffmpeg.clone(),
            crf: params.crf,
            preset: params.preset,
            scale: params.scale,
            hw_encoder: params.hw_encoder,
            hw_codec: params.hw_codec,
            hw_decode: params.hw_decode,
            threads: None,
        };
        batch.running = true;
        batch.cancel = Some(token.clone());
        batch.file_done = 0;
        batch.frame_done = 0;
        batch.frame_total = 0;
        batch.frame_started.clear();
        batch.frame_index = None;
        batch.summary = None;
        batch.push_log(format!(
            "开始处理 {total} 个文件…（并行 {parallel}）→ {}",
            out_dir.display()
        ));
        self.settings.last_batch_dir = out_dir.display().to_string();
        self.settings.save();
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
                        message: finished.message(),
                    });
                },
            );
            let _ = tx.send(Msg::BatchDone(Ok(summary)));
        });
        self.ok_status(format!("开始批量处理 {total} 个文件"));
    }

    pub fn batch_cancel(&mut self) {
        if let Some(batch) = self.batch.as_mut() {
            if let Some(cancel) = &batch.cancel {
                cancel.cancel();
            }
            batch.push_log("正在取消…");
        }
        self.ok_status("正在取消批量处理…");
    }

    // ------------------------------------------------------------------
    // 设置 / 文件选择 / 视频信息
    // ------------------------------------------------------------------

    pub fn save_settings(&mut self) {
        self.settings.save();
        self.ok_status("设置已保存");
    }

    fn apply_ffmpeg_setting(&mut self) {
        match self.settings.apply_ffmpeg_env() {
            Ok(()) => {
                self.refresh_ffmpeg();
                match &self.ffmpeg {
                    Ok(info) => self.ok_status(format!(
                        "ffmpeg：{}（{}）",
                        info.exe.display(),
                        info.source.label()
                    )),
                    Err(err) => self.error_status(format!("ffmpeg 解析失败：{err}")),
                }
            }
            Err(err) => self.error_status(err),
        }
    }

    /// 打开文件选择（Windows 原生对话框，其它平台内置浏览器）。
    fn pick_start(&self, field: Field, fallback: Option<PathBuf>) -> String {
        let value = self.form.text_value(field).trim().to_string();
        if !value.is_empty() {
            value
        } else {
            fallback
                .map(|path| path.display().to_string())
                .unwrap_or_default()
        }
    }

    pub fn browse(&mut self, purpose: PickPurpose) {
        let output_fallback = self.settings.output_dir();
        let batch_fallback = self.settings.batch_dir();
        let (title, mode, start, filter) = match purpose {
            PickPurpose::Input => (
                "选择输入视频",
                DialogMode::OpenFile,
                self.pick_start(Field::InputPath, output_fallback.clone()),
                vec!["mp4", "mov", "avi", "mkv", "webm", "flv"],
            ),
            PickPurpose::Output => (
                "选择输出视频",
                DialogMode::SaveFile,
                self.pick_start(Field::OutputPath, output_fallback.clone()),
                vec!["mp4"],
            ),
            PickPurpose::Image => (
                "选择图片水印",
                DialogMode::OpenFile,
                self.form.text_value(Field::ImagePath).to_string(),
                vec!["png", "jpg", "jpeg", "webp", "bmp"],
            ),
            PickPurpose::SettingsFfmpeg => (
                "选择 ffmpeg 可执行文件",
                DialogMode::OpenFile,
                self.settings.ffmpeg_path.clone(),
                vec![],
            ),
            PickPurpose::BatchOutDir => (
                "选择批量输出目录",
                DialogMode::Folder,
                self.batch
                    .as_ref()
                    .map(|batch| batch.out_dir.clone())
                    .filter(|value| !value.trim().is_empty())
                    .unwrap_or_else(|| {
                        batch_fallback
                            .as_ref()
                            .map(|path| path.display().to_string())
                            .unwrap_or_default()
                    }),
                vec![],
            ),
            PickPurpose::BatchAddFile => (
                "添加视频文件",
                DialogMode::OpenFile,
                batch_fallback
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_default(),
                vec!["mp4", "mov", "avi", "mkv", "webm", "flv"],
            ),
            PickPurpose::BatchAddFolder => (
                "添加视频目录",
                DialogMode::Folder,
                batch_fallback
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_default(),
                vec![],
            ),
        };
        let start_path = if start.is_empty() {
            None
        } else {
            Some(PathBuf::from(start))
        };
        let start_path = start_path.as_deref();

        #[cfg(all(windows, not(test)))]
        {
            let extensions: Vec<&str> = filter.clone();
            if let Some(path) =
                super::file_dialog::native_dialog(title, mode, start_path, "文件", &extensions)
            {
                self.apply_picked(purpose, path);
                return;
            }
        }

        let picker = FilePicker::new(title, mode, start_path, &filter);
        self.picker = Some(PickerState { purpose, picker });
    }

    /// 外部选中路径后回填（原生对话框 / 内置浏览器共用）。
    pub fn apply_picked(&mut self, purpose: PickPurpose, path: PathBuf) {
        match purpose {
            PickPurpose::Input => {
                self.form
                    .set_text(Field::InputPath, path.display().to_string());
                self.refresh_info();
                if self.form.text_value(Field::OutputPath).trim().is_empty() {
                    let stem = path
                        .file_stem()
                        .map(|stem| stem.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "output".to_string());
                    let output = path.with_file_name(format!("{stem}_水印.mp4"));
                    self.form
                        .set_text(Field::OutputPath, output.display().to_string());
                }
                if let Some(parent) = path.parent() {
                    self.settings.last_output_dir = parent.display().to_string();
                }
            }
            PickPurpose::Output => {
                self.form
                    .set_text(Field::OutputPath, path.display().to_string());
            }
            PickPurpose::Image => {
                self.form
                    .set_text(Field::ImagePath, path.display().to_string());
                self.form.set_text(Field::Kind, "image");
            }
            PickPurpose::SettingsFfmpeg => {
                self.settings.ffmpeg_mode = FF_CUSTOM.to_string();
                self.settings.ffmpeg_path = path.display().to_string();
                self.apply_ffmpeg_setting();
            }
            PickPurpose::BatchOutDir => {
                if let Some(batch) = self.batch.as_mut() {
                    batch.out_dir = path.display().to_string();
                }
            }
            PickPurpose::BatchAddFile | PickPurpose::BatchAddFolder => {
                self.batch_add_paths_many(vec![path]);
            }
        }
    }

    /// 读取输入视频信息。
    pub fn refresh_info(&mut self) {
        let input = self.form.text_value(Field::InputPath).trim().to_string();
        if input.is_empty() || !Path::new(&input).is_file() {
            self.info = "请选择输入视频".to_string();
            return;
        }
        let Ok(ffmpeg) = self.ffmpeg_path().map(Path::to_path_buf) else {
            self.error_status("ffmpeg 不可用");
            return;
        };
        match probe::probe(&ffmpeg, Path::new(&input)) {
            Ok(meta) => {
                self.info = format!(
                    "{}  ·  {}×{}  ·  {:.2} fps  ·  时长约 {:.1}s",
                    Path::new(&input)
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| input.clone()),
                    meta.width,
                    meta.height,
                    meta.fps,
                    meta.duration_sec
                );
                self.ok_status("已读取视频信息");
            }
            Err(err) => {
                self.info = format!("无法读取视频：{err}");
                self.error_status(format!("无法读取视频：{err}"));
            }
        }
    }

    /// 在文件管理器中打开路径（Windows 资源管理器 / Linux xdg-open）。
    pub fn open_location(path: &str) {
        let path = Path::new(path.trim().trim_matches('"'));
        let folder = if path.is_dir() {
            Some(path.to_path_buf())
        } else {
            path.parent().map(Path::to_path_buf)
        };
        let Some(folder) = folder else {
            return;
        };
        let program = if cfg!(windows) {
            "explorer"
        } else {
            "xdg-open"
        };
        let mut command = subproc::command(program);
        command.arg(folder);
        let _ = command.spawn();
    }

    // ------------------------------------------------------------------
    // 渲染
    // ------------------------------------------------------------------

    /// 绘制整个界面（headless 测试也直接调用）。
    pub fn ui(&mut self, ctx: &Context) {
        self.top_panel(ctx);
        self.status_panel(ctx);
        self.params_panel(ctx);
        self.preview_panel(ctx);
        if self.batch_open {
            self.batch_window(ctx);
        }
        if self.settings_open {
            self.settings_window(ctx);
        }
        if self.picker_active() {
            self.picker_window(ctx);
        }
        self.last_size = Some([ctx.screen_rect().width(), ctx.screen_rect().height()]);
    }

    fn top_panel(&mut self, ctx: &Context) {
        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("视频水印工具");
                ui.label(RichText::new(format!("v{}", vw_core::VERSION)).weak());
                ui.separator();
                match &self.ffmpeg {
                    Ok(info) => {
                        ui.label(
                            RichText::new(format!(
                                "ffmpeg: {} [{}]",
                                info.exe.display(),
                                info.source.label()
                            ))
                            .small(),
                        );
                    }
                    Err(err) => {
                        ui.label(
                            RichText::new(format!("ffmpeg 不可用：{err}")).color(Color32::RED),
                        );
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("设置").clicked() {
                        self.settings_open = !self.settings_open;
                    }
                    if ui.button("检测硬件").clicked() {
                        self.detect_hardware();
                    }
                    if self.hw_busy {
                        ui.spinner();
                    }
                });
            });
        });
    }

    fn status_panel(&mut self, ctx: &Context) {
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            let color = if self.status_error {
                Color32::from_rgb(220, 80, 80)
            } else {
                ui.visuals().weak_text_color()
            };
            ui.label(RichText::new(&self.status).color(color));
        });
    }

    fn params_panel(&mut self, ctx: &Context) {
        egui::SidePanel::left("params")
            .resizable(true)
            .default_width(470.0)
            .width_range(360.0..=640.0)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    self.video_section(ui);
                    self.source_section(ui);
                    self.text_style_section(ui);
                    self.image_style_section(ui);
                    self.mode_section(ui);
                    self.time_section(ui);
                    self.encode_section(ui);
                });
            });
    }

    fn video_section(&mut self, ui: &mut Ui) {
        ui.add_space(4.0);
        ui.strong("视频文件");
        egui::Grid::new("video_grid")
            .num_columns(3)
            .spacing([6.0, 6.0])
            .show(ui, |ui| {
                ui.label("输入视频");
                self.text_edit(ui, Field::InputPath, 250.0);
                ui.horizontal(|ui| {
                    if ui.button("浏览…").clicked() {
                        self.browse(PickPurpose::Input);
                    }
                });
                ui.end_row();

                ui.label("输出视频");
                self.text_edit(ui, Field::OutputPath, 250.0);
                ui.horizontal(|ui| {
                    if ui.button("浏览…").clicked() {
                        self.browse(PickPurpose::Output);
                    }
                    if ui.small_button("打开位置").clicked() {
                        let path = self.form.text_value(Field::OutputPath).to_string();
                        Self::open_location(&path);
                    }
                });
                ui.end_row();
            });
        ui.label(RichText::new(&self.info).weak());
        if ui.small_button("重新读取视频信息").clicked() {
            self.refresh_info();
        }
    }

    fn source_section(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        ui.strong("水印来源");
        egui::Grid::new("source_grid")
            .num_columns(2)
            .spacing([6.0, 6.0])
            .show(ui, |ui| {
                ui.label("来源");
                self.combo(ui, Field::Kind);
                ui.end_row();
                if self.form.select_value(Field::Kind) == "text" {
                    ui.label("文字内容");
                    self.text_edit_multiline(ui, Field::Text, 300.0);
                    ui.end_row();
                } else {
                    ui.label("图片路径");
                    ui.horizontal(|ui| {
                        self.text_edit(ui, Field::ImagePath, 210.0);
                        if ui.button("浏览…").clicked() {
                            self.browse(PickPurpose::Image);
                        }
                    });
                    ui.end_row();
                }
            });
    }

    fn text_style_section(&mut self, ui: &mut Ui) {
        if self.form.select_value(Field::Kind) != "text" {
            return;
        }
        ui.add_space(6.0);
        egui::CollapsingHeader::new("文字样式")
            .default_open(true)
            .show(ui, |ui| {
                egui::Grid::new("text_style_grid")
                    .num_columns(2)
                    .spacing([6.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("字体");
                        self.text_edit(ui, Field::FontName, 240.0);
                        ui.end_row();
                        ui.label("字号");
                        self.number_edit(ui, Field::FontSize, 1.0..=500.0, 0);
                        ui.end_row();
                        ui.label("文字颜色");
                        self.color_edit(ui, Field::TextColor);
                        ui.end_row();
                        ui.label("不透明度");
                        self.slider(ui, Field::TextOpacity, 0..=255);
                        ui.end_row();
                        ui.label("描边宽度");
                        self.number_edit(ui, Field::StrokeWidth, 0.0..=100.0, 0);
                        ui.end_row();
                        ui.label("描边颜色");
                        self.color_edit(ui, Field::StrokeColor);
                        ui.end_row();
                    });
            });
    }

    fn image_style_section(&mut self, ui: &mut Ui) {
        if self.form.select_value(Field::Kind) != "image" {
            return;
        }
        ui.add_space(6.0);
        egui::CollapsingHeader::new("图片样式")
            .default_open(true)
            .show(ui, |ui| {
                egui::Grid::new("image_style_grid")
                    .num_columns(2)
                    .spacing([6.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("图片缩放");
                        self.number_edit(ui, Field::ImgScale, 0.01..=10.0, 2);
                        ui.end_row();
                        ui.label("不透明度");
                        self.slider(ui, Field::ImgOpacity, 0..=255);
                        ui.end_row();
                        ui.label("圆角");
                        self.number_edit(ui, Field::ImgRadius, 0.0..=500.0, 0);
                        ui.end_row();
                    });
            });
    }

    fn mode_section(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        ui.strong("模式");
        egui::Grid::new("mode_grid")
            .num_columns(2)
            .spacing([6.0, 6.0])
            .show(ui, |ui| {
                ui.label("模式");
                self.combo(ui, Field::Mode);
                ui.end_row();
            });
        let motion = self.form.select_value(Field::Mode) == "motion";
        let title = if motion {
            "移动参数"
        } else {
            "平铺参数"
        };
        egui::CollapsingHeader::new(title)
            .default_open(true)
            .show(ui, |ui| {
                egui::Grid::new("mode_params_grid")
                    .num_columns(2)
                    .spacing([6.0, 6.0])
                    .show(ui, |ui| {
                        if motion {
                            ui.label("轨迹");
                            self.combo(ui, Field::Trajectory);
                            ui.end_row();
                            ui.label("速度");
                            self.number_edit(ui, Field::Speed, 0.01..=20.0, 2);
                            ui.end_row();
                            ui.label("移动幅度");
                            self.number_edit(ui, Field::MotionScale, 0.01..=10.0, 2);
                            ui.end_row();
                            ui.label("移动不透明度");
                            self.slider(ui, Field::MotionOpacity, 0..=255);
                            ui.end_row();
                            ui.label("自转");
                            self.checkbox(ui, Field::MotionRotate);
                            ui.end_row();
                        } else {
                            ui.label("角度(°)");
                            self.number_edit(ui, Field::Angle, -180.0..=180.0, 1);
                            ui.end_row();
                            ui.label("水平间距");
                            self.number_edit(ui, Field::TileDx, 1.0..=4000.0, 0);
                            ui.end_row();
                            ui.label("垂直间距");
                            self.number_edit(ui, Field::TileDy, 1.0..=4000.0, 0);
                            ui.end_row();
                            ui.label("水平偏移");
                            self.number_edit(ui, Field::OffsetX, -4000.0..=4000.0, 0);
                            ui.end_row();
                            ui.label("垂直偏移");
                            self.number_edit(ui, Field::OffsetY, -4000.0..=4000.0, 0);
                            ui.end_row();
                        }
                    });
            });
    }

    fn time_section(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        egui::CollapsingHeader::new("出现时间范围（秒）")
            .default_open(false)
            .show(ui, |ui| {
                egui::Grid::new("time_grid")
                    .num_columns(2)
                    .spacing([6.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("开始秒");
                        self.number_edit(ui, Field::StartSec, 0.0..=36000.0, 1);
                        ui.end_row();
                        ui.label("结束秒（空 = 到结尾）");
                        self.text_edit(ui, Field::EndSec, 120.0);
                        ui.end_row();
                    });
            });
    }

    fn encode_section(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        egui::CollapsingHeader::new("输出与编码")
            .default_open(true)
            .show(ui, |ui| {
                egui::Grid::new("encode_grid")
                    .num_columns(2)
                    .spacing([6.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("质量 CRF");
                        self.slider(ui, Field::Crf, 0..=51);
                        ui.end_row();
                        ui.label("编码预设");
                        self.combo(ui, Field::Preset);
                        ui.end_row();
                        ui.label("分辨率缩放");
                        self.number_edit(ui, Field::Scale, 0.1..=10.0, 2);
                        ui.end_row();
                        ui.label("硬件编码");
                        self.combo(ui, Field::HwEncoder);
                        ui.end_row();
                        ui.label("视频编码");
                        self.combo(ui, Field::HwCodec);
                        ui.end_row();
                        ui.label("硬件解码");
                        self.checkbox(ui, Field::HwDecode);
                        ui.end_row();
                        ui.label("帧流水线并行");
                        self.number_edit(ui, Field::Parallel, 0.0..=64.0, 0);
                        ui.end_row();
                        ui.label("预览时间(s)");
                        self.number_edit(ui, Field::PreviewTime, 0.0..=36000.0, 1);
                        ui.end_row();
                    });
            });
    }

    fn preview_panel(&mut self, ctx: &Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                if ui.button("预览帧").clicked() {
                    self.start_preview(PreviewKind::Frame);
                }
                if ui.button("轨迹示意").clicked() {
                    self.start_preview(PreviewKind::Sketch);
                }
                if self.preview_busy {
                    ui.spinner();
                    ui.label("生成中…");
                }
            });
            ui.separator();

            let available = ui.available_size();
            let preview_area = egui::vec2(available.x.max(64.0), (available.y - 130.0).max(160.0));
            egui::Frame::new()
                .fill(Color32::from_rgb(24, 24, 28))
                .inner_margin(6.0)
                .show(ui, |ui| {
                    ui.set_min_size(preview_area);
                    // 限制预览框高度：否则占位文本会撑满整个中央面板，把下面的
                    // 导出/批量按钮挤出可视区（没有预览时按钮"消失"）。
                    ui.set_max_size(preview_area);
                    if let Some(preview) = &self.preview {
                        let w = preview.width.max(1) as f32;
                        let h = preview.height.max(1) as f32;
                        if self.preview_texture.is_none() {
                            let image = egui::ColorImage::from_rgba_unmultiplied(
                                [preview.width as usize, preview.height as usize],
                                &preview.rgba,
                            );
                            self.preview_texture = Some(ctx.load_texture(
                                "preview",
                                image,
                                egui::TextureOptions::LINEAR,
                            ));
                        }
                        if let Some(texture) = &self.preview_texture {
                            let scale = (preview_area.x / w).min(preview_area.y / h).min(2.0);
                            let size = egui::vec2(w * scale, h * scale);
                            ui.vertical_centered(|ui| {
                                ui.label(RichText::new(&preview.label).weak());
                                ui.add(egui::Image::new((texture.id(), size)));
                            });
                        }
                    } else {
                        ui.centered_and_justified(|ui| {
                            ui.label("（预览区：选择输入视频后点击「预览帧」或「轨迹示意」）");
                        });
                    }
                });

            ui.add_space(6.0);
            self.export_ui(ui);
        });
    }

    fn export_ui(&mut self, ui: &mut Ui) {
        let running = self.export.as_ref().is_some_and(ExportGui::running);
        if let Some(export) = &self.export {
            let ratio = export.ratio();
            let text = if let Some((_, message)) = &export.finished {
                message.clone()
            } else if export.cancel_requested {
                "正在取消…".to_string()
            } else {
                let mut text = format!(
                    "{}  ·  第 {}/{} 帧（{:.0}%）",
                    export.info,
                    export.done,
                    export.total,
                    ratio * 100.0
                );
                if let Some((rate, eta)) = export.rate_eta() {
                    text.push_str(&format!("  ·  ≈{rate:.1} 帧/秒  剩余约 {}s", eta as u64));
                }
                text
            };
            ui.add(egui::ProgressBar::new(ratio).text(text));
        }
        ui.horizontal(|ui| {
            let label = if running {
                "生成中…"
            } else {
                "生成视频"
            };
            if ui
                .add_enabled(
                    !running,
                    egui::Button::new(label).min_size(egui::vec2(140.0, 34.0)),
                )
                .clicked()
            {
                self.start_export();
            }
            if ui.add_enabled(running, egui::Button::new("取消")).clicked() {
                self.cancel_export();
            }
            if ui
                .add(egui::Button::new("批量处理…").min_size(egui::vec2(120.0, 34.0)))
                .clicked()
            {
                self.open_batch();
            }
        });
    }

    fn batch_window(&mut self, ctx: &Context) {
        let Some(mut batch) = self.batch.take() else {
            self.batch_open = false;
            return;
        };
        let mut open = self.batch_open;
        let mut browse: Option<PickPurpose> = None;
        let mut start = false;
        let mut cancel = false;
        egui::Window::new("批量处理")
            .open(&mut open)
            .default_size([720.0, 560.0])
            .resizable(true)
            .show(ctx, |ui| {
                ui.label("使用打开批量窗口时的水印与编码设置；输出命名「原名_水印.扩展名」。");
                ui.horizontal(|ui| {
                    if ui.button("添加文件…").clicked() {
                        browse = Some(PickPurpose::BatchAddFile);
                    }
                    if ui.button("添加目录…").clicked() {
                        browse = Some(PickPurpose::BatchAddFolder);
                    }
                    if ui.button("移除选中").clicked() && !batch.inputs.is_empty() {
                        let index = batch.selected.min(batch.inputs.len() - 1);
                        batch.inputs.remove(index);
                        batch.selected = index.min(batch.inputs.len().saturating_sub(1));
                    }
                    if ui.button("清空").clicked() {
                        batch.inputs.clear();
                        batch.selected = 0;
                    }
                });
                egui::ScrollArea::vertical()
                    .max_height(150.0)
                    .id_salt("batch_list")
                    .show(ui, |ui| {
                        for (index, path) in batch.inputs.iter().enumerate() {
                            if ui
                                .selectable_label(
                                    index == batch.selected,
                                    path.display().to_string(),
                                )
                                .clicked()
                            {
                                batch.selected = index;
                            }
                        }
                    });
                egui::Grid::new("batch_grid")
                    .num_columns(2)
                    .spacing([6.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("输出目录");
                        ui.horizontal(|ui| {
                            ui.text_edit_singleline(&mut batch.out_dir);
                            if ui.button("浏览…").clicked() {
                                browse = Some(PickPurpose::BatchOutDir);
                            }
                        });
                        ui.end_row();
                        ui.label("输出格式");
                        egui::ComboBox::from_id_salt("batch_format")
                            .selected_text(form::BATCH_FORMAT_CHOICES[batch.format].0)
                            .show_ui(ui, |ui| {
                                for (index, (label, _)) in
                                    form::BATCH_FORMAT_CHOICES.iter().enumerate()
                                {
                                    if ui.selectable_label(batch.format == index, *label).clicked()
                                    {
                                        batch.format = index;
                                    }
                                }
                            });
                        ui.end_row();
                        ui.label("并行数（0=自动）");
                        ui.text_edit_singleline(&mut batch.parallel);
                        ui.end_row();
                    });
                ui.horizontal(|ui| {
                    let label = if batch.running {
                        "处理中…"
                    } else {
                        "开始批量处理"
                    };
                    if ui
                        .add_enabled(!batch.running, egui::Button::new(label))
                        .clicked()
                    {
                        start = true;
                    }
                    if ui
                        .add_enabled(batch.running, egui::Button::new("取消"))
                        .clicked()
                    {
                        cancel = true;
                    }
                    ui.label(format!("文件 {}/{}", batch.file_done, batch.inputs.len()));
                });
                let file_ratio = if batch.inputs.is_empty() {
                    0.0
                } else {
                    (batch.file_done as f32 / batch.inputs.len() as f32).clamp(0.0, 1.0)
                };
                let frame_ratio = if batch.frame_total == 0 {
                    0.0
                } else {
                    (batch.frame_done as f32 / batch.frame_total as f32).clamp(0.0, 1.0)
                };
                ui.add(egui::ProgressBar::new(file_ratio).text(format!(
                    "文件 {}/{}",
                    batch.file_done,
                    batch.inputs.len()
                )));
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
                ui.add(egui::ProgressBar::new(frame_ratio).text(format!(
                    "{file_label}帧进度 {}/{}{rate_hint}",
                    batch.frame_done, batch.frame_total
                )));
                egui::ScrollArea::vertical()
                    .max_height(150.0)
                    .stick_to_bottom(true)
                    .id_salt("batch_log")
                    .show(ui, |ui| {
                        for message in &batch.log {
                            let color = if message.starts_with("失败") {
                                Color32::from_rgb(220, 80, 80)
                            } else {
                                ui.visuals().text_color()
                            };
                            ui.label(RichText::new(message).color(color));
                        }
                    });
            });
        self.batch_open = open;
        self.batch = Some(batch);
        if let Some(purpose) = browse {
            self.browse(purpose);
        }
        if start {
            self.batch_start();
        }
        if cancel {
            self.batch_cancel();
        }
    }

    fn settings_window(&mut self, ctx: &Context) {
        let mut open = self.settings_open;
        let mut settings = self.settings.clone();
        let mut browse = false;
        let mut save = false;
        egui::Window::new("设置")
            .open(&mut open)
            .default_width(560.0)
            .resizable(true)
            .show(ctx, |ui| {
                ui.strong("ffmpeg 来源");
                ui.label(
                    RichText::new("修改后立即重新解析；内置二进制随程序分发，无需外部依赖。")
                        .weak(),
                );
                ui.radio_value(
                    &mut settings.ffmpeg_mode,
                    FF_AUTO.to_string(),
                    "自动（内置优先）",
                );
                ui.radio_value(
                    &mut settings.ffmpeg_mode,
                    FF_INTERNAL.to_string(),
                    "强制内置",
                );
                ui.radio_value(
                    &mut settings.ffmpeg_mode,
                    FF_CUSTOM.to_string(),
                    "自定义路径",
                );
                if settings.ffmpeg_mode == FF_CUSTOM {
                    ui.horizontal(|ui| {
                        ui.text_edit_singleline(&mut settings.ffmpeg_path);
                        if ui.button("浏览…").clicked() {
                            browse = true;
                        }
                    });
                }
                match &self.ffmpeg {
                    Ok(info) => {
                        ui.label(format!(
                            "当前：{}（{}）",
                            info.exe.display(),
                            info.source.label()
                        ));
                    }
                    Err(err) => {
                        ui.label(RichText::new(format!("当前不可用：{err}")).color(Color32::RED));
                    }
                }
                ui.separator();
                if ui.button("保存设置").clicked() {
                    save = true;
                }
                ui.separator();
                ui.strong("硬件检测");
                if let Some(text) = &self.hw_text {
                    egui::ScrollArea::vertical()
                        .max_height(160.0)
                        .id_salt("hw_text")
                        .show(ui, |ui| {
                            ui.label(text);
                        });
                } else {
                    ui.label(RichText::new("尚未检测（点顶部「检测硬件」）").weak());
                }
            });
        let mode_changed = settings.ffmpeg_mode != self.settings.ffmpeg_mode;
        self.settings = settings;
        self.settings_open = open;
        if mode_changed {
            self.apply_ffmpeg_setting();
        }
        if browse {
            self.browse(PickPurpose::SettingsFfmpeg);
        }
        if save {
            self.save_settings();
        }
    }

    fn picker_window(&mut self, ctx: &Context) {
        let Some(mut state) = self.picker.take() else {
            return;
        };
        let mut open = true;
        let mut confirm = false;
        let mut cancel = false;
        let title = state.picker.title.clone();
        let mode = state.picker.mode;
        egui::Window::new(title)
            .open(&mut open)
            .default_size([640.0, 480.0])
            .resizable(true)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("上一级").clicked() {
                        state.picker.go_up();
                    }
                    ui.label(format!("目录：{}", state.picker.current_dir.display()));
                });
                ui.horizontal(|ui| {
                    ui.label("路径");
                    ui.text_edit_singleline(&mut state.picker.path_input);
                });
                if mode == DialogMode::SaveFile {
                    ui.horizontal(|ui| {
                        ui.label("文件名");
                        ui.text_edit_singleline(&mut state.picker.file_name);
                    });
                }
                if let Some(error) = &state.picker.error {
                    ui.label(RichText::new(error).color(Color32::from_rgb(220, 80, 80)));
                }
                egui::ScrollArea::vertical()
                    .max_height(300.0)
                    .id_salt("picker_entries")
                    .show(ui, |ui| {
                        for index in 0..state.picker.entries.len() {
                            let entry = state.picker.entries[index].clone();
                            let label = if entry.is_dir {
                                format!("[目录] {}", entry.name)
                            } else {
                                entry.name.clone()
                            };
                            let selected = state
                                .picker
                                .selected
                                .as_ref()
                                .is_some_and(|path| path == &entry.path);
                            if ui.selectable_label(selected, label).clicked() {
                                if entry.is_dir {
                                    state.picker.activate(index);
                                } else {
                                    state.picker.selected = Some(entry.path.clone());
                                    if mode == DialogMode::SaveFile {
                                        state.picker.file_name = entry.name.clone();
                                    }
                                }
                            }
                        }
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("确定").clicked() {
                        confirm = true;
                    }
                    if ui.button("取消").clicked() {
                        cancel = true;
                    }
                });
            });
        if confirm {
            self.picker = Some(state);
            self.picker_confirm();
        } else if cancel || !open {
            self.picker = None;
        } else {
            self.picker = Some(state);
        }
    }

    /// 确认当前文件选择（界面「确定」与测试共用）。
    pub fn picker_confirm(&mut self) {
        let Some(mut state) = self.picker.take() else {
            return;
        };
        match state.picker.confirm() {
            Some(path) => self.apply_picked(state.purpose, path),
            None => self.picker = Some(state),
        }
    }

    /// 是否正在显示文件浏览器（测试与界面状态检查）。
    pub fn picker_active(&self) -> bool {
        self.picker.is_some()
    }

    /// 设置当前文件浏览器里手填的路径（脚本与测试使用）。
    #[allow(dead_code)]
    pub fn picker_set_path(&mut self, text: impl Into<String>) {
        if let Some(state) = self.picker.as_mut() {
            state.picker.path_input = text.into();
        }
    }

    /// 输入框占位提示（避免与左侧行标签重复）。
    fn field_hint(field: Field) -> &'static str {
        match field {
            Field::InputPath => "选择或输入视频路径",
            Field::OutputPath => "留空 = 自动生成到输入目录",
            Field::ImagePath => "选择图片水印路径",
            Field::FontName => "空 = 自动选择中文字体",
            Field::EndSec => "空 = 直到结尾",
            _ => "",
        }
    }

    /// 文本单行编辑。
    fn text_edit(&mut self, ui: &mut Ui, field: Field, width: f32) {
        if let Some(input) = self.form.input_mut(field) {
            ui.add_sized(
                [width, 22.0],
                egui::TextEdit::singleline(input.value_mut()).hint_text(Self::field_hint(field)),
            );
        }
    }

    fn text_edit_multiline(&mut self, ui: &mut Ui, field: Field, width: f32) {
        if let Some(input) = self.form.input_mut(field) {
            ui.add_sized(
                [width, 60.0],
                egui::TextEdit::multiline(input.value_mut()).hint_text("输入水印文字（支持多行）"),
            );
        }
    }

    fn combo(&mut self, ui: &mut Ui, field: Field) {
        let selected = self.form.select_label(field);
        let current = self.form.select_value(field);
        let choices = field.choices();
        let mut chosen: Option<&'static str> = None;
        egui::ComboBox::from_id_salt(format!("combo_{field:?}"))
            .selected_text(selected)
            .show_ui(ui, |ui| {
                for (label, value) in choices {
                    if ui.selectable_label(current == *value, *label).clicked() {
                        chosen = Some(value);
                    }
                }
            });
        if let Some(value) = chosen {
            self.form.set_text(field, value);
        }
    }

    fn number_edit(
        &mut self,
        ui: &mut Ui,
        field: Field,
        range: std::ops::RangeInclusive<f64>,
        decimals: usize,
    ) {
        let raw = self.form.text_value(field).trim().to_string();
        let mut value: f64 = raw.parse().unwrap_or(*range.start());
        let speed = if decimals == 0 { 1.0 } else { 0.1 };
        let response = ui.add(
            egui::DragValue::new(&mut value)
                .range(range)
                .speed(speed)
                .fixed_decimals(decimals),
        );
        if response.changed() {
            let text = if decimals == 0 {
                format!("{}", value.round() as i64)
            } else {
                format!("{value:.decimals$}")
            };
            self.form.set_text(field, text);
        }
    }

    fn slider(&mut self, ui: &mut Ui, field: Field, range: std::ops::RangeInclusive<i64>) {
        let raw = self.form.text_value(field).trim().to_string();
        let mut value: i64 = raw.parse().unwrap_or(*range.start());
        let response = ui.add(egui::Slider::new(&mut value, range));
        if response.changed() {
            self.form.set_text(field, value.to_string());
        }
    }

    fn color_edit(&mut self, ui: &mut Ui, field: Field) {
        let raw = self.form.text_value(field).trim().to_string();
        let mut rgb = parse_rgb(&raw).unwrap_or([255, 255, 255]);
        if ui.color_edit_button_srgb(&mut rgb).changed() {
            self.form
                .set_text(field, format!("{},{},{}", rgb[0], rgb[1], rgb[2]));
        }
    }

    fn checkbox(&mut self, ui: &mut Ui, field: Field) {
        let mut value = self.form.bool_value(field).unwrap_or(false);
        if ui.checkbox(&mut value, field.label()).changed() {
            self.form.set_bool(field, value);
        }
    }
}

fn same_file(left: &Path, right: &Path) -> bool {
    let left = std::fs::canonicalize(left).unwrap_or_else(|_| left.to_path_buf());
    let right = std::fs::canonicalize(right).unwrap_or_else(|_| right.to_path_buf());
    left == right
}

fn parse_rgb(text: &str) -> Option<[u8; 3]> {
    let parts: Vec<&str> = text.split(',').map(str::trim).collect();
    if parts.len() != 3 {
        return None;
    }
    let mut rgb = [0u8; 3];
    for (index, part) in parts.iter().enumerate() {
        let value: i64 = part.parse().ok()?;
        rgb[index] = u8::try_from(value).ok()?;
    }
    Some(rgb)
}

impl eframe::App for GuiApp {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.pump();
        self.ui(ctx);
        let busy = self.export.as_ref().is_some_and(ExportGui::running)
            || self.batch.as_ref().is_some_and(|batch| batch.running)
            || self.preview_busy
            || self.hw_busy;
        if busy {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        if let Some(size) = self.last_size {
            self.settings.window = Some(size);
        }
        self.settings.save();
    }
}
