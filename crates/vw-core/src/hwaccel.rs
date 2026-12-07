// SPDX-License-Identifier: GPL-3.0-or-later
//! 硬件编解码支持：GPU 编码器探测、编码/解码参数生成。
//!
//! 与 0.x（`app/core/hwaccel.py`）一一对应：
//!
//! - [`detect_encoders`]：先看 ffmpeg `-encoders` 名单快速过滤（未编译的
//!   候选零成本跳过），再对每个候选做一次极短样片实测，验证驱动/设备真的
//!   可用；结果按 ffmpeg 二进制指纹缓存到磁盘（进程内再加一层）。
//! - [`resolve_encode`]：把统一的 CRF / 预设语义映射到各硬件编码器的等价
//!   参数；不可用时 `auto` 自动回退 libx264，显式指定则报错（不静默回退）。
//! - [`build_decode_input_params`]：硬件解码的 ffmpeg 输入参数。
//!
//! 为什么必须实测：`-encoders` 只说明二进制里编译了该编码器，并不代表本机
//! 有对应设备。例如 BtbN 的 GPL 静态构建同时包含 NVENC / QSV / AMF，而在
//! 只有 NVIDIA 卡的机器上后两者能在名单里查到、一跑就失败。
//!
//! 任何硬件编码器不可用都不会让功能失效：`auto` 永远能回退 libx264，只有
//! 用户显式指定不可用的编码器时才报错（便于发现配置错误）。

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::json;

use crate::subproc;

/// CPU 回退编码器。
pub const LIBX264: &str = "libx264";

/// 单个硬件编码器（家族）的静态描述。
#[derive(Debug, Clone, Copy)]
pub struct HwEncoder {
    /// 内部 id：`nvenc` / `qsv` / `amf` / `d3d12va` / `mf`
    pub id: &'static str,
    /// 显示名（中文）
    pub name: &'static str,
    /// 支持的视频编码（`h264` / `hevc` / `av1`）
    pub codecs: &'static [&'static str],
}

/// 硬件编码器注册表（顺序即 `-encoders` 实测顺序）。
pub const ENC_REGISTRY: &[HwEncoder] = &[
    HwEncoder {
        id: "nvenc",
        name: "NVIDIA NVENC",
        codecs: &["h264", "hevc", "av1"],
    },
    HwEncoder {
        id: "qsv",
        name: "Intel QSV",
        codecs: &["h264", "hevc", "av1"],
    },
    HwEncoder {
        id: "amf",
        name: "AMD AMF",
        codecs: &["h264", "hevc", "av1"],
    },
    HwEncoder {
        id: "d3d12va",
        name: "Microsoft D3D12VA",
        codecs: &["hevc"],
    },
    HwEncoder {
        id: "mf",
        name: "Microsoft MediaFoundation",
        codecs: &["h264", "hevc"],
    },
];

/// `auto` 模式下的候选优先级（NVENC > QSV > AMF > D3D12VA > MF）。
pub const AUTO_ORDER: [&str; 5] = ["nvenc", "qsv", "amf", "d3d12va", "mf"];

/// 可用的硬件编码器 id（与 CLI / GUI 可选值一致）。
pub const HW_ENCODER_IDS: [&str; 7] = ["auto", "none", "nvenc", "qsv", "amf", "d3d12va", "mf"];

/// 支持输出到硬件编码器的视频编码（libx264 固定输出 H.264）。
pub const HW_CODECS: [&str; 2] = ["h264", "hevc"];

/// 按内部 id 查注册表项。
pub fn enc_info(id: &str) -> Option<&'static HwEncoder> {
    ENC_REGISTRY.iter().find(|enc| enc.id == id)
}

// ---------------------------------------------------------------------------
// 探测结果缓存
// ---------------------------------------------------------------------------

/// ffmpeg 二进制指纹：路径 + 大小 + 修改时间。驱动或 ffmpeg 升级后自动失效。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Fingerprint {
    path: String,
    size: u64,
    mtime: u64,
}

impl Fingerprint {
    fn of(ffmpeg: &Path) -> Self {
        let path = fs::canonicalize(ffmpeg).unwrap_or_else(|_| ffmpeg.to_path_buf());
        let (size, mtime) = fs::metadata(&path)
            .map(|meta| {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map(|elapsed| elapsed.as_secs())
                    .unwrap_or(0);
                (meta.len(), mtime)
            })
            .unwrap_or((0, 0));
        Self {
            path: path.to_string_lossy().into_owned(),
            size,
            mtime,
        }
    }
}

/// 进程内缓存：批量并行处理时多个线程共用同一份探测结果。
#[derive(Default)]
struct ProcessCache {
    fingerprint: Option<Fingerprint>,
    available: BTreeMap<String, Vec<String>>,
    decoder_fingerprint: Option<Fingerprint>,
    decoder_summary: String,
}

static CACHE: Mutex<Option<ProcessCache>> = Mutex::new(None);

fn cache_lock() -> MutexGuard<'static, Option<ProcessCache>> {
    CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ---------------------------------------------------------------------------
// 编码器探测
// ---------------------------------------------------------------------------

/// 探测当前机器可用的硬件编码器：`{编码器 id: 可用的视频编码}`。
///
/// 先查进程内缓存，再查磁盘缓存（按 ffmpeg 二进制指纹），都没有才真探测。
/// 探测本身要跑若干次极短编码（首次可能数秒），之后同一二进制不再重测。
pub fn detect_encoders(ffmpeg: &Path) -> BTreeMap<String, Vec<String>> {
    let key = Fingerprint::of(ffmpeg);
    let mut guard = cache_lock();
    if let Some(cache) = guard.as_ref()
        && cache.fingerprint.as_ref() == Some(&key)
    {
        return cache.available.clone();
    }

    let available = match load_disk_cache(&key) {
        Some(cached) => cached,
        None => {
            let fresh = detect_fresh(ffmpeg);
            // 空结果不落盘：探测存在瞬时失败（如 NVENC 会话偶发建不起来），
            // 一旦把"没有硬件编码器"持久化，会在此后所有会话里一直命中；
            // 真无硬件的机器每次会话多花一次探测，换取瞬时故障不固化。
            if !fresh.is_empty() {
                save_disk_cache(&key, &fresh);
            }
            fresh
        }
    };

    match guard.as_mut() {
        Some(cache) => {
            cache.fingerprint = Some(key);
            cache.available = available.clone();
        }
        None => {
            *guard = Some(ProcessCache {
                fingerprint: Some(key),
                available: available.clone(),
                ..ProcessCache::default()
            });
        }
    }
    available
}

/// 完整探测：名单过滤 + 每个候选一次实测编码。
fn detect_fresh(ffmpeg: &Path) -> BTreeMap<String, Vec<String>> {
    let builtin = encoder_names(ffmpeg);
    let mut available = BTreeMap::new();
    for enc in ENC_REGISTRY {
        let mut ok_codecs = Vec::new();
        for vcodec in enc.codecs {
            let name = format!("{vcodec}_{}", enc.id);
            if builtin.contains(&name) && test_encoder(ffmpeg, &name) {
                ok_codecs.push((*vcodec).to_string());
            }
        }
        if !ok_codecs.is_empty() {
            available.insert(enc.id.to_string(), ok_codecs);
        }
    }
    available
}

/// 读取 `ffmpeg -encoders` 的完整编码器名集合。
fn encoder_names(ffmpeg: &Path) -> BTreeSet<String> {
    let Ok(captured) = subproc::run_capture(
        ffmpeg,
        ["-hide_banner", "-encoders"],
        Duration::from_secs(60),
    ) else {
        return BTreeSet::new();
    };
    let mut names = BTreeSet::new();
    for line in captured.stdout_lossy().lines() {
        let mut fields = line.split_whitespace();
        let Some(_flags) = fields.next() else {
            continue;
        };
        let Some(name) = fields.next() else {
            continue;
        };
        names.insert(name.to_string());
    }
    names
}

/// 对指定 ffmpeg 编码器做一次极短样片实测编码，验证驱动/设备可用。
fn test_encoder(ffmpeg: &Path, codec_name: &str) -> bool {
    let out = env::temp_dir().join(format!(
        "vw_hwprobe_{}_{}_{}.mp4",
        std::process::id(),
        codec_name,
        nonce()
    ));
    let args: Vec<OsString> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-y".into(),
        "-f".into(),
        "lavfi".into(),
        "-i".into(),
        "testsrc2=duration=0.4:size=320x240:rate=25".into(),
        "-c:v".into(),
        codec_name.into(),
        "-b:v".into(),
        "400k".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        out.clone().into_os_string(),
    ];
    let encoded = matches!(
        subproc::run_capture(ffmpeg, args, Duration::from_secs(30)),
        Ok(captured) if captured.status.success()
    );
    let produced = fs::metadata(&out).is_ok_and(|meta| meta.len() > 0);
    let _ = fs::remove_file(&out);
    encoded && produced
}

/// 进程内唯一后缀（探测临时文件名用）。
fn nonce() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

// ---------------------------------------------------------------------------
// 磁盘缓存
// ---------------------------------------------------------------------------

fn cache_file() -> Option<PathBuf> {
    directories::ProjectDirs::from("io.github", "illagerCPR", "video-watermark")
        .map(|dirs| dirs.config_dir().join("hw_encoders.json"))
}

/// 读取磁盘缓存；指纹不匹配或内容损坏返回 `None`。
fn load_disk_cache(key: &Fingerprint) -> Option<BTreeMap<String, Vec<String>>> {
    load_disk_cache_from(&cache_file()?, key)
}

fn load_disk_cache_from(path: &Path, key: &Fingerprint) -> Option<BTreeMap<String, Vec<String>>> {
    let text = fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let file_key = value.get("key")?.as_array()?;
    let same_key = file_key.len() == 3
        && file_key[0].as_str() == Some(key.path.as_str())
        && file_key[1].as_u64() == Some(key.size)
        && file_key[2].as_u64() == Some(key.mtime);
    if !same_key {
        return None;
    }

    let mut available = BTreeMap::new();
    for (id, codecs) in value.get("encoders")?.as_object()? {
        let Some(enc) = enc_info(id) else { continue };
        let Some(list) = codecs.as_array() else {
            continue;
        };
        let kept: Vec<String> = list
            .iter()
            .filter_map(|codec| codec.as_str())
            .filter(|codec| enc.codecs.contains(codec))
            .map(str::to_string)
            .collect();
        if !kept.is_empty() {
            available.insert(enc.id.to_string(), kept);
        }
    }
    (!available.is_empty()).then_some(available)
}

/// 写入磁盘缓存（原子写；尽力而为，失败静默忽略）。
fn save_disk_cache(key: &Fingerprint, available: &BTreeMap<String, Vec<String>>) {
    let Some(path) = cache_file() else {
        return;
    };
    save_disk_cache_to(&path, key, available);
}

fn save_disk_cache_to(path: &Path, key: &Fingerprint, available: &BTreeMap<String, Vec<String>>) {
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let value = json!({
        "key": [&key.path, key.size, key.mtime],
        "encoders": available,
    });
    let Ok(bytes) = serde_json::to_vec_pretty(&value) else {
        return;
    };
    let tmp = path.with_file_name(format!(
        ".hw_encoders.{}.{}.tmp",
        std::process::id(),
        nonce()
    ));
    if fs::write(&tmp, bytes).is_err() {
        let _ = fs::remove_file(&tmp);
        return;
    }
    if crate::encoder::replace_file(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

// ---------------------------------------------------------------------------
// 人类可读描述
// ---------------------------------------------------------------------------

/// 可用硬件编码器 + 硬件解码器的人类可读描述（GUI 提示与错误信息用）。
pub fn describe_available(ffmpeg: &Path) -> String {
    let available = detect_encoders(ffmpeg);
    let mut msg = if available.is_empty() {
        let mut msg = String::from("未检测到可用硬件编码器（将使用 CPU 编码 libx264）");
        if !cfg!(windows) {
            msg.push_str(
                "\nLinux 可安装系统 ffmpeg 启用 GPU 编码（sudo apt install ffmpeg），软件会自动切换使用",
            );
            msg.push_str("；AMD/Intel 的 VAAPI 编码暂不支持（见 README 已知限制）");
        }
        msg
    } else {
        let parts: Vec<String> = AUTO_ORDER
            .iter()
            .filter_map(|id| {
                let codecs = available.get(*id)?;
                let name = enc_info(id).map(|enc| enc.name).unwrap_or(id);
                Some(format!("{name}（{}）", codecs.join("/")))
            })
            .collect();
        format!("检测到可用硬件编码器：{}", parts.join("、"))
    };
    msg.push_str(&format!("\n硬件解码器：{}", hw_decoder_summary(ffmpeg)));
    msg.push_str("\n（导出时 -hwaccel auto 自动协商硬解，失败自动回退软件解码）");
    msg
}

// 硬件解码器族：解码器名后缀 -> 显示名（h264_cuvid / hevc_qsv / h264_vaapi …）。
const DEC_FAMILY_NAMES: &[(&str, &str)] = &[
    ("cuvid", "NVIDIA NVDEC"),
    ("nvdec", "NVIDIA NVDEC"),
    ("qsv", "Intel QSV"),
    ("vaapi", "VAAPI"),
    ("mf", "MediaFoundation"),
    ("d3d11va", "D3D11VA"),
    ("d3d12va", "D3D12VA"),
    ("mediacodec", "MediaCodec"),
];

// `-hwaccels` 方法（VAAPI/CUDA 等解码走 hwaccel 机制、没有独立的解码器名，
// 只看 `-decoders` 会漏报 AMD/Intel）-> 显示名。
const HWACCEL_METHOD_NAMES: &[(&str, &str)] = &[
    ("cuda", "NVIDIA NVDEC"),
    ("qsv", "Intel QSV"),
    ("vaapi", "VAAPI"),
    ("d3d11va", "D3D11VA"),
    ("d3d12va", "D3D12VA"),
    ("mediacodec", "MediaCodec"),
    ("videotoolbox", "VideoToolbox"),
    ("vdpau", "VDPAU"),
];

// 摘要输出顺序。
const DEC_FAMILY_ORDER: [&str; 9] = [
    "NVIDIA NVDEC",
    "Intel QSV",
    "VAAPI",
    "MediaFoundation",
    "D3D11VA",
    "D3D12VA",
    "VideoToolbox",
    "VDPAU",
    "MediaCodec",
];

fn family_of_suffix(suffix: &str) -> Option<&'static str> {
    DEC_FAMILY_NAMES
        .iter()
        .find(|(name, _)| *name == suffix)
        .map(|(_, family)| *family)
}

/// 当前 ffmpeg 二进制已编译的硬件解码器名（排序去重）。
///
/// 只解析 `-decoders` 名单、不逐个实测：导出时的硬解由 `-hwaccel auto`
/// 自动协商（失败自动回退软解），这里只负责把"有哪些"报告给用户。
fn hw_decoder_names(ffmpeg: &Path) -> Vec<String> {
    let Ok(captured) = subproc::run_capture(
        ffmpeg,
        ["-hide_banner", "-decoders"],
        Duration::from_secs(60),
    ) else {
        return Vec::new();
    };
    parse_decoder_names(&captured.stdout_lossy())
}

fn parse_decoder_names(text: &str) -> Vec<String> {
    let mut names = BTreeSet::new();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let Some(_flags) = fields.next() else {
            continue;
        };
        let Some(name) = fields.next() else {
            continue;
        };
        let Some((_, suffix)) = name.rsplit_once('_') else {
            continue;
        };
        if family_of_suffix(suffix).is_some() {
            names.insert(name.to_string());
        }
    }
    names.into_iter().collect()
}

fn hwaccel_methods(ffmpeg: &Path) -> BTreeSet<&'static str> {
    let Ok(captured) = subproc::run_capture(
        ffmpeg,
        ["-hide_banner", "-hwaccels"],
        Duration::from_secs(60),
    ) else {
        return BTreeSet::new();
    };
    parse_hwaccels(&captured.stdout_lossy())
}

fn parse_hwaccels(text: &str) -> BTreeSet<&'static str> {
    let mut methods = BTreeSet::new();
    for line in text.lines() {
        let item = line.trim();
        if item.is_empty() || item.contains(' ') || item.contains(':') {
            continue;
        }
        if let Some((name, _)) = HWACCEL_METHOD_NAMES.iter().find(|(name, _)| *name == item) {
            methods.insert(*name);
        }
    }
    methods
}

/// 按解码器族归并的人类可读摘要。
pub fn hw_decoder_summary(ffmpeg: &Path) -> String {
    let key = Fingerprint::of(ffmpeg);
    let mut guard = cache_lock();
    if let Some(cache) = guard.as_ref()
        && cache.decoder_fingerprint.as_ref() == Some(&key)
    {
        return cache.decoder_summary.clone();
    }

    let summary = summarize_decoders(&hw_decoder_names(ffmpeg), &hwaccel_methods(ffmpeg));
    match guard.as_mut() {
        Some(cache) => {
            cache.decoder_fingerprint = Some(key);
            cache.decoder_summary = summary.clone();
        }
        None => {
            *guard = Some(ProcessCache {
                decoder_fingerprint: Some(key),
                decoder_summary: summary.clone(),
                ..ProcessCache::default()
            });
        }
    }
    summary
}

/// 归并具名解码器与 hwaccel 方法，生成"族（编码）"摘要。
fn summarize_decoders(names: &[String], methods: &BTreeSet<&'static str>) -> String {
    let mut families: BTreeMap<&'static str, BTreeSet<String>> = BTreeMap::new();
    for name in names {
        let Some((codec, suffix)) = name.rsplit_once('_') else {
            continue;
        };
        if let Some(family) = family_of_suffix(suffix) {
            families
                .entry(family)
                .or_default()
                .insert(codec.to_string());
        }
    }
    for method in methods {
        if let Some(family) = family_of_suffix(method) {
            families.entry(family).or_default();
        }
    }
    if families.is_empty() {
        return "无（将使用软件解码）".to_string();
    }

    let mut parts = Vec::new();
    for family in DEC_FAMILY_ORDER {
        let Some(codecs) = families.get(family) else {
            continue;
        };
        if codecs.is_empty() {
            parts.push(family.to_string());
        } else {
            let codecs = codecs.iter().cloned().collect::<Vec<_>>().join("/");
            parts.push(format!("{family}（{codecs}）"));
        }
    }
    parts.join("、")
}

// ---------------------------------------------------------------------------
// 编码参数映射
// ---------------------------------------------------------------------------

/// x264 预设名 -> 各硬件编码器的等价预设（nvenc/qsv/amf/mf）。
fn hw_presets(preset: &str) -> (&'static str, &'static str, &'static str, &'static str) {
    match preset.to_ascii_lowercase().as_str() {
        "ultrafast" => ("p1", "veryfast", "speed", "speed"),
        "superfast" => ("p2", "veryfast", "speed", "speed"),
        "veryfast" => ("p3", "veryfast", "speed", "speed"),
        "faster" => ("p4", "faster", "speed", "speed"),
        "fast" => ("p4", "fast", "balanced", "speed"),
        "slow" => ("p6", "slow", "quality", "balanced"),
        "slower" => ("p6", "slower", "quality", "quality"),
        "veryslow" => ("p7", "veryslow", "quality", "quality"),
        // "medium" 与未知预设都走 medium 映射（与旧版 fallback 一致）。
        _ => ("p5", "medium", "balanced", "balanced"),
    }
}

/// 把 x264 CRF（0~51，越小越好）近似换算成码率，供不支持质量参数的编码器用。
///
/// 经验公式：以 1080p30@crf23≈4Mbps 为基准，crf 每降 6 档码率翻倍。
fn estimate_bitrate(width: u32, height: u32, fps: f64, crf: u8) -> String {
    let factor = 2f64.powf((23.0 - f64::from(crf)) / 6.0);
    let kbps = 0.07 * f64::from(width) * f64::from(height) * fps / 1000.0 * factor;
    format!("{}k", kbps.max(200.0) as u64)
}

/// 生成某硬件编码器与视频编码对应的 ffmpeg 输出参数（CRF/预设映射）。
#[allow(clippy::too_many_arguments)]
pub fn build_hw_output_params(
    enc_id: &str,
    _vcodec: &str,
    crf: u8,
    preset: &str,
    width: u32,
    height: u32,
    fps: f64,
) -> Vec<String> {
    let crf = crf.min(51);
    let crf_text = crf.to_string();
    // mf 不用预设（旧版也是按码率编码），其余三个各取自己的等价预设。
    let (nvenc, qsv, amf, _mf) = hw_presets(preset);
    match enc_id {
        // 恒定 QP 最贴近 CRF 的"恒定质量"语义，且实测比 -rc vbr -cq 快数倍。
        "nvenc" => vec![
            "-rc".into(),
            "constqp".into(),
            "-qp".into(),
            crf_text,
            "-preset".into(),
            nvenc.into(),
        ],
        "qsv" => vec![
            "-global_quality".into(),
            crf_text,
            "-preset".into(),
            qsv.into(),
        ],
        "amf" => vec![
            "-quality".into(),
            amf.into(),
            "-rc".into(),
            "cqp".into(),
            "-qp_i".into(),
            crf_text.clone(),
            "-qp_p".into(),
            crf_text,
        ],
        "d3d12va" => vec!["-rc".into(), "vbr".into(), "-qp".into(), crf_text],
        "mf" => vec!["-b:v".into(), estimate_bitrate(width, height, fps, crf)],
        _ => Vec::new(),
    }
}

/// 硬件解码的 ffmpeg 输入参数；`enable == false` 返回空列表（纯软件解码）。
///
/// `-hwaccel auto` 自动挑选 cuda / qsv / d3d11va 等，只加速解码环节；输出
/// 仍经 rawvideo 转回 RGB 帧，行为与软解一致（失败由调用方回退）。
pub fn build_decode_input_params(enable: bool) -> Vec<&'static str> {
    if enable {
        vec!["-hwaccel", "auto"]
    } else {
        Vec::new()
    }
}

/// 解析阶段的失败原因；对外错误文案需要探测详情，故在 [`resolve_encode`] 里拼装。
#[derive(Debug)]
enum ResolveIssue {
    Unknown(String),
    Unavailable { name: &'static str, vcodec: String },
}

/// 只认 `hevc`，其他一律按 H.264（与旧版 `vcodec not in HW_CODECS` 一致）。
fn normalize_codec(vcodec: &str) -> &'static str {
    if vcodec.trim().eq_ignore_ascii_case("hevc") {
        "hevc"
    } else {
        "h264"
    }
}

fn libx264_encode(crf: u8, preset: &str) -> (String, Vec<String>) {
    let preset = if preset.is_empty() { "medium" } else { preset };
    (
        LIBX264.to_string(),
        vec![
            "-crf".to_string(),
            crf.min(51).to_string(),
            "-preset".to_string(),
            preset.to_string(),
        ],
    )
}

/// 纯选择逻辑（不探测）：给定可用表，返回 `(编码器名, 输出参数)`。
#[allow(clippy::too_many_arguments)]
fn resolve_with(
    available: &BTreeMap<String, Vec<String>>,
    hw_encoder: &str,
    vcodec: &str,
    crf: u8,
    preset: &str,
    width: u32,
    height: u32,
    fps: f64,
) -> Result<(String, Vec<String>), ResolveIssue> {
    if hw_encoder.is_empty() || hw_encoder == "none" {
        return Ok(libx264_encode(crf, preset));
    }

    if hw_encoder == "auto" {
        for id in AUTO_ORDER {
            let Some(codecs) = available.get(id) else {
                continue;
            };
            if codecs.iter().any(|codec| codec == vcodec) {
                return Ok((
                    format!("{vcodec}_{id}"),
                    build_hw_output_params(id, vcodec, crf, preset, width, height, fps),
                ));
            }
        }
        return Ok(libx264_encode(crf, preset));
    }

    let Some(enc) = enc_info(hw_encoder) else {
        return Err(ResolveIssue::Unknown(hw_encoder.to_string()));
    };
    let supported = enc.codecs.contains(&vcodec)
        && available
            .get(enc.id)
            .is_some_and(|codecs| codecs.iter().any(|codec| codec == vcodec));
    if !supported {
        return Err(ResolveIssue::Unavailable {
            name: enc.name,
            vcodec: vcodec.to_string(),
        });
    }
    Ok((
        format!("{vcodec}_{}", enc.id),
        build_hw_output_params(enc.id, vcodec, crf, preset, width, height, fps),
    ))
}

/// 返回 `(ffmpeg 编码器名, 输出参数)`；不可用或失败时回退 libx264。
///
/// - `hw_encoder`：`auto` / `none` / 编码器 id（nvenc/qsv/amf/d3d12va/mf）
/// - `vcodec`：`h264` / `hevc`（仅硬件编码器生效；libx264 固定输出 H.264）
///
/// `none` 直接返回 libx264 且不探测；`auto` 按优先级挑第一个可用的硬件
/// 编码器、都不行则回退；显式指定不可用的编码器返回带探测详情的错误。
#[allow(clippy::too_many_arguments)]
pub fn resolve_encode(
    ffmpeg: &Path,
    hw_encoder: &str,
    vcodec: &str,
    crf: u8,
    preset: &str,
    width: u32,
    height: u32,
    fps: f64,
) -> Result<(String, Vec<String>), String> {
    let hw_encoder = hw_encoder.trim().to_ascii_lowercase();
    let vcodec = normalize_codec(vcodec);
    if hw_encoder.is_empty() || hw_encoder == "none" {
        return Ok(libx264_encode(crf, preset));
    }

    let available = detect_encoders(ffmpeg);
    match resolve_with(
        &available,
        &hw_encoder,
        vcodec,
        crf,
        preset,
        width,
        height,
        fps,
    ) {
        Ok(result) => Ok(result),
        Err(ResolveIssue::Unknown(id)) => Err(format!("未知硬件编码器：{id}")),
        Err(ResolveIssue::Unavailable { name, vcodec }) => {
            let exe = fs::canonicalize(ffmpeg).unwrap_or_else(|_| ffmpeg.to_path_buf());
            Err(format!(
                "{name} 硬件编码器不可用（{vcodec}）。当前可用：{}。请改用 auto 或关闭硬件编码。\n当前 ffmpeg：{}",
                describe_available(ffmpeg),
                exe.display()
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn available(pairs: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
        pairs
            .iter()
            .map(|(id, codecs)| {
                (
                    (*id).to_string(),
                    codecs.iter().map(|codec| (*codec).to_string()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn registry_matches_legacy_metadata() {
        assert_eq!(AUTO_ORDER, ["nvenc", "qsv", "amf", "d3d12va", "mf"]);
        assert_eq!(HW_ENCODER_IDS.len(), 7);
        assert_eq!(HW_CODECS, ["h264", "hevc"]);
        let d3d12va = enc_info("d3d12va").expect("d3d12va 应在注册表");
        assert_eq!(d3d12va.codecs, ["hevc"]);
        assert!(enc_info("bogus").is_none());
    }

    #[test]
    fn nvenc_uses_constant_qp_and_preset_mapping() {
        let params = build_hw_output_params("nvenc", "h264", 23, "medium", 1920, 1080, 30.0);
        assert_eq!(
            params,
            ["-rc", "constqp", "-qp", "23", "-preset", "p5"]
                .map(str::to_string)
                .to_vec()
        );
        let params = build_hw_output_params("nvenc", "hevc", 18, "veryslow", 1280, 720, 30.0);
        assert_eq!(params[3], "18");
        assert_eq!(params[5], "p7");
    }

    #[test]
    fn other_encoders_map_crf_to_their_own_parameters() {
        assert_eq!(
            build_hw_output_params("qsv", "h264", 20, "fast", 640, 360, 25.0),
            ["-global_quality", "20", "-preset", "fast"]
                .map(str::to_string)
                .to_vec()
        );
        assert_eq!(
            build_hw_output_params("amf", "h264", 21, "slow", 640, 360, 25.0),
            [
                "-quality", "quality", "-rc", "cqp", "-qp_i", "21", "-qp_p", "21"
            ]
            .map(str::to_string)
            .to_vec()
        );
        assert_eq!(
            build_hw_output_params("d3d12va", "hevc", 22, "medium", 640, 360, 25.0),
            ["-rc", "vbr", "-qp", "22"].map(str::to_string).to_vec()
        );
    }

    #[test]
    fn crf_is_clamped_and_unknown_preset_falls_back_to_medium() {
        assert_eq!(
            build_hw_output_params("nvenc", "h264", 200, "bogus", 640, 360, 25.0)[3],
            "51"
        );
        assert_eq!(
            build_hw_output_params("nvenc", "h264", 23, "bogus", 640, 360, 25.0)[5],
            "p5"
        );
    }

    #[test]
    fn mf_estimates_bitrate_from_crf() {
        let params = build_hw_output_params("mf", "h264", 23, "medium", 1920, 1080, 30.0);
        assert_eq!(params[0], "-b:v");
        let kbps: u64 = params[1]
            .trim_end_matches('k')
            .parse()
            .expect("码率应为数字 k");
        assert!(
            (4300..4400).contains(&kbps),
            "1080p30/crf23 估算异常：{kbps}"
        );
        let floor = build_hw_output_params("mf", "h264", 51, "medium", 16, 16, 1.0);
        assert_eq!(floor[1], "200k", "极低码率应被抬到 200k");
    }

    #[test]
    fn auto_prefers_nvenc_then_falls_back_to_libx264() {
        let avail = available(&[("nvenc", &["h264", "hevc"]), ("qsv", &["h264"])]);
        let (codec, params) = resolve_with(&avail, "auto", "h264", 23, "medium", 640, 360, 25.0)
            .expect("auto 应选中 nvenc");
        assert_eq!(codec, "h264_nvenc");
        assert_eq!(params[1], "constqp");

        let (codec, params) =
            resolve_with(&available(&[]), "auto", "hevc", 20, "slow", 640, 360, 25.0)
                .expect("无硬件时应回退");
        assert_eq!(codec, LIBX264);
        assert_eq!(
            params,
            ["-crf", "20", "-preset", "slow"]
                .map(str::to_string)
                .to_vec()
        );
    }

    #[test]
    fn auto_skips_encoders_without_requested_codec() {
        let avail = available(&[("d3d12va", &["hevc"]), ("mf", &["h264"])]);
        let (codec, _) =
            resolve_with(&avail, "auto", "h264", 23, "medium", 640, 360, 25.0).expect("应选中 mf");
        assert_eq!(codec, "h264_mf");
        let (codec, _) = resolve_with(&avail, "auto", "hevc", 23, "medium", 640, 360, 25.0)
            .expect("应选中 d3d12va");
        assert_eq!(codec, "hevc_d3d12va");
    }

    #[test]
    fn explicit_unavailable_or_unknown_encoder_is_an_error() {
        let avail = available(&[("nvenc", &["h264"])]);
        assert!(matches!(
            resolve_with(&avail, "qsv", "h264", 23, "medium", 640, 360, 25.0),
            Err(ResolveIssue::Unavailable { .. })
        ));
        assert!(matches!(
            resolve_with(&avail, "nvenc", "hevc", 23, "medium", 640, 360, 25.0),
            Err(ResolveIssue::Unavailable { .. })
        ));
        assert!(matches!(
            resolve_with(&avail, "bogus", "h264", 23, "medium", 640, 360, 25.0),
            Err(ResolveIssue::Unknown(id)) if id == "bogus"
        ));
    }

    #[test]
    fn none_and_empty_hw_encoder_use_libx264() {
        // 空白由公开入口 `resolve_encode` 先 trim，这里只测已归一化的取值。
        let avail = available(&[("nvenc", &["h264"])]);
        for hw in ["none", ""] {
            let (codec, params) =
                resolve_with(&avail, hw, "hevc", 25, "", 640, 360, 25.0).expect("应回退 CPU");
            assert_eq!(codec, LIBX264);
            assert_eq!(params[1], "25");
            assert_eq!(params[3], "medium");
        }
    }

    #[test]
    fn decode_params_toggle_hwaccel() {
        assert_eq!(build_decode_input_params(true), ["-hwaccel", "auto"]);
        assert!(build_decode_input_params(false).is_empty());
    }

    #[test]
    fn parses_decoder_names_and_hwaccel_methods() {
        let text = "\
 V..... h264_cuvid           Nvidia CUVID H264 decoder (codec h264)
 V..... h264_qsv             H264 video decoder (codec h264)
 V..... libdav1d             dav1d AV1 decoder
 V..... h264_vaapi           H264 (VAAPI) (codec h264)
 V..... h264                  H.264 / AVC
";
        assert_eq!(
            parse_decoder_names(text),
            ["h264_cuvid", "h264_qsv", "h264_vaapi"]
                .map(str::to_string)
                .to_vec()
        );
        let methods = parse_hwaccels("Hardware acceleration methods:\ncuda\nvaapi\nqsv\ndrm\n");
        assert_eq!(methods, ["cuda", "qsv", "vaapi"].into_iter().collect());
    }

    #[test]
    fn decoder_summary_merges_families_and_methods() {
        let names = vec![
            "h264_cuvid".to_string(),
            "hevc_cuvid".to_string(),
            "h264_qsv".to_string(),
        ];
        let methods: BTreeSet<&str> = ["vaapi"].into_iter().collect();
        assert_eq!(
            summarize_decoders(&names, &methods),
            "NVIDIA NVDEC（h264/hevc）、Intel QSV（h264）、VAAPI"
        );
        assert_eq!(
            summarize_decoders(&[], &BTreeSet::new()),
            "无（将使用软件解码）"
        );
    }

    #[test]
    fn disk_cache_roundtrip_and_key_mismatch() {
        let dir = env::temp_dir().join(format!("vw_hwcache_{}_{}", std::process::id(), nonce()));
        fs::create_dir_all(&dir).expect("创建临时目录");
        let path = dir.join("hw_encoders.json");
        let key = Fingerprint {
            path: "/opt/ffmpeg".to_string(),
            size: 123,
            mtime: 456,
        };
        let encoders = available(&[("nvenc", &["h264", "hevc"])]);
        save_disk_cache_to(&path, &key, &encoders);
        assert_eq!(load_disk_cache_from(&path, &key), Some(encoders));

        let mut other = key.clone();
        other.mtime += 1;
        assert_eq!(load_disk_cache_from(&path, &other), None);

        let mut filtered = key.clone();
        filtered.size = 124;
        assert_eq!(load_disk_cache_from(&path, &filtered), None);
        let _ = fs::remove_dir_all(&dir);
    }
}
