#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# 下载并校验内置 ffmpeg（BtbN FFmpeg-Builds，GPL 静态构建），解出单个 ffmpeg
# 可执行文件放到 vendor/ffmpeg/<平台>/。`crates/vw-core/build.rs` 会把该文件
# 内嵌进主程序，运行时解包到平台缓存目录。
#
# 版本与 sha256 全部固定；脚本可重复执行，已就绪时直接跳过。
# 构建期联网仅发生在本脚本中，程序运行时不会联网。
#
# 用法：
#   scripts/fetch-ffmpeg.sh                    # 自动识别当前平台
#   scripts/fetch-ffmpeg.sh --platform all     # 下载双平台（发布准备/CI 交叉构建）
#   scripts/fetch-ffmpeg.sh --force            # 强制重新下载
#
# 环境变量：
#   VW_FFMPEG_VENDOR_DIR   覆盖 vendor 根目录（默认 <仓库>/vendor/ffmpeg）
set -euo pipefail

# ---- 固定版本（改动必须同时更新 sha256 与 docs/REWRITE_PLAN.md） ----
RELEASE="autobuild-2026-12-06-12-40"
REPO="BtbN/FFmpeg-Builds"
BASE_URL="https://github.com/${REPO}/releases/download/${RELEASE}"

LINUX_ASSET="ffmpeg-n8.1.4-4-g49be4137df-linux64-gpl-8.1.tar.xz"
LINUX_ARCHIVE_SHA256="8b309a5a7024eb1b5e34d2fed70a329f5194b50cdfbcd5b26ddff9f879a78089"
LINUX_BIN_SHA256="783511ae71511d5559dafcd6f14ae1b7153372afe4f56d2643948c5c2bf4c0bc"

WIN_ASSET="ffmpeg-n8.1.4-4-g49be4137df-win64-gpl-8.1.zip"
WIN_ARCHIVE_SHA256="8e01578448bbc41105c7d5f1d7310c1c20675cf44f84fee56522b56c8c76d34e"
# 归档 sha256 已锁定（上游不可变 release）；二进制 sha256 在首次解包时记录到
# manifest.txt，之后每次复用都会校验，build.rs 也会再校验一次。
WIN_BIN_SHA256="ffbc63d7221c7965ee88e88107823cec2f52176ae7d3cf152a82bcd9b18a5276"

BUILD_LABEL="BtbN FFmpeg-Builds ${RELEASE} / ffmpeg-n8.1.4-4-g49be4137df"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VENDOR_DIR="${VW_FFMPEG_VENDOR_DIR:-$ROOT/vendor/ffmpeg}"
CACHE_DIR="$VENDOR_DIR/.cache"

PLATFORM="auto"
FORCE=0

usage() {
  sed -n '2,24p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --platform)
      [[ $# -ge 2 ]] || { echo "错误：--platform 需要参数" >&2; exit 2; }
      PLATFORM="$2"
      shift 2
      ;;
    --platform=*)
      PLATFORM="${1#*=}"
      shift
      ;;
    --force)
      FORCE=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "错误：未知参数 $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

case "$PLATFORM" in
  auto)
    case "$(uname -s)-$(uname -m)" in
      Linux-x86_64) PLATFORM="linux-x86_64" ;;
      MINGW*-x86_64|MSYS*-x86_64|CYGWIN*-x86_64) PLATFORM="windows-x86_64" ;;
      *) echo "错误：无法自动识别平台（$(uname -s)-$(uname -m)）；请用 --platform 指定" >&2; exit 2 ;;
    esac
    ;;
  linux-x86_64|windows-x86_64|all) ;;
  *) echo "错误：--platform 只支持 auto/linux-x86_64/windows-x86_64/all" >&2; exit 2 ;;
esac

mkdir -p "$CACHE_DIR"

say() { printf '%s\n' "$*"; }
die() { echo "错误：$*" >&2; exit 1; }

sha256_of() {
  local file="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$file" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$file" | awk '{print $1}'
  else
    die "找不到 sha256sum 或 shasum，无法校验下载文件"
  fi
}

download() {
  local url="$1"
  local dest="$2"
  local expected="$3"
  if [[ -f "$dest" ]] && [[ "$(sha256_of "$dest")" == "$expected" ]]; then
    say "  已缓存：$(basename "$dest")"
    return 0
  fi
  rm -f "$dest" "$dest.part"
  say "  下载：$url"
  if command -v curl >/dev/null 2>&1; then
    curl -fL --retry 5 --retry-all-errors --connect-timeout 30 -o "$dest.part" "$url" \
      || die "下载失败：$url"
  elif command -v wget >/dev/null 2>&1; then
    wget -O "$dest.part" "$url" || die "下载失败：$url"
  else
    die "找不到 curl 或 wget"
  fi
  local actual
  actual="$(sha256_of "$dest.part")"
  if [[ "$actual" != "$expected" ]]; then
    rm -f "$dest.part"
    die "sha256 校验失败：$(basename "$dest")（期望 $expected，实际 $actual）"
  fi
  mv "$dest.part" "$dest"
  say "  校验通过：$(basename "$dest")"
}

extract_zip_member() {
  local archive="$1"
  local member="$2"
  local output="$3"
  local tmpdir
  tmpdir="$(mktemp -d)"
  if command -v unzip >/dev/null 2>&1; then
    unzip -o -q "$archive" "$member" -d "$tmpdir"
  elif command -v 7z >/dev/null 2>&1; then
    7z e -y "-o$tmpdir" "$archive" "$member" >/dev/null
  elif [[ -n "${ProgramFiles:-}" ]] && [[ -x "${ProgramFiles}/7-Zip/7z.exe" ]]; then
    "${ProgramFiles}/7-Zip/7z.exe" e -y "-o$tmpdir" "$archive" "$member" >/dev/null
  elif command -v bsdtar >/dev/null 2>&1; then
    bsdtar -xf "$archive" -C "$tmpdir" "$member"
  elif command -v powershell.exe >/dev/null 2>&1 && command -v cygpath >/dev/null 2>&1; then
    powershell.exe -NoProfile -NonInteractive -Command \
      "Expand-Archive -LiteralPath '$(cygpath -w "$archive")' -DestinationPath '$(cygpath -w "$tmpdir")' -Force"
  else
    die "找不到 unzip/7z/bsdtar/PowerShell，无法解压 Windows 包"
  fi
  local extracted
  extracted="$(find "$tmpdir" -type f -name "$(basename "$member")" | head -n1)"
  if [[ -z "$extracted" ]]; then
    rm -rf "$tmpdir"
    die "压缩包中未找到 $member"
  fi
  cp "$extracted" "$output"
  rm -rf "$tmpdir"
}

write_manifest() {
  local platform="$1"
  local asset="$2"
  local archive_sha="$3"
  local bin_sha="$4"
  local dir="$VENDOR_DIR/$platform"
  cat > "$dir/manifest.txt.tmp" <<EOF
# 由 scripts/fetch-ffmpeg.sh 生成；构建时 crates/vw-core/build.rs 会校验 binary_sha256。
platform=$platform
build=$BUILD_LABEL
release=$RELEASE
asset=$asset
archive_sha256=$archive_sha
binary_sha256=$bin_sha
EOF
  mv "$dir/manifest.txt.tmp" "$dir/manifest.txt"
}

# 缓存是否可信：优先 manifest 里记录的二进制 sha256；没有 manifest 时用脚本
# 内置的 pin（若有）。
cached_binary_ok() {
  local dir="$1"
  local dest="$2"
  local pinned="$3"
  [[ -f "$dest" ]] || return 1
  local actual expected
  actual="$(sha256_of "$dest")"
  expected=""
  if [[ -f "$dir/manifest.txt" ]]; then
    expected="$(sed -n 's/^binary_sha256=//p' "$dir/manifest.txt" | head -n1)"
  fi
  [[ -z "$expected" ]] && expected="$pinned"
  [[ -n "$expected" ]] && [[ "$actual" == "$expected" ]]
}

install_linux() {
  local dir="$VENDOR_DIR/linux-x86_64"
  local dest="$dir/ffmpeg"
  mkdir -p "$dir"
  if [[ "$FORCE" -eq 0 ]] && cached_binary_ok "$dir" "$dest" "$LINUX_BIN_SHA256"; then
    say "linux-x86_64：已就绪，跳过"
    return 0
  fi

  say "linux-x86_64：准备 ffmpeg"
  local archive="$CACHE_DIR/$LINUX_ASSET"
  download "$BASE_URL/$LINUX_ASSET" "$archive" "$LINUX_ARCHIVE_SHA256"

  local tmp
  tmp="$(mktemp -d)"
  local top="${LINUX_ASSET%.tar.xz}"
  say "  解压 bin/ffmpeg"
  tar -xJf "$archive" -C "$tmp" "$top/bin/ffmpeg"
  [[ -f "$tmp/$top/bin/ffmpeg" ]] || die "压缩包中未找到 $top/bin/ffmpeg"

  local actual
  actual="$(sha256_of "$tmp/$top/bin/ffmpeg")"
  if [[ -n "$LINUX_BIN_SHA256" && "$actual" != "$LINUX_BIN_SHA256" ]]; then
    die "ffmpeg 二进制 sha256 不符（期望 $LINUX_BIN_SHA256，实际 $actual）"
  fi

  cp "$tmp/$top/bin/ffmpeg" "$dest.tmp"
  chmod 0755 "$dest.tmp"
  mv "$dest.tmp" "$dest"
  rm -rf "$tmp"
  write_manifest "linux-x86_64" "$LINUX_ASSET" "$LINUX_ARCHIVE_SHA256" "$actual"
  say "linux-x86_64：完成 -> $dest（$(du -h "$dest" | cut -f1)，sha256 $actual）"
}

install_windows() {
  local dir="$VENDOR_DIR/windows-x86_64"
  local dest="$dir/ffmpeg.exe"
  mkdir -p "$dir"
  if [[ "$FORCE" -eq 0 ]] && cached_binary_ok "$dir" "$dest" "$WIN_BIN_SHA256"; then
    say "windows-x86_64：已就绪，跳过"
    return 0
  fi

  say "windows-x86_64：准备 ffmpeg.exe"
  local archive="$CACHE_DIR/$WIN_ASSET"
  download "$BASE_URL/$WIN_ASSET" "$archive" "$WIN_ARCHIVE_SHA256"

  local tmp
  tmp="$(mktemp -d)"
  local top="${WIN_ASSET%.zip}"
  say "  解压 bin/ffmpeg.exe"
  extract_zip_member "$archive" "$top/bin/ffmpeg.exe" "$tmp/ffmpeg.exe"

  local actual
  actual="$(sha256_of "$tmp/ffmpeg.exe")"
  if [[ -n "$WIN_BIN_SHA256" && "$actual" != "$WIN_BIN_SHA256" ]]; then
    die "ffmpeg.exe 二进制 sha256 不符（期望 $WIN_BIN_SHA256，实际 $actual）"
  fi

  cp "$tmp/ffmpeg.exe" "$dest.tmp"
  mv "$dest.tmp" "$dest"
  rm -rf "$tmp"
  write_manifest "windows-x86_64" "$WIN_ASSET" "$WIN_ARCHIVE_SHA256" "$actual"
  say "windows-x86_64：完成 -> $dest（$(du -h "$dest" | cut -f1)，sha256 $actual）"
}

say "内置 ffmpeg：$BUILD_LABEL"
say "vendor 目录：$VENDOR_DIR"
case "$PLATFORM" in
  linux-x86_64) install_linux ;;
  windows-x86_64) install_windows ;;
  all) install_linux; install_windows ;;
esac
say "完成。运行 cargo build 时 build.rs 会内嵌对应平台的 ffmpeg。"
