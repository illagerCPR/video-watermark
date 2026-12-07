#!/usr/bin/env bash
# 把 release 二进制打包为 AppImage（Linux）。
#
# 用法：scripts/build-appimage.sh [二进制路径]
#   默认 target/release/video-watermark；产物 dist/VideoWatermark-linux-x86_64.AppImage。
#
# 依赖：curl、sha256sum；appimagetool 首次自动下载固定版本并校验 sha256。
# 无 FUSE 的环境（容器 / CI）自动以 APPIMAGE_EXTRACT_AND_RUN=1 运行它。
set -euo pipefail
cd "$(dirname "$0")/.."

APPNAME=VideoWatermark
BIN_NAME=video-watermark
ARCH=x86_64
BIN="${1:-target/release/$BIN_NAME}"
APPDIR=build/AppDir
OUT="dist/$APPNAME-linux-$ARCH.AppImage"

APPIMAGETOOL_VERSION=1.9.1
APPIMAGETOOL_SHA256="ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0"
# appimagetool 1.9.1 不再内嵌 runtime，需要单独下载；固定到带 sha256 的发布版本。
RUNTIME_VERSION=20251108
RUNTIME_SHA256="2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"

[[ -x "$BIN" ]] || { echo "错误：缺可执行文件 $BIN（先 cargo build --release）" >&2; exit 1; }
VERSION="$(sed -n '/^\[workspace\.package\]/,/^\[/ s/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n1)"
[[ -n "$VERSION" ]] || { echo "错误：无法从 Cargo.toml 读取版本号" >&2; exit 1; }

# 1) appimagetool（固定版本 + sha256）
TOOL="build/appimagetool-$APPIMAGETOOL_VERSION-$ARCH.AppImage"
mkdir -p build dist
if [[ ! -f "$TOOL" ]] || ! echo "$APPIMAGETOOL_SHA256  $TOOL" | sha256sum -c - >/dev/null 2>&1; then
    echo "==> 下载 appimagetool $APPIMAGETOOL_VERSION"
    curl -fsSL --retry 3 --retry-delay 2 -o "$TOOL.tmp" \
        "https://github.com/AppImage/appimagetool/releases/download/$APPIMAGETOOL_VERSION/appimagetool-$ARCH.AppImage"
    echo "$APPIMAGETOOL_SHA256  $TOOL.tmp" | sha256sum -c - \
        || { rm -f "$TOOL.tmp"; echo "错误：appimagetool sha256 校验失败" >&2; exit 1; }
    mv "$TOOL.tmp" "$TOOL"
fi
chmod +x "$TOOL"

# 2) AppImage runtime（固定版本 + sha256；appimagetool 内建下载器不可靠）
RUNTIME="build/appimage-runtime-$RUNTIME_VERSION-$ARCH"
if [[ ! -f "$RUNTIME" ]] || ! echo "$RUNTIME_SHA256  $RUNTIME" | sha256sum -c - >/dev/null 2>&1; then
    echo "==> 下载 AppImage runtime $RUNTIME_VERSION"
    curl -fsSL --retry 3 --retry-delay 2 -o "$RUNTIME.tmp" \
        "https://github.com/AppImage/type2-runtime/releases/download/$RUNTIME_VERSION/runtime-$ARCH"
    echo "$RUNTIME_SHA256  $RUNTIME.tmp" | sha256sum -c - \
        || { rm -f "$RUNTIME.tmp"; echo "错误：AppImage runtime sha256 校验失败" >&2; exit 1; }
    mv "$RUNTIME.tmp" "$RUNTIME"
fi

# 3) AppDir 骨架
rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/applications" \
    "$APPDIR/usr/share/doc/$BIN_NAME" "$APPDIR/usr/share/icons/hicolor"

cp "$BIN" "$APPDIR/usr/bin/$BIN_NAME"
chmod +x "$APPDIR/usr/bin/$BIN_NAME"
cp LICENSE README.md "$APPDIR/usr/share/doc/$BIN_NAME/"

for size in 16 32 48 64 128 256; do
    dir="$APPDIR/usr/share/icons/hicolor/${size}x${size}/apps"
    mkdir -p "$dir"
    cp "assets/icons/video-watermark-$size.png" "$dir/video-watermark.png"
done

cat > "$APPDIR/AppRun" <<'EOF'
#!/bin/sh
# AppImage 入口：定位挂载目录后执行主程序（GUI / TUI / CLI 同一二进制）。
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/video-watermark" "$@"
EOF
chmod +x "$APPDIR/AppRun"

cat > "$APPDIR/video-watermark.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=VideoWatermark
Name[zh_CN]=视频水印工具
Comment=Video watermark tool (GUI / TUI / CLI)
Comment[zh_CN]=跨平台视频水印工具（图形界面 / 终端界面 / 命令行）
Exec=video-watermark
Icon=video-watermark
Categories=AudioVideo;Video;
Terminal=false
StartupWMClass=video-watermark
EOF
cp "$APPDIR/video-watermark.desktop" "$APPDIR/usr/share/applications/"

# 桌面文件与 AppImage 图标查找都在根目录找 icon / .DirIcon。
cp "assets/icons/video-watermark-256.png" "$APPDIR/video-watermark.png"
ln -sf video-watermark.png "$APPDIR/.DirIcon"

# 4) 打包（无 FUSE 时让 appimagetool 自解包运行）
echo "==> 生成 $OUT（版本 $VERSION）"
ARCH="$ARCH" VERSION="$VERSION" APPIMAGE_EXTRACT_AND_RUN=1 \
    "$TOOL" --no-appstream --runtime-file "$RUNTIME" "$APPDIR" "$OUT"

echo "产物：$OUT"
