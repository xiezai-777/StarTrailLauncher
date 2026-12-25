//! 统一系统字体发现、真实 OpenType 元数据解析、字重分族与回退机制。
//!
//! 设计原则：
//! - 不捆绑、不拷贝、不分发第三方字体（遵守 MiSans 等官方许可，保持轻量级原生 EXE 体积）。
//! - 运行时绝不静默联网下载字体；仅扫描本机 OS 字体目录及可选的用户本地字体目录。
//! - 严格限定字体扩展名（`.ttf`/`.otf`/`.ttc`/`.otc`）、扫描深度、文件数量与文件体积上限。
//! - 优先级：
//!   - 英文 / ASCII / 数字：Inter（静态 400/500/600 优先，其次可变字重 `wght`）→ OS 原生拉丁无衬线 → egui 默认回退。
//!   - 中文（简体）：MiSans 或 HarmonyOS Sans SC（静态 400/500/600 优先，其次可变字重 `wght`）
//!     → PingFang SC / Microsoft YaHei / Noto Sans CJK SC / Source Han Sans SC → 次级简体黑体。
//! - 族内顺序严格保持「拉丁字体在前、CJK 字体在后」，避免 CJK 字体内置 ASCII 覆盖 Inter 的英文与数字字形。
//! - 按 Regular (400) / Medium (500) / SemiBold (600) 分离字体族；严禁伪粗体、描边加粗或 700 粗体滥用；
//!   缺少真实 500/600 字重时优雅回退到真实可用 Medium/Regular 字面。

// R7 基础模块提供统一公开 API，供合并后全组件迁移与诊断调用。
#![allow(dead_code)]

use egui::epaint::text::VariationCoords;
use egui::{FontData, FontDefinitions, FontFamily, FontTweak};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

/// Medium (500) 独立字体族名称。
pub const MEDIUM_FAMILY_NAME: &str = "StarTrail-Medium";
/// SemiBold (600) 独立字体族名称。
pub const SEMIBOLD_FAMILY_NAME: &str = "StarTrail-SemiBold";
/// 兼容旧组件/测试的粗体族别名：在 R7 中映射到克制的 SemiBold (600) 字重栈，禁止伪粗体与 700 滥用。
pub const BOLD_FAMILY_NAME: &str = "StarTrail-Bold";

/// 向后兼容的语义字号常量（与 `typography::TextToken` 保持单一真相源一致）。
pub const BODY_SIZE: f32 = 14.0;
pub const BUTTON_SIZE: f32 = 13.5;
pub const AUX_SIZE: f32 = 12.5;
pub const CARD_TITLE_SIZE: f32 = 15.0;
pub const SECTION_TITLE_SIZE: f32 = 17.0;
pub const HERO_TITLE_SIZE: f32 = 24.0;

/// 字体发现与读取安全边界。
pub const MIN_FONT_BYTES: u64 = 1024;
pub const MAX_FONT_BYTES: u64 = 48 * 1024 * 1024;
pub const MAX_SCAN_DEPTH: usize = 4;
pub const MAX_SCANNED_DIRS: usize = 160;
pub const MAX_INSPECTED_FILES: usize = 1024;
pub const MAX_USER_DIR_UNFILTERED_FILES: usize = 64;

const MAX_TTC_FACES: u32 = 64;
const MAX_SFNT_TABLES: u16 = 256;
const MAX_NAME_TABLE_BYTES: usize = 256 * 1024;
const MAX_FVAR_TABLE_BYTES: usize = 64 * 1024;

static MEDIUM_AVAILABLE: AtomicBool = AtomicBool::new(false);
static SEMIBOLD_AVAILABLE: AtomicBool = AtomicBool::new(false);
static BOLD_AVAILABLE: AtomicBool = AtomicBool::new(false);

static SYSTEM_BUNDLE_CACHE: OnceLock<Arc<LoadedFontBundle>> = OnceLock::new();

/// R7 统一的三档正文/标题字重（禁止使用 Heavy/Black 或伪粗体）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontWeight {
    Regular,
    Medium,
    SemiBold,
}

impl FontWeight {
    pub const ALL: [Self; 3] = [Self::Regular, Self::Medium, Self::SemiBold];

    #[inline]
    pub const fn numeric(self) -> u16 {
        match self {
            Self::Regular => 400,
            Self::Medium => 500,
            Self::SemiBold => 600,
        }
    }

    #[inline]
    pub const fn family_name(self) -> Option<&'static str> {
        match self {
            Self::Regular => None,
            Self::Medium => Some(MEDIUM_FAMILY_NAME),
            Self::SemiBold => Some(SEMIBOLD_FAMILY_NAME),
        }
    }
}

/// 字体脚本角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontScript {
    Latin,
    Cjk,
    Monospace,
}

/// 字重解析来源：如实区分静态字面、真实可变轴插值与优雅降级，绝不谎称安装了缺失字重。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeightResolution {
    /// 真实静态字体文件匹配目标字重。
    ExactStatic,
    /// 真实可变字体（`fvar` `wght` 轴覆盖目标字重），通过 OpenType 变体坐标渲染。
    VariableAxis(u16),
    /// 缺少真实 SemiBold (600) 时，降级到同族真实 Medium (500)。
    FallbackMedium,
    /// 缺少真实 Medium (500) / SemiBold (600) 时，降级到同族真实 Regular (400)。
    FallbackRegular,
}

impl WeightResolution {
    #[inline]
    pub const fn is_genuine(self) -> bool {
        matches!(self, Self::ExactStatic | Self::VariableAxis(_))
    }
}

/// 字体来源目录类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FamilyOrigin {
    /// 用户本地字体目录中发现的首选字体（Inter / MiSans / HarmonyOS Sans SC）。
    UserLocalPreferred,
    /// 系统目录中发现的首选字体（Inter / MiSans / HarmonyOS Sans SC）。
    SystemPreferred,
    /// 用户本地字体目录中的回退字体。
    UserLocalFallback,
    /// 系统目录中的回退字体。
    SystemFallback,
}

/// 字体搜索目录配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontSearchDir {
    pub path: PathBuf,
    pub user_local: bool,
    /// 为 true 时（仅用于 StarTrail 专属本地字体目录），在上限内检查目录中全部合法字体文件而不依赖文件名预筛。
    pub inspect_all_font_files: bool,
}

/// 从 OpenType/TrueType/TTC 文件解析得到的单个字面元数据。
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedFaceMeta {
    pub face_index: u32,
    pub family_name: String,
    pub subfamily_name: String,
    pub full_name: String,
    pub postscript_name: String,
    pub weight_class: u16,
    pub width_class: u16,
    pub is_italic: bool,
    pub wght_axis: Option<(f32, f32, f32)>,
    pub units_per_em: u16,
    pub ascent: i16,
    pub descent: i16,
    pub line_gap: i16,
}

/// 最终选中并解析到某一脚本/字重槽位的字面诊断信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedFaceInfo {
    pub path: PathBuf,
    pub file_name: String,
    pub face_index: u32,
    pub family_name: String,
    pub subfamily_name: String,
    pub postscript_name: String,
    pub weight_class: u16,
    pub applied_var_weight: Option<u16>,
    pub resolution: WeightResolution,
    pub origin: FamilyOrigin,
    pub is_preferred_family: bool,
}

/// 单次字体发现与安装的真实状态报告（绝不虚报未验证的字体）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FontInstallReport {
    pub installed: bool,
    pub latin_regular: Option<ResolvedFaceInfo>,
    pub latin_medium: Option<ResolvedFaceInfo>,
    pub latin_semibold: Option<ResolvedFaceInfo>,
    pub cjk_regular: Option<ResolvedFaceInfo>,
    pub cjk_medium: Option<ResolvedFaceInfo>,
    pub cjk_semibold: Option<ResolvedFaceInfo>,
    pub mono_regular: Option<ResolvedFaceInfo>,
    pub scanned_dirs: usize,
    pub inspected_files: usize,
}

impl FontInstallReport {
    /// 是否确实在本地发现了 Inter 作为英文/数字主字体。
    pub fn has_preferred_latin(&self) -> bool {
        self.latin_regular
            .as_ref()
            .is_some_and(|f| f.is_preferred_family)
    }

    /// 是否确实在本地发现了 MiSans 或 HarmonyOS Sans SC 作为简体中文主字体。
    pub fn has_preferred_cjk(&self) -> bool {
        self.cjk_regular
            .as_ref()
            .is_some_and(|f| f.is_preferred_family)
    }

    pub fn face_for(&self, script: FontScript, weight: FontWeight) -> Option<&ResolvedFaceInfo> {
        match (script, weight) {
            (FontScript::Latin, FontWeight::Regular) => self.latin_regular.as_ref(),
            (FontScript::Latin, FontWeight::Medium) => self.latin_medium.as_ref(),
            (FontScript::Latin, FontWeight::SemiBold) => self.latin_semibold.as_ref(),
            (FontScript::Cjk, FontWeight::Regular) => self.cjk_regular.as_ref(),
            (FontScript::Cjk, FontWeight::Medium) => self.cjk_medium.as_ref(),
            (FontScript::Cjk, FontWeight::SemiBold) => self.cjk_semibold.as_ref(),
            (FontScript::Monospace, _) => self.mono_regular.as_ref(),
        }
    }

    /// 检查给定脚本与字重是否使用了真实对应字重（静态或可变 `wght`），而非降级到 Regular。
    pub fn has_genuine_weight(&self, script: FontScript, weight: FontWeight) -> bool {
        self.face_for(script, weight)
            .is_some_and(|f| f.resolution.is_genuine())
    }

    /// 检查给定字重在拉丁或中文任一脚本中是否有真实字面。
    pub fn has_any_genuine_weight(&self, weight: FontWeight) -> bool {
        self.has_genuine_weight(FontScript::Latin, weight)
            || self.has_genuine_weight(FontScript::Cjk, weight)
    }
}

/// 向后兼容的旧字体角色枚举（供 `theme::load_system_font` 与现有单测兼容）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontRole {
    Regular,
    Bold,
    Latin,
}

/// 向后兼容的静态候选路径条目。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontCandidate {
    pub path: &'static str,
    pub face_index: u32,
    pub role: FontRole,
}

/// 向后兼容的已加载字体结构。
pub struct LoadedFont {
    pub name: String,
    pub bytes: Arc<Vec<u8>>,
    pub face_index: u32,
    pub role: FontRole,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum FamilyGroup {
    // Latin
    Inter,
    SegoeUi,
    SanFrancisco,
    NotoSans,
    ModernLinuxSans,
    FallbackLatin,
    // CJK SC
    MiSans,
    HarmonyOsSansSc,
    PingFangSc,
    MicrosoftYaHei,
    NotoSansCjkSc,
    SecondaryCjkSc,
    // Monospace
    ModernMono,
    SystemMono,
}

#[derive(Debug, Clone)]
struct DiscoveredFace {
    path: PathBuf,
    file_name: String,
    user_local: bool,
    meta: ParsedFaceMeta,
    script: FontScript,
    group: FamilyGroup,
    tier: u8,
    sub_rank: u8,
    optical_penalty: u8,
    is_preferred_family: bool,
}

#[derive(Debug, Clone)]
struct LoadedSlot {
    key: String,
    bytes: Arc<Vec<u8>>,
    info: ResolvedFaceInfo,
}

#[derive(Debug, Clone)]
struct LoadedFontBundle {
    latin_regular: Option<LoadedSlot>,
    latin_medium: Option<LoadedSlot>,
    latin_semibold: Option<LoadedSlot>,
    cjk_regular: Option<LoadedSlot>,
    cjk_medium: Option<LoadedSlot>,
    cjk_semibold: Option<LoadedSlot>,
    mono_regular: Option<LoadedSlot>,
    report: FontInstallReport,
}

/// 静态 OS 候选字体清单（保留用于向后兼容 `theme::system_font_candidates()` 与诊断展示；
/// 实际安装优先使用 `system_font_search_dirs()` + 真实 OpenType 元数据发现）。
pub fn font_candidates() -> &'static [FontCandidate] {
    #[cfg(windows)]
    {
        &[
            FontCandidate { path: "C:\\Windows\\Fonts\\msyh.ttc", face_index: 0, role: FontRole::Regular },
            FontCandidate { path: "C:\\Windows\\Fonts\\msyhbd.ttc", face_index: 0, role: FontRole::Bold },
            FontCandidate { path: "C:\\Windows\\Fonts\\Deng.ttf", face_index: 0, role: FontRole::Regular },
            FontCandidate { path: "C:\\Windows\\Fonts\\Dengb.ttf", face_index: 0, role: FontRole::Bold },
            FontCandidate { path: "C:\\Windows\\Fonts\\simhei.ttf", face_index: 0, role: FontRole::Regular },
            FontCandidate { path: "C:\\Windows\\Fonts\\simsun.ttc", face_index: 0, role: FontRole::Regular },
            FontCandidate { path: "C:\\Windows\\Fonts\\SegUIVar.ttf", face_index: 0, role: FontRole::Latin },
            FontCandidate { path: "C:\\Windows\\Fonts\\segoeui.ttf", face_index: 0, role: FontRole::Latin },
            FontCandidate { path: "C:\\Windows\\Fonts\\seguisb.ttf", face_index: 0, role: FontRole::Latin },
            FontCandidate { path: "C:\\Windows\\Fonts\\arial.ttf", face_index: 0, role: FontRole::Latin },
        ]
    }
    #[cfg(target_os = "macos")]
    {
        &[
            FontCandidate { path: "/System/Library/Fonts/PingFang.ttc", face_index: 2, role: FontRole::Regular },
            FontCandidate { path: "/System/Library/Fonts/PingFang.ttc", face_index: 8, role: FontRole::Bold },
            FontCandidate { path: "/System/Library/Fonts/Hiragino Sans GB.ttc", face_index: 0, role: FontRole::Regular },
            FontCandidate { path: "/System/Library/Fonts/STHeiti Medium.ttc", face_index: 0, role: FontRole::Bold },
            FontCandidate { path: "/System/Library/Fonts/STHeiti Light.ttc", face_index: 0, role: FontRole::Regular },
            FontCandidate { path: "/System/Library/Fonts/SFNS.ttf", face_index: 0, role: FontRole::Latin },
            FontCandidate { path: "/System/Library/Fonts/HelveticaNeue.ttc", face_index: 0, role: FontRole::Latin },
            FontCandidate { path: "/System/Library/Fonts/Supplemental/Arial.ttf", face_index: 0, role: FontRole::Latin },
        ]
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        &[
            FontCandidate { path: "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", face_index: 2, role: FontRole::Regular },
            FontCandidate { path: "/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc", face_index: 2, role: FontRole::Bold },
            FontCandidate { path: "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc", face_index: 2, role: FontRole::Regular },
            FontCandidate { path: "/usr/share/fonts/truetype/noto/NotoSansCJK-Bold.ttc", face_index: 2, role: FontRole::Bold },
            FontCandidate { path: "/usr/share/fonts/opentype/noto/NotoSansCJKsc-Regular.otf", face_index: 0, role: FontRole::Regular },
            FontCandidate { path: "/usr/share/fonts/opentype/noto/NotoSansCJKsc-Bold.otf", face_index: 0, role: FontRole::Bold },
            FontCandidate { path: "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc", face_index: 0, role: FontRole::Regular },
            FontCandidate { path: "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc", face_index: 0, role: FontRole::Regular },
            FontCandidate { path: "/usr/share/fonts/truetype/artifacts/inter/Inter_400Regular.ttf", face_index: 0, role: FontRole::Latin },
            FontCandidate { path: "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", face_index: 0, role: FontRole::Latin },
            FontCandidate { path: "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf", face_index: 0, role: FontRole::Latin },
        ]
    }
}

/// 返回按优先级排序的本机字体发现目录（含用户本地目录、Windows 每用户安装路径、Linux/macOS 用户路径与系统字体目录）。
pub fn system_font_search_dirs() -> Vec<FontSearchDir> {
    let mut dirs = Vec::new();
    let mut seen = HashSet::new();
    let mut push_dir = |path: PathBuf, user_local: bool, inspect_all_font_files: bool| {
        if path.as_os_str().is_empty() {
            return;
        }
        if seen.insert(path.clone()) {
            dirs.push(FontSearchDir {
                path,
                user_local,
                inspect_all_font_files,
            });
        }
    };

    // 可选的用户显式字体目录（环境变量或 StarTrail 数据目录下的 fonts/）。
    if let Ok(custom) = std::env::var("STARTRAIL_FONT_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            push_dir(PathBuf::from(trimmed), true, true);
        }
    }
    push_dir(
        startrail_core::config::default_data_dir().join("fonts"),
        true,
        true,
    );

    #[cfg(windows)]
    {
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            let trimmed = local_app_data.trim();
            if !trimmed.is_empty() {
                push_dir(
                    PathBuf::from(trimmed)
                        .join("Microsoft")
                        .join("Windows")
                        .join("Fonts"),
                    true,
                    false,
                );
            }
        }
        let win_dir = std::env::var("WINDIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("C:\\Windows"));
        push_dir(win_dir.join("Fonts"), false, false);
    }

    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            let trimmed = home.trim();
            if !trimmed.is_empty() {
                push_dir(PathBuf::from(trimmed).join("Library").join("Fonts"), true, false);
            }
        }
        push_dir(PathBuf::from("/Library/Fonts"), true, false);
        push_dir(PathBuf::from("/System/Library/Fonts"), false, false);
        push_dir(PathBuf::from("/System/Library/Fonts/Supplemental"), false, false);
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    {
        if let Ok(xdg_data) = std::env::var("XDG_DATA_HOME") {
            let trimmed = xdg_data.trim();
            if !trimmed.is_empty() {
                push_dir(PathBuf::from(trimmed).join("fonts"), true, false);
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            let trimmed = home.trim();
            if !trimmed.is_empty() {
                let h = PathBuf::from(trimmed);
                push_dir(h.join(".local").join("share").join("fonts"), true, false);
                push_dir(h.join(".fonts"), true, false);
            }
        }
        push_dir(PathBuf::from("/usr/local/share/fonts"), false, false);
        push_dir(PathBuf::from("/usr/share/fonts"), false, false);
    }

    dirs
}

/// 仅允许合法的 SFNT/TTC 字体扩展名（拒绝文档、图片、可执行文件或网页压缩格式）。
pub fn is_allowed_font_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("ttf")
                || ext.eq_ignore_ascii_case("otf")
                || ext.eq_ignore_ascii_case("ttc")
                || ext.eq_ignore_ascii_case("otc")
        })
}

fn normalize_token(input: &str) -> String {
    input
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | '_' | '.'))
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn filename_matches_target_family(path: &Path) -> bool {
    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    let n = normalize_token(stem);
    const PREFIXES: &[&str] = &[
        "inter",
        "misans",
        "harmonyossans",
        "hmossans",
        "pingfang",
        "msyh",
        "microsoftyahei",
        "notosanscjk",
        "notocjk",
        "notosanssc",
        "sourcehansans",
        "deng",
        "hiraginosansgb",
        "stheiti",
        "heitisc",
        "wqy",
        "simhei",
        "simsun",
        "segoeui",
        "seguivar",
        "seguisb",
        "sfpro",
        "sfns",
        "sfcompact",
        "sfmono",
        "helveticaneue",
        "helvetica",
        "notosans",
        "ibmplexsans",
        "ibmplexmono",
        "dmsans",
        "dmmono",
        "ubuntu",
        "cantarell",
        "liberationsans",
        "liberationmono",
        "dejavusans",
        "arial",
        "carlito",
        "jetbrainsmono",
        "cascadia",
        "consola",
        "menlo",
        "cour",
    ];
    PREFIXES.iter().any(|p| n.starts_with(p) || n.contains(p))
}

// ----------------------------------------------------------------------------
// 零依赖安全 OpenType / TrueType / TTC 元数据解析器
// ----------------------------------------------------------------------------

#[inline]
fn read_u16_be(buf: &[u8], off: usize) -> Option<u16> {
    let b: [u8; 2] = buf.get(off..off.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_be_bytes(b))
}

#[inline]
fn read_i16_be(buf: &[u8], off: usize) -> Option<i16> {
    let b: [u8; 2] = buf.get(off..off.checked_add(2)?)?.try_into().ok()?;
    Some(i16::from_be_bytes(b))
}

#[inline]
fn read_u32_be(buf: &[u8], off: usize) -> Option<u32> {
    let b: [u8; 4] = buf.get(off..off.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_be_bytes(b))
}

#[inline]
fn read_i32_be(buf: &[u8], off: usize) -> Option<i32> {
    let b: [u8; 4] = buf.get(off..off.checked_add(4)?)?.try_into().ok()?;
    Some(i32::from_be_bytes(b))
}

fn is_valid_sfnt_version(tag: [u8; 4]) -> bool {
    tag == [0x00, 0x01, 0x00, 0x00] || tag == *b"OTTO" || tag == *b"true"
}

fn read_exact_at(file: &mut File, file_len: u64, offset: u64, len: usize) -> Option<Vec<u8>> {
    let end = offset.checked_add(len as u64)?;
    if end > file_len {
        return None;
    }
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut buf = vec![0u8; len];
    file.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn decode_utf16_be(raw: &[u8]) -> Option<String> {
    if raw.len() < 2 || raw.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    let s = String::from_utf16(&units).ok()?;
    let trimmed = s.trim().trim_matches('\0');
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn decode_mac_roman(raw: &[u8]) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let s: String = raw
        .iter()
        .copied()
        .filter(|&b| b != 0)
        .map(|b| b as char)
        .collect();
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

#[derive(Default)]
struct ParsedNames {
    family: Option<String>,
    subfamily: Option<String>,
    typographic_family: Option<String>,
    typographic_subfamily: Option<String>,
    full_name: Option<String>,
    postscript_name: Option<String>,
    /// 记录语言优先级分数，优先英文 (0x0409 / 0)，其次简体中文 (0x0804)，再其次其它语言。
    scores: HashMap<u16, u8>,
}

fn name_lang_score(platform_id: u16, encoding_id: u16, language_id: u16) -> Option<u8> {
    match platform_id {
        // Windows Unicode BMP / UCS-4
        3 if matches!(encoding_id, 1 | 10) => Some(match language_id {
            0x0409 => 100, // en-US
            0x0804 => 80,  // zh-CN
            _ => 40,
        }),
        // Unicode platform
        0 => Some(70),
        // Macintosh Roman
        1 if encoding_id == 0 => Some(match language_id {
            0 => 90, // English
            _ => 30,
        }),
        _ => None,
    }
}

fn parse_name_table(data: &[u8]) -> ParsedNames {
    let mut out = ParsedNames::default();
    let Some(count) = read_u16_be(data, 2) else {
        return out;
    };
    let Some(storage_off) = read_u16_be(data, 4).map(usize::from) else {
        return out;
    };
    let count = usize::from(count).min(2048);
    for i in 0..count {
        let Some(rec) = 6usize.checked_add(i * 12) else {
            break;
        };
        let Some(platform_id) = read_u16_be(data, rec) else {
            break;
        };
        let Some(encoding_id) = read_u16_be(data, rec + 2) else {
            break;
        };
        let Some(language_id) = read_u16_be(data, rec + 4) else {
            break;
        };
        let Some(name_id) = read_u16_be(data, rec + 6) else {
            break;
        };
        if !matches!(name_id, 1 | 2 | 4 | 6 | 16 | 17) {
            continue;
        }
        let Some(score) = name_lang_score(platform_id, encoding_id, language_id) else {
            continue;
        };
        if out.scores.get(&name_id).is_some_and(|&prev| prev >= score) {
            continue;
        }
        let Some(length) = read_u16_be(data, rec + 8).map(usize::from) else {
            continue;
        };
        let Some(str_off) = read_u16_be(data, rec + 10).map(usize::from) else {
            continue;
        };
        let Some(start) = storage_off.checked_add(str_off) else {
            continue;
        };
        let Some(end) = start.checked_add(length) else {
            continue;
        };
        let Some(raw) = data.get(start..end) else {
            continue;
        };
        let decoded = match platform_id {
            3 | 0 => decode_utf16_be(raw),
            1 => decode_mac_roman(raw),
            _ => None,
        };
        let Some(text) = decoded else {
            continue;
        };
        out.scores.insert(name_id, score);
        match name_id {
            1 => out.family = Some(text),
            2 => out.subfamily = Some(text),
            4 => out.full_name = Some(text),
            6 => out.postscript_name = Some(text),
            16 => out.typographic_family = Some(text),
            17 => out.typographic_subfamily = Some(text),
            _ => {}
        }
    }
    out
}

fn parse_fvar_wght_axis(data: &[u8]) -> Option<(f32, f32, f32)> {
    let axes_off = usize::from(read_u16_be(data, 4)?);
    let axis_count = usize::from(read_u16_be(data, 8)?).min(32);
    let axis_size = usize::from(read_u16_be(data, 10)?);
    if axis_size < 20 {
        return None;
    }
    for i in 0..axis_count {
        let off = axes_off.checked_add(i.checked_mul(axis_size)?)?;
        let tag = data.get(off..off.checked_add(4)?)?;
        if tag == b"wght" {
            let min_v = read_i32_be(data, off + 4)? as f32 / 65536.0;
            let def_v = read_i32_be(data, off + 8)? as f32 / 65536.0;
            let max_v = read_i32_be(data, off + 12)? as f32 / 65536.0;
            if min_v.is_finite()
                && def_v.is_finite()
                && max_v.is_finite()
                && min_v <= max_v
                && max_v > 0.0
            {
                return Some((min_v, def_v, max_v));
            }
        }
    }
    None
}

fn infer_weight_from_name(subfamily: &str, postscript: &str) -> Option<u16> {
    let combined = normalize_token(&format!("{subfamily} {postscript}"));
    if combined.contains("extrabold") || combined.contains("ultrabold") {
        Some(800)
    } else if combined.contains("semibold") || combined.contains("demibold") {
        Some(600)
    } else if combined.contains("medium") {
        Some(500)
    } else if combined.contains("bold") {
        Some(700)
    } else if combined.contains("extralight") || combined.contains("ultralight") {
        Some(200)
    } else if combined.contains("light") {
        Some(300)
    } else if combined.contains("thin") || combined.contains("hairline") {
        Some(100)
    } else if combined.contains("black") || combined.contains("heavy") {
        Some(900)
    } else if combined.contains("regular") || combined.contains("book") || combined.contains("normal") {
        Some(400)
    } else {
        None
    }
}

fn build_face_meta(
    face_index: u32,
    head: Option<&[u8]>,
    hhea: Option<&[u8]>,
    os2: Option<&[u8]>,
    name_bytes: Option<&[u8]>,
    fvar: Option<&[u8]>,
) -> Option<ParsedFaceMeta> {
    let head = head?;
    let units_per_em = read_u16_be(head, 18)?;
    if units_per_em == 0 {
        return None;
    }
    let mac_style = read_u16_be(head, 44).unwrap_or(0);
    let (ascent, descent, line_gap) = match hhea {
        Some(h) => (
            read_i16_be(h, 4).unwrap_or(0),
            read_i16_be(h, 6).unwrap_or(0),
            read_i16_be(h, 8).unwrap_or(0),
        ),
        None => (0, 0, 0),
    };
    let names = name_bytes.map(parse_name_table).unwrap_or_default();
    let family_name = names
        .typographic_family
        .or(names.family)
        .unwrap_or_default();
    let subfamily_name = names
        .typographic_subfamily
        .or(names.subfamily)
        .unwrap_or_default();
    let full_name = names.full_name.unwrap_or_default();
    let postscript_name = names.postscript_name.unwrap_or_default();

    let (os2_weight, width_class, fs_selection) = match os2 {
        Some(o) => (
            read_u16_be(o, 4).unwrap_or(0),
            read_u16_be(o, 6).unwrap_or(5),
            read_u16_be(o, 62).unwrap_or(0),
        ),
        None => (0, 5, 0),
    };
    let weight_class = if (100..=1000).contains(&os2_weight) {
        os2_weight
    } else {
        infer_weight_from_name(&subfamily_name, &postscript_name).unwrap_or(400)
    };
    let style_lc = format!(
        "{} {} {}",
        subfamily_name.to_ascii_lowercase(),
        full_name.to_ascii_lowercase(),
        postscript_name.to_ascii_lowercase()
    );
    let is_italic = (mac_style & 0x0002) != 0
        || (fs_selection & 0x0001) != 0
        || (fs_selection & 0x0200) != 0
        || style_lc.contains("italic")
        || style_lc.contains("oblique")
        || style_lc.contains("slanted");
    let wght_axis = fvar.and_then(parse_fvar_wght_axis);

    Some(ParsedFaceMeta {
        face_index,
        family_name,
        subfamily_name,
        full_name,
        postscript_name,
        weight_class,
        width_class,
        is_italic,
        wght_axis,
        units_per_em,
        ascent,
        descent,
        line_gap,
    })
}

/// 从内存中的 SFNT/TTC 字节解析全部字面的 OpenType 元数据（绝不 panic，坏文件返回空列表）。
pub fn inspect_font_bytes(bytes: &[u8]) -> Vec<ParsedFaceMeta> {
    if bytes.len() < 12 || bytes.len() as u64 > MAX_FONT_BYTES {
        return Vec::new();
    }
    let header_tag: [u8; 4] = match bytes.get(0..4).and_then(|s| s.try_into().ok()) {
        Some(t) => t,
        None => return Vec::new(),
    };
    let face_offsets: Vec<usize> = if header_tag == *b"ttcf" {
        let Some(num_fonts) = read_u32_be(bytes, 8) else {
            return Vec::new();
        };
        let count = num_fonts.min(MAX_TTC_FACES) as usize;
        let mut offs = Vec::with_capacity(count);
        for i in 0..count {
            let Some(off) = read_u32_be(bytes, 12 + i * 4) else {
                break;
            };
            offs.push(off as usize);
        }
        offs
    } else if is_valid_sfnt_version(header_tag) {
        vec![0]
    } else {
        return Vec::new();
    };

    let mut faces = Vec::with_capacity(face_offsets.len());
    for (idx, sfnt_off) in face_offsets.into_iter().enumerate() {
        let Some(ver) = bytes
            .get(sfnt_off..sfnt_off.saturating_add(4))
            .and_then(|s| s.try_into().ok())
        else {
            continue;
        };
        if !is_valid_sfnt_version(ver) {
            continue;
        }
        let Some(num_tables) = read_u16_be(bytes, sfnt_off + 4) else {
            continue;
        };
        let num_tables = usize::from(num_tables.min(MAX_SFNT_TABLES));
        let mut head = None;
        let mut hhea = None;
        let mut os2 = None;
        let mut name_tbl = None;
        let mut fvar = None;
        for t in 0..num_tables {
            let Some(rec) = sfnt_off.checked_add(12 + t * 16) else {
                break;
            };
            let Some(tag) = bytes.get(rec..rec.saturating_add(4)) else {
                break;
            };
            let Some(off) = read_u32_be(bytes, rec + 8).map(|v| v as usize) else {
                break;
            };
            let Some(len) = read_u32_be(bytes, rec + 12).map(|v| v as usize) else {
                break;
            };
            let slice = |max_len: usize| -> Option<&[u8]> {
                let capped = len.min(max_len);
                let end = off.checked_add(capped)?;
                bytes.get(off..end)
            };
            match tag {
                b"head" if len >= 54 => head = slice(64),
                b"hhea" if len >= 10 => hhea = slice(36),
                b"OS/2" if len >= 64 => os2 = slice(96),
                b"name" if len >= 6 => name_tbl = slice(MAX_NAME_TABLE_BYTES),
                b"fvar" if len >= 16 => fvar = slice(MAX_FVAR_TABLE_BYTES),
                _ => {}
            }
        }
        if let Some(meta) = build_face_meta(idx as u32, head, hhea, os2, name_tbl, fvar) {
            faces.push(meta);
        }
    }
    faces
}

/// 仅按表偏移读取文件中的 OpenType 元数据，避免在扫描阶段把数十 MiB 候选文件全部读入内存。
fn inspect_font_file(path: &Path, file_len: u64) -> Vec<ParsedFaceMeta> {
    if file_len < MIN_FONT_BYTES || file_len > MAX_FONT_BYTES {
        return Vec::new();
    }
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    let Some(hdr) = read_exact_at(&mut file, file_len, 0, 12) else {
        return Vec::new();
    };
    let header_tag: [u8; 4] = [hdr[0], hdr[1], hdr[2], hdr[3]];
    let face_offsets: Vec<u64> = if header_tag == *b"ttcf" {
        let Some(num_fonts) = read_u32_be(&hdr, 8) else {
            return Vec::new();
        };
        let count = num_fonts.min(MAX_TTC_FACES) as usize;
        let Some(tbl) = read_exact_at(&mut file, file_len, 12, count * 4) else {
            return Vec::new();
        };
        (0..count)
            .filter_map(|i| read_u32_be(&tbl, i * 4).map(u64::from))
            .collect()
    } else if is_valid_sfnt_version(header_tag) {
        vec![0]
    } else {
        return Vec::new();
    };

    let mut faces = Vec::with_capacity(face_offsets.len());
    for (idx, sfnt_off) in face_offsets.into_iter().enumerate() {
        let Some(sfnt_hdr) = read_exact_at(&mut file, file_len, sfnt_off, 12) else {
            continue;
        };
        let ver: [u8; 4] = [sfnt_hdr[0], sfnt_hdr[1], sfnt_hdr[2], sfnt_hdr[3]];
        if !is_valid_sfnt_version(ver) {
            continue;
        }
        let Some(num_tables) = read_u16_be(&sfnt_hdr, 4) else {
            continue;
        };
        let num_tables = usize::from(num_tables.min(MAX_SFNT_TABLES));
        let Some(dir_bytes) =
            read_exact_at(&mut file, file_len, sfnt_off + 12, num_tables * 16)
        else {
            continue;
        };
        let mut head_loc = None;
        let mut hhea_loc = None;
        let mut os2_loc = None;
        let mut name_loc = None;
        let mut fvar_loc = None;
        for t in 0..num_tables {
            let rec = t * 16;
            let tag = &dir_bytes[rec..rec + 4];
            let Some(off) = read_u32_be(&dir_bytes, rec + 8).map(u64::from) else {
                continue;
            };
            let Some(len) = read_u32_be(&dir_bytes, rec + 12).map(|v| v as usize) else {
                continue;
            };
            match tag {
                b"head" if len >= 54 => head_loc = Some((off, len.min(64))),
                b"hhea" if len >= 10 => hhea_loc = Some((off, len.min(36))),
                b"OS/2" if len >= 64 => os2_loc = Some((off, len.min(96))),
                b"name" if len >= 6 => name_loc = Some((off, len.min(MAX_NAME_TABLE_BYTES))),
                b"fvar" if len >= 16 => fvar_loc = Some((off, len.min(MAX_FVAR_TABLE_BYTES))),
                _ => {}
            }
        }
        let head = head_loc.and_then(|(o, l)| read_exact_at(&mut file, file_len, o, l));
        let hhea = hhea_loc.and_then(|(o, l)| read_exact_at(&mut file, file_len, o, l));
        let os2 = os2_loc.and_then(|(o, l)| read_exact_at(&mut file, file_len, o, l));
        let name_tbl = name_loc.and_then(|(o, l)| read_exact_at(&mut file, file_len, o, l));
        let fvar = fvar_loc.and_then(|(o, l)| read_exact_at(&mut file, file_len, o, l));
        if let Some(meta) = build_face_meta(
            idx as u32,
            head.as_deref(),
            hhea.as_deref(),
            os2.as_deref(),
            name_tbl.as_deref(),
            fvar.as_deref(),
        ) {
            faces.push(meta);
        }
    }
    faces
}

// ----------------------------------------------------------------------------
// 字体族分类、简体中文 TTC 校验与三档字重解析
// ----------------------------------------------------------------------------

fn has_bad_style_modifier(norm: &str) -> bool {
    const BAD: &[&str] = &[
        "condensed",
        "narrow",
        "compressed",
        "expanded",
        "extended",
        "serif",
        "emoji",
        "symbol",
        "math",
        "black",
        "script",
        "print",
        "handwriting",
    ];
    BAD.iter().any(|b| norm.contains(b))
}

fn strip_weight_suffix(norm: &str) -> &str {
    const SUFFIXES: &[&str] = &[
        "extralight",
        "ultralight",
        "extrabold",
        "ultrabold",
        "semibold",
        "demibold",
        "demilight",
        "regular",
        "medium",
        "normal",
        "heavy",
        "black",
        "light",
        "bold",
        "thin",
        "book",
    ];
    let mut cur = norm;
    for _ in 0..2 {
        let mut stripped = false;
        for suf in SUFFIXES {
            if let Some(rest) = cur.strip_suffix(suf) {
                if !rest.is_empty() {
                    cur = rest;
                    stripped = true;
                    break;
                }
            }
        }
        if !stripped {
            break;
        }
    }
    cur
}

fn classify_face(
    meta: &ParsedFaceMeta,
    file_stem: &str,
) -> Option<(FontScript, FamilyGroup, u8, u8, u8, bool)> {
    // 严格排除斜体、超窄压缩体，避免界面出现异常倾斜或挤压字形。
    if meta.is_italic || meta.width_class <= 3 {
        return None;
    }
    let fam = normalize_token(&meta.family_name);
    let ps = normalize_token(&meta.postscript_name);
    let full = normalize_token(&meta.full_name);
    let stem = normalize_token(file_stem);
    let raw_probe = if !fam.is_empty() {
        fam.as_str()
    } else if !ps.is_empty() {
        ps.as_str()
    } else {
        stem.as_str()
    };
    let probe = strip_weight_suffix(raw_probe);

    // 1. 等宽字体（用于 Monospace 家族与等宽数字/日志显示）。
    if probe.contains("mono") || probe.starts_with("consolas") || probe.starts_with("menlo") || probe.starts_with("cascadiacode") || probe.starts_with("couriernew") {
        if probe.contains("cjk") || has_bad_style_modifier(probe) {
            return None;
        }
        let tier_sub = if probe.starts_with("jetbrainsmono") {
            Some((FamilyGroup::ModernMono, 0, 0))
        } else if probe.starts_with("cascadiamono") || probe.starts_with("cascadiacode") {
            Some((FamilyGroup::ModernMono, 0, 1))
        } else if probe.starts_with("sfmono") {
            Some((FamilyGroup::ModernMono, 0, 2))
        } else if probe.starts_with("menlo") {
            Some((FamilyGroup::ModernMono, 0, 3))
        } else if probe.starts_with("consolas") {
            Some((FamilyGroup::ModernMono, 0, 4))
        } else if probe.starts_with("ibmplexmono") || probe.starts_with("dmmono") {
            Some((FamilyGroup::ModernMono, 0, 5))
        } else if probe.starts_with("dejavusansmono") {
            Some((FamilyGroup::SystemMono, 1, 0))
        } else if probe.starts_with("liberationmono") {
            Some((FamilyGroup::SystemMono, 1, 1))
        } else if probe.starts_with("notosansmono") {
            Some((FamilyGroup::SystemMono, 1, 2))
        } else if probe.starts_with("ubuntumono") || probe.starts_with("couriernew") {
            Some((FamilyGroup::SystemMono, 1, 3))
        } else {
            None
        };
        if let Some((group, tier, sub)) = tier_sub {
            return Some((FontScript::Monospace, group, tier, sub, 0, false));
        }
        return None;
    }

    if has_bad_style_modifier(probe) || has_bad_style_modifier(&full) {
        return None;
    }

    // 2. 首选简体中文：MiSans 或 HarmonyOS Sans SC（排除繁体 TC/HK、纯拉丁、少数民族脚本与 L3 增补包）。
    let is_misans = probe == "misans"
        || probe == "misansvf"
        || probe.starts_with("misansregular")
        || probe.starts_with("misansmedium")
        || probe.starts_with("misanssemibold")
        || probe.starts_with("misansdemibold")
        || probe.starts_with("misansnormal")
        || (probe.starts_with("misans")
            && !probe.contains("tc")
            && !probe.contains("hk")
            && !probe.contains("latin")
            && !probe.contains("l3")
            && !probe.contains("tibetan")
            && !probe.contains("arabic")
            && !probe.contains("thai")
            && !probe.contains("devanagari")
            && !probe.contains("khmer")
            && !probe.contains("lao")
            && !probe.contains("myanmar")
            && !probe.contains("gurmukhi"));
    if is_misans {
        return Some((FontScript::Cjk, FamilyGroup::MiSans, 0, 0, 0, true));
    }

    let is_harmony_sc = (probe.starts_with("harmonyossanssc") || probe.starts_with("hmossanssc"))
        || ((probe == "harmonyossans" || probe == "harmonyossansvf")
            && !ps.contains("tc")
            && !full.contains("tc")
            && !ps.contains("naskh"));
    if is_harmony_sc {
        return Some((FontScript::Cjk, FamilyGroup::HarmonyOsSansSc, 0, 1, 0, true));
    }

    // 3. 系统高质量简体中文回退（严格匹配 SC 字面，拒绝 JP/KR/TC/HK 错字形）。
    if probe == "pingfangsc"
        || meta.family_name.contains("苹方-简")
        || ps.starts_with("pingfangsc")
    {
        return Some((FontScript::Cjk, FamilyGroup::PingFangSc, 1, 0, 0, false));
    }
    if probe == "microsoftyahei" || meta.family_name == "微软雅黑" {
        return Some((FontScript::Cjk, FamilyGroup::MicrosoftYaHei, 1, 1, 0, false));
    }
    if probe == "microsoftyaheiui" || meta.family_name == "微软雅黑 UI" {
        return Some((FontScript::Cjk, FamilyGroup::MicrosoftYaHei, 1, 1, 1, false));
    }
    if probe == "notosanscjksc"
        || probe == "notosanssc"
        || ps.starts_with("notosanscjksc")
        || ps.starts_with("notosanssc")
    {
        return Some((FontScript::Cjk, FamilyGroup::NotoSansCjkSc, 1, 2, 0, false));
    }
    if probe == "sourcehansanssc"
        || probe == "sourcehansanscn"
        || ps.starts_with("sourcehansanssc")
        || ps.starts_with("sourcehansanscn")
        || meta.family_name.contains("思源黑体")
    {
        return Some((FontScript::Cjk, FamilyGroup::NotoSansCjkSc, 1, 3, 0, false));
    }
    if probe == "dengxian" || meta.family_name == "等线" {
        return Some((FontScript::Cjk, FamilyGroup::SecondaryCjkSc, 2, 0, 0, false));
    }
    if probe == "hiraginosansgb" || meta.family_name.contains("冬青黑体简体") {
        return Some((FontScript::Cjk, FamilyGroup::SecondaryCjkSc, 2, 1, 0, false));
    }
    if probe == "heitisc" || probe.starts_with("stheiti") {
        return Some((FontScript::Cjk, FamilyGroup::SecondaryCjkSc, 2, 2, 0, false));
    }
    if probe.starts_with("wenquanyimicrohei") || probe.starts_with("wenquanyizenhei") {
        return Some((FontScript::Cjk, FamilyGroup::SecondaryCjkSc, 2, 3, 0, false));
    }
    if probe == "simhei" || meta.family_name == "黑体" {
        return Some((FontScript::Cjk, FamilyGroup::SecondaryCjkSc, 2, 4, 0, false));
    }
    if probe == "simsun" || meta.family_name == "宋体" {
        return Some((FontScript::Cjk, FamilyGroup::SecondaryCjkSc, 2, 5, 0, false));
    }

    // 4. 首选拉丁/数字字体：Inter（优先标准 Inter / Inter 18pt / Inter 24pt，排除 Inter Tight）。
    if probe == "inter"
        || probe == "intervariable"
        || probe == "interv"
        || probe == "interui"
        || probe == "intertext"
        || probe == "inter18pt"
        || probe == "inter24pt"
        || probe == "inter28pt"
        || probe == "interdisplay"
    {
        let optical_penalty = if probe == "interdisplay" || probe == "inter28pt" {
            1
        } else {
            0
        };
        return Some((
            FontScript::Latin,
            FamilyGroup::Inter,
            0,
            0,
            optical_penalty,
            true,
        ));
    }

    // 5. OS 原生拉丁无衬线回退。
    if probe == "segoeuivariabletext" || probe == "segoeuivariable" || probe == "segoeui" {
        let optical_penalty = if probe == "segoeuivariable" { 0 } else { 0 };
        let sub = if probe.contains("variable") { 0 } else { 1 };
        return Some((
            FontScript::Latin,
            FamilyGroup::SegoeUi,
            1,
            sub,
            optical_penalty,
            false,
        ));
    }
    if probe == "sfprotext"
        || probe == "sfpro"
        || probe == "sfns"
        || probe == "sfcompacttext"
        || probe == "helveticaneue"
    {
        let sub = if probe.starts_with("sfpro") || probe == "sfns" {
            0
        } else {
            1
        };
        return Some((FontScript::Latin, FamilyGroup::SanFrancisco, 1, sub, 0, false));
    }
    if probe == "notosans" {
        return Some((FontScript::Latin, FamilyGroup::NotoSans, 1, 2, 0, false));
    }
    if probe == "ibmplexsans" {
        return Some((FontScript::Latin, FamilyGroup::ModernLinuxSans, 1, 3, 0, false));
    }
    if probe == "dmsans" {
        return Some((FontScript::Latin, FamilyGroup::ModernLinuxSans, 1, 4, 0, false));
    }
    if probe == "ubuntu" || probe == "cantarell" {
        return Some((FontScript::Latin, FamilyGroup::ModernLinuxSans, 1, 5, 0, false));
    }
    if probe == "liberationsans" {
        return Some((FontScript::Latin, FamilyGroup::ModernLinuxSans, 1, 6, 0, false));
    }
    if probe == "dejavusans" {
        return Some((FontScript::Latin, FamilyGroup::ModernLinuxSans, 1, 7, 0, false));
    }
    if probe == "arial" || probe == "helvetica" || probe == "carlito" {
        return Some((FontScript::Latin, FamilyGroup::FallbackLatin, 2, 0, 0, false));
    }

    None
}

fn static_weight_distance(weight_class: u16, target: FontWeight) -> Option<u16> {
    let (min_w, ideal, max_w) = match target {
        FontWeight::Regular => (380, 400, 440),
        FontWeight::Medium => (480, 500, 549),
        FontWeight::SemiBold => (550, 600, 649),
    };
    if (min_w..=max_w).contains(&weight_class) {
        Some(weight_class.abs_diff(ideal))
    } else {
        None
    }
}

fn supports_variable_weight(face: &DiscoveredFace, target: FontWeight) -> bool {
    let w = target.numeric() as f32;
    face.meta
        .wght_axis
        .is_some_and(|(min_v, _, max_v)| min_v <= w && w <= max_v)
}

#[derive(Debug, Clone)]
struct SelectedFace {
    face: DiscoveredFace,
    applied_var_weight: Option<u16>,
    resolution: WeightResolution,
}

fn match_weight_candidate(
    face: &DiscoveredFace,
    target: FontWeight,
) -> Option<(u8, u16, u8, u8, u8, u8, u32, WeightResolution, Option<u16>)> {
    let is_var = face.meta.wght_axis.is_some();
    let user_rank = if face.user_local { 0u8 } else { 1u8 };

    // 优先静态字面（更稳定、无变体插值偏差），其次真实可变 `wght` 轴。
    if !is_var {
        let dist = static_weight_distance(face.meta.weight_class, target)?;
        return Some((
            face.tier,
            dist,
            0, // static beats variable within same tier
            face.sub_rank,
            face.optical_penalty,
            user_rank,
            face.meta.face_index,
            WeightResolution::ExactStatic,
            None,
        ));
    }

    if supports_variable_weight(face, target) {
        return Some((
            face.tier,
            0,
            1, // variable after exact static within same tier
            face.sub_rank,
            face.optical_penalty,
            user_rank,
            face.meta.face_index,
            WeightResolution::VariableAxis(target.numeric()),
            Some(target.numeric()),
        ));
    }

    None
}

fn pick_best_face(
    faces: &[DiscoveredFace],
    script: FontScript,
    target: FontWeight,
    restrict_group: Option<FamilyGroup>,
) -> Option<SelectedFace> {
    let mut best: Option<(
        (u8, u8, u8, u8, u16, u8, u32, String),
        SelectedFace,
    )> = None;

    for face in faces {
        if face.script != script {
            continue;
        }
        if let Some(g) = restrict_group {
            if face.group != g {
                continue;
            }
        }
        let Some((tier, dist, var_rank, sub_rank, opt_pen, user_rank, idx, res, var_w)) =
            match_weight_candidate(face, target)
        else {
            continue;
        };
        // 排名键：家族档位 > 子家族顺序 > 静态优先于可变 > 视觉尺寸匹配 > 字重误差 > 用户目录优先 > face_index > 路径稳定排序
        let sort_key = (
            tier,
            sub_rank,
            var_rank,
            opt_pen,
            dist,
            user_rank,
            idx,
            face.path.to_string_lossy().into_owned(),
        );
        let replace = best
            .as_ref()
            .is_none_or(|(best_key, _)| sort_key < *best_key);
        if replace {
            best = Some((
                sort_key,
                SelectedFace {
                    face: face.clone(),
                    applied_var_weight: var_w,
                    resolution: res,
                },
            ));
        }
    }

    best.map(|(_, sel)| sel)
}

fn resolve_script_weights(
    faces: &[DiscoveredFace],
    script: FontScript,
) -> (Option<SelectedFace>, Option<SelectedFace>, Option<SelectedFace>) {
    let Some(regular) = pick_best_face(faces, script, FontWeight::Regular, None) else {
        return (None, None, None);
    };
    let group = regular.face.group;

    // 同家族内寻找真实 Medium (500)，缺失则优雅回退到真实 Regular (400)，严禁伪粗体或跨家族混拼。
    let medium = pick_best_face(faces, script, FontWeight::Medium, Some(group)).unwrap_or_else(|| {
        SelectedFace {
            face: regular.face.clone(),
            applied_var_weight: regular.applied_var_weight,
            resolution: WeightResolution::FallbackRegular,
        }
    });

    // 同家族内寻找真实 SemiBold (600)，缺失则优先降级到同族真实 Medium (500)，否则优雅回退到 Regular (400)。
    let semibold =
        pick_best_face(faces, script, FontWeight::SemiBold, Some(group)).unwrap_or_else(|| {
            if medium.resolution.is_genuine() {
                SelectedFace {
                    face: medium.face.clone(),
                    applied_var_weight: medium.applied_var_weight,
                    resolution: WeightResolution::FallbackMedium,
                }
            } else {
                SelectedFace {
                    face: regular.face.clone(),
                    applied_var_weight: regular.applied_var_weight,
                    resolution: WeightResolution::FallbackRegular,
                }
            }
        });

    (Some(regular), Some(medium), Some(semibold))
}

fn scan_font_dirs(dirs: &[FontSearchDir]) -> (Vec<DiscoveredFace>, usize, usize) {
    let mut faces = Vec::new();
    let mut scanned_dirs = 0usize;
    let mut inspected_files = 0usize;
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();

    for root in dirs {
        if scanned_dirs >= MAX_SCANNED_DIRS || inspected_files >= MAX_INSPECTED_FILES {
            break;
        }
        if !root.path.is_dir() {
            continue;
        }
        let mut stack: Vec<(PathBuf, usize)> = vec![(root.path.clone(), 0)];
        let mut unfiltered_in_root = 0usize;

        while let Some((dir, depth)) = stack.pop() {
            if scanned_dirs >= MAX_SCANNED_DIRS || inspected_files >= MAX_INSPECTED_FILES {
                break;
            }
            let canon = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
            if !visited_dirs.insert(canon) {
                continue;
            }
            scanned_dirs += 1;

            let Ok(read_dir) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut entries: Vec<PathBuf> = read_dir
                .filter_map(|e| e.ok().map(|entry| entry.path()))
                .collect();
            entries.sort();

            for path in entries {
                if inspected_files >= MAX_INSPECTED_FILES {
                    break;
                }
                let Ok(meta) = std::fs::metadata(&path) else {
                    continue;
                };
                if meta.is_dir() {
                    if depth < MAX_SCAN_DEPTH {
                        stack.push((path, depth + 1));
                    }
                    continue;
                }
                if !meta.is_file() || !is_allowed_font_extension(&path) {
                    continue;
                }
                let file_len = meta.len();
                if !(MIN_FONT_BYTES..=MAX_FONT_BYTES).contains(&file_len) {
                    continue;
                }
                if !root.inspect_all_font_files {
                    if !filename_matches_target_family(&path) {
                        continue;
                    }
                } else {
                    if unfiltered_in_root >= MAX_USER_DIR_UNFILTERED_FILES {
                        break;
                    }
                    unfiltered_in_root += 1;
                }

                inspected_files += 1;
                let file_name = path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "font".into());
                let file_stem = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();

                for parsed in inspect_font_file(&path, file_len) {
                    if let Some((script, group, tier, sub_rank, optical_penalty, is_preferred)) =
                        classify_face(&parsed, &file_stem)
                    {
                        faces.push(DiscoveredFace {
                            path: path.clone(),
                            file_name: file_name.clone(),
                            user_local: root.user_local,
                            meta: parsed,
                            script,
                            group,
                            tier,
                            sub_rank,
                            optical_penalty,
                            is_preferred_family: is_preferred,
                        });
                    }
                }
            }
        }
    }

    (faces, scanned_dirs, inspected_files)
}

fn read_bounded_font_blob(
    path: &Path,
    cache: &mut HashMap<PathBuf, Arc<Vec<u8>>>,
) -> Option<Arc<Vec<u8>>> {
    if let Some(existing) = cache.get(path) {
        return Some(existing.clone());
    }
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || !(MIN_FONT_BYTES..=MAX_FONT_BYTES).contains(&meta.len()) {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if !(MIN_FONT_BYTES..=MAX_FONT_BYTES).contains(&(bytes.len() as u64)) {
        return None;
    }
    let arc = Arc::new(bytes);
    cache.insert(path.to_path_buf(), arc.clone());
    Some(arc)
}

fn origin_of(face: &DiscoveredFace) -> FamilyOrigin {
    match (face.user_local, face.is_preferred_family) {
        (true, true) => FamilyOrigin::UserLocalPreferred,
        (false, true) => FamilyOrigin::SystemPreferred,
        (true, false) => FamilyOrigin::UserLocalFallback,
        (false, false) => FamilyOrigin::SystemFallback,
    }
}

fn materialize_slot(
    sel: Option<SelectedFace>,
    blob_cache: &mut HashMap<PathBuf, Arc<Vec<u8>>>,
) -> Option<LoadedSlot> {
    let sel = sel?;
    let bytes = read_bounded_font_blob(&sel.face.path, blob_cache)?;
    let var_suffix = sel
        .applied_var_weight
        .map(|w| format!(":w{w}"))
        .unwrap_or_default();
    let key = format!(
        "st:{}:{}:{}{}",
        sel.face.file_name,
        sel.face.meta.face_index,
        sel.face.meta.weight_class,
        var_suffix
    );
    let info = ResolvedFaceInfo {
        path: sel.face.path.clone(),
        file_name: sel.face.file_name.clone(),
        face_index: sel.face.meta.face_index,
        family_name: sel.face.meta.family_name.clone(),
        subfamily_name: sel.face.meta.subfamily_name.clone(),
        postscript_name: sel.face.meta.postscript_name.clone(),
        weight_class: sel.face.meta.weight_class,
        applied_var_weight: sel.applied_var_weight,
        resolution: sel.resolution,
        origin: origin_of(&sel.face),
        is_preferred_family: sel.face.is_preferred_family,
    };
    Some(LoadedSlot { key, bytes, info })
}

fn discover_font_bundle(dirs: &[FontSearchDir]) -> LoadedFontBundle {
    let (faces, scanned_dirs, inspected_files) = scan_font_dirs(dirs);
    let (lat_r, lat_m, lat_sb) = resolve_script_weights(&faces, FontScript::Latin);
    let (cjk_r, cjk_m, cjk_sb) = resolve_script_weights(&faces, FontScript::Cjk);
    let mono_r = pick_best_face(&faces, FontScript::Monospace, FontWeight::Regular, None);

    let mut blob_cache = HashMap::new();
    let latin_regular = materialize_slot(lat_r, &mut blob_cache);
    let latin_medium = materialize_slot(lat_m, &mut blob_cache);
    let latin_semibold = materialize_slot(lat_sb, &mut blob_cache);
    let cjk_regular = materialize_slot(cjk_r, &mut blob_cache);
    let cjk_medium = materialize_slot(cjk_m, &mut blob_cache);
    let cjk_semibold = materialize_slot(cjk_sb, &mut blob_cache);
    let mono_regular = materialize_slot(mono_r, &mut blob_cache);

    let installed = latin_regular.is_some() || cjk_regular.is_some() || mono_regular.is_some();
    let report = FontInstallReport {
        installed,
        latin_regular: latin_regular.as_ref().map(|s| s.info.clone()),
        latin_medium: latin_medium.as_ref().map(|s| s.info.clone()),
        latin_semibold: latin_semibold.as_ref().map(|s| s.info.clone()),
        cjk_regular: cjk_regular.as_ref().map(|s| s.info.clone()),
        cjk_medium: cjk_medium.as_ref().map(|s| s.info.clone()),
        cjk_semibold: cjk_semibold.as_ref().map(|s| s.info.clone()),
        mono_regular: mono_regular.as_ref().map(|s| s.info.clone()),
        scanned_dirs,
        inspected_files,
    };

    LoadedFontBundle {
        latin_regular,
        latin_medium,
        latin_semibold,
        cjk_regular,
        cjk_medium,
        cjk_semibold,
        mono_regular,
        report,
    }
}

fn system_font_bundle() -> Arc<LoadedFontBundle> {
    SYSTEM_BUNDLE_CACHE
        .get_or_init(|| {
            let dirs = system_font_search_dirs();
            Arc::new(discover_font_bundle(&dirs))
        })
        .clone()
}

fn build_font_data(slot: &LoadedSlot) -> FontData {
    // 保持真实字形度量与严格基线对齐（scale=1.0, y_offset=0.0），同时将细空格设为 0.45 空格宽以优化中英混排。
    let mut tweak = FontTweak {
        thin_space_width: 0.45,
        ..FontTweak::default()
    };
    if let Some(w) = slot.info.applied_var_weight {
        tweak.coords = VariationCoords::new([(b"wght", w as f32)]);
    }
    FontData::from_blob(slot.bytes.clone(), slot.info.face_index).tweak(tweak)
}

fn push_unique(list: &mut Vec<String>, key: &str) {
    if !list.iter().any(|existing| existing == key) {
        list.push(key.to_owned());
    }
}

fn build_family_chain(
    primary_slots: &[Option<&LoadedSlot>],
    existing_fallbacks: &[String],
) -> Vec<String> {
    let mut chain = Vec::new();
    for slot in primary_slots.iter().flatten() {
        push_unique(&mut chain, &slot.key);
    }
    for old in existing_fallbacks {
        if !old.starts_with("st:") {
            push_unique(&mut chain, old);
        }
    }
    chain
}

fn apply_bundle_to_context(ctx: &egui::Context, bundle: &LoadedFontBundle) -> FontInstallReport {
    if !bundle.report.installed {
        return bundle.report.clone();
    }

    let mut defs: FontDefinitions = ctx.fonts(|f| f.definitions().clone());
    let mut register_slot = |slot: &Option<LoadedSlot>| {
        if let Some(s) = slot {
            defs.font_data
                .entry(s.key.clone())
                .or_insert_with(|| Arc::new(build_font_data(s)));
        }
    };
    register_slot(&bundle.latin_regular);
    register_slot(&bundle.latin_medium);
    register_slot(&bundle.latin_semibold);
    register_slot(&bundle.cjk_regular);
    register_slot(&bundle.cjk_medium);
    register_slot(&bundle.cjk_semibold);
    register_slot(&bundle.mono_regular);

    let existing_prop = defs
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let existing_mono = defs
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    // 关键顺序：每个字重族均严格将 Latin (Inter/系统拉丁) 置于首位，CJK (MiSans/HarmonyOS Sans SC/系统简体) 紧随其后。
    let regular_chain = build_family_chain(
        &[bundle.latin_regular.as_ref(), bundle.cjk_regular.as_ref()],
        &existing_prop,
    );
    let medium_chain = build_family_chain(
        &[bundle.latin_medium.as_ref(), bundle.cjk_medium.as_ref()],
        &existing_prop,
    );
    let semibold_chain = build_family_chain(
        &[bundle.latin_semibold.as_ref(), bundle.cjk_semibold.as_ref()],
        &existing_prop,
    );
    let mono_chain = build_family_chain(
        &[
            bundle.mono_regular.as_ref(),
            bundle.latin_regular.as_ref(),
            bundle.cjk_regular.as_ref(),
        ],
        &existing_mono,
    );

    let mut families: BTreeMap<FontFamily, Vec<String>> = defs.families;
    families.insert(FontFamily::Proportional, regular_chain);
    families.insert(FontFamily::Monospace, mono_chain);
    families.insert(
        FontFamily::Name(Arc::from(MEDIUM_FAMILY_NAME)),
        medium_chain,
    );
    families.insert(
        FontFamily::Name(Arc::from(SEMIBOLD_FAMILY_NAME)),
        semibold_chain.clone(),
    );
    // 向后兼容旧 StarTrail-Bold 族：映射到克制的 SemiBold (600) 链，减少粗体滥用且不触发缺族 panic。
    families.insert(
        FontFamily::Name(Arc::from(BOLD_FAMILY_NAME)),
        semibold_chain,
    );
    defs.families = families;

    ctx.set_fonts(defs);
    bundle.report.clone()
}

/// 扫描并安装指定目录列表中的字体到目标 Context（无全局缓存、不修改全局原子标志，适合隔离单测与自定义目录验证）。
pub fn install_fonts_from_dirs(
    ctx: &egui::Context,
    dirs: &[FontSearchDir],
) -> FontInstallReport {
    let bundle = discover_font_bundle(dirs);
    apply_bundle_to_context(ctx, &bundle)
}

/// 安装系统与用户本地字体到指定 egui Context，并返回真实诊断报告。
pub fn install_system_fonts_with_report(ctx: &egui::Context) -> FontInstallReport {
    let bundle = system_font_bundle();
    let report = apply_bundle_to_context(ctx, &bundle);
    if report.installed {
        MEDIUM_AVAILABLE.store(true, Ordering::Relaxed);
        SEMIBOLD_AVAILABLE.store(true, Ordering::Relaxed);
        BOLD_AVAILABLE.store(true, Ordering::Relaxed);
    } else {
        MEDIUM_AVAILABLE.store(false, Ordering::Relaxed);
        SEMIBOLD_AVAILABLE.store(false, Ordering::Relaxed);
        BOLD_AVAILABLE.store(false, Ordering::Relaxed);
    }
    report
}

/// 向后兼容入口：安装系统与用户本地字体栈（400/500/600 分族 + Inter 拉丁优先 + 简体中文回退）。
pub fn install_system_fonts(ctx: &egui::Context) -> bool {
    install_system_fonts_with_report(ctx).installed
}

/// 返回系统字体发现的真实报告（不会重复扫描磁盘）。
pub fn system_font_report() -> FontInstallReport {
    system_font_bundle().report.clone()
}

/// 一次性从 `egui::Context` 读取当前已注册的字重字体族快照，
/// 便于在 `ctx.style_mut_of` 等持有 `Context` 写锁的闭包内安全使用，避免重入死锁。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedFontFamilies {
    pub regular: FontFamily,
    pub medium: FontFamily,
    pub semibold: FontFamily,
}

impl ResolvedFontFamilies {
    pub fn for_ctx(ctx: &egui::Context) -> Self {
        let med_named = FontFamily::Name(Arc::from(MEDIUM_FAMILY_NAME));
        let semi_named = FontFamily::Name(Arc::from(SEMIBOLD_FAMILY_NAME));
        let (has_med, has_semi) = ctx.fonts(|f| {
            let fams = f.families();
            (fams.contains(&med_named), fams.contains(&semi_named))
        });
        Self {
            regular: FontFamily::Proportional,
            medium: if has_med {
                med_named
            } else {
                FontFamily::Proportional
            },
            semibold: if has_semi {
                semi_named
            } else {
                FontFamily::Proportional
            },
        }
    }

    pub fn family(&self, weight: FontWeight) -> FontFamily {
        match weight {
            FontWeight::Regular => self.regular.clone(),
            FontWeight::Medium => self.medium.clone(),
            FontWeight::SemiBold => self.semibold.clone(),
        }
    }
}

/// 按具体 `egui::Context` 安全解析字重对应的 `FontFamily`：
/// 若该 Context 未注册命名族（例如多 Context / 无头裸 Context），始终安全回退到 `FontFamily::Proportional`，绝不 panic。
/// 注意：不可在持有 `ctx.style_mut_of` / `ctx.fonts_mut` 写锁的闭包内调用；此类场景请提前构造 `ResolvedFontFamilies::for_ctx(ctx)`。
pub fn family_for(ctx: &egui::Context, weight: FontWeight) -> FontFamily {
    let Some(name) = weight.family_name() else {
        return FontFamily::Proportional;
    };
    let named = FontFamily::Name(Arc::from(name));
    if ctx.fonts(|f| f.families().contains(&named)) {
        named
    } else {
        FontFamily::Proportional
    }
}

/// 无 Context 句柄时的字重族选择（根据进程内是否已安装分族决定；跨多 Context 场景请优先使用 `family_for(ctx, weight)`）。
pub fn family_static(weight: FontWeight) -> FontFamily {
    match weight {
        FontWeight::Regular => FontFamily::Proportional,
        FontWeight::Medium => {
            if MEDIUM_AVAILABLE.load(Ordering::Relaxed) {
                FontFamily::Name(Arc::from(MEDIUM_FAMILY_NAME))
            } else {
                FontFamily::Proportional
            }
        }
        FontWeight::SemiBold => {
            if SEMIBOLD_AVAILABLE.load(Ordering::Relaxed) {
                FontFamily::Name(Arc::from(SEMIBOLD_FAMILY_NAME))
            } else {
                FontFamily::Proportional
            }
        }
    }
}

pub fn regular_family() -> FontFamily {
    FontFamily::Proportional
}

pub fn medium_family() -> FontFamily {
    family_static(FontWeight::Medium)
}

pub fn semibold_family() -> FontFamily {
    family_static(FontWeight::SemiBold)
}

pub fn medium_family_for(ctx: &egui::Context) -> FontFamily {
    family_for(ctx, FontWeight::Medium)
}

pub fn semibold_family_for(ctx: &egui::Context) -> FontFamily {
    family_for(ctx, FontWeight::SemiBold)
}

/// 向后兼容旧 API：返回 `StarTrail-Bold`（底层已映射为克制的 SemiBold 600 栈）。
pub fn bold_family() -> FontFamily {
    if BOLD_AVAILABLE.load(Ordering::Relaxed) {
        FontFamily::Name(Arc::from(BOLD_FAMILY_NAME))
    } else {
        FontFamily::Proportional
    }
}

/// 按具体 `egui::Context` 判断是否真实注册了兼容粗体族，避免多 Context 下误用不存在的字体族。
pub fn bold_family_for(ctx: &egui::Context) -> FontFamily {
    let named = FontFamily::Name(Arc::from(BOLD_FAMILY_NAME));
    if ctx.fonts(|f| f.families().contains(&named)) {
        named
    } else {
        FontFamily::Proportional
    }
}

pub fn has_bold_face() -> bool {
    BOLD_AVAILABLE.load(Ordering::Relaxed)
}

/// 向后兼容旧 API：按角色加载一个真实存在的本地系统字体文件。
pub fn load_font_for_role(role: FontRole) -> Option<LoadedFont> {
    let bundle = system_font_bundle();
    let slot = match role {
        FontRole::Regular => bundle.cjk_regular.as_ref().or(bundle.latin_regular.as_ref()),
        FontRole::Bold => bundle.cjk_semibold.as_ref().or(bundle.latin_semibold.as_ref()),
        FontRole::Latin => bundle.latin_regular.as_ref(),
    };
    if let Some(s) = slot {
        return Some(LoadedFont {
            name: s.info.file_name.clone(),
            bytes: s.bytes.clone(),
            face_index: s.info.face_index,
            role,
        });
    }
    for candidate in font_candidates() {
        if candidate.role != role {
            continue;
        }
        let path = Path::new(candidate.path);
        let Ok(meta) = std::fs::metadata(path) else {
            continue;
        };
        if !meta.is_file() || !(MIN_FONT_BYTES..=MAX_FONT_BYTES).contains(&meta.len()) {
            continue;
        }
        if let Ok(bytes) = std::fs::read(path) {
            if (MIN_FONT_BYTES..=MAX_FONT_BYTES).contains(&(bytes.len() as u64)) {
                let name = path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "system-font".into());
                return Some(LoadedFont {
                    name,
                    bytes: Arc::new(bytes),
                    face_index: candidate.face_index,
                    role,
                });
            }
        }
    }
    None
}
