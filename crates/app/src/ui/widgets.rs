//! 星轨原生统一设计系统基础控件：
//! 高层次卡片、主启动 CTA、胶囊徽章、状态芯片、分段切换、表单行、溢出菜单与模态弹窗。
//! 全部图标与装饰均由原生 egui Painter 绘制，无外部资源或重型依赖。

use super::icons::{self, Icon};
use super::theme::{self, Palette};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Frame, Id, Margin, Rect, RichText, Role, Sense,
    Shadow, Stroke, StrokeKind, TextStyle, Ui, Vec2, WidgetInfo, pos2, vec2,
};

pub fn font_id(size: f32, bold: bool) -> egui::FontId {
    egui::FontId {
        size,
        family: if bold {
            theme::fonts::bold_family()
        } else {
            egui::FontFamily::Proportional
        },
    }
}

pub fn body_text(text: impl Into<String>) -> RichText {
    RichText::new(text).size(theme::fonts::BODY_SIZE)
}

pub fn aux_text(text: impl Into<String>) -> RichText {
    RichText::new(text).size(theme::fonts::AUX_SIZE)
}

pub fn bold_text(text: impl Into<String>) -> RichText {
    RichText::new(text).family(theme::fonts::bold_family())
}

pub fn hero_title_text(text: impl Into<String>) -> RichText {
    bold_text(text).size(theme::fonts::HERO_TITLE_SIZE)
}

pub fn section_title_text(text: impl Into<String>) -> RichText {
    bold_text(text).size(theme::fonts::SECTION_TITLE_SIZE)
}

pub fn card_title_text(text: impl Into<String>) -> RichText {
    bold_text(text).size(theme::fonts::CARD_TITLE_SIZE)
}

/// 键盘焦点可见描边：与侧栏导航保持同一视觉强度，未聚焦时不绘制。
pub fn focus_stroke(p: &Palette, resp: &egui::Response) -> Stroke {
    if resp.has_focus() {
        Stroke::new(1.6, p.accent)
    } else {
        Stroke::NONE
    }
}

pub fn card_frame(p: &Palette, selected: bool) -> Frame {
    let fill = if selected {
        theme::blend(
            if p.is_dark { p.surface_elevated } else { p.surface },
            p.accent,
            if p.is_dark { 0.08 } else { 0.05 },
        )
    } else {
        p.surface
    };
    let stroke = if selected {
        Stroke::new(1.0, theme::blend(p.border_subtle, p.accent, 0.55))
    } else if p.is_dark {
        Stroke::NONE
    } else {
        Stroke::new(0.8, p.border_subtle)
    };
    let mut frame = Frame::default()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(p.radius as u8))
        .inner_margin(Margin::symmetric(14, 12));
    if !p.is_dark {
        frame = frame.shadow(Shadow {
            offset: [0, 1],
            blur: 4,
            spread: 0,
            color: Color32::from_black_alpha(if selected { 14 } else { 8 }),
        });
    }
    frame
}

pub fn panel_frame(p: &Palette) -> Frame {
    let shadow_alpha = if p.is_dark { 18 } else { 9 };
    Frame::default()
        .fill(p.surface)
        .stroke(if p.is_dark {
            Stroke::NONE
        } else {
            Stroke::new(0.8, p.border_subtle)
        })
        .corner_radius(CornerRadius::same(p.radius as u8))
        .inner_margin(Margin::symmetric(16, 14))
        .shadow(Shadow {
            offset: [0, 2],
            blur: 8,
            spread: 0,
            color: Color32::from_black_alpha(shadow_alpha),
        })
}

pub fn modal_frame(p: &Palette) -> Frame {
    Frame::default()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border_subtle))
        .corner_radius(CornerRadius::same((p.radius + 2.0).min(20.0) as u8))
        .inner_margin(Margin::symmetric(20, 18))
        .shadow(Shadow {
            offset: [0, 12],
            blur: 28,
            spread: 0,
            color: Color32::from_black_alpha(if p.is_dark { 110 } else { 42 }),
        })
}

pub fn title(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(card_title_text(text).color(p.text));
}

pub fn section_label(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(bold_text(text).size(theme::fonts::AUX_SIZE).color(p.muted));
}

pub fn muted(ui: &mut Ui, p: &Palette, text: impl Into<String>) {
    ui.label(aux_text(text).color(p.muted));
}

pub fn faint(ui: &mut Ui, p: &Palette, text: impl Into<String>) {
    ui.label(RichText::new(text.into()).size(12.0).color(p.faint));
}

/// 轻量化无边框色调胶囊徽章：柔和色调底板 + 极小状态点 + 清晰文本；
/// 一次性按真实字宽分配矩形，确保在 horizontal_wrapped 中自然换行且永不撑破窄列。
pub fn badge(ui: &mut Ui, p: &Palette, text: impl Into<String>, color: Option<Color32>) {
    let tone = color.unwrap_or(p.muted);
    let text = text.into();
    let font_id = egui::FontId::proportional(11.5);
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.clone(), font_id.clone(), tone));
    let dot_r = 2.3_f32;
    let pad_x = 7.0_f32;
    let pad_y = 2.5_f32;
    let dot_gap = 4.5_f32;
    let size = Vec2::new(
        (pad_x * 2.0 + dot_r * 2.0 + dot_gap + galley.size().x).ceil(),
        (galley.size().y + pad_y * 2.0).max(20.0).ceil(),
    );
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let fill = if color.is_some() {
        theme::blend(p.surface_alt, tone, if p.is_dark { 0.16 } else { 0.11 })
    } else {
        p.surface_alt
    };
    let fg = if color.is_some() {
        theme::readable_on(fill, tone)
    } else {
        p.muted
    };
    let radius = CornerRadius::same((p.radius * 0.65).clamp(4.0, 10.0) as u8);
    let painter = ui.painter();
    painter.rect_filled(rect, radius, fill);
    let dot_center = pos2(rect.left() + pad_x + dot_r, rect.center().y);
    painter.circle_filled(dot_center, dot_r, if color.is_some() { fg } else { p.faint });
    painter.text(
        pos2(dot_center.x + dot_r + dot_gap, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        font_id,
        fg,
    );
}

/// 现代哑光主启动 CTA 按钮（纯色实体 + 清晰图标与中文粗体标签，无廉价光泽渐变或嵌套方块），
/// 作为首页舞台的唯一视觉锚点。
pub fn launch_cta(
    ui: &mut Ui,
    p: &Palette,
    kind: Icon,
    heading: &str,
    subtitle: &str,
    danger_mode: bool,
    enabled: bool,
    width: f32,
) -> bool {
    let w = width.clamp(160.0, 296.0);
    let h = if subtitle.is_empty() { 44.0 } else { 52.0 };
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), sense);

    let base = if !enabled {
        p.surface_alt
    } else if danger_mode {
        p.danger
    } else {
        p.accent
    };
    let fill = if !enabled {
        p.surface_alt
    } else if resp.hovered() {
        if danger_mode {
            theme::blend(p.danger, Color32::WHITE, 0.12)
        } else {
            p.accent_hover
        }
    } else {
        base
    };
    let fg = if !enabled {
        p.faint
    } else if danger_mode {
        theme::readable_text_on(fill)
    } else {
        p.accent_text
    };
    let sub_fg = if !enabled {
        p.faint
    } else {
        theme::blend(fg, fill, 0.24)
    };
    let radius = CornerRadius::same(p.radius.clamp(6.0, 12.0) as u8);
    let icon_s = 16.0_f32;
    let gap = 9.0_f32;
    let pad_x = 18.0_f32;
    let text_budget = (rect.width() - pad_x * 2.0 - icon_s - gap).max(20.0);
    let head_font = egui::FontId { size: 15.0, family: theme::fonts::bold_family_for(ui.ctx()) };
    let sub_font = egui::FontId::proportional(11.5);
    let head_shown = elide_string(ui, heading, head_font.clone(), text_budget);
    let head_w = ui.fonts_mut(|f| f.layout_no_wrap(head_shown.clone(), head_font.clone(), fg).size().x);
    let sub_shown = if subtitle.is_empty() {
        String::new()
    } else {
        elide_string(ui, subtitle, sub_font.clone(), text_budget)
    };
    let sub_w = if sub_shown.is_empty() {
        0.0
    } else {
        ui.fonts_mut(|f| f.layout_no_wrap(sub_shown.clone(), sub_font.clone(), sub_fg).size().x)
    };
    let content_w = icon_s + gap + head_w.max(sub_w);
    let start_x = (rect.center().x - content_w * 0.5).max(rect.left() + pad_x);
    let icon_r = Rect::from_min_size(
        pos2(start_x, rect.center().y - icon_s * 0.5),
        vec2(icon_s, icon_s),
    );
    let text_x = icon_r.right() + gap;

    let painter = ui.painter();
    painter.rect_filled(rect, radius, fill);
    if !enabled && !p.is_dark {
        painter.rect_stroke(rect, radius, Stroke::new(0.8, p.border_subtle), StrokeKind::Inside);
    }

    icons::paint(painter, icon_r, kind, fg);

    if sub_shown.is_empty() {
        painter.text(pos2(text_x, rect.center().y), Align2::LEFT_CENTER, head_shown, head_font, fg);
    } else {
        painter.text(pos2(text_x, rect.center().y - 7.5), Align2::LEFT_CENTER, head_shown, head_font, fg);
        painter.text(pos2(text_x, rect.center().y + 9.5), Align2::LEFT_CENTER, sub_shown, sub_font, sub_fg);
    }

    let resp = if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };
    painter.rect_stroke(rect.expand(2.0), radius, focus_stroke(p, &resp), StrokeKind::Outside);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, heading.to_owned()));
    enabled && resp.clicked()
}

pub fn primary_btn(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> bool {
    let btn = egui::Button::new(bold_text(label).size(theme::fonts::BUTTON_SIZE).color(if enabled { p.accent_text } else { p.faint }))
        .fill(if enabled { p.accent } else { p.surface_alt })
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same((p.radius - 2.0).clamp(4.0, 12.0) as u8));
    ui.add_enabled(enabled, btn).clicked()
}

pub fn danger_btn(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> bool {
    let btn = egui::Button::new(bold_text(label).size(theme::fonts::BUTTON_SIZE).color(if enabled { theme::readable_text_on(p.danger) } else { p.faint }))
        .fill(if enabled { p.danger } else { p.surface_alt })
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same((p.radius - 2.0).clamp(4.0, 12.0) as u8));
    ui.add_enabled(enabled, btn).clicked()
}

pub fn ghost_btn(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> bool {
    let btn = egui::Button::new(RichText::new(label).size(theme::fonts::BUTTON_SIZE).color(if enabled { p.text } else { p.faint }))
        .fill(p.surface_alt)
        .stroke(if p.is_dark { Stroke::NONE } else { Stroke::new(0.8, p.border_subtle) })
        .corner_radius(CornerRadius::same((p.radius - 2.0).clamp(4.0, 12.0) as u8));
    ui.add_enabled(enabled, btn).clicked()
}

/// 单选胶囊按钮：选中时使用克制色调底板，避免重边框堆叠。
pub fn choice_btn(ui: &mut Ui, p: &Palette, label: &str, active: bool, enabled: bool) -> bool {
    let fg = if active {
        p.accent_soft_text
    } else if enabled {
        p.muted
    } else {
        p.faint
    };
    let text = if active {
        bold_text(label).size(theme::fonts::BUTTON_SIZE).color(fg)
    } else {
        RichText::new(label).size(theme::fonts::BUTTON_SIZE).color(fg)
    };
    let btn = egui::Button::new(text)
        .fill(if active { p.accent_soft } else { p.surface_alt })
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same((p.radius - 2.0).clamp(4.0, 12.0) as u8));
    ui.add_enabled(enabled, btn).clicked()
}

/// 分段式标签栏：无边框凹槽轨道 + 抬升选中胶囊，统一用于页面与筛选切换。
pub fn segmented_tabs<'a>(
    ui: &mut Ui,
    p: &Palette,
    items: &[(&'a str, &'a str)],
    current: &str,
) -> Option<&'a str> {
    let mut picked = None;
    let outer_r = CornerRadius::same((p.radius - 1.0).clamp(6.0, 12.0) as u8);
    Frame::default()
        .fill(p.surface_alt)
        .stroke(Stroke::NONE)
        .corner_radius(outer_r)
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                let inner_r = CornerRadius::same((p.radius - 3.0).clamp(4.0, 10.0) as u8);
                let font_id = TextStyle::Button.resolve(ui.style());
                for &(key, label) in items {
                    let active = current == key;
                    let item_font = if active {
                        egui::FontId {
                            size: font_id.size,
                            family: theme::fonts::bold_family_for(ui.ctx()),
                        }
                    } else {
                        font_id.clone()
                    };
                    let tw = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), item_font.clone(), Color32::WHITE).size().x);
                    let size = vec2((tw + 20.0).ceil(), (font_id.size + 12.0).ceil());
                    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
                    let fill = if active {
                        if p.is_dark { p.surface_elevated } else { p.surface }
                    } else if resp.hovered() {
                        theme::blend(p.surface_alt, p.surface, 0.5)
                    } else {
                        Color32::TRANSPARENT
                    };
                    let fg = if active { p.text } else if resp.hovered() { p.text } else { p.muted };
                    if fill != Color32::TRANSPARENT {
                        ui.painter().rect_filled(rect, inner_r, fill);
                    }
                    ui.painter().rect_stroke(rect.expand(1.0), inner_r, focus_stroke(p, &resp), StrokeKind::Outside);
                    ui.painter().text(rect.center(), Align2::CENTER_CENTER, label, item_font, fg);
                    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, label.to_owned()));
                    if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        picked = Some(key);
                    }
                }
            });
        });
    picked
}

/// 纯函数文本按字宽截断并追加省略号（准确支持 CJK 全角字符）。
pub fn elide_string(ui: &mut Ui, text: &str, font_id: egui::FontId, available: f32) -> String {
    if available <= 0.0 {
        return text.to_owned();
    }
    let measure = |ui: &mut Ui, s: String| -> f32 {
        ui.fonts_mut(|f| f.layout_no_wrap(s, font_id.clone(), Color32::WHITE).size().x)
    };
    if measure(ui, text.to_owned()) <= available {
        return text.to_owned();
    }
    let ell_w = measure(ui, "…".to_owned());
    let budget = (available - ell_w).max(0.0);
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        if measure(ui, chars[..mid].iter().collect::<String>()) <= budget {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let prefix: String = chars[..lo].iter().collect();
    if prefix.is_empty() { "…".to_owned() } else { format!("{prefix}…") }
}

/// 按实际字体度量截断单行文本（CJK 全角字符按真实字宽计算），避免长实例名/路径撑破布局；
/// 可点击选中，悬停显示完整原文，并向辅助技术暴露完整可访问名称。
pub fn elided_label(ui: &mut Ui, p: &Palette, text: &str, size: f32, available: f32) -> egui::Response {
    let font_id = egui::FontId {
        size,
        family: theme::fonts::bold_family_for(ui.ctx()),
    };
    let shown = elide_string(ui, text, font_id.clone(), available);
    let elided = shown != text;
    let label = egui::Label::new(RichText::new(shown).font(font_id).color(p.text))
        .sense(Sense::click());
    let resp = ui.add(label).on_hover_cursor(CursorIcon::PointingHand);
    ui.painter().rect_stroke(
        resp.rect.expand(2.0),
        CornerRadius::same(4),
        focus_stroke(p, &resp),
        StrokeKind::Outside,
    );
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, text.to_owned()));
    if elided {
        resp.on_hover_text(text.to_owned())
    } else {
        resp
    }
}

/// 对齐表单行：固定标签列宽，彻底杜绝标签与控件重叠。
pub fn form_row(ui: &mut Ui, p: &Palette, label: &str, label_w: f32, content: impl FnOnce(&mut Ui)) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (lrect, _) = ui.allocate_exact_size(vec2(label_w, 24.0), Sense::hover());
        ui.painter().text(
            pos2(lrect.left(), lrect.center().y),
            Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(12.5),
            p.muted,
        );
        content(ui);
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BannerLevel {
    Info,
    Ok,
    Warn,
    Error,
}

/// 统一提示横幅：无外框柔和底板 + 左侧纤细语义色条 + 图标与清晰正文。
pub fn banner(ui: &mut Ui, p: &Palette, level: BannerLevel, text: &str) {
    let (fill, preferred_fg, tag, icon) = match level {
        BannerLevel::Info => (p.accent_soft, p.accent, "提示", Icon::Info),
        BannerLevel::Ok => (p.ok_soft, p.ok, "完成", Icon::Check),
        BannerLevel::Warn => (p.warn_soft, p.warn, "注意", Icon::Warn),
        BannerLevel::Error => (p.danger_soft, p.danger, "错误", Icon::Error),
    };
    let fg = theme::readable_on(fill, preferred_fg);
    let r = CornerRadius::same((p.radius - 2.0).clamp(4.0, 12.0) as u8);
    let resp = Frame::default()
        .fill(fill)
        .stroke(Stroke::NONE)
        .corner_radius(r)
        .inner_margin(Margin { left: 14, right: 12, top: 8, bottom: 8 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                icons::icon(ui, icon, 14.0, fg);
                ui.label(bold_text(tag).size(12.2).color(fg));
                ui.label(RichText::new(text).size(12.2).color(p.text));
            });
        });
    let bar = Rect::from_min_max(
        pos2(resp.response.rect.left() + 2.5, resp.response.rect.top() + 5.0),
        pos2(resp.response.rect.left() + 5.5, resp.response.rect.bottom() - 5.0),
    );
    ui.painter().rect_filled(bar, CornerRadius::same(2), fg);
}

/// 带右侧操作按钮的统一提示横幅：文本与动作同框融合，避免按钮孤立换行；窄宽自动换入下行。
#[allow(dead_code)]
pub fn action_banner(
    ui: &mut Ui,
    p: &Palette,
    level: BannerLevel,
    text: &str,
    action_label: &str,
) -> bool {
    let (fill, preferred_fg, tag, icon) = match level {
        BannerLevel::Info => (p.accent_soft, p.accent, "提示", Icon::Info),
        BannerLevel::Ok => (p.ok_soft, p.ok, "完成", Icon::Check),
        BannerLevel::Warn => (p.warn_soft, p.warn, "注意", Icon::Warn),
        BannerLevel::Error => (p.danger_soft, p.danger, "错误", Icon::Error),
    };
    let fg = theme::readable_on(fill, preferred_fg);
    let r = CornerRadius::same((p.radius - 2.0).clamp(4.0, 12.0) as u8);
    let mut clicked = false;
    let resp = Frame::default()
        .fill(fill)
        .stroke(Stroke::NONE)
        .corner_radius(r)
        .inner_margin(Margin { left: 14, right: 12, top: 8, bottom: 8 })
        .show(ui, |ui| {
            let avail = ui.available_width();
            ui.set_width(avail);
            let stacked = avail < 520.0;
            if stacked {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    icons::icon(ui, icon, 14.0, fg);
                    ui.label(bold_text(tag).size(12.2).color(fg));
                    ui.label(RichText::new(text).size(12.2).color(p.text));
                });
                ui.add_space(6.0);
                if ghost_btn(ui, p, action_label, true) {
                    clicked = true;
                }
            } else {
                ui.horizontal(|ui| {
                    let btn_reserve = 112.0_f32;
                    let text_w = (avail - btn_reserve - 10.0).max(120.0);
                    ui.allocate_ui_with_layout(
                        vec2(text_w, 0.0),
                        egui::Layout::top_down(egui::Align::LEFT),
                        |ui| {
                            ui.set_width(text_w);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                icons::icon(ui, icon, 14.0, fg);
                                ui.label(bold_text(tag).size(12.2).color(fg));
                                ui.label(RichText::new(text).size(12.2).color(p.text));
                            });
                        },
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ghost_btn(ui, p, action_label, true) {
                            clicked = true;
                        }
                    });
                });
            }
        });
    let bar = Rect::from_min_max(
        pos2(resp.response.rect.left() + 2.5, resp.response.rect.top() + 5.0),
        pos2(resp.response.rect.left() + 5.5, resp.response.rect.bottom() - 5.0),
    );
    ui.painter().rect_filled(bar, CornerRadius::same(2), fg);
    clicked
}

pub fn empty_state(ui: &mut Ui, p: &Palette, icon: Icon, head: &str, hint: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space(18.0);
        let (badge, _) = ui.allocate_exact_size(vec2(44.0, 44.0), Sense::hover());
        let br = CornerRadius::same(12);
        ui.painter().rect_filled(badge, br, p.surface_alt);
        icons::paint(ui.painter(), badge.shrink(11.0), icon, p.muted);
        ui.add_space(8.0);
        ui.label(card_title_text(head).color(p.text));
        ui.add_space(3.0);
        if !hint.is_empty() {
            ui.label(aux_text(hint).color(p.muted));
        }
        ui.add_space(16.0);
    });
}

/// 状态芯片：无边框轻量化色调胶囊，单次分配并直接绘制「左图标 + 右文本」。
pub fn chip(ui: &mut Ui, p: &Palette, ok: bool, label: &str) {
    let fill = if ok { p.ok_soft } else { p.warn_soft };
    let tone = if ok { p.ok } else { p.warn };
    let fg = theme::readable_on(fill, tone);
    let font_id = egui::FontId::proportional(11.8);
    let tw = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), font_id.clone(), fg).size().x);
    let icon_s = 11.0_f32;
    let pad_x = 9.0_f32;
    let gap = 5.0_f32;
    let size = vec2((pad_x * 2.0 + icon_s + gap + tw).ceil(), 24.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let radius = CornerRadius::same((p.radius * 0.7).clamp(4.0, 12.0) as u8);
    let painter = ui.painter();
    painter.rect_filled(rect, radius, fill);
    let ir = Rect::from_min_size(
        pos2(rect.left() + pad_x, rect.center().y - icon_s * 0.5),
        vec2(icon_s, icon_s),
    );
    icons::paint(painter, ir, if ok { Icon::Check } else { Icon::Warn }, fg);
    painter.text(
        pos2(ir.right() + gap, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font_id,
        fg,
    );
}

/// 统一分区卡片：以留白替代硬分割线，保持轻量化编辑式阅读节奏。
pub fn section_panel(
    ui: &mut Ui,
    p: &Palette,
    title_text: &str,
    body: impl FnOnce(&mut Ui),
) {
    panel_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        title(ui, p, title_text);
        ui.add_space(10.0);
        body(ui);
    });
}

/// 无外层大边框的分区：用于首页实例陈列库，让留白与卡片色调层次说话。
pub fn section_plain<T>(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    title_text: &str,
    state: &mut T,
    right: impl FnOnce(&mut T, &mut Ui),
    body: impl FnOnce(&mut T, &mut Ui),
) {
    Frame::default().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            icons::icon(ui, icon, 15.0, p.muted);
            ui.add_space(4.0);
            title(ui, p, title_text);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| right(state, ui));
        });
        ui.add_space(12.0);
        body(state, ui);
    });
}

/// 带图标与右侧动作栏的分区卡片：无嵌套图标框与硬分割线，通过 `state` 顺序透传给右栏与正文。
pub fn section_card<T>(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    title_text: &str,
    state: &mut T,
    right: impl FnOnce(&mut T, &mut Ui),
    body: impl FnOnce(&mut T, &mut Ui),
) {
    panel_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            icons::icon(ui, icon, 15.0, p.muted);
            ui.add_space(4.0);
            title(ui, p, title_text);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| right(state, ui));
        });
        ui.add_space(12.0);
        body(state, ui);
    });
}

/// 极细水平分割线。
pub fn hairline(ui: &mut Ui, p: &Palette) {
    let w = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
    ui.painter().line_segment(
        [pos2(rect.left(), rect.center().y), pos2(rect.right(), rect.center().y)],
        Stroke::new(1.0, p.border_subtle),
    );
}

/// 统一页面头部：克制标题与副标题，以留白代替横贯整屏的后台分割线。
pub fn page_header(
    ui: &mut Ui,
    p: &Palette,
    title_text: &str,
    subtitle: &str,
    right: impl FnOnce(&mut Ui),
) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(section_title_text(title_text).color(p.text));
            if !subtitle.is_empty() {
                ui.add_space(2.0);
                ui.label(aux_text(subtitle).color(p.muted));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| right(ui));
    });
    ui.add_space(12.0);
}

/// 溢出菜单项定义。
pub struct MenuAction<'a> {
    pub id: &'a str,
    pub icon: Icon,
    pub label: &'a str,
    pub danger: bool,
    pub enabled: bool,
}

const OVERFLOW_STATE_KEY: &str = "startrail-overflow-open";

/// 程序化打开指定溢出菜单（例如在整张实例卡片上右键触发同一个上下文菜单）。
#[allow(deprecated)]
pub fn open_overflow_menu(ctx: &egui::Context, menu_salt: &str) {
    ctx.memory_mut(|m| {
        m.data.insert_temp::<Option<Id>>(Id::new(OVERFLOW_STATE_KEY), Some(Id::new(menu_salt)));
    });
}

/// 查询指定溢出菜单当前是否处于展开状态。
#[allow(deprecated)]
pub fn is_overflow_menu_open(ctx: &egui::Context, menu_salt: &str) -> bool {
    ctx.memory(|m| {
        m.data.get_temp::<Option<Id>>(Id::new(OVERFLOW_STATE_KEY)).flatten()
            == Some(Id::new(menu_salt))
    })
}

/// 原生主题化溢出菜单（用于实例卡片/Hero 的次要操作：编辑、克隆、目录、删除等）。
/// 点击触发按钮打开浮动菜单，点击菜单项、Esc 或点击外部自动关闭；返回被点击项的 `id`。
pub fn overflow_menu<'a>(
    ui: &mut Ui,
    p: &Palette,
    menu_salt: &str,
    button_label: &str,
    items: &[MenuAction<'a>],
) -> Option<&'a str> {
    let accessible = if button_label.is_empty() { "更多操作" } else { button_label };
    overflow_menu_accessible(ui, p, menu_salt, button_label, accessible, items)
}

/// 同 [`overflow_menu`]，但允许为多个同图标触发按钮提供可区分的无障碍名称（如附带实例名）。
#[allow(deprecated)]
pub fn overflow_menu_accessible<'a>(
    ui: &mut Ui,
    p: &Palette,
    menu_salt: &str,
    button_label: &str,
    accessible_label: &str,
    items: &[MenuAction<'a>],
) -> Option<&'a str> {
    let state_id = Id::new(OVERFLOW_STATE_KEY);
    let this_id = Id::new(menu_salt);
    let ctx = ui.ctx().clone();
    let is_open = ctx.memory(|m| m.data.get_temp::<Option<Id>>(state_id).flatten() == Some(this_id));

    let label = button_label;
    let icon_size = 14.5_f32;
    let pad = vec2(if label.is_empty() { 6.5 } else { 8.0 }, 5.0);
    let font_id = egui::FontId::proportional(theme::fonts::BUTTON_SIZE - 0.5);
    let text_w = if label.is_empty() {
        0.0
    } else {
        ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), font_id.clone(), Color32::WHITE).size().x) + 5.0
    };
    let size = vec2(
        (icon_size + text_w + pad.x * 2.0).ceil(),
        (icon_size.max(font_id.size) + pad.y * 2.0).max(28.0).ceil(),
    );
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let fill = if is_open {
        p.accent_soft
    } else if resp.hovered() {
        p.surface_alt
    } else {
        Color32::TRANSPARENT
    };
    let fg = if is_open {
        p.accent_soft_text
    } else if resp.hovered() {
        p.text
    } else {
        p.muted
    };
    let radius = CornerRadius::same((p.radius - 2.0).clamp(4.0, 10.0) as u8);
    if fill != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, radius, fill);
    }
    ui.painter().rect_stroke(rect.expand(1.0), radius, focus_stroke(p, &resp), StrokeKind::Outside);
    let ir = Rect::from_min_size(
        pos2(rect.left() + pad.x, rect.center().y - icon_size * 0.5),
        vec2(icon_size, icon_size),
    );
    icons::paint(ui.painter(), ir, Icon::MoreDots, fg);
    if !label.is_empty() {
        ui.painter().text(pos2(ir.right() + 5.0, rect.center().y), Align2::LEFT_CENTER, label, font_id, fg);
    }
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, accessible_label.to_owned()));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    if resp.clicked() {
        ctx.memory_mut(|m| {
            if is_open {
                m.data.insert_temp::<Option<Id>>(state_id, None);
            } else {
                m.data.insert_temp::<Option<Id>>(state_id, Some(this_id));
            }
        });
        return None;
    }

    if !is_open {
        return None;
    }

    let screen = ctx.content_rect();
    let menu_w = 160.0_f32;
    let est_h = (items.len() as f32 * 31.0 + 16.0).max(48.0);
    let x = (rect.right() - menu_w).clamp(screen.left() + 8.0, (screen.right() - menu_w - 8.0).max(screen.left() + 8.0));
    let y = if rect.bottom() + 4.0 + est_h <= screen.bottom() - 8.0 {
        rect.bottom() + 4.0
    } else {
        (rect.top() - est_h - 4.0).max(screen.top() + 8.0)
    };

    let mut chosen: Option<&'a str> = None;
    let mut first_enabled: Option<Id> = None;
    let area_resp = egui::Area::new(this_id.with("popup"))
        .fixed_pos(pos2(x, y))
        .order(egui::Order::Foreground)
        .show(&ctx, |ui| {
            Frame::default()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.border_subtle))
                .corner_radius(CornerRadius::same(p.radius.clamp(6.0, 12.0) as u8))
                .inner_margin(Margin::same(6))
                .shadow(Shadow {
                    offset: [0, 8],
                    blur: 22,
                    spread: 0,
                    color: Color32::from_black_alpha(if p.is_dark { 105 } else { 36 }),
                })
                .show(ui, |ui| {
                    ui.set_width(menu_w - 12.0);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for item in items {
                        let (r, b) = ui.allocate_exact_size(
                            vec2(ui.available_width(), 29.0),
                            if item.enabled { Sense::click() } else { Sense::hover() },
                        );
                        let row_fill = if !item.enabled {
                            Color32::TRANSPARENT
                        } else if b.hovered() {
                            if item.danger { p.danger_soft } else { p.accent_soft }
                        } else {
                            Color32::TRANSPARENT
                        };
                        let row_fg = if !item.enabled {
                            p.faint
                        } else if item.danger {
                            theme::readable_on(if b.hovered() { p.danger_soft } else { p.surface }, p.danger)
                        } else if b.hovered() {
                            p.accent_soft_text
                        } else {
                            p.text
                        };
                        ui.painter().rect_filled(r, CornerRadius::same(5), row_fill);
                        ui.painter().rect_stroke(r, CornerRadius::same(5), focus_stroke(p, &b), StrokeKind::Inside);
                        if item.enabled && first_enabled.is_none() {
                            first_enabled = Some(b.id);
                        }
                        let ir = Rect::from_min_size(pos2(r.left() + 8.0, r.center().y - 7.0), vec2(14.0, 14.0));
                        icons::paint(ui.painter(), ir, item.icon, row_fg);
                        ui.painter().text(
                            pos2(ir.right() + 8.0, r.center().y),
                            Align2::LEFT_CENTER,
                            item.label,
                            egui::FontId::proportional(12.5),
                            row_fg,
                        );
                        b.widget_info(|| WidgetInfo::labeled(Role::Button, item.enabled, item.label.to_owned()));
                        if item.enabled && b.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                            chosen = Some(item.id);
                        }
                    }
                });
        });

    if resp.has_focus()
        && !first_enabled.is_some_and(|id| ctx.memory(|m| m.has_focus(id)))
    {
        if let Some(id) = first_enabled {
            ctx.memory_mut(|m| m.request_focus(id));
        }
    }

    let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let clicked_outside = ctx.input(|i| {
        i.pointer.any_pressed()
            && i.pointer.interact_pos().is_some_and(|pos| {
                !area_resp.response.rect.contains(pos) && !rect.contains(pos)
            })
    });
    if chosen.is_some() || esc || clicked_outside {
        ctx.memory_mut(|m| m.data.insert_temp::<Option<Id>>(state_id, None));
    }
    if esc && chosen.is_none() {
        resp.request_focus();
    }
    chosen
}

/// 居中模态窗：返回是否应关闭弹窗（标题栏关闭按钮、Esc 或内容区确认）。
pub fn modal_window(
    ctx: &egui::Context,
    p: &Palette,
    id: &str,
    heading: &str,
    body: impl FnOnce(&mut Ui, &Palette, &mut bool),
) -> bool {
    let max_body_h = (ctx.content_rect().height() - 124.0).max(180.0);
    let mut body = Some(body);
    modal_window_core(ctx, p, id, heading, max_body_h, |ui, p, close, actions| {
        if !actions {
            body.take().expect("modal body drawn once")(ui, p, close);
        }
    })
}

/// 同 [`modal_window`]，但把操作区固定在滚动正文之外，矮窗口下仍始终可见；
/// 回调的 `actions` 参数区分正文阶段与固定操作区阶段。
pub fn modal_window_with_actions(
    ctx: &egui::Context,
    p: &Palette,
    id: &str,
    heading: &str,
    draw: impl FnMut(&mut Ui, &Palette, &mut bool, bool),
) -> bool {
    let max_body_h = (ctx.content_rect().height() - 210.0).max(140.0);
    modal_window_core(ctx, p, id, heading, max_body_h, draw)
}

#[allow(deprecated)]
fn modal_window_core(
    ctx: &egui::Context,
    p: &Palette,
    id: &str,
    heading: &str,
    max_body_h: f32,
    mut draw: impl FnMut(&mut Ui, &Palette, &mut bool, bool),
) -> bool {
    let mut closed = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    egui::Modal::new(Id::new(id)).show(ctx, |ui| {
        modal_frame(p).show(ui, |ui| {
            let screen = ctx.content_rect();
            let max_w = (screen.width() - 64.0).clamp(300.0, 620.0);
            ui.set_max_width(max_w);
            ui.horizontal(|ui| {
                title(ui, p, heading);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icons::button(ui, Icon::Close, "关闭", p, false, true) {
                        closed = true;
                    }
                });
            });
            ui.add_space(4.0);
            hairline(ui, p);
            ui.add_space(8.0);
            egui::ScrollArea::vertical()
                .id_salt(format!("{id}-body-scroll"))
                .max_height(max_body_h)
                .show(ui, |ui| {
                    draw(ui, p, &mut closed, false);
                });
            draw(ui, p, &mut closed, true);
        });
    });
    closed
}

#[allow(deprecated)]
pub fn toast_area(ctx: &egui::Context, p: &Palette, toasts: &[(BannerLevel, String)]) {
    if toasts.is_empty() {
        return;
    }
    egui::Area::new(Id::new("startrail-toasts"))
        .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-16.0, -16.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            ui.set_max_width(380.0);
            for (level, text) in toasts.iter().rev().take(4).rev() {
                banner(ui, p, *level, text);
                ui.add_space(4.0);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use egui::{FontId, Pos2, RawInput, Rect, Shape};
    use startrail_core::model::{AppearanceSettings, ThemeMode};

    fn test_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        theme::install_system_font(&ctx);
        ctx
    }

    #[test]
    fn elided_label_measures_cjk_and_is_clickable() {
        let ctx = test_ctx();
        let name = "超长实例名称测试-Minecraft 1.21.4 Fabric 整合包与自定义模组集合路径验证";
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(180.0, 400.0));
        let p = theme::for_mode(ThemeMode::Dark);
        let mut clicked = false;
        let mut out = ctx.run_ui(
            RawInput { screen_rect: Some(rect), ..Default::default() },
            |ui| {
                let resp = elided_label(ui, &p, name, 14.0, 160.0);
                clicked = resp.clicked();
            },
        );
        out.textures_delta.clear();
        assert!(!clicked);
        let texts: Vec<String> = out.shapes.iter().filter_map(|cs| match &cs.shape {
            Shape::Text(t) => Some(t.galley.job.text.clone()),
            _ => None,
        }).collect();
        assert_eq!(texts.len(), 1);
        let shown = &texts[0];
        assert!(shown.ends_with('…'), "long CJK name must be elided: {shown}");
        assert!(name.starts_with(shown.trim_end_matches('…')));
        let w = ctx.fonts_mut(|f| f.layout_no_wrap(shown.clone(), FontId::proportional(14.0), Color32::WHITE).size().x);
        assert!(w <= 160.5, "elided text width {w} exceeds 160");

        let mut short = ctx.run_ui(
            RawInput { screen_rect: Some(rect), ..Default::default() },
            |ui| { elided_label(ui, &p, " instance ", 14.0, 160.0); },
        );
        short.textures_delta.clear();
        assert!(short.shapes.iter().any(|cs| matches!(&cs.shape, Shape::Text(t) if t.galley.job.text == " instance ")));

        let center = egui::pos2(30.0, 9.0);
        let mut input = RawInput { screen_rect: Some(rect), ..Default::default() };
        input.events.push(egui::Event::PointerMoved(center));
        let mut warmup = ctx.run_ui(input.clone(), |ui| { elided_label(ui, &p, name, 14.0, 160.0); });
        warmup.textures_delta.clear();
        input.events.push(egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        });
        input.events.push(egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        });
        let mut out = ctx.run_ui(input, |ui| { elided_label(ui, &p, name, 14.0, 160.0); });
        out.textures_delta.clear();
        assert!(out.platform_output.events.iter().any(|e| matches!(e, egui::output::OutputEvent::Clicked(info) if info.label.as_deref() == Some(name))),
            "clicking elided label should emit accessible clicked event with full name");
    }

    #[test]
    fn elided_label_is_context_safe_when_bold_family_is_absent() {
        let p = theme::for_mode(ThemeMode::Light);
        let bare = egui::Context::default();
        assert_eq!(theme::fonts::bold_family_for(&bare), egui::FontFamily::Proportional);
        let mut out = bare.run_ui(egui::RawInput::default(), |ui| {
            let resp = elided_label(ui, &p, "超长实例名称测试-Minecraft 1.21.4 Fabric", 16.0, 90.0);
            assert!(resp.rect.is_positive());
        });
        out.textures_delta.clear();
    }

    #[test]
    fn banner_and_choice_semantic_colors_keep_contrast() {
        let mut a = AppearanceSettings::default();
        for hex in ["#000000", "#ffffff", "#808080"] {
            a.accent = Some(hex.into());
            for mode in [ThemeMode::Dark, ThemeMode::Light] {
                let p = theme::palette_for(mode, &a);
                let active = theme::readable_on(p.accent_soft, p.accent_soft_text);
                assert!(theme::contrast_ratio(active, p.accent_soft) >= 4.5);
                let ok = theme::readable_on(p.ok_soft, p.ok);
                assert!(theme::contrast_ratio(ok, p.ok_soft) >= 4.5);
                let warn = theme::readable_on(p.warn_soft, p.warn);
                assert!(theme::contrast_ratio(warn, p.warn_soft) >= 4.5);
                let err = theme::readable_on(p.danger_soft, p.danger);
                assert!(theme::contrast_ratio(err, p.danger_soft) >= 4.5);
            }
        }
    }

    #[test]
    fn launch_cta_and_overflow_menu_render_cleanly() {
        let ctx = test_ctx();
        let p = theme::for_mode(ThemeMode::Dark);
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0));
        let mut out = ctx.run_ui(RawInput { screen_rect: Some(rect), ..Default::default() }, |ui| {
            let _ = launch_cta(ui, &p, Icon::Play, "启动游戏", "MC 1.21.4 · Fabric", false, true, 224.0);
            let _ = overflow_menu(ui, &p, "test-menu", "更多", &[
                MenuAction { id: "edit", icon: Icon::Edit, label: "编辑实例", danger: false, enabled: true },
                MenuAction { id: "del", icon: Icon::Trash, label: "删除实例", danger: true, enabled: true },
            ]);
        });
        out.textures_delta.clear();
        assert!(out.shapes.iter().any(|cs| matches!(&cs.shape, Shape::Text(t) if t.galley.job.text == "启动游戏")));
    }

    #[test]
    fn keyboard_focus_draws_visible_ring_on_custom_controls() {
        let ctx = test_ctx();
        let p = theme::for_mode(ThemeMode::Dark);
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0));
        let items = [
            MenuAction { id: "edit", icon: Icon::Edit, label: "编辑实例", danger: false, enabled: true },
        ];
        let mut draw = |ui: &mut Ui| {
            let _ = launch_cta(ui, &p, Icon::Play, "启动游戏", "", false, true, 224.0);
            let _ = overflow_menu_accessible(ui, &p, "focus-test-menu", "更多", "实例 A 更多操作", &items);
        };
        let focus_rings = |shapes: &[egui::epaint::ClippedShape]| {
            shapes.iter().filter(|cs| matches!(
                &cs.shape,
                Shape::Rect(r) if r.stroke.color == p.accent && (r.stroke.width - 1.6).abs() < 0.01
            )).map(|cs| match &cs.shape {
                Shape::Rect(r) => r.rect,
                _ => Rect::NOTHING,
            }).collect::<Vec<_>>()
        };
        let mut input = RawInput {
            screen_rect: Some(rect),
            focused: true,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input.clone(), &mut draw);
        out.textures_delta.clear();
        assert!(focus_rings(&out.shapes).is_empty(), "未聚焦时不应绘制焦点环");

        let tab = || egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        input.events.push(tab());
        let mut out = ctx.run_ui(input.clone(), &mut draw);
        out.textures_delta.clear();
        let cta_ring = focus_rings(&out.shapes);
        assert_eq!(cta_ring.len(), 1, "Tab 聚焦主操作后应绘制唯一焦点环");

        input.events.clear();
        input.events.push(tab());
        let mut out = ctx.run_ui(input, &mut draw);
        out.textures_delta.clear();
        let menu_ring = focus_rings(&out.shapes);
        assert_eq!(menu_ring.len(), 1, "Tab 移至溢出菜单按钮后焦点环应随之移动");
        assert_ne!(cta_ring[0], menu_ring[0], "焦点环应跟随实际焦点位置");
    }

    #[test]
    fn overflow_menu_keyboard_entry_and_distinct_accessible_names() {
        let ctx = test_ctx();
        let p = theme::for_mode(ThemeMode::Dark);
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0));
        let items = [
            MenuAction { id: "edit", icon: Icon::Edit, label: "编辑实例", danger: false, enabled: true },
            MenuAction { id: "delete", icon: Icon::Trash, label: "删除实例", danger: true, enabled: true },
        ];
        let chosen = std::cell::Cell::new(None);
        let mut draw = |ui: &mut Ui| {
            chosen.set(overflow_menu_accessible(ui, &p, "inst-card-menu-A", "", "实例 A 更多操作", &items));
        };
        let key = |k| egui::Event::Key {
            key: k,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let mut input = RawInput {
            screen_rect: Some(rect),
            focused: true,
            ..Default::default()
        };
        input.events.push(key(egui::Key::Tab));
        let mut out = ctx.run_ui(input.clone(), &mut draw);
        out.textures_delta.clear();

        input.events.clear();
        input.events.push(key(egui::Key::Enter));
        let mut out = ctx.run_ui(input.clone(), &mut draw);
        out.textures_delta.clear();
        assert!(out.platform_output.events.iter().any(|e| matches!(
            e,
            egui::output::OutputEvent::Clicked(info) if info.label.as_deref() == Some("实例 A 更多操作")
        )), "溢出菜单触发按钮应暴露可区分的无障碍名称");

        input.events.clear();
        chosen.set(None);
        let mut out = ctx.run_ui(input.clone(), &mut draw);
        out.textures_delta.clear();
        assert_eq!(chosen.get(), None);
        assert!(ctx.memory(|m| m.focused()).is_some(), "打开菜单后应将键盘焦点移至首个可用菜单项");

        input.events.push(key(egui::Key::Enter));
        chosen.set(None);
        let mut out = ctx.run_ui(input, &mut draw);
        out.textures_delta.clear();
        assert_eq!(chosen.get(), Some("edit"), "打开菜单后应将键盘焦点移至首个可用菜单项");
        assert!(out.platform_output.events.iter().any(|e| matches!(
            e,
            egui::output::OutputEvent::Clicked(info) if info.label.as_deref() == Some("编辑实例")
        )), "Enter 应激活已聚焦的菜单项");
    }

    #[test]
    fn typography_helpers_use_body_size_and_real_bold_family() {
        let ctx = test_ctx();
        let p = theme::for_mode(ThemeMode::Light);
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(600.0, 400.0));
        let mut out = ctx.run_ui(RawInput { screen_rect: Some(rect), ..Default::default() }, |ui| {
            ui.label(body_text("正文内容").color(p.text));
            ui.label(aux_text("辅助说明").color(p.muted));
            ui.label(hero_title_text("铸星协议 · 测试实例").color(p.text));
            ui.label(section_title_text("当前选中实例").color(p.text));
            ui.label(card_title_text("实例卡片").color(p.text));
        });
        out.textures_delta.clear();
        let mut found = 0;
        for cs in &out.shapes {
            if let Shape::Text(t) = &cs.shape {
                let first = t.galley.job.sections.first().unwrap();
                match t.galley.job.text.as_str() {
                    "正文内容" => {
                        assert_eq!(first.format.font_id.size, theme::fonts::BODY_SIZE);
                        assert_eq!(first.format.font_id.family, egui::FontFamily::Proportional);
                        found += 1;
                    }
                    "辅助说明" => {
                        assert_eq!(first.format.font_id.size, theme::fonts::AUX_SIZE);
                        found += 1;
                    }
                    "铸星协议 · 测试实例" => {
                        assert_eq!(first.format.font_id.size, theme::fonts::HERO_TITLE_SIZE);
                        assert_eq!(first.format.font_id.family, theme::fonts::bold_family());
                        found += 1;
                    }
                    "当前选中实例" => {
                        assert_eq!(first.format.font_id.size, theme::fonts::SECTION_TITLE_SIZE);
                        assert_eq!(first.format.font_id.family, theme::fonts::bold_family());
                        found += 1;
                    }
                    "实例卡片" => {
                        assert_eq!(first.format.font_id.size, theme::fonts::CARD_TITLE_SIZE);
                        assert_eq!(first.format.font_id.family, theme::fonts::bold_family());
                        found += 1;
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(found, 5);
        let bold_id = font_id(theme::fonts::CARD_TITLE_SIZE, true);
        assert_eq!(bold_id.family, theme::fonts::bold_family());
        assert_eq!(font_id(theme::fonts::BODY_SIZE, false).family, egui::FontFamily::Proportional);
    }
}
