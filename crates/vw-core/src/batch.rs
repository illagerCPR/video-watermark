// SPDX-License-Identifier: GPL-3.0-or-later
//! 批量处理核心（GUI / TUI 共用后端）：多视频用同一套水印参数批量生成。
//!
//! 与 0.x（`app/core/batch.py`）对齐：
//!
//! - [`scan_videos`]：路径是文件直接用；是目录则递归扫描 [`VIDEO_EXTS`] 内的
//!   扩展名（排序后返回）。
//! - [`plan_jobs`]：生成 `(输入, 输出)` 任务，输出命名为 `原名_水印.扩展名`。
//! - [`run_batch`]：串行 / 并行统一入口，带**双层进度**（整批文件级 +
//!   当前文件帧级）与取消。
//!
//! 并行模型与旧版不同（旧版是进程池）：这里用线程 + 有界提交，每个任务直接
//! 调用 [`encoder::process`]，单文件内部仍走帧流水线。取消在两种模式下都
//! **立即生效**（[`CancelToken`] 会终止各任务已登记的子进程）；旧版并行模式
//! 只能"停止提交 + 等在途文件处理完"，Rust 版不再需要这个限制。
//!
//! 回调约定：
//! - 帧进度 `frame_cb(文件序号, 已完成帧, 总帧数)`：并行模式下由调度线程统一
//!   分发（不会并发重入），可直接更新 UI 状态。
//! - 文件完成 `file_cb(&FileFinished)`：只在成功/失败时回调；被取消的文件不
//!   回调（与旧版一致）。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossbeam_channel::bounded;

use crate::compositor::WatermarkFilter;
use crate::config::WatermarkConfig;
use crate::encoder::{self, EncodeError, EncodeSettings, ProcessOptions, ProcessStats};
use crate::probe;
use crate::subproc::CancelToken;

/// 识别为视频的扩展名（小写、不带点）。
pub const VIDEO_EXTS: [&str; 9] = [
    "mp4", "mov", "avi", "mkv", "webm", "flv", "wmv", "m4v", "ts",
];

/// 批量并发的上限（与旧版 TUI 的 0~16 校验一致，防止误填炸机器）。
pub const MAX_PARALLEL: usize = 16;

/// 一个批量任务：输入视频与对应输出路径。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub input: PathBuf,
    pub output: PathBuf,
}

/// 批量执行参数（编码/水印以外的一切，含 ffmpeg 路径）。
#[derive(Debug, Clone)]
pub struct BatchParams {
    /// 已解析好的 ffmpeg 可执行文件（内置或显式指定）。
    pub ffmpeg: PathBuf,
    pub crf: u8,
    pub preset: String,
    pub scale: f64,
    pub hw_encoder: String,
    pub hw_codec: String,
    pub hw_decode: bool,
    /// 编码器线程数；`None` 用默认（批量等价测试会固定为 1）。
    pub threads: Option<usize>,
}

impl BatchParams {
    pub fn new(ffmpeg: impl Into<PathBuf>) -> Self {
        Self {
            ffmpeg: ffmpeg.into(),
            crf: 23,
            preset: "medium".to_string(),
            scale: 1.0,
            hw_encoder: "auto".to_string(),
            hw_codec: "h264".to_string(),
            hw_decode: true,
            threads: None,
        }
    }
}

/// 单个文件的处理结果（`process` 统计或错误文案）。
#[derive(Debug, Clone, PartialEq)]
pub struct FileFinished {
    pub index: usize,
    pub input: PathBuf,
    pub output: PathBuf,
    pub result: Result<ProcessStats, String>,
}

impl FileFinished {
    pub fn ok(&self) -> bool {
        self.result.is_ok()
    }

    /// 旧版 `file_cb` 的日志文案（GUI/TUI 直接展示）。
    pub fn message(&self) -> String {
        match &self.result {
            Ok(stats) => format!(
                "完成：{}（{}，{:.1} 帧/秒）",
                file_name(&self.output),
                stats.codec,
                stats.processing_fps()
            ),
            Err(err) => format!("失败：{} —— {err}", file_name(&self.input)),
        }
    }
}

/// 整批执行结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatchSummary {
    /// 任务总数（计划里的文件数，含取消后未执行的）。
    pub total: usize,
    pub ok: u64,
    pub fail: u64,
    /// 是否发生过取消（取消后完成/失败的仍计入 ok/fail）。
    pub cancelled: bool,
    /// 已完成文件的帧数合计。
    pub frames: u64,
    /// 整批耗时（含失败与取消等待）。
    pub elapsed: Duration,
}

impl BatchSummary {
    /// 整批平均处理速率（帧/秒）。
    pub fn processing_fps(&self) -> f64 {
        let seconds = self.elapsed.as_secs_f64();
        if seconds > 0.0 {
            self.frames as f64 / seconds
        } else {
            0.0
        }
    }
}

/// 把输入路径展开成视频文件列表：文件直接用；目录递归扫描（排序、仅扩展名匹配）。
pub fn scan_videos(path: &Path) -> Vec<PathBuf> {
    let Ok(meta) = fs::metadata(path) else {
        return Vec::new();
    };
    if meta.is_file() {
        return vec![path.to_path_buf()];
    }
    if !meta.is_dir() {
        return Vec::new();
    }
    let mut found = Vec::new();
    walk_videos(path, &mut found);
    // 与旧版 sorted(str(f)) 一致：按完整路径字符串排序，保证多次扫描顺序稳定。
    found.sort_by(|left, right| left.to_string_lossy().cmp(&right.to_string_lossy()));
    found
}

fn walk_videos(dir: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        // `DirEntry::metadata` 不跟随符号链接：与旧版 pathlib 的递归扫描一致，
        // 也避免目录软链接成环导致无限递归。
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            walk_videos(&path, found);
        } else if meta.is_file() && is_video(&path) {
            found.push(path);
        }
    }
}

/// 扩展名是否属于 [`VIDEO_EXTS`]（大小写不敏感）。
pub fn is_video(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            VIDEO_EXTS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(ext))
        })
}

/// 按「原名_水印.扩展名」生成任务列表（输出目录由调用方确保存在）。
pub fn plan_jobs(inputs: &[PathBuf], out_dir: &Path, out_ext: &str) -> Vec<Job> {
    let ext = out_ext.trim_start_matches('.');
    inputs
        .iter()
        .map(|input| {
            let stem = input
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| "output".to_string());
            Job {
                input: input.clone(),
                output: out_dir.join(format!("{stem}_水印.{ext}")),
            }
        })
        .collect()
}

/// 批量并发数：0 = 自动（`min(4, CPU 核数)`）、1 = 串行、N = 指定（钳到 1~16）。
pub fn effective_parallel(requested: usize) -> usize {
    let parallel = if requested == 0 {
        std::thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(1)
            .min(4)
    } else {
        requested
    };
    parallel.clamp(1, MAX_PARALLEL)
}

/// 执行批量任务，返回整批统计。
///
/// - `parallel`：同时处理的视频数（0 = 自动，见 [`effective_parallel`]）。
/// - `cancel`：置位后立即停止提交新任务，并中断正在处理的文件。
/// - `frame_cb(文件序号, 已完成帧, 总帧数)`：帧级进度（每个文件各自累计）。
/// - `file_cb`：文件完成回调；被取消的文件不回调。
pub fn run_batch<F, G>(
    jobs: &[Job],
    cfg: &WatermarkConfig,
    params: &BatchParams,
    parallel: usize,
    cancel: &CancelToken,
    mut frame_cb: F,
    mut file_cb: G,
) -> BatchSummary
where
    F: FnMut(usize, u64, u64) + Send,
    G: FnMut(&FileFinished),
{
    let total = jobs.len();
    let workers = effective_parallel(parallel).min(total.max(1));
    let started = Instant::now();
    let mut summary = if workers <= 1 {
        run_serial(jobs, cfg, params, cancel, &mut frame_cb, &mut file_cb)
    } else {
        run_parallel(
            jobs,
            cfg,
            params,
            workers,
            cancel,
            &mut frame_cb,
            &mut file_cb,
        )
    };
    summary.elapsed = started.elapsed();
    summary
}

/// 单任务失败原因：取消与普通失败要区分（取消不计 fail、不回调文件）。
enum RunError {
    Cancelled,
    Failed(String),
}

/// 串行：逐文件处理，取消可立即中断当前文件。
fn run_serial<F, G>(
    jobs: &[Job],
    cfg: &WatermarkConfig,
    params: &BatchParams,
    cancel: &CancelToken,
    frame_cb: &mut F,
    file_cb: &mut G,
) -> BatchSummary
where
    F: FnMut(usize, u64, u64) + Send,
    G: FnMut(&FileFinished),
{
    let mut ok = 0u64;
    let mut fail = 0u64;
    let mut frames = 0u64;
    let mut cancelled = false;
    for (index, job) in jobs.iter().enumerate() {
        if cancel.is_cancelled() {
            cancelled = true;
            break;
        }
        let progress: Box<dyn FnMut(u64, u64) + Send + '_> =
            Box::new(|done: u64, total: u64| frame_cb(index, done, total));
        match run_one(job, cfg, params, cancel, progress) {
            Ok(stats) => {
                ok += 1;
                frames += stats.frames;
                file_cb(&FileFinished {
                    index,
                    input: job.input.clone(),
                    output: job.output.clone(),
                    result: Ok(stats),
                });
            }
            Err(RunError::Cancelled) => {
                cancelled = true;
                break;
            }
            Err(RunError::Failed(message)) => {
                fail += 1;
                file_cb(&FileFinished {
                    index,
                    input: job.input.clone(),
                    output: job.output.clone(),
                    result: Err(message),
                });
            }
        }
    }
    BatchSummary {
        total: jobs.len(),
        ok,
        fail,
        cancelled,
        frames,
        elapsed: Duration::ZERO,
    }
}

/// 并行调度线程与 worker 之间的事件。
enum Event {
    Frame {
        index: usize,
        done: u64,
        total: u64,
    },
    File {
        index: usize,
        result: Result<ProcessStats, RunError>,
    },
}

/// 并行：线程 + 有界提交（在途任务数 ≤ workers），取消立即生效。
fn run_parallel<F, G>(
    jobs: &[Job],
    cfg: &WatermarkConfig,
    params: &BatchParams,
    workers: usize,
    cancel: &CancelToken,
    frame_cb: &mut F,
    file_cb: &mut G,
) -> BatchSummary
where
    F: FnMut(usize, u64, u64) + Send,
    G: FnMut(&FileFinished),
{
    let total = jobs.len();
    let (tx, rx) = bounded::<Event>(workers * 16 + 16);
    let (ok, fail, cancelled, frames) = std::thread::scope(|scope| {
        let mut ok = 0u64;
        let mut fail = 0u64;
        let mut frames = 0u64;
        let mut cancelled = false;
        let mut next = 0usize;
        let mut in_flight = 0usize;
        let mut stop = false;

        while in_flight > 0 || (!stop && next < total) {
            // 有界提交：最多 workers 个在途；取消后不再提交新任务。
            while !stop && in_flight < workers && next < total {
                if cancel.is_cancelled() {
                    stop = true;
                    cancelled = true;
                    break;
                }
                let index = next;
                let job = &jobs[index];
                next += 1;
                in_flight += 1;
                let tx = tx.clone();
                let cancel = cancel.clone();
                scope.spawn(move || {
                    let frame_tx = tx.clone();
                    let progress: Box<dyn FnMut(u64, u64) + Send + '_> =
                        Box::new(move |done: u64, total: u64| {
                            let _ = frame_tx.send(Event::Frame { index, done, total });
                        });
                    let result = run_one(job, cfg, params, &cancel, progress);
                    let _ = tx.send(Event::File { index, result });
                });
            }
            if in_flight == 0 {
                break;
            }

            match rx.recv() {
                Ok(Event::Frame { index, done, total }) => frame_cb(index, done, total),
                Ok(Event::File { index, result }) => {
                    in_flight -= 1;
                    match result {
                        Ok(stats) => {
                            ok += 1;
                            frames += stats.frames;
                            file_cb(&FileFinished {
                                index,
                                input: jobs[index].input.clone(),
                                output: jobs[index].output.clone(),
                                result: Ok(stats),
                            });
                        }
                        Err(RunError::Cancelled) => cancelled = true,
                        Err(RunError::Failed(message)) => {
                            fail += 1;
                            file_cb(&FileFinished {
                                index,
                                input: jobs[index].input.clone(),
                                output: jobs[index].output.clone(),
                                result: Err(message),
                            });
                        }
                    }
                }
                Err(_) => break,
            }
        }
        (ok, fail, cancelled, frames)
    });

    // 收尾：把仍在队列里的帧进度事件分发掉（worker 先发进度、最后发完成事件，
    // 所以退出主循环时可能还有末帧进度没消费）。
    drop(tx);
    for event in rx.iter() {
        if let Event::Frame { index, done, total } = event {
            frame_cb(index, done, total);
        }
    }

    BatchSummary {
        total,
        ok,
        fail,
        cancelled,
        frames,
        elapsed: Duration::ZERO,
    }
}

/// 处理单个文件：探测尺寸 → 构建水印 → 编码（与 GUI/TUI 单文件导出同一路径）。
fn run_one(
    job: &Job,
    cfg: &WatermarkConfig,
    params: &BatchParams,
    cancel: &CancelToken,
    progress: Box<dyn FnMut(u64, u64) + Send + '_>,
) -> Result<ProcessStats, RunError> {
    let meta = probe::probe(&params.ffmpeg, &job.input)
        .map_err(|err| RunError::Failed(err.to_string()))?;
    let (out_w, out_h) = encoder::output_size(meta.width, meta.height, params.scale);
    let filter =
        WatermarkFilter::new(cfg, out_w, out_h).map_err(|err| RunError::Failed(err.to_string()))?;
    let settings = EncodeSettings {
        crf: params.crf,
        preset: params.preset.clone(),
        scale: params.scale,
        hw_encoder: params.hw_encoder.clone(),
        hw_codec: params.hw_codec.clone(),
        hw_decode: params.hw_decode,
        threads: params.threads,
        ..EncodeSettings::default()
    };
    let options = ProcessOptions {
        ffmpeg: &params.ffmpeg,
        input: &job.input,
        output: &job.output,
        settings,
        cancel: Some(cancel.clone()),
        progress: Some(progress),
    };
    encoder::process(options, &filter).map_err(|err| match err {
        EncodeError::Cancelled { .. } => RunError::Cancelled,
        other => RunError::Failed(other.to_string()),
    })
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoder::ProcessStats;

    fn job(input: &str) -> Job {
        Job {
            input: PathBuf::from(input),
            output: PathBuf::from("out").join(format!(
                "{}_水印.mp4",
                Path::new(input).file_stem().unwrap().to_string_lossy()
            )),
        }
    }

    #[test]
    fn plan_jobs_uses_legacy_naming_and_strips_dot() {
        let inputs = vec![PathBuf::from("videos/a.mp4"), PathBuf::from("videos/b.mkv")];
        let jobs = plan_jobs(&inputs, Path::new("out"), ".mp4");
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0].output, PathBuf::from("out/a_水印.mp4"));
        assert_eq!(jobs[1].output, PathBuf::from("out/b_水印.mp4"));
        assert_eq!(jobs[0].input, PathBuf::from("videos/a.mp4"));
    }

    #[test]
    fn plan_jobs_keeps_dots_inside_stem() {
        let jobs = plan_jobs(&[PathBuf::from("a.tar.gz")], Path::new("o"), "mp4");
        assert_eq!(jobs[0].output, PathBuf::from("o/a.tar_水印.mp4"));
    }

    #[test]
    fn video_extension_match_is_case_insensitive() {
        for name in ["a.mp4", "b.MOV", "c.MkV", "d.ts"] {
            assert!(is_video(Path::new(name)), "{name} 应识别为视频");
        }
        for name in ["a.txt", "b.png", "mp4", "a.mp4.part"] {
            assert!(!is_video(Path::new(name)), "{name} 不应识别为视频");
        }
    }

    #[test]
    fn effective_parallel_clamps_and_auto_caps_at_four() {
        assert_eq!(effective_parallel(1), 1);
        assert_eq!(effective_parallel(3), 3);
        assert_eq!(effective_parallel(99), MAX_PARALLEL);
        let auto = effective_parallel(0);
        assert!((1..=4).contains(&auto), "自动并发应在 1~4：{auto}");
    }

    #[test]
    fn file_finished_messages_match_legacy_format() {
        let done = FileFinished {
            index: 0,
            input: PathBuf::from("in/a.mp4"),
            output: PathBuf::from("out/a_水印.mp4"),
            result: Ok(ProcessStats {
                frames: 10,
                width: 320,
                height: 180,
                fps: 15.0,
                codec: "libx264".to_string(),
                elapsed: Duration::from_millis(500),
            }),
        };
        assert_eq!(done.message(), "完成：a_水印.mp4（libx264，20.0 帧/秒）");
        assert!(done.ok());

        let failed = FileFinished {
            index: 1,
            input: PathBuf::from("in/b.mp4"),
            output: PathBuf::from("out/b_水印.mp4"),
            result: Err("探测输入视频失败：坏了".to_string()),
        };
        assert_eq!(failed.message(), "失败：b.mp4 —— 探测输入视频失败：坏了");
        assert!(!failed.ok());
    }

    #[test]
    fn job_helpers_are_consistent() {
        let planned = job("videos/x.mp4");
        assert_eq!(planned.output, PathBuf::from("out/x_水印.mp4"));
    }
}
