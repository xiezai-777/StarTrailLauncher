//! 主题、四套原创预设色板、系统 CJK 字体发现与原生 egui 视觉配置。
//! 不嵌入字体、不下载字体：仅读取操作系统已安装的字体文件，找不到时优雅降级。
//! 所有颜色与美术色板均为原创程序化配置，不引用任何第三方图像或标志。

use egui::{
    Color32, CornerRadius, FontData, FontFamily, FontInsert, FontPriority, InsertFontFamily,
    Margin, Shadow, Spacing, Stroke, Style, Theme, ThemePreference, Visuals,
};
use startrail_core::model::{AppearancePreset, AppearanceSettings, LayoutDensity, MotionPreference, ThemeMode};

#[path = "fonts.rs"]
pub mod fonts;

#[path = "typography.rs"]
pub mod typography;

/// 统一 4px 基础间距梯度（4 / 8 / 12 / 16 / 24 / 32）。
#[allow(dead_code)]
pub const SPACE_XS: f32 = 4.0;
#[allow(dead_code)]
pub const SPACE_SM: f32 = 8.0;
#[allow(dead_code)]
pub const SPACE_MD: f32 = 12.0;
#[allow(dead_code)]
pub const SPACE_LG: f32 = 16.0;
#[allow(dead_code)]
pub const SPACE_XL: f32 = 24.0;
#[allow(dead_code)]
pub const SPACE_2XL: f32 = 32.0;

/// R12 unified motion tokens in seconds. Accessible reduced-motion is instant.
pub const HOVER_SECS: f32 = 0.120;
pub const STATE_SECS: f32 = 0.180;
pub const PAGE_SECS: f32 = 0.220;

pub fn motion_secs(preference: MotionPreference, seconds: f32) -> f32 {
    if preference == MotionPreference::Reduced { 0.0 } else { seconds }
}

/// 统一桌面控件高度尺度（严格对齐 4px 栅格，兼顾信息密度与舒适命中率）。
#[allow(dead_code)]
pub const CONTROL_HEIGHT_SM: f32 = 28.0;
#[allow(dead_code)]
pub const CONTROL_HEIGHT_MD: f32 = 32.0;
#[allow(dead_code)]
pub const CONTROL_HEIGHT_LG: f32 = 36.0;
#[allow(dead_code)]
pub const CONTROL_HEIGHT_CTA: f32 = 44.0;
#[allow(dead_code)]
pub const CONTROL_HEIGHT_CTA_SUBTITLE: f32 = 52.0;

/// 将逻辑像素值对齐到当前 DPI 的物理像素边界，避免 1.25x / 1.5x / 1.75x 缩放下边缘发虚。
#[inline]
pub fn snap_to_pixel(value: f32, pixels_per_point: f32) -> f32 {
    if !pixels_per_point.is_finite() || pixels_per_point <= 0.0 {
        return value.round();
    }
    (value * pixels_per_point).round() / pixels_per_point
}

/// 将 1px 细线/分割线中心对齐到物理像素中心，保证任意缩放下锐利不模糊。
#[inline]
pub fn snap_stroke_center(value: f32, pixels_per_point: f32) -> f32 {
    if !pixels_per_point.is_finite() || pixels_per_point <= 0.0 {
        return value.floor() + 0.5;
    }
    ((value * pixels_per_point).floor() + 0.5) / pixels_per_point
}

/// 略带冷色调的深灰主墨色（避免浅色界面大面积使用纯黑 `#000000`）。
const COOL_INK_DARK: Color32 = Color32::from_rgb(0x18, 0x1e, 0x29);
/// 极端中灰底色下的冷黑曜石兜底墨色（保证任意底色仍满足 WCAG 4.5:1）。
const COOL_INK_DEEP: Color32 = Color32::from_rgb(0x0d, 0x11, 0x17);
/// 深色界面柔和冷白墨色。
const COOL_INK_LIGHT: Color32 = Color32::from_rgb(0xf6, 0xf8, 0xfc);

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
                bg: rgb(0x10, 0x17, 0x24),
                sidebar_bg: rgb(0x14, 0x1d, 0x2b),
                surface: rgb(0x19, 0x23, 0x33),
                surface_elevated: rgb(0x25, 0x32, 0x46),
                surface_alt: rgb(0x20, 0x2c, 0x3e),
                border: rgb(0x38, 0x48, 0x60),
                border_subtle: rgb(0x28, 0x36, 0x49),
                text: rgb(0xf0, 0xf5, 0xfc),
                muted: rgb(0xad, 0xbe, 0xd3),
                faint: rgb(0x96, 0xa7, 0xbe),
                ok: common_ok_dark,
                warn: common_warn_dark,
                danger: common_danger_dark,
            },
            light: PresetSide {
                bg: rgb(0xf5, 0xf9, 0xfe),
                sidebar_bg: rgb(0xee, 0xf5, 0xfd),
                surface: rgb(0xff, 0xff, 0xff),
                surface_elevated: rgb(0xf1, 0xf7, 0xfe),
                surface_alt: rgb(0xe9, 0xf2, 0xfc),
                border: rgb(0xba, 0xcd, 0xe2),
                border_subtle: rgb(0xe0, 0xea, 0xf6),
                text: rgb(0x20, 0x2d, 0x40),
                muted: rgb(0x4d, 0x60, 0x75),
                faint: rgb(0x5b, 0x71, 0x89),
                ok: common_ok_light,
                warn: common_warn_light,
                danger: common_danger_light,
            },
            accent_dark: rgb(0x70, 0xb5, 0xff),
            accent_light: rgb(0x16, 0x6b, 0xc9),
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
                surface_elevated: rgb(0x24, 0x2f, 0x32),
                surface_alt: rgb(0x1c, 0x25, 0x27),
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
                surface_elevated: rgb(0x2f, 0x28, 0x23),
                surface_alt: rgb(0x25, 0x20, 0x1c),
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
                surface_elevated: rgb(0x2a, 0x27, 0x38),
                surface_alt: rgb(0x20, 0x1e, 0x2b),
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

/// 在给定底色上自动选择柔和冷白或冷调深灰可读文字；避免大面积纯黑，同时对任意底色均保证对比度 >= 4.5:1。
pub fn readable_text_on(bg: Color32) -> Color32 {
    let light_ratio = contrast_ratio(COOL_INK_LIGHT, bg);
    let dark_ratio = contrast_ratio(COOL_INK_DARK, bg);
    if light_ratio >= dark_ratio {
        if light_ratio >= 4.5 {
            COOL_INK_LIGHT
        } else {
            Color32::WHITE
        }
    } else if dark_ratio >= 4.5 {
        COOL_INK_DARK
    } else if contrast_ratio(COOL_INK_DEEP, bg) >= 4.5 {
        COOL_INK_DEEP
    } else if contrast_ratio(Color32::WHITE, bg) >= contrast_ratio(Color32::BLACK, bg) {
        Color32::WHITE
    } else {
        Color32::BLACK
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

impl Palette {
    /// 模态弹窗外层圆角（保持与卡片/控件连贯递增，锐角模式尊重 0px）。
    pub fn modal_radius(&self) -> CornerRadius {
        if self.radius <= 0.5 {
            CornerRadius::same(0)
        } else {
            CornerRadius::same((self.radius + 2.0).clamp(4.0, 20.0).round() as u8)
        }
    }

    /// 卡片与面板容器圆角。
    pub fn card_radius(&self) -> CornerRadius {
        CornerRadius::same(self.radius.clamp(0.0, 18.0).round() as u8)
    }

    /// 标准交互控件圆角（按钮、下拉框、输入框、分段轨道）。
    pub fn control_radius(&self) -> CornerRadius {
        if self.radius <= 0.5 {
            CornerRadius::same(0)
        } else {
            CornerRadius::same((self.radius - 2.0).clamp(4.0, 12.0).round() as u8)
        }
    }

    /// 紧凑内嵌元素圆角（分段内层胶囊、菜单项、微徽章）。
    pub fn compact_radius(&self) -> CornerRadius {
        if self.radius <= 0.5 {
            CornerRadius::same(0)
        } else {
            CornerRadius::same((self.radius - 4.0).clamp(4.0, 10.0).round() as u8)
        }
    }

    /// 完整胶囊圆角（如开关轨道）。
    #[allow(dead_code)]
    pub fn pill_radius(&self, height: f32) -> CornerRadius {
        CornerRadius::same((height * 0.5).ceil().clamp(0.0, 255.0) as u8)
    }

    /// 主操作按钮按下态底色（略深于默认态，提供明确按压触感）。
    pub fn accent_pressed(&self) -> Color32 {
        blend(self.accent, Color32::BLACK, if self.is_dark { 0.14 } else { 0.22 })
    }

    /// 主色柔和底板悬停态。
    pub fn accent_soft_hover(&self) -> Color32 {
        blend(self.accent_soft, self.accent, if self.is_dark { 0.12 } else { 0.08 })
    }

    /// 主色柔和底板按下态。
    pub fn accent_soft_pressed(&self) -> Color32 {
        blend(self.accent_soft, self.accent, if self.is_dark { 0.20 } else { 0.15 })
    }

    /// 危险操作悬停态底色。
    pub fn danger_hover(&self) -> Color32 {
        blend(self.danger, if self.is_dark { Color32::WHITE } else { Color32::BLACK }, 0.12)
    }

    /// 危险操作按下态底色。
    pub fn danger_pressed(&self) -> Color32 {
        blend(self.danger, Color32::BLACK, if self.is_dark { 0.14 } else { 0.22 })
    }

    /// 中性控件默认底色。
    pub fn control_bg(&self) -> Color32 {
        self.surface_alt
    }

    /// 中性控件悬停底色（深色微抬升，浅色微沉降，确保清晰可辨）。
    pub fn control_hover(&self) -> Color32 {
        if self.is_dark {
            self.surface_elevated
        } else {
            blend(self.surface_alt, self.border, 0.30)
        }
    }

    /// 中性控件按下底色。
    pub fn control_pressed(&self) -> Color32 {
        if self.is_dark {
            blend(self.surface_alt, self.bg, 0.36)
        } else {
            blend(self.surface_alt, self.border, 0.50)
        }
    }

    /// 禁用态控件底色。
    pub fn control_disabled_bg(&self) -> Color32 {
        blend(self.surface, self.surface_alt, 0.52)
    }

    /// 禁用态控件边框色。
    pub fn control_disabled_border(&self) -> Color32 {
        blend(self.surface, self.border_subtle, 0.72)
    }

    /// 选中态控件克制主色边框。
    pub fn control_border_selected(&self) -> Color32 {
        blend(self.border_subtle, self.accent, if self.is_dark { 0.60 } else { 0.50 })
    }
}

#[allow(dead_code)]
pub fn for_mode(mode: ThemeMode) -> Palette {
    palette_for(mode, &AppearanceSettings::default())
}

/// 按布局密度返回 `(item_spacing_y, button_padding_y)`：严格落在 4px 栅格，
/// 并使按钮高度分别自然收敛为 28px / 32px / 36px。
pub fn density_spacing(density: LayoutDensity) -> (f32, f32) {
    match density {
        LayoutDensity::Compact => (SPACE_XS, SPACE_XS),
        LayoutDensity::Comfortable => (SPACE_SM, 6.0),
        LayoutDensity::Spacious => (SPACE_MD, SPACE_SM),
    }
}

/// 按布局密度返回标准交互控件高度（28 / 32 / 36px）。
#[allow(dead_code)]
pub fn density_control_height(density: LayoutDensity) -> f32 {
    match density {
        LayoutDensity::Compact => CONTROL_HEIGHT_SM,
        LayoutDensity::Comfortable => CONTROL_HEIGHT_MD,
        LayoutDensity::Spacious => CONTROL_HEIGHT_LG,
    }
}

pub fn apply_visuals(ctx: &egui::Context, mode: ThemeMode, appearance: &AppearanceSettings) {
    let p = palette_for(mode, appearance);
    let mut visuals = match mode {
        ThemeMode::Dark => Visuals::dark(),
        ThemeMode::Light => Visuals::light(),
    };
    let r_win = p.card_radius();
    let r_ctl = p.control_radius();

    visuals.window_fill = p.surface;
    visuals.window_stroke = Stroke::new(1.0, p.border_subtle);
    visuals.window_shadow = Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(if p.is_dark { 96 } else { 32 }),
    };
    visuals.popup_shadow = Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: Color32::from_black_alpha(if p.is_dark { 92 } else { 28 }),
    };
    visuals.panel_fill = p.bg;
    visuals.extreme_bg_color = if p.is_dark {
        blend(p.bg, p.surface, 0.35)
    } else {
        blend(p.surface, p.surface_alt, 0.55)
    };
    visuals.faint_bg_color = p.surface_alt;
    visuals.override_text_color = Some(p.text);
    visuals.hyperlink_color = p.accent;
    visuals.selection.bg_fill = p.accent_soft;
    visuals.selection.stroke = Stroke::new(1.5, p.accent);
    visuals.window_corner_radius = r_win;
    visuals.menu_corner_radius = r_ctl;

    visuals.widgets.noninteractive.bg_fill = p.surface;
    visuals.widgets.noninteractive.weak_bg_fill = p.surface_alt;
    visuals.widgets.noninteractive.bg_stroke = Stroke::NONE;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.muted);
    visuals.widgets.noninteractive.corner_radius = r_ctl;
    visuals.widgets.noninteractive.expansion = 0.0;

    visuals.widgets.inactive.bg_fill = p.control_bg();
    visuals.widgets.inactive.weak_bg_fill = p.control_bg();
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border_subtle);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.inactive.corner_radius = r_ctl;
    visuals.widgets.inactive.expansion = 0.0;

    visuals.widgets.hovered.bg_fill = p.control_hover();
    visuals.widgets.hovered.weak_bg_fill = p.control_hover();
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.hovered.corner_radius = r_ctl;
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = p.accent_soft;
    visuals.widgets.active.weak_bg_fill = p.accent_soft;
    visuals.widgets.active.bg_stroke = Stroke::new(1.5, p.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, p.accent_soft_text);
    visuals.widgets.active.corner_radius = r_ctl;
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = p.control_hover();
    visuals.widgets.open.weak_bg_fill = p.control_hover();
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, p.accent);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.open.corner_radius = r_ctl;
    visuals.widgets.open.expansion = 0.0;

    visuals.error_fg_color = p.danger;
    visuals.warn_fg_color = p.warn;
    visuals.slider_trailing_fill = true;
    visuals.text_options = typography::text_options_for_mode(p.is_dark);

    ctx.set_visuals_of(Theme::Dark, visuals.clone());
    ctx.set_visuals_of(Theme::Light, visuals);
    ctx.set_theme(match mode {
        ThemeMode::Dark => ThemePreference::Dark,
        ThemeMode::Light => ThemePreference::Light,
    });
    let (item_spacing, button_padding) = density_spacing(appearance.density);
    let item_spacing_x = match appearance.density {
        LayoutDensity::Compact => SPACE_SM,
        LayoutDensity::Comfortable => SPACE_SM,
        LayoutDensity::Spacious => SPACE_MD,
    };
    // 必须在进入 style_mut_of 写锁前读取已注册字体族，避免 egui Context RwLock 重入死锁。
    let resolved_families = fonts::ResolvedFontFamilies::for_ctx(ctx);
    for theme in [Theme::Dark, Theme::Light] {
        ctx.style_mut_of(theme, |style: &mut Style| {
            style.spacing = Spacing {
                item_spacing: egui::vec2(item_spacing_x, item_spacing),
                button_padding: egui::vec2(SPACE_MD, button_padding),
                menu_margin: Margin::same(SPACE_XS as i8),
                indent: SPACE_LG,
                interact_size: egui::vec2(40.0, 20.0),
                slider_width: 160.0,
                slider_rail_height: 6.0,
                icon_width: 16.0,
                icon_width_inner: 8.0,
                icon_spacing: SPACE_SM,
                ..Spacing::default()
            };
            style.animation_time = motion_secs(appearance.motion, HOVER_SECS);
            typography::apply_text_styles_with_families(&resolved_families, style);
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
    let len = bytes.len() as u64;
    if !(fonts::MIN_FONT_BYTES..=fonts::MAX_FONT_BYTES).contains(&len) {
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

#[allow(dead_code)]
pub fn install_system_font_with_report(ctx: &egui::Context) -> fonts::FontInstallReport {
    fonts::install_system_fonts_with_report(ctx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::epaint::FontColorTransferFunction;
    use egui::TextStyle;
    use fonts::{
        FontScript, FontSearchDir, FontWeight, WeightResolution, BOLD_FAMILY_NAME,
        MEDIUM_FAMILY_NAME, SEMIBOLD_FAMILY_NAME,
    };
    use typography::{
        TextToken, TextTone, TokenCategory, BODY_LINE_HEIGHT_MAX_RATIO, BODY_LINE_HEIGHT_MIN_RATIO,
        SUPPORTS_OPENTYPE_TNUM, TITLE_LINE_HEIGHT_MAX_RATIO, TITLE_LINE_HEIGHT_MIN_RATIO,
    };

    /// 构造合法的最小 SFNT 测试字体二进制（含 head / hhea / OS/2 / name 及可选 fvar wght 轴），
    /// 仅用于单测验证 OpenType 元数据解析、字重分族与目录发现安全边界。
    fn build_synthetic_sfnt(
        family: &str,
        subfamily: &str,
        postscript: &str,
        weight_class: u16,
        width_class: u16,
        italic: bool,
        wght_axis: Option<(f32, f32, f32)>,
        pad_to_min_size: bool,
    ) -> Vec<u8> {
        // head (54 bytes)
        let mut head = vec![0u8; 54];
        head[18..20].copy_from_slice(&1000u16.to_be_bytes());
        let mac_style: u16 = if italic { 0x0002 } else { 0 };
        head[44..46].copy_from_slice(&mac_style.to_be_bytes());

        // hhea (36 bytes)
        let mut hhea = vec![0u8; 36];
        hhea[4..6].copy_from_slice(&900i16.to_be_bytes());
        hhea[6..8].copy_from_slice(&(-220i16).to_be_bytes());

        // OS/2 (64 bytes)
        let mut os2 = vec![0u8; 64];
        os2[4..6].copy_from_slice(&weight_class.to_be_bytes());
        os2[6..8].copy_from_slice(&width_class.to_be_bytes());
        let fs_sel: u16 = if italic { 0x0001 } else { 0x0040 };
        os2[62..64].copy_from_slice(&fs_sel.to_be_bytes());

        // name table (Windows UTF-16BE en-US: nameID 1, 2, 4, 6, 16, 17)
        let full = format!("{family} {subfamily}");
        let entries: &[(u16, &str)] = &[
            (1, family),
            (2, subfamily),
            (4, &full),
            (6, postscript),
            (16, family),
            (17, subfamily),
        ];
        let storage_off = 6 + entries.len() * 12;
        let mut name_tbl = Vec::new();
        name_tbl.extend_from_slice(&0u16.to_be_bytes());
        name_tbl.extend_from_slice(&(entries.len() as u16).to_be_bytes());
        name_tbl.extend_from_slice(&(storage_off as u16).to_be_bytes());
        let mut string_buf = Vec::new();
        for &(nid, text) in entries {
            let encoded: Vec<u8> = text
                .encode_utf16()
                .flat_map(|u| u.to_be_bytes())
                .collect();
            let off = string_buf.len() as u16;
            let len = encoded.len() as u16;
            string_buf.extend_from_slice(&encoded);
            name_tbl.extend_from_slice(&3u16.to_be_bytes()); // platform Windows
            name_tbl.extend_from_slice(&1u16.to_be_bytes()); // encoding Unicode BMP
            name_tbl.extend_from_slice(&0x0409u16.to_be_bytes()); // en-US
            name_tbl.extend_from_slice(&nid.to_be_bytes());
            name_tbl.extend_from_slice(&len.to_be_bytes());
            name_tbl.extend_from_slice(&off.to_be_bytes());
        }
        name_tbl.extend_from_slice(&string_buf);

        let mut tables: Vec<([u8; 4], Vec<u8>)> = vec![
            (*b"OS/2", os2),
            (*b"head", head),
            (*b"hhea", hhea),
            (*b"name", name_tbl),
        ];
        if let Some((min_v, def_v, max_v)) = wght_axis {
            let mut fvar = vec![0u8; 36];
            fvar[0..2].copy_from_slice(&1u16.to_be_bytes());
            fvar[4..6].copy_from_slice(&16u16.to_be_bytes()); // axesArrayOffset
            fvar[8..10].copy_from_slice(&1u16.to_be_bytes()); // axisCount
            fvar[10..12].copy_from_slice(&20u16.to_be_bytes()); // axisSize
            fvar[16..20].copy_from_slice(b"wght");
            fvar[20..24].copy_from_slice(&((min_v * 65536.0) as i32).to_be_bytes());
            fvar[24..28].copy_from_slice(&((def_v * 65536.0) as i32).to_be_bytes());
            fvar[28..32].copy_from_slice(&((max_v * 65536.0) as i32).to_be_bytes());
            tables.push((*b"fvar", fvar));
        }
        tables.sort_by_key(|(t, _)| *t);

        let mut out = Vec::new();
        out.extend_from_slice(&[0x00, 0x01, 0x00, 0x00]);
        out.extend_from_slice(&(tables.len() as u16).to_be_bytes());
        out.extend_from_slice(&[0u8; 6]);
        let mut cursor = 12 + tables.len() * 16;
        let mut payload = Vec::new();
        for (tag, data) in tables {
            let len = data.len() as u32;
            out.extend_from_slice(&tag);
            out.extend_from_slice(&0u32.to_be_bytes());
            out.extend_from_slice(&(cursor as u32).to_be_bytes());
            out.extend_from_slice(&len.to_be_bytes());
            payload.extend_from_slice(&data);
            cursor += data.len();
            while cursor % 4 != 0 {
                payload.push(0);
                cursor += 1;
            }
        }
        out.extend_from_slice(&payload);
        if pad_to_min_size && out.len() < 2048 {
            out.resize(2048, 0);
        }
        out
    }

    /// 构造合法的多字面 TTC 容器（各字面独立表偏移），用于验证按真实元数据定位 SC 字面索引。
    fn build_synthetic_ttc(faces: &[(&str, &str, &str, u16)]) -> Vec<u8> {
        let mut ttc = Vec::new();
        ttc.extend_from_slice(b"ttcf");
        ttc.extend_from_slice(&1u16.to_be_bytes());
        ttc.extend_from_slice(&0u16.to_be_bytes());
        ttc.extend_from_slice(&(faces.len() as u32).to_be_bytes());
        let header_size = 12 + faces.len() * 4;
        let mut offsets = Vec::with_capacity(faces.len());
        let mut blobs = Vec::with_capacity(faces.len());
        let mut cursor = header_size;
        for &(fam, sub, ps, w) in faces {
            let mut sfnt = build_synthetic_sfnt(fam, sub, ps, w, 5, false, None, false);
            // 调整表偏移使其相对于 TTC 文件起点。
            let num_tables = u16::from_be_bytes([sfnt[4], sfnt[5]]) as usize;
            for i in 0..num_tables {
                let rec = 12 + i * 16;
                let rel_off = u32::from_be_bytes([
                    sfnt[rec + 8],
                    sfnt[rec + 9],
                    sfnt[rec + 10],
                    sfnt[rec + 11],
                ]);
                let abs_off = rel_off + cursor as u32;
                sfnt[rec + 8..rec + 12].copy_from_slice(&abs_off.to_be_bytes());
            }
            while sfnt.len() % 4 != 0 {
                sfnt.push(0);
            }
            offsets.push(cursor as u32);
            cursor += sfnt.len();
            blobs.push(sfnt);
        }
        for off in offsets {
            ttc.extend_from_slice(&off.to_be_bytes());
        }
        for blob in blobs {
            ttc.extend_from_slice(&blob);
        }
        if ttc.len() < 2048 {
            ttc.resize(2048, 0);
        }
        ttc
    }

    #[test]
    fn presets_and_custom_accent_keep_contrast() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            for preset in AppearancePreset::ALL {
                let p = palette_for(mode, &AppearanceSettings::with_preset(preset));
                assert_ne!(p.text, Color32::BLACK, "避免大面积纯黑文字: {mode:?} {preset:?}");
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
        // 默认 Starport 浅色主题文字需为略带冷色调的深灰（蓝通道略高于红通道，而非纯黑）。
        let starport_light = palette_for(ThemeMode::Light, &AppearanceSettings::with_preset(AppearancePreset::Starport));
        assert!(starport_light.text.b() > starport_light.text.r());
        assert!(starport_light.text.r() >= 0x14 && starport_light.text.b() <= 0x40);
        assert_ne!(readable_text_on(Color32::WHITE), Color32::BLACK);
        assert!(contrast_ratio(readable_text_on(Color32::WHITE), Color32::WHITE) >= 15.0);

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
    fn explicit_misans_inter_preview_resolves_real_three_weights() {
        let Some(dir) = std::env::var_os("STARTRAIL_FONT_DIR").map(std::path::PathBuf::from) else { return; };
        let weights = [(FontWeight::Regular, "Regular", 400), (FontWeight::Medium, "Medium", 500),
            (FontWeight::SemiBold, "SemiBold", 600)];
        if !["Inter", "MiSans"].iter().all(|family| weights.iter().all(|(_, suffix, _)|
            dir.join(format!("{family}-{suffix}.ttf")).is_file())) { return; }
        let ctx = egui::Context::default();
        let report = install_system_font_with_report(&ctx);
        assert!(report.installed && report.has_preferred_latin() && report.has_preferred_cjk());
        for (script, family) in [(FontScript::Latin, "Inter"), (FontScript::Cjk, "MiSans")] {
            for (weight, _, class) in weights {
                let face = report.face_for(script, weight).expect("preferred static face missing");
                assert!(face.family_name.starts_with(family), "expected {family}, actual {}", face.family_name);
                assert_eq!(face.weight_class, class);
                assert_eq!(face.resolution, WeightResolution::ExactStatic);
                assert!(report.has_genuine_weight(script, weight));
            }
        }
    }

    #[test]
    fn install_system_font_registers_weight_families_order_and_styles() {
        let ctx = egui::Context::default();
        let report = install_system_font_with_report(&ctx);

        #[cfg(target_os = "linux")]
        {
            if std::path::Path::new("/usr/share/fonts/truetype/artifacts/inter/Inter_400Regular.ttf").exists() {
                assert!(report.installed);
                assert!(report.has_preferred_latin(), "本机存在 Inter 静态体时应优先命中 Inter");
                let lat = report.latin_regular.as_ref().unwrap();
                assert_eq!(lat.family_name, "Inter");
                assert_eq!(lat.weight_class, 400);
                assert_eq!(lat.resolution, WeightResolution::ExactStatic);
            }
            if std::path::Path::new("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc").exists() {
                assert!(report.installed);
                let cjk = report.cjk_regular.as_ref().unwrap();
                if !report.has_preferred_cjk() {
                    assert_eq!(cjk.family_name, "Noto Sans CJK SC");
                    assert_eq!(cjk.face_index, 2, "NotoSansCJK TTC 必须通过元数据命中简体中文 SC face_index=2");
                    assert_eq!(cjk.weight_class, 400);
                }
            }
        }

        if report.installed {
            assert!(fonts::has_bold_face());
            assert_eq!(
                fonts::bold_family(),
                FontFamily::Name(std::sync::Arc::from(BOLD_FAMILY_NAME))
            );
            assert_eq!(
                fonts::medium_family_for(&ctx),
                FontFamily::Name(std::sync::Arc::from(MEDIUM_FAMILY_NAME))
            );
            assert_eq!(
                fonts::semibold_family_for(&ctx),
                FontFamily::Name(std::sync::Arc::from(SEMIBOLD_FAMILY_NAME))
            );

            // Each actual selected weight must occupy its own matching stack, not the
            // Regular filename in all three slots. Check exact materialized face keys.
            if report.latin_regular.is_some() && report.cjk_regular.is_some() {
                ctx.fonts(|f| {
                    let defs = f.definitions();
                    let key = |face: &fonts::ResolvedFaceInfo| format!("st:{}:{}:{}{}", face.file_name,
                        face.face_index, face.weight_class, face.applied_var_weight.map(|w| format!(":w{w}")).unwrap_or_default());
                    for (fam, weight) in [
                        (FontFamily::Proportional, FontWeight::Regular),
                        (FontFamily::Name(std::sync::Arc::from(MEDIUM_FAMILY_NAME)), FontWeight::Medium),
                        (FontFamily::Name(std::sync::Arc::from(SEMIBOLD_FAMILY_NAME)), FontWeight::SemiBold),
                        (FontFamily::Name(std::sync::Arc::from(BOLD_FAMILY_NAME)), FontWeight::SemiBold),
                    ] {
                        let lat = report.face_for(FontScript::Latin, weight).unwrap();
                        let cjk = report.face_for(FontScript::Cjk, weight).unwrap();
                        let list = defs.families.get(&fam).expect("字重族应已注册");
                        assert_eq!(list.first(), Some(&key(lat)), "{fam:?} 拉丁字重必须精确匹配");
                        assert!(list.iter().skip(1).any(|k| k == &key(cjk)), "{fam:?} 中文字重必须精确匹配");
                        assert!(defs.font_data.contains_key(&key(lat)) && defs.font_data.contains_key(&key(cjk)));
                    }
                    let mono = defs.families.get(&FontFamily::Monospace).unwrap();
                    assert!(mono.iter().any(|k| k == &key(report.cjk_regular.as_ref().unwrap())));
                });
            }
        }

        // 验证深色与浅色模式下的样式与抗锯齿配置。
        apply_visuals(&ctx, ThemeMode::Light, &AppearanceSettings::default());
        let light_style = ctx.style_of(ctx.theme());
        assert_eq!(light_style.text_styles[&TextStyle::Body].size, fonts::BODY_SIZE);
        assert_eq!(light_style.text_styles[&TextStyle::Button].size, fonts::BUTTON_SIZE);
        assert_eq!(light_style.text_styles[&TextStyle::Heading].size, fonts::SECTION_TITLE_SIZE);
        assert_eq!(
            light_style.text_styles[&TextStyle::Heading].family,
            fonts::semibold_family_for(&ctx)
        );
        assert_eq!(
            light_style.text_styles[&TextStyle::Button].family,
            fonts::medium_family_for(&ctx)
        );
        assert!(light_style.visuals.text_options.font_hinting);
        assert!(light_style.visuals.text_options.subpixel_binning);
        assert_eq!(
            light_style.visuals.text_options.color_transfer_function,
            FontColorTransferFunction::LIGHT_MODE_DEFAULT
        );

        apply_visuals(&ctx, ThemeMode::Dark, &AppearanceSettings::default());
        let dark_style = ctx.style_of(ctx.theme());
        assert_eq!(
            dark_style.visuals.text_options.color_transfer_function,
            FontColorTransferFunction::DARK_MODE_DEFAULT
        );
    }

    #[test]
    fn typography_tokens_enforce_scale_weights_and_line_height_ratios() {
        for token in TextToken::ALL {
            let spec = token.spec();
            assert!(
                matches!(spec.weight, FontWeight::Regular | FontWeight::Medium | FontWeight::SemiBold),
                "令牌 {token:?} 只能使用 400/500/600 三档字重"
            );
            let ratio = spec.line_height_ratio();
            match spec.category {
                TokenCategory::Title => {
                    assert!(
                        (TITLE_LINE_HEIGHT_MIN_RATIO..=TITLE_LINE_HEIGHT_MAX_RATIO).contains(&ratio),
                        "标题令牌 {token:?} 行高比 {ratio:.3} 超出 1.20..=1.35 规范"
                    );
                }
                TokenCategory::Body | TokenCategory::Control | TokenCategory::Numeric => {
                    assert!(
                        (BODY_LINE_HEIGHT_MIN_RATIO..=BODY_LINE_HEIGHT_MAX_RATIO).contains(&ratio),
                        "正文/控件令牌 {token:?} 行高比 {ratio:.3} 超出 1.45..=1.60 规范"
                    );
                }
            }
            // 验证多档 DPI 下的行高像素对齐。
            for ppp in [1.0_f32, 1.25, 1.5, 1.75, 2.0] {
                let lh = token.line_height_for_dpi(ppp);
                assert!(lh.is_finite() && lh >= spec.size);
                let rounded_ratio = lh / spec.size;
                match spec.category {
                    TokenCategory::Title => {
                        assert!((1.18..=1.37).contains(&rounded_ratio), "{token:?}@{ppp}x -> {rounded_ratio}");
                    }
                    _ => {
                        assert!((1.43..=1.62).contains(&rounded_ratio), "{token:?}@{ppp}x -> {rounded_ratio}");
                    }
                }
            }
        }

        // 层级单调递减校验 + 顶部实例标题克制降重 + 卡片标题与辅助信息明确区分。
        assert!(TextToken::HeroTitle.size() < 30.0, "顶部实例标题应降低视觉重量");
        assert_eq!(TextToken::HeroTitle.weight(), FontWeight::SemiBold);
        assert!(TextToken::HeroTitle.size() > TextToken::PageTitle.size());
        assert!(TextToken::PageTitle.size() > TextToken::SectionTitle.size());
        assert!(TextToken::SectionTitle.size() > TextToken::CardTitle.size());
        assert!(TextToken::CardTitle.size() > TextToken::Body.size());
        assert!(TextToken::Body.size() > TextToken::Aux.size());
        assert!(TextToken::Aux.size() > TextToken::Caption.size());
        assert_eq!(TextToken::CardTitle.weight(), FontWeight::Medium);
        assert_eq!(TextToken::Aux.weight(), FontWeight::Regular);
        assert!(!SUPPORTS_OPENTYPE_TNUM, "epaint 0.38.1 不暴露 harfrust OpenType tnum 开关，不得虚报");
    }

    #[test]
    fn r13_actual_font_glyph_coverage_across_weights_themes_and_dpi() {
        let ctx=egui::Context::default();
        let report=install_system_font_with_report(&ctx);
        for mode in [ThemeMode::Light,ThemeMode::Dark] {
            apply_visuals(&ctx,mode,&AppearanceSettings::default());
            let p=for_mode(mode);
            for dpi in [1.0_f32,1.25,1.5,1.75,2.0] {
                let mut input=egui::RawInput {
                    screen_rect:Some(egui::Rect::from_min_size(egui::Pos2::ZERO,egui::vec2(640.0,300.0))),
                    ..Default::default()
                };
                input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point=Some(dpi);
                let mut output=ctx.run_ui(input,|ui| {
                    for token in [TextToken::Body,TextToken::CardTitle,TextToken::HeroTitle] {
                        let font=token.font_id(ui.ctx());
                        ui.label(token.rich_text(ui.ctx(),"星轨启动器 · Minecraft 1.21.4").color(p.text));
                        ui.fonts_mut(|f| {
                            assert!(f.has_glyphs(&font,"StarTrail Minecraft 1.21.4"));
                            if report.has_preferred_cjk() {
                                assert!(f.has_glyphs(&font,"星轨启动器最近游玩游戏资讯"));
                            }
                            assert!(f.glyph_width(&font,'M').is_finite());
                        });
                    }
                });
                assert!((output.pixels_per_point-dpi).abs()<0.01);
                assert!(ctx.style_of(ctx.theme()).visuals.text_options.font_hinting);
                assert!(ctx.style_of(ctx.theme()).visuals.text_options.subpixel_binning);
                output.textures_delta.clear();
            }
        }
    }

    #[test]
    fn mixed_cjk_latin_layout_baseline_and_dpi_scaling() {
        let ctx = egui::Context::default();
        let report = install_system_font_with_report(&ctx);
        if !report.installed {
            return;
        }
        let p = for_mode(ThemeMode::Light);

        for ppp in [1.0_f32, 1.25, 1.5, 2.0] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0))),
                viewports: std::iter::once((
                    egui::ViewportId::ROOT,
                    egui::ViewportInfo {
                        native_pixels_per_point: Some(ppp),
                        ..Default::default()
                    },
                ))
                .collect(),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                ui.label(typography::hero_title(ui.ctx(), "铸星协议 · Minecraft 1.21.4", &p));
                ui.label(typography::card_title(ui.ctx(), "实例卡片 · Fabric 0.16.9", &p));
                ui.label(typography::aux(ui.ctx(), "最近运行 2026-12-25 · 4096 MiB", &p));
            });
            out.textures_delta.clear();

            // 真实 Galley 校验：先在锁外构造 LayoutJob，再进入 fonts_mut 排版，避免 egui Context RwLock 重入。
            let body_job = TextToken::Body.layout_job(
                &ctx,
                "星轨启动器 Minecraft 1.21.4 Fabric 混合排版基线校验\n第二行正文 2026 稳定行高测试",
                p.text,
                500.0,
            );
            let expected_lh = TextToken::Body.line_height_for_dpi(ppp);
            let tab_job_0 = TextToken::TabularNumeric.elided_job(&ctx, "0000.00", p.text, 200.0);
            let tab_job_1 = TextToken::TabularNumeric.elided_job(&ctx, "1111.11", p.text, 200.0);

            ctx.fonts_mut(|fonts| {
                let galley = fonts.layout_job(body_job);
                assert_eq!(galley.rows.len(), 2);
                assert!(galley.rect.width() > 0.0 && galley.rect.height() > 0.0);

                let row_delta = galley.rows[1].pos.y - galley.rows[0].pos.y;
                assert!(
                    (row_delta - expected_lh).abs() <= (1.0 / ppp) + 0.05,
                    "DPI {ppp}x 下行高应与令牌一致: actual={row_delta}, expected={expected_lh}"
                );

                // 同行内汉字与拉丁/数字字符必须严格落在同一条基线上。
                let row0 = &galley.rows[0].row;
                let cjk_glyph = row0.glyphs.iter().find(|g| g.chr == '星').unwrap();
                let latin_glyph = row0.glyphs.iter().find(|g| g.chr == 'M').unwrap();
                let digit_glyph = row0.glyphs.iter().find(|g| g.chr == '1').unwrap();
                assert_eq!(cjk_glyph.pos.y, latin_glyph.pos.y, "中英文基线必须一致");
                assert_eq!(latin_glyph.pos.y, digit_glyph.pos.y, "英文与数字基线必须一致");

                // TabularNumeric（等宽族）下不同数字序列宽度完全一致，避免进度/速率抖动。
                if report.mono_regular.is_some() {
                    let w0 = fonts.layout_job(tab_job_0).rect.width();
                    let w1 = fonts.layout_job(tab_job_1).rect.width();
                    assert!(
                        (w0 - w1).abs() <= 0.5,
                        "TabularNumeric 数字列宽应保持一致: w0={w0}, w1={w1}"
                    );
                }
            });
        }

        // Compare the actual mixed stack against the exact registered Inter face at
        // the same DPI. A fixed width gap versus MiSans is not a reliable face test.
        if report.has_preferred_latin() && report.cjk_regular.is_some() {
            let mut defs = ctx.fonts(|f| f.definitions().clone());
            let stack = defs.families[&FontFamily::Proportional].clone();
            assert!(stack[0].contains(&report.latin_regular.as_ref().unwrap().file_name));
            let only = FontFamily::Name(std::sync::Arc::from("test-inter-only"));
            defs.families.insert(only.clone(), vec![stack[0].clone()]);
            ctx.set_fonts(defs);
            let mut out = ctx.run_ui(egui::RawInput::default(), |_ui| {});
            out.textures_delta.clear();
            let actual = TextToken::Body.elided_job(&ctx, "1111111111 Minecraft 4096", p.text, 400.0);
            let mut expected = actual.clone();
            for section in &mut expected.sections { section.format.font_id.family = only.clone(); }
            ctx.fonts_mut(|f| {
                let a = f.layout_job(actual);
                let b = f.layout_job(expected);
                assert!((a.rect.width() - b.rect.width()).abs() <= 0.1,
                    "Inter 首选栈与独立 Inter 的字形宽度必须一致");
                assert_eq!(a.rows[0].row.glyphs.len(), b.rows[0].row.glyphs.len());
                for (ga, gb) in a.rows[0].row.glyphs.iter().zip(b.rows[0].row.glyphs.iter()) {
                    assert!((ga.pos.x - gb.pos.x).abs() <= 0.1);
                }
            });
        }
    }

    #[test]
    fn multi_context_and_headless_never_panic_on_missing_named_families() {
        let installed_ctx = egui::Context::default();
        let _ = install_system_font(&installed_ctx);

        // 裸 Context 从未安装字体，绝不可返回未注册命名族或 panic。
        let bare_ctx = egui::Context::default();
        assert_eq!(fonts::family_for(&bare_ctx, FontWeight::Regular), FontFamily::Proportional);
        assert_eq!(fonts::family_for(&bare_ctx, FontWeight::Medium), FontFamily::Proportional);
        assert_eq!(fonts::family_for(&bare_ctx, FontWeight::SemiBold), FontFamily::Proportional);
        assert_eq!(fonts::bold_family_for(&bare_ctx), FontFamily::Proportional);

        // 空目录隔离安装，不应污染全局状态也不得 panic。
        let empty_ctx = egui::Context::default();
        let empty_report = fonts::install_fonts_from_dirs(&empty_ctx, &[]);
        assert!(!empty_report.installed);
        assert_eq!(fonts::family_for(&empty_ctx, FontWeight::SemiBold), FontFamily::Proportional);

        let p = for_mode(ThemeMode::Dark);
        for c in [&installed_ctx, &bare_ctx, &empty_ctx] {
            apply_visuals(c, ThemeMode::Dark, &AppearanceSettings::default());
            let mut out = c.run_ui(egui::RawInput::default(), |ui| {
                for token in TextToken::ALL {
                    ui.label(token.rich_text_toned(ui.ctx(), "星轨 StarTrail 1.21.4", &p, TextTone::Primary));
                }
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn opentype_metadata_discovery_priority_weights_and_security_bounds() {
        // 1. 损坏、截断、超小字节必须安全忽略且不 panic。
        assert!(fonts::inspect_font_bytes(&[]).is_empty());
        assert!(fonts::inspect_font_bytes(b"not a font file at all").is_empty());
        assert!(fonts::inspect_font_bytes(b"ttcf\x00\x01\x00\x00\xff\xff\xff\xff").is_empty());

        // 2. 合成 TTC：将 SC 放在非默认 face_index=3，验证按真实元数据精确定位 SC，绝不误选 JP/TC/Mono。
        let ttc = build_synthetic_ttc(&[
            ("Noto Sans CJK JP", "Regular", "NotoSansCJKjp-Regular", 400),
            ("Noto Sans CJK TC", "Regular", "NotoSansCJKtc-Regular", 400),
            ("Noto Sans Mono CJK SC", "Regular", "NotoSansMonoCJKsc-Regular", 400),
            ("Noto Sans CJK SC", "Regular", "NotoSansCJKsc-Regular", 400),
        ]);
        let parsed_ttc = fonts::inspect_font_bytes(&ttc);
        assert_eq!(parsed_ttc.len(), 4);
        assert_eq!(parsed_ttc[3].family_name, "Noto Sans CJK SC");

        let root = std::env::temp_dir().join(format!(
            "startrail-font-discovery-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let user_dir = root.join("user_fonts");
        let sys_dir = root.join("sys_fonts");
        std::fs::create_dir_all(&user_dir).unwrap();
        std::fs::create_dir_all(&sys_dir).unwrap();

        // 放入非字体文件、过小文件与损坏文件，验证严格过滤。
        std::fs::write(user_dir.join("notes.txt"), vec![b'a'; 4096]).unwrap();
        std::fs::write(user_dir.join("Inter.woff2"), vec![0u8; 4096]).unwrap();
        std::fs::write(user_dir.join("tiny.ttf"), vec![0u8; 128]).unwrap();
        std::fs::write(user_dir.join("corrupt.ttf"), vec![0xDE; 4096]).unwrap();
        assert!(!fonts::is_allowed_font_extension(&user_dir.join("notes.txt")));
        assert!(!fonts::is_allowed_font_extension(&user_dir.join("Inter.woff2")));
        assert!(fonts::is_allowed_font_extension(&user_dir.join("Inter.ttf")));

        // 场景 A：系统目录有 NotoSansCJK (SC 在 index=3) + InterVariable (wght 100..900) + Inter Bold 700 + Inter Italic；
        // 用户目录有静态 Inter Regular (400) + 静态 HarmonyOS Sans SC Regular (400) & Medium (500) + Bold (700)。
        std::fs::write(sys_dir.join("NotoSansCJK-Regular.ttc"), &ttc).unwrap();
        std::fs::write(
            sys_dir.join("InterVariable.ttf"),
            build_synthetic_sfnt("Inter", "Regular", "InterVariable", 400, 5, false, Some((100.0, 400.0, 900.0)), true),
        ).unwrap();
        std::fs::write(
            sys_dir.join("Inter-Italic.ttf"),
            build_synthetic_sfnt("Inter", "Italic", "Inter-Italic", 400, 5, true, None, true),
        ).unwrap();
        std::fs::write(
            sys_dir.join("Inter-Bold.ttf"),
            build_synthetic_sfnt("Inter", "Bold", "Inter-Bold", 700, 5, false, None, true),
        ).unwrap();
        std::fs::write(
            user_dir.join("Inter-Regular.ttf"),
            build_synthetic_sfnt("Inter", "Regular", "Inter-Regular", 400, 5, false, None, true),
        ).unwrap();
        std::fs::write(
            user_dir.join("HarmonyOS_Sans_SC_Regular.ttf"),
            build_synthetic_sfnt("HarmonyOS Sans SC", "Regular", "HarmonyOS_Sans_SC_Regular", 400, 5, false, None, true),
        ).unwrap();
        std::fs::write(
            user_dir.join("HarmonyOS_Sans_SC_Medium.ttf"),
            build_synthetic_sfnt("HarmonyOS Sans SC", "Medium", "HarmonyOS_Sans_SC_Medium", 500, 5, false, None, true),
        ).unwrap();
        std::fs::write(
            user_dir.join("HarmonyOS_Sans_SC_Bold.ttf"),
            build_synthetic_sfnt("HarmonyOS Sans SC", "Bold", "HarmonyOS_Sans_SC_Bold", 700, 5, false, None, true),
        ).unwrap();

        let dirs = vec![
            FontSearchDir { path: user_dir.clone(), user_local: true, inspect_all_font_files: true },
            FontSearchDir { path: sys_dir.clone(), user_local: false, inspect_all_font_files: false },
        ];
        let ctx = egui::Context::default();
        let report = fonts::install_fonts_from_dirs(&ctx, &dirs);
        assert!(report.installed);
        assert!(report.has_preferred_latin());
        assert!(report.has_preferred_cjk());

        // 场景 A：Inter 400 应优先选中静态 Inter-Regular.ttf；500/600 应通过 InterVariable 的真实 wght 轴解析（绝不用 700 Bold）。
        let lr = report.latin_regular.as_ref().unwrap();
        let lm = report.latin_medium.as_ref().unwrap();
        let ls = report.latin_semibold.as_ref().unwrap();
        assert_eq!(lr.file_name, "Inter-Regular.ttf");
        assert_eq!(lr.resolution, WeightResolution::ExactStatic);
        assert_eq!(lm.file_name, "InterVariable.ttf");
        assert_eq!(lm.resolution, WeightResolution::VariableAxis(500));
        assert_eq!(ls.file_name, "InterVariable.ttf");
        assert_eq!(ls.resolution, WeightResolution::VariableAxis(600));
        assert!(report.has_genuine_weight(FontScript::Latin, FontWeight::Medium));
        assert!(report.has_genuine_weight(FontScript::Latin, FontWeight::SemiBold));
        assert!(report.has_genuine_weight(FontScript::Cjk, FontWeight::Medium));
        assert!(!report.has_genuine_weight(FontScript::Cjk, FontWeight::SemiBold));

        // HarmonyOS Sans SC 400/500 命中静态文件，缺 600 时优雅降级到同族真实 500 Medium（绝不用 700 Bold）。
        let cr = report.cjk_regular.as_ref().unwrap();
        let cm = report.cjk_medium.as_ref().unwrap();
        let cs = report.cjk_semibold.as_ref().unwrap();
        assert_eq!(cr.family_name, "HarmonyOS Sans SC");
        assert_eq!(cr.resolution, WeightResolution::ExactStatic);
        assert_eq!(cm.resolution, WeightResolution::ExactStatic);
        assert_eq!(cm.weight_class, 500);
        assert_eq!(cs.resolution, WeightResolution::FallbackMedium);
        assert_eq!(cs.weight_class, 500);

        // 场景 B：再放入 MiSans 静态 400/500/600，验证 MiSans 400/500/600 全部精准静态命中且排除 MiSans TC/L3。
        std::fs::write(
            user_dir.join("MiSans-Regular.ttf"),
            build_synthetic_sfnt("MiSans", "Regular", "MiSans-Regular", 400, 5, false, None, true),
        ).unwrap();
        std::fs::write(
            user_dir.join("MiSans-Medium.ttf"),
            build_synthetic_sfnt("MiSans", "Medium", "MiSans-Medium", 500, 5, false, None, true),
        ).unwrap();
        std::fs::write(
            user_dir.join("MiSans-Semibold.ttf"),
            build_synthetic_sfnt("MiSans", "Semibold", "MiSans-Semibold", 600, 5, false, None, true),
        ).unwrap();
        std::fs::write(
            user_dir.join("MiSansTC-Regular.ttf"),
            build_synthetic_sfnt("MiSans TC", "Regular", "MiSansTC-Regular", 400, 5, false, None, true),
        ).unwrap();
        let ctx2 = egui::Context::default();
        let report2 = fonts::install_fonts_from_dirs(&ctx2, &dirs);
        assert_eq!(report2.cjk_regular.as_ref().unwrap().family_name, "MiSans");
        assert_eq!(report2.cjk_regular.as_ref().unwrap().resolution, WeightResolution::ExactStatic);
        assert_eq!(report2.cjk_medium.as_ref().unwrap().resolution, WeightResolution::ExactStatic);
        assert_eq!(report2.cjk_semibold.as_ref().unwrap().resolution, WeightResolution::ExactStatic);

        // 场景 C：仅保留系统目录（移走 InterVariable 与用户目录），验证缺失 500/600 时全部优雅降级到 Regular，
        // 且合成 TTC 的 SC index=3 正确命中。
        let _ = std::fs::remove_file(sys_dir.join("InterVariable.ttf"));
        std::fs::write(
            sys_dir.join("Inter-Regular.ttf"),
            build_synthetic_sfnt("Inter", "Regular", "Inter-Regular", 400, 5, false, None, true),
        ).unwrap();
        let ctx3 = egui::Context::default();
        let report3 = fonts::install_fonts_from_dirs(
            &ctx3,
            &[FontSearchDir { path: sys_dir.clone(), user_local: false, inspect_all_font_files: false }],
        );
        assert!(!report3.has_preferred_cjk());
        assert_eq!(report3.cjk_regular.as_ref().unwrap().face_index, 3);
        assert_eq!(report3.cjk_medium.as_ref().unwrap().resolution, WeightResolution::FallbackRegular);
        assert_eq!(report3.cjk_semibold.as_ref().unwrap().resolution, WeightResolution::FallbackRegular);
        assert_eq!(report3.latin_medium.as_ref().unwrap().resolution, WeightResolution::FallbackRegular);
        assert_eq!(report3.latin_semibold.as_ref().unwrap().resolution, WeightResolution::FallbackRegular);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn autospace_cjk_latin_inserts_thin_space_only_at_boundaries() {
        let already = typography::autospace_cjk_latin("星轨 StarTrail 1.21.4");
        assert!(matches!(already, std::borrow::Cow::Borrowed(_)));
        let spaced = typography::autospace_cjk_latin("已安装12个Fabric模组");
        assert_eq!(spaced, "已安装\u{2009}12\u{2009}个\u{2009}Fabric\u{2009}模组");
    }

    #[test]
    fn four_px_grid_spacing_radii_and_control_states_stay_coherent() {
        for v in [SPACE_XS, SPACE_SM, SPACE_MD, SPACE_LG, SPACE_XL, SPACE_2XL] {
            assert_eq!(v % 4.0, 0.0, "spacing token {v} must sit on 4px grid");
        }
        for h in [
            CONTROL_HEIGHT_SM,
            CONTROL_HEIGHT_MD,
            CONTROL_HEIGHT_LG,
            CONTROL_HEIGHT_CTA,
            CONTROL_HEIGHT_CTA_SUBTITLE,
        ] {
            assert_eq!(h % 4.0, 0.0, "control height {h} must sit on 4px grid");
        }
        assert_eq!(density_spacing(LayoutDensity::Compact), (4.0, 4.0));
        assert_eq!(density_spacing(LayoutDensity::Comfortable), (8.0, 6.0));
        assert_eq!(density_spacing(LayoutDensity::Spacious), (12.0, 8.0));
        assert_eq!(density_control_height(LayoutDensity::Compact), 28.0);
        assert_eq!(density_control_height(LayoutDensity::Comfortable), 32.0);
        assert_eq!(density_control_height(LayoutDensity::Spacious), 36.0);

        for ppp in [1.0_f32, 1.25, 1.5, 1.75, 2.0] {
            let snapped = snap_to_pixel(10.3, ppp);
            assert!(((snapped * ppp) - (snapped * ppp).round()).abs() < 1e-4);
            let centered = snap_stroke_center(10.3, ppp);
            assert!((((centered * ppp) - 0.5) - ((centered * ppp) - 0.5).round()).abs() < 1e-4);
        }

        let mut sharp = AppearanceSettings::default();
        sharp.corner_radius = 0.0;
        let p_sharp = palette_for(ThemeMode::Dark, &sharp);
        assert_eq!(p_sharp.modal_radius(), CornerRadius::same(0));
        assert_eq!(p_sharp.card_radius(), CornerRadius::same(0));
        assert_eq!(p_sharp.control_radius(), CornerRadius::same(0));
        assert_eq!(p_sharp.compact_radius(), CornerRadius::same(0));

        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            for preset in AppearancePreset::ALL {
                let p = palette_for(mode, &AppearanceSettings::with_preset(preset));
                assert!(p.modal_radius().nw >= p.card_radius().nw);
                assert!(p.card_radius().nw >= p.control_radius().nw);
                assert!(p.control_radius().nw >= p.compact_radius().nw);
                assert_ne!(p.control_bg(), p.control_hover(), "hover must differ from default");
                assert_ne!(p.control_hover(), p.control_pressed(), "pressed must differ from hover");
                assert_ne!(p.accent, p.accent_hover);
                assert_ne!(p.accent, p.accent_pressed());
                assert!(contrast_ratio(readable_text_on(p.accent_hover), p.accent_hover) >= 4.5);
                assert!(contrast_ratio(readable_text_on(p.accent_pressed()), p.accent_pressed()) >= 4.5);
                assert!(contrast_ratio(readable_text_on(p.danger_hover()), p.danger_hover()) >= 4.5);
                assert!(contrast_ratio(readable_text_on(p.danger_pressed()), p.danger_pressed()) >= 4.5);
            }
        }
    }
}

#[cfg(test)]
mod r12_motion_tests {
    use super::*;
    #[test]
    fn motion_tokens_and_reduced_motion_are_consistent() {
        assert_eq!(motion_secs(MotionPreference::Full,HOVER_SECS),0.120);
        assert_eq!(motion_secs(MotionPreference::Full,STATE_SECS),0.180);
        assert_eq!(motion_secs(MotionPreference::Full,PAGE_SECS),0.220);
        for duration in [HOVER_SECS,STATE_SECS,PAGE_SECS] {
            assert_eq!(motion_secs(MotionPreference::Reduced,duration),0.0);
        }
    }
}
