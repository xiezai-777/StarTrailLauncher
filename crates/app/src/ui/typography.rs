//! 统一语义排版系统（R7 Typography Foundation）。
//!
//! 规范要求：
//! - 禁止各组件随意硬编码字号或行高，所有文本角色统一经由 `TextToken` 派生。
//! - 字重克制限定在 Regular (400)、Medium (500)、SemiBold (600) 三档，杜绝粗体滥用与伪粗体。
//! - 降低顶部实例标题视觉重量（24pt SemiBold 替代 30pt Bold），拉开卡片标题（15pt Medium）
//!   与辅助信息（12.5pt Regular）之间的清晰层级。
//! - 显式行高约束：标题类严格处于字号的 1.20–1.35 倍；正文/控件/说明严格处于 1.45–1.60 倍。
//! - 颜色通过 `TextTone` 绑定主题冷灰阶色板，避免浅色模式下大面积纯黑文字。
//! - 中英文混排与基线对齐依托 `fonts.rs` 的「Inter 优先 + 简体中文回退」栈、真实字体度量、
//!   显式 `TextFormat::line_height` 及可选细空格辅助 `autospace_cjk_latin`。
//! - OpenType `tnum` 能力说明：当前 `epaint 0.38.1` 的 `harfrust::shape` 固定使用默认
//!   `ShapeOptions::new()`，未暴露自定义 OpenType 特性开关（`SUPPORTS_OPENTYPE_TNUM = false`）。
//!   需要严格列对齐的动态数值（下载速率、进度、时长、内存）应使用 `TextToken::TabularNumeric`
//!   （走等宽族 + 简体中文回退）。

// R7 排版令牌公开 API，待合并后供全部页面与组件统一迁移消费。
#![allow(dead_code)]

use super::fonts::{self, FontWeight, ResolvedFontFamilies};
use super::Palette;
use egui::epaint::{FontColorTransferFunction, TextOptions};
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Align, Color32, FontFamily, FontId, RichText, Style, TextStyle};
use std::borrow::Cow;
use std::sync::Arc;

/// 标题类行高比例允许范围（1.20× – 1.35×）。
pub const TITLE_LINE_HEIGHT_MIN_RATIO: f32 = 1.20;
pub const TITLE_LINE_HEIGHT_MAX_RATIO: f32 = 1.35;

/// 正文与辅助文本行高比例允许范围（1.45× – 1.60×）。
pub const BODY_LINE_HEIGHT_MIN_RATIO: f32 = 1.45;
pub const BODY_LINE_HEIGHT_MAX_RATIO: f32 = 1.60;

/// 如实声明当前 `epaint 0.38.1` 是否支持向 `harfrust` 传递 OpenType `tnum` 特性标签。
pub const SUPPORTS_OPENTYPE_TNUM: bool = false;

/// 细空格（U+2009），配合 `FontTweak::thin_space_width = 0.45` 用于可选中英混排微距。
pub const THIN_SPACE: char = '\u{2009}';

/// 语义字号常量（作为全项目唯一字号真相源）。
pub const HERO_TITLE_SIZE: f32 = fonts::HERO_TITLE_SIZE;
pub const PAGE_TITLE_SIZE: f32 = 20.0;
pub const SECTION_TITLE_SIZE: f32 = fonts::SECTION_TITLE_SIZE;
pub const CARD_TITLE_SIZE: f32 = fonts::CARD_TITLE_SIZE;
pub const BODY_SIZE: f32 = fonts::BODY_SIZE;
pub const BUTTON_SIZE: f32 = fonts::BUTTON_SIZE;
pub const AUX_SIZE: f32 = fonts::AUX_SIZE;
pub const CAPTION_SIZE: f32 = 11.5;
pub const BADGE_SIZE: f32 = 12.0;
pub const NUMERIC_SIZE: f32 = 13.0;
pub const CODE_SIZE: f32 = 12.5;

/// 排版令牌大类（用于自动化校验行高比例规范）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenCategory {
    Title,
    Body,
    Control,
    Numeric,
}

/// 单个排版令牌的完整度量定义。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TypeSpec {
    pub size: f32,
    pub weight: FontWeight,
    pub line_height: f32,
    pub extra_letter_spacing: f32,
    pub monospace: bool,
    pub category: TokenCategory,
}

impl TypeSpec {
    #[inline]
    pub fn line_height_ratio(self) -> f32 {
        self.line_height / self.size
    }
}

/// 统一语义排版令牌：组件层只应消费此枚举或其便捷构造器，不得自定义字号。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextToken {
    /// 顶部选中实例主标题：24pt SemiBold 600，行高 30pt (1.25×)。
    HeroTitle,
    /// 页面主标题：20pt SemiBold 600，行高 25pt (1.25×)。
    PageTitle,
    /// 分区标题：17pt SemiBold 600，行高 22pt (1.294×)。
    SectionTitle,
    /// 卡片标题：15pt Medium 500，行高 20pt (1.333×)。
    CardTitle,
    /// 标准正文：14pt Regular 400，行高 21pt (1.50×)。
    Body,
    /// 强调正文 / 字段键名：14pt Medium 500，行高 21pt (1.50×)。
    BodyStrong,
    /// 按钮与导航文案：13.5pt Medium 500，行高 20pt (1.481×)。
    Button,
    /// 辅助信息 / 卡片副标题：12.5pt Regular 400，行高 19pt (1.52×)。
    Aux,
    /// 次级注释 / 脚注：11.5pt Regular 400，行高 18pt (1.565×)。
    Caption,
    /// 徽章 / 状态胶囊：12pt Medium 500，行高 18pt (1.50×)。
    Badge,
    /// 行内比例数字 / 版本号：13pt Medium 500，行高 19pt (1.462×)。
    Numeric,
    /// 等宽列对齐数字（速率/进度/内存/计时）：13pt Monospace Regular 400，行高 19pt (1.462×)。
    TabularNumeric,
    /// 日志、路径与命令预览：12.5pt Monospace Regular 400，行高 19pt (1.52×)。
    Code,
}

impl TextToken {
    pub const ALL: [Self; 13] = [
        Self::HeroTitle,
        Self::PageTitle,
        Self::SectionTitle,
        Self::CardTitle,
        Self::Body,
        Self::BodyStrong,
        Self::Button,
        Self::Aux,
        Self::Caption,
        Self::Badge,
        Self::Numeric,
        Self::TabularNumeric,
        Self::Code,
    ];

    /// Legacy size parameters are layout hints, not independent type definitions.
    /// Existing callers are mapped to the nearest semantic role during migration.
    pub fn for_legacy_size(size: f32, strong: bool) -> Self {
        if size >= 23.0 { Self::HeroTitle }
        else if size >= 19.0 { Self::PageTitle }
        else if size >= 16.0 { Self::SectionTitle }
        else if size >= 15.0 { Self::CardTitle }
        else if size >= 13.0 { if strong { Self::BodyStrong } else { Self::Body } }
        else if size >= 12.0 { if strong { Self::Badge } else { Self::Aux } }
        else { if strong { Self::Badge } else { Self::Caption } }
    }

    pub const fn spec(self) -> TypeSpec {
        match self {
            Self::HeroTitle => TypeSpec {
                size: HERO_TITLE_SIZE,
                weight: FontWeight::SemiBold,
                line_height: 30.0,
                extra_letter_spacing: 0.0,
                monospace: false,
                category: TokenCategory::Title,
            },
            Self::PageTitle => TypeSpec {
                size: PAGE_TITLE_SIZE,
                weight: FontWeight::SemiBold,
                line_height: 25.0,
                extra_letter_spacing: 0.0,
                monospace: false,
                category: TokenCategory::Title,
            },
            Self::SectionTitle => TypeSpec {
                size: SECTION_TITLE_SIZE,
                weight: FontWeight::SemiBold,
                line_height: 22.0,
                extra_letter_spacing: 0.0,
                monospace: false,
                category: TokenCategory::Title,
            },
            Self::CardTitle => TypeSpec {
                size: CARD_TITLE_SIZE,
                weight: FontWeight::Medium,
                line_height: 20.0,
                extra_letter_spacing: 0.0,
                monospace: false,
                category: TokenCategory::Title,
            },
            Self::Body => TypeSpec {
                size: BODY_SIZE,
                weight: FontWeight::Regular,
                line_height: 21.0,
                extra_letter_spacing: 0.0,
                monospace: false,
                category: TokenCategory::Body,
            },
            Self::BodyStrong => TypeSpec {
                size: BODY_SIZE,
                weight: FontWeight::Medium,
                line_height: 21.0,
                extra_letter_spacing: 0.0,
                monospace: false,
                category: TokenCategory::Body,
            },
            Self::Button => TypeSpec {
                size: BUTTON_SIZE,
                weight: FontWeight::Medium,
                line_height: 20.0,
                extra_letter_spacing: 0.0,
                monospace: false,
                category: TokenCategory::Control,
            },
            Self::Aux => TypeSpec {
                size: AUX_SIZE,
                weight: FontWeight::Regular,
                line_height: 19.0,
                extra_letter_spacing: 0.0,
                monospace: false,
                category: TokenCategory::Body,
            },
            Self::Caption => TypeSpec {
                size: CAPTION_SIZE,
                weight: FontWeight::Regular,
                line_height: 18.0,
                extra_letter_spacing: 0.0,
                monospace: false,
                category: TokenCategory::Body,
            },
            Self::Badge => TypeSpec {
                size: BADGE_SIZE,
                weight: FontWeight::Medium,
                line_height: 18.0,
                extra_letter_spacing: 0.0,
                monospace: false,
                category: TokenCategory::Control,
            },
            Self::Numeric => TypeSpec {
                size: NUMERIC_SIZE,
                weight: FontWeight::Medium,
                line_height: 19.0,
                extra_letter_spacing: 0.0,
                monospace: false,
                category: TokenCategory::Numeric,
            },
            Self::TabularNumeric => TypeSpec {
                size: NUMERIC_SIZE,
                weight: FontWeight::Regular,
                line_height: 19.0,
                extra_letter_spacing: 0.0,
                monospace: true,
                category: TokenCategory::Numeric,
            },
            Self::Code => TypeSpec {
                size: CODE_SIZE,
                weight: FontWeight::Regular,
                line_height: 19.0,
                extra_letter_spacing: 0.0,
                monospace: true,
                category: TokenCategory::Body,
            },
        }
    }

    #[inline]
    pub const fn size(self) -> f32 {
        self.spec().size
    }

    #[inline]
    pub const fn weight(self) -> FontWeight {
        self.spec().weight
    }

    #[inline]
    pub const fn line_height(self) -> f32 {
        self.spec().line_height
    }

    #[inline]
    pub fn line_height_ratio(self) -> f32 {
        self.spec().line_height_ratio()
    }

    /// 按当前 DPI (`pixels_per_point`) 将逻辑行高对齐到物理像素网格，避免高分屏半像素抖动。
    #[inline]
    pub fn line_height_for_dpi(self, pixels_per_point: f32) -> f32 {
        round_line_height_for_dpi(self.spec().line_height, pixels_per_point)
    }

    #[inline]
    pub fn line_height_for_ctx(self, ctx: &egui::Context) -> f32 {
        self.line_height_for_dpi(ctx.pixels_per_point())
    }

    /// 对应 `egui::TextStyle` 键，便于在 `Style::text_styles` 中统一注册与引用。
    pub fn text_style(self) -> TextStyle {
        match self {
            Self::Body => TextStyle::Body,
            Self::Button => TextStyle::Button,
            Self::SectionTitle => TextStyle::Heading,
            Self::Aux => TextStyle::Small,
            Self::Code => TextStyle::Monospace,
            Self::HeroTitle => TextStyle::Name(Arc::from("StarTrail-HeroTitle")),
            Self::PageTitle => TextStyle::Name(Arc::from("StarTrail-PageTitle")),
            Self::CardTitle => TextStyle::Name(Arc::from("StarTrail-CardTitle")),
            Self::BodyStrong => TextStyle::Name(Arc::from("StarTrail-BodyStrong")),
            Self::Caption => TextStyle::Name(Arc::from("StarTrail-Caption")),
            Self::Badge => TextStyle::Name(Arc::from("StarTrail-Badge")),
            Self::Numeric => TextStyle::Name(Arc::from("StarTrail-Numeric")),
            Self::TabularNumeric => TextStyle::Name(Arc::from("StarTrail-TabularNumeric")),
        }
    }

    /// 使用预先采集的 `ResolvedFontFamilies` 构造 `FontId`（无 `Context` 锁，可在 `style_mut_of` 内安全调用）。
    pub fn font_id_with_families(self, families: &ResolvedFontFamilies) -> FontId {
        let spec = self.spec();
        let family = if spec.monospace {
            FontFamily::Monospace
        } else {
            families.family(spec.weight)
        };
        FontId {
            size: spec.size,
            family,
        }
    }

    /// Context 安全的 `FontId` 解析：若目标 Context 未安装命名族，安全回退到 `Proportional`/`Monospace`。
    /// 注意：不可在持有 `ctx.style_mut_of` / `ctx.fonts_mut` 写锁的闭包内调用。
    pub fn font_id(self, ctx: &egui::Context) -> FontId {
        let spec = self.spec();
        let family = if spec.monospace {
            FontFamily::Monospace
        } else {
            fonts::family_for(ctx, spec.weight)
        };
        FontId {
            size: spec.size,
            family,
        }
    }

    /// 无 Context 句柄时的 `FontId` 解析（多 Context / 无头场景建议优先使用 `font_id(ctx)`）。
    pub fn font_id_static(self) -> FontId {
        let spec = self.spec();
        let family = if spec.monospace {
            FontFamily::Monospace
        } else {
            fonts::family_static(spec.weight)
        };
        FontId {
            size: spec.size,
            family,
        }
    }

    /// 构造带精确字号、真实字重与 DPI 对齐行高的 `RichText`（不触发任何伪粗体）。
    pub fn rich_text(self, ctx: &egui::Context, text: impl Into<String>) -> RichText {
        let spec = self.spec();
        let mut rt = RichText::new(text)
            .font(self.font_id(ctx))
            .line_height(Some(self.line_height_for_ctx(ctx)));
        if spec.extra_letter_spacing != 0.0 {
            rt = rt.extra_letter_spacing(spec.extra_letter_spacing);
        }
        rt
    }

    /// Shared non-context widget helper; native contexts install the same semantic families.
    /// Titles/body retain their prescribed line height, including plain RichText labels.
    pub fn rich_text_static(self, text: impl Into<String>) -> RichText {
        RichText::new(text)
            .font(self.font_id_static())
            .line_height(Some(self.line_height()))
    }

    pub fn rich_text_colored(
        self,
        ctx: &egui::Context,
        text: impl Into<String>,
        color: Color32,
    ) -> RichText {
        self.rich_text(ctx, text).color(color)
    }

    pub fn rich_text_toned(
        self,
        ctx: &egui::Context,
        text: impl Into<String>,
        palette: &Palette,
        tone: TextTone,
    ) -> RichText {
        self.rich_text(ctx, text).color(tone.color(palette))
    }

    /// 构造结构化 `TextFormat`，供多段 `LayoutJob` 精确控制基线、行高与混排。
    pub fn text_format(self, ctx: &egui::Context, color: Color32) -> TextFormat {
        let spec = self.spec();
        TextFormat {
            font_id: self.font_id(ctx),
            extra_letter_spacing: spec.extra_letter_spacing,
            line_height: Some(self.line_height_for_ctx(ctx)),
            color,
            valign: Align::BOTTOM,
            ..TextFormat::default()
        }
    }

    pub fn text_format_toned(
        self,
        ctx: &egui::Context,
        palette: &Palette,
        tone: TextTone,
    ) -> TextFormat {
        self.text_format(ctx, tone.color(palette))
    }

    /// 构造支持多行折行与显式行高的结构化 `LayoutJob`。
    pub fn layout_job(
        self,
        ctx: &egui::Context,
        text: impl Into<String>,
        color: Color32,
        max_width: f32,
    ) -> LayoutJob {
        let mut job = LayoutJob::single_section(text.into(), self.text_format(ctx, color));
        job.wrap = TextWrapping::wrap_at_width(max_width.max(1.0));
        job
    }

    pub fn layout_job_toned(
        self,
        ctx: &egui::Context,
        text: impl Into<String>,
        palette: &Palette,
        tone: TextTone,
        max_width: f32,
    ) -> LayoutJob {
        self.layout_job(ctx, text, tone.color(palette), max_width)
    }

    /// 构造单行溢出省略（`…`）的结构化 `LayoutJob`，带真实行高与基线度量。
    pub fn elided_job(
        self,
        ctx: &egui::Context,
        text: impl Into<String>,
        color: Color32,
        max_width: f32,
    ) -> LayoutJob {
        let mut job = LayoutJob::single_section(text.into(), self.text_format(ctx, color));
        job.wrap = TextWrapping::truncate_at_width(max_width.max(1.0));
        job
    }

    pub fn elided_job_toned(
        self,
        ctx: &egui::Context,
        text: impl Into<String>,
        palette: &Palette,
        tone: TextTone,
        max_width: f32,
    ) -> LayoutJob {
        self.elided_job(ctx, text, tone.color(palette), max_width)
    }
}

/// 语义文字色调：强制使用主题冷色调深灰/浅灰体系，避免大面积纯黑文字。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextTone {
    Primary,
    Muted,
    Faint,
    Accent,
    Ok,
    Warn,
    Danger,
    OnAccent,
    OnAccentSoft,
}

impl TextTone {
    #[inline]
    pub const fn color(self, p: &Palette) -> Color32 {
        match self {
            Self::Primary => p.text,
            Self::Muted => p.muted,
            Self::Faint => p.faint,
            Self::Accent => p.accent,
            Self::Ok => p.ok,
            Self::Warn => p.warn,
            Self::Danger => p.danger,
            Self::OnAccent => p.accent_text,
            Self::OnAccentSoft => p.accent_soft_text,
        }
    }
}

/// 将逻辑行高对齐到设备像素网格，确保 1.0× / 1.25× / 1.5× / 2.0× DPI 缩放下文字垂直居中且无模糊偏移。
#[inline]
pub fn round_line_height_for_dpi(line_height: f32, pixels_per_point: f32) -> f32 {
    let ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
        pixels_per_point
    } else {
        1.0
    };
    (line_height * ppp).round() / ppp
}

/// 返回针对深色/浅色主题优化的 `epaint::TextOptions`（开启字体微调 hinting、子像素分箱与模式匹配抗锯齿传递函数）。
#[inline]
pub fn text_options_for_mode(is_dark: bool) -> TextOptions {
    TextOptions {
        color_transfer_function: if is_dark {
            FontColorTransferFunction::DARK_MODE_DEFAULT
        } else {
            FontColorTransferFunction::LIGHT_MODE_DEFAULT
        },
        font_hinting: true,
        subpixel_binning: true,
        ..TextOptions::default()
    }
}

/// 使用预先解析的字体族快照将全量 `TextToken` 写入 `egui::Style::text_styles`（无 `Context` 重入锁）。
pub fn apply_text_styles_with_families(families: &ResolvedFontFamilies, style: &mut Style) {
    for token in TextToken::ALL {
        style
            .text_styles
            .insert(token.text_style(), token.font_id_with_families(families));
    }
}

/// 将全量 `TextToken` 注册进 `egui::Style::text_styles`（仅限外部未持有 `Context` 锁时调用；
/// 若已在 `ctx.style_mut_of` 闭包内，请先调用 `ResolvedFontFamilies::for_ctx(ctx)` 再使用 `apply_text_styles_with_families`）。
pub fn apply_text_styles(ctx: &egui::Context, style: &mut Style) {
    let families = ResolvedFontFamilies::for_ctx(ctx);
    apply_text_styles_with_families(&families, style);
}

/// 向结构化 `LayoutJob` 追加一段与当前行共享基线对齐的文本（适合中英、标题+元信息混排）。
pub fn append_segment(
    job: &mut LayoutJob,
    ctx: &egui::Context,
    token: TextToken,
    text: &str,
    color: Color32,
) {
    job.append(text, 0.0, token.text_format(ctx, color));
}

/// 向结构化 `LayoutJob` 追加一段垂直居中对齐的行内小字/徽章文本。
pub fn append_centered_segment(
    job: &mut LayoutJob,
    ctx: &egui::Context,
    token: TextToken,
    text: &str,
    color: Color32,
) {
    let mut format = token.text_format(ctx, color);
    format.valign = Align::Center;
    job.append(text, 0.0, format);
}

#[inline]
fn is_cjk_ideograph(c: char) -> bool {
    matches!(
        c as u32,
        0x3400..=0x4DBF   // CJK Unified Ideographs Extension A
        | 0x4E00..=0x9FFF // CJK Unified Ideographs
        | 0xF900..=0xFAFF // CJK Compatibility Ideographs
        | 0x20000..=0x2A6DF
    )
}

#[inline]
fn is_ascii_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

/// 可选的中英文/数字混排微距辅助（参考 CLREQ / macOS `text-autospace`）：
/// 仅在汉字与紧邻 ASCII 字母/数字之间无空格时插入细空格 `U+2009`；
/// 若字符串已含空格或无需调整，则零分配返回 `Cow::Borrowed`。
/// 注意：请勿对文件路径、URL、命令行或代码片段调用此函数。
pub fn autospace_cjk_latin(text: &str) -> Cow<'_, str> {
    let mut needs_insert = false;
    let mut prev: Option<char> = None;
    for ch in text.chars() {
        if let Some(p) = prev {
            if (is_cjk_ideograph(p) && is_ascii_word_char(ch))
                || (is_ascii_word_char(p) && is_cjk_ideograph(ch))
            {
                needs_insert = true;
                break;
            }
        }
        prev = Some(ch);
    }
    if !needs_insert {
        return Cow::Borrowed(text);
    }

    let mut out = String::with_capacity(text.len() + 12);
    let mut prev: Option<char> = None;
    for ch in text.chars() {
        if let Some(p) = prev {
            if (is_cjk_ideograph(p) && is_ascii_word_char(ch))
                || (is_ascii_word_char(p) && is_cjk_ideograph(ch))
            {
                out.push(THIN_SPACE);
            }
        }
        out.push(ch);
        prev = Some(ch);
    }
    Cow::Owned(out)
}

// ----------------------------------------------------------------------------
// 便捷语义构造器（供后续 R7 全组件迁移直接替换散落 RichText::size/strong 调用）
// ----------------------------------------------------------------------------

pub fn hero_title(ctx: &egui::Context, text: impl Into<String>, p: &Palette) -> RichText {
    TextToken::HeroTitle.rich_text_toned(ctx, text, p, TextTone::Primary)
}

pub fn page_title(ctx: &egui::Context, text: impl Into<String>, p: &Palette) -> RichText {
    TextToken::PageTitle.rich_text_toned(ctx, text, p, TextTone::Primary)
}

pub fn section_title(ctx: &egui::Context, text: impl Into<String>, p: &Palette) -> RichText {
    TextToken::SectionTitle.rich_text_toned(ctx, text, p, TextTone::Primary)
}

pub fn card_title(ctx: &egui::Context, text: impl Into<String>, p: &Palette) -> RichText {
    TextToken::CardTitle.rich_text_toned(ctx, text, p, TextTone::Primary)
}

pub fn body(ctx: &egui::Context, text: impl Into<String>, p: &Palette) -> RichText {
    TextToken::Body.rich_text_toned(ctx, text, p, TextTone::Primary)
}

pub fn body_strong(ctx: &egui::Context, text: impl Into<String>, p: &Palette) -> RichText {
    TextToken::BodyStrong.rich_text_toned(ctx, text, p, TextTone::Primary)
}

pub fn aux(ctx: &egui::Context, text: impl Into<String>, p: &Palette) -> RichText {
    TextToken::Aux.rich_text_toned(ctx, text, p, TextTone::Muted)
}

pub fn caption(ctx: &egui::Context, text: impl Into<String>, p: &Palette) -> RichText {
    TextToken::Caption.rich_text_toned(ctx, text, p, TextTone::Faint)
}

pub fn button_label(ctx: &egui::Context, text: impl Into<String>, color: Color32) -> RichText {
    TextToken::Button.rich_text_colored(ctx, text, color)
}

pub fn badge_label(ctx: &egui::Context, text: impl Into<String>, color: Color32) -> RichText {
    TextToken::Badge.rich_text_colored(ctx, text, color)
}

pub fn numeric(ctx: &egui::Context, text: impl Into<String>, p: &Palette) -> RichText {
    TextToken::Numeric.rich_text_toned(ctx, text, p, TextTone::Primary)
}

pub fn tabular_numeric(ctx: &egui::Context, text: impl Into<String>, p: &Palette) -> RichText {
    TextToken::TabularNumeric.rich_text_toned(ctx, text, p, TextTone::Primary)
}

pub fn code(ctx: &egui::Context, text: impl Into<String>, p: &Palette) -> RichText {
    TextToken::Code.rich_text_toned(ctx, text, p, TextTone::Primary)
}
