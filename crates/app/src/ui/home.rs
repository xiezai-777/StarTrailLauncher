//! 启动主页：当前实例 Hero、实例卡片网格、目录摘要与任务面板。

use super::helpers::{format_bytes, format_time_ms, loader_label};
use super::widgets::{self, BannerLevel};
use super::worker::{Payload, RequestKind};
use super::{StarTrailApp};
use egui::{RichText, Ui};
use startrail_core::model::{Instance, InstanceDirSummary, TaskStatus};
use startrail_core::tasks::now_millis;

#[derive(Default)]
pub struct HomeUi {
    pub dir_summary: Option<InstanceDirSummary>,
    pub dir_summary_for: Option<String>,
}

impl StarTrailApp {
    pub(super) fn draw_home(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        let width = ui.available_width();
        let cols = if width < 640.0 { 1 } else if width < 1180.0 { 2 } else { 3 };

        if self.instances.is_empty() {
            widgets::section_panel(ui, &p, "开始使用星轨", |ui| {
                widgets::empty_state(ui, &p, "✧", "还没有游戏实例",
                    "创建实例并选择 Minecraft 版本；安装官方游戏文件后即可启动。启动器不捆绑任何游戏文件。");
                ui.vertical_centered(|ui| {
                    if widgets::primary_btn(ui, &p, "＋ 创建第一个实例", true) {
                        self.dialogs.open_instance_editor(None);
                    }
                });
            });
            self.draw_task_panel(ctx, ui, false);
            return;
        }

        if let Some(inst) = self.selected().cloned() {
            self.draw_hero(ctx, ui, &inst, false);
        }

        if !self.auth.signed_in {
            widgets::banner(ui, &p, BannerLevel::Warn,
                "尚未登录正版微软账号。星轨仅支持合法微软认证启动，不绕过 Minecraft 所有权；请先自行配置 Microsoft Client ID。");
        }

        widgets::section_panel(ui, &p, &format!("我的实例 ({})", self.instances.len()), |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::primary_btn(ui, &p, "＋ 新建实例", true) {
                        self.dialogs.open_instance_editor(None);
                    }
                    if widgets::ghost_btn(ui, &p, "下载中心", true) {
                        self.page = super::Page::Download;
                    }
                });
            });
            let ids: Vec<String> = self.instances.iter().map(|i| i.id.clone()).collect();
            for chunk in ids.chunks(cols) {
                ui.horizontal(|ui| {
                    for id in chunk {
                        ui.vertical(|ui| {
                            ui.set_width((ui.available_width() / chunk.len() as f32).max(180.0));
                            if let Some(inst) = self.instances.iter().find(|i| &i.id == id).cloned() {
                                self.draw_instance_card(ctx, ui, &inst);
                            }
                        });
                    }
                });
                ui.add_space(4.0);
            }
            widgets::faint(ui, &p, "点击卡片选中，点击卡片内按钮执行操作；Ctrl+1–5 切换页面。");
        });

        ui.add_space(10.0);
        self.draw_task_panel(ctx, ui, true);
    }

    fn draw_hero(&mut self, ctx: &egui::Context, ui: &mut Ui, inst: &Instance, compact: bool) {
        let p = self.palette;
        widgets::card_frame(&p, true).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.vertical(|ui| {
                    ui.set_min_width(220.0);
                    widgets::section_label(ui, &p, "当前实例 · SELECTED");
                    ui.label(RichText::new(&inst.name).size(22.0).strong().color(p.text));
                    ui.horizontal_wrapped(|ui| {
                        widgets::badge(ui, &p, format!("MC {}", inst.version_id), Some(p.accent));
                        widgets::badge(ui, &p, loader_label(inst.loader), None);
                        widgets::badge(ui, &p, format!("{} MiB 内存", inst.memory_mb), None);
                        widgets::badge(ui, &p,
                            if inst.game_dir_mode == "isolated" { "独立游戏目录" } else { "共享 .minecraft" },
                            None);
                        if self.version_installed(&inst.version_id) {
                            widgets::badge(ui, &p, "版本已安装", Some(p.ok));
                        } else {
                            widgets::badge(ui, &p, "版本待安装", Some(p.warn));
                        }
                        if self.is_running(&inst.id) {
                            widgets::badge(ui, &p, "● 运行中", Some(p.ok));
                        }
                    });
                    widgets::faint(ui, &p, format!("最近启动：{}", format_time_ms(inst.last_played.unwrap_or(0))));
                    if let Some(sum) = &self.home.dir_summary {
                        widgets::faint(ui, &p, format!(
                            "独立目录摘要：{} 个文件 · {} · {} 个模组{}",
                            sum.file_count, format_bytes(sum.total_bytes), sum.mod_count,
                            if sum.has_saves { " · 含存档" } else { "" }
                        ));
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                    ui.vertical(|ui| {
                        let running = self.is_running(&inst.id);
                        if running {
                            if widgets::danger_btn(ui, &p, "■ 停止游戏", !self.busy(RequestKind::Stop)) {
                                self.stop_instance(ctx, &inst.id);
                            }
                        } else if widgets::primary_btn(ui, &p, "▶ 启动游戏", !self.busy(RequestKind::Launch)) {
                            self.launch_instance(ctx, inst);
                        }
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            if !self.version_installed(&inst.version_id)
                                && widgets::primary_btn(ui, &p, "安装 MC / 加载器", !self.busy(RequestKind::VersionInstall))
                            {
                                self.install_for_instance(ctx, inst);
                            }
                            if widgets::ghost_btn(ui, &p, "编辑", true) {
                                self.dialogs.open_instance_editor(Some(inst));
                            }
                            if widgets::ghost_btn(ui, &p, "克隆", true) {
                                self.dialogs.open_clone(inst.id.clone(), inst.name.clone());
                            }
                            if widgets::ghost_btn(ui, &p, "游戏目录", !self.busy(RequestKind::OpenLocal)) {
                                self.open_instance_dir(ctx, &inst.id);
                            }
                            if widgets::ghost_btn(ui, &p, "删除", true) {
                                self.dialogs.open_delete_instance(inst.id.clone(), inst.name.clone());
                            }
                        });
                    });
                });
            });
            if !compact {
                widgets::faint(ui, &p, "启动将调用真实 LaunchProvider；若缺少 Java、版本文件或正版凭据，会如实显示服务返回的错误。");
            }
        });
    }

    fn draw_instance_card(&mut self, ctx: &egui::Context, ui: &mut Ui, inst: &Instance) {
        let p = self.palette;
        let selected = self.selected_instance.as_deref() == Some(inst.id.as_str());
        widgets::card_frame(&p, selected).show(ui, |ui| {
            ui.set_width(ui.available_width().max(180.0));
            let select_btn = egui::Button::new(RichText::new(&inst.name).strong().color(p.text).size(14.0))
                .fill(egui::Color32::TRANSPARENT)
                .stroke(egui::Stroke::NONE)
                .frame(false);
            if ui.add(select_btn).clicked() {
                self.select_instance(ctx, &inst.id);
            }
            ui.horizontal_wrapped(|ui| {
                widgets::badge(ui, &p, &inst.version_id, Some(p.accent));
                widgets::badge(ui, &p, loader_label(inst.loader), None);
                if !self.version_installed(&inst.version_id) {
                    widgets::badge(ui, &p, "未安装", Some(p.warn));
                }
            });
            widgets::faint(ui, &p, if self.is_running(&inst.id) {
                "● 运行中".to_owned()
            } else {
                format!("{} MiB · {}", inst.memory_mb, if inst.game_dir_mode == "isolated" { "独立目录" } else { "共享目录" })
            });
            ui.horizontal_wrapped(|ui| {
                let running = self.is_running(&inst.id);
                if running {
                    if widgets::danger_btn(ui, &p, "停止", !self.busy(RequestKind::Stop)) {
                        self.stop_instance(ctx, &inst.id);
                    }
                } else if widgets::primary_btn(ui, &p, "启动", !self.busy(RequestKind::Launch)) {
                    self.launch_instance(ctx, inst);
                }
                if widgets::ghost_btn(ui, &p, "编辑", true) {
                    self.selected_instance = Some(inst.id.clone());
                    self.dialogs.open_instance_editor(Some(inst));
                }
                if widgets::ghost_btn(ui, &p, "克隆", true) {
                    self.dialogs.open_clone(inst.id.clone(), inst.name.clone());
                }
                if widgets::ghost_btn(ui, &p, "删除", true) {
                    self.dialogs.open_delete_instance(inst.id.clone(), inst.name.clone());
                }
            });
        });
        ui.add_space(6.0);
    }

    pub(super) fn select_instance(&mut self, ctx: &egui::Context, id: &str) {
        self.selected_instance = Some(id.to_owned());
        self.home.dir_summary = None;
        self.home.dir_summary_for = Some(id.to_owned());
        let svc = self.service.clone();
        let id = id.to_owned();
        self.dispatch(ctx, RequestKind::DirSummary, move || {
            Ok(Payload::DirSummary(svc.instance_dir_summary(&id)?))
        });
    }

    pub(super) fn launch_instance(&mut self, ctx: &egui::Context, inst: &Instance) {
        let svc = self.service.clone();
        let inst = inst.clone();
        let token = svc.store.get_auth().and_then(|a| {
            (a.expires_at > now_millis() + 30_000).then_some(a.access_token)
        });
        self.dispatch(ctx, RequestKind::Launch, move || {
            let res = svc.launcher.launch(&svc.store, &inst, token.as_deref())?;
            Ok(Payload::Launch(res))
        });
    }

    pub(super) fn stop_instance(&mut self, ctx: &egui::Context, id: &str) {
        let svc = self.service.clone();
        let id = id.to_owned();
        self.dispatch(ctx, RequestKind::Stop, move || Ok(Payload::Stop(svc.launcher.stop(&id))));
    }

    pub(super) fn install_for_instance(&mut self, ctx: &egui::Context, inst: &Instance) {
        let svc = self.service.clone();
        let v = inst.version_id.clone();
        let loader = inst.loader;
        let lv = inst.loader_version.clone();
        self.dispatch(ctx, RequestKind::VersionInstall, move || {
            let task = svc.manifests.install_version(&v, loader, lv)?;
            Ok(Payload::Unit(format!("已加入安装队列：{} ({})", task.title, task.id)))
        });
    }

    pub(super) fn open_instance_dir(&mut self, ctx: &egui::Context, id: &str) {
        let root = self.service.store.paths().root().to_path_buf();
        let Ok(target) = self.service.store.paths().instance_dir(id) else {
            self.notify_err("实例目录路径不安全");
            return;
        };
        self.dispatch(ctx, RequestKind::OpenLocal, move || {
            super::platform::open_local_dir(&root, &target).map_err(startrail_core::error::CoreError::Http)?;
            Ok(Payload::Unit("已请求系统打开实例目录".into()))
        });
    }

    pub(super) fn open_data_dir(&mut self, ctx: &egui::Context) {
        let root = self.service.store.paths().root().to_path_buf();
        self.dispatch(ctx, RequestKind::OpenLocal, move || {
            super::platform::open_local_dir(&root, &root).map_err(startrail_core::error::CoreError::Http)?;
            Ok(Payload::Unit("已请求系统打开数据目录".into()))
        });
    }

    /// 任务列表：进度、错误、取消、重试、清除；严格反映 core 契约状态。
    pub(super) fn draw_task_panel(&mut self, _ctx: &egui::Context, ui: &mut Ui, compact: bool) {
        let p = self.palette;
        widgets::section_panel(ui, &p, &format!("任务列表 ({})", self.tasks.len()), |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::ghost_btn(ui, &p, "全部取消", self.active_task_count() > 0) {
                        self.service.tasks.cancel_all();
                        self.notify(BannerLevel::Warn, "已向所有可取消任务发送取消请求");
                    }
                    if widgets::ghost_btn(ui, &p, "清除已完成", !self.tasks.is_empty()) {
                        self.service.tasks.clear_finished();
                        self.tasks = self.service.tasks.list();
                    }
                });
            });
            if self.tasks.is_empty() {
                widgets::empty_state(ui, &p, "◌", "暂无任务", "安装版本、下载模组或导入整合包时，进度与错误会显示在这里。");
                return;
            }
            egui::ScrollArea::vertical().max_height(if compact { 240.0 } else { 420.0 }).show(ui, |ui| {
                let tasks: Vec<_> = self.tasks.iter().rev().take(80).cloned().collect();
                for task in tasks {
                    widgets::card_frame(&p, false).show(ui, |ui| {
                        let color = match task.status {
                            TaskStatus::Done => p.ok,
                            TaskStatus::Error => p.danger,
                            TaskStatus::Cancelled => p.faint,
                            TaskStatus::Running | TaskStatus::Queued => p.accent,
                        };
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(super::helpers::task_kind_label(task.kind)).size(11.0).color(color));
                            ui.label(RichText::new(&task.title).strong().color(p.text));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(RichText::new(super::helpers::task_status_label(task.status)).size(11.5).color(color));
                            });
                        });
                        if task.status == TaskStatus::Running || task.status == TaskStatus::Done {
                            let pct = task.progress.clamp(0.0, 100.0) / 100.0;
                            ui.add(egui::ProgressBar::new(pct).desired_width(f32::INFINITY).show_percentage());
                        }
                        widgets::faint(ui, &p, format!("{} · {}", task.message,
                            if task.total_bytes > 0 {
                                format!("{} / {}", format_bytes(task.done_bytes), format_bytes(task.total_bytes))
                            } else { String::new() }));
                        if let Some(err) = &task.error {
                            widgets::banner(ui, &p, BannerLevel::Error, err);
                        }
                        ui.horizontal(|ui| {
                            let cancelable = matches!(task.status, TaskStatus::Queued | TaskStatus::Running) && task.cancellable;
                            if cancelable && widgets::ghost_btn(ui, &p, "取消", true) {
                                if !self.service.tasks.cancel(&task.id) {
                                    self.notify_err("该任务当前无法取消（core 拒绝）");
                                }
                            }
                            let retryable = matches!(task.status, TaskStatus::Error | TaskStatus::Cancelled) && task.retryable;
                            if retryable && widgets::ghost_btn(ui, &p, "重试", true) {
                                if self.service.tasks.retry(&task.id).is_none() {
                                    self.notify_err("该任务当前无法重试（core 拒绝）");
                                }
                            }
                        });
                    });
                    ui.add_space(4.0);
                }
            });
        });
    }
}
