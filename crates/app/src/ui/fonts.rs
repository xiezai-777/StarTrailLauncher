use egui::{FontData, FontFamily, FontInsert, FontPriority, InsertFontFamily};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub const BOLD_FAMILY_NAME: &str = "StarTrail-Bold";
pub const BODY_SIZE: f32 = 14.0;
pub const BUTTON_SIZE: f32 = 13.5;
pub const AUX_SIZE: f32 = 12.0;
pub const CARD_TITLE_SIZE: f32 = 15.0;
pub const SECTION_TITLE_SIZE: f32 = 18.0;
pub const HERO_TITLE_SIZE: f32 = 24.0;

static BOLD_AVAILABLE: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontRole {
    Regular,
    Bold,
    Latin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontCandidate {
    pub path: &'static str,
    pub face_index: u32,
    pub role: FontRole,
}

pub struct LoadedFont {
    pub name: String,
    pub bytes: Arc<Vec<u8>>,
    pub face_index: u32,
    pub role: FontRole,
}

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
            FontCandidate { path: "C:\\Windows\\Fonts\\segoeui.ttf", face_index: 0, role: FontRole::Latin },
            FontCandidate { path: "C:\\Windows\\Fonts\\arial.ttf", face_index: 0, role: FontRole::Latin },
            FontCandidate { path: "C:\\Windows\\Fonts\\segoeuib.ttf", face_index: 0, role: FontRole::Latin },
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
            FontCandidate { path: "/System/Library/Fonts/Supplemental/Arial Unicode.ttf", face_index: 0, role: FontRole::Regular },
            FontCandidate { path: "/System/Library/Fonts/Supplemental/Arial Bold.ttf", face_index: 0, role: FontRole::Latin },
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
            FontCandidate { path: "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", face_index: 0, role: FontRole::Latin },
            FontCandidate { path: "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf", face_index: 0, role: FontRole::Latin },
        ]
    }
}

pub fn load_font_for_role(role: FontRole) -> Option<LoadedFont> {
    for candidate in font_candidates() {
        if candidate.role != role {
            continue;
        }
        if let Ok(bytes) = std::fs::read(candidate.path) {
            if bytes.len() > 1024 {
                let name = std::path::Path::new(candidate.path)
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "system-font".into());
                return Some(LoadedFont { name, bytes: Arc::new(bytes), face_index: candidate.face_index, role });
            }
        }
    }
    None
}

pub fn bold_family() -> FontFamily {
    if BOLD_AVAILABLE.load(Ordering::Relaxed) {
        FontFamily::Name(Arc::from(BOLD_FAMILY_NAME))
    } else {
        FontFamily::Proportional
    }
}

/// 按具体 egui Context 判断是否真实注册了粗体族，避免多 Context 下误用不存在的字体族。
pub fn bold_family_for(ctx: &egui::Context) -> FontFamily {
    if !BOLD_AVAILABLE.load(Ordering::Relaxed) {
        return FontFamily::Proportional;
    }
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

fn face_data(font: &LoadedFont) -> FontData {
    FontData::from_blob(font.bytes.clone(), font.face_index)
}

fn font_key(font: &LoadedFont) -> String {
    match font.role {
        FontRole::Regular => format!("startrail-regular:{}:{}", font.name, font.face_index),
        FontRole::Bold => format!("startrail-bold:{}:{}", font.name, font.face_index),
        FontRole::Latin => format!("startrail-latin:{}:{}", font.name, font.face_index),
    }
}

pub fn install_system_fonts(ctx: &egui::Context) -> bool {
    let regular = load_font_for_role(FontRole::Regular);
    let bold = load_font_for_role(FontRole::Bold);
    let latin = load_font_for_role(FontRole::Latin);
    if regular.is_none() && bold.is_none() && latin.is_none() {
        BOLD_AVAILABLE.store(false, Ordering::Relaxed);
        return false;
    }

    let mut installed = false;
    if let Some(font) = &latin {
        let insert = FontInsert::new(
            &font_key(font),
            face_data(font),
            vec![
                InsertFontFamily { family: FontFamily::Proportional, priority: FontPriority::Lowest },
                InsertFontFamily { family: FontFamily::Monospace, priority: FontPriority::Lowest },
            ],
        );
        ctx.add_font(insert);
        installed = true;
    }
    if let Some(font) = &regular {
        let insert = FontInsert::new(
            &font_key(font),
            face_data(font),
            vec![
                InsertFontFamily { family: FontFamily::Proportional, priority: FontPriority::Highest },
                InsertFontFamily { family: FontFamily::Monospace, priority: FontPriority::Lowest },
            ],
        );
        ctx.add_font(insert);
        installed = true;
    }
    let bold_family = FontFamily::Name(Arc::from(BOLD_FAMILY_NAME));
    if let Some(font) = &bold {
        let insert = FontInsert::new(
            &font_key(font),
            face_data(font),
            vec![InsertFontFamily { family: bold_family, priority: FontPriority::Highest }],
        );
        ctx.add_font(insert);
        BOLD_AVAILABLE.store(true, Ordering::Relaxed);
    } else if let Some(font) = &regular {
        let fallback_key = format!("startrail-bold-fallback:{}:{}", font.name, font.face_index);
        let insert = FontInsert::new(
            &fallback_key,
            face_data(font),
            vec![InsertFontFamily { family: bold_family, priority: FontPriority::Highest }],
        );
        ctx.add_font(insert);
        BOLD_AVAILABLE.store(true, Ordering::Relaxed);
    } else {
        BOLD_AVAILABLE.store(false, Ordering::Relaxed);
    }
    installed
}
