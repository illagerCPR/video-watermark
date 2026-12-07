// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows 可执行文件的图标与版本信息（与 0.x 的 PyInstaller 打包对齐）。
//!
//! 只在 Windows 目标上真正编译资源；其它平台直接跳过，避免引入额外工具链。

fn main() {
    println!("cargo:rerun-if-changed=../../assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let icon = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icon.ico");
    let mut res = winresource::WindowsResource::new();
    res.set_icon(icon.to_str().expect("图标路径不是合法 UTF-8"));
    res.set("ProductName", "VideoWatermark");
    res.set("FileDescription", "VideoWatermark video watermark tool");
    res.set("LegalCopyright", "GPL-3.0-or-later");
    res.set_language(0x0409);
    res.compile().expect("编译 Windows 资源失败");
}
