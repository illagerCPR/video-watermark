// SPDX-License-Identifier: GPL-3.0-or-later
//! 文件选择：Linux 用内置浏览器（状态机在此，界面在 `app`），Windows 用
//! 原生 `rfd` 对话框；两者都失败时仍可在输入框里手填路径。
//!
//! 内置浏览器只做最小可用集：目录列表（目录在前、按名称不区分大小写排序）、
//! 扩展名过滤、上一级、可输入路径。逻辑与 egui 解耦，便于 headless 测试。

use std::fs;
use std::path::{Path, PathBuf};

/// 对话框用途。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogMode {
    OpenFile,
    SaveFile,
    Folder,
}

/// 目录项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
}

/// 内置文件浏览器状态。
#[derive(Debug, Clone)]
pub struct FilePicker {
    pub title: String,
    pub mode: DialogMode,
    pub current_dir: PathBuf,
    /// 手动输入的路径（绝对路径或相对当前目录）。
    pub path_input: String,
    /// 保存模式的文件名。
    pub file_name: String,
    /// 扩展名过滤（小写、不带点）；空 = 不过滤。
    pub filter: Vec<String>,
    pub entries: Vec<Entry>,
    pub selected: Option<PathBuf>,
    pub error: Option<String>,
}

impl FilePicker {
    /// 新建浏览器；`start` 可以是目录、文件（取其父目录）或空（当前目录）。
    pub fn new(
        title: impl Into<String>,
        mode: DialogMode,
        start: Option<&Path>,
        filter: &[&str],
    ) -> Self {
        let dir = start
            .and_then(|path| {
                if path.is_dir() {
                    Some(path.to_path_buf())
                } else {
                    path.parent().map(Path::to_path_buf)
                }
            })
            .filter(|dir| dir.is_dir())
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let mut picker = Self {
            title: title.into(),
            mode,
            current_dir: dir,
            path_input: String::new(),
            file_name: String::new(),
            filter: filter
                .iter()
                .map(|ext| ext.trim_start_matches('.').to_ascii_lowercase())
                .filter(|ext| !ext.is_empty())
                .collect(),
            entries: Vec::new(),
            selected: None,
            error: None,
        };
        picker.refresh();
        picker
    }

    /// 重新扫描当前目录（目录在前，其次文件，名称不区分大小写排序）。
    pub fn refresh(&mut self) {
        self.entries.clear();
        let Ok(read_dir) = fs::read_dir(&self.current_dir) else {
            self.error = Some(format!("无法读取目录：{}", self.current_dir.display()));
            return;
        };
        self.error = None;
        for entry in read_dir.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if file_type.is_dir() {
                self.entries.push(Entry {
                    name,
                    path,
                    is_dir: true,
                });
            } else if file_type.is_file() && self.matches_filter(&path) {
                self.entries.push(Entry {
                    name,
                    path,
                    is_dir: false,
                });
            }
        }
        self.entries.sort_by(|left, right| {
            right
                .is_dir
                .cmp(&left.is_dir)
                .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
        });
    }

    fn matches_filter(&self, path: &Path) -> bool {
        if self.filter.is_empty() {
            return true;
        }
        path.extension()
            .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
            .is_some_and(|ext| self.filter.contains(&ext))
    }

    /// 进入目录；失败时设置 `error`。
    pub fn navigate(&mut self, dir: &Path) -> bool {
        if !dir.is_dir() {
            self.error = Some(format!("不是目录：{}", dir.display()));
            return false;
        }
        self.current_dir = dir.to_path_buf();
        self.path_input.clear();
        self.selected = None;
        self.refresh();
        true
    }

    /// 上一级（已在根目录时返回 false）。
    pub fn go_up(&mut self) -> bool {
        let Some(parent) = self.current_dir.parent().map(Path::to_path_buf) else {
            return false;
        };
        self.navigate(&parent)
    }

    /// 处理列表项：目录进入、文件选中。
    pub fn activate(&mut self, index: usize) {
        let Some(entry) = self.entries.get(index).cloned() else {
            return;
        };
        if entry.is_dir {
            self.navigate(&entry.path);
        } else {
            self.selected = Some(entry.path.clone());
            self.path_input = entry.path.display().to_string();
            if self.mode == DialogMode::SaveFile && self.file_name.is_empty() {
                self.file_name = entry.name;
            }
            self.error = None;
        }
    }

    /// 确认选择；失败时设置 `error` 并返回 `None`。
    pub fn confirm(&mut self) -> Option<PathBuf> {
        let typed = self.path_input.trim();
        match self.mode {
            DialogMode::OpenFile => {
                let path = if !typed.is_empty() {
                    self.resolve(typed)
                } else {
                    self.selected.clone()
                };
                match path {
                    Some(path) if path.is_file() => Some(path),
                    Some(path) if path.is_dir() => {
                        self.navigate(&path);
                        self.error = Some("已进入目录，请选择文件".to_string());
                        None
                    }
                    _ => {
                        self.error = Some("请选择要打开的文件".to_string());
                        None
                    }
                }
            }
            DialogMode::SaveFile => {
                let name = if !typed.is_empty() {
                    typed.to_string()
                } else {
                    self.file_name.trim().to_string()
                };
                if name.is_empty() {
                    self.error = Some("请填写输出文件名".to_string());
                    return None;
                }
                let Some(path) = self.resolve(&name) else {
                    self.error = Some("输出路径无效".to_string());
                    return None;
                };
                if path.parent().is_none() {
                    self.error = Some("输出路径无效".to_string());
                    return None;
                }
                Some(path)
            }
            DialogMode::Folder => {
                let path = if !typed.is_empty() {
                    self.resolve(typed)
                } else {
                    Some(self.current_dir.clone())
                };
                match path {
                    Some(path) if path.is_dir() => Some(path),
                    Some(path) => {
                        self.error = Some(format!("不是目录：{}", path.display()));
                        None
                    }
                    None => {
                        self.error = Some("请选择输出目录".to_string());
                        None
                    }
                }
            }
        }
    }

    fn resolve(&self, text: &str) -> Option<PathBuf> {
        let path = PathBuf::from(text);
        if path.is_absolute() {
            Some(path)
        } else {
            Some(self.current_dir.join(path))
        }
    }
}

/// 用系统原生对话框选择（仅 Windows；其它平台返回 `None`，改用内置浏览器）。
#[cfg(windows)]
pub fn native_dialog(
    title: &str,
    mode: DialogMode,
    start: Option<&Path>,
    filter_name: &str,
    extensions: &[&str],
) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new().set_title(title);
    if let Some(start) = start {
        dialog = dialog.set_directory(start);
    }
    if !extensions.is_empty() {
        dialog = dialog.add_filter(filter_name, extensions);
    }
    match mode {
        DialogMode::OpenFile => dialog.pick_file(),
        DialogMode::SaveFile => dialog.save_file(),
        DialogMode::Folder => dialog.pick_folder(),
    }
}

/// 非 Windows 平台没有内置原生文件对话框：由调用方回退到 [`FilePicker`]。
#[cfg(not(windows))]
#[allow(dead_code)] // 保留与 Windows 相同的签名，调用点无需 cfg 分支
pub fn native_dialog(
    _title: &str,
    _mode: DialogMode,
    _start: Option<&Path>,
    _filter_name: &str,
    _extensions: &[&str],
) -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "vw_gui_pick_{tag}_{}_{}",
                std::process::id(),
                nonce
            ));
            fs::create_dir_all(path.join("sub")).unwrap();
            fs::write(path.join("a.mp4"), b"x").unwrap();
            fs::write(path.join("b.MOV"), b"x").unwrap();
            fs::write(path.join("notes.txt"), b"x").unwrap();
            fs::write(path.join("sub").join("deep.mkv"), b"x").unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn lists_directories_first_and_filters_extensions() {
        let dir = TempDir::new("list");
        let picker = FilePicker::new(
            "打开",
            DialogMode::OpenFile,
            Some(dir.0.as_path()),
            &["mp4", "mov", "mkv"],
        );
        let names: Vec<&str> = picker.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["sub", "a.mp4", "b.MOV"]);
        assert!(picker.entries[0].is_dir);
        assert!(!picker.entries[1].is_dir);
    }

    #[test]
    fn navigate_filter_activate_and_go_up() {
        let dir = TempDir::new("nav");
        let mut picker = FilePicker::new(
            "打开",
            DialogMode::OpenFile,
            Some(dir.0.as_path()),
            &["mp4", "mov", "mkv"],
        );
        picker.activate(0);
        assert_eq!(picker.current_dir, dir.0.join("sub"));
        assert_eq!(picker.entries.len(), 1);
        assert_eq!(picker.entries[0].name, "deep.mkv");
        assert!(picker.go_up());
        assert_eq!(picker.current_dir, dir.0);

        picker.activate(1);
        assert_eq!(
            picker.selected.as_deref(),
            Some(dir.0.join("a.mp4").as_path())
        );
        assert_eq!(picker.confirm(), Some(dir.0.join("a.mp4")));
    }

    #[test]
    fn folder_and_save_modes_confirm() {
        let dir = TempDir::new("modes");

        let mut folder = FilePicker::new("目录", DialogMode::Folder, Some(dir.0.as_path()), &[]);
        assert_eq!(folder.confirm(), Some(dir.0.clone()));

        let mut save = FilePicker::new(
            "保存",
            DialogMode::SaveFile,
            Some(dir.0.as_path()),
            &["mp4"],
        );
        save.file_name = "out.mp4".to_string();
        assert_eq!(save.confirm(), Some(dir.0.join("out.mp4")));

        save.file_name.clear();
        assert!(save.confirm().is_none());
        assert!(save.error.as_deref().unwrap_or("").contains("文件名"));
    }

    #[test]
    fn typed_path_is_used_and_validated() {
        let dir = TempDir::new("typed");
        let mut picker = FilePicker::new(
            "打开",
            DialogMode::OpenFile,
            Some(dir.0.as_path()),
            &["mp4"],
        );
        picker.path_input = dir.0.join("a.mp4").display().to_string();
        assert_eq!(picker.confirm(), Some(dir.0.join("a.mp4")));

        picker.path_input = "missing.mp4".to_string();
        assert!(picker.confirm().is_none());
        assert!(picker.error.is_some());
    }

    #[test]
    fn invalid_directory_reports_error() {
        let mut picker = FilePicker::new(
            "打开",
            DialogMode::OpenFile,
            Some(Path::new("/definitely/not/here")),
            &[],
        );
        assert!(!picker.navigate(Path::new("/definitely/not/here")));
        assert!(picker.error.is_some());
    }
}
