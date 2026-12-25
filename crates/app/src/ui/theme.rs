//! 主题、系统 CJK 字体发现与原生风格配置。
//! 不嵌入字体、不下载字体：仅读取操作系统已安装的字体文件，找不到时优雅降级。

use egui::{Color32, CornerRadius, FontData, FontFamily, FontInsert, FontPriority, InsertFontFamily, Spacing, Style, Theme, Visuals};
use startrail_core::model::ThemeMode;

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg: Color32,
    pub surface: Color32,
    pub surface_alt: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub faint: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub danger: Color32,
}

impl Palette {
    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Dark => Self {
                bg: rgb(0x0f, 0x13, 0x1c),
                surface: rgb(0x17, 0x1d, 0x2a),
                surface_alt: rgb(0x1e, 0x26, 0x36),
                border: rgb(0x2e, 0x3a, 0x4f),
                text: rgb(0xe9, 0xf0, 0xfa),
                muted: rgb(0xb2, 0xbf, 0xd3),
                faint: rgb(0x7c, 0x8b, 0xa3),
                accent: rgb(0x62, 0x9b, 0xff),
                accent_soft: rgb(0x23, 0x39, 0x5e),
                ok: rgb(0x55, 0xd6, 0x9a),
                warn: rgb(0xf5, 0xbd, 0x5c),
                danger: rgb(0xf6, 0x74, 0x74),
            },
            ThemeMode::Light => Self {
                bg: rgb(0xf4, 0xf7, 0xfc),
                surface: rgb(0xff, 0xff, 0xff),
                surface_alt: rgb(0xeb, 0xf1, 0xf9),
                border: rgb(0xd3, 0xde, 0xed),
                text: rgb(0x1b, 0x26, 0x38),
                muted: rgb(0x4c, 0x5c, 0x74),
                faint: rgb(0x7a, 0x88, 0x9e),
                accent: rgb(0x2b, 0x6f, 0xe8),
                accent_soft: rgb(0xdd, 0xe9, 0xff),
                ok: rgb(0x17, 0x9e, 0x69),
                warn: rgb(0xc2, 0x7d, 0x12),
                danger: rgb(0xd2, 0x3f, 0x3f),
            },
        }
    }
}

pub fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// 系统字体候选列表；纯函数，便于测试与跨平台审查。
pub fn system_font_candidates() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    #[cfg(windows)]
    {
        out.extend([
            "C:\\Windows\\Fonts\\msyh.ttc",
            "C:\\Windows\\Fonts\\msyhbd.ttc",
            "C:\\Windows\\Fonts\\Deng.ttf",
            "C:\\Windows\\Fonts\\simhei.ttf",
            "C:\\Windows\\Fonts\\simsun.ttc",
            "C:\\Windows\\Fonts\\segoeui.ttf",
            "C:\\Windows\\Fonts\\arial.ttf",
        ]);
    }
    #[cfg(target_os = "macos")]
    {
        out.extend([
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/System/Library/Fonts/STHeiti Light.ttc",
            "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
            "/System/Library/Fonts/Helvetica.ttc",
        ]);
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        out.extend([
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJKsc-Regular.otf",
            "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        ]);
    }
    out
}

/// 尝试从操作系统目录读取一个可用字体；返回文件名和字节。
pub fn load_system_font() -> Option<(String, Vec<u8>)> {
    for path in system_font_candidates() {
        if let Ok(bytes) = std::fs::read(path) {
            if bytes.len() > 1024 {
                let name = std::path::Path::new(path)
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "system-font".into());
                return Some((name, bytes));
            }
        }
    }
    None
}

/// 在 UI 线程安装由 worker 读取到的系统字体字节；不下载、不嵌入、不写磁盘。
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

/// 同步加载入口（仅用于测试或非 UI 环境）；生产 UI 在 worker 线程调用 load_system_font。
pub fn install_system_font(ctx: &egui::Context) -> bool {
    let Some((name, bytes)) = load_system_font() else {
        return false;
    };
    install_font_bytes(ctx, &name, bytes)
}

pub fn apply_visuals(ctx: &egui::Context, mode: ThemeMode) {
    let p = Palette::for_mode(mode);
    let mut visuals = match mode {
        ThemeMode::Dark => Visuals::dark(),
        ThemeMode::Light => Visuals::light(),
    };
    visuals.window_fill = p.surface;
    visuals.panel_fill = p.bg;
    visuals.extreme_bg_color = p.bg;
    visuals.faint_bg_color = p.surface_alt;
    visuals.override_text_color = Some(p.text);
    visuals.hyperlink_color = p.accent;
    visuals.selection.bg_fill = p.accent_soft;
    visuals.selection.stroke.color = p.accent;
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.widgets.noninteractive.bg_fill = p.surface;
    visuals.widgets.noninteractive.bg_stroke.color = p.border;
    visuals.widgets.noninteractive.fg_stroke.color = p.muted;
    visuals.widgets.inactive.bg_fill = p.surface_alt;
    visuals.widgets.inactive.bg_stroke.color = p.border;
    visuals.widgets.inactive.fg_stroke.color = p.text;
    visuals.widgets.inactive.corner_radius = CornerRadius::same(7);
    visuals.widgets.hovered.bg_fill = p.accent_soft;
    visuals.widgets.hovered.bg_stroke.color = p.accent;
    visuals.widgets.hovered.fg_stroke.color = p.text;
    visuals.widgets.active.bg_fill = p.accent_soft;
    visuals.widgets.active.bg_stroke.color = p.accent;
    visuals.widgets.active.fg_stroke.color = p.text;
    visuals.widgets.open.bg_fill = p.surface_alt;
    visuals.widgets.open.fg_stroke.color = p.text;
    visuals.error_fg_color = p.danger;
    visuals.warn_fg_color = p.warn;

    ctx.set_visuals_of(Theme::Dark, visuals.clone());
    ctx.set_visuals_of(Theme::Light, visuals);
    ctx.set_theme(match mode {
        ThemeMode::Dark => ThemePreference::Dark,
        ThemeMode::Light => ThemePreference::Light,
    });
    for theme in [Theme::Dark, Theme::Light] {
        ctx.style_mut_of(theme, |style: &mut Style| {
            style.spacing = Spacing {
                item_spacing: egui::vec2(8.0, 7.0),
                button_padding: egui::vec2(10.0, 6.0),
                ..Spacing::default()
            };
        });
    }
}

use egui::ThemePreference;
