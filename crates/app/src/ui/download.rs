//! 下载中心：CurseForge / Modrinth 统一分栏检索、本地模组管理、整合包导入与后台任务追踪。
//! 所有网络/provider 调用均经后台 Worker；不猜测 CF CDN 地址，不提前宣称下载或导入完成。

use super::theme::typography::TextToken;
use super::helpers::{
    base_mc_version, cf_class_id, cf_download_url_is_valid, cf_key_is_placeholder, cf_str,
    cf_strings, cf_u64, format_bytes, json_str, json_u64, modrinth_hit_project_id,
    modrinth_hit_title, modrinth_version_compatible,
};
use super::icons::{self, Icon};
use super::platform::valid_https_url;
use super::theme::Palette;
use super::widgets::{self, BannerLevel};
use super::worker::{Payload, RequestKind};
use super::StarTrailApp;
use egui::{RichText, Ui};
use startrail_core::constants::PLACEHOLDER_CF_KEY;
use startrail_core::error::CoreError;
use startrail_core::model::{
    CFFile, CFMod, LocalMod, ModrinthVersion, Page, SearchQuery,
};

#[derive(Default)]
pub struct DownloadUi {
    pub active_source: String, // "curseforge" | "modrinth"
    pub cf_class: String,
    pub cf_query: String,
    pub cf_applied_query: String,
    pub cf_game_version: String,
    pub cf_loader: String,
    pub cf_sort: String,
    pub cf_page: u32,
    pub cf_results: Vec<CFMod>,
    pub cf_search_seq: Option<u64>,
    pub search_error: Option<String>,
    pub cf_detail: Option<CFMod>,
    pub cf_files: Vec<CFFile>,
    pub cf_files_seq: Option<u64>,
    pub cf_target_instance: Option<String>,
    pub cf_resolving: Option<(u64, u64)>,
    pub cf_resolve_seq: Option<u64>,
    pub cf_file_error: Option<String>,
    pub files_error: Option<String>,

    pub mr_class: String,
    pub mr_query: String,
    pub mr_applied_query: String,
    pub mr_game_version: String,
    pub mr_loader: String,
    pub mr_sort: String,
    pub mr_page: u32,
    pub mr_search: Page<serde_json::Value>,
    pub mr_search_seq: Option<u64>,
    pub mr_search_error: Option<String>,
    pub mr_searched: bool,
    pub mr_project_id: String,
    pub mr_versions: Vec<ModrinthVersion>,
    pub mr_versions_seq: Option<u64>,
    pub mr_compat_only: bool,

    pub local_mods: Vec<LocalMod>,
    pub mods_error: Option<String>,
    pub mod_filter: String,
    pub mod_state: String,
    pub zip_path: String,
    pub mrpack_path: String,
    pub cf_key_input: String,
}

impl StarTrailApp {
    pub(super) fn download_target_id(&self) -> Option<String> {
        self.selected_instance.clone().or_else(|| self.instances.first().map(|i| i.id.clone()))
    }

    pub(super) fn draw_download(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        if self.download.active_source.is_empty() {
            self.download.active_source = "curseforge".into();
        }
        if self.download.cf_class.is_empty() {
            self.download.cf_class = "mods".into();
        }
        if self.download.cf_sort.is_empty() {
            self.download.cf_sort = "popular".into();
        }
        if self.download.mr_class.is_empty() {
            self.download.mr_class = "mods".into();
        }
        if self.download.mr_sort.is_empty() {
            self.download.mr_sort = "downloads".into();
        }
        if self.download.mod_state.is_empty() {
            self.download.mod_state = "all".into();
        }

        // ---- 统一资源检索工作区（分段切换 CurseForge / Modrinth） ----
        widgets::section_card(
            ui,
            &p,
            Icon::Search,
            "资源检索",
            self,
            |app, ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if icons::compact_button(ui, Icon::Refresh, "刷新本地模组", &p, false, !app.busy(RequestKind::LocalMods)) {
                    app.refresh_local_mods(ctx);
                }
                if let Some(src) = widgets::segmented_tabs(
                    ui,
                    &p,
                    &[("curseforge", "CurseForge"), ("modrinth", "Modrinth")],
                    &app.download.active_source,
                ) {
                    app.download.active_source = src.to_owned();
                }
            },
            |app, ui| {
                if app.download.active_source == "modrinth" {
                    app.draw_modrinth_tab(ctx, ui, &p);
                } else {
                    app.draw_curseforge_tab(ctx, ui, &p);
                }
            },
        );

        ui.add_space(12.0);
        self.draw_local_mods(ctx, ui);

        ui.add_space(12.0);
        self.draw_import_panel(ctx, ui);

        ui.add_space(12.0);
        self.draw_task_panel(ctx, ui, true);
    }

    fn draw_curseforge_tab(&mut self, ctx: &egui::Context, ui: &mut Ui, p: &Palette) {
        // 紧凑密钥配置条（未配置时清晰提示并提供一键录入；密码输入、不回显不入日志）
        if !self.cf_key.configured {
            widgets::banner(
                ui,
                p,
                BannerLevel::Warn,
                &format!(
                    "CurseForge 下载源尚未配置 API key（占位符 {PLACEHOLDER_CF_KEY} 会被显式拒绝，不会发请求）。可直接在下方输入密钥，或切换至 Modrinth 免费检索。"
                ),
            );
            ui.add_space(6.0);
        }
        ui.horizontal_wrapped(|ui| {
            icons::icon(ui, Icon::Key, 14.0, p.faint);
            widgets::section_label(ui, p, "CurseForge API key");
            ui.add(
                egui::TextEdit::singleline(&mut self.download.cf_key_input)
                    .password(true)
                    .hint_text(PLACEHOLDER_CF_KEY)
                    .desired_width(210.0),
            );
            if widgets::primary_btn(
                ui,
                p,
                "保存密钥",
                !self.download.cf_key_input.is_empty() && !self.busy(RequestKind::CfKeySet),
            ) {
                self.submit_cf_key(ctx);
            }
            if self.cf_key.configured
                && widgets::ghost_btn(ui, p, "清除", !self.busy(RequestKind::CfKeyClear))
            {
                let svc = self.service.clone();
                self.dispatch(ctx, RequestKind::CfKeyClear, move || {
                    Ok(Payload::CfKey(svc.mods.clear_cf_key()?))
                });
            }
            widgets::faint(
                ui,
                p,
                format!(
                    "{} · 来源：{} · {}",
                    if self.cf_key.configured { "已配置" } else { "未配置" },
                    self.cf_key.source,
                    if self.cf_key.encrypted { "系统加密" } else { "文件权限保护" }
                ),
            );
        });

        ui.add_space(8.0);
        widgets::hairline(ui, p);
        ui.add_space(8.0);

        ui.horizontal_wrapped(|ui| {
            widgets::section_label(ui, p, "分类");
            for (key, label) in [
                ("mods", "模组"),
                ("modpacks", "整合包"),
                ("resourcepacks", "资源包"),
                ("shaderpacks", "光影"),
            ] {
                if widgets::choice_btn(ui, p, label, self.download.cf_class == key, true) {
                    self.download.cf_class = key.into();
                    self.download.cf_page = 0;
                }
            }
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            icons::icon(ui, Icon::Search, 14.0, p.faint);
            let search = ui
                .add(
                    egui::TextEdit::singleline(&mut self.download.cf_query)
                        .hint_text("输入模组/整合包关键词…")
                        .desired_width(210.0),
                )
                .lost_focus()
                && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if icons::button(ui, Icon::Search, "搜索 CurseForge", p, true, !self.busy(RequestKind::CfSearch)) || search {
                self.download.cf_applied_query = self.download.cf_query.trim().to_owned();
                self.download.cf_page = 0;
                self.do_cf_search(ctx);
            }
            ui.label(RichText::new("MC 版本").color(p.muted));
            ui.add(
                egui::TextEdit::singleline(&mut self.download.cf_game_version)
                    .hint_text("如 1.21.1")
                    .desired_width(84.0),
            );
            egui::ComboBox::from_id_salt("cf-loader-combo")
                .selected_text(if self.download.cf_loader.is_empty() {
                    "全部加载器".into()
                } else {
                    self.download.cf_loader.clone()
                })
                .show_ui(ui, |ui| {
                    for (val, label) in [
                        ("", "全部加载器"),
                        ("fabric", "Fabric"),
                        ("forge", "Forge"),
                        ("neoforge", "NeoForge"),
                    ] {
                        ui.selectable_value(&mut self.download.cf_loader, val.to_owned(), label);
                    }
                });
            if let Some(inst) = self.selected().cloned() {
                if widgets::ghost_btn(ui, p, "跟随当前实例", true) {
                    self.download.cf_game_version = base_mc_version(&inst.version_id);
                    self.download.cf_loader = if inst.loader == startrail_core::model::LoaderType::Vanilla {
                        String::new()
                    } else {
                        inst.loader.as_str().to_owned()
                    };
                }
            }
        });

        ui.add_space(6.0);
        if let Some(err) = &self.download.search_error {
            widgets::banner(ui, p, BannerLevel::Error, err);
            ui.add_space(4.0);
        }
        if self.busy(RequestKind::CfSearch) {
            widgets::empty_state(
                ui,
                p,
                Icon::Refresh,
                "正在查询 CurseForge…",
                "由已配置的 API key 直接请求；未配置占位符时不会发起请求。",
            );
        } else if !self.cf_key.configured {
            widgets::empty_state(
                ui,
                p,
                Icon::Key,
                "CurseForge 需要有效 API key",
                "请在上方或「设置」中填入从 CurseForge 开发者门户申请的密钥，或切换到 Modrinth 标签直接检索。",
            );
        } else if self.download.cf_results.is_empty() {
            widgets::empty_state(
                ui,
                p,
                Icon::Search,
                "输入关键词搜索 CurseForge",
                "点击「搜索 CurseForge」发起真实查询；不改变条件时不会自动发请求。",
            );
        } else {
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                let results = self.download.cf_results.clone();
                for item in results.iter() {
                    let name = cf_str(item, "name");
                    let summary = cf_str(item, "summary");
                    let id = cf_u64(item, "id");
                    let downloads = cf_u64(item, "downloadCount");
                    widgets::card_frame(p, false).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(TextToken::BodyStrong.rich_text_static(&name).color(p.text));
                            widgets::badge(ui, p, format!("ID {id}"), Some(p.accent));
                            widgets::faint(ui, p, format!("{} 次下载", format_bytes(downloads)));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if icons::compact_button(ui, Icon::Download, "查看文件", p, true, true) {
                                    self.open_cf_detail(ctx, item.clone());
                                }
                            });
                        });
                        let summary_text = if summary.is_empty() {
                            "暂无简介".to_owned()
                        } else {
                            summary.chars().take(130).collect::<String>()
                        };
                        widgets::muted(ui, p, summary_text);
                        let cats = cf_strings(item, "categories");
                        if !cats.is_empty() {
                            widgets::faint(ui, p, cats.iter().take(4).cloned().collect::<Vec<_>>().join(" · "));
                        }
                    });
                    ui.add_space(6.0);
                }
            });
            ui.horizontal(|ui| {
                widgets::faint(ui, p, format!("第 {} 页 · {} 项", self.download.cf_page + 1, self.download.cf_results.len()));
                if self.download.cf_page > 0 && widgets::ghost_btn(ui, p, "上一页", true) {
                    self.download.cf_page -= 1;
                    self.do_cf_search(ctx);
                }
                if self.download.cf_results.len() >= 20 && widgets::ghost_btn(ui, p, "下一页", true) {
                    self.download.cf_page += 1;
                    self.do_cf_search(ctx);
                }
            });
        }
    }

    fn draw_modrinth_tab(&mut self, ctx: &egui::Context, ui: &mut Ui, p: &Palette) {
        ui.horizontal_wrapped(|ui| {
            widgets::section_label(ui, p, "分类");
            for (key, label) in [
                ("mods", "模组"),
                ("modpacks", "整合包"),
                ("resourcepacks", "资源包"),
                ("shaderpacks", "光影"),
            ] {
                if widgets::choice_btn(ui, p, label, self.download.mr_class == key, true) {
                    self.download.mr_class = key.into();
                    self.download.mr_page = 0;
                }
            }
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            icons::icon(ui, Icon::Search, 14.0, p.faint);
            let search = ui
                .add(
                    egui::TextEdit::singleline(&mut self.download.mr_query)
                        .hint_text("输入 Modrinth 项目关键词…")
                        .desired_width(210.0),
                )
                .lost_focus()
                && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if icons::button(ui, Icon::Search, "搜索 Modrinth", p, true, !self.busy(RequestKind::ModrinthSearch)) || search {
                self.download.mr_page = 0;
                self.start_mr_search(ctx);
            }
            ui.label(RichText::new("MC 版本").color(p.muted));
            ui.add(
                egui::TextEdit::singleline(&mut self.download.mr_game_version)
                    .hint_text("如 1.21.1")
                    .desired_width(84.0),
            );
            egui::ComboBox::from_id_salt("mr-loader-combo")
                .selected_text(if self.download.mr_loader.is_empty() {
                    "全部加载器".into()
                } else {
                    self.download.mr_loader.clone()
                })
                .show_ui(ui, |ui| {
                    for (val, label) in [
                        ("", "全部加载器"),
                        ("fabric", "Fabric"),
                        ("forge", "Forge"),
                        ("neoforge", "NeoForge"),
                    ] {
                        ui.selectable_value(&mut self.download.mr_loader, val.to_owned(), label);
                    }
                });
            egui::ComboBox::from_id_salt("mr-sort-combo")
                .selected_text(match self.download.mr_sort.as_str() {
                    "updated" => "最近更新",
                    "name" => "名称",
                    _ => "下载量",
                })
                .show_ui(ui, |ui| {
                    for (val, label) in [("downloads", "下载量"), ("updated", "最近更新"), ("name", "名称")] {
                        ui.selectable_value(&mut self.download.mr_sort, val.to_owned(), label);
                    }
                });
            if let Some(inst) = self.selected().cloned() {
                if widgets::ghost_btn(ui, p, "跟随当前实例", true) {
                    self.download.mr_game_version = base_mc_version(&inst.version_id);
                    self.download.mr_loader = if inst.loader == startrail_core::model::LoaderType::Vanilla {
                        String::new()
                    } else {
                        inst.loader.as_str().to_owned()
                    };
                }
            }
        });

        ui.add_space(6.0);
        if let Some(err) = &self.download.mr_search_error {
            widgets::banner(ui, p, BannerLevel::Error, err);
            ui.add_space(4.0);
        }
        if self.busy(RequestKind::ModrinthSearch) {
            widgets::empty_state(
                ui,
                p,
                Icon::Refresh,
                "正在查询 Modrinth…",
                "由核心直接请求官方 API，按实际搜索条件组装 facets。",
            );
        } else if !self.download.mr_search.items.is_empty() {
            let hits = self.download.mr_search.items.clone();
            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                for hit in hits.iter() {
                    let title = modrinth_hit_title(hit);
                    let desc = json_str(hit, "description");
                    let author = json_str(hit, "author");
                    let downloads = json_u64(hit, "downloads");
                    let pid = modrinth_hit_project_id(hit);
                    widgets::card_frame(p, false).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(TextToken::BodyStrong.rich_text_static(&title).color(p.text));
                            widgets::badge(ui, p, format!("{} 次下载", format_bytes(downloads)), Some(p.accent));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if icons::compact_button(ui, Icon::Versions, "选择并加载版本", p, true, !pid.is_empty()) {
                                    self.select_mr_project(ctx, pid.clone());
                                }
                            });
                        });
                        let desc_text = if desc.is_empty() {
                            "暂无简介".to_owned()
                        } else {
                            desc.chars().take(140).collect::<String>()
                        };
                        widgets::muted(ui, p, desc_text);
                        widgets::faint(
                            ui,
                            p,
                            format!(
                                "作者：{} · 项目：{}",
                                if author.is_empty() { "未提供" } else { &author },
                                if pid.is_empty() { "缺少 ID" } else { &pid }
                            ),
                        );
                    });
                    ui.add_space(5.0);
                }
            });
            ui.horizontal(|ui| {
                widgets::faint(
                    ui,
                    p,
                    format!(
                        "第 {} / {} 页 · {} 项（共 {} 项）",
                        self.download.mr_search.page + 1,
                        self.download.mr_search.total_pages.max(1),
                        self.download.mr_search.items.len(),
                        self.download.mr_search.total_items
                    ),
                );
                if self.download.mr_page > 0 && widgets::ghost_btn(ui, p, "上一页", true) {
                    self.download.mr_page -= 1;
                    self.start_mr_search(ctx);
                }
                if self.download.mr_page + 1 < self.download.mr_search.total_pages
                    && widgets::ghost_btn(ui, p, "下一页", true)
                {
                    self.download.mr_page += 1;
                    self.start_mr_search(ctx);
                }
            });
        } else if self.download.mr_searched {
            widgets::empty_state(
                ui,
                p,
                Icon::Search,
                "未找到 Modrinth 项目",
                "可调整关键词、分类、MC 版本或加载器后重新搜索。",
            );
        } else {
            widgets::empty_state(
                ui,
                p,
                Icon::Star,
                "输入关键词搜索 Modrinth",
                "结果来自真实分页 JSON，无需 API key，只展示实际返回的字段。",
            );
        }

        ui.add_space(8.0);
        widgets::hairline(ui, p);
        ui.add_space(8.0);

        widgets::section_label(ui, p, "按项目 ID / slug 直接查询版本（选择上方搜索结果会自动填入）");
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("项目 ID / slug").color(p.muted));
            ui.add(egui::TextEdit::singleline(&mut self.download.mr_project_id).desired_width(190.0));
            ui.checkbox(&mut self.download.mr_compat_only, "仅显示兼容版本");
            if widgets::primary_btn(ui, p, "查询版本", !self.busy(RequestKind::ModrinthVersions)) {
                self.load_mr_versions(ctx);
            }
        });
        if let Some(err) = &self.download.files_error {
            ui.add_space(4.0);
            widgets::banner(ui, p, BannerLevel::Error, err);
        }
        let gv = self.download.mr_game_version.trim().to_owned();
        let ld = self.download.mr_loader.trim().to_owned();
        let compat_only = self.download.mr_compat_only;
        let visible_versions: Vec<ModrinthVersion> = self
            .download
            .mr_versions
            .iter()
            .filter(|v| !compat_only || modrinth_version_compatible(v, &gv, &ld))
            .cloned()
            .collect();
        if visible_versions.is_empty() && !self.busy(RequestKind::ModrinthVersions) {
            if !self.download.mr_versions.is_empty() {
                widgets::faint(ui, p, "所有版本都被兼容筛选隐藏，可取消勾选查看全部版本。");
            }
        } else {
            ui.add_space(4.0);
            egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                for v in visible_versions {
                    widgets::card_frame(p, false).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(TextToken::BodyStrong.rich_text_static(&v.name).color(p.text));
                            widgets::badge(ui, p, &v.version_number, Some(p.accent));
                            widgets::badge(ui, p, &v.release_type, None);
                            widgets::faint(ui, p, v.game_versions.iter().take(3).cloned().collect::<Vec<_>>().join(", "));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if let Some(file) = v.files.iter().find(|f| f.primary).or_else(|| v.files.first()) {
                                    if icons::compact_button(ui, Icon::Download, "下载", p, true, valid_https_url(&file.url)) {
                                        self.download_file(ctx, &file.url, &file.filename, file.sha1.as_deref(), Some(file.size));
                                    }
                                } else {
                                    widgets::faint(ui, p, "无文件");
                                }
                            });
                        });
                    });
                    ui.add_space(4.0);
                }
            });
        }
    }

    pub(super) fn do_cf_search(&mut self, ctx: &egui::Context) {
        self.download.active_source = "curseforge".into();
        let status = self.cf_key.clone();
        if !status.configured {
            self.download.search_error = Some(format!(
                "CurseForge API key 未配置或仍为占位符 {PLACEHOLDER_CF_KEY}，未发起请求。"
            ));
            return;
        }
        let svc = self.service.clone();
        let query = SearchQuery {
            source: "curseforge".into(),
            text: self.download.cf_applied_query.clone(),
            class_id: Some(cf_class_id(&self.download.cf_class)),
            game_version: (!self.download.cf_game_version.trim().is_empty()).then(|| self.download.cf_game_version.trim().to_owned()),
            loader: (!self.download.cf_loader.is_empty()).then(|| self.download.cf_loader.clone()),
            sort: Some(self.download.cf_sort.clone()),
            page: self.download.cf_page,
            page_size: 20,
        };
        if let Some(seq) = self.dispatch(ctx, RequestKind::CfSearch, move || {
            Ok(Payload::CfSearch(svc.mods.cf_search(&query)?))
        }) {
            self.download.cf_search_seq = Some(seq);
            self.download.search_error = None;
        }
    }

    pub(super) fn start_mr_search(&mut self, ctx: &egui::Context) {
        self.download.active_source = "modrinth".into();
        if self.download.mr_sort.is_empty() {
            self.download.mr_sort = "downloads".into();
        }
        self.download.mr_applied_query = self.download.mr_query.trim().to_owned();
        let query = SearchQuery {
            source: "modrinth".into(),
            text: self.download.mr_applied_query.clone(),
            class_id: Some(cf_class_id(&self.download.mr_class)),
            game_version: (!self.download.mr_game_version.trim().is_empty()).then(|| self.download.mr_game_version.trim().to_owned()),
            loader: (!self.download.mr_loader.is_empty()).then(|| self.download.mr_loader.clone()),
            sort: Some(self.download.mr_sort.clone()),
            page: self.download.mr_page,
            page_size: 20,
        };
        let svc = self.service.clone();
        if let Some(seq) = self.dispatch(ctx, RequestKind::ModrinthSearch, move || {
            Ok(Payload::ModrinthSearch(svc.mods.modrinth_search(&query)?))
        }) {
            self.download.mr_search_seq = Some(seq);
            self.download.mr_search_error = None;
        }
    }

    pub(super) fn select_mr_project(&mut self, ctx: &egui::Context, project_id: String) {
        self.download.active_source = "modrinth".into();
        if project_id.trim().is_empty() {
            self.download.mr_search_error = Some("搜索结果缺少有效项目 ID，无法加载版本".into());
            return;
        }
        self.download.mr_project_id = project_id;
        self.load_mr_versions(ctx);
    }

    pub(super) fn load_mr_versions(&mut self, ctx: &egui::Context) {
        let project = self.download.mr_project_id.trim().to_owned();
        if project.is_empty() {
            self.download.files_error = Some("请先填写 Modrinth 项目 ID / slug 或选择搜索结果".into());
            return;
        }
        let svc = self.service.clone();
        if let Some(seq) = self.dispatch(ctx, RequestKind::ModrinthVersions, move || {
            Ok(Payload::ModrinthVersions(svc.mods.modrinth_versions(&project)?))
        }) {
            self.download.mr_versions_seq = Some(seq);
            self.download.files_error = None;
        }
    }

    pub(super) fn open_cf_detail(&mut self, ctx: &egui::Context, item: CFMod) {
        let id = cf_u64(&item, "id");
        let gv = (!self.download.cf_game_version.trim().is_empty()).then(|| self.download.cf_game_version.trim().to_owned());
        self.download.cf_files.clear();
        self.download.files_error = None;
        self.download.cf_file_error = None;
        self.download.cf_resolving = None;
        self.download.cf_target_instance = self.download_target_id();
        self.download.cf_detail = Some(item);
        let svc = self.service.clone();
        if let Some(seq) = self.dispatch(ctx, RequestKind::CfFiles, move || {
            Ok(Payload::CfFiles(svc.mods.cf_get_files(id, gv.as_deref())?))
        }) {
            self.download.cf_files_seq = Some(seq);
        }
    }

    /// CF 下载统一由后台重新取得文件元数据（hash/size）、即时请求官方下载地址并校验，绝不信任列表中的旧直链。
    pub(super) fn start_cf_download(&mut self, ctx: &egui::Context, mod_id: u64, file_id: u64) {
        if mod_id == 0 || file_id == 0 {
            self.download.cf_file_error = Some("缺少有效 mod_id / file_id，已拒绝下载".into());
            return;
        }
        if self.busy(RequestKind::CfDownloadResolve) {
            return;
        }
        let Some(instance_id) = self.download.cf_target_instance.clone().or_else(|| self.download_target_id()) else {
            self.download.cf_file_error = Some("请先选择目标实例后再下载 CurseForge 文件".into());
            return;
        };
        let svc = self.service.clone();
        if let Some(seq) = self.dispatch(ctx, RequestKind::CfDownloadResolve, move || {
            let key = svc.mods.cf_key_status();
            if !key.configured {
                return Err(CoreError::Http(format!(
                    "CurseForge API key 未配置或仍为占位符 {}，拒绝请求下载地址",
                    PLACEHOLDER_CF_KEY
                )));
            }
            let info = svc.mods.cf_get_file(mod_id, file_id)?;
            if info.mod_id != mod_id || info.id != file_id {
                return Err(CoreError::Http(format!(
                    "文件元数据与原选择不一致：请求 {mod_id}/{file_id}，实际 {}/{}",
                    info.mod_id, info.id
                )));
            }
            let sha1 = info
                .sha1
                .clone()
                .ok_or_else(|| CoreError::Http("文件元数据缺少 SHA-1，拒绝下载".into()))?;
            let size = (info.file_length > 0)
                .then_some(info.file_length)
                .ok_or_else(|| CoreError::Http("文件元数据缺少有效大小，拒绝下载".into()))?;
            let url = svc.mods.cf_download_url(mod_id, file_id)?;
            if !cf_download_url_is_valid(&url) {
                return Err(CoreError::Http(
                    "CurseForge 下载地址为空、非 HTTPS 或非官方 CDN，已拒绝下载".into(),
                ));
            }
            let task = svc.mods.download_file(
                &svc.store,
                &url,
                &info.file_name,
                Some(&sha1),
                Some(size),
                Some(&instance_id),
            )?;
            Ok(Payload::CfDownloadQueued(info, task))
        }) {
            self.download.cf_resolving = Some((mod_id, file_id));
            self.download.cf_resolve_seq = Some(seq);
            self.download.cf_file_error = None;
        }
    }

    pub(super) fn start_zip_preview(&mut self, ctx: &egui::Context) {
        let path = std::path::PathBuf::from(self.download.zip_path.trim());
        if path.as_os_str().is_empty() {
            self.notify_err("请先填写 ZIP 路径");
            return;
        }
        let svc = self.service.clone();
        self.dialogs.clear_zip_preview();
        self.dialogs.zip_preview_path = Some(path.clone());
        if let Some(seq) = self.dispatch(ctx, RequestKind::ZipPreview, move || {
            Ok(Payload::ZipPreview(svc.mods.pick_modpack_zip(path)?))
        }) {
            self.dialogs.zip_preview_seq = Some(seq);
        }
    }

    pub(super) fn confirm_zip_import(&mut self, ctx: &egui::Context) {
        let Some(path) = self.dialogs.zip_preview_path.clone() else {
            self.dialogs.zip_import_error = Some("请先预览 CurseForge 整合包 ZIP".into());
            return;
        };
        if !self.dialogs.zip_import_allowed(&self.download.zip_path) {
            self.dialogs.zip_import_error = Some("当前 ZIP 路径与预览路径不一致，请重新预览".into());
            return;
        }
        if self.busy(RequestKind::CfZipImport) {
            return;
        }
        let name = (!self.dialogs.zip_import_name.trim().is_empty())
            .then(|| self.dialogs.zip_import_name.trim().to_owned());
        let svc = self.service.clone();
        if let Some(seq) = self.dispatch(ctx, RequestKind::CfZipImport, move || {
            let task = svc.mods.import_cf_zip(path, name)?;
            Ok(Payload::CfZipQueued(task))
        }) {
            self.dialogs.zip_import_seq = Some(seq);
            self.dialogs.zip_import_error = None;
        }
    }

    pub(super) fn download_file(&mut self, ctx: &egui::Context, url: &str, file_name: &str, sha1: Option<&str>, size: Option<u64>) {
        let svc = self.service.clone();
        let url = url.to_owned();
        let name = file_name.to_owned();
        let sha1 = sha1.map(str::to_owned);
        let instance_id = self.download_target_id();
        self.dispatch(ctx, RequestKind::FileDownload, move || {
            let task = svc.mods.download_file(&svc.store, &url, &name, sha1.as_deref(), size, instance_id.as_deref())?;
            Ok(Payload::Unit(format!("已加入下载队列：{name} ({})", task.id)))
        });
    }

    pub(super) fn refresh_local_mods(&mut self, ctx: &egui::Context) {
        let Some(id) = self.download_target_id() else { return; };
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::LocalMods, move || {
            Ok(Payload::LocalMods(svc.mods.list_mods(&svc.store, &id)?))
        });
    }

    fn draw_local_mods(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        let current = self.download_target_id().unwrap_or_default();
        let chosen = current.clone();
        let instances = self.instances.clone();

        let mut state = (self, chosen);
        widgets::section_card(
            ui,
            &p,
            Icon::Folder,
            &format!("本地模组 ({})", state.0.download.local_mods.len()),
            &mut state,
            |(app, chosen), ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if icons::compact_button(ui, Icon::Refresh, "刷新", &p, false, !app.busy(RequestKind::LocalMods)) {
                    app.refresh_local_mods(ctx);
                }
                egui::ComboBox::from_id_salt("local-mods-instance")
                    .selected_text(
                        instances
                            .iter()
                            .find(|i| i.id == *chosen)
                            .map(|i| i.name.clone())
                            .unwrap_or_else(|| "无实例".into()),
                    )
                    .show_ui(ui, |ui| {
                        for i in &instances {
                            ui.selectable_value(chosen, i.id.clone(), &i.name);
                        }
                    });
            },
            |(app, chosen), ui| {
                if *chosen != current {
                    app.selected_instance = Some(chosen.clone());
                    app.download.local_mods.clear();
                    app.refresh_local_mods(ctx);
                }
                if app.download_target_id().is_none() {
                    widgets::empty_state(
                        ui,
                        &p,
                        Icon::Folder,
                        "请先创建实例",
                        "下载文件会保存到所选实例的 mods / resourcepacks / shaderpacks 目录。",
                    );
                    return;
                }
                if let Some(err) = &app.download.mods_error {
                    widgets::banner(ui, &p, BannerLevel::Error, err);
                    ui.add_space(4.0);
                }
                ui.horizontal_wrapped(|ui| {
                    icons::icon(ui, Icon::Search, 14.0, p.faint);
                    ui.add(
                        egui::TextEdit::singleline(&mut app.download.mod_filter)
                            .hint_text("筛选本地模组文件名…")
                            .desired_width(200.0),
                    );
                    if let Some(st) = widgets::segmented_tabs(
                        ui,
                        &p,
                        &[("all", "全部"), ("enabled", "已启用"), ("disabled", "已禁用")],
                        &app.download.mod_state,
                    ) {
                        app.download.mod_state = st.to_owned();
                    }
                });
                ui.add_space(6.0);
                let q = app.download.mod_filter.trim().to_ascii_lowercase();
                let visible: Vec<LocalMod> = app
                    .download
                    .local_mods
                    .iter()
                    .filter(|m| {
                        let state_ok = match app.download.mod_state.as_str() {
                            "enabled" => m.enabled,
                            "disabled" => !m.enabled,
                            _ => true,
                        };
                        state_ok && (q.is_empty() || m.file_name.to_ascii_lowercase().contains(&q))
                    })
                    .cloned()
                    .collect();
                if visible.is_empty() {
                    widgets::empty_state(
                        ui,
                        &p,
                        Icon::Empty,
                        "没有符合条件的模组文件",
                        "可点击右上角「刷新」读取实例 mods 目录。",
                    );
                    return;
                }
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    for m in visible {
                        widgets::card_frame(&p, false).show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.set_width(ui.available_width());
                                icons::icon(ui, Icon::File, 14.0, if m.enabled { p.accent } else { p.faint });
                                ui.label(RichText::new(&m.file_name).color(p.text));
                                widgets::badge(ui, &p, format_bytes(m.size), None);
                                widgets::badge(
                                    ui,
                                    &p,
                                    if m.enabled { "已启用" } else { "已禁用" },
                                    if m.enabled { Some(p.ok) } else { Some(p.faint) },
                                );
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if widgets::ghost_btn(ui, &p, if m.enabled { "禁用" } else { "启用" }, true) {
                                        app.toggle_mod(ctx, &m);
                                    }
                                    if widgets::ghost_btn(ui, &p, "删除", true) {
                                        app.dialogs.delete_mod = Some(m.clone());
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

    fn toggle_mod(&mut self, ctx: &egui::Context, m: &LocalMod) {
        let Some(id) = self.download_target_id() else { return; };
        let svc = self.service.clone();
        let file_name = m.file_name.clone();
        let enabled = !m.enabled;
        self.dispatch(ctx, RequestKind::ModToggle, move || {
            svc.mods.toggle_mod(&svc.store, &id, &file_name, enabled)?;
            Ok(Payload::Unit(if enabled { "已启用模组" } else { "已禁用模组" }.into()))
        });
        let id_for_refresh = self.download_target_id().unwrap_or_default();
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::LocalMods, move || {
            Ok(Payload::LocalMods(svc.mods.list_mods(&svc.store, &id_for_refresh)?))
        });
    }

    fn draw_import_panel(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        widgets::section_card(
            ui,
            &p,
            Icon::Import,
            "整合包导入（ZIP 预览 / Modrinth .mrpack）",
            self,
            |_app, _ui| {},
            |app, ui| {
                widgets::muted(
                    ui,
                    &p,
                    "可直接输入文件路径，或点击「浏览」使用内置轻量目录选择器（不引入重型桌面框架依赖）。",
                );
                ui.add_space(6.0);
                widgets::section_label(ui, &p, "CurseForge 整合包 ZIP（预览 manifest 后显式确认导入）");
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut app.download.zip_path).desired_width(260.0));
                    if widgets::ghost_btn(ui, &p, "浏览…", true) {
                        app.dialogs.open_path_picker(app.download.zip_path.clone(), false, super::dialogs::PathTarget::ZipPath);
                    }
                    if widgets::ghost_btn(ui, &p, "预览 ZIP", !app.busy(RequestKind::ZipPreview)) {
                        app.start_zip_preview(ctx);
                    }
                    if app.dialogs.zip_preview.is_some()
                        && widgets::primary_btn(
                            ui,
                            &p,
                            "导入已预览 ZIP",
                            app.dialogs.zip_import_allowed(&app.download.zip_path)
                                && !app.busy(RequestKind::CfZipImport),
                        )
                    {
                        app.confirm_zip_import(ctx);
                    }
                });
                if !app.cf_key.configured {
                    widgets::faint(
                        ui,
                        &p,
                        "提示：导入含必需模组文件的 CF ZIP 需配置有效 CurseForge API key；占位符会被显式拒绝，不会猜测下载地址。",
                    );
                }
                widgets::faint(
                    ui,
                    &p,
                    "预览只读取 manifest，确认后调用 import_cf_zip 委派核心队列；进度与错误以 TaskInfo 为准。",
                );
                ui.add_space(8.0);
                widgets::hairline(ui, &p);
                ui.add_space(8.0);
                widgets::section_label(ui, &p, "Modrinth .mrpack（预览后可选择可选文件并真实导入）");
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut app.download.mrpack_path).desired_width(260.0));
                    if widgets::ghost_btn(ui, &p, "浏览…", true) {
                        app.dialogs.open_path_picker(app.download.mrpack_path.clone(), false, super::dialogs::PathTarget::MrpackPath);
                    }
                    if widgets::primary_btn(ui, &p, "预览 .mrpack", !app.busy(RequestKind::MrpackPreview)) {
                        let path = std::path::PathBuf::from(app.download.mrpack_path.trim());
                        if path.as_os_str().is_empty() {
                            app.notify_err("请先填写 .mrpack 路径");
                        } else {
                            let svc = app.service.clone();
                            app.dispatch(ctx, RequestKind::MrpackPreview, move || {
                                Ok(Payload::MrpackPreview(svc.mods.pick_mrpack(path)?))
                            });
                        }
                    }
                });
            },
        );
    }

    pub(super) fn draw_cf_files_modal(&mut self, ctx: &egui::Context, ui: &mut Ui, p: &Palette) {
        let Some(detail) = self.download.cf_detail.clone() else { return; };
        let mod_id = cf_u64(&detail, "id");
        widgets::title(ui, p, &format!("{} · 文件列表", cf_str(&detail, "name")));
        if cf_bool_distribution(&detail) {
            widgets::banner(
                ui,
                p,
                BannerLevel::Warn,
                "该项目作者未授权 API 分发，下载地址请求可能被拒绝；核心不会绕过授权或猜测 CDN。",
            );
        }
        if self.instances.is_empty() {
            widgets::banner(ui, p, BannerLevel::Warn, "尚未创建实例，请先创建实例后再下载 CurseForge 文件。");
        } else {
            let mut chosen = self
                .download
                .cf_target_instance
                .clone()
                .or_else(|| self.download_target_id())
                .unwrap_or_default();
            let selected_name = self
                .instances
                .iter()
                .find(|i| i.id == chosen)
                .map(|i| i.name.clone())
                .unwrap_or_else(|| "请选择目标实例".into());
            ui.horizontal(|ui| {
                ui.label(RichText::new("目标实例").color(p.muted));
                egui::ComboBox::from_id_salt("cf-download-instance")
                    .selected_text(selected_name)
                    .show_ui(ui, |ui| {
                        for inst in &self.instances {
                            ui.selectable_value(&mut chosen, inst.id.clone(), &inst.name);
                        }
                    });
            });
            if chosen != self.download.cf_target_instance.clone().unwrap_or_default() {
                self.download.cf_target_instance = Some(chosen);
            }
        }
        if let Some(err) = &self.download.cf_file_error {
            widgets::banner(ui, p, BannerLevel::Error, err);
        }
        if self.busy(RequestKind::CfFiles) {
            widgets::empty_state(ui, p, Icon::Refresh, "正在获取文件列表…", "");
        } else if let Some(err) = &self.download.files_error {
            widgets::banner(ui, p, BannerLevel::Error, err);
        } else if self.download.cf_files.is_empty() {
            widgets::empty_state(ui, p, Icon::Star, "没有匹配的文件", "可调整游戏版本筛选后重新点击「查看文件」。");
        } else {
            egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                for f in self.download.cf_files.clone() {
                    let file_id = f.id;
                    let known_ids = mod_id > 0 && file_id > 0;
                    widgets::card_frame(p, false).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.set_width(ui.available_width());
                            ui.vertical(|ui| {
                                ui.label(TextToken::BodyStrong.rich_text_static(&f.display_name).color(p.text));
                                widgets::faint(
                                    ui,
                                    p,
                                    format!("{} · {} · ID {}/{}", f.file_name, format_bytes(f.file_length), mod_id, file_id),
                                );
                                widgets::faint(
                                    ui,
                                    p,
                                    format!(
                                        "versions: {} · loaders: {} · SHA-1：{}",
                                        f.game_versions.iter().take(3).cloned().collect::<Vec<_>>().join(", "),
                                        f.loaders.join(", "),
                                        if f.sha1.is_some() { "已取得" } else { "待重新获取" }
                                    ),
                                );
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if known_ids {
                                    let resolving = self.download.cf_resolving == Some((mod_id, file_id));
                                    let label = if resolving {
                                        "获取中…"
                                    } else if f.download_url.is_some() {
                                        "校验并下载"
                                    } else {
                                        "获取直链并下载"
                                    };
                                    if widgets::primary_btn(
                                        ui,
                                        p,
                                        label,
                                        !resolving
                                            && !self.busy(RequestKind::CfDownloadResolve)
                                            && !self.instances.is_empty(),
                                    ) {
                                        self.start_cf_download(ctx, mod_id, file_id);
                                    }
                                } else {
                                    widgets::faint(ui, p, "缺少项目/文件 ID，无法请求官方下载地址");
                                }
                            });
                        });
                    });
                    ui.add_space(4.0);
                }
            });
        }
        ui.add_space(6.0);
        if widgets::ghost_btn(ui, p, "关闭", true) {
            self.download.cf_detail = None;
            self.download.cf_files.clear();
            self.download.cf_file_error = None;
            self.download.cf_resolving = None;
        }
    }

    pub(super) fn submit_cf_key(&mut self, ctx: &egui::Context) {
        let key = self.download.cf_key_input.trim().to_owned();
        if cf_key_is_placeholder(&key) {
            self.notify_err(format!("CurseForge API Key 非法或仍为占位符 {PLACEHOLDER_CF_KEY}，已拒绝发送"));
            self.download.cf_key_input.clear();
            return;
        }
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::CfKeySet, move || {
            Ok(Payload::CfKey(svc.mods.set_cf_key(&key)?))
        });
        self.download.cf_key_input.clear();
    }
}

fn cf_bool_distribution(map: &CFMod) -> bool {
    map.get("allowModDistribution").and_then(|v| v.as_bool()) == Some(false)
}
