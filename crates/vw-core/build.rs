// SPDX-License-Identifier: GPL-3.0-or-later
//! 构建脚本：把 `vendor/ffmpeg/<平台>/ffmpeg[.exe]` 以只读字节数组内嵌进 `vw-core`。
//!
//! - 构建期只读取本地已校验的二进制，**不联网**；下载与 sha256 校验由
//!   `scripts/fetch-ffmpeg.sh` 负责（CI 与本地构建前执行）。
//! - 为二进制计算 sha256，生成 `embedded_ffmpeg.rs`（包含 `include_bytes!`），
//!   运行时解包后用同一个哈希做完整性校验。
//! - release 构建缺少二进制直接失败，避免发布"没有内置 ffmpeg"的包；
//!   debug 构建允许缺失（便于没跑过 fetch 脚本时做纯代码检查），此时
//!   `ffbin` 会退化为使用系统 ffmpeg 或报错。

use std::env;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use sha2::{Digest, Sha256};

/// 支持的平台 -> vendor 子目录名。
fn platform_dir(target_os: &str, target_arch: &str) -> Option<&'static str> {
    match (target_os, target_arch) {
        ("linux", "x86_64") => Some("linux-x86_64"),
        ("windows", "x86_64") => Some("windows-x86_64"),
        _ => None,
    }
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// 读取 `manifest.txt` 的简单 `key=value` 内容（由 fetch 脚本生成，可选）。
fn read_manifest(path: &Path) -> Vec<(String, String)> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            line.split_once('=')
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        })
        .collect()
}

fn main() -> ExitCode {
    if let Err(msg) = run() {
        eprintln!("构建失败：{msg}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn run() -> Result<(), String> {
    println!("cargo:rerun-if-env-changed=VW_FFMPEG_FILE");
    println!("cargo:rerun-if-env-changed=VW_FFMPEG_DIR");
    println!("cargo:rerun-if-env-changed=VW_ALLOW_MISSING_FFMPEG");

    let target = env::var("TARGET").map_err(|_| "缺少 TARGET 环境变量".to_string())?;
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let profile = env::var("PROFILE").unwrap_or_default();
    let out_dir = PathBuf::from(env::var("OUT_DIR").map_err(|_| "缺少 OUT_DIR".to_string())?);
    let manifest_dir = PathBuf::from(
        env::var("CARGO_MANIFEST_DIR").map_err(|_| "缺少 CARGO_MANIFEST_DIR".to_string())?,
    );
    let workspace_root = manifest_dir.join("../..");
    let allow_missing = matches!(
        env::var("VW_ALLOW_MISSING_FFMPEG").as_deref(),
        Ok("1") | Ok("true")
    );

    let Some(platform) = platform_dir(&target_os, &target_arch) else {
        write_stub(&out_dir, &format!("不支持的构建目标 {target}"))?;
        println!("cargo:warning=不支持的构建目标 {target}，未内嵌 ffmpeg");
        return Ok(());
    };

    let exe_name = if target_os == "windows" {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };

    // 优先显式指定文件；否则使用 vendor/ffmpeg/<平台>/ 下的固定布局。
    let file = if let Some(path) = env::var_os("VW_FFMPEG_FILE") {
        PathBuf::from(path)
    } else if let Some(dir) = env::var_os("VW_FFMPEG_DIR") {
        PathBuf::from(dir).join(exe_name)
    } else {
        workspace_root
            .join("vendor/ffmpeg")
            .join(platform)
            .join(exe_name)
    };
    let manifest_path = file.with_file_name("manifest.txt");

    println!("cargo:rerun-if-changed={}", file.display());
    println!("cargo:rerun-if-changed={}", manifest_path.display());

    if !file.is_file() {
        let hint = format!(
            "未找到内置 ffmpeg：{}\n请先执行 scripts/fetch-ffmpeg.sh（见 CONTRIBUTING.md）。",
            file.display()
        );
        if profile == "release" && !allow_missing {
            return Err(format!(
                "{hint}\nrelease 构建必须内嵌 ffmpeg；确需跳过请设置 VW_ALLOW_MISSING_FFMPEG=1（仅用于调试）。"
            ));
        }
        write_stub(&out_dir, &hint)?;
        println!("cargo:warning={hint}");
        return Ok(());
    }

    let size = fs::metadata(&file)
        .map_err(|e| format!("读取 {} 元数据失败：{e}", file.display()))?
        .len();
    // 静态 ffmpeg 至少几十 MB；明显过小说明文件损坏或下载中断。
    const MIN_SIZE: u64 = 20 * 1024 * 1024;
    if size < MIN_SIZE {
        return Err(format!(
            "内置 ffmpeg 体积异常（{size} 字节）：{}；请重新运行 scripts/fetch-ffmpeg.sh",
            file.display()
        ));
    }

    let sha256 =
        sha256_file(&file).map_err(|e| format!("计算 {} 的 sha256 失败：{e}", file.display()))?;

    let manifest = read_manifest(&manifest_path);
    let manifest_sha = manifest
        .iter()
        .find(|(k, _)| k == "binary_sha256")
        .map(|(_, v)| v.as_str());
    if let Some(expected) = manifest_sha {
        if !expected.eq_ignore_ascii_case(&sha256) {
            return Err(format!(
                "内置 ffmpeg 校验失败：{} 的 sha256 为 {sha256}，manifest 期望 {expected}；\
                 请重新运行 scripts/fetch-ffmpeg.sh",
                file.display()
            ));
        }
    }
    let build = manifest
        .iter()
        .find(|(k, _)| k == "build")
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| "unknown".to_string());
    let archive = manifest
        .iter()
        .find(|(k, _)| k == "asset" || k == "archive")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();

    // 压缩存储（DEFLATE）：Linux 168MB 约压到 69MB，显著降低 rustc 链接内存
    // 与单文件体积；运行时解包到缓存时流式解压并校验 sha256。
    let compressed_name = format!("ffmpeg-{}.deflate", sha256.get(..16).unwrap_or(&sha256));
    let compressed_path = out_dir.join(&compressed_name);
    let compressed_size = compress_file(&file, &compressed_path).map_err(|e| {
        format!(
            "压缩内置 ffmpeg 失败（{} -> {}）：{e}",
            file.display(),
            compressed_path.display()
        )
    })?;

    let file_name = format!("ffmpeg-{}", sha256.get(..16).unwrap_or(&sha256));
    let file_name = if target_os == "windows" {
        format!("{file_name}.exe")
    } else {
        file_name
    };

    let mut code = String::new();
    writeln!(code, "// 由 build.rs 生成，请勿手工修改。").unwrap();
    writeln!(code, "pub(crate) const EMBEDDED_PRESENT: bool = true;").unwrap();
    writeln!(
        code,
        "pub(crate) const EMBEDDED_FILE_NAME: &str = {file_name:?};"
    )
    .unwrap();
    writeln!(code, "pub(crate) const EMBEDDED_SHA256: &str = {sha256:?};").unwrap();
    writeln!(code, "pub(crate) const EMBEDDED_SIZE: u64 = {size};").unwrap();
    writeln!(
        code,
        "pub(crate) const EMBEDDED_COMPRESSED_SIZE: u64 = {compressed_size};"
    )
    .unwrap();
    writeln!(
        code,
        "pub(crate) const EMBEDDED_PLATFORM: &str = {platform:?};"
    )
    .unwrap();
    writeln!(code, "pub(crate) const EMBEDDED_BUILD: &str = {build:?};").unwrap();
    writeln!(
        code,
        "pub(crate) const EMBEDDED_ARCHIVE: &str = {archive:?};"
    )
    .unwrap();
    let path_literal = format!("{:?}", compressed_path.to_string_lossy());
    writeln!(
        code,
        "pub(crate) static EMBEDDED_BYTES: &[u8] = include_bytes!({path_literal});"
    )
    .unwrap();
    fs::write(out_dir.join("embedded_ffmpeg.rs"), code)
        .map_err(|e| format!("写入 embedded_ffmpeg.rs 失败：{e}"))?;

    println!(
        "内嵌 ffmpeg：{platform}（原始 {size} 字节，压缩后 {compressed_size} 字节，sha256 {sha256}，{build}）"
    );
    Ok(())
}

/// 用 DEFLATE 压缩内置二进制（构建期一次），避免 rustc 在 release 下为
/// 上百 MB 的未压缩常量分配过多内存；运行时流式解压回缓存。
fn compress_file(source: &Path, dest: &Path) -> io::Result<u64> {
    let mut input = File::open(source)?;
    let output = File::create(dest)?;
    let mut encoder = flate2::write::DeflateEncoder::new(output, flate2::Compression::new(6));
    io::copy(&mut input, &mut encoder)?;
    let output = encoder.finish()?;
    Ok(output.metadata()?.len())
}

fn write_stub(out_dir: &Path, reason: &str) -> Result<(), String> {
    let code = format!(
        "// 由 build.rs 生成（没有内嵌 ffmpeg）。\n\
         pub(crate) const EMBEDDED_PRESENT: bool = false;\n\
         pub(crate) const EMBEDDED_FILE_NAME: &str = \"ffmpeg\";\n\
         pub(crate) const EMBEDDED_SHA256: &str = \"\";\n\
         pub(crate) const EMBEDDED_SIZE: u64 = 0;\n\
         pub(crate) const EMBEDDED_COMPRESSED_SIZE: u64 = 0;\n\
         pub(crate) const EMBEDDED_PLATFORM: &str = \"\";\n\
         pub(crate) const EMBEDDED_BUILD: &str = {reason:?};\n\
         pub(crate) const EMBEDDED_ARCHIVE: &str = \"\";\n\
         pub(crate) static EMBEDDED_BYTES: &[u8] = &[];\n"
    );
    fs::write(out_dir.join("embedded_ffmpeg.rs"), code)
        .map_err(|e| format!("写入 embedded_ffmpeg.rs 失败：{e}"))
}
