//! 运行日志与进程状态视图：进程实时卡片 + 嵌入式深色/高对比终端日志流。

use super::helpers::format_time_ms;
use super::icons::{self, Icon};
use super::widgets::{self, BannerLevel};
use super::worker::RequestKind;
use super::StarTrailApp;
use egui::{CornerRadius, Frame, Margin, RichText, Stroke, Ui};

#[derive(Default)]
pub struct LogsUi {
    pub filter: String,
    pub level: String,
    pub follow: bool,
    pub only_selected: bool,
}

impl StarTrailApp {
    pub(super) fn draw_logs(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        if self.logs_ui.level.is_empty() {
            self.logs_ui.level = "all".into();
        }
        self.logs_ui.follow = true;

        widgets::section_card(
            ui,
            &p,
            Icon::Play,
            &format!("运行中进程 ({})", self.active_running_count()),
            self,
            |app, ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if icons::compact_button(ui, Icon::Refresh, "刷新", &p, false, !app.busy(RequestKind::Poll)) {
                    app.refresh_poll(ctx);
                }
                if icons::compact_button(ui, Icon::Trash, "清空日志", &p, false, true) {
                    app.service.launcher.clear_logs();
                    app.logs.clear();
                    app.notify(BannerLevel::Ok, "已清空启动器日志缓冲区");
                }
            },
            |app, ui| {
                if app.running.is_empty() {
                    widgets::empty_state(
                        ui,
                        &p,
                        Icon::Empty,
                        "当前没有运行中的游戏进程",
                        "在首页启动实例后，这里会实时显示 PID、启动时间与停止控制。",
                    );
                } else {
                    for proc in app.running.clone() {
                        widgets::card_frame(&p, proc.running).show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                let name = app
                                    .instances
                                    .iter()
                                    .find(|i| i.id == proc.instance_id)
                                    .map(|i| i.name.clone())
                                    .unwrap_or_else(|| proc.instance_id.clone());
                                ui.label(RichText::new(name).size(14.0).strong().color(p.text));
                                if !proc.running {
                                    widgets::badge(ui, &p, "已退出", None);
                                }
                                widgets::badge(
                                    ui,
                                    &p,
                                    format!("PID {}", proc.pid),
                                    if proc.running { Some(p.ok) } else { None },
                                );
                                widgets::faint(ui, &p, format!("启动于 {}", format_time_ms(proc.started_at)));
                                if let Some(code) = proc.exit_code {
                                    widgets::badge(
                                        ui,
                                        &p,
                                        format!("退出码 {code}"),
                                        if code == 0 { Some(p.ok) } else { Some(p.danger) },
                                    );
                                }
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if proc.running
                                        && widgets::danger_btn(ui, &p, "停止进程", !app.busy(RequestKind::Stop))
                                    {
                                        app.stop_instance(ctx, &proc.instance_id);
                                    }
                                });
                            });
                        });
                        ui.add_space(5.0);
                    }
                }
            },
        );

        ui.add_space(12.0);
        widgets::section_card(
            ui,
            &p,
            Icon::Terminal,
            &format!("日志 ({})", self.logs.len()),
            self,
            |app, ui| {
                if let Some(lvl) = widgets::segmented_tabs(
                    ui,
                    &p,
                    &[("all", "全部"), ("info", "信息"), ("warn", "警告"), ("error", "错误")],
                    &app.logs_ui.level,
                ) {
                    app.logs_ui.level = lvl.to_owned();
                }
            },
            |app, ui| {
                ui.horizontal_wrapped(|ui| {
                    icons::icon(ui, Icon::Search, 14.0, p.faint);
                    ui.add(
                        egui::TextEdit::singleline(&mut app.logs_ui.filter)
                            .hint_text("按关键字过滤日志输出…")
                            .desired_width(230.0),
                    );
                    ui.checkbox(&mut app.logs_ui.only_selected, "仅当前实例");
                });
                ui.add_space(8.0);
                let q = app.logs_ui.filter.trim().to_ascii_lowercase();
                let sel = app.selected_instance.clone();
                let entries: Vec<_> = app
                    .logs
                    .iter()
                    .filter(|e| {
                        let level_ok = app.logs_ui.level == "all" || e.level.eq_ignore_ascii_case(&app.logs_ui.level);
                        let text_ok = q.is_empty() || e.text.to_ascii_lowercase().contains(&q);
                        let inst_ok = !app.logs_ui.only_selected || sel.as_deref().map(|s| s == e.instance_id).unwrap_or(true);
                        level_ok && text_ok && inst_ok
                    })
                    .cloned()
                    .collect();
                if entries.is_empty() {
                    widgets::empty_state(
                        ui,
                        &p,
                        Icon::Terminal,
                        "暂无日志输出",
                        "启动游戏或执行任务后，启动命令与实时 stdout / stderr 会显示在此终端区域。",
                    );
                    return;
                }
                // 嵌入式终端视图容器，增强可读性与行间节奏
                Frame::default()
                    .fill(p.bg)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same((p.radius - 2.0).clamp(4.0, 12.0) as u8))
                    .inner_margin(Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .max_height(460.0)
                            .stick_to_bottom(app.logs_ui.follow)
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 4.0;
                                for e in entries.iter().take(600) {
                                    let (lvl_color, text_color) = match e.level.as_str() {
                                        "error" => (p.danger, p.danger),
                                        "warn" => (p.warn, p.warn),
                                        "debug" => (p.faint, p.faint),
                                        _ => (p.accent, p.text),
                                    };
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            RichText::new(format_time_ms(e.timestamp))
                                                .monospace()
                                                .size(11.0)
                                                .color(p.faint),
                                        );
                                        ui.label(
                                            RichText::new(format!("[{}]", e.source))
                                                .monospace()
                                                .size(11.0)
                                                .strong()
                                                .color(lvl_color),
                                        );
                                        ui.label(
                                            RichText::new(&e.text)
                                                .monospace()
                                                .size(11.8)
                                                .color(text_color),
                                        );
                                    });
                                }
                            });
                    });
            },
        );
    }
}
