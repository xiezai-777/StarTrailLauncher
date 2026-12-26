//! 星轨原生统一设计系统基础控件：
//! 4px 栅格容器、主启动 CTA、统一按钮族、分段切换、开关、滑块、下拉选择器、
//! 胶囊徽章、状态芯片、表单行、溢出菜单与模态弹窗。
//! 全部图标与装饰均由原生 egui Painter 绘制，无外部资源或重型依赖。

use super::icons::{self, Icon};
use super::theme::{self, Palette};
use super::theme::typography::TextToken;
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Frame, Id, Margin, Rect, RichText, Role, Sense,
    Shadow, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, pos2, vec2,
};

/// StarTrail's quiet orbit: a static star marker with a short, moving tail only
/// while work is active. The entire ornament stays within the supplied rectangle.
pub fn startrail_progress(ui: &mut Ui, p: &Palette, progress: f32, active: bool, tone: Color32) {
    let pct = if progress.is_finite() { progress.clamp(0.0, 1.0) } else { 0.0 };
    let width = ui.available_width().max(1.0);
    let (r, response) = ui.allocate_exact_size(vec2(width, 18.0), Sense::hover());
    let ppp = ui.ctx().pixels_per_point();
    let bar = Rect::from_min_max(
        pos2(r.left(), theme::snap_to_pixel(r.center().y - 2.0, ppp)),
        pos2((r.right() - 45.0).max(r.left()), theme::snap_to_pixel(r.center().y + 2.0, ppp)),
    );
    let painter = ui.painter().with_clip_rect(r);
    painter.rect_filled(bar, CornerRadius::same(2), p.surface_alt);
    if bar.width() > 0.5 && pct > 0.0 {
        let filled = Rect::from_min_size(bar.min, vec2(bar.width() * pct, bar.height()));
        painter.rect_filled(filled, CornerRadius::same(2), tone);
        if filled.width() > 9.0 && pct < 1.0 {
            let x = filled.right() - 2.0;
            let y = bar.center().y;
            let star = theme::readable_text_on(tone);
            painter.line_segment([pos2(x - 5.0, y), pos2(x - 2.0, y)], Stroke::new(1.0, star));
            painter.line_segment([pos2(x, y - 1.5), pos2(x, y + 1.5)], Stroke::new(1.0, star));
        }
    }
    if active && pct < 1.0 && ui.style().animation_time > 0.0 && bar.width() > 8.0 {
        let phase = (ui.ctx().input(|i| i.time) as f32 / 1.4).rem_euclid(1.0);
        let x = bar.left() + phase * bar.width();
        let tail = (x - 12.0).max(bar.left());
        let shine = theme::blend(tone, p.surface, 0.5);
        painter.line_segment([pos2(tail, bar.center().y), pos2(x, bar.center().y)], Stroke::new(1.0, shine));
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    }
    painter.text(pos2(r.right(), r.center().y), Align2::RIGHT_CENTER,
        format!("{:.0}%", pct * 100.0), TextToken::TabularNumeric.font_id(ui.ctx()), p.muted);
    response.widget_info(|| WidgetInfo::labeled(Role::ProgressIndicator, true, format!("{:.0}%", pct * 100.0)));
}

/// A small orbiting star used instead of the generic loading-wheel spinner.
/// Reduced-motion mode shows the same brand mark without rotation.
pub fn startrail_loading(ui: &mut Ui, p: &Palette) {
    let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
    let painter = ui.painter().with_clip_rect(r);
    let c = r.center();
    let motion = ui.style().animation_time > 0.0;
    let phase = if motion { (ui.ctx().input(|i| i.time) as f32 * 2.4).rem_euclid(std::f32::consts::TAU) } else { -0.6 };
    let points: Vec<_> = (0..=18).map(|i| {
        let a = phase - 1.55 + (i as f32 / 18.0) * 1.55;
        pos2(c.x + 8.0 * a.cos(), c.y + 5.2 * a.sin())
    }).collect();
    painter.add(egui::Shape::line(points, Stroke::new(1.15, p.accent)));
    let q = pos2(c.x + 8.0 * phase.cos(), c.y + 5.2 * phase.sin());
    painter.line_segment([q - vec2(2.3, 0.0), q + vec2(2.3, 0.0)], Stroke::new(1.35, p.accent));
    painter.line_segment([q - vec2(0.0, 2.3), q + vec2(0.0, 2.3)], Stroke::new(1.35, p.accent));
    if motion { ui.ctx().request_repaint_after(std::time::Duration::from_millis(33)); }
}

pub fn font_id(size: f32, bold: bool) -> egui::FontId {
    TextToken::for_legacy_size(size, bold).font_id_static()
}

pub fn body_text(text: impl Into<String>) -> RichText { TextToken::Body.rich_text_static(text) }
pub fn aux_text(text: impl Into<String>) -> RichText { TextToken::Aux.rich_text_static(text) }
pub fn bold_text(text: impl Into<String>) -> RichText { TextToken::BodyStrong.rich_text_static(text) }
pub fn hero_title_text(text: impl Into<String>) -> RichText { TextToken::HeroTitle.rich_text_static(text) }
pub fn section_title_text(text: impl Into<String>) -> RichText { TextToken::SectionTitle.rich_text_static(text) }
pub fn card_title_text(text: impl Into<String>) -> RichText { TextToken::CardTitle.rich_text_static(text) }

/// 键盘焦点可见描边：与侧栏导航保持同一视觉强度，未聚焦时不绘制。
pub fn focus_stroke(p: &Palette, resp: &egui::Response) -> Stroke {
    if resp.has_focus() {
        Stroke::new(1.6, p.accent)
    } else {
        Stroke::NONE
    }
}

/// 在控件外缘按 DPI 对齐绘制无障碍键盘焦点环。
#[allow(dead_code)]
pub fn paint_focus_ring(
    ui: &Ui,
    rect: Rect,
    radius: CornerRadius,
    p: &Palette,
    resp: &egui::Response,
) {
    paint_focus_ring_with_offset(ui, rect, radius, 2.0, p, resp);
}

fn paint_focus_ring_with_offset(
    ui: &Ui,
    rect: Rect,
    radius: CornerRadius,
    offset: f32,
    p: &Palette,
    resp: &egui::Response,
) {
    if !resp.has_focus() {
        return;
    }
    let ppp = ui.ctx().pixels_per_point();
    let pad = theme::snap_to_pixel(offset, ppp);
    ui.painter().rect_stroke(
        rect.expand(pad),
        radius,
        focus_stroke(p, resp),
        StrokeKind::Outside,
    );
}

/// 统一交互控件视觉语义变体。
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonVariant {
    Primary,
    Secondary,
    Subtle,
    Danger,
    Choice,
}

/// 统一交互控件高度尺度（严格对齐 4px 栅格：28 / 32 / 36px）。
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlSize {
    Sm,
    Md,
    Lg,
}

#[allow(dead_code)]
impl ControlSize {
    pub fn height(self) -> f32 {
        match self {
            Self::Sm => theme::CONTROL_HEIGHT_SM,
            Self::Md => theme::CONTROL_HEIGHT_MD,
            Self::Lg => theme::CONTROL_HEIGHT_LG,
        }
    }

    pub fn pad_x(self) -> f32 {
        match self {
            Self::Sm => theme::SPACE_MD,
            Self::Md => theme::SPACE_MD,
            Self::Lg => theme::SPACE_LG,
        }
    }

    pub fn icon_size(self) -> f32 {
        match self {
            Self::Sm => 14.0,
            Self::Md => 14.0,
            Self::Lg => 16.0,
        }
    }

    pub fn icon_gap(self) -> f32 {
        match self {
            Self::Sm => theme::SPACE_XS,
            Self::Md => theme::SPACE_SM,
            Self::Lg => theme::SPACE_SM,
        }
    }
}

/// 根据当前布局密度解析默认控件尺寸，使全部共享控件与密度设置同步缩放。
pub fn control_size_for_ui(ui: &Ui) -> ControlSize {
    let py = ui.spacing().button_padding.y;
    if py <= 4.5 {
        ControlSize::Sm
    } else if py >= 7.5 {
        ControlSize::Lg
    } else {
        ControlSize::Md
    }
}

pub fn card_frame(p: &Palette, selected: bool) -> Frame {
    let fill = if selected {
        theme::blend(
            if p.is_dark { p.surface_elevated } else { p.surface },
            p.accent,
            if p.is_dark { 0.10 } else { 0.06 },
        )
    } else {
        p.surface
    };
    let stroke = if selected {
        Stroke::new(1.0, p.control_border_selected())
    } else {
        Stroke::new(1.0, p.border_subtle)
    };
    Frame::default()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(p.card_radius())
        .inner_margin(Margin::symmetric(theme::SPACE_LG as i8, theme::SPACE_MD as i8))
}

pub fn panel_frame(p: &Palette) -> Frame {
    let shadow_alpha = if p.is_dark { 20 } else { 8 };
    Frame::default()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border_subtle))
        .corner_radius(p.card_radius())
        .inner_margin(Margin::same(theme::SPACE_LG as i8))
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
        .stroke(Stroke::new(1.0, if p.is_dark { p.border } else { p.border_subtle }))
        .corner_radius(p.modal_radius())
        .inner_margin(Margin::symmetric(theme::SPACE_XL as i8, 20))
        .shadow(Shadow {
            offset: [0, 12],
            blur: 28,
            spread: 0,
            color: Color32::from_black_alpha(if p.is_dark { 110 } else { 40 }),
        })
}

pub fn title(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(card_title_text(text).color(p.text));
}

pub fn section_label(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(TextToken::Badge.rich_text_static(text).color(p.muted));
}

pub fn muted(ui: &mut Ui, p: &Palette, text: impl Into<String>) {
    ui.label(aux_text(text).color(p.muted));
}

pub fn faint(ui: &mut Ui, p: &Palette, text: impl Into<String>) {
    ui.label(TextToken::Aux.rich_text_static(text).color(p.faint));
}

/// 轻量化色调胶囊徽章：柔和色调底板 + 克制细边框 + 极小状态点 + 清晰文本；
/// 一次性按真实字宽分配矩形，确保在 horizontal_wrapped 中自然换行且永不撑破窄列。
pub fn badge(ui: &mut Ui, p: &Palette, text: impl Into<String>, color: Option<Color32>) {
    let tone = color.unwrap_or(p.muted);
    let text = text.into();
    let font_id = TextToken::Caption.font_id(ui.ctx());
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.clone(), font_id.clone(), tone));
    let dot_r = 2.5_f32;
    let pad_x = theme::SPACE_SM;
    let dot_gap = theme::SPACE_XS;
    let size = Vec2::new(
        (pad_x * 2.0 + dot_r * 2.0 + dot_gap + galley.size().x).ceil(),
        (galley.size().y + theme::SPACE_XS).max(20.0).ceil(),
    );
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let fill = if color.is_some() {
        theme::blend(p.surface_alt, tone, if p.is_dark { 0.16 } else { 0.10 })
    } else {
        p.surface_alt
    };
    let border = if color.is_some() {
        theme::blend(fill, tone, if p.is_dark { 0.24 } else { 0.18 })
    } else {
        p.border_subtle
    };
    let fg = if color.is_some() {
        theme::readable_on(fill, tone)
    } else {
        p.muted
    };
    let radius = p.compact_radius();
    let ppp = ui.ctx().pixels_per_point();
    let cy = theme::snap_to_pixel(rect.center().y, ppp);
    let painter = ui.painter();
    painter.rect_filled(rect, radius, fill);
    painter.rect_stroke(rect, radius, Stroke::new(1.0, border), StrokeKind::Inside);
    let dot_center = pos2(theme::snap_to_pixel(rect.left() + pad_x + dot_r, ppp), cy);
    painter.circle_filled(dot_center, dot_r, if color.is_some() { fg } else { p.faint });
    painter.text(
        pos2(dot_center.x + dot_r + dot_gap, cy),
        Align2::LEFT_CENTER,
        text,
        font_id,
        fg,
    );
}

/// 现代哑光主启动 CTA 按钮（纯色实体 + 清晰图标与标签，覆盖默认/悬停/按下/禁用/焦点态），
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
    let effective_enabled = enabled && ui.is_enabled();
    let w = width.clamp(160.0, 296.0);
    let h = if subtitle.is_empty() {
        theme::CONTROL_HEIGHT_CTA
    } else {
        theme::CONTROL_HEIGHT_CTA_SUBTITLE
    };
    let sense = if effective_enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), sense);
    let pressed = effective_enabled && resp.is_pointer_button_down_on();

    let (fill,_,fg)=animated_button_visuals(ui,&resp,p,
        if danger_mode {ButtonVariant::Danger} else {ButtonVariant::Primary},
        false,effective_enabled,effective_enabled && resp.hovered(),pressed);
    let sub_fg = if !effective_enabled {
        p.faint
    } else {
        theme::blend(fg, fill, 0.22)
    };
    let radius = if p.radius <= 0.5 {
        CornerRadius::same(0)
    } else {
        CornerRadius::same(p.radius.clamp(6.0, 12.0).round() as u8)
    };
    let icon_s = 16.0_f32;
    let gap = theme::SPACE_SM;
    let pad_x = theme::SPACE_LG;
    let text_budget = (rect.width() - pad_x * 2.0 - icon_s - gap).max(20.0);
    let head_font = TextToken::CardTitle.font_id(ui.ctx());
    let sub_font = TextToken::Caption.font_id(ui.ctx());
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
    let ppp = ui.ctx().pixels_per_point();
    let start_x = theme::snap_to_pixel((rect.center().x - content_w * 0.5).max(rect.left() + pad_x), ppp);
    let cy = theme::snap_to_pixel(rect.center().y, ppp);
    let icon_r = Rect::from_min_size(
        pos2(start_x, theme::snap_to_pixel(cy - icon_s * 0.5, ppp)),
        vec2(icon_s, icon_s),
    );
    let text_x = icon_r.right() + gap;

    let painter = ui.painter();
    painter.rect_filled(rect, radius, fill);
    if !effective_enabled {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, p.control_disabled_border()),
            StrokeKind::Inside,
        );
    }

    icons::paint(painter, icon_r, kind, fg);

    if sub_shown.is_empty() {
        painter.text(pos2(text_x, cy), Align2::LEFT_CENTER, head_shown, head_font, fg);
    } else {
        painter.text(
            pos2(text_x, theme::snap_to_pixel(cy - theme::SPACE_SM, ppp)),
            Align2::LEFT_CENTER,
            head_shown,
            head_font,
            fg,
        );
        painter.text(
            pos2(text_x, theme::snap_to_pixel(cy + theme::SPACE_SM, ppp)),
            Align2::LEFT_CENTER,
            sub_shown,
            sub_font,
            sub_fg,
        );
    }

    let resp = if effective_enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };
    paint_focus_ring(ui, rect, radius, p, &resp);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, effective_enabled, heading.to_owned()));
    effective_enabled && resp.clicked()
}

fn button_visuals(
    p: &Palette,
    variant: ButtonVariant,
    selected: bool,
    enabled: bool,
    hovered: bool,
    pressed: bool,
) -> (Color32, Stroke, Color32) {
    if !enabled {
        let fill = match variant {
            ButtonVariant::Subtle => Color32::TRANSPARENT,
            ButtonVariant::Choice if selected => theme::blend(p.control_disabled_bg(), p.accent_soft, 0.45),
            _ => p.control_disabled_bg(),
        };
        let stroke = match variant {
            ButtonVariant::Subtle => Stroke::NONE,
            _ => Stroke::new(1.0, p.control_disabled_border()),
        };
        return (fill, stroke, p.faint);
    }

    match variant {
        ButtonVariant::Primary => {
            let fill = if pressed {
                p.accent_pressed()
            } else if hovered || selected {
                p.accent_hover
            } else {
                p.accent
            };
            let fg = if pressed || hovered || selected {
                theme::readable_text_on(fill)
            } else {
                p.accent_text
            };
            (fill, Stroke::NONE, fg)
        }
        ButtonVariant::Danger => {
            let fill = if pressed {
                p.danger_pressed()
            } else if hovered || selected {
                p.danger_hover()
            } else {
                p.danger
            };
            (fill, Stroke::NONE, theme::readable_text_on(fill))
        }
        ButtonVariant::Secondary => {
            if selected {
                let fill = if pressed {
                    p.accent_soft_pressed()
                } else if hovered {
                    p.accent_soft_hover()
                } else {
                    p.accent_soft
                };
                let stroke = Stroke::new(1.0, if hovered || pressed { p.accent } else { p.control_border_selected() });
                (fill, stroke, theme::readable_text_on(fill))
            } else {
                let fill = if pressed {
                    p.control_pressed()
                } else if hovered {
                    p.control_hover()
                } else {
                    p.control_bg()
                };
                let stroke = Stroke::new(1.0, if hovered || pressed { p.border } else { p.border_subtle });
                (fill, stroke, p.text)
            }
        }
        ButtonVariant::Subtle => {
            if selected {
                let fill = if pressed {
                    p.accent_soft_pressed()
                } else if hovered {
                    p.accent_soft_hover()
                } else {
                    p.accent_soft
                };
                let stroke = Stroke::new(1.0, if hovered || pressed { p.accent } else { p.control_border_selected() });
                (fill, stroke, theme::readable_text_on(fill))
            } else if pressed {
                (p.control_pressed(), Stroke::new(1.0, p.border_subtle), p.text)
            } else if hovered {
                (p.control_hover(), Stroke::NONE, p.text)
            } else {
                (Color32::TRANSPARENT, Stroke::NONE, p.muted)
            }
        }
        ButtonVariant::Choice => {
            if selected {
                let fill = if pressed {
                    p.accent_soft_pressed()
                } else if hovered {
                    p.accent_soft_hover()
                } else {
                    p.accent_soft
                };
                let stroke = Stroke::new(1.0, if hovered || pressed { p.accent } else { p.control_border_selected() });
                let fg = if hovered || pressed {
                    theme::readable_text_on(fill)
                } else {
                    p.accent_soft_text
                };
                (fill, stroke, fg)
            } else {
                let fill = if pressed {
                    p.control_pressed()
                } else if hovered {
                    p.control_hover()
                } else {
                    p.control_bg()
                };
                let stroke = Stroke::new(1.0, if hovered || pressed { p.border } else { p.border_subtle });
                let fg = if hovered || pressed { p.text } else { p.muted };
                (fill, stroke, fg)
            }
        }
    }
}

/// Blend premultiplied color channels, including transparency. Unlike the
/// theme's opaque blend, this lets outline-free buttons fade without flashing
/// a black rectangle at the beginning or end of a hover.
fn motion_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let [ar, ag, ab, aa] = a.to_array();
    let [br, bg, bb, ba] = b.to_array();
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(mix(ar, br), mix(ag, bg), mix(ab, bb), mix(aa, ba))
}

fn motion_button_state(
    a: (Color32, Stroke, Color32), b: (Color32, Stroke, Color32), t: f32,
) -> (Color32, Stroke, Color32) {
    let t = t.clamp(0.0, 1.0);
    (
        motion_color(a.0,b.0,t),
        Stroke::new(a.1.width+(b.1.width-a.1.width)*t,motion_color(a.1.color,b.1.color,t)),
        motion_color(a.2,b.2,t),
    )
}

/// Shared native button motion. The layout/hit rectangle is never animated;
/// only paint colors and the outline transition. Disabled and reduced-motion
/// paths are immediate and preserve the original exact visual semantics.
fn animated_button_visuals(
    ui: &Ui, resp: &egui::Response, p: &Palette, variant: ButtonVariant,
    selected: bool, enabled: bool, hovered: bool, pressed: bool,
) -> (Color32, Stroke, Color32) {
    let final_state = button_visuals(p,variant,selected,enabled,hovered,pressed);
    if !enabled || ui.style().animation_time <= 0.0 { return final_state; }
    let h=ui.ctx().animate_bool_with_time(resp.id.with("r13-hover"),hovered,theme::HOVER_SECS);
    let r=ui.ctx().animate_bool_with_time(resp.id.with("r13-press"),pressed,0.090);
    let v=ui.ctx().animate_bool_with_time(resp.id.with("r13-select"),selected,theme::STATE_SECS);
    let state_for = |active| {
        let idle=button_visuals(p,variant,active,true,false,false);
        let hover=button_visuals(p,variant,active,true,true,false);
        let press=button_visuals(p,variant,active,true,true,true);
        motion_button_state(motion_button_state(idle,hover,h),press,r)
    };
    let (fill,stroke,fg)=motion_button_state(state_for(false),state_for(true),v);
    // Keep foreground readable even when interpolating between a filled control
    // and the surrounding surface, in every custom accent and both themes.
    let a=fill.a() as f32/255.0;
    let channel=|value:u8, back:u8| (value as f32+(1.0-a)*back as f32).round().clamp(0.0,255.0) as u8;
    let backdrop=Color32::from_rgb(channel(fill.r(),p.surface.r()),channel(fill.g(),p.surface.g()),channel(fill.b(),p.surface.b()));
    (fill,stroke,theme::readable_on(backdrop,fg))
}

/// 统一共享按钮原语：提供一致的 4px 尺寸体系、圆角与六态视觉（默认/悬停/按下/选中/禁用/键盘焦点）。
#[allow(dead_code)]
pub fn action_btn(
    ui: &mut Ui,
    p: &Palette,
    variant: ButtonVariant,
    size: ControlSize,
    icon: Option<Icon>,
    label: &str,
    selected: bool,
    enabled: bool,
) -> bool {
    let effective_enabled = enabled && ui.is_enabled();
    let font_id = TextToken::Button.font_id(ui.ctx());
    let has_text = !label.is_empty();
    let text_w = if has_text {
        ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), font_id.clone(), Color32::WHITE).size().x)
    } else {
        0.0
    };
    let h = size.height();
    let icon_s = size.icon_size();
    let gap = if icon.is_some() && has_text { size.icon_gap() } else { 0.0 };
    let content_w = if icon.is_some() { icon_s } else { 0.0 } + gap + text_w;
    let w = if !has_text {
        h
    } else {
        (content_w + size.pad_x() * 2.0).max(h).ceil()
    };

    let sense = if effective_enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), sense);
    let hovered = effective_enabled && resp.hovered();
    let pressed = effective_enabled && resp.is_pointer_button_down_on();
    let (fill, stroke, fg) = animated_button_visuals(ui,&resp,p,variant,selected,effective_enabled,hovered,pressed);
    let radius = p.control_radius();
    let ppp = ui.ctx().pixels_per_point();

    let painter = ui.painter();
    if fill != Color32::TRANSPARENT {
        painter.rect_filled(rect, radius, fill);
    }
    if stroke != Stroke::NONE {
        painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);
    }

    let start_x = theme::snap_to_pixel(rect.center().x - content_w * 0.5, ppp);
    let cy = theme::snap_to_pixel(rect.center().y, ppp);
    let mut cursor_x = start_x;
    if let Some(kind) = icon {
        let ir = Rect::from_min_size(
            pos2(cursor_x, theme::snap_to_pixel(cy - icon_s * 0.5, ppp)),
            vec2(icon_s, icon_s),
        );
        icons::paint(painter, ir, kind, fg);
        cursor_x = ir.right() + gap;
    }
    if has_text {
        painter.text(pos2(cursor_x, cy), Align2::LEFT_CENTER, label, font_id, fg);
    }

    let resp = if effective_enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };
    paint_focus_ring(ui, rect, radius, p, &resp);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, effective_enabled, label.to_owned()));
    effective_enabled && resp.clicked()
}

pub fn primary_btn(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> bool {
    action_btn(ui, p, ButtonVariant::Primary, control_size_for_ui(ui), None, label, false, enabled)
}

pub fn danger_btn(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> bool {
    action_btn(ui, p, ButtonVariant::Danger, control_size_for_ui(ui), None, label, false, enabled)
}

pub fn ghost_btn(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> bool {
    action_btn(ui, p, ButtonVariant::Secondary, control_size_for_ui(ui), None, label, false, enabled)
}

/// 次级实心边框按钮（与 `ghost_btn` 同视觉规范，语义命名更直观）。
#[allow(dead_code)]
pub fn secondary_btn(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> bool {
    action_btn(ui, p, ButtonVariant::Secondary, control_size_for_ui(ui), None, label, false, enabled)
}

/// 低存在感透明按钮：常用于工具栏次级操作，静息无边框，悬停/按下呈现克制中性底色。
#[allow(dead_code)]
pub fn subtle_btn(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> bool {
    action_btn(ui, p, ButtonVariant::Subtle, control_size_for_ui(ui), None, label, false, enabled)
}

/// 统一图标按钮（28/32/36px 正方形，带悬停提示与无障碍名称）。
#[allow(dead_code)]
pub fn icon_btn(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    accessible_label: &str,
    selected: bool,
    enabled: bool,
) -> bool {
    let effective_enabled = enabled && ui.is_enabled();
    let size = control_size_for_ui(ui);
    let h = size.height();
    let icon_s = size.icon_size();
    let sense = if effective_enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(h, h), sense);
    let hovered = effective_enabled && resp.hovered();
    let pressed = effective_enabled && resp.is_pointer_button_down_on();
    let (fill, stroke, fg) = animated_button_visuals(
        ui, &resp, p,
        ButtonVariant::Subtle,
        selected,
        effective_enabled,
        hovered,
        pressed,
    );
    let radius = p.control_radius();
    let ppp = ui.ctx().pixels_per_point();

    let painter = ui.painter();
    if fill != Color32::TRANSPARENT {
        painter.rect_filled(rect, radius, fill);
    }
    if stroke != Stroke::NONE {
        painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);
    }
    let ir = Rect::from_min_size(
        pos2(
            theme::snap_to_pixel(rect.center().x - icon_s * 0.5, ppp),
            theme::snap_to_pixel(rect.center().y - icon_s * 0.5, ppp),
        ),
        vec2(icon_s, icon_s),
    );
    icons::paint(painter, ir, icon, fg);

    let resp = if effective_enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };
    paint_focus_ring(ui, rect, radius, p, &resp);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, effective_enabled, accessible_label.to_owned()));
    let clicked = effective_enabled && resp.clicked();
    if !accessible_label.is_empty() {
        let _ = resp.on_hover_text(accessible_label);
    }
    clicked
}

/// 单选胶囊按钮：选中时使用克制色调底板与细边框，完整支持悬停/按下/禁用/焦点态。
pub fn choice_btn(ui: &mut Ui, p: &Palette, label: &str, active: bool, enabled: bool) -> bool {
    action_btn(ui, p, ButtonVariant::Choice, control_size_for_ui(ui), None, label, active, enabled)
}

fn draw_segmented<T: Copy>(
    ui: &mut Ui,
    p: &Palette,
    items: &[(T, &str)],
    is_active: impl Fn(&T) -> bool,
    enabled: bool,
) -> Option<T> {
    let mut picked = None;
    let effective_enabled = enabled && ui.is_enabled();
    let size = control_size_for_ui(ui);
    let pill_h = match size {
        ControlSize::Sm => 24.0,
        ControlSize::Md => 24.0,
        ControlSize::Lg => 28.0,
    };
    let track_fill = if p.is_dark {
        theme::blend(p.bg, p.surface_alt, 0.72)
    } else {
        p.surface_alt
    };
    let outer_r = p.control_radius();
    let inner_r = p.compact_radius();
    let active_font = TextToken::Button.font_id(ui.ctx());
    let inactive_font = egui::FontId::new(active_font.size, egui::FontFamily::Proportional);

    Frame::default()
        .fill(if effective_enabled { track_fill } else { p.control_disabled_bg() })
        .stroke(Stroke::new(
            1.0,
            if effective_enabled { p.border_subtle } else { p.control_disabled_border() },
        ))
        .corner_radius(outer_r)
        .inner_margin(Margin::same(theme::SPACE_XS as i8))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = theme::SPACE_XS;
                let ppp = ui.ctx().pixels_per_point();
                for &(val, label) in items {
                    let active = is_active(&val);
                    let item_font = if active { active_font.clone() } else { inactive_font.clone() };
                    let tw = ui.fonts_mut(|f| {
                        f.layout_no_wrap(label.to_owned(), active_font.clone(), Color32::WHITE).size().x
                    });
                    let item_size = vec2((tw + theme::SPACE_MD * 2.0).ceil(), pill_h);
                    let sense = if effective_enabled { Sense::click() } else { Sense::hover() };
                    let (rect, resp) = ui.allocate_exact_size(item_size, sense);
                    let hovered = effective_enabled && resp.hovered();
                    let pressed = effective_enabled && resp.is_pointer_button_down_on();

                    let (fill, stroke, fg) = if !effective_enabled {
                        if active {
                            (
                                if p.is_dark { p.surface_alt } else { p.surface },
                                Stroke::new(1.0, p.control_disabled_border()),
                                p.faint,
                            )
                        } else {
                            (Color32::TRANSPARENT, Stroke::NONE, p.faint)
                        }
                    } else if active {
                        let base = if p.is_dark { p.surface_elevated } else { p.surface };
                        let fill = if pressed {
                            theme::blend(base, p.surface_alt, 0.25)
                        } else {
                            base
                        };
                        let border = if p.is_dark { p.border } else { p.border_subtle };
                        (fill, Stroke::new(1.0, border), p.text)
                    } else if pressed {
                        (p.control_pressed(), Stroke::NONE, p.text)
                    } else if hovered {
                        (theme::blend(track_fill, p.surface_elevated, 0.65), Stroke::NONE, p.text)
                    } else {
                        (Color32::TRANSPARENT, Stroke::NONE, p.muted)
                    };

                    let painter = ui.painter();
                    if fill != Color32::TRANSPARENT {
                        painter.rect_filled(rect, inner_r, fill);
                    }
                    if stroke != Stroke::NONE {
                        painter.rect_stroke(rect, inner_r, stroke, StrokeKind::Inside);
                    }
                    painter.text(
                        pos2(rect.center().x, theme::snap_to_pixel(rect.center().y, ppp)),
                        Align2::CENTER_CENTER,
                        label,
                        item_font,
                        fg,
                    );
                    let resp = if effective_enabled {
                        resp.on_hover_cursor(CursorIcon::PointingHand)
                    } else {
                        resp
                    };
                    paint_focus_ring_with_offset(ui, rect, inner_r, 1.0, p, &resp);
                    resp.widget_info(|| WidgetInfo::labeled(Role::Button, effective_enabled, label.to_owned()));
                    if effective_enabled && resp.clicked() {
                        picked = Some(val);
                    }
                }
            });
        });
    picked
}

/// 分段式标签栏：4px 凹槽轨道 + 抬升选中胶囊 + 400/500 字重层次与六态反馈。
pub fn segmented_tabs<'a>(
    ui: &mut Ui,
    p: &Palette,
    items: &[(&'a str, &'a str)],
    current: &str,
) -> Option<&'a str> {
    draw_segmented(ui, p, items, |k| *k == current, true)
}

/// 泛型分段选择器（支持枚举值与显式禁用态），变更时返回 `true`。
#[allow(dead_code)]
pub fn segmented_control<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    items: &[(T, &str)],
    current: &mut T,
    enabled: bool,
) -> bool {
    if let Some(next) = draw_segmented(ui, p, items, |v| *v == *current, enabled) {
        if *current != next {
            *current = next;
            return true;
        }
    }
    false
}

/// 现代桌面开关控件（40×24 轨道 + 16px 滑块，平滑过渡与六态无障碍反馈），状态变化时返回 `true`。
#[allow(dead_code)]
pub fn toggle_switch(
    ui: &mut Ui,
    p: &Palette,
    on: &mut bool,
    label: &str,
    enabled: bool,
) -> bool {
    let effective_enabled = enabled && ui.is_enabled();
    let track_w = 40.0_f32;
    let track_h = 24.0_f32;
    let h = control_size_for_ui(ui).height().max(track_h);
    let font_id = TextToken::Body.font_id(ui.ctx());
    let has_label = !label.is_empty();
    let label_w = if has_label {
        ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), font_id.clone(), Color32::WHITE).size().x)
    } else {
        0.0
    };
    let total_w = if has_label {
        (track_w + theme::SPACE_SM + label_w).ceil()
    } else {
        track_w
    };
    let sense = if effective_enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(total_w, h), sense);
    let mut changed = false;
    if effective_enabled && resp.clicked() {
        *on = !*on;
        changed = true;
    }

    let hovered = effective_enabled && resp.hovered();
    let pressed = effective_enabled && resp.is_pointer_button_down_on();
    let duration = if ui.style().animation_time > 0.0 { theme::STATE_SECS } else { 0.0 };
    let anim = ui.ctx().animate_bool_with_time(resp.id, *on, duration);
    let ppp = ui.ctx().pixels_per_point();
    let cy = theme::snap_to_pixel(rect.center().y, ppp);
    let track_rect = Rect::from_min_size(
        pos2(rect.left(), theme::snap_to_pixel(cy - track_h * 0.5, ppp)),
        vec2(track_w, track_h),
    );
    let pill_r = p.pill_radius(track_h);

    let (track_fill, track_stroke, thumb_fill, thumb_stroke) = if !effective_enabled {
        let fill = if *on {
            theme::blend(p.control_disabled_bg(), p.accent, 0.36)
        } else {
            p.control_disabled_bg()
        };
        let stroke = if *on {
            Stroke::NONE
        } else {
            Stroke::new(1.0, p.control_disabled_border())
        };
        (fill, stroke, p.faint, Stroke::NONE)
    } else if *on {
        let fill = if pressed {
            p.accent_pressed()
        } else if hovered {
            p.accent_hover
        } else {
            p.accent
        };
        (fill, Stroke::NONE, theme::readable_text_on(fill), Stroke::NONE)
    } else {
        let fill = if pressed {
            p.control_pressed()
        } else if hovered {
            p.control_hover()
        } else {
            p.control_bg()
        };
        let border = if hovered || pressed {
            theme::blend(p.border, p.text, 0.16)
        } else {
            p.border
        };
        let thumb = if p.is_dark {
            if hovered || pressed { p.text } else { p.muted }
        } else {
            p.surface
        };
        let t_stroke = if p.is_dark {
            Stroke::NONE
        } else {
            Stroke::new(1.0, p.border)
        };
        (fill, Stroke::new(1.0, border), thumb, t_stroke)
    };

    let painter = ui.painter();
    painter.rect_filled(track_rect, pill_r, track_fill);
    if track_stroke != Stroke::NONE {
        painter.rect_stroke(track_rect, pill_r, track_stroke, StrokeKind::Inside);
    }

    let thumb_r = 8.0_f32;
    let off_x = track_rect.left() + theme::SPACE_XS + thumb_r;
    let on_x = track_rect.right() - theme::SPACE_XS - thumb_r;
    let thumb_x = theme::snap_to_pixel(off_x + (on_x - off_x) * anim, ppp);
    let thumb_center = pos2(thumb_x, cy);
    painter.circle_filled(thumb_center, thumb_r, thumb_fill);
    if thumb_stroke != Stroke::NONE {
        painter.circle_stroke(thumb_center, thumb_r - 0.5, thumb_stroke);
    }

    if has_label {
        let fg = if effective_enabled { p.text } else { p.faint };
        painter.text(
            pos2(track_rect.right() + theme::SPACE_SM, cy),
            Align2::LEFT_CENTER,
            label,
            font_id,
            fg,
        );
    }

    let resp = if effective_enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };
    paint_focus_ring(ui, track_rect, pill_r, p, &resp);
    let accessible = if has_label {
        format!("{label}：{}", if *on { "已开启" } else { "已关闭" })
    } else if *on {
        "已开启".to_owned()
    } else {
        "已关闭".to_owned()
    };
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, effective_enabled, accessible.clone()));
    changed
}

/// 表单对齐开关行：左侧标题与说明，右侧固定开关。
#[allow(dead_code)]
pub fn toggle_row(
    ui: &mut Ui,
    p: &Palette,
    title_text: &str,
    description: &str,
    on: &mut bool,
    enabled: bool,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(TextToken::Body.rich_text_static(title_text).color(if enabled && ui.is_enabled() {
                p.text
            } else {
                p.faint
            }));
            if !description.is_empty() {
                ui.add_space(theme::SPACE_XS);
                ui.label(aux_text(description).color(if enabled && ui.is_enabled() { p.muted } else { p.faint }));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            changed = toggle_switch(ui, p, on, "", enabled);
        });
    });
    changed
}

/// 现代桌面滑块控件：4px 轨道 + 主色进度条 + 16px 精致滑柄 + 等宽数值读数，
/// 支持鼠标点击/拖拽与键盘方向键/Home/End 精细调节，完整覆盖六态与焦点环。
#[allow(dead_code)]
pub fn styled_slider(
    ui: &mut Ui,
    p: &Palette,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    step: Option<f32>,
    label: &str,
    value_text: Option<&str>,
    enabled: bool,
) -> bool {
    let min = *range.start();
    let max = *range.end();
    let span = (max - min).max(0.0);
    let effective_enabled = enabled && ui.is_enabled() && span > f32::EPSILON;

    let h = control_size_for_ui(ui).height();
    let num_font = TextToken::TabularNumeric.font_id(ui.ctx());
    let readout_w = value_text.map_or(0.0, |txt| {
        ui.fonts_mut(|f| f.layout_no_wrap(txt.to_owned(), num_font.clone(), Color32::WHITE).size().x).ceil()
            + theme::SPACE_SM
    });
    let track_box_w = ui.spacing().slider_width.max(120.0);
    let total_w = (track_box_w + readout_w).ceil();
    let sense = if effective_enabled {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(total_w, h), sense);

    let thumb_r = 8.0_f32;
    let rail_left = rect.left() + thumb_r;
    let rail_right = (rect.left() + track_box_w - thumb_r).max(rail_left + 1.0);
    let rail_w = (rail_right - rail_left).max(1.0);

    let mut changed = false;
    if effective_enabled && (resp.clicked() || resp.dragged()) {
        if let Some(pos) = resp.interact_pointer_pos() {
            let frac = ((pos.x - rail_left) / rail_w).clamp(0.0, 1.0);
            let mut next = min + frac * span;
            if let Some(s) = step.filter(|s| *s > 0.0) {
                next = (min + ((next - min) / s).round() * s).clamp(min, max);
            }
            if (next - *value).abs() > f32::EPSILON {
                *value = next;
                changed = true;
            }
        }
    }

    if effective_enabled && resp.has_focus() {
        ui.ctx().memory_mut(|m| {
            m.set_focus_lock_filter(
                resp.id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    ..Default::default()
                },
            );
        });
        let delta_step = step.filter(|s| *s > 0.0).unwrap_or(span / 20.0);
        let (dec, inc, to_min, to_max) = ui.ctx().input(|i| {
            (
                i.key_pressed(egui::Key::ArrowLeft) || i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::ArrowRight) || i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::Home),
                i.key_pressed(egui::Key::End),
            )
        });
        let next = if to_min {
            Some(min)
        } else if to_max {
            Some(max)
        } else if dec {
            Some((*value - delta_step).clamp(min, max))
        } else if inc {
            Some((*value + delta_step).clamp(min, max))
        } else {
            None
        };
        if let Some(next) = next {
            if (next - *value).abs() > f32::EPSILON {
                *value = next;
                changed = true;
            }
        }
    }

    let frac = if span > f32::EPSILON {
        ((*value - min) / span).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let hovered = effective_enabled && resp.hovered();
    let pressed = effective_enabled && (resp.dragged() || resp.is_pointer_button_down_on());
    let ppp = ui.ctx().pixels_per_point();
    let cy = theme::snap_to_pixel(rect.center().y, ppp);
    let rail_h = theme::SPACE_XS;
    let rail_rect = Rect::from_min_max(
        pos2(rail_left, theme::snap_to_pixel(cy - rail_h * 0.5, ppp)),
        pos2(rail_right, theme::snap_to_pixel(cy + rail_h * 0.5, ppp)),
    );
    let thumb_x = theme::snap_to_pixel(rail_left + rail_w * frac, ppp);
    let active_rect = Rect::from_min_max(rail_rect.min, pos2(thumb_x.max(rail_left), rail_rect.max.y));
    let rail_r = CornerRadius::same(2);

    let (rail_fill, rail_stroke, active_fill, thumb_fill, thumb_stroke) = if !effective_enabled {
        (
            p.control_disabled_bg(),
            Stroke::new(1.0, p.control_disabled_border()),
            theme::blend(p.control_disabled_bg(), p.faint, 0.35),
            p.control_disabled_bg(),
            Stroke::new(1.5, p.faint),
        )
    } else {
        let r_fill = if hovered || pressed { p.control_hover() } else { p.control_bg() };
        let r_stroke = Stroke::new(1.0, if hovered || pressed { p.border } else { p.border_subtle });
        let a_fill = if pressed {
            p.accent_pressed()
        } else if hovered {
            p.accent_hover
        } else {
            p.accent
        };
        let t_fill = if p.is_dark { p.text } else { p.surface };
        let t_border = if pressed {
            p.accent_pressed()
        } else if hovered || resp.has_focus() {
            p.accent
        } else {
            p.border
        };
        (r_fill, r_stroke, a_fill, t_fill, Stroke::new(1.5, t_border))
    };

    let painter = ui.painter();
    painter.rect_filled(rail_rect, rail_r, rail_fill);
    painter.rect_stroke(rail_rect, rail_r, rail_stroke, StrokeKind::Inside);
    if active_rect.width() > 0.5 {
        painter.rect_filled(active_rect, rail_r, active_fill);
    }

    let thumb_center = pos2(thumb_x, cy);
    painter.circle_filled(thumb_center, thumb_r, thumb_fill);
    painter.circle_stroke(thumb_center, thumb_r - 0.75, thumb_stroke);
    if effective_enabled && pressed {
        painter.circle_filled(thumb_center, 3.0, active_fill);
    }

    if let Some(txt) = value_text {
        let fg = if !effective_enabled {
            p.faint
        } else if hovered || pressed {
            p.text
        } else {
            p.muted
        };
        painter.text(
            pos2(rect.left() + track_box_w + theme::SPACE_SM, cy),
            Align2::LEFT_CENTER,
            txt,
            num_font,
            fg,
        );
    }

    let resp = if effective_enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };
    let focus_rect = Rect::from_min_size(rect.min, vec2(track_box_w, h));
    paint_focus_ring_with_offset(ui, focus_rect, p.control_radius(), 1.0, p, &resp);
    let accessible = match (label.is_empty(), value_text) {
        (false, Some(v)) => format!("{label}：{v}"),
        (false, None) => format!("{label}：{:.2}", *value),
        (true, Some(v)) => v.to_owned(),
        (true, None) => format!("{:.2}", *value),
    };
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, effective_enabled, accessible.clone()));
    changed
}

#[allow(dead_code)]
const DROPDOWN_STATE_KEY: &str = "startrail-dropdown-open";

#[allow(dead_code)]
fn paint_chevron(painter: &egui::Painter, center: egui::Pos2, open: bool, color: Color32, ppp: f32) {
    let half_w = 4.0_f32;
    let half_h = 2.0_f32;
    let cx = theme::snap_to_pixel(center.x, ppp);
    let cy = theme::snap_to_pixel(center.y, ppp);
    let (y_edge, y_tip) = if open {
        (cy + half_h, cy - half_h)
    } else {
        (cy - half_h, cy + half_h)
    };
    let stroke = Stroke::new(1.4, color);
    painter.line_segment([pos2(cx - half_w, y_edge), pos2(cx, y_tip)], stroke);
    painter.line_segment([pos2(cx, y_tip), pos2(cx + half_w, y_edge)], stroke);
}

/// 现代桌面下拉选择器：统一控件高度、圆角、矢量尖角、溢出省略与弹出列表，
/// 完整覆盖默认/悬停/按下/展开/禁用/键盘焦点六态；选中新项时返回 `Some(key)`。
#[allow(dead_code)]
pub fn dropdown<'a>(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    items: &[(&'a str, &'a str)],
    current: &str,
    width: f32,
    enabled: bool,
) -> Option<&'a str> {
    let current_label = items
        .iter()
        .find(|(k, _)| *k == current)
        .map(|(_, l)| *l)
        .unwrap_or("请选择");
    dropdown_accessible(ui, p, id_salt, items, current, current_label, width, enabled)
}

/// 同 [`dropdown`]，允许提供显式无障碍名称以区分多个下拉选择器。
#[allow(dead_code, deprecated)]
pub fn dropdown_accessible<'a>(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    items: &[(&'a str, &'a str)],
    current: &str,
    accessible_label: &str,
    width: f32,
    enabled: bool,
) -> Option<&'a str> {
    let effective_enabled = enabled && ui.is_enabled() && !items.is_empty();
    let state_id = Id::new(DROPDOWN_STATE_KEY);
    let this_id = Id::new(id_salt);
    let ctx = ui.ctx().clone();
    let is_open = effective_enabled
        && ctx.memory(|m| m.data.get_temp::<Option<Id>>(state_id).flatten() == Some(this_id));

    let h = control_size_for_ui(ui).height();
    let w = width.max(96.0);
    let sense = if effective_enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), sense);
    let hovered = effective_enabled && resp.hovered();
    let pressed = effective_enabled && resp.is_pointer_button_down_on();

    let (fill, stroke, fg, chev_fg) = if !effective_enabled {
        (
            p.control_disabled_bg(),
            Stroke::new(1.0, p.control_disabled_border()),
            p.faint,
            p.faint,
        )
    } else if is_open {
        (
            if p.is_dark { p.surface_elevated } else { p.surface },
            Stroke::new(1.2, p.accent),
            p.text,
            p.accent,
        )
    } else if pressed {
        (p.control_pressed(), Stroke::new(1.0, p.border), p.text, p.text)
    } else if hovered {
        (p.control_hover(), Stroke::new(1.0, p.border), p.text, p.text)
    } else {
        (p.control_bg(), Stroke::new(1.0, p.border_subtle), p.text, p.muted)
    };

    let selected_label = items
        .iter()
        .find(|(k, _)| *k == current)
        .map(|(_, l)| *l)
        .unwrap_or("请选择");
    let font_id = TextToken::Button.font_id(ui.ctx());
    let pad_x = theme::SPACE_MD;
    let chev_reserve = 24.0_f32;
    let text_budget = (rect.width() - pad_x - chev_reserve).max(20.0);
    let shown = elide_string(ui, selected_label, font_id.clone(), text_budget);
    let radius = p.control_radius();
    let ppp = ui.ctx().pixels_per_point();
    let cy = theme::snap_to_pixel(rect.center().y, ppp);

    let painter = ui.painter();
    painter.rect_filled(rect, radius, fill);
    painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);
    painter.text(pos2(rect.left() + pad_x, cy), Align2::LEFT_CENTER, shown, font_id, fg);
    paint_chevron(painter, pos2(rect.right() - theme::SPACE_MD - 2.0, cy), is_open, chev_fg, ppp);

    let resp = if effective_enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };
    paint_focus_ring(ui, rect, radius, p, &resp);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, effective_enabled, accessible_label.to_owned()));

    let key_open = effective_enabled
        && resp.has_focus()
        && !is_open
        && ctx.input(|i| i.key_pressed(egui::Key::ArrowDown));
    if (effective_enabled && resp.clicked()) || key_open {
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
    let menu_w = rect.width().max(120.0);
    let row_h = theme::CONTROL_HEIGHT_MD;
    let est_h = (items.len() as f32 * (row_h + theme::SPACE_XS) + theme::SPACE_SM)
        .clamp(48.0, 296.0);
    let x = rect.left().clamp(
        screen.left() + theme::SPACE_SM,
        (screen.right() - menu_w - theme::SPACE_SM).max(screen.left() + theme::SPACE_SM),
    );
    let y = if rect.bottom() + theme::SPACE_XS + est_h <= screen.bottom() - theme::SPACE_SM {
        rect.bottom() + theme::SPACE_XS
    } else {
        (rect.top() - est_h - theme::SPACE_XS).max(screen.top() + theme::SPACE_SM)
    };

    let mut chosen: Option<&'a str> = None;
    let mut target_focus: Option<Id> = None;
    let mut any_item_focused = false;
    let active_font = TextToken::Button.font_id(&ctx);
    let normal_font = egui::FontId::new(active_font.size, egui::FontFamily::Proportional);
    let inner_r = p.compact_radius();

    let area_resp = egui::Area::new(this_id.with("dropdown-popup"))
        .fixed_pos(pos2(x, y))
        .order(egui::Order::Foreground)
        .show(&ctx, |ui| {
            Frame::default()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, if p.is_dark { p.border } else { p.border_subtle }))
                .corner_radius(radius)
                .inner_margin(Margin::same(theme::SPACE_XS as i8))
                .shadow(Shadow {
                    offset: [0, 8],
                    blur: 22,
                    spread: 0,
                    color: Color32::from_black_alpha(if p.is_dark { 105 } else { 36 }),
                })
                .show(ui, |ui| {
                    ui.set_width((menu_w - theme::SPACE_SM).max(96.0));
                    egui::ScrollArea::vertical()
                        .id_salt(this_id.with("dropdown-scroll"))
                        .max_height(280.0)
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = theme::SPACE_XS;
                            for &(key, label) in items {
                                let is_selected = key == current;
                                let (r, b) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), row_h),
                                    Sense::click(),
                                );
                                if b.has_focus() {
                                    any_item_focused = true;
                                }
                                if is_selected || target_focus.is_none() {
                                    target_focus = Some(b.id);
                                }
                                let item_pressed = b.is_pointer_button_down_on();
                                let row_fill = if is_selected {
                                    if item_pressed {
                                        p.accent_soft_pressed()
                                    } else if b.hovered() {
                                        p.accent_soft_hover()
                                    } else {
                                        p.accent_soft
                                    }
                                } else if item_pressed {
                                    p.control_pressed()
                                } else if b.hovered() {
                                    p.control_hover()
                                } else {
                                    Color32::TRANSPARENT
                                };
                                let row_fg = if is_selected {
                                    if b.hovered() || item_pressed {
                                        theme::readable_text_on(row_fill)
                                    } else {
                                        p.accent_soft_text
                                    }
                                } else {
                                    p.text
                                };
                                let item_font = if is_selected {
                                    active_font.clone()
                                } else {
                                    normal_font.clone()
                                };
                                let item_budget = (r.width() - theme::SPACE_SM * 2.0 - 18.0).max(20.0);
                                let item_shown = elide_string(ui, label, item_font.clone(), item_budget);
                                let row_cy = theme::snap_to_pixel(r.center().y, ppp);
                                let pnt = ui.painter();
                                if row_fill != Color32::TRANSPARENT {
                                    pnt.rect_filled(r, inner_r, row_fill);
                                }
                                pnt.rect_stroke(r, inner_r, focus_stroke(p, &b), StrokeKind::Inside);
                                pnt.text(
                                    pos2(r.left() + theme::SPACE_SM, row_cy),
                                    Align2::LEFT_CENTER,
                                    item_shown,
                                    item_font,
                                    row_fg,
                                );
                                if is_selected {
                                    let cr = Rect::from_min_size(
                                        pos2(r.right() - theme::SPACE_SM - 12.0, row_cy - 6.0),
                                        vec2(12.0, 12.0),
                                    );
                                    icons::paint(pnt, cr, Icon::Check, row_fg);
                                }
                                b.widget_info(|| WidgetInfo::labeled(Role::Button, true, label.to_owned()));
                                if b.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                                    chosen = Some(key);
                                }
                            }
                        });
                });
        });

    if resp.has_focus() && !any_item_focused {
        if let Some(id) = target_focus {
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
    let token = TextToken::for_legacy_size(size, true);
    let font_id = token.font_id(ui.ctx());
    let shown = elide_string(ui, text, font_id, available);
    let elided = shown != text;
    let label = egui::Label::new(token.rich_text_colored(ui.ctx(), shown, p.text))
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

/// 对齐表单行：固定标签列宽并与当前密度控件高度居中对齐，彻底杜绝标签与控件错位或重叠。
pub fn form_row(ui: &mut Ui, p: &Palette, label: &str, label_w: f32, content: impl FnOnce(&mut Ui)) {
    let row_h = control_size_for_ui(ui).height();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = theme::SPACE_SM;
        let (lrect, _) = ui.allocate_exact_size(vec2(label_w, row_h), Sense::hover());
        let ppp = ui.ctx().pixels_per_point();
        ui.painter().text(
            pos2(lrect.left(), theme::snap_to_pixel(lrect.center().y, ppp)),
            Align2::LEFT_CENTER,
            label,
            TextToken::Aux.font_id(ui.ctx()),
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

/// 统一提示横幅：柔和底板 + 细语义边框 + 左侧纤细色条 + 图标与清晰正文。
pub fn banner(ui: &mut Ui, p: &Palette, level: BannerLevel, text: &str) {
    let (fill, preferred_fg, tag, icon) = match level {
        BannerLevel::Info => (p.accent_soft, p.accent, "提示", Icon::Info),
        BannerLevel::Ok => (p.ok_soft, p.ok, "完成", Icon::Check),
        BannerLevel::Warn => (p.warn_soft, p.warn, "注意", Icon::Warn),
        BannerLevel::Error => (p.danger_soft, p.danger, "错误", Icon::Error),
    };
    let fg = theme::readable_on(fill, preferred_fg);
    let border = theme::blend(fill, fg, if p.is_dark { 0.22 } else { 0.16 });
    let r = p.control_radius();
    let resp = Frame::default()
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(r)
        .inner_margin(Margin {
            left: theme::SPACE_LG as i8,
            right: theme::SPACE_MD as i8,
            top: theme::SPACE_SM as i8,
            bottom: theme::SPACE_SM as i8,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = theme::SPACE_SM;
                icons::icon(ui, icon, 14.0, fg);
                ui.label(TextToken::Badge.rich_text_static(tag).color(fg));
                ui.label(TextToken::Aux.rich_text_static(text).color(p.text));
            });
        });
    let bar = Rect::from_min_max(
        pos2(resp.response.rect.left() + theme::SPACE_XS, resp.response.rect.top() + 6.0),
        pos2(resp.response.rect.left() + theme::SPACE_XS + 3.0, resp.response.rect.bottom() - 6.0),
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
    let border = theme::blend(fill, fg, if p.is_dark { 0.22 } else { 0.16 });
    let r = p.control_radius();
    let mut clicked = false;
    let resp = Frame::default()
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(r)
        .inner_margin(Margin {
            left: theme::SPACE_LG as i8,
            right: theme::SPACE_MD as i8,
            top: theme::SPACE_SM as i8,
            bottom: theme::SPACE_SM as i8,
        })
        .show(ui, |ui| {
            let avail = ui.available_width();
            ui.set_width(avail);
            let stacked = avail < 520.0;
            if stacked {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::SPACE_SM;
                    icons::icon(ui, icon, 14.0, fg);
                    ui.label(TextToken::Badge.rich_text_static(tag).color(fg));
                    ui.label(TextToken::Aux.rich_text_static(text).color(p.text));
                });
                ui.add_space(theme::SPACE_SM);
                if ghost_btn(ui, p, action_label, true) {
                    clicked = true;
                }
            } else {
                ui.horizontal(|ui| {
                    let btn_reserve = 112.0_f32;
                    let text_w = (avail - btn_reserve - theme::SPACE_MD).max(120.0);
                    ui.allocate_ui_with_layout(
                        vec2(text_w, 0.0),
                        egui::Layout::top_down(egui::Align::LEFT),
                        |ui| {
                            ui.set_width(text_w);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = theme::SPACE_SM;
                                icons::icon(ui, icon, 14.0, fg);
                                ui.label(TextToken::Badge.rich_text_static(tag).color(fg));
                                ui.label(TextToken::Aux.rich_text_static(text).color(p.text));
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
        pos2(resp.response.rect.left() + theme::SPACE_XS, resp.response.rect.top() + 6.0),
        pos2(resp.response.rect.left() + theme::SPACE_XS + 3.0, resp.response.rect.bottom() - 6.0),
    );
    ui.painter().rect_filled(bar, CornerRadius::same(2), fg);
    clicked
}

pub fn empty_state(ui: &mut Ui, p: &Palette, icon: Icon, head: &str, hint: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space(theme::SPACE_XL);
        let (badge_rect, _) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::hover());
        let br = p.card_radius();
        let painter = ui.painter();
        painter.rect_filled(badge_rect, br, p.surface_alt);
        painter.rect_stroke(badge_rect, br, Stroke::new(1.0, p.border_subtle), StrokeKind::Inside);
        icons::paint(painter, badge_rect.shrink(theme::SPACE_MD), icon, p.muted);
        ui.add_space(theme::SPACE_MD);
        ui.label(card_title_text(head).color(p.text));
        ui.add_space(theme::SPACE_XS);
        if !hint.is_empty() {
            ui.label(aux_text(hint).color(p.muted));
        }
        ui.add_space(theme::SPACE_XL);
    });
}

/// 状态芯片：轻量化色调胶囊，单次分配并直接绘制「左图标 + 右文本」。
pub fn chip(ui: &mut Ui, p: &Palette, ok: bool, label: &str) {
    let fill = if ok { p.ok_soft } else { p.warn_soft };
    let tone = if ok { p.ok } else { p.warn };
    let fg = theme::readable_on(fill, tone);
    let border = theme::blend(fill, tone, if p.is_dark { 0.24 } else { 0.18 });
    let font_id = TextToken::Caption.font_id(ui.ctx());
    let tw = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), font_id.clone(), fg).size().x);
    let icon_s = 12.0_f32;
    let pad_x = theme::SPACE_SM;
    let gap = theme::SPACE_XS;
    let size = vec2((pad_x * 2.0 + icon_s + gap + tw).ceil(), 24.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let radius = p.compact_radius();
    let ppp = ui.ctx().pixels_per_point();
    let cy = theme::snap_to_pixel(rect.center().y, ppp);
    let painter = ui.painter();
    painter.rect_filled(rect, radius, fill);
    painter.rect_stroke(rect, radius, Stroke::new(1.0, border), StrokeKind::Inside);
    let ir = Rect::from_min_size(
        pos2(theme::snap_to_pixel(rect.left() + pad_x, ppp), theme::snap_to_pixel(cy - icon_s * 0.5, ppp)),
        vec2(icon_s, icon_s),
    );
    icons::paint(painter, ir, if ok { Icon::Check } else { Icon::Warn }, fg);
    painter.text(
        pos2(ir.right() + gap, cy),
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
        ui.add_space(theme::SPACE_MD);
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
            icons::icon(ui, icon, 16.0, p.muted);
            ui.add_space(theme::SPACE_XS);
            title(ui, p, title_text);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| right(state, ui));
        });
        ui.add_space(theme::SPACE_MD);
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
            icons::icon(ui, icon, 16.0, p.muted);
            ui.add_space(theme::SPACE_XS);
            title(ui, p, title_text);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| right(state, ui));
        });
        ui.add_space(theme::SPACE_MD);
        body(state, ui);
    });
}

/// 极细水平分割线（按 DPI 对齐物理像素中心，防止半像素虚化）。
pub fn hairline(ui: &mut Ui, p: &Palette) {
    let w = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
    let y = theme::snap_stroke_center(rect.center().y, ui.ctx().pixels_per_point());
    ui.painter().line_segment(
        [pos2(rect.left(), y), pos2(rect.right(), y)],
        Stroke::new(1.0, p.border_subtle),
    );
}

/// 统一页面头部：克制标题与副标题，以 4px 栅格留白建立清晰阅读节奏。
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
                ui.add_space(theme::SPACE_XS);
                ui.label(aux_text(subtitle).color(p.muted));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| right(ui));
    });
    ui.add_space(theme::SPACE_LG);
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
    let effective_enabled = ui.is_enabled();
    let state_id = Id::new(OVERFLOW_STATE_KEY);
    let this_id = Id::new(menu_salt);
    let ctx = ui.ctx().clone();
    let is_open = effective_enabled
        && ctx.memory(|m| m.data.get_temp::<Option<Id>>(state_id).flatten() == Some(this_id));

    let label = button_label;
    let ctrl_size = control_size_for_ui(ui);
    let h = ctrl_size.height();
    let icon_size = ctrl_size.icon_size();
    let font_id = TextToken::Button.font_id(ui.ctx());
    let has_text = !label.is_empty();
    let gap = if has_text { theme::SPACE_XS } else { 0.0 };
    let text_w = if has_text {
        ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), font_id.clone(), Color32::WHITE).size().x)
    } else {
        0.0
    };
    let w = if has_text {
        (icon_size + gap + text_w + theme::SPACE_SM * 2.0).max(h).ceil()
    } else {
        h
    };
    let sense = if effective_enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), sense);
    let hovered = effective_enabled && resp.hovered();
    let pressed = effective_enabled && resp.is_pointer_button_down_on();
    let (fill, stroke, fg) = animated_button_visuals(
        ui, &resp, p,
        ButtonVariant::Subtle,
        is_open,
        effective_enabled,
        hovered,
        pressed,
    );
    let radius = p.control_radius();
    let ppp = ui.ctx().pixels_per_point();
    let cy = theme::snap_to_pixel(rect.center().y, ppp);
    let content_w = icon_size + gap + text_w;
    let start_x = theme::snap_to_pixel(rect.center().x - content_w * 0.5, ppp);

    let painter = ui.painter();
    if fill != Color32::TRANSPARENT {
        painter.rect_filled(rect, radius, fill);
    }
    if stroke != Stroke::NONE {
        painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);
    }
    let ir = Rect::from_min_size(
        pos2(start_x, theme::snap_to_pixel(cy - icon_size * 0.5, ppp)),
        vec2(icon_size, icon_size),
    );
    icons::paint(painter, ir, Icon::MoreDots, fg);
    if has_text {
        painter.text(pos2(ir.right() + gap, cy), Align2::LEFT_CENTER, label, font_id, fg);
    }
    let resp = if effective_enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };
    paint_focus_ring_with_offset(ui, rect, radius, 1.0, p, &resp);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, effective_enabled, accessible_label.to_owned()));

    if effective_enabled && resp.clicked() {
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
    let menu_w = 168.0_f32;
    let row_h = theme::CONTROL_HEIGHT_MD;
    let est_h = (items.len() as f32 * (row_h + theme::SPACE_XS) + theme::SPACE_SM).max(48.0);
    let x = (rect.right() - menu_w).clamp(
        screen.left() + theme::SPACE_SM,
        (screen.right() - menu_w - theme::SPACE_SM).max(screen.left() + theme::SPACE_SM),
    );
    let y = if rect.bottom() + theme::SPACE_XS + est_h <= screen.bottom() - theme::SPACE_SM {
        rect.bottom() + theme::SPACE_XS
    } else {
        (rect.top() - est_h - theme::SPACE_XS).max(screen.top() + theme::SPACE_SM)
    };

    let mut chosen: Option<&'a str> = None;
    let mut first_enabled: Option<Id> = None;
    let inner_r = p.compact_radius();
    let area_resp = egui::Area::new(this_id.with("popup"))
        .fixed_pos(pos2(x, y))
        .order(egui::Order::Foreground)
        .show(&ctx, |ui| {
            Frame::default()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, if p.is_dark { p.border } else { p.border_subtle }))
                .corner_radius(radius)
                .inner_margin(Margin::same(theme::SPACE_XS as i8))
                .shadow(Shadow {
                    offset: [0, 8],
                    blur: 22,
                    spread: 0,
                    color: Color32::from_black_alpha(if p.is_dark { 105 } else { 36 }),
                })
                .show(ui, |ui| {
                    ui.set_width(menu_w - theme::SPACE_SM);
                    ui.spacing_mut().item_spacing.y = theme::SPACE_XS;
                    for item in items {
                        let (r, b) = ui.allocate_exact_size(
                            vec2(ui.available_width(), row_h),
                            if item.enabled { Sense::click() } else { Sense::hover() },
                        );
                        let item_pressed = item.enabled && b.is_pointer_button_down_on();
                        let row_fill = if !item.enabled {
                            Color32::TRANSPARENT
                        } else if item_pressed {
                            if item.danger {
                                theme::blend(p.danger_soft, p.danger, if p.is_dark { 0.16 } else { 0.12 })
                            } else {
                                p.control_pressed()
                            }
                        } else if b.hovered() {
                            if item.danger { p.danger_soft } else { p.control_hover() }
                        } else {
                            Color32::TRANSPARENT
                        };
                        let row_fg = if !item.enabled {
                            p.faint
                        } else if item.danger {
                            let bg_ref = if row_fill == Color32::TRANSPARENT { p.surface } else { row_fill };
                            theme::readable_on(bg_ref, p.danger)
                        } else {
                            p.text
                        };
                        let row_cy = theme::snap_to_pixel(r.center().y, ppp);
                        if row_fill != Color32::TRANSPARENT {
                            ui.painter().rect_filled(r, inner_r, row_fill);
                        }
                        ui.painter().rect_stroke(r, inner_r, focus_stroke(p, &b), StrokeKind::Inside);
                        if item.enabled && first_enabled.is_none() {
                            first_enabled = Some(b.id);
                        }
                        let ir = Rect::from_min_size(
                            pos2(r.left() + theme::SPACE_SM, theme::snap_to_pixel(row_cy - 7.0, ppp)),
                            vec2(14.0, 14.0),
                        );
                        icons::paint(ui.painter(), ir, item.icon, row_fg);
                        ui.painter().text(
                            pos2(ir.right() + theme::SPACE_SM, row_cy),
                            Align2::LEFT_CENTER,
                            item.label,
                            TextToken::Aux.font_id(&ctx),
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
            ui.add_space(theme::SPACE_SM);
            hairline(ui, p);
            ui.add_space(theme::SPACE_MD);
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
        // R10 fixed launch CTA is left; keep informational banners away from top-right customization.
        .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-theme::SPACE_LG, -theme::SPACE_LG))
        .interactable(false)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            ui.set_max_width(380.0);
            for (level, text) in toasts.iter().rev().take(4).rev() {
                banner(ui, p, *level, text);
                ui.add_space(theme::SPACE_SM);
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
    fn r13_motion_blends_transparency_and_preserves_endpoints() {
        let opaque=theme::rgb(0x32,0x74,0xd0);
        assert_eq!(motion_color(Color32::TRANSPARENT,opaque,0.0),Color32::TRANSPARENT);
        assert_eq!(motion_color(Color32::TRANSPARENT,opaque,1.0),opaque);
        let half=motion_color(Color32::TRANSPARENT,opaque,0.5);
        assert_eq!(half.a(),128);
        assert_eq!(half.r(),opaque.r()/2);
        assert_eq!(half.b(),opaque.b()/2);
    }

    #[test]
    fn r13_shared_button_paint_moves_through_actual_pointer_states() {
        let ctx=test_ctx();
        let p=theme::for_mode(ThemeMode::Light);
        let mut appearance=AppearanceSettings::default();
        theme::apply_visuals(&ctx,ThemeMode::Light,&appearance);
        let screen=Rect::from_min_size(Pos2::ZERO,vec2(320.0,160.0));
        let frame=|t:f64,events:Vec<egui::Event>,selected:bool| {
            let mut result=(Rect::NOTHING,Color32::TRANSPARENT,false,false);
            let mut o=ctx.run_ui(RawInput{screen_rect:Some(screen),time:Some(t),events,..Default::default()}, |ui| {
                let (r,resp)=ui.allocate_exact_size(vec2(92.0,32.0),Sense::click());
                let (fill,_,_)=animated_button_visuals(ui,&resp,&p,ButtonVariant::Choice,selected,true,resp.hovered(),resp.is_pointer_button_down_on());
                ui.painter().rect_filled(r,p.control_radius(),fill);
                result=(r,fill,resp.hovered(),resp.is_pointer_button_down_on());
            });
            o.textures_delta.clear();result
        };
        let (r,idle,_,_)=frame(0.0,vec![],false);
        let pt=r.center();
        let _=frame(0.02,vec![egui::Event::PointerMoved(pt)],false);
        let (_,hover,hov,_)=frame(0.25,vec![egui::Event::PointerMoved(pt)],false);
        assert!(hov);assert_ne!(idle,hover);
        let down=egui::Event::PointerButton{pos:pt,button:egui::PointerButton::Primary,pressed:true,modifiers:egui::Modifiers::NONE};
        let _=frame(0.26,vec![down],false);
        let (_,pressed,_,is_down)=frame(0.45,vec![],false);
        assert!(is_down);assert_ne!(pressed,hover);
        let up=egui::Event::PointerButton{pos:pt,button:egui::PointerButton::Primary,pressed:false,modifiers:egui::Modifiers::NONE};
        let _=frame(0.46,vec![up],true);
        let (_,selected,_,_)=frame(0.80,vec![egui::Event::PointerGone],true);
        assert_ne!(selected,idle);
        appearance.motion=startrail_core::model::MotionPreference::Reduced;
        theme::apply_visuals(&ctx,ThemeMode::Light,&appearance);
        let (_,instant,hovered,pressed)=frame(0.81,vec![egui::Event::PointerGone],false);
        assert_eq!(instant,button_visuals(&p,ButtonVariant::Choice,false,true,hovered,pressed).0);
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
        let w = ctx.fonts_mut(|f| f.layout_no_wrap(shown.clone(), TextToken::Body.font_id_static(), Color32::WHITE).size().x);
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
    fn typography_helpers_use_semantic_sizes_weights_and_line_heights() {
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
                let token = match t.galley.job.text.as_str() {
                    "正文内容" => TextToken::Body,
                    "辅助说明" => TextToken::Aux,
                    "铸星协议 · 测试实例" => TextToken::HeroTitle,
                    "当前选中实例" => TextToken::SectionTitle,
                    "实例卡片" => TextToken::CardTitle,
                    _ => continue,
                };
                let first = t.galley.job.sections.first().unwrap();
                assert_eq!(first.format.font_id, token.font_id(&ctx));
                assert_eq!(first.format.line_height, Some(token.line_height()));
                found += 1;
            }
        }
        assert_eq!(found, 5);
        assert_eq!(font_id(theme::fonts::CARD_TITLE_SIZE, true), TextToken::CardTitle.font_id(&ctx));
        assert_eq!(font_id(theme::fonts::BODY_SIZE, false).family, egui::FontFamily::Proportional);
    }

    #[test]
    fn shared_buttons_segments_toggle_slider_and_dropdown_states_work() {
        let ctx = test_ctx();
        theme::apply_visuals(&ctx, ThemeMode::Dark, &AppearanceSettings::default());
        let p = theme::for_mode(ThemeMode::Dark);
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(640.0, 480.0));

        let mut on = false;
        let mut slider_val = 50.0_f32;
        let mut seg = 0_u8;
        let mut current = "fabric";
        let options = [("vanilla", "原版"), ("fabric", "Fabric"), ("neoforge", "NeoForge")];

        let mut out = ctx.run_ui(RawInput { screen_rect: Some(rect), ..Default::default() }, |ui| {
            assert!(!primary_btn(ui, &p, "启动", false));
            assert!(!secondary_btn(ui, &p, "取消", true));
            assert!(!subtle_btn(ui, &p, "重置", true));
            assert!(!danger_btn(ui, &p, "删除", true));
            assert!(!choice_btn(ui, &p, "选项 A", true, true));
            assert!(!icon_btn(ui, &p, Icon::Edit, "编辑", false, true));
            let _ = segmented_tabs(ui, &p, &options, current);
            let _ = segmented_control(ui, &p, &[(0_u8, "标准"), (1_u8, "精简")], &mut seg, true);
            let _ = toggle_switch(ui, &p, &mut on, "隔离版本目录", true);
            let _ = styled_slider(ui, &p, &mut slider_val, 0.0..=100.0, Some(10.0), "内存", Some("50%"), true);
            if let Some(next) = dropdown(ui, &p, "test-loader-dd", &options, current, 160.0, true) {
                current = next;
            }
        });
        out.textures_delta.clear();
        assert!(!on && seg == 0 && (slider_val - 50.0).abs() < 0.01 && current == "fabric");

        // 键盘交互：Toggle 切换、Slider 方向键调节、Dropdown 展开并选中。
        let key = |k| egui::Event::Key {
            key: k,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let mut toggle_val = false;
        let ctx_t = test_ctx();
        let mut input = RawInput { screen_rect: Some(rect), focused: true, ..Default::default() };
        input.events.push(key(egui::Key::Tab));
        let mut out = ctx_t.run_ui(input.clone(), |ui| {
            let _ = toggle_switch(ui, &p, &mut toggle_val, "自动检测 Java", true);
        });
        out.textures_delta.clear();
        assert!(!toggle_val);
        input.events.clear();
        input.events.push(key(egui::Key::Enter));
        let mut out = ctx_t.run_ui(input, |ui| {
            let changed = toggle_switch(ui, &p, &mut toggle_val, "自动检测 Java", true);
            assert!(changed);
        });
        out.textures_delta.clear();
        assert!(toggle_val);

        let mut sval = 40.0_f32;
        let ctx_s = test_ctx();
        let mut s_input = RawInput { screen_rect: Some(rect), focused: true, ..Default::default() };
        s_input.events.push(key(egui::Key::Tab));
        let mut out = ctx_s.run_ui(s_input.clone(), |ui| {
            let _ = styled_slider(ui, &p, &mut sval, 0.0..=100.0, Some(10.0), "亮度", Some("40%"), true);
        });
        out.textures_delta.clear();
        s_input.events.clear();
        s_input.events.push(key(egui::Key::ArrowRight));
        let mut out = ctx_s.run_ui(s_input.clone(), |ui| {
            assert!(styled_slider(ui, &p, &mut sval, 0.0..=100.0, Some(10.0), "亮度", Some("40%"), true));
        });
        out.textures_delta.clear();
        assert!((sval - 50.0).abs() < 0.01);
        s_input.events.clear();
        s_input.events.push(key(egui::Key::End));
        let mut out = ctx_s.run_ui(s_input, |ui| {
            assert!(styled_slider(ui, &p, &mut sval, 0.0..=100.0, Some(10.0), "亮度", Some("50%"), true));
        });
        out.textures_delta.clear();
        assert!((sval - 100.0).abs() < 0.01);

        let ctx_d = test_ctx();
        let mut dd_input = RawInput { screen_rect: Some(rect), focused: true, ..Default::default() };
        let mut picked = None;
        dd_input.events.push(key(egui::Key::Tab));
        let mut out = ctx_d.run_ui(dd_input.clone(), |ui| {
            picked = dropdown_accessible(ui, &p, "dd-kbd", &options, "vanilla", "加载器选择", 160.0, true);
        });
        out.textures_delta.clear();
        assert_eq!(picked, None);
        dd_input.events.clear();
        dd_input.events.push(key(egui::Key::Enter));
        let mut out = ctx_d.run_ui(dd_input.clone(), |ui| {
            picked = dropdown_accessible(ui, &p, "dd-kbd", &options, "vanilla", "加载器选择", 160.0, true);
        });
        out.textures_delta.clear();
        assert_eq!(picked, None);
        dd_input.events.clear();
        let mut out = ctx_d.run_ui(dd_input.clone(), |ui| {
            picked = dropdown_accessible(ui, &p, "dd-kbd", &options, "vanilla", "加载器选择", 160.0, true);
        });
        out.textures_delta.clear();
        assert_eq!(picked, None);
        assert!(ctx_d.memory(|m| m.focused()).is_some(), "打开下拉列表后应聚焦当前选项");
        dd_input.events.push(key(egui::Key::Enter));
        let mut out = ctx_d.run_ui(dd_input, |ui| {
            picked = dropdown_accessible(ui, &p, "dd-kbd", &options, "vanilla", "加载器选择", 160.0, true);
        });
        out.textures_delta.clear();
        assert_eq!(picked, Some("vanilla"));
    }
}
