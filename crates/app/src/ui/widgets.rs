//! 原创中文界面基础控件：卡片、横幅、徽章、空态、提示条。

use super::theme::Palette;
use egui::{Align2, Color32, CornerRadius, Frame, Margin, RichText, Stroke, Ui, Vec2};

pub fn card_frame(p: &Palette, selected: bool) -> Frame {
    Frame::default()
        .fill(if selected { p.surface_alt } else { p.surface })
        .stroke(Stroke::new(
            if selected { 1.6 } else { 1.0 },
            if selected { p.accent } else { p.border },
        ))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 10))
}

pub fn panel_frame(p: &Palette) -> Frame {
    Frame::default()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(14, 12))
}

pub fn modal_frame(p: &Palette) -> Frame {
    Frame::default()
        .fill(p.surface)
        .stroke(Stroke::new(1.4, p.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(18, 16))
        .shadow(egui::Shadow {
            offset: [0, 8],
            blur: 16,
            spread: 0,
            color: Color32::from_black_alpha(70),
        })
}

pub fn title(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(RichText::new(text).size(18.0).strong().color(p.text));
}

pub fn section_label(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(RichText::new(text).size(11.0).strong().color(p.faint));
}

pub fn muted(ui: &mut Ui, p: &Palette, text: impl Into<String>) {
    ui.label(RichText::new(text.into()).size(12.5).color(p.muted));
}

pub fn faint(ui: &mut Ui, p: &Palette, text: impl Into<String>) {
    ui.label(RichText::new(text.into()).size(11.5).color(p.faint));
}

pub fn badge(ui: &mut Ui, p: &Palette, text: impl Into<String>, color: Option<Color32>) {
    let c = color.unwrap_or(p.muted);
    ui.label(RichText::new(text.into()).size(11.5).color(c));
}

pub fn primary_btn(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> bool {
    let btn = egui::Button::new(RichText::new(label).strong().color(Color32::WHITE))
        .fill(if enabled { p.accent } else { p.border })
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(7));
    ui.add_enabled(enabled, btn).clicked()
}

pub fn danger_btn(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> bool {
    let btn = egui::Button::new(RichText::new(label).strong().color(Color32::WHITE))
        .fill(if enabled { p.danger } else { p.border })
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(7));
    ui.add_enabled(enabled, btn).clicked()
}

pub fn ghost_btn(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> bool {
    let btn = egui::Button::new(RichText::new(label).color(p.text))
        .fill(p.surface_alt)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(7));
    ui.add_enabled(enabled, btn).clicked()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BannerLevel {
    Info,
    Ok,
    Warn,
    Error,
}

pub fn banner(ui: &mut Ui, p: &Palette, level: BannerLevel, text: &str) {
    let (fill, fg, tag) = match level {
        BannerLevel::Info => (p.accent_soft, p.accent, "提示"),
        BannerLevel::Ok => (p.accent_soft, p.ok, "完成"),
        BannerLevel::Warn => (p.surface_alt, p.warn, "注意"),
        BannerLevel::Error => (p.surface_alt, p.danger, "错误"),
    };
    Frame::default()
        .fill(fill)
        .stroke(Stroke::new(1.0, fg))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(tag).strong().color(fg));
                ui.label(RichText::new(text).color(p.text));
            });
        });
}

pub fn empty_state(ui: &mut Ui, p: &Palette, icon: &str, head: &str, hint: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space(18.0);
        ui.label(RichText::new(icon).size(26.0).color(p.accent));
        ui.add_space(4.0);
        ui.label(RichText::new(head).size(15.0).strong().color(p.text));
        ui.add_space(3.0);
        ui.label(RichText::new(hint).size(12.0).color(p.faint));
        ui.add_space(18.0);
    });
}

pub fn chip(ui: &mut Ui, p: &Palette, ok: bool, label: &str) {
    let c = if ok { p.ok } else { p.warn };
    ui.horizontal(|ui| {
        ui.label(RichText::new("●").size(9.0).color(c));
        ui.label(RichText::new(label).size(12.0).color(c));
    });
}

pub fn section_panel(
    ui: &mut Ui,
    p: &Palette,
    title_text: &str,
    body: impl FnOnce(&mut Ui),
) {
    panel_frame(p).show(ui, |ui| {
        title(ui, p, title_text);
        ui.separator();
        body(ui);
    });
}

/// 居中模态窗：返回是否应关闭弹窗（关闭按钮或内容区确认）。
#[allow(deprecated)]
pub fn modal_window(
    ctx: &egui::Context,
    p: &Palette,
    id: &str,
    heading: &str,
    body: impl FnOnce(&mut Ui, &Palette, &mut bool),
) -> bool {
    let mut closed = false;
    egui::Modal::new(egui::Id::new(id)).show(ctx, |ui| {
        modal_frame(p).show(ui, |ui| {
            ui.horizontal(|ui| {
                title(ui, p, heading);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ghost_btn(ui, p, "关闭 ✕", true) {
                        closed = true;
                    }
                });
            });
            ui.separator();
            ui.add_space(4.0);
            body(ui, p, &mut closed);
        });
    });
    closed
}

#[allow(deprecated)]
pub fn toast_area(ctx: &egui::Context, p: &Palette, toasts: &[(BannerLevel, String)]) {
    if toasts.is_empty() {
        return;
    }
    egui::Area::new(egui::Id::new("startrail-toasts"))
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
