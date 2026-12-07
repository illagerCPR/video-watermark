// SPDX-License-Identifier: GPL-3.0-or-later
//! GUI（M7）：egui/eframe 图形界面。
//!
//! 模块职责：
//! - `settings`：ffmpeg 来源、最近目录、窗口大小的 JSON 持久化；
//! - `file_dialog`：文件选择（Windows 原生 rfd / 其它平台内置浏览器逻辑）；
//! - `app`：状态机 + egui 界面（主窗、预览、导出进度、批量、设置）。
//!
//! `run()` 只负责 eframe 启动与中文字体安装；界面逻辑可在 headless 测试里
//! 用 `egui::Context::run` 直接驱动（见 `tests`）。

pub mod app;
pub mod file_dialog;
pub mod settings;

use eframe::egui;

use app::GuiApp;
use settings::GuiSettings;

/// 启动图形界面，返回进程退出码。
pub fn run() -> i32 {
    let settings = GuiSettings::load();
    // 设置里的自定义 ffmpeg 必须在解析/启动后台线程之前生效。
    if let Err(err) = settings.apply_ffmpeg_env() {
        eprintln!("ffmpeg 设置无效，使用自动模式：{err}");
    }
    let size = settings
        .window
        .map(|[width, height]| [width.clamp(900.0, 3840.0), height.clamp(620.0, 2160.0)])
        .unwrap_or([1080.0, 720.0]);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("视频水印工具")
        .with_inner_size(size)
        .with_min_inner_size([900.0, 620.0]);
    if let Some(icon) = window_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    match eframe::run_native(
        "视频水印工具",
        options,
        Box::new(move |cc| Ok(Box::new(GuiApp::new_with_ctx(cc, settings)))),
    ) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("GUI 启动失败：{err}");
            1
        }
    }
}

/// 窗口 / 任务栏图标（内嵌 `assets/icon.png`，避免 eframe 默认的 "e" 图标）。
fn window_icon() -> Option<std::sync::Arc<egui::IconData>> {
    const ICON_PNG: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/icon.png"
    ));
    let image = image::load_from_memory(ICON_PNG).ok()?.into_rgba8();
    let (width, height) = image.dimensions();
    Some(std::sync::Arc::new(egui::IconData {
        rgba: image.into_raw(),
        width,
        height,
    }))
}

/// 把系统中文字体装进 egui（找不到时返回 false，界面仍可运行但中文可能缺字）。
pub fn install_chinese_font(ctx: &egui::Context) -> bool {
    let Some(name) = vw_core::font::default_font_name() else {
        return false;
    };
    let Some(path) = vw_core::font::resolve_font_path(&name) else {
        return false;
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return false;
    };
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "vw_cjk".to_owned(),
        egui::FontData::from_owned(bytes).into(),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .insert(0, "vw_cjk".to_owned());
    }
    ctx.set_fonts(fonts);
    true
}

#[cfg(test)]
mod tests;
