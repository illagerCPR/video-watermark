// SPDX-License-Identifier: GPL-3.0-or-later
//! 系统字体解析与加载。
//!
//! 与 0.x 的 `app/core/watermark.py` 对齐：
//!
//! - 用户给的字体名可以是**文件路径**、**家族名**（如 `微软雅黑`）、或
//!   **文件名**（`msyh.ttc`）；
//! - 别名表把中文显示名映射到常见字体文件名；
//! - 递归索引系统字体目录（Linux 的字体分布在多层子目录）；
//! - 都找不到时回退到自动挑选的默认字体（优先中文字体，其次任意无衬线
//!   字体），仍找不到才报错。
//!
//! 字体数据用 `ab_glyph` 读取轮廓，渲染在 [`crate::render`] 完成。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ab_glyph::{Font, FontVec};
use fontdb::{Database, Family, Query, Source, Stretch, Style, Weight};

/// 显示名（家族名）→ 常见字体文件名；键统一小写匹配。
pub const FONT_ALIASES: [(&str, &str); 22] = [
    ("微软雅黑", "msyh.ttc"),
    ("microsoft yahei", "msyh.ttc"),
    ("yahei", "msyh.ttc"),
    ("黑体", "simhei.ttf"),
    ("simhei", "simhei.ttf"),
    ("宋体", "simsun.ttc"),
    ("simsun", "simsun.ttc"),
    ("楷体", "simkai.ttf"),
    ("kaiti", "simkai.ttf"),
    ("等线", "Deng.ttf"),
    ("dengxian", "Deng.ttf"),
    ("隶书", "SIMLI.TTF"),
    // Linux 常见中文字体
    ("思源黑体", "NotoSansCJK-Regular.ttc"),
    ("noto sans cjk sc", "NotoSansCJK-Regular.ttc"),
    ("noto sans cjk", "NotoSansCJK-Regular.ttc"),
    ("文泉驿微米黑", "wqy-microhei.ttc"),
    ("文泉驿正黑", "wqy-zenhei.ttc"),
    ("wqy-microhei", "wqy-microhei.ttc"),
    ("wqy-zenhei", "wqy-zenhei.ttc"),
    ("arial", "arial.ttf"),
    ("times new roman", "times.ttf"),
    ("courier new", "cour.ttf"),
];

/// 部分字体文件的友好显示名（其余显示文件名）。
const FONT_DISPLAY_NAMES: [(&str, &str); 12] = [
    ("msyh.ttc", "微软雅黑"),
    ("msyhbd.ttc", "微软雅黑 Bold"),
    ("simhei.ttf", "黑体"),
    ("simsun.ttc", "宋体"),
    ("NotoSansCJK-Regular.ttc", "思源黑体"),
    ("NotoSansCJK-Bold.ttc", "思源黑体 Bold"),
    ("NotoSansCJKsc-Regular.otf", "思源黑体"),
    ("SourceHanSansSC-Regular.otf", "思源黑体"),
    ("wqy-microhei.ttc", "文泉驿微米黑"),
    ("wqy-zenhei.ttc", "文泉驿正黑"),
    ("DroidSansFallbackFull.ttf", "Droid Sans Fallback"),
    ("NotoSansCJK-Regular.ttf", "思源黑体"),
];

/// 默认中文字体候选（按优先级，与旧版一致）。
const CJK_CANDIDATES: [&str; 11] = [
    "msyh.ttc",                    // 微软雅黑（Windows）
    "msyhbd.ttc",                  // 微软雅黑 Bold（Windows）
    "simhei.ttf",                  // 黑体（Windows）
    "simsun.ttc",                  // 宋体（Windows）
    "Deng.ttf",                    // 等线（Windows）
    "simkai.ttf",                  // 楷体（Windows）
    "NotoSansCJK-Regular.ttc",     // 思源黑体（Debian/Ubuntu/openSUSE 等）
    "NotoSansCJKsc-Regular.otf",   // 思源黑体 SC（部分发行版）
    "SourceHanSansSC-Regular.otf", // 思源黑体（Adobe 命名）
    "wqy-microhei.ttc",            // 文泉驿微米黑
    "wqy-zenhei.ttc",              // 文泉驿正黑
];

/// 没有中文字体时尝试的通用无衬线家族名。
const LATIN_FALLBACKS: [&str; 8] = [
    "DejaVu Sans",
    "Liberation Sans",
    "Arial",
    "Segoe UI",
    "Noto Sans",
    "Ubuntu",
    "FreeSans",
    "Helvetica",
];

/// 字体加载错误。
#[derive(Debug, thiserror::Error)]
pub enum FontError {
    #[error("找不到可用字体（请求：{requested}）")]
    NotFound { requested: String },
    #[error("读取字体文件失败：{path}：{source}")]
    Read {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("解析字体数据失败：{path}")]
    Parse { path: String },
}

/// 加载好的字体 + 字号。
pub struct LoadedFont {
    font: FontVec,
    size: f32,
}

impl LoadedFont {
    /// 字体轮廓数据。
    pub fn font(&self) -> &FontVec {
        &self.font
    }

    /// 请求的字号（像素，等价于 Pillow 的 em 尺寸）。
    pub fn size(&self) -> f32 {
        self.size
    }

    /// 一个字体单位对应的像素数。
    ///
    /// Pillow / FreeType 的 `font_size` 是 em 尺寸，因此这里用
    /// `units_per_em` 换算；取不到时退回 ab_glyph 的字体高度。
    pub fn px_per_unit(&self) -> f32 {
        let units = self
            .font
            .units_per_em()
            .filter(|units| *units > 0.0)
            .unwrap_or_else(|| self.font.height_unscaled().max(1.0));
        self.size / units
    }
}

impl std::fmt::Debug for LoadedFont {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadedFont")
            .field("size", &self.size)
            .field("px_per_unit", &self.px_per_unit())
            .finish()
    }
}

/// 进程内字体索引：字体文件表 + 家族名表。
struct FontIndex {
    db: Database,
    /// 小写文件名 → 文件路径。
    files: HashMap<String, PathBuf>,
    /// 小写家族名 → 最匹配的常规字重 face。
    families: HashMap<String, fontdb::ID>,
}

impl FontIndex {
    fn build() -> Self {
        let mut db = Database::new();
        db.load_system_fonts();

        let mut files: HashMap<String, PathBuf> = HashMap::new();
        let mut families: HashMap<String, (fontdb::ID, bool)> = HashMap::new();
        for face in db.faces() {
            if let Some(path) = source_path(&face.source) {
                if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                    files.entry(name.to_lowercase()).or_insert(path);
                }
            }
            let regular = face.weight == Weight::NORMAL
                && face.style == Style::Normal
                && face.stretch == Stretch::Normal;
            for (family, _language) in &face.families {
                families
                    .entry(family.to_lowercase())
                    .and_modify(|(id, existing_regular)| {
                        if regular && !*existing_regular {
                            *id = face.id;
                            *existing_regular = true;
                        }
                    })
                    .or_insert((face.id, regular));
            }
        }

        Self {
            db,
            files,
            families: families
                .into_iter()
                .map(|(name, (id, _))| (name, id))
                .collect(),
        }
    }
}

fn source_path(source: &Source) -> Option<PathBuf> {
    match source {
        Source::File(path) => Some(path.clone()),
        Source::SharedFile(path, _) => Some(path.clone()),
        Source::Binary(_) => None,
    }
}

fn index() -> &'static FontIndex {
    static INDEX: OnceLock<FontIndex> = OnceLock::new();
    INDEX.get_or_init(FontIndex::build)
}

/// 字体文件对应的友好显示名；没有映射时返回文件名本身。
fn display_name(file_name: &str) -> String {
    let lower = file_name.to_lowercase();
    for (key, display) in FONT_DISPLAY_NAMES {
        if key.to_lowercase() == lower {
            return display.to_string();
        }
    }
    file_name.to_string()
}

/// 把用户给的字体名（路径 / 家族名 / 文件名）解析为字体文件路径。
///
/// 返回 `None` 表示找不到，调用方应回退到默认字体。
pub fn resolve_font_path(name: &str) -> Option<PathBuf> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let path = Path::new(name);
    if path.is_file() {
        return Some(path.to_path_buf());
    }

    let index = index();
    let lower = name.to_lowercase();
    let mut candidates: Vec<String> = Vec::new();
    if let Some((_, file)) = FONT_ALIASES
        .iter()
        .find(|(alias, _)| *alias == lower.as_str())
    {
        candidates.push((*file).to_string());
    }
    candidates.push(name.to_string());
    if !name.contains('.') {
        candidates.push(format!("{name}.ttf"));
        candidates.push(format!("{name}.ttc"));
        candidates.push(format!("{name}.otf"));
    }
    for candidate in candidates {
        if let Some(path) = index.files.get(&candidate.to_lowercase()) {
            return Some(path.clone());
        }
    }

    // 家族名（如 "Arial"、"Noto Sans CJK SC"）。
    index
        .families
        .get(&lower)
        .and_then(|id| index.db.face(*id))
        .and_then(|face| source_path(&face.source))
}

/// 自动选择一个支持中文的默认字体名；没有中文字体时回退到通用无衬线字体。
pub fn default_font_name() -> Option<String> {
    let index = index();
    for candidate in CJK_CANDIDATES {
        if index.files.contains_key(&candidate.to_lowercase()) {
            return Some(display_name(candidate));
        }
    }
    for family in LATIN_FALLBACKS {
        if index.families.contains_key(&family.to_lowercase()) {
            return Some(family.to_string());
        }
    }
    // 任意一个非粗体、非斜体的字体，保证文字水印在最小系统上也能渲染。
    let mut best: Option<(fontdb::ID, bool)> = None;
    for face in index.db.faces() {
        let regular = face.weight == Weight::NORMAL
            && face.style == Style::Normal
            && face.stretch == Stretch::Normal;
        match best {
            None => best = Some((face.id, regular)),
            Some((_, false)) if regular => best = Some((face.id, regular)),
            _ => {}
        }
    }
    best.and_then(|(id, _)| index.db.face(id))
        .and_then(|face| face.families.first())
        .map(|(family, _)| family.clone())
}

/// 返回系统可用字体显示名列表（供 GUI 下拉选择）。
pub fn list_available_fonts() -> Vec<String> {
    let index = index();
    let mut names: Vec<String> = FONT_ALIASES
        .iter()
        .map(|(alias, _)| (*alias).to_string())
        .collect();
    let mut seen: HashSet<String> = names.iter().map(|name| name.to_lowercase()).collect();

    let mut files: Vec<&String> = index.files.keys().collect();
    files.sort();
    for file in files {
        if seen.insert(file.clone()) {
            names.push(display_name(file));
        }
    }
    names
}

/// 加载字体；`name` 找不到时自动回退到默认字体。
pub fn load_font(name: &str, size: f32) -> Result<LoadedFont, FontError> {
    let requested = name.trim().to_string();
    let path = resolve_font_path(name)
        .or_else(|| default_font_name().and_then(|default| resolve_font_path(&default)))
        .ok_or_else(|| FontError::NotFound {
            requested: requested.clone(),
        })?;

    let data = std::fs::read(&path).map_err(|source| FontError::Read {
        path: path.display().to_string(),
        source,
    })?;
    let font = FontVec::try_from_vec(data).map_err(|_| FontError::Parse {
        path: path.display().to_string(),
    })?;
    Ok(LoadedFont {
        font,
        size: size.max(1.0),
    })
}

/// 按系统字体家族查询（供测试与诊断使用）。
pub fn query_family(family: &str) -> Option<PathBuf> {
    let index = index();
    let query = Query {
        families: &[Family::Name(family)],
        weight: Weight::NORMAL,
        stretch: Stretch::Normal,
        style: Style::Normal,
    };
    index
        .db
        .query(&query)
        .and_then(|id| index.db.face(id))
        .and_then(|face| source_path(&face.source))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 没有可用字体的最小系统上跳过依赖字体的断言。
    fn font_available() -> bool {
        default_font_name().is_some()
    }

    #[test]
    fn empty_and_missing_names_resolve_to_none() {
        assert_eq!(resolve_font_path(""), None);
        assert_eq!(resolve_font_path("   "), None);
        assert_eq!(resolve_font_path("definitely-not-a-font-xyz.ttf"), None);
    }

    #[test]
    fn default_font_is_resolvable_when_available() {
        if !font_available() {
            eprintln!("跳过：系统没有可用字体");
            return;
        }
        let name = default_font_name().expect("字体可用");
        let path = resolve_font_path(&name).expect("默认字体应能解析到文件");
        assert!(path.is_file(), "{} 不是文件", path.display());
    }

    #[test]
    fn absolute_path_is_accepted_directly() {
        if !font_available() {
            return;
        }
        let path = resolve_font_path(&default_font_name().unwrap()).unwrap();
        let by_path = resolve_font_path(path.to_str().unwrap()).expect("绝对路径应直接命中");
        assert_eq!(by_path, path);
    }

    #[test]
    fn loads_default_font_with_em_scale() {
        if !font_available() {
            eprintln!("跳过：系统没有可用字体");
            return;
        }
        let loaded = load_font("", 48.0).expect("默认字体应能加载");
        assert_eq!(loaded.size(), 48.0);
        let px_per_unit = loaded.px_per_unit();
        assert!(
            px_per_unit > 0.001 && px_per_unit < 1.0,
            "em=1000 左右的字体每单位应远小于 1 像素，实际 {px_per_unit}"
        );
    }

    #[test]
    fn alias_maps_to_known_file_when_present() {
        let index = index();
        for (alias, file) in FONT_ALIASES {
            if !index.files.contains_key(&file.to_lowercase()) {
                continue;
            }
            let resolved = resolve_font_path(alias).expect("别名应能解析");
            assert_eq!(
                resolved
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .to_lowercase(),
                file.to_lowercase(),
                "别名 {alias} 应命中 {file}"
            );
            return;
        }
        eprintln!("跳过：系统没有别名表中的字体");
    }

    #[test]
    fn font_list_is_not_empty_and_has_no_blank_entries() {
        if !font_available() {
            return;
        }
        let fonts = list_available_fonts();
        assert!(!fonts.is_empty());
        assert!(fonts.iter().all(|name| !name.trim().is_empty()));
    }

    #[test]
    fn family_query_resolves_common_families() {
        if !font_available() {
            return;
        }
        for family in LATIN_FALLBACKS {
            if let Some(path) = query_family(family) {
                assert!(path.is_file(), "{} 应指向字体文件", path.display());
                return;
            }
        }
        eprintln!("跳过：系统没有可查询的常见字体家族");
    }
}
