#!/usr/bin/env bash
# 打包 Linux 发布产物（tar.gz + AppImage）到 dist/，供本地验收与 release 工作流复用。
#
# 用法：scripts/package-linux.sh
set -euo pipefail
cd "$(dirname "$0")/.."

APPNAME=VideoWatermark
ARCH=x86_64
BIN="$PWD/target/release/video-watermark"
STAGE=build/package
OUT="dist/$APPNAME-linux-$ARCH.tar.gz"

[[ -x "$BIN" ]] || { echo "错误：缺 $BIN（先 cargo build --release）" >&2; exit 1; }
mkdir -p dist
rm -rf "$STAGE"
mkdir -p "$STAGE"

# 与 0.x 一致：压缩包内是直接可用的文件（无顶层目录）。
cp "$BIN" "$STAGE/video-watermark"
chmod +x "$STAGE/video-watermark"
cp LICENSE README.md "$STAGE/"

echo "==> 生成 $OUT"
tar -czf "$OUT" -C "$STAGE" video-watermark LICENSE README.md

bash scripts/build-appimage.sh "$BIN"

echo "Linux 产物："
ls -l "dist/$APPNAME-linux-$ARCH.tar.gz" "dist/$APPNAME-linux-$ARCH.AppImage"
