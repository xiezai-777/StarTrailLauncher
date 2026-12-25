//! 版本管理：官方清单分段筛选、已安装版本加载器图形标记与校验/删除、加载器元数据与安装。

use super::theme::typography::TextToken;
use super::helpers::{filter_manifest, format_time_ms, loader_label};
use super::icons::{self, Icon};
use super::theme::Palette;
use super::widgets::{self, BannerLevel};
use super::worker::{Payload, RequestKind};
use super::StarTrailApp;
use egui::{Sense, Ui, vec2};
use startrail_core::model::{LoaderListResult, LoaderType};

#[derive(Default)]
pub struct VersionsUi {
    pub kind: String,
    pub filter: String,
    pub install_target: Option<String>,
    pub install_loader: LoaderType,
    pub loader_version: String,
    pub loader_list: Option<LoaderListResult>,
    pub loader_error: Option<String>,
}

impl StarTrailApp {
    pub(super) fn draw_versions(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        if self.versions.kind.is_empty() {
            self.versions.kind = "release".into();
        }

        widgets::section_card(
            ui,
            &p,
            Icon::Versions,
            "官方版本清单",
            self,
            |app, ui| {
                if icons::compact_button(ui, Icon::Refresh, "刷新清单", &p, false, !app.busy(RequestKind::Manifest)) {
                    let svc = app.service.clone();
                    app.dispatch(ctx, RequestKind::Manifest, move || {
                        Ok(Payload::Manifest(svc.manifests.fetch_manifest(true)?))
                    });
                }
            },
            |app, ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if let Some(k) = widgets::segmented_tabs(
                        ui,
                        &p,
                        &[("release", "正式版"), ("snapshot", "快照"), ("all", "全部")],
                        &app.versions.kind,
                    ) {
                        app.versions.kind = k.to_owned();
                    }
                    icons::icon(ui, Icon::Search, 14.0, p.faint);
                    ui.add(
                        egui::TextEdit::singleline(&mut app.versions.filter)
                            .hint_text("按版本号筛选，如 1.21")
                            .desired_width(180.0),
                    );
                    let entries = filter_manifest(&app.manifest, &app.versions.kind, &app.versions.filter);
                    widgets::faint(ui, &p, format!("{} 个版本（最多 200）", entries.len()));
                });
                ui.add_space(8.0);
                let entries = filter_manifest(&app.manifest, &app.versions.kind, &app.versions.filter);
                if entries.is_empty() {
                    if app.busy(RequestKind::Manifest) {
                        widgets::empty_state(
                            ui,
                            &p,
                            Icon::Refresh,
                            "正在获取官方版本清单…",
                            "请求由 ManifestProvider 发起，失败会显示真实错误。",
                        );
                    } else {
                        widgets::empty_state(
                            ui,
                            &p,
                            Icon::Versions,
                            "暂无匹配版本",
                            "可点击右上角「刷新清单」或调整筛选条件。",
                        );
                    }
                    return;
                }
                egui::ScrollArea::vertical().max_height(350.0).show(ui, |ui| {
                    for v in entries {
                        let installed = app.version_installed(&v.id);
                        widgets::card_frame(&p, false).show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.set_width(ui.available_width());
                                ui.label(TextToken::BodyStrong.rich_text_static(&v.id).color(p.text));
                                widgets::badge(
                                    ui,
                                    &p,
                                    if v.release_type == "release" { "正式版" } else { &v.release_type },
                                    if v.release_type == "release" { Some(p.accent) } else { None },
                                );
                                widgets::faint(
                                    ui,
                                    &p,
                                    if v.release_time.len() >= 10 { &v.release_time[..10] } else { &v.release_time },
                                );
                                if installed {
                                    widgets::badge(ui, &p, "已安装", Some(p.ok));
                                }
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if icons::compact_button(
                                        ui,
                                        Icon::Download,
                                        if installed { "重装 / 加载器" } else { "安装" },
                                        &p,
                                        !installed,
                                        true,
                                    ) {
                                        app.versions.install_target = Some(v.id.clone());
                                        app.versions.install_loader = LoaderType::Vanilla;
                                        app.versions.loader_version.clear();
                                        app.versions.loader_list = None;
                                        app.versions.loader_error = None;
                                        app.dialogs.install_version = true;
                                    }
                                });
                            });
                        });
                        ui.add_space(4.0);
                    }
                });
            },
        );

        ui.add_space(12.0);
        widgets::section_card(
            ui,
            &p,
            Icon::Shield,
            &format!("已安装版本 ({})", self.installed_versions.len()),
            self,
            |app, ui| {
                if icons::compact_button(ui, Icon::Refresh, "刷新", &p, false, !app.busy(RequestKind::Installed)) {
                    app.refresh_installed(ctx);
                }
            },
            |app, ui| {
                if app.installed_versions.is_empty() {
                    widgets::empty_state(
                        ui,
                        &p,
                        Icon::Folder,
                        "尚未安装任何版本",
                        "从上方清单选择版本，安装客户端 JAR、资产索引、依赖库与原生库；全部校验 SHA-1。",
                    );
                    return;
                }
                egui::ScrollArea::vertical().max_height(350.0).show(ui, |ui| {
                    for v in app.installed_versions.clone() {
                        let loader_col = icons::loader_color(v.loader, &p);
                        widgets::card_frame(&p, false).show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.set_width(ui.available_width());
                                let (er, _) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::hover());
                                icons::loader_emblem(ui.painter(), er, v.loader, None, &p);
                                ui.label(TextToken::BodyStrong.rich_text_static(&v.id).color(p.text));
                                widgets::badge(ui, &p, loader_label(v.loader), Some(loader_col));
                                if let Some(lv) = &v.loader_version {
                                    widgets::badge(ui, &p, lv, None);
                                }
                                widgets::faint(ui, &p, format!("{} · {}", v.source, format_time_ms(v.installed_at)));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if icons::compact_button(ui, Icon::Trash, "删除", &p, false, true) {
                                        app.dialogs.delete_version = Some(v.id.clone());
                                    }
                                    if icons::compact_button(
                                        ui,
                                        Icon::Shield,
                                        "校验",
                                        &p,
                                        false,
                                        !app.busy(RequestKind::VersionVerify),
                                    ) {
                                        let svc = app.service.clone();
                                        let id = v.id.clone();
                                        app.dispatch(ctx, RequestKind::VersionVerify, move || {
                                            Ok(Payload::VerifyVersion(svc.manifests.verify_version(&id)?))
                                        });
                                    }
                                });
                            });
                        });
                        ui.add_space(4.0);
                    }
                });
            },
        );
    }

    pub(super) fn load_loader_options(&mut self, ctx: &egui::Context, version: &str, loader: LoaderType) {
        self.versions.loader_version.clear();
        self.versions.loader_list = None;
        self.versions.loader_error = None;
        if loader == LoaderType::Vanilla {
            return;
        }
        let svc = self.service.clone();
        let v = version.to_owned();
        self.dispatch(ctx, RequestKind::LoaderList, move || {
            Ok(Payload::LoaderList(svc.loaders.list_loaders(&v)?))
        });
    }

    pub(super) fn loader_options_for(&self, loader: LoaderType) -> Vec<String> {
        let Some(list) = &self.versions.loader_list else {
            return Vec::new();
        };
        let pool = match loader {
            LoaderType::Fabric => &list.fabric,
            LoaderType::Forge => &list.forge,
            LoaderType::NeoForge => &list.neoforge,
            LoaderType::Vanilla => return Vec::new(),
        };
        pool.iter().map(|o| o.version.clone()).collect()
    }

    pub(super) fn loader_recommended(&self, loader: LoaderType) -> Option<String> {
        let list = self.versions.loader_list.as_ref()?;
        let pool = match loader {
            LoaderType::Fabric => &list.fabric,
            LoaderType::Forge => &list.forge,
            LoaderType::NeoForge => &list.neoforge,
            LoaderType::Vanilla => return None,
        };
        pool.iter().find(|o| o.recommended).or_else(|| pool.first()).map(|o| o.version.clone())
    }

    pub(super) fn draw_install_version_modal(&mut self, ctx: &egui::Context, ui: &mut Ui, p: &Palette) {
        let Some(vid) = self.versions.install_target.clone() else {
            return;
        };
        widgets::banner(
            ui,
            p,
            BannerLevel::Info,
            &format!("目标版本：{vid}。将从 Mojang 官方接口获取版本 JSON、客户端 JAR、资产索引与依赖库并逐项校验 SHA-1。"),
        );
        ui.add_space(10.0);
        widgets::section_label(ui, p, "选择加载器");
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            for (loader, label) in [
                (LoaderType::Vanilla, "官方原版"),
                (LoaderType::Fabric, "Fabric"),
                (LoaderType::Forge, "Forge"),
                (LoaderType::NeoForge, "NeoForge"),
            ] {
                if icons::button(
                    ui,
                    icons::loader_icon(loader),
                    label,
                    p,
                    self.versions.install_loader == loader,
                    true,
                ) && self.versions.install_loader != loader
                {
                    self.versions.install_loader = loader;
                    self.load_loader_options(ctx, &vid, loader);
                }
            }
        });
        if self.versions.install_loader != LoaderType::Vanilla {
            ui.add_space(8.0);
            widgets::section_label(
                ui,
                p,
                &format!("{} 版本（来自 LoaderProvider）", loader_label(self.versions.install_loader)),
            );
            ui.add_space(4.0);
            if self.busy(RequestKind::LoaderList) {
                widgets::muted(ui, p, "正在查询加载器元数据…");
            } else if let Some(err) = &self.versions.loader_error {
                widgets::banner(ui, p, BannerLevel::Error, err);
            } else {
                let options = self.loader_options_for(self.versions.install_loader);
                if options.is_empty() {
                    widgets::banner(ui, p, BannerLevel::Warn, "该 Minecraft 版本暂无可用加载器版本，或对应 provider 尚未实现。");
                } else {
                    let mut chosen = self.versions.loader_version.clone();
                    egui::ComboBox::from_id_salt("loader-version-combo")
                        .selected_text(if chosen.is_empty() { "请选择版本…".to_owned() } else { chosen.clone() })
                        .show_ui(ui, |ui| {
                            for opt in &options {
                                ui.selectable_value(&mut chosen, opt.clone(), opt);
                            }
                        });
                    if chosen != self.versions.loader_version {
                        self.versions.loader_version = chosen;
                    }
                    if self.versions.loader_version.is_empty() {
                        if let Some(rec) = self.loader_recommended(self.versions.install_loader) {
                            self.versions.loader_version = rec;
                        }
                    }
                    widgets::faint(ui, p, "Forge / NeoForge 静默安装可能受旧版安装器限制；失败会显示 provider 的真实错误信息。");
                }
            }
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            let need_lv = self.versions.install_loader != LoaderType::Vanilla && self.versions.loader_version.is_empty();
            if icons::button(ui, Icon::Download, "开始安装", p, true, !need_lv && !self.busy(RequestKind::VersionInstall)) {
                let svc = self.service.clone();
                let version = vid.clone();
                let loader = self.versions.install_loader;
                let lv = (loader != LoaderType::Vanilla).then(|| self.versions.loader_version.clone());
                self.dispatch(ctx, RequestKind::VersionInstall, move || {
                    let task = svc.manifests.install_version(&version, loader, lv)?;
                    Ok(Payload::Unit(format!("已加入安装队列：{} ({})", task.title, task.id)))
                });
                self.dialogs.install_version = false;
            }
            if loader_has_separate_install(self.versions.install_loader)
                && !self.versions.loader_version.is_empty()
                && widgets::ghost_btn(ui, p, "仅安装加载器", !self.busy(RequestKind::LoaderInstall))
            {
                let svc = self.service.clone();
                let version = vid.clone();
                let loader = self.versions.install_loader;
                let lv = self.versions.loader_version.clone();
                self.dispatch(ctx, RequestKind::LoaderInstall, move || {
                    let task = svc.loaders.install_loader(&version, loader, &lv)?;
                    Ok(Payload::Unit(format!("已加入加载器安装队列：{} ({})", task.title, task.id)))
                });
            }
            if widgets::ghost_btn(ui, p, "取消", true) {
                self.dialogs.install_version = false;
            }
        });
    }
}

fn loader_has_separate_install(loader: LoaderType) -> bool {
    !matches!(loader, LoaderType::Vanilla)
}
