// SPDX-License-Identifier: GPL-3.0-or-later
//! ffmpeg 二进制解析层（对齐 0.x `app/core/ffbin.py` 的优先级）。
//!
//! 决定全项目使用哪个 ffmpeg：
//!
//! 1. **显式指定**：`--ffmpeg PATH|internal` / 环境变量
//!    `VIDEO_WATERMARK_FFMPEG`。`internal` 强制内置；路径不可运行直接报错
//!    （显式指定不静默回退）。
//! 2. **兼容兜底**：用户已设置 `IMAGEIO_FFMPEG_EXE` 时尊重之（只读，不写入）。
//! 3. **自动**：内置二进制自带硬件编码器时直接用内置；否则探测系统
//!    `PATH` 上的 ffmpeg，若它多出 `*_nvenc/_qsv/_amf/_mf/_d3d12va` 编码器
//!    则切换；自动分支的任何异常都回退内置，绝不影响启动。
//!
//! 内置 ffmpeg 由 `build.rs` 嵌入，首次运行时解包到平台缓存目录
//! （`directories`）。解包采用"临时文件 + 原子 rename"，并发安全；旧版本
//! 缓存会被尽量清理。

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::subproc;

mod embedded {
    pub(crate) use vw_ffmpeg_data::{
        EMBEDDED_ARCHIVE, EMBEDDED_BUILD, EMBEDDED_BYTES, EMBEDDED_COMPRESSED_SIZE,
        EMBEDDED_FILE_NAME, EMBEDDED_PLATFORM, EMBEDDED_PRESENT, EMBEDDED_SHA256, EMBEDDED_SIZE,
    };
}

/// 本模块的显式覆写环境变量（CLI `--ffmpeg` 也写这里）。
pub const OVERRIDE_ENV: &str = "VIDEO_WATERMARK_FFMPEG";
/// imageio-ffmpeg 的官方覆写点（兼容 0.x 用户设置，只读）。
pub const IMAGEIO_ENV: &str = "IMAGEIO_FFMPEG_EXE";
/// 置 1 时把决策过程写入临时目录的 `video_watermark_ffbin_debug.log`。
pub const DEBUG_ENV: &str = "VIDEO_WATERMARK_FFBIN_DEBUG";
/// 覆盖解包缓存目录（测试/运维用；正常情况使用平台缓存目录）。
pub const CACHE_ENV: &str = "VW_FFMPEG_CACHE_DIR";

/// 判定"具备硬件编码能力"的编码器名后缀（vaapi 需要滤镜链，不参与切换）。
const HW_SUFFIXES: [&str; 5] = ["_nvenc", "_qsv", "_amf", "_mf", "_d3d12va"];

/// 内置 ffmpeg 是否已嵌入（release 构建为 true；debug 未执行 fetch 时可能为 false）。
pub fn embedded_available() -> bool {
    embedded::EMBEDDED_PRESENT
}

/// 内置 ffmpeg 的构建标识（BtbN 发布标签/版本），用于日志与自检输出。
pub fn embedded_build() -> &'static str {
    embedded::EMBEDDED_BUILD
}

/// 内置 ffmpeg 的 sha256（未内嵌时为空串）。
pub fn embedded_sha256() -> &'static str {
    embedded::EMBEDDED_SHA256
}

/// 内置 ffmpeg 压缩后（DEFLATE）的字节数（未内嵌时为 0）。
pub fn embedded_compressed_size() -> u64 {
    embedded::EMBEDDED_COMPRESSED_SIZE
}

/// 内置 ffmpeg 的平台标识（如 `linux-x86_64`）。
pub fn embedded_platform() -> &'static str {
    embedded::EMBEDDED_PLATFORM
}

/// 内置 ffmpeg 对应的上游发布包名（构建来源，未内嵌时为空串）。
pub fn embedded_archive() -> &'static str {
    embedded::EMBEDDED_ARCHIVE
}

/// 二进制来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfbinSource {
    /// 用户显式指定（命令参数或环境变量）。
    Explicit,
    /// `--ffmpeg internal` 强制内置。
    EmbeddedForced,
    /// 尊重用户已有的 `IMAGEIO_FFMPEG_EXE`。
    ImageioEnv,
    /// 自动选择的内置二进制。
    Embedded,
    /// 自动切换到系统 ffmpeg（内置缺硬件编码器而系统具备）。
    SystemAuto,
}

impl FfbinSource {
    /// 面向日志/界面的中文标签。
    pub fn label(self) -> &'static str {
        match self {
            Self::Explicit => "显式指定",
            Self::EmbeddedForced => "内置二进制（强制）",
            Self::ImageioEnv => "IMAGEIO_FFMPEG_EXE（用户设置）",
            Self::Embedded => "内置二进制",
            Self::SystemAuto => "系统 ffmpeg（自动切换）",
        }
    }

    /// 是否来自内置二进制（含强制）。
    pub fn is_embedded(self) -> bool {
        matches!(self, Self::Embedded | Self::EmbeddedForced)
    }
}

/// 解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfbinInfo {
    pub exe: PathBuf,
    pub source: FfbinSource,
    /// 附加说明，例如"自带硬件编码器: h264_nvenc"。
    pub note: String,
}

/// 解析错误。
#[derive(Debug, thiserror::Error)]
pub enum FfbinError {
    #[error("内置 ffmpeg 不可用：{0}")]
    EmbeddedUnavailable(String),
    #[error("解包内置 ffmpeg 失败：{0}")]
    Cache(#[from] io::Error),
    #[error("内置 ffmpeg 校验失败：{0}")]
    Checksum(String),
    #[error("--ffmpeg 指定的 ffmpeg 不可运行：{path}（可传 internal 强制使用内置二进制）")]
    ExplicitNotRunnable { path: String },
}

/// 解析最终使用的 ffmpeg（读取进程环境，按旧版优先级决策）。
pub fn resolve(explicit: Option<&str>) -> Result<FfbinInfo, FfbinError> {
    let from_env = env::var(OVERRIDE_ENV).ok();
    let explicit = explicit
        .map(str::to_string)
        .or(from_env)
        .filter(|value| !value.trim().is_empty());
    let imageio = env::var(IMAGEIO_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty());
    resolve_with(
        explicit.as_deref(),
        imageio.as_deref(),
        &RealAccess,
        &RealProber,
        debug_enabled(),
    )
}

/// 可注入依赖的解析入口（单元测试用它避免真的执行 ffmpeg）。
pub fn resolve_with(
    explicit: Option<&str>,
    imageio_exe: Option<&str>,
    access: &dyn FfbinAccess,
    prober: &dyn FfbinProber,
    debug: bool,
) -> Result<FfbinInfo, FfbinError> {
    let log = DebugLog::new(debug);

    // 1) 显式指定：最高优先级，失败直接报错，不回退。
    if let Some(raw) = explicit.map(str::trim).filter(|value| !value.is_empty()) {
        if raw.eq_ignore_ascii_case("internal") {
            let exe = access.bundled()?;
            log.write(&format!("explicit=internal -> {}", exe.display()));
            return Ok(FfbinInfo {
                exe,
                source: FfbinSource::EmbeddedForced,
                note: "内置二进制（--ffmpeg internal 强制）".to_string(),
            });
        }
        let path = expand_tilde(raw);
        if !prober.runnable(&path) {
            log.write(&format!("explicit={raw} 不可运行，报错（显式指定不回退）"));
            return Err(FfbinError::ExplicitNotRunnable {
                path: raw.to_string(),
            });
        }
        log.write(&format!("explicit={raw} -> {}", path.display()));
        return Ok(FfbinInfo {
            exe: absolute(path),
            source: FfbinSource::Explicit,
            note: format!("显式指定（{OVERRIDE_ENV}）"),
        });
    }

    // 2) 用户自行设置的 imageio 覆写点：尊重之（与 0.x 一致，不做可运行校验）。
    if let Some(user_env) = imageio_exe.map(str::trim).filter(|value| !value.is_empty()) {
        log.write(&format!("IMAGEIO_FFMPEG_EXE={user_env}（用户设置）"));
        return Ok(FfbinInfo {
            exe: expand_tilde(user_env),
            source: FfbinSource::ImageioEnv,
            note: "IMAGEIO_FFMPEG_EXE（用户设置）".to_string(),
        });
    }

    // 3) 自动选择。
    match access.bundled() {
        Ok(inner) => {
            let inner_hw = prober.hw_encoders(&inner).unwrap_or_default();
            log.write(&format!(
                "auto: bundled={} inner_hw={:?}",
                inner.display(),
                inner_hw
            ));
            if !inner_hw.is_empty() {
                return Ok(FfbinInfo {
                    exe: inner,
                    source: FfbinSource::Embedded,
                    note: format!("自带硬件编码器: {}", join_limited(&inner_hw)),
                });
            }

            if let Some(system) = access.system_ffmpeg() {
                log.write(&format!("auto: system={}", system.display()));
                match prober.hw_encoders(&system) {
                    Ok(system_hw) => {
                        let gained: BTreeSet<String> =
                            system_hw.difference(&inner_hw).cloned().collect();
                        log.write(&format!("auto: system_hw={system_hw:?} gained={gained:?}"));
                        if !gained.is_empty() && prober.runnable(&system) {
                            return Ok(FfbinInfo {
                                exe: absolute(system),
                                source: FfbinSource::SystemAuto,
                                note: format!("新增硬件编码器: {}", join_limited(&gained)),
                            });
                        }
                    }
                    Err(err) => log.write(&format!("auto: 探测系统 ffmpeg 失败，回退内置：{err}")),
                }
            }
            Ok(FfbinInfo {
                exe: inner,
                source: FfbinSource::Embedded,
                note: "无可用硬件编码器，将使用 CPU 编码".to_string(),
            })
        }
        Err(bundled_error) => {
            // 未内嵌（开发构建）：尽量用系统 ffmpeg，否则保留原始错误。
            log.write(&format!("auto: 内置不可用：{bundled_error}"));
            if let Some(system) = access.system_ffmpeg() {
                if prober.runnable(&system) {
                    return Ok(FfbinInfo {
                        exe: absolute(system),
                        source: FfbinSource::SystemAuto,
                        note: "未内嵌 ffmpeg，使用系统 ffmpeg".to_string(),
                    });
                }
            }
            Err(bundled_error)
        }
    }
}

/// 解析层依赖：内置二进制与系统 ffmpeg 的来源。
pub trait FfbinAccess {
    /// 取得（必要时解包）内置 ffmpeg。
    fn bundled(&self) -> Result<PathBuf, FfbinError>;
    /// 在 `PATH` 上查找系统 ffmpeg。
    fn system_ffmpeg(&self) -> Option<PathBuf>;
}

/// 解析层依赖：判断可运行性与读取编码器列表。
pub trait FfbinProber {
    fn runnable(&self, exe: &Path) -> bool;
    fn hw_encoders(&self, exe: &Path) -> Result<BTreeSet<String>, String>;
}

/// 真实环境实现。
pub struct RealAccess;

impl FfbinAccess for RealAccess {
    fn bundled(&self) -> Result<PathBuf, FfbinError> {
        ensure_embedded_ffmpeg()
    }

    fn system_ffmpeg(&self) -> Option<PathBuf> {
        find_system_ffmpeg()
    }
}

/// 真实环境实现：通过 `vw-core::subproc` 启动 ffmpeg。
pub struct RealProber;

impl FfbinProber for RealProber {
    fn runnable(&self, exe: &Path) -> bool {
        subproc::run_capture(exe, ["-version"], Duration::from_secs(30))
            .map(|captured| captured.status.success())
            .unwrap_or(false)
    }

    fn hw_encoders(&self, exe: &Path) -> Result<BTreeSet<String>, String> {
        let captured =
            subproc::run_capture(exe, ["-hide_banner", "-encoders"], Duration::from_secs(60))
                .map_err(|err| err.to_string())?;
        Ok(parse_hw_encoders(&captured.stdout_lossy()))
    }
}

/// 解析 `ffmpeg -encoders` 输出中带硬件后缀的编码器名。
pub fn parse_hw_encoders(text: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let Some(_flags) = fields.next() else {
            continue;
        };
        let Some(name) = fields.next() else { continue };
        if is_hw_encoder(name) {
            names.insert(name.to_string());
        }
    }
    names
}

/// 编码器名是否属于可接受的硬件编码器家族。
pub fn is_hw_encoder(name: &str) -> bool {
    HW_SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
}

fn join_limited(names: &BTreeSet<String>) -> String {
    let text = names.iter().take(4).cloned().collect::<Vec<_>>().join(",");
    if names.len() > 4 {
        format!("{text} 等 {} 个", names.len())
    } else {
        text
    }
}

/// 是否开启了 ffbin 决策调试日志。
fn debug_enabled() -> bool {
    env::var(DEBUG_ENV).is_ok_and(|value| !value.is_empty() && value != "0")
}

struct DebugLog {
    enabled: bool,
}

impl DebugLog {
    fn new(enabled: bool) -> Self {
        Self { enabled }
    }

    fn write(&self, message: &str) {
        if !self.enabled {
            return;
        }
        let path = env::temp_dir().join("video_watermark_ffbin_debug.log");
        if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(file, "{message}");
        }
    }
}

/// 在 `PATH` 上查找系统 ffmpeg（不校验可运行性，由 Prober 决定）。
pub fn find_system_ffmpeg() -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    let exe_name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    env::split_paths(&path_var)
        .map(|dir| dir.join(exe_name))
        .find(|candidate| subproc::is_executable_file(candidate))
}

fn absolute(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        env::current_dir()
            .map(|cwd| cwd.join(&path))
            .unwrap_or(path)
    }
}

/// 展开 `~/xxx`（Windows 下同时接受 `~\xxx`）。
fn expand_tilde(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"));
    if let Some(rest) = rest {
        if let Some(base) = directories::BaseDirs::new() {
            return base.home_dir().join(rest);
        }
    }
    if trimmed == "~" {
        if let Some(base) = directories::BaseDirs::new() {
            return base.home_dir().to_path_buf();
        }
    }
    PathBuf::from(trimmed)
}

// ---------------------------------------------------------------------------
// 内置 ffmpeg 解包与缓存
// ---------------------------------------------------------------------------

/// 解包（或复用缓存）内置 ffmpeg，返回可执行文件路径。
pub fn ensure_embedded_ffmpeg() -> Result<PathBuf, FfbinError> {
    // 同一进程内（测试并行线程、GUI 的多个工作线程）只允许一个线程解包：
    // 并发 rename + execve 会撞上 ETXTBSY（Text file busy）。
    static ENSURE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = ENSURE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    if !embedded::EMBEDDED_PRESENT {
        return Err(FfbinError::EmbeddedUnavailable(format!(
            "构建时未内嵌 ffmpeg（{}）；请先执行 scripts/fetch-ffmpeg.sh 再重新构建",
            embedded::EMBEDDED_BUILD
        )));
    }
    let dir = cache_root()?.join("ffmpeg");
    fs::create_dir_all(&dir)?;
    let dest = dir.join(embedded::EMBEDDED_FILE_NAME);

    if cached_file_is_valid(&dest) {
        cleanup_old_cache(&dir, &dest);
        return Ok(dest);
    }

    atomic_install(&dest, &dir)?;
    cleanup_old_cache(&dir, &dest);
    Ok(dest)
}

fn cache_root() -> Result<PathBuf, FfbinError> {
    if let Some(custom) = env::var_os(CACHE_ENV).filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(custom));
    }
    directories::ProjectDirs::from("io.github", "illagerCPR", "video-watermark")
        .map(|dirs| dirs.cache_dir().to_path_buf())
        .ok_or_else(|| {
            FfbinError::Cache(io::Error::other(
                "无法确定平台缓存目录；可设置 VW_FFMPEG_CACHE_DIR 覆盖",
            ))
        })
}

fn sidecar_path(dest: &Path) -> PathBuf {
    let mut name = dest.as_os_str().to_os_string();
    name.push(".sha256");
    PathBuf::from(name)
}

/// 缓存文件校验：优先信任 sidecar 标记（避免每次启动都哈希上百 MB），
/// 标记缺失或不可信时完整计算一次 sha256。
fn cached_file_is_valid(dest: &Path) -> bool {
    let Ok(meta) = fs::metadata(dest) else {
        return false;
    };
    if !meta.is_file() || meta.len() != embedded::EMBEDDED_SIZE {
        return false;
    }
    if let Ok(marker) = fs::read_to_string(sidecar_path(dest)) {
        if marker
            .trim()
            .eq_ignore_ascii_case(embedded::EMBEDDED_SHA256)
        {
            return true;
        }
    }
    match sha256_file(dest) {
        Ok(sha) if sha.eq_ignore_ascii_case(embedded::EMBEDDED_SHA256) => {
            let _ = fs::write(sidecar_path(dest), embedded::EMBEDDED_SHA256);
            true
        }
        _ => false,
    }
}

fn atomic_install(dest: &Path, dir: &Path) -> Result<(), FfbinError> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = dir.join(format!(
        ".{}.{}.{}.tmp",
        embedded::EMBEDDED_FILE_NAME,
        std::process::id(),
        nonce
    ));

    let result = (|| -> Result<(), FfbinError> {
        let mut file = fs::File::create(&tmp)?;
        // 流式解压 + 同时计算 sha256，避免一次性把上百 MB 全部读进内存。
        if embedded::EMBEDDED_BYTES.len() as u64 != embedded::EMBEDDED_COMPRESSED_SIZE {
            return Err(FfbinError::Checksum(format!(
                "内置压缩数据长度异常（{} != {}）",
                embedded::EMBEDDED_BYTES.len(),
                embedded::EMBEDDED_COMPRESSED_SIZE
            )));
        }
        let mut decoder = flate2::read::DeflateDecoder::new(embedded::EMBEDDED_BYTES);
        let mut hasher = Sha256::new();
        let mut written: u64 = 0;
        let mut buf = vec![0u8; 1024 * 1024];
        loop {
            let read = decoder.read(&mut buf)?;
            if read == 0 {
                break;
            }
            file.write_all(&buf[..read])?;
            hasher.update(&buf[..read]);
            written += read as u64;
        }
        if written != embedded::EMBEDDED_SIZE {
            return Err(FfbinError::Checksum(format!(
                "解压后长度不符（期望 {}，实际 {written}）",
                embedded::EMBEDDED_SIZE
            )));
        }
        let actual = format!("{:x}", hasher.finalize());
        if !actual.eq_ignore_ascii_case(embedded::EMBEDDED_SHA256) {
            return Err(FfbinError::Checksum(format!(
                "解压后哈希不匹配（期望 {}，实际 {actual}）",
                embedded::EMBEDDED_SHA256
            )));
        }
        file.flush()?;
        // 落盘后再 rename，避免断电留下半截可执行文件。
        file.sync_all()?;
        drop(file);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755))?;
        }

        install_temp(&tmp, dest)?;
        let _ = fs::write(sidecar_path(dest), embedded::EMBEDDED_SHA256);
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// 同目录原子安装；Windows 上目标已存在时优先复用（并发解包竞态）。
fn install_temp(tmp: &Path, dest: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        match fs::rename(tmp, dest) {
            Ok(()) => Ok(()),
            Err(first_error) => {
                if dest.exists() {
                    // 另一个进程先完成了安装；验证可用后丢弃自己的临时文件。
                    if cached_file_is_valid(dest) {
                        let _ = fs::remove_file(tmp);
                        return Ok(());
                    }
                    let _ = fs::remove_file(dest);
                    return match fs::rename(tmp, dest) {
                        Ok(()) => Ok(()),
                        Err(_second_error) if dest.exists() => {
                            let _ = fs::remove_file(tmp);
                            Ok(())
                        }
                        Err(second_error) => Err(second_error),
                    };
                }
                Err(first_error)
            }
        }
    }
    #[cfg(not(windows))]
    {
        fs::rename(tmp, dest)
    }
}

/// 清理旧版本缓存（尽力而为；正被占用/无权限时忽略）。
fn cleanup_old_cache(dir: &Path, current: &Path) {
    let current_name = current.file_name().map(|name| name.to_os_string());
    let sidecar_name = sidecar_path(current)
        .file_name()
        .map(|name| name.to_os_string());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if Some(&name) == current_name.as_ref()
            || Some(&name) == sidecar_name.as_ref()
            // 其他进程正在解包的临时文件不要碰。
            || name.to_string_lossy().ends_with(".tmp")
        {
            continue;
        }
        let name_text = name.to_string_lossy();
        if name_text.starts_with("ffmpeg-") {
            let path = entry.path();
            if path.is_file() {
                let _ = fs::remove_file(path);
            }
        }
    }
}

fn sha256_file(path: &Path) -> io::Result<String> {
    use std::io::Read as _;
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct FakeAccess {
        bundled: Option<PathBuf>,
        system: Option<PathBuf>,
    }

    impl FfbinAccess for FakeAccess {
        fn bundled(&self) -> Result<PathBuf, FfbinError> {
            self.bundled
                .clone()
                .ok_or_else(|| FfbinError::EmbeddedUnavailable("测试：未内嵌".into()))
        }

        fn system_ffmpeg(&self) -> Option<PathBuf> {
            self.system.clone()
        }
    }

    #[derive(Default)]
    struct FakeProber {
        runnable: Vec<PathBuf>,
        encoders: HashMap<PathBuf, BTreeSet<String>>,
    }

    impl FakeProber {
        fn set_runnable(&mut self, path: &Path) {
            self.runnable.push(path.to_path_buf());
        }

        fn set_encoders(&mut self, path: &Path, names: &[&str]) {
            self.encoders.insert(
                path.to_path_buf(),
                names.iter().map(|name| name.to_string()).collect(),
            );
        }
    }

    impl FfbinProber for FakeProber {
        fn runnable(&self, exe: &Path) -> bool {
            self.runnable.iter().any(|candidate| candidate == exe)
        }

        fn hw_encoders(&self, exe: &Path) -> Result<BTreeSet<String>, String> {
            Ok(self.encoders.get(exe).cloned().unwrap_or_default())
        }
    }

    /// 构造平台相关的绝对路径（Windows 测试在 D: 盘工作区运行）。
    fn abs(relative: &str) -> PathBuf {
        let mut path = if cfg!(windows) {
            PathBuf::from("C:\\")
        } else {
            PathBuf::from("/")
        };
        for part in relative.split('/').filter(|part| !part.is_empty()) {
            path.push(part);
        }
        path
    }

    fn abs_str(relative: &str) -> String {
        abs(relative).to_string_lossy().into_owned()
    }

    fn access(bundled: Option<PathBuf>, system: Option<PathBuf>) -> FakeAccess {
        FakeAccess { bundled, system }
    }

    #[test]
    fn explicit_internal_forces_bundled() {
        let prober = FakeProber::default();
        let vendor = abs("vendor/ffmpeg");
        let info = resolve_with(
            Some("internal"),
            None,
            &access(Some(vendor.clone()), Some(abs("usr/bin/ffmpeg"))),
            &prober,
            false,
        )
        .unwrap();
        assert_eq!(info.exe, vendor);
        assert_eq!(info.source, FfbinSource::EmbeddedForced);
    }

    #[test]
    fn explicit_path_must_be_runnable() {
        let mut prober = FakeProber::default();
        let explicit = abs("opt/ffmpeg");
        prober.set_runnable(&explicit);
        let info = resolve_with(
            Some(&abs_str("opt/ffmpeg")),
            None,
            &access(Some(abs("vendor/ffmpeg")), None),
            &prober,
            false,
        )
        .unwrap();
        assert_eq!(info.source, FfbinSource::Explicit);
        assert_eq!(info.exe, explicit);

        let err = resolve_with(
            Some(&abs_str("opt/missing")),
            None,
            &access(Some(abs("vendor/ffmpeg")), None),
            &prober,
            false,
        )
        .unwrap_err();
        assert!(matches!(err, FfbinError::ExplicitNotRunnable { .. }));
    }

    #[test]
    fn explicit_beats_imageio_env() {
        let mut prober = FakeProber::default();
        let explicit = abs("opt/ffmpeg");
        prober.set_runnable(&explicit);
        let info = resolve_with(
            Some(&abs_str("opt/ffmpeg")),
            Some(&abs_str("imageio/ffmpeg")),
            &access(Some(abs("vendor/ffmpeg")), None),
            &prober,
            false,
        )
        .unwrap();
        assert_eq!(info.exe, explicit);
        assert_eq!(info.source, FfbinSource::Explicit);
    }

    #[test]
    fn imageio_env_is_respected_when_no_explicit() {
        let prober = FakeProber::default();
        let imageio = abs("imageio/ffmpeg");
        let info = resolve_with(
            None,
            Some(&abs_str("imageio/ffmpeg")),
            &access(Some(abs("vendor/ffmpeg")), None),
            &prober,
            false,
        )
        .unwrap();
        assert_eq!(info.exe, imageio);
        assert_eq!(info.source, FfbinSource::ImageioEnv);
    }

    #[test]
    fn auto_prefers_bundled_with_hw_encoders() {
        let mut prober = FakeProber::default();
        let vendor = abs("vendor/ffmpeg");
        let system = abs("usr/bin/ffmpeg");
        prober.set_encoders(&vendor, &["h264_nvenc", "libx264"]);
        prober.set_encoders(&system, &["h264_nvenc", "hevc_qsv"]);
        prober.set_runnable(&system);
        let info = resolve_with(
            None,
            None,
            &access(Some(vendor.clone()), Some(system)),
            &prober,
            false,
        )
        .unwrap();
        assert_eq!(info.exe, vendor);
        assert_eq!(info.source, FfbinSource::Embedded);
    }

    #[test]
    fn auto_switches_to_system_when_it_gains_hw_encoders() {
        let mut prober = FakeProber::default();
        let system = abs("usr/bin/ffmpeg");
        prober.set_encoders(&system, &["h264_nvenc"]);
        prober.set_runnable(&system);
        let info = resolve_with(
            None,
            None,
            &access(Some(abs("vendor/ffmpeg")), Some(system.clone())),
            &prober,
            false,
        )
        .unwrap();
        assert_eq!(info.exe, system);
        assert_eq!(info.source, FfbinSource::SystemAuto);
        assert!(info.note.contains("h264_nvenc"));
    }

    #[test]
    fn auto_keeps_bundled_when_system_adds_nothing() {
        let mut prober = FakeProber::default();
        let system = abs("usr/bin/ffmpeg");
        prober.set_runnable(&system);
        let info = resolve_with(
            None,
            None,
            &access(Some(abs("vendor/ffmpeg")), Some(system)),
            &prober,
            false,
        )
        .unwrap();
        assert_eq!(info.source, FfbinSource::Embedded);
        assert!(info.note.contains("CPU"));
    }

    #[test]
    fn auto_uses_system_when_embedded_missing() {
        let mut prober = FakeProber::default();
        let system = abs("usr/bin/ffmpeg");
        prober.set_runnable(&system);
        let info = resolve_with(None, None, &access(None, Some(system)), &prober, false).unwrap();
        assert_eq!(info.source, FfbinSource::SystemAuto);
    }

    #[test]
    fn auto_reports_embedded_error_when_nothing_usable() {
        let prober = FakeProber::default();
        let err = resolve_with(None, None, &access(None, None), &prober, false).unwrap_err();
        assert!(matches!(err, FfbinError::EmbeddedUnavailable(_)));
    }

    #[test]
    fn parses_hw_encoder_names_from_encoders_output() {
        let text = "\
Encoders:
 V..... = Video
 ------
 V....D libx264              libx264 H.264 / AVC (codec h264)
 V....D h264_nvenc           NVIDIA NVENC H.264 encoder (codec h264)
 V....D h264_qsv             H.264 (Intel Quick Sync Video) (codec h264)
 V....D h264_amf             AMD AMF H.264 Encoder (codec h264)
 V....D h264_mf              MediaFoundation H.264 encoder (codec h264)
 V....D h264_d3d12va         D3D12VA H.264 encoder (codec h264)
 A....D aac                  AAC (Advanced Audio Coding)
";
        let names = parse_hw_encoders(text);
        assert_eq!(
            names,
            [
                "h264_amf",
                "h264_d3d12va",
                "h264_mf",
                "h264_nvenc",
                "h264_qsv"
            ]
            .iter()
            .map(|name| name.to_string())
            .collect()
        );
        assert!(is_hw_encoder("hevc_nvenc"));
        assert!(!is_hw_encoder("libx264"));
        assert!(!is_hw_encoder("h264_vaapi"));
    }

    #[cfg(unix)]
    #[test]
    fn real_prober_runs_fake_script_and_parses_encoders() {
        use std::os::unix::fs::PermissionsExt;

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "vw_ffbin_real_prober_{}_{}",
            std::process::id(),
            nonce
        ));
        fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-ffmpeg");
        fs::write(
            &script,
            "#!/bin/sh\n\
             case \"$*\" in\n\
             \t*-encoders*) printf ' V....D h264_nvenc test\\n V....D libx264 test\\n'; exit 0 ;;\n\
             \t*-version*) echo 'ffmpeg version test'; exit 0 ;;\n\
             esac\n\
             exit 1\n",
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let prober = RealProber;
        assert!(prober.runnable(&script), "伪 ffmpeg 脚本应可运行");
        let names = prober.hw_encoders(&script).expect("读取编码器");
        assert_eq!(
            names,
            ["h264_nvenc"].iter().map(|name| name.to_string()).collect()
        );

        let plain = dir.join("plain-file");
        fs::write(&plain, "not executable").unwrap();
        assert!(!prober.runnable(&plain), "不可执行文件应判定为不可运行");
        let _ = fs::remove_dir_all(&dir);
    }
}
