// SPDX-License-Identifier: GPL-3.0-or-later
//! 原始帧读写管道与编码流程。
//!
//! 与 0.x（imageio-ffmpeg）的对应关系：
//!
//! - 读：`ffmpeg -i 输入 -f rawvideo -pix_fmt rgb24 -`，按
//!   `width * height * 3` 字节逐帧读取；可选 `-hwaccel auto`，首帧失败自动
//!   回退软件解码；stderr 由独立线程排空，避免管道写满导致 ffmpeg 卡死。
//! - 写：`ffmpeg -f rawvideo ... -i - ... 临时文件`，逐帧写 stdin；ffmpeg
//!   提前退出（EPIPE）时关闭 stdin、等待并回报 stderr 尾部。
//! - 音频：临时视频无音轨，再用一次 ffmpeg `-map 0:v:0 -map 1:a:0` 合并；
//!   `-c:a copy` 失败回退 `-c:a aac -b:a 192k`；输入无音轨直接改名。
//! - 取消：`AtomicBool` 令牌，置位后立刻杀掉 ffmpeg 子进程；临时文件必须
//!   在 writer 关闭之后再删除（旧版踩过的坑）。
//!
//! 尺寸只对齐到偶数（yuv420p 要求）；奇数尺寸由 ffmpeg 的 scale 滤镜
//! 补一像素，保持与旧版"不拉伸"的语义一致。

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crossbeam_channel::bounded;

use crate::probe::{self, ProbeError};
use crate::subproc::{self, CancelToken, ChildRegistration};

/// 每像素字节数（rgb24）。
const BYTES_PER_PIXEL: usize = 3;
/// 读取 ffmpeg stderr 时保留的尾部字符数。
const STDERR_TAIL_CHARS: usize = 800;
/// 合并/生成样片的超时（大文件合并可能较慢，给足余量）。
const MERGE_TIMEOUT: Duration = Duration::from_secs(600);

/// 诊断开关：设置 `VW_PIPELINE_TRACE=1` 时把流水线各阶段打到 stderr。
macro_rules! trace {
    ($($arg:tt)*) => {
        if std::env::var_os("VW_PIPELINE_TRACE").is_some() {
            eprintln!("[vw-pipe] {}", format_args!($($arg)*));
        }
    };
}

/// 编码参数（默认值与 0.x 一致）。
#[derive(Debug, Clone)]
pub struct EncodeSettings {
    /// H.264 CRF（0.x 默认 23）。
    pub crf: u8,
    /// libx264 preset（0.x 默认 medium）。
    pub preset: String,
    /// 输出像素格式（0.x 固定 yuv420p）。
    pub pix_fmt: String,
    /// 覆盖输出帧率；`None` 沿用输入帧率。
    pub out_fps: Option<f64>,
    /// 是否尝试硬件解码（`-hwaccel auto`，失败自动回退软解）。
    pub hw_decode: bool,
    /// 输出缩放比例（1.0 = 原尺寸；结果对齐到偶数）。
    pub scale: f64,
    /// 帧流水线 worker 数：0 = 自动、1 = 串行、`N` = 指定。
    pub parallel: usize,
}

impl Default for EncodeSettings {
    fn default() -> Self {
        Self {
            crf: 23,
            preset: "medium".to_string(),
            pix_fmt: "yuv420p".to_string(),
            out_fps: None,
            hw_decode: true,
            scale: 1.0,
            parallel: 0,
        }
    }
}

/// 单帧元信息。
#[derive(Debug, Clone, Copy)]
pub struct FrameMeta {
    /// 从 0 开始的输出帧序号。
    pub index: u64,
    /// 时间戳（秒）。
    pub timestamp: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
}

/// 逐帧处理器。
///
/// 并行流水线会在多个 worker 线程中**共享**同一个过滤器，因此 `apply`
/// 接收 `&self`，实现类型必须 `Send + Sync`（合成器本身只读，天然满足）。
pub trait FrameFilter: Send + Sync {
    /// 原地处理一帧 rgb24 数据。
    fn apply(&self, frame: &mut [u8], meta: FrameMeta) -> Result<(), String>;
}

/// 不做任何处理的过滤器（自检与测试使用）。
pub struct IdentityFilter;

impl FrameFilter for IdentityFilter {
    fn apply(&self, _frame: &mut [u8], _meta: FrameMeta) -> Result<(), String> {
        Ok(())
    }
}

/// 编码流程参数。
pub struct ProcessOptions<'a> {
    pub ffmpeg: &'a Path,
    pub input: &'a Path,
    pub output: &'a Path,
    pub settings: EncodeSettings,
    /// 取消令牌（`None` 表示不可取消）。
    pub cancel: Option<CancelToken>,
    /// 进度回调 `(已完成帧数, 预计总帧数)`；总帧数为 0 表示未知。
    pub progress: Option<Box<dyn FnMut(u64, u64) + Send + 'a>>,
}

impl<'a> ProcessOptions<'a> {
    pub fn new(ffmpeg: &'a Path, input: &'a Path, output: &'a Path) -> Self {
        Self {
            ffmpeg,
            input,
            output,
            settings: EncodeSettings::default(),
            cancel: None,
            progress: None,
        }
    }
}

/// 处理统计。
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessStats {
    pub frames: u64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub codec: String,
}

/// 编码流程错误。
#[derive(Debug, thiserror::Error)]
pub enum EncodeError {
    #[error("探测输入视频失败：{0}")]
    Probe(#[from] ProbeError),
    #[error("创建临时文件失败：{0}")]
    Temp(#[source] io::Error),
    #[error("启动 ffmpeg 失败：{0}")]
    Spawn(String),
    #[error("读取视频帧失败：{0}")]
    Read(String),
    #[error("写入视频帧失败：{0}")]
    Write(String),
    #[error("编码失败：{0}")]
    Encoder(String),
    #[error("帧处理失败：{0}")]
    Filter(String),
    #[error("音频合并失败：{0}")]
    AudioMerge(String),
    #[error("已取消（完成 {done}/{total} 帧）")]
    Cancelled { done: u64, total: u64 },
}

/// 计算输出尺寸：`scale` 先四舍五入，再对齐到偶数（yuv420p 要求）。
pub fn output_size(width: u32, height: u32, scale: f64) -> (u32, u32) {
    let scaled = |value: u32| {
        if scale.is_finite() && scale != 0.0 && (scale - 1.0).abs() > 1e-9 {
            ((value as f64 * scale).round_ties_even() as i64).max(2) as u32
        } else {
            value
        }
    };
    (even_up(scaled(width)), even_up(scaled(height)))
}

/// 执行一次完整编码：读帧 -> 过滤 -> 写帧 -> 合并音轨。
///
/// 取消或失败时不留下临时文件；成功时只留下 `output`。
pub fn process(
    options: ProcessOptions<'_>,
    filter: &dyn FrameFilter,
) -> Result<ProcessStats, EncodeError> {
    let ProcessOptions {
        ffmpeg,
        input,
        output,
        settings,
        cancel,
        progress,
    } = options;
    let cancel = cancel.unwrap_or_default();

    let media = probe::probe(ffmpeg, input)?;
    let total = media.frames;
    trace!(
        "process: probe {}x{} frames={total}",
        media.width, media.height
    );
    if cancel.is_cancelled() {
        return Err(EncodeError::Cancelled { done: 0, total });
    }

    let (out_w, out_h) = output_size(media.width, media.height, settings.scale);
    let fps = settings.out_fps.unwrap_or(media.fps);
    if !(fps.is_finite() && fps > 0.0) {
        return Err(EncodeError::Encoder(format!(
            "无法确定输出帧率（输入帧率 {}）",
            media.fps
        )));
    }

    let temp = create_temp_path(output)?;
    let mut writer =
        match RawFrameWriter::open(ffmpeg, &temp, out_w, out_h, fps, &settings, &cancel) {
            Ok(writer) => writer,
            Err(err) => {
                let _ = fs::remove_file(&temp);
                return Err(err);
            }
        };

    trace!(
        "process: transcode start out={out_w}x{out_h} parallel={}",
        settings.parallel
    );
    let outcome = transcode(
        ffmpeg,
        input,
        media.width,
        media.height,
        out_w,
        out_h,
        fps,
        total,
        &settings,
        &cancel,
        filter,
        &mut writer,
        progress,
    );
    // writer 必须先关闭（ffmpeg 收尾），之后才能安全删除临时文件。
    trace!("process: transcode done={outcome:?}, writer.finish start");
    let finish_result = writer.finish();
    trace!("process: writer.finish done={finish_result:?}");

    match outcome {
        Ok(done) => {
            if let Err(err) = finish_result {
                let _ = fs::remove_file(&temp);
                return Err(if cancel.is_cancelled() {
                    EncodeError::Cancelled { done, total }
                } else {
                    err
                });
            }
            if cancel.is_cancelled() {
                let _ = fs::remove_file(&temp);
                return Err(EncodeError::Cancelled { done, total });
            }
            match merge_audio(ffmpeg, input, &temp, output, media.has_audio) {
                Ok(()) => {
                    let _ = fs::remove_file(&temp);
                    Ok(ProcessStats {
                        frames: done,
                        width: out_w,
                        height: out_h,
                        fps,
                        codec: "libx264".to_string(),
                    })
                }
                Err(err) => {
                    // 音频合并失败：保留用户原有的输出文件不动，只清理临时文件。
                    let _ = fs::remove_file(&temp);
                    Err(err)
                }
            }
        }
        Err(err) => {
            let _ = fs::remove_file(&temp);
            if cancel.is_cancelled() {
                let done = match &err {
                    EncodeError::Cancelled { done, .. } => *done,
                    _ => 0,
                };
                return Err(EncodeError::Cancelled { done, total });
            }
            // 写入失败时，finish 的错误（含 ffmpeg stderr）更有诊断价值。
            match (&err, finish_result) {
                (EncodeError::Write(_), Err(finish_err)) => Err(finish_err),
                _ => Err(err),
            }
        }
    }
}

/// 并行流水线的 worker 数：0 = 自动（2~4，按 CPU 核数），1 = 串行，N = 指定。
fn worker_count(parallel: usize) -> usize {
    if parallel > 1 {
        parallel
    } else if parallel == 1 {
        1
    } else {
        std::thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(2)
            .clamp(2, 4)
    }
}

#[allow(clippy::too_many_arguments)]
fn transcode(
    ffmpeg: &Path,
    input: &Path,
    in_w: u32,
    in_h: u32,
    out_w: u32,
    out_h: u32,
    fps: f64,
    total: u64,
    settings: &EncodeSettings,
    cancel: &CancelToken,
    filter: &dyn FrameFilter,
    writer: &mut RawFrameWriter,
    progress: Option<Box<dyn FnMut(u64, u64) + Send + '_>>,
) -> Result<u64, EncodeError> {
    let frame_len = frame_len(out_w, out_h)?;
    let mut frame = vec![0u8; frame_len];
    let (mut reader, state) = open_reader(
        ffmpeg,
        input,
        in_w,
        in_h,
        out_w,
        out_h,
        settings.hw_decode,
        cancel,
        &mut frame,
    )?;

    let workers = worker_count(settings.parallel);
    trace!("transcode: reader opened state={state:?} workers={workers}");
    let outcome = if workers > 1 {
        run_pipelined(
            &mut reader,
            state,
            frame,
            out_w,
            out_h,
            fps,
            total,
            cancel,
            filter,
            writer,
            progress,
            workers,
        )
    } else {
        run_serial(
            &mut reader,
            state,
            frame,
            out_w,
            out_h,
            fps,
            total,
            cancel,
            filter,
            writer,
            progress,
        )
    };

    trace!("transcode: pipeline outcome={outcome:?}, reader.finish start");
    let finish_result = reader.finish().map_err(EncodeError::Read);
    trace!("transcode: reader.finish done={finish_result:?}");
    match outcome {
        Ok(done) => {
            finish_result?;
            if done == 0 {
                return Err(EncodeError::Read("未从输入读取到任何视频帧".to_string()));
            }
            Ok(done)
        }
        Err(err) => {
            let _ = finish_result;
            Err(err)
        }
    }
}

/// 打开读取器；硬件解码首帧失败时回退纯软件解码。
#[allow(clippy::too_many_arguments)]
fn open_reader(
    ffmpeg: &Path,
    input: &Path,
    in_w: u32,
    in_h: u32,
    out_w: u32,
    out_h: u32,
    hw_decode: bool,
    cancel: &CancelToken,
    frame: &mut [u8],
) -> Result<(RawFrameReader, Result<bool, String>), EncodeError> {
    if hw_decode
        && let Ok(mut reader) =
            RawFrameReader::open(ffmpeg, input, in_w, in_h, out_w, out_h, true, cancel)
    {
        let first = reader.read_frame(frame);
        if matches!(first, Ok(true)) {
            return Ok((reader, first));
        }
        let _ = reader.finish();
    }
    let mut reader = RawFrameReader::open(ffmpeg, input, in_w, in_h, out_w, out_h, false, cancel)?;
    let first = reader.read_frame(frame);
    Ok((reader, first))
}

/// 串行：读帧 -> 合成 -> 写入（`--parallel 1`，旧版行为）。
#[allow(clippy::too_many_arguments)]
fn run_serial(
    reader: &mut RawFrameReader,
    initial_state: Result<bool, String>,
    mut frame: Vec<u8>,
    out_w: u32,
    out_h: u32,
    fps: f64,
    total: u64,
    cancel: &CancelToken,
    filter: &dyn FrameFilter,
    writer: &mut RawFrameWriter,
    mut progress: Option<Box<dyn FnMut(u64, u64) + Send + '_>>,
) -> Result<u64, EncodeError> {
    let mut done = 0u64;
    let mut state = initial_state;
    loop {
        if cancel.is_cancelled() {
            return Err(EncodeError::Cancelled { done, total });
        }
        match state {
            Ok(true) => {}
            Ok(false) => break,
            Err(err) => return Err(EncodeError::Read(err)),
        }

        let meta = FrameMeta {
            index: done,
            timestamp: done as f64 / fps,
            width: out_w,
            height: out_h,
            fps,
        };
        filter
            .apply(&mut frame, meta)
            .map_err(EncodeError::Filter)?;
        writer.write_frame(&frame).map_err(EncodeError::Write)?;
        done += 1;
        if let Some(callback) = progress.as_mut() {
            callback(done, total);
        }
        // 回调里可能置位取消；循环顶部会立即处理，避免继续阻塞读帧。
        state = reader.read_frame(&mut frame);
    }
    Ok(done)
}

/// 并行流水线：主线程读帧 -> N 个 worker 并行合成 -> 写线程按序编码。
///
/// 有界队列做背压，内存占用封顶；写线程按帧序号保序输出，进度在写线程
/// 推进（单调递增）。相同输入下与串行路径输出字节一致。
#[allow(clippy::too_many_arguments)]
fn run_pipelined(
    reader: &mut RawFrameReader,
    initial_state: Result<bool, String>,
    initial_frame: Vec<u8>,
    out_w: u32,
    out_h: u32,
    fps: f64,
    total: u64,
    cancel: &CancelToken,
    filter: &dyn FrameFilter,
    writer: &mut RawFrameWriter,
    mut progress: Option<Box<dyn FnMut(u64, u64) + Send + '_>>,
    workers: usize,
) -> Result<u64, EncodeError> {
    let frame_len = frame_len(out_w, out_h)?;
    trace!("pipeline: start workers={workers}");
    let (raw_tx, raw_rx) = bounded::<(u64, Vec<u8>)>(workers * 2);
    let (out_tx, out_rx) = bounded::<(u64, Vec<u8>)>(workers * 2);
    let worker_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    let (read_error, cancelled, writer_result) = thread::scope(|scope| {
        // `move` 让写线程**拥有**接收端：取消/出错提前退出时接收端随之释放，
        // 否则队列满时 worker 会永久阻塞在 send 上（scope 收尾死锁）。
        let writer_handle = scope.spawn(move || -> (u64, Option<String>) {
            trace!("writer: thread start");
            let mut pending: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
            let mut next = 0u64;
            let mut done = 0u64;
            while let Ok((sequence, bytes)) = out_rx.recv() {
                if sequence < 3 {
                    trace!("writer: recv seq={sequence}");
                }
                pending.insert(sequence, bytes);
                while let Some(bytes) = pending.remove(&next) {
                    // 取消会立刻杀掉 ffmpeg；Windows 上向已死进程的同步管道写
                    // 可能永久阻塞，因此写入前必须检查取消标志。
                    if cancel.is_cancelled() {
                        trace!("writer: cancel before write, done={done}");
                        return (done, None);
                    }
                    if let Err(message) = writer.write_frame(&bytes) {
                        trace!("writer: write failed at done={done}: {message}");
                        return (done, Some(message));
                    }
                    done += 1;
                    if let Some(callback) = progress.as_mut() {
                        callback(done, total);
                    }
                    next += 1;
                }
            }
            trace!("writer: out_rx closed, done={done}");
            (done, None)
        });

        for _ in 0..workers {
            let receiver = raw_rx.clone();
            let sender = out_tx.clone();
            let error = Arc::clone(&worker_error);
            scope.spawn(move || {
                while let Ok((sequence, mut frame)) = receiver.recv() {
                    let meta = FrameMeta {
                        index: sequence,
                        timestamp: sequence as f64 / fps,
                        width: out_w,
                        height: out_h,
                        fps,
                    };
                    match filter.apply(&mut frame, meta) {
                        Ok(()) => {
                            if sender.send((sequence, frame)).is_err() {
                                return;
                            }
                        }
                        Err(message) => {
                            let mut slot = error
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            if slot.is_none() {
                                *slot = Some(message);
                            }
                            return;
                        }
                    }
                }
            });
        }
        // 原始接收端不再使用（worker 各自持有克隆）；必须丢弃，否则 worker
        // 全部退出后发送端仍不会断开，生产者会卡在 send 上。
        drop(raw_rx);
        // 主线程不发帧，只保留 worker 的发送端。
        drop(out_tx);
        trace!("pipeline: threads spawned");

        let mut state = initial_state;
        let mut frame = Some(initial_frame);
        let mut sequence = 0u64;
        let mut read_error = None;
        let mut cancelled = false;
        loop {
            if cancel.is_cancelled() {
                trace!("pipeline: producer saw cancel at seq={sequence}");
                cancelled = true;
                break;
            }
            match &state {
                Ok(true) => {}
                Ok(false) => break,
                Err(message) => {
                    trace!("pipeline: producer read error at seq={sequence}: {message}");
                    read_error = Some(message.clone());
                    break;
                }
            }
            let buffer = frame.take().unwrap_or_else(|| vec![0u8; frame_len]);
            if raw_tx.send((sequence, buffer)).is_err() {
                trace!("pipeline: producer send failed at seq={sequence}");
                // worker / 写线程已退出（过滤器或写盘出错），停止读帧。
                break;
            }
            sequence += 1;
            let mut next = vec![0u8; frame_len];
            state = reader.read_frame(&mut next);
            frame = Some(next);
        }
        drop(raw_tx);
        trace!("pipeline: producer end seq={sequence}, joining writer");
        let joined = writer_handle.join();
        trace!("pipeline: writer joined");
        (read_error, cancelled, joined)
    });

    let (done, writer_error) = match writer_result {
        Ok(result) => result,
        Err(_) => (0, Some("写线程异常退出".to_string())),
    };

    // 取消优先级最高：取消会终止子进程，随后的读写错误只是副作用。
    if cancelled || cancel.is_cancelled() {
        return Err(EncodeError::Cancelled { done, total });
    }
    if let Some(message) = read_error {
        return Err(EncodeError::Read(message));
    }
    let worker_message = worker_error
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(message) = worker_message {
        return Err(EncodeError::Filter(message));
    }
    if let Some(message) = writer_error {
        return Err(EncodeError::Write(message));
    }
    Ok(done)
}

fn frame_len(width: u32, height: u32) -> Result<usize, EncodeError> {
    let pixels = usize::try_from(u64::from(width) * u64::from(height))
        .map_err(|_| EncodeError::Encoder(format!("帧尺寸过大：{width}x{height}")))?;
    pixels
        .checked_mul(BYTES_PER_PIXEL)
        .ok_or_else(|| EncodeError::Encoder(format!("帧字节数溢出：{width}x{height}")))
}

fn even_up(value: u32) -> u32 {
    let value = value.max(2);
    if value % 2 == 0 { value } else { value + 1 }
}

/// 在输出文件同目录创建唯一的临时文件（0.x 命名前缀 `.vw_tmp_`）。
fn create_temp_path(output: &Path) -> Result<PathBuf, EncodeError> {
    let dir = match output.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    fs::create_dir_all(&dir).map_err(EncodeError::Temp)?;
    let suffix = output
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| format!(".{ext}"))
        .unwrap_or_else(|| ".mp4".to_string());

    for _ in 0..64 {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = dir.join(format!(".vw_tmp_{}_{}{suffix}", std::process::id(), nonce));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Ok(path),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(EncodeError::Temp(err)),
        }
    }
    Err(EncodeError::Temp(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "无法在输出目录创建唯一临时文件",
    )))
}

// ---------------------------------------------------------------------------
// 原始帧读取
// ---------------------------------------------------------------------------

/// 原始帧读取器（供预览等需要逐帧访问的场景使用）。
pub struct RawFrameReader {
    child: Child,
    stdout: Option<ChildStdout>,
    stderr: Option<JoinHandle<Vec<u8>>>,
    registration: Option<ChildRegistration>,
    finished: bool,
    exit_ok: bool,
    exit_note: String,
}

impl RawFrameReader {
    /// 探测媒体信息并打开读取器；返回 `(读取器, 媒体信息)`。
    ///
    /// 帧尺寸与探测结果一致（不缩放），像素格式固定 rgb24。
    pub fn open_for(
        ffmpeg: &Path,
        input: &Path,
        hw_decode: bool,
    ) -> Result<(Self, probe::MediaInfo), EncodeError> {
        let meta = probe::probe(ffmpeg, input)?;
        let cancel = CancelToken::new();
        let reader = Self::open(
            ffmpeg,
            input,
            meta.width,
            meta.height,
            meta.width,
            meta.height,
            hw_decode,
            &cancel,
        )?;
        Ok((reader, meta))
    }

    /// 读取下一帧；正常结束返回 `Ok(false)`。
    pub fn read_frame(&mut self, frame: &mut [u8]) -> Result<bool, String> {
        self.read_frame_impl(frame)
    }

    /// 等待解码进程结束并回收 stderr。
    pub fn close(&mut self) -> Result<(), String> {
        self.finish()
    }

    #[allow(clippy::too_many_arguments)]
    fn open(
        ffmpeg: &Path,
        input: &Path,
        in_w: u32,
        in_h: u32,
        out_w: u32,
        out_h: u32,
        hw_decode: bool,
        cancel: &CancelToken,
    ) -> Result<Self, EncodeError> {
        let mut cmd = subproc::command(ffmpeg);
        cmd.arg("-hide_banner").arg("-loglevel").arg("error");
        if hw_decode {
            cmd.arg("-hwaccel").arg("auto");
        }
        cmd.arg("-i")
            .arg(input)
            .arg("-map")
            .arg("0:v:0")
            .arg("-an")
            .arg("-sn")
            .arg("-fps_mode")
            .arg("passthrough");
        if (in_w, in_h) != (out_w, out_h) {
            cmd.arg("-vf")
                .arg(format!("scale={out_w}:{out_h}:flags=lanczos"));
        }
        cmd.arg("-f")
            .arg("rawvideo")
            .arg("-pix_fmt")
            .arg("rgb24")
            .arg("-")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|err| EncodeError::Spawn(format!("读取器（{}）：{err}", ffmpeg.display())))?;
        let stdout = child.stdout.take().expect("读取器 stdout 未按 piped 配置");
        let stderr = child.stderr.take().expect("读取器 stderr 未按 piped 配置");
        let stderr_thread = spawn_stderr_reader(stderr);
        let registration = ChildRegistration::new(&child, Some(cancel));
        Ok(Self {
            child,
            stdout: Some(stdout),
            stderr: Some(stderr_thread),
            registration: Some(registration),
            finished: false,
            exit_ok: false,
            exit_note: String::new(),
        })
    }

    fn read_frame_impl(&mut self, frame: &mut [u8]) -> Result<bool, String> {
        let Some(stdout) = self.stdout.as_mut() else {
            return Ok(false);
        };
        let mut filled = 0usize;
        while filled < frame.len() {
            match stdout.read(&mut frame[filled..]) {
                Ok(0) => {
                    if filled == 0 {
                        return Ok(false);
                    }
                    let note = self.finish_note();
                    return Err(format!(
                        "帧数据不完整（{filled}/{} 字节）：{note}",
                        frame.len()
                    ));
                }
                Ok(read) => filled += read,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    let note = self.finish_note();
                    return Err(format!("读取帧数据失败：{err}；{note}"));
                }
            }
        }
        Ok(true)
    }

    /// 等待 ffmpeg 结束并回收 stderr；成功返回 `Ok(())`。
    fn finish(&mut self) -> Result<(), String> {
        if self.finished {
            return if self.exit_ok {
                Ok(())
            } else {
                Err(self.exit_note.clone())
            };
        }
        trace!("reader.finish: closing stdout, waiting child");
        self.stdout.take();
        let status = self.child.wait();
        trace!("reader.finish: child waited, joining stderr");
        self.registration.take();
        self.finished = true;
        let stderr = self
            .stderr
            .take()
            .map(|thread| thread.join().unwrap_or_default())
            .unwrap_or_default();
        let tail = tail_string(&stderr, STDERR_TAIL_CHARS);
        self.exit_ok = status.as_ref().is_ok_and(|status| status.success());
        self.exit_note = match status {
            Ok(status) => format!("ffmpeg 退出码 {:?}：{tail}", status.code()),
            Err(err) => format!("等待 ffmpeg 失败：{err}；{tail}"),
        };
        if self.exit_ok {
            Ok(())
        } else {
            Err(self.exit_note.clone())
        }
    }

    /// 结束进程并返回诊断信息（错误信息用；不消费 self）。
    fn finish_note(&mut self) -> String {
        let _ = self.finish();
        self.exit_note.clone()
    }
}

impl Drop for RawFrameReader {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.finished = true;
        }
    }
}

// ---------------------------------------------------------------------------
// 原始帧写入
// ---------------------------------------------------------------------------

struct RawFrameWriter {
    child: Child,
    stdin: Option<ChildStdin>,
    stderr: Option<JoinHandle<Vec<u8>>>,
    registration: Option<ChildRegistration>,
    finished: bool,
}

impl RawFrameWriter {
    fn open(
        ffmpeg: &Path,
        output: &Path,
        width: u32,
        height: u32,
        fps: f64,
        settings: &EncodeSettings,
        cancel: &CancelToken,
    ) -> Result<Self, EncodeError> {
        let mut cmd = subproc::command(ffmpeg);
        cmd.arg("-hide_banner")
            .arg("-loglevel")
            .arg("error")
            .arg("-y")
            .arg("-f")
            .arg("rawvideo")
            .arg("-pix_fmt")
            .arg("rgb24")
            .arg("-s")
            .arg(format!("{width}x{height}"))
            .arg("-r")
            .arg(format_fps(fps))
            .arg("-i")
            .arg("-")
            .arg("-an")
            .arg("-c:v")
            .arg("libx264")
            .arg("-crf")
            .arg(settings.crf.to_string())
            .arg("-preset")
            .arg(&settings.preset)
            .arg("-pix_fmt")
            .arg(&settings.pix_fmt)
            .arg(output)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|err| EncodeError::Spawn(format!("编码器（{}）：{err}", ffmpeg.display())))?;
        let stdin = child.stdin.take().expect("编码器 stdin 未按 piped 配置");
        let stderr = child.stderr.take().expect("编码器 stderr 未按 piped 配置");
        let stderr_thread = spawn_stderr_reader(stderr);
        let registration = ChildRegistration::new(&child, Some(cancel));
        Ok(Self {
            child,
            stdin: Some(stdin),
            stderr: Some(stderr_thread),
            registration: Some(registration),
            finished: false,
        })
    }

    /// 写入一帧；ffmpeg 提前退出时返回可读错误（stderr 在 `finish` 中汇总）。
    fn write_frame(&mut self, frame: &[u8]) -> Result<(), String> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err("编码器输入已关闭".to_string());
        };
        if let Err(err) = stdin.write_all(frame).and_then(|_| stdin.flush()) {
            return Err(format!("写入编码器失败：{err}"));
        }
        Ok(())
    }

    /// 关闭 stdin、等待 ffmpeg 收尾；非零退出码附带 stderr 尾部。
    fn finish(&mut self) -> Result<(), EncodeError> {
        if self.finished {
            return Ok(());
        }
        trace!("writer.finish: closing stdin, waiting child");
        self.stdin.take();
        let status = self.child.wait();
        trace!("writer.finish: child waited, joining stderr");
        self.registration.take();
        self.finished = true;
        let stderr = self
            .stderr
            .take()
            .map(|thread| thread.join().unwrap_or_default())
            .unwrap_or_default();
        let tail = tail_string(&stderr, STDERR_TAIL_CHARS);
        match status {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(EncodeError::Encoder(format!(
                "ffmpeg 编码退出码 {:?}：{tail}",
                status.code()
            ))),
            Err(err) => Err(EncodeError::Encoder(format!(
                "等待 ffmpeg 编码进程失败：{err}；{tail}"
            ))),
        }
    }
}

impl Drop for RawFrameWriter {
    fn drop(&mut self) {
        if !self.finished {
            self.stdin.take();
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.finished = true;
        }
    }
}

// ---------------------------------------------------------------------------
// 音频合并与素材生成
// ---------------------------------------------------------------------------

/// 把原视频音轨合并到已处理的视频上。
///
/// - 有音轨：先尝试 `-c:a copy`；容器不兼容时回退 AAC 192k。
/// - 无音轨：直接把临时视频移动到输出路径。
fn merge_audio(
    ffmpeg: &Path,
    input: &Path,
    temp_video: &Path,
    output: &Path,
    has_audio: bool,
) -> Result<(), EncodeError> {
    if !has_audio {
        return move_into_place(temp_video, output)
            .map_err(|err| EncodeError::AudioMerge(format!("输出视频时失败：{err}")));
    }

    // 合并先写到同目录临时文件，成功后再原子替换；失败不会破坏用户已有输出。
    let merged = create_temp_path(output)?;
    let copy_error = match run_merge(ffmpeg, temp_video, input, &merged, &["-c:a", "copy"]) {
        Ok(()) => return move_merged_into_place(&merged, output),
        Err(err) => err,
    };
    let _ = fs::remove_file(&merged);

    match run_merge(
        ffmpeg,
        temp_video,
        input,
        &merged,
        &["-c:a", "aac", "-b:a", "192k"],
    ) {
        Ok(()) => move_merged_into_place(&merged, output),
        Err(fallback_error) => {
            let _ = fs::remove_file(&merged);
            Err(EncodeError::AudioMerge(format!(
                "复制音轨失败（{copy_error}）；回退 AAC 仍失败：{fallback_error}"
            )))
        }
    }
}

/// 合并成功后的临时文件替换到最终路径；失败时清理临时文件。
fn move_merged_into_place(merged: &Path, output: &Path) -> Result<(), EncodeError> {
    move_into_place(merged, output).map_err(|err| {
        let _ = fs::remove_file(merged);
        EncodeError::AudioMerge(format!("输出视频时失败：{err}"))
    })
}

fn run_merge(
    ffmpeg: &Path,
    video: &Path,
    input: &Path,
    output: &Path,
    audio_args: &[&str],
) -> Result<(), String> {
    let mut args: Vec<OsString> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-y".into(),
        "-i".into(),
        video.as_os_str().to_owned(),
        "-i".into(),
        input.as_os_str().to_owned(),
        "-map".into(),
        "0:v:0".into(),
        "-map".into(),
        "1:a:0".into(),
        "-c:v".into(),
        "copy".into(),
    ];
    args.extend(audio_args.iter().map(OsString::from));
    args.push("-shortest".into());
    args.push(output.as_os_str().to_owned());

    let captured =
        subproc::run_capture(ffmpeg, &args, MERGE_TIMEOUT).map_err(|err| err.to_string())?;
    if captured.status.success() {
        Ok(())
    } else {
        Err(tail_string(&captured.stderr, STDERR_TAIL_CHARS))
    }
}

/// 同目录把临时文件移动到最终路径。
///
/// Unix 用 `rename`（原子覆盖）；Windows 用 `MoveFileExW(REPLACE_EXISTING)`，
/// 避免"先删目标再改名"在失败时丢掉用户原有输出。
fn move_into_place(temp: &Path, output: &Path) -> io::Result<()> {
    replace_file(temp, output)
}

#[cfg(not(windows))]
fn replace_file(temp: &Path, output: &Path) -> io::Result<()> {
    fs::rename(temp, output)
}

#[cfg(windows)]
fn replace_file(temp: &Path, output: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }
    let from = wide(temp);
    let to = wide(output);
    // SAFETY: 两个参数都是以 NUL 结尾的宽字符串，调用期间有效。
    let ok = unsafe {
        MoveFileExW(
            from.as_ptr(),
            to.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// 用 lavfi 生成测试样片（可选正弦音轨），供自检与端到端测试使用。
pub fn generate_sample_video(
    ffmpeg: &Path,
    path: &Path,
    size: (u32, u32),
    duration: f64,
    fps: u32,
    with_audio: bool,
) -> Result<(), EncodeError> {
    let (width, height) = size;
    let mut args: Vec<OsString> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-y".into(),
        "-f".into(),
        "lavfi".into(),
        "-i".into(),
        format!("testsrc2=duration={duration}:size={width}x{height}:rate={fps}").into(),
    ];
    if with_audio {
        args.push("-f".into());
        args.push("lavfi".into());
        args.push("-i".into());
        args.push(format!("sine=frequency=440:duration={duration}").into());
    }
    args.extend(
        [
            "-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "23", "-preset", "medium",
        ]
        .iter()
        .map(OsString::from),
    );
    if with_audio {
        args.extend(
            ["-c:a", "aac", "-b:a", "128k", "-shortest"]
                .iter()
                .map(OsString::from),
        );
    }
    args.push(path.as_os_str().to_owned());

    let captured = subproc::run_capture(ffmpeg, &args, MERGE_TIMEOUT)
        .map_err(|err| EncodeError::Spawn(err.to_string()))?;
    if captured.status.success() {
        Ok(())
    } else {
        Err(EncodeError::Encoder(format!(
            "生成样片失败：{}",
            tail_string(&captured.stderr, STDERR_TAIL_CHARS)
        )))
    }
}

// ---------------------------------------------------------------------------
// 辅助函数
// ---------------------------------------------------------------------------

fn spawn_stderr_reader(mut stderr: std::process::ChildStderr) -> JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        buf
    })
}

fn tail_string(bytes: &[u8], max_chars: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    let count = text.chars().count();
    if count <= max_chars {
        text.into_owned()
    } else {
        text.chars().skip(count - max_chars).collect()
    }
}

fn format_fps(fps: f64) -> String {
    if fps.fract().abs() < 1e-9 {
        format!("{}", fps as u64)
    } else {
        format!("{fps:.6}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_size_scales_and_aligns_even() {
        assert_eq!(output_size(640, 360, 1.0), (640, 360));
        assert_eq!(output_size(641, 361, 1.0), (642, 362));
        assert_eq!(output_size(640, 360, 0.5), (320, 180));
        // Python round 为银行家舍入：320.5 -> 320、180.5 -> 180。
        assert_eq!(output_size(641, 361, 0.5), (320, 180));
        // scale=0 与旧版一样表示不缩放。
        assert_eq!(output_size(640, 360, 0.0), (640, 360));
    }

    #[test]
    fn even_up_aligns_only_when_needed() {
        assert_eq!(even_up(2), 2);
        assert_eq!(even_up(641), 642);
        assert_eq!(even_up(642), 642);
        assert_eq!(even_up(1), 2);
    }

    #[test]
    fn frame_len_multiplies_rgb() {
        assert_eq!(frame_len(64, 32).unwrap(), 64 * 32 * 3);
    }

    #[test]
    fn format_fps_keeps_ntsc_values() {
        assert_eq!(format_fps(30.0), "30");
        assert_eq!(format_fps(29.97), "29.970000");
    }

    #[test]
    fn tail_string_is_char_safe() {
        assert_eq!(
            tail_string("帧".repeat(1000).as_bytes(), 10),
            "帧".repeat(10)
        );
    }
}
