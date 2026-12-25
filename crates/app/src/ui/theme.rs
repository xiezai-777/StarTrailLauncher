//! 主题、四套原创预设色板、系统 CJK 字体发现与原生 egui 视觉配置。
//! 不嵌入字体、不下载字体：仅读取操作系统已安装的字体文件，找不到时优雅降级。
//! 所有颜色与美术色板均为原创程序化配置，不引用任何第三方图像或标志。

use egui::{
    Color32, CornerRadius, FontData, FontFamily, FontId, FontInsert, FontPriority,
    InsertFontFamily, Spacing, Stroke, Style, TextStyle, Theme, ThemePreference, Visuals,
};
use startrail_core::model::{AppearancePreset, AppearanceSettings, LayoutDensity, ThemeMode};

#[path = "fonts.rs"]
pub mod fonts;

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub preset: AppearancePreset,
    pub bg: Color32,
    /// 导航侧栏与紧凑顶栏的克制中性底色，通过明度层次与画布自然分离。
    pub sidebar_bg: Color32,
    pub surface: Color32,
    pub surface_elevated: Color32,
    pub surface_alt: Color32,
    pub border: Color32,
    pub border_subtle: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub faint: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    #[allow(dead_code)]
    pub accent_deep: Color32,
    pub accent_soft: Color32,
    /// 主色按钮上的可读文字/图标颜色（按相对亮度自动选择，保证对比度 >= 4.5:1）。
    pub accent_text: Color32,
    /// 主色柔和底色上的可读文字颜色（自定义黑/白主色时也保证对比度 >= 4.5:1）。
    pub accent_soft_text: Color32,
    /// 深海夜空品牌徽标底色：深海军蓝仅用于星轨品牌印记，不污染常规界面表面。
    pub brand_bg: Color32,
    /// 星轨品牌徽标上的高辨识星光色。
    pub brand_fg: Color32,
    pub ok: Color32,
    pub ok_soft: Color32,
    pub warn: Color32,
    pub warn_soft: Color32,
    pub danger: Color32,
    pub danger_soft: Color32,
    pub radius: f32,
    /// 程序化背景色板（三段天空、星云/极光、星轨、天体、体素浮岛与群山）；保持原始值，亮度由 art.rs 线性应用一次。
    pub sky_top: Color32,
    pub sky_mid: Color32,
    pub sky_bottom: Color32,
    pub nebula: Color32,
    pub celestial: Color32,
    pub mountain_far: Color32,
    pub mountain_near: Color32,
    pub trail: Color32,
    pub trail_bright: Color32,
    pub voxel_top: Color32,
    pub voxel_left: Color32,
    pub voxel_right: Color32,
    pub is_dark: bool,
}

struct PresetColors {
    dark: PresetSide,
    light: PresetSide,
    accent_dark: Color32,
    accent_light: Color32,
    brand_bg: Color32,
    brand_fg: Color32,
    art_dark: ArtPalette,
    art_light: ArtPalette,
}

struct PresetSide {
    bg: Color32,
    sidebar_bg: Color32,
    surface: Color32,
    surface_elevated: Color32,
    surface_alt: Color32,
    border: Color32,
    border_subtle: Color32,
    text: Color32,
    muted: Color32,
    faint: Color32,
    ok: Color32,
    warn: Color32,
    danger: Color32,
}

struct ArtPalette {
    sky_top: Color32,
    sky_mid: Color32,
    sky_bottom: Color32,
    nebula: Color32,
    celestial: Color32,
    mountain_far: Color32,
    mountain_near: Color32,
    trail: Color32,
    trail_bright: Color32,
    voxel_top: Color32,
    voxel_left: Color32,
    voxel_right: Color32,
}

fn preset_colors(preset: AppearancePreset) -> PresetColors {
    let common_ok_dark = rgb(0x4f, 0xd9, 0x9c);
    let common_ok_light = rgb(0x0b, 0x70, 0x4c);
    let common_warn_dark = rgb(0xf2, 0xbf, 0x60);
    let common_warn_light = rgb(0x8a, 0x4b, 0x00);
    let common_danger_dark = rgb(0xf2, 0x7d, 0x83);
    let common_danger_light = rgb(0xb0, 0x24, 0x2b);

    match preset {
        AppearancePreset::Starport => PresetColors {
            dark: PresetSide {
                bg: rgb(0x11, 0x13, 0x17),
                sidebar_bg: rgb(0x14, 0x17, 0x1d),
                surface: rgb(0x17, 0x1a, 0x20),
                surface_elevated: rgb(0x1e, 0x22, 0x2a),
                surface_alt: rgb(0x21, 0x25, 0x2e),
                border: rgb(0x37, 0x3e, 0x4c),
                border_subtle: rgb(0x24, 0x29, 0x33),
                text: rgb(0xee, 0xf1, 0xf6),
                muted: rgb(0xa4, 0xad, 0xb9),
                faint: rgb(0x85, 0x8f, 0x9f),
                ok: common_ok_dark,
                warn: common_warn_dark,
                danger: common_danger_dark,
            },
            light: PresetSide {
                bg: rgb(0xf5, 0xf6, 0xf8),
                sidebar_bg: rgb(0xef, 0xf1, 0xf5),
                surface: rgb(0xff, 0xff, 0xff),
                surface_elevated: rgb(0xf0, 0xf3, 0xf8),
                surface_alt: rgb(0xec, 0xef, 0xf4),
                border: rgb(0xc4, 0xcb, 0xd6),
                border_subtle: rgb(0xe4, 0xe8, 0xef),
                text: rgb(0x16, 0x19, 0x22),
                muted: rgb(0x55, 0x5e, 0x6e),
                faint: rgb(0x67, 0x71, 0x82),
                ok: common_ok_light,
                warn: common_warn_light,
                danger: common_danger_light,
            },
            accent_dark: rgb(0x68, 0x9f, 0xf8),
            accent_light: rgb(0x24, 0x5b, 0xc5),
            brand_bg: rgb(0x0f, 0x1c, 0x36),
            brand_fg: rgb(0xe8, 0xf1, 0xff),
            art_dark: ArtPalette {
                sky_top: rgb(0x0a, 0x13, 0x26),
                sky_mid: rgb(0x11, 0x21, 0x3d),
                sky_bottom: rgb(0x19, 0x2d, 0x4f),
                nebula: rgb(0x4a, 0x82, 0xd4),
                celestial: rgb(0xd8, 0xe8, 0xff),
                mountain_far: rgb(0x1b, 0x2d, 0x4b),
                mountain_near: rgb(0x12, 0x1c, 0x30),
                trail: rgb(0x78, 0xb0, 0xf8),
                trail_bright: rgb(0xdf, 0xee, 0xff),
                voxel_top: rgb(0x7e, 0xb2, 0xe8),
                voxel_left: rgb(0x3c, 0x63, 0x96),
                voxel_right: rgb(0x1d, 0x34, 0x57),
            },
            art_light: ArtPalette {
                sky_top: rgb(0xd8, 0xe4, 0xf4),
                sky_mid: rgb(0xe7, 0xee, 0xf8),
                sky_bottom: rgb(0xf6, 0xf8, 0xfc),
                nebula: rgb(0x7a, 0xa2, 0xd8),
                celestial: rgb(0x18, 0x33, 0x66),
                mountain_far: rgb(0xc3, 0xd3, 0xe8),
                mountain_near: rgb(0x9d, 0xb5, 0xd6),
                trail: rgb(0x1f, 0x45, 0x87),
                trail_bright: rgb(0x11, 0x2b, 0x5c),
                voxel_top: rgb(0x6b, 0x93, 0xc4),
                voxel_left: rgb(0x3b, 0x5f, 0x91),
                voxel_right: rgb(0x21, 0x3b, 0x64),
            },
        },
        AppearancePreset::Aomori => PresetColors {
            dark: PresetSide {
                bg: rgb(0x0f, 0x14, 0x15),
                sidebar_bg: rgb(0x12, 0x18, 0x19),
                surface: rgb(0x15, 0x1c, 0x1d),
                surface_elevated: rgb(0x1c, 0x25, 0x27),
                surface_alt: rgb(0x1f, 0x29, 0x2b),
                border: rgb(0x34, 0x46, 0x49),
                border_subtle: rgb(0x22, 0x2f, 0x31),
                text: rgb(0xec, 0xf4, 0xf2),
                muted: rgb(0xa0, 0xb8, 0xb4),
                faint: rgb(0x82, 0x9a, 0x96),
                ok: rgb(0x52, 0xd9, 0xa8),
                warn: rgb(0xec, 0xc2, 0x65),
                danger: rgb(0xf2, 0x80, 0x7e),
            },
            light: PresetSide {
                bg: rgb(0xf2, 0xf6, 0xf5),
                sidebar_bg: rgb(0xeb, 0xf1, 0xef),
                surface: rgb(0xff, 0xff, 0xff),
                surface_elevated: rgb(0xec, 0xf4, 0xf2),
                surface_alt: rgb(0xe7, 0xf0, 0xee),
                border: rgb(0xb8, 0xcc, 0xc7),
                border_subtle: rgb(0xdc, 0xe8, 0xe4),
                text: rgb(0x12, 0x21, 0x1f),
                muted: rgb(0x47, 0x5e, 0x5a),
                faint: rgb(0x5c, 0x73, 0x6f),
                ok: rgb(0x09, 0x6e, 0x57),
                warn: rgb(0x87, 0x4e, 0x00),
                danger: rgb(0xad, 0x26, 0x2b),
            },
            accent_dark: rgb(0x3c, 0xcb, 0xb6),
            accent_light: rgb(0x0e, 0x7f, 0x74),
            brand_bg: rgb(0x0d, 0x26, 0x29),
            brand_fg: rgb(0xd8, 0xfa, 0xf3),
            art_dark: ArtPalette {
                sky_top: rgb(0x09, 0x18, 0x1c),
                sky_mid: rgb(0x10, 0x2a, 0x30),
                sky_bottom: rgb(0x19, 0x40, 0x42),
                nebula: rgb(0x3a, 0xb8, 0xa4),
                celestial: rgb(0xd0, 0xf7, 0xee),
                mountain_far: rgb(0x18, 0x3a, 0x3c),
                mountain_near: rgb(0x10, 0x26, 0x29),
                trail: rgb(0x5c, 0xd9, 0xc4),
                trail_bright: rgb(0xd4, 0xfc, 0xf4),
                voxel_top: rgb(0x63, 0xd4, 0xbc),
                voxel_left: rgb(0x2b, 0x7a, 0x70),
                voxel_right: rgb(0x16, 0x44, 0x42),
            },
            art_light: ArtPalette {
                sky_top: rgb(0xd0, 0xeb, 0xe4),
                sky_mid: rgb(0xe4, 0xf4, 0xef),
                sky_bottom: rgb(0xf4, 0xfa, 0xf8),
                nebula: rgb(0x5c, 0xb8, 0xa8),
                celestial: rgb(0x13, 0x4d, 0x48),
                mountain_far: rgb(0xb3, 0xd8, 0xcf),
                mountain_near: rgb(0x87, 0xbc, 0xb0),
                trail: rgb(0x16, 0x6e, 0x65),
                trail_bright: rgb(0x0b, 0x4a, 0x44),
                voxel_top: rgb(0x58, 0xb8, 0xa5),
                voxel_left: rgb(0x27, 0x7f, 0x73),
                voxel_right: rgb(0x16, 0x52, 0x4c),
            },
        },
        AppearancePreset::Amber => PresetColors {
            dark: PresetSide {
                bg: rgb(0x15, 0x12, 0x10),
                sidebar_bg: rgb(0x19, 0x15, 0x12),
                surface: rgb(0x1c, 0x18, 0x15),
                surface_elevated: rgb(0x25, 0x20, 0x1c),
                surface_alt: rgb(0x28, 0x22, 0x1e),
                border: rgb(0x48, 0x3e, 0x34),
                border_subtle: rgb(0x2f, 0x28, 0x22),
                text: rgb(0xf6, 0xf1, 0xea),
                muted: rgb(0xbf, 0xb3, 0xa4),
                faint: rgb(0x9d, 0x90, 0x81),
                ok: rgb(0x74, 0xd2, 0x89),
                warn: rgb(0xf4, 0xbe, 0x5f),
                danger: rgb(0xf2, 0x82, 0x78),
            },
            light: PresetSide {
                bg: rgb(0xf8, 0xf5, 0xf0),
                sidebar_bg: rgb(0xf2, 0xec, 0xe3),
                surface: rgb(0xff, 0xff, 0xff),
                surface_elevated: rgb(0xf5, 0xef, 0xe6),
                surface_alt: rgb(0xef, 0xe8, 0xdd),
                border: rgb(0xcf, 0xc3, 0xb2),
                border_subtle: rgb(0xe8, 0xdf, 0xd1),
                text: rgb(0x23, 0x1a, 0x12),
                muted: rgb(0x5c, 0x4f, 0x41),
                faint: rgb(0x72, 0x63, 0x54),
                ok: rgb(0x1b, 0x6f, 0x41),
                warn: rgb(0x8a, 0x49, 0x00),
                danger: rgb(0xae, 0x29, 0x23),
            },
            accent_dark: rgb(0xed, 0xa1, 0x4c),
            accent_light: rgb(0xb3, 0x5d, 0x12),
            brand_bg: rgb(0x28, 0x1b, 0x14),
            brand_fg: rgb(0xfd, 0xeb, 0xd2),
            art_dark: ArtPalette {
                sky_top: rgb(0x1c, 0x13, 0x18),
                sky_mid: rgb(0x36, 0x21, 0x20),
                sky_bottom: rgb(0x56, 0x33, 0x25),
                nebula: rgb(0xd9, 0x8f, 0x44),
                celestial: rgb(0xfa, 0xe4, 0xc2),
                mountain_far: rgb(0x47, 0x2c, 0x24),
                mountain_near: rgb(0x2a, 0x1b, 0x18),
                trail: rgb(0xee, 0xb3, 0x6b),
                trail_bright: rgb(0xfd, 0xeb, 0xcd),
                voxel_top: rgb(0xe8, 0xb7, 0x74),
                voxel_left: rgb(0xa8, 0x66, 0x34),
                voxel_right: rgb(0x59, 0x33, 0x22),
            },
            art_light: ArtPalette {
                sky_top: rgb(0xf2, 0xde, 0xc5),
                sky_mid: rgb(0xf7, 0xeb, 0xda),
                sky_bottom: rgb(0xfc, 0xf7, 0xef),
                nebula: rgb(0xd4, 0x90, 0x4c),
                celestial: rgb(0x6e, 0x3a, 0x12),
                mountain_far: rgb(0xdc, 0xbe, 0x9e),
                mountain_near: rgb(0xbe, 0x92, 0x6e),
                trail: rgb(0x9e, 0x54, 0x16),
                trail_bright: rgb(0x6b, 0x34, 0x0a),
                voxel_top: rgb(0xdc, 0x9e, 0x5a),
                voxel_left: rgb(0xb0, 0x6a, 0x2c),
                voxel_right: rgb(0x73, 0x41, 0x1a),
            },
        },
        AppearancePreset::Twilight => PresetColors {
            dark: PresetSide {
                bg: rgb(0x12, 0x11, 0x18),
                sidebar_bg: rgb(0x15, 0x14, 0x1d),
                surface: rgb(0x18, 0x17, 0x21),
                surface_elevated: rgb(0x20, 0x1e, 0x2b),
                surface_alt: rgb(0x23, 0x21, 0x2f),
                border: rgb(0x3d, 0x39, 0x52),
                border_subtle: rgb(0x29, 0x26, 0x38),
                text: rgb(0xf1, 0xef, 0xf8),
                muted: rgb(0xab, 0xa5, 0xc0),
                faint: rgb(0x8d, 0x87, 0xa4),
                ok: rgb(0x60, 0xd6, 0xb0),
                warn: rgb(0xf0, 0xbc, 0x6e),
                danger: rgb(0xf2, 0x82, 0x9d),
            },
            light: PresetSide {
                bg: rgb(0xf5, 0xf3, 0xf9),
                sidebar_bg: rgb(0xee, 0xeb, 0xf5),
                surface: rgb(0xff, 0xff, 0xff),
                surface_elevated: rgb(0xf0, 0xed, 0xf8),
                surface_alt: rgb(0xeb, 0xe6, 0xf5),
                border: rgb(0xc4, 0xbd, 0xd9),
                border_subtle: rgb(0xe2, 0xdc, 0xef),
                text: rgb(0x1e, 0x18, 0x2e),
                muted: rgb(0x53, 0x4b, 0x6b),
                faint: rgb(0x67, 0x5f, 0x80),
                ok: rgb(0x10, 0x70, 0x57),
                warn: rgb(0x88, 0x4b, 0x04),
                danger: rgb(0xad, 0x25, 0x4b),
            },
            accent_dark: rgb(0xa6, 0x82, 0xfa),
            accent_light: rgb(0x65, 0x3f, 0xd0),
            brand_bg: rgb(0x1c, 0x15, 0x36),
            brand_fg: rgb(0xef, 0xe8, 0xff),
            art_dark: ArtPalette {
                sky_top: rgb(0x12, 0x0e, 0x26),
                sky_mid: rgb(0x23, 0x19, 0x45),
                sky_bottom: rgb(0x3a, 0x26, 0x5e),
                nebula: rgb(0xa3, 0x70, 0xdb),
                celestial: rgb(0xe6, 0xd9, 0xfc),
                mountain_far: rgb(0x32, 0x23, 0x52),
                mountain_near: rgb(0x1e, 0x15, 0x36),
                trail: rgb(0xc2, 0x9d, 0xf7),
                trail_bright: rgb(0xef, 0xe6, 0xff),
                voxel_top: rgb(0xc3, 0x9b, 0xf0),
                voxel_left: rgb(0x75, 0x4d, 0xb8),
                voxel_right: rgb(0x3e, 0x24, 0x6b),
            },
            art_light: ArtPalette {
                sky_top: rgb(0xdf, 0xd7, 0xf5),
                sky_mid: rgb(0xec, 0xe6, 0xfb),
                sky_bottom: rgb(0xf8, 0xf6, 0xfd),
                nebula: rgb(0x98, 0x78, 0xd9),
                celestial: rgb(0x3f, 0x24, 0x7a),
                mountain_far: rgb(0xc7, 0xba, 0xe6),
                mountain_near: rgb(0xa4, 0x91, 0xd1),
                trail: rgb(0x5b, 0x39, 0xb5),
                trail_bright: rgb(0x3b, 0x1e, 0x85),
                voxel_top: rgb(0xa4, 0x85, 0xde),
                voxel_left: rgb(0x6e, 0x4c, 0xb8),
                voxel_right: rgb(0x47, 0x2d, 0x82),
            },
        },
    }
}

pub fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// sRGB 相对亮度（W3C），用于自动选择主色按钮上的文字颜色。
pub fn relative_luminance(c: Color32) -> f32 {
    fn lin(v: u8) -> f32 {
        let x = v as f32 / 255.0;
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
}

pub fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// 在给定底色上自动选择纯白/深墨可读文字；对任意底色均保证对比度 >= 4.5:1。
pub fn readable_text_on(bg: Color32) -> Color32 {
    let light = Color32::WHITE;
    let dark = rgb(0x0b, 0x10, 0x1a);
    if contrast_ratio(light, bg) >= contrast_ratio(dark, bg) {
        light
    } else {
        dark
    }
}

/// 在给定底色上优先使用语义色；若对比度不足则回退到可读深/浅文字。
pub fn readable_on(bg: Color32, preferred: Color32) -> Color32 {
    if contrast_ratio(preferred, bg) >= 4.5 {
        preferred
    } else {
        readable_text_on(bg)
    }
}

pub fn blend(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (x as f32 * (1.0 - t) + y as f32 * t).round() as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

/// 将任意用户主色（含纯黑/纯白/中间灰）收敛为在界面底色上足够可读的语义主色；
/// 不改变既有正常主色，仅在对比度不足时向可读端微调。
fn semantic_accent(raw: Color32, surface: Color32, is_dark: bool) -> Color32 {
    if contrast_ratio(raw, surface) >= 4.5 {
        return raw;
    }
    let toward = if is_dark { Color32::WHITE } else { Color32::BLACK };
    for step in 1..=20 {
        let c = blend(raw, toward, step as f32 / 20.0);
        if contrast_ratio(c, surface) >= 4.5 {
            return c;
        }
    }
    toward
}

pub fn parse_hex_accent(hex: &str) -> Option<Color32> {
    let t = hex.trim();
    if t.len() != 7 || !t.starts_with('#') || !t[1..].bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(&t[1..], 16).ok()?;
    Some(rgb(((v >> 16) & 0xff) as u8, ((v >> 8) & 0xff) as u8, (v & 0xff) as u8))
}

/// 根据主题模式与完整外观设置构造色板；用户主色覆盖预设主色并派生语义对比色。
/// 天空/星云/群山/体素色板保持原始值，背景亮度只在 art.rs 里线性应用一次，避免平方衰减。
pub fn palette_for(mode: ThemeMode, appearance: &AppearanceSettings) -> Palette {
    let preset = preset_colors(appearance.preset);
    let is_dark = mode == ThemeMode::Dark;
    let side = if is_dark { preset.dark } else { preset.light };
    let art = if is_dark { preset.art_dark } else { preset.art_light };
    let raw_accent = appearance
        .accent
        .as_deref()
        .and_then(parse_hex_accent)
        .unwrap_or(if is_dark { preset.accent_dark } else { preset.accent_light });
    let accent = semantic_accent(raw_accent, side.surface, is_dark);
    let accent_hover = blend(accent, if is_dark { Color32::WHITE } else { Color32::BLACK }, 0.12);
    let accent_deep = blend(accent, if is_dark { rgb(0x08, 0x0c, 0x18) } else { rgb(0x0c, 0x16, 0x2e) }, 0.24);
    let accent_soft = blend(side.surface, accent, if is_dark { 0.18 } else { 0.11 });
    let accent_text = readable_text_on(accent);
    let accent_soft_text = readable_text_on(accent_soft);
    let ok_soft = blend(side.surface, side.ok, if is_dark { 0.15 } else { 0.10 });
    let warn_soft = blend(side.surface, side.warn, if is_dark { 0.15 } else { 0.10 });
    let danger_soft = blend(side.surface, side.danger, if is_dark { 0.15 } else { 0.10 });

    Palette {
        preset: appearance.preset,
        bg: side.bg,
        sidebar_bg: side.sidebar_bg,
        surface: side.surface,
        surface_elevated: side.surface_elevated,
        surface_alt: side.surface_alt,
        border: side.border,
        border_subtle: side.border_subtle,
        text: side.text,
        muted: side.muted,
        faint: side.faint,
        accent,
        accent_hover,
        accent_deep,
        accent_soft,
        accent_text,
        accent_soft_text,
        brand_bg: preset.brand_bg,
        brand_fg: preset.brand_fg,
        ok: side.ok,
        ok_soft,
        warn: side.warn,
        warn_soft,
        danger: side.danger,
        danger_soft,
        radius: appearance.corner_radius.clamp(0.0, 18.0),
        sky_top: art.sky_top,
        sky_mid: art.sky_mid,
        sky_bottom: art.sky_bottom,
        nebula: art.nebula,
        celestial: art.celestial,
        mountain_far: art.mountain_far,
        mountain_near: art.mountain_near,
        trail: art.trail,
        trail_bright: art.trail_bright,
        voxel_top: art.voxel_top,
        voxel_left: art.voxel_left,
        voxel_right: art.voxel_right,
        is_dark,
    }
}

#[allow(dead_code)]
pub fn for_mode(mode: ThemeMode) -> Palette {
    palette_for(mode, &AppearanceSettings::default())
}

pub fn density_spacing(density: LayoutDensity) -> (f32, f32) {
    match density {
        LayoutDensity::Compact => (5.0, 5.0),
        LayoutDensity::Comfortable => (7.0, 6.0),
        LayoutDensity::Spacious => (10.0, 8.0),
    }
}

pub fn apply_visuals(ctx: &egui::Context, mode: ThemeMode, appearance: &AppearanceSettings) {
    let p = palette_for(mode, appearance);
    let mut visuals = match mode {
        ThemeMode::Dark => Visuals::dark(),
        ThemeMode::Light => Visuals::light(),
    };
    let r_win = CornerRadius::same(p.radius.clamp(0.0, 18.0) as u8);
    let r_ctl = CornerRadius::same((p.radius - 2.0).clamp(2.0, 14.0) as u8);

    visuals.window_fill = p.surface;
    visuals.window_stroke = Stroke::new(1.0, p.border_subtle);
    visuals.panel_fill = p.bg;
    visuals.extreme_bg_color = if p.is_dark { blend(p.bg, p.surface, 0.45) } else { p.surface_alt };
    visuals.faint_bg_color = p.surface_alt;
    visuals.override_text_color = Some(p.text);
    visuals.hyperlink_color = p.accent;
    visuals.selection.bg_fill = p.accent_soft;
    visuals.selection.stroke = Stroke::new(1.1, p.accent);
    visuals.window_corner_radius = r_win;
    visuals.menu_corner_radius = r_ctl;

    visuals.widgets.noninteractive.bg_fill = p.surface;
    visuals.widgets.noninteractive.weak_bg_fill = p.surface_alt;
    visuals.widgets.noninteractive.bg_stroke = Stroke::NONE;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.muted);
    visuals.widgets.noninteractive.corner_radius = r_ctl;

    visuals.widgets.inactive.bg_fill = p.surface_alt;
    visuals.widgets.inactive.weak_bg_fill = p.surface_alt;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border_subtle);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.inactive.corner_radius = r_ctl;

    visuals.widgets.hovered.bg_fill = p.surface_elevated;
    visuals.widgets.hovered.weak_bg_fill = p.surface_elevated;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.hovered.corner_radius = r_ctl;

    visuals.widgets.active.bg_fill = p.accent_soft;
    visuals.widgets.active.weak_bg_fill = p.accent_soft;
    visuals.widgets.active.bg_stroke = Stroke::new(1.2, p.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, p.accent_soft_text);
    visuals.widgets.active.corner_radius = r_ctl;

    visuals.widgets.open.bg_fill = p.surface_elevated;
    visuals.widgets.open.weak_bg_fill = p.surface_elevated;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.open.corner_radius = r_ctl;

    visuals.error_fg_color = p.danger;
    visuals.warn_fg_color = p.warn;
    visuals.slider_trailing_fill = true;

    ctx.set_visuals_of(Theme::Dark, visuals.clone());
    ctx.set_visuals_of(Theme::Light, visuals);
    ctx.set_theme(match mode {
        ThemeMode::Dark => ThemePreference::Dark,
        ThemeMode::Light => ThemePreference::Light,
    });
    let (item_spacing, button_padding) = density_spacing(appearance.density);
    let heading_family = fonts::bold_family_for(ctx);
    for theme in [Theme::Dark, Theme::Light] {
        ctx.style_mut_of(theme, |style: &mut Style| {
            style.spacing = Spacing {
                item_spacing: egui::vec2(8.0, item_spacing),
                button_padding: egui::vec2(10.0, button_padding),
                slider_width: 148.0,
                ..Spacing::default()
            };
            style.text_styles.insert(
                TextStyle::Body,
                FontId::proportional(fonts::BODY_SIZE),
            );
            style.text_styles.insert(
                TextStyle::Button,
                FontId::proportional(fonts::BUTTON_SIZE),
            );
            style.text_styles.insert(
                TextStyle::Heading,
                FontId {
                    size: fonts::SECTION_TITLE_SIZE,
                    family: heading_family.clone(),
                },
            );
        });
    }
}

pub fn system_font_candidates() -> Vec<&'static str> {
    fonts::font_candidates().iter().map(|c| c.path).collect()
}

pub fn load_system_font() -> Option<(String, Vec<u8>)> {
    fonts::load_font_for_role(fonts::FontRole::Regular)
        .map(|font| (font.name, font.bytes.to_vec()))
}

#[allow(dead_code)]
pub fn install_font_bytes(ctx: &egui::Context, name: &str, bytes: Vec<u8>) -> bool {
    if bytes.len() <= 1024 {
        return false;
    }
    let insert = FontInsert::new(
        name,
        FontData::from_owned(bytes),
        vec![
            InsertFontFamily {
                family: FontFamily::Proportional,
                priority: FontPriority::Highest,
            },
            InsertFontFamily {
                family: FontFamily::Monospace,
                priority: FontPriority::Lowest,
            },
        ],
    );
    ctx.add_font(insert);
    true
}

pub fn install_system_font(ctx: &egui::Context) -> bool {
    fonts::install_system_fonts(ctx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_and_custom_accent_keep_contrast() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            for preset in AppearancePreset::ALL {
                let p = palette_for(mode, &AppearanceSettings::with_preset(preset));
                assert!(contrast_ratio(p.text, p.surface) >= 7.0, "text contrast low for {mode:?} {preset:?}");
                assert!(contrast_ratio(p.muted, p.surface) >= 4.5, "muted contrast low for {mode:?} {preset:?}");
                assert!(contrast_ratio(p.faint, p.surface) >= 4.5, "faint contrast low for {mode:?} {preset:?}");
                assert!(contrast_ratio(p.accent, p.surface) >= 4.5, "accent contrast low for {mode:?} {preset:?}");
                assert!(contrast_ratio(p.accent_text, p.accent) >= 4.5, "accent button contrast low for {mode:?} {preset:?}");
                assert!(contrast_ratio(p.accent_soft_text, p.accent_soft) >= 4.5, "accent soft contrast low for {mode:?} {preset:?}");
                // 语义标签与浅色边框对比度专项校验（防止警告/成功/错误标签在浅色柔和底板上发灰难读）
                assert!(contrast_ratio(p.ok, p.ok_soft) >= 4.5, "ok on ok_soft low for {mode:?} {preset:?}");
                assert!(contrast_ratio(p.warn, p.warn_soft) >= 4.5, "warn on warn_soft low for {mode:?} {preset:?}");
                assert!(contrast_ratio(p.warn, p.surface_alt) >= 4.5, "warn on surface_alt low for {mode:?} {preset:?}");
                assert!(contrast_ratio(p.danger, p.danger_soft) >= 4.5, "danger on danger_soft low for {mode:?} {preset:?}");
                assert!(contrast_ratio(p.border, p.surface) >= 1.55, "border contrast on surface too faint for {mode:?} {preset:?}");
                assert!(contrast_ratio(p.border, p.bg) >= 1.35, "border contrast on bg too faint for {mode:?} {preset:?}");
            }
        }
        for hex in ["#ffffff", "#000000", "#111111", "#808080", "#7f7f7f"] {
            for mode in [ThemeMode::Dark, ThemeMode::Light] {
                let mut custom = AppearanceSettings::default();
                custom.accent = Some(hex.into());
                let p = palette_for(mode, &custom);
                assert!(contrast_ratio(p.accent, p.surface) >= 4.5,
                    "accent {hex} unreadable on {mode:?} surface");
                assert!(contrast_ratio(p.accent_text, p.accent) >= 4.5,
                    "accent text unreadable on {hex} {mode:?}");
                assert!(contrast_ratio(p.accent_soft_text, p.accent_soft) >= 4.5,
                    "soft accent text unreadable for {hex} {mode:?}");
            }
        }
        let mut custom = AppearanceSettings::default();
        custom.accent = Some("#ffffff".into());
        let p = palette_for(ThemeMode::Dark, &custom);
        assert_eq!(p.accent_text, readable_text_on(Color32::WHITE));
    }

    #[test]
    fn background_brightness_never_prescales_art_palette() {
        let mut dark = AppearanceSettings::default();
        dark.background_brightness = 0.35;
        let mut bright = AppearanceSettings::default();
        bright.background_brightness = 1.5;
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let a = palette_for(mode, &dark);
            let b = palette_for(mode, &bright);
            assert_eq!(a.sky_top, b.sky_top);
            assert_eq!(a.sky_mid, b.sky_mid);
            assert_eq!(a.sky_bottom, b.sky_bottom);
            assert_eq!(a.nebula, b.nebula);
            assert_eq!(a.mountain_far, b.mountain_far);
            assert_eq!(a.mountain_near, b.mountain_near);
            assert_eq!(a.trail, b.trail);
            assert_eq!(a.trail_bright, b.trail_bright);
            assert_eq!(a.voxel_top, b.voxel_top);
        }
    }

    #[test]
    fn hex_accent_parser_rejects_invalid() {
        assert_eq!(parse_hex_accent("#4f8cff"), Some(rgb(0x4f, 0x8c, 0xff)));
        assert_eq!(parse_hex_accent("4f8cff"), None);
        assert_eq!(parse_hex_accent("#fff"), None);
        assert_eq!(parse_hex_accent("#gggggg"), None);
    }

    #[test]
    fn font_candidates_use_simplified_chinese_faces() {
        use fonts::FontRole;
        let all = fonts::font_candidates();
        assert!(!all.is_empty());
        assert_eq!(system_font_candidates().len(), all.len());
        assert!(all.iter().any(|c| c.role == FontRole::Regular));
        assert!(all.iter().any(|c| c.role == FontRole::Bold));
        assert!(all.iter().any(|c| c.role == FontRole::Latin));
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let regular = all.iter().find(|c| c.path.ends_with("NotoSansCJK-Regular.ttc")).unwrap();
            let bold = all.iter().find(|c| c.path.ends_with("NotoSansCJK-Bold.ttc")).unwrap();
            assert_eq!(regular.face_index, 2);
            assert_eq!(bold.face_index, 2);
            assert_eq!(regular.role, FontRole::Regular);
            assert_eq!(bold.role, FontRole::Bold);
            assert_eq!(all.first().unwrap().face_index, 2);
        }
        #[cfg(windows)]
        {
            let regular = all.iter().find(|c| c.path.ends_with("msyh.ttc")).unwrap();
            let bold = all.iter().find(|c| c.path.ends_with("msyhbd.ttc")).unwrap();
            assert_eq!(regular.role, FontRole::Regular);
            assert_eq!(bold.role, FontRole::Bold);
        }
        #[cfg(target_os = "macos")]
        {
            let regular = all.iter().find(|c| c.path.ends_with("PingFang.ttc") && c.role == FontRole::Regular).unwrap();
            let bold = all.iter().find(|c| c.path.ends_with("PingFang.ttc") && c.role == FontRole::Bold).unwrap();
            assert_eq!(regular.face_index, 2);
            assert_eq!(bold.face_index, 8);
        }
        if let Some(font) = fonts::load_font_for_role(FontRole::Regular) {
            assert!(font.bytes.len() > 1024);
            assert!(!font.name.is_empty());
        }
    }

    #[test]
    fn install_system_font_registers_bold_family_and_body_sizes() {
        let ctx = egui::Context::default();
        let installed = install_system_font(&ctx);
        #[cfg(target_os = "linux")]
        if std::path::Path::new("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc").exists() {
            assert!(installed);
            assert!(fonts::has_bold_face());
        }
        if fonts::has_bold_face() {
            assert_eq!(fonts::bold_family(), FontFamily::Name(std::sync::Arc::from(fonts::BOLD_FAMILY_NAME)));
        } else if !installed {
            assert_eq!(fonts::bold_family(), FontFamily::Proportional);
        }
        apply_visuals(&ctx, ThemeMode::Light, &AppearanceSettings::default());
        let style = ctx.style_of(ctx.theme());
        assert_eq!(style.text_styles[&TextStyle::Body].size, fonts::BODY_SIZE);
        assert_eq!(style.text_styles[&TextStyle::Button].size, fonts::BUTTON_SIZE);
        assert_eq!(style.text_styles[&TextStyle::Heading].size, fonts::SECTION_TITLE_SIZE);
        assert_eq!(style.text_styles[&TextStyle::Heading].family, fonts::bold_family());
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.label(egui::RichText::new("星轨").family(fonts::bold_family()).size(fonts::HERO_TITLE_SIZE));
        });
        out.textures_delta.clear();
    }
}
