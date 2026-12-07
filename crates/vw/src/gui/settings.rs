// SPDX-License-Identifier: GPL-3.0-or-later
//! GUI 设置持久化（ffmpeg 来源、最近目录、窗口大小）。
//!
//! 与 0.x 的 QSettings 对齐的核心点是 **ffmpeg 来源**：自动（内置优先）/
//! 强制内置 / 自定义路径。设置保存在平台配置目录的 `gui.json`，读取时对
//! 缺失字段与损坏内容保持宽容（回到默认值），不影响启动。

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 自动：内置优先，必要时按 ffbin 规则回退。
pub const FF_AUTO: &str = "auto";
/// 强制内置 ffmpeg。
pub const FF_INTERNAL: &str = "internal";
/// 自定义可执行文件路径。
pub const FF_CUSTOM: &str = "custom";

/// 环境变量名（与 CLI 共用）。
const FFMPEG_ENV: &str = "VIDEO_WATERMARK_FFMPEG";

/// GUI 设置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuiSettings {
    /// `auto` / `internal` / `custom`。
    pub ffmpeg_mode: String,
    /// 自定义 ffmpeg 路径（`custom` 模式使用）。
    pub ffmpeg_path: String,
    /// 最近一次输出目录（文件对话框起点）。
    pub last_output_dir: String,
    /// 最近一次批量输出目录。
    pub last_batch_dir: String,
    /// 上次窗口尺寸（宽, 高）。
    pub window: Option<[f32; 2]>,
}

impl Default for GuiSettings {
    fn default() -> Self {
        Self {
            ffmpeg_mode: FF_AUTO.to_string(),
            ffmpeg_path: String::new(),
            last_output_dir: String::new(),
            last_batch_dir: String::new(),
            window: None,
        }
    }
}

impl GuiSettings {
    /// 读取默认位置设置；文件缺失或损坏时返回默认值。
    pub fn load() -> Self {
        match default_path() {
            Some(path) => Self::load_from(&path),
            None => Self::default(),
        }
    }

    /// 从指定路径读取（测试与自定义位置使用）。
    pub fn load_from(path: &Path) -> Self {
        let Ok(text) = fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&text).unwrap_or_default()
    }

    /// 写入默认位置（尽力而为；失败不影响使用）。
    pub fn save(&self) {
        if let Some(path) = default_path() {
            let _ = self.save_to(&path);
        }
    }

    /// 写入指定路径（原子替换：先写临时文件再改名）。
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self)
            .map_err(|err| std::io::Error::other(err.to_string()))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, text)?;
        match fs::rename(&tmp, path) {
            Ok(()) => Ok(()),
            Err(_) => {
                // Windows 上 rename 不能覆盖已有文件。
                let _ = fs::remove_file(path);
                fs::rename(&tmp, path)
            }
        }
    }

    /// 把 ffmpeg 来源写入环境变量；返回可读错误（自定义路径无效等）。
    ///
    /// 必须在任何 ffmpeg 解析/线程启动之前调用。
    pub fn apply_ffmpeg_env(&self) -> Result<(), String> {
        self.apply_ffmpeg_env_key(FFMPEG_ENV)
    }

    fn apply_ffmpeg_env_key(&self, key: &str) -> Result<(), String> {
        match self.ffmpeg_mode.as_str() {
            FF_INTERNAL => {
                // SAFETY: GUI 启动早期（尚无 ffmpeg 线程）写环境变量。
                unsafe { std::env::set_var(key, "internal") };
                Ok(())
            }
            FF_CUSTOM => {
                if self.ffmpeg_path.trim().is_empty() {
                    return Err("自定义 ffmpeg 路径为空".to_string());
                }
                if !vw_core::subproc::is_executable_file(Path::new(&self.ffmpeg_path)) {
                    return Err(format!("自定义 ffmpeg 不可执行：{}", self.ffmpeg_path));
                }
                // SAFETY: 同上。
                unsafe { std::env::set_var(key, self.ffmpeg_path.trim()) };
                Ok(())
            }
            _ => {
                // SAFETY: 同上。
                unsafe { std::env::remove_var(key) };
                Ok(())
            }
        }
    }

    /// 最近输出目录（无效时返回 `None`）。
    pub fn output_dir(&self) -> Option<PathBuf> {
        non_empty_dir(&self.last_output_dir)
    }

    /// 最近批量目录（无效时返回 `None`）。
    pub fn batch_dir(&self) -> Option<PathBuf> {
        non_empty_dir(&self.last_batch_dir)
    }
}

fn non_empty_dir(value: &str) -> Option<PathBuf> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let path = PathBuf::from(value);
    path.is_dir().then_some(path)
}

/// 默认设置文件路径：`config_dir/video-watermark/gui.json`。
pub fn default_path() -> Option<PathBuf> {
    directories::ProjectDirs::from("io.github", "illagerCPR", "video-watermark")
        .map(|dirs| dirs.config_dir().join("gui.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir()
            .join(format!(
                "vw_gui_settings_{tag}_{}_{}",
                std::process::id(),
                nonce
            ))
            .join("gui.json")
    }

    #[test]
    fn settings_roundtrip() {
        let path = temp_path("roundtrip");
        let settings = GuiSettings {
            ffmpeg_mode: FF_CUSTOM.to_string(),
            ffmpeg_path: "/opt/ffmpeg".to_string(),
            last_output_dir: "/tmp/out".to_string(),
            last_batch_dir: "/tmp/batch".to_string(),
            window: Some([1200.0, 800.0]),
        };
        settings.save_to(&path).expect("保存设置");
        assert_eq!(GuiSettings::load_from(&path), settings);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn missing_or_corrupt_settings_fall_back_to_default() {
        let path = temp_path("corrupt");
        assert_eq!(GuiSettings::load_from(&path), GuiSettings::default());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{ not json").unwrap();
        assert_eq!(GuiSettings::load_from(&path), GuiSettings::default());
        assert_eq!(GuiSettings::default().ffmpeg_mode, FF_AUTO);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn custom_mode_requires_executable_path() {
        let mut settings = GuiSettings {
            ffmpeg_mode: FF_CUSTOM.to_string(),
            ..GuiSettings::default()
        };
        assert!(
            settings
                .apply_ffmpeg_env_key("VW_GUI_TEST_FFMPEG_EMPTY")
                .is_err()
        );

        settings.ffmpeg_path = "/definitely/not/ffmpeg".to_string();
        assert!(
            settings
                .apply_ffmpeg_env_key("VW_GUI_TEST_FFMPEG_BAD")
                .is_err()
        );

        settings.ffmpeg_mode = FF_INTERNAL.to_string();
        settings
            .apply_ffmpeg_env_key("VW_GUI_TEST_FFMPEG_INTERNAL")
            .expect("internal 模式不校验路径");
        assert_eq!(
            std::env::var("VW_GUI_TEST_FFMPEG_INTERNAL").unwrap(),
            "internal"
        );
        // SAFETY: 测试内单独键，未与其它线程共享。
        unsafe { std::env::remove_var("VW_GUI_TEST_FFMPEG_INTERNAL") };
    }

    #[test]
    fn invalid_recent_dirs_are_ignored() {
        let settings = GuiSettings {
            last_output_dir: "/no/such/dir".to_string(),
            last_batch_dir: String::new(),
            ..GuiSettings::default()
        };
        assert!(settings.output_dir().is_none());
        assert!(settings.batch_dir().is_none());
    }
}
