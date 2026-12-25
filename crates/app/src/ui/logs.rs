//! 运行日志与进程状态视图；由 LaunchProvider 真实提供日志与进程列表。

use super::helpers::format_time_ms;
use super::widgets::{self, BannerLevel};
use super::worker::RequestKind;
use super::StarTrailApp;
use egui::{RichText, Ui};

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

        widgets::section_panel(ui, &p, &format!("运行中进程 ({})", self.running.len()), |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::ghost_btn(ui, &p, "↻ 刷新", !self.busy(RequestKind::Poll)) {
                        self.refresh_poll(ctx);
                    }
                    if widgets::ghost_btn(ui, &p, "清空日志", true) {
                        self.service.launcher.clear_logs();
                        self.logs.clear();
                        self.notify(BannerLevel::Ok, "已清空启动器日志缓冲区");
                    }
                });
            });
            if self.running.is_empty() {
                widgets::empty_state(ui, &p, "◌", "当前没有运行中的游戏进程", "在首页启动实例后，这里会显示 PID、启动时间与停止按钮。");
            } else {
                for proc in self.running.clone() {
                    widgets::card_frame(&p, false).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let name = self.instances.iter().find(|i| i.id == proc.instance_id)
                                .map(|i| i.name.clone()).unwrap_or_else(|| proc.instance_id.clone());
                            ui.label(RichText::new(name).strong().color(p.text));
                            widgets::badge(ui, &p, format!("PID {}", proc.pid), Some(p.ok));
                            widgets::faint(ui, &p, format!("启动于 {}", format_time_ms(proc.started_at)));
                            if let Some(code) = proc.exit_code {
                                widgets::badge(ui, &p, format!("退出码 {code}"), Some(p.faint));
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if proc.running && widgets::danger_btn(ui, &p, "停止", !self.busy(RequestKind::Stop)) {
                                    self.stop_instance(ctx, &proc.instance_id);
                                }
                            });
                        });
                    });
                    ui.add_space(4.0);
                }
            }
        });

        ui.add_space(10.0);
        widgets::section_panel(ui, &p, &format!("日志 ({})", self.logs.len()), |ui| {
            ui.horizontal_wrapped(|ui| {
                for (val, label) in [("all", "全部"), ("info", "信息"), ("warn", "警告"), ("error", "错误")] {
                    let active = self.logs_ui.level == val;
                    let txt = if active { format!("● {label}") } else { label.to_owned() };
                    if widgets::ghost_btn(ui, &p, &txt, !active) {
                        self.logs_ui.level = val.into();
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("关键字").color(p.muted));
                ui.text_edit_singleline(&mut self.logs_ui.filter);
                ui.checkbox(&mut self.logs_ui.only_selected, "仅当前实例");
            });
            let q = self.logs_ui.filter.trim().to_ascii_lowercase();
            let sel = self.selected_instance.clone();
            let entries: Vec<_> = self.logs.iter().filter(|e| {
                let level_ok = self.logs_ui.level == "all" || e.level.eq_ignore_ascii_case(&self.logs_ui.level);
                let text_ok = q.is_empty() || e.text.to_ascii_lowercase().contains(&q);
                let inst_ok = !self.logs_ui.only_selected || sel.as_deref().map(|s| s == e.instance_id).unwrap_or(true);
                level_ok && text_ok && inst_ok
            }).cloned().collect();
            if entries.is_empty() {
                widgets::empty_state(ui, &p, "▤", "暂无日志", "启动游戏或执行任务后，真实输出会实时显示在此处。");
                return;
            }
            egui::ScrollArea::vertical()
                .max_height(480.0)
                .stick_to_bottom(self.logs_ui.follow)
                .show(ui, |ui| {
                    ui.style_mut().visuals.extreme_bg_color = p.bg;
                    for e in entries.iter().take(600) {
                        let color = match e.level.as_str() {
                            "error" => p.danger,
                            "warn" => p.warn,
                            "debug" => p.faint,
                            _ => p.text,
                        };
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(format_time_ms(e.timestamp)).size(11.0).color(p.faint));
                            ui.label(RichText::new(&e.source).size(11.0).color(p.accent));
                            ui.label(RichText::new(&e.text).size(12.0).color(color));
                        });
                    }
                });
        });
    }
}
