//! 原生模态弹窗：实例创建/编辑、克隆、安全删除、路径浏览、设备码登录、整合包确认与本地外观 JSON 预览。

use super::theme::typography::TextToken;
use super::art;
use super::helpers::{format_bytes, loader_label, task_status_label};
use super::icons::{self, Icon};
use super::platform;
use super::settings::AppearancePresetBundle;
use super::theme::{self, Palette};
use super::widgets::{self, BannerLevel};
use super::worker::{Payload, RequestKind};
use super::StarTrailApp;
use egui::{RichText, Sense, Ui, vec2};
use startrail_core::config::{InstanceCreate, InstancePatch};
use startrail_core::constants::PLACEHOLDER_MS_CLIENT_ID;
use startrail_core::model::{
    BackgroundKind, DeviceCodeSession, LayoutDensity, LoaderType, LocalMod, ModpackMeta,
    MotionPreference, MrpackPickSummary, TaskInfo, TaskStatus, ThemeMode,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PathTarget {
    JavaPath,
    #[default]
    ZipPath,
    MrpackPath,
    BackgroundImage,
    PresetImport,
    PresetExport,
    OfflineSkinImport,
    OfflineSkinExport,
}

#[derive(Debug, Clone)]
pub struct InstanceEditor {
    pub editing_id: Option<String>,
    pub name: String,
    pub version_id: String,
    pub loader: LoaderType,
    pub loader_version: String,
    pub game_dir_mode: String,
    pub java_path: String,
    pub memory_mb: u32,
    pub window_width: u32,
    pub window_height: u32,
    pub fullscreen: bool,
    pub jvm_args: String,
    pub notes: String,
    pub accent: String,
    pub pending: bool,
}

impl Default for InstanceEditor {
    fn default() -> Self {
        Self {
            editing_id: None,
            name: String::new(),
            version_id: "1.21.4".into(),
            loader: LoaderType::Vanilla,
            loader_version: String::new(),
            game_dir_mode: "isolated".into(),
            java_path: String::new(),
            memory_mb: 2048,
            window_width: 1280,
            window_height: 720,
            fullscreen: false,
            jvm_args: String::new(),
            notes: String::new(),
            accent: "#5b9bff".into(),
            pending: false,
        }
    }
}

impl InstanceEditor {
    pub fn from_instance(inst: &startrail_core::model::Instance) -> Self {
        Self {
            editing_id: Some(inst.id.clone()),
            name: inst.name.clone(),
            version_id: inst.version_id.clone(),
            loader: inst.loader,
            loader_version: inst.loader_version.clone().unwrap_or_default(),
            game_dir_mode: inst.game_dir_mode.clone(),
            java_path: inst.java_path.clone().unwrap_or_default(),
            memory_mb: inst.memory_mb,
            window_width: inst.window_width,
            window_height: inst.window_height,
            fullscreen: inst.fullscreen,
            jvm_args: inst.jvm_args.clone(),
            notes: inst.notes.clone().unwrap_or_default(),
            accent: inst.accent.clone(),
            pending: false,
        }
    }
}

#[derive(Default, Clone)]
pub struct PathPicker {
    pub target: PathTarget,
    pub select_file: bool,
    pub path_input: String,
    pub current: Option<PathBuf>,
    pub entries: Vec<(String, bool, u64)>,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct OfflineSkinEditor {
    pub id:String,
    pub path:String,
    pub model:startrail_core::model::SkinModel,
    pub reset_confirm:bool,
    pub preview:super::skin_preview::SkinPreview,
}
impl OfflineSkinEditor {
    pub fn new(profile:&startrail_core::model::OfflineProfile)->Self{
        Self{id:profile.id.clone(),path:String::new(),model:profile.skin.as_ref().map(|s|s.model).unwrap_or_default(),
            reset_confirm:false,preview:Default::default()}
    }
}

#[derive(Default)]
pub struct Dialogs {
    pub instance_editor: Option<InstanceEditor>,
    pub clone: Option<(String, String, bool)>,
    pub delete_instance: Option<(String, String, bool, String)>,
    pub delete_version: Option<String>,
    pub delete_mod: Option<LocalMod>,
    pub install_version: bool,
    pub account_center: bool,
    pub skin_editor: Option<OfflineSkinEditor>,
    pub ms_login: bool,
    pub device_code: Option<DeviceCodeSession>,
    pub auth_error: Option<String>,
    pub path_picker: Option<PathPicker>,
    pub path_picker_error: Option<String>,
    pub zip_preview: Option<ModpackMeta>,
    pub zip_preview_path: Option<PathBuf>,
    pub zip_preview_seq: Option<u64>,
    pub zip_import_name: String,
    pub zip_import_error: Option<String>,
    pub zip_import_task: Option<String>,
    pub zip_import_status: Option<TaskInfo>,
    pub zip_import_seq: Option<u64>,
    pub mrpack_preview: Option<MrpackPickSummary>,
    pub mrpack_name: String,
    pub mrpack_optional_selected: Vec<String>,
    pub preset_preview: Option<AppearancePresetBundle>,
}

impl Dialogs {
    pub fn open_instance_editor(&mut self, editing: Option<&startrail_core::model::Instance>) {
        self.instance_editor = Some(match editing {
            Some(inst) => InstanceEditor::from_instance(inst),
            None => InstanceEditor::default(),
        });
    }

    pub fn open_clone(&mut self, id: String, name: String) {
        let new_name = format!("{name} 副本");
        self.clone = Some((id, new_name.chars().take(64).collect(), false));
    }

    pub fn open_delete_instance(&mut self, id: String, name: String) {
        self.delete_instance = Some((id, name, false, String::new()));
    }

    /// 预览路径必须与当前输入框一致，防止切换文件后导入旧 manifest。
    pub fn zip_import_allowed(&self, current_path: &str) -> bool {
        let Some(path) = self.zip_preview_path.as_ref() else { return false; };
        let current = current_path.trim();
        self.zip_preview.is_some()
            && !current.is_empty()
            && PathBuf::from(current) == *path
    }

    pub fn clear_zip_preview(&mut self) {
        self.zip_preview = None;
        self.zip_preview_path = None;
        self.zip_preview_seq = None;
        self.zip_import_name.clear();
        self.zip_import_error = None;
        self.zip_import_seq = None;
        self.zip_import_task = None;
        self.zip_import_status = None;
    }

    pub fn open_path_picker(&mut self, initial: String, select_file: bool, target: PathTarget) {
        self.path_picker = Some(PathPicker {
            target,
            select_file,
            path_input: initial,
            current: None,
            entries: Vec::new(),
            error: None,
        });
        self.path_picker_error = None;
    }
}

impl StarTrailApp {
    pub(super) fn draw_dialogs(&mut self, ctx: &egui::Context) {
        let p = self.palette;

        if let Some(mut editor) = self.dialogs.instance_editor.clone() {
            let heading = if editor.editing_id.is_some() { "编辑实例" } else { "新建实例" };
            let closed = widgets::modal_window_with_actions(
                ctx,
                &p,
                "startrail-instance-editor",
                heading,
                |ui, p, close, actions| self.draw_instance_editor(ctx, ui, p, &mut editor, close, actions),
            );
            self.dialogs.instance_editor = if closed { None } else { Some(editor) };
        }

        if let Some((id, mut new_name, mut copy_files)) = self.dialogs.clone.clone() {
            let closed = widgets::modal_window(ctx, &p, "startrail-clone", "克隆实例", |ui, p, close| {
                widgets::muted(ui, p, "创建一个独立的新实例；仅当原实例使用独立目录时，才可复制游戏文件。");
                ui.add_space(6.0);
                ui.add(egui::TextEdit::singleline(&mut new_name).desired_width(f32::INFINITY));
                ui.add_space(4.0);
                ui.checkbox(&mut copy_files, "同时复制独立游戏目录中的文件（可能耗时）");
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if widgets::primary_btn(ui, p, "确认克隆", !new_name.trim().is_empty() && !self.busy(RequestKind::InstanceClone)) {
                        let svc = self.service.clone();
                        let clone_id = id.clone();
                        let name = new_name.trim().to_owned();
                        self.dispatch(ctx, RequestKind::InstanceClone, move || {
                            let inst = svc.clone_instance(&clone_id, &name, copy_files)?;
                            Ok(Payload::Unit(format!("已克隆为「{}」", inst.name)))
                        });
                        *close = true;
                    }
                    if widgets::ghost_btn(ui, p, "取消", true) {
                        *close = true;
                    }
                });
            });
            self.dialogs.clone = if closed { None } else { Some((id, new_name, copy_files)) };
        }

        if let Some((id, name, mut remove_files, mut typed)) = self.dialogs.delete_instance.clone() {
            let closed = widgets::modal_window(ctx, &p, "startrail-delete-instance", "确认删除实例", |ui, p, close| {
                let summary = self.home.dir_summary.clone();
                let details = match &summary {
                    Some(s) if s.exists => format!(
                        "独立目录含 {} 个文件（{}）{}，含存档：{}",
                        s.file_count,
                        format_bytes(s.total_bytes),
                        if s.mod_count > 0 { format!("，{} 个模组", s.mod_count) } else { String::new() },
                        if s.has_saves { "是" } else { "否" }
                    ),
                    _ => "无独立目录文件".into(),
                };
                widgets::banner(
                    ui,
                    p,
                    BannerLevel::Error,
                    &format!("将删除实例「{name}」。{details}。若勾选删除目录文件，此操作不可撤销。"),
                );
                ui.add_space(6.0);
                ui.checkbox(&mut remove_files, "同时永久删除独立游戏目录及全部文件（存档、模组与配置）");
                ui.add_space(6.0);
                widgets::section_label(ui, p, &format!("请输入实例名称「{name}」以确认"));
                ui.add(egui::TextEdit::singleline(&mut typed).desired_width(f32::INFINITY));
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    let ok = typed.trim() == name && !self.busy(RequestKind::InstanceDelete);
                    if widgets::danger_btn(ui, p, "永久删除", ok) {
                        let svc = self.service.clone();
                        let del_id = id.clone();
                        self.dispatch(ctx, RequestKind::InstanceDelete, move || {
                            svc.delete_instance(&del_id, true, remove_files)?;
                            Ok(Payload::Unit("实例已删除".into()))
                        });
                        *close = true;
                    }
                    if widgets::ghost_btn(ui, p, "取消", true) {
                        *close = true;
                    }
                });
            });
            self.dialogs.delete_instance = if closed { None } else { Some((id, name, remove_files, typed)) };
        }

        if let Some(version) = self.dialogs.delete_version.clone() {
            let closed = widgets::modal_window(ctx, &p, "startrail-delete-version", "确认删除已安装版本", |ui, p, close| {
                widgets::banner(
                    ui,
                    p,
                    BannerLevel::Warn,
                    &format!("将删除已安装版本 {version}。若仍被实例使用，core 会拒绝删除并返回实际错误。"),
                );
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if widgets::danger_btn(ui, p, "确认删除", !self.busy(RequestKind::VersionDelete)) {
                        let svc = self.service.clone();
                        let v = version.clone();
                        self.dispatch(ctx, RequestKind::VersionDelete, move || {
                            svc.manifests.delete_version(&v)?;
                            Ok(Payload::Unit("版本已删除".into()))
                        });
                        *close = true;
                    }
                    if widgets::ghost_btn(ui, p, "取消", true) {
                        *close = true;
                    }
                });
            });
            if closed {
                self.dialogs.delete_version = None;
            }
        }

        if let Some(mod_file) = self.dialogs.delete_mod.clone() {
            let closed = widgets::modal_window(ctx, &p, "startrail-delete-mod", "确认删除模组文件", |ui, p, close| {
                widgets::banner(
                    ui,
                    p,
                    BannerLevel::Error,
                    &format!("将永久删除 {}（{}），不可撤销。", mod_file.file_name, format_bytes(mod_file.size)),
                );
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if widgets::danger_btn(ui, p, "确认删除", !self.busy(RequestKind::ModDelete)) {
                        let svc = self.service.clone();
                        let id = self.download_target_id().unwrap_or_default();
                        let file_name = mod_file.file_name.clone();
                        self.dispatch(ctx, RequestKind::ModDelete, move || {
                            svc.mods.delete_mod(&svc.store, &id, &file_name)?;
                            Ok(Payload::Unit("模组文件已删除".into()))
                        });
                        *close = true;
                    }
                    if widgets::ghost_btn(ui, p, "取消", true) {
                        *close = true;
                    }
                });
            });
            if closed {
                self.dialogs.delete_mod = None;
            }
        }

        if self.dialogs.install_version {
            let closed = widgets::modal_window(ctx, &p, "startrail-install-version", "安装 Minecraft / 加载器", |ui, p, _close| {
                self.draw_install_version_modal(ctx, ui, p);
            });
            if closed {
                self.dialogs.install_version = false;
            }
        }

        if self.download.cf_detail.is_some() {
            let closed = widgets::modal_window(ctx, &p, "startrail-cf-files", "CurseForge 文件列表", |ui, p, _close| {
                self.draw_cf_files_modal(ctx, ui, p);
            });
            if closed {
                self.download.cf_detail = None;
                self.download.cf_files.clear();
                self.download.cf_file_error = None;
                self.download.cf_resolving = None;
            }
        }

        if let Some(picker) = self.dialogs.path_picker.clone() {
            let title = match picker.target {
                PathTarget::BackgroundImage => "选择本地背景图",
                PathTarget::OfflineSkinImport => "选择本地玩家皮肤 PNG",
                PathTarget::OfflineSkinExport => "导出玩家皮肤 PNG",
                PathTarget::PresetImport => "导入外观预设 JSON",
                PathTarget::PresetExport => "导出外观预设 JSON",
                _ => "选择本地路径",
            };
            let closed = widgets::modal_window(ctx, &p, "startrail-path-picker", title, |ui, p, _close| {
                self.draw_path_picker(ctx, ui, p, picker);
            });
            if closed {
                self.dialogs.path_picker = None;
                self.dialogs.path_picker_error = None;
            }
        }

        if let Some(bundle) = self.dialogs.preset_preview.clone() {
            let closed = widgets::modal_window(ctx, &p, "startrail-preset-preview", "预览导入的外观预设", |ui, p, close| {
                self.draw_preset_preview_modal(ctx, ui, p, &bundle, close);
            });
            if closed {
                self.dialogs.preset_preview = None;
            }
        }

        if let Some(meta) = self.dialogs.zip_preview.clone() {
            let closed = widgets::modal_window(ctx, &p, "startrail-zip-preview", "确认导入 CurseForge 整合包 ZIP", |ui, p, close| {
                if let Some(path) = &self.dialogs.zip_preview_path {
                    widgets::faint(ui, p, format!("预览文件：{}", path.display()));
                }
                widgets::banner(
                    ui,
                    p,
                    BannerLevel::Info,
                    "确认后将委派核心队列创建真实导入任务；进度与失败原因以 TaskInfo 为准，此处不提前宣称已安装完成。",
                );
                widgets::muted(ui, p, format!("名称：{} · 版本：{}", meta.name, meta.version));
                widgets::muted(
                    ui,
                    p,
                    format!(
                        "来源：{} · 项目 ID：{:?} · 文件 ID：{:?}",
                        meta.source.as_deref().unwrap_or("—"),
                        meta.project_id,
                        meta.file_id
                    ),
                );
                widgets::muted(ui, p, format!("必需模组文件引用：{} 个", meta.required_files.len()));
                if !self.cf_key.configured && !meta.required_files.is_empty() {
                    widgets::banner(
                        ui,
                        p,
                        BannerLevel::Warn,
                        &format!(
                            "存在 {} 个必需文件但 CurseForge API key 未配置（占位符 {} 会被拒绝）；核心不会猜测下载地址，请先在下载中心配置密钥。",
                            meta.required_files.len(),
                            startrail_core::constants::PLACEHOLDER_CF_KEY
                        ),
                    );
                }
                if let Some(mr) = &meta.mrpack {
                    widgets::muted(
                        ui,
                        p,
                        format!("minecraft：{} · loader：{:?} · 覆盖文件：{}", mr.game_version, mr.loader_version, mr.applied_overrides.len()),
                    );
                    widgets::faint(ui, p, format!("已安装可选：{} · 跳过：{}", mr.optional_installed.len(), mr.skipped_files.len()));
                }
                egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                    for f in meta.required_files.iter().take(60) {
                        widgets::faint(ui, p, format!("project {} / file {}", f.project_id, f.file_id));
                    }
                });
                widgets::section_label(ui, p, "新实例名称（可选，留空由核心按 manifest 名称与版本生成）");
                ui.text_edit_singleline(&mut self.dialogs.zip_import_name);
                if !self.dialogs.zip_import_allowed(&self.download.zip_path) {
                    widgets::banner(ui, p, BannerLevel::Warn, "当前 ZIP 路径与预览路径不一致，已阻止导入；请重新点击「预览 ZIP」。");
                }
                if let Some(err) = &self.dialogs.zip_import_error {
                    widgets::banner(ui, p, BannerLevel::Error, err);
                }
                if let Some(task) = self.dialogs.zip_import_status.clone() {
                    widgets::muted(
                        ui,
                        p,
                        format!(
                            "导入任务 {} · {} · {:.0}% · {}",
                            task.id,
                            task_status_label(task.status),
                            (task.progress * 100.0).round(),
                            if task.message.is_empty() { "—".into() } else { task.message.clone() }
                        ),
                    );
                    if let Some(err) = &task.error {
                        widgets::banner(ui, p, BannerLevel::Error, err);
                    }
                    widgets::faint(ui, p, "真实进度与错误可在下方任务列表查看；任务完成后会刷新实例列表。");
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let active_task = self
                        .dialogs
                        .zip_import_status
                        .as_ref()
                        .map(|t| matches!(t.status, TaskStatus::Queued | TaskStatus::Running))
                        .unwrap_or(false);
                    let ok = self.dialogs.zip_import_allowed(&self.download.zip_path)
                        && !self.busy(RequestKind::CfZipImport)
                        && !active_task;
                    if widgets::primary_btn(ui, p, "确认导入", ok) {
                        self.confirm_zip_import(ctx);
                    }
                    if widgets::ghost_btn(ui, p, "关闭", true) {
                        *close = true;
                    }
                });
            });
            if closed {
                self.dialogs.clear_zip_preview();
            }
        }

        if let Some(summary) = self.dialogs.mrpack_preview.clone() {
            let closed = widgets::modal_window(ctx, &p, "startrail-mrpack-preview", "确认导入 Modrinth .mrpack", |ui, p, close| {
                widgets::banner(
                    ui,
                    p,
                    BannerLevel::Info,
                    &format!(
                        "{} · MC {} · {} · 必需文件 {} 个（{}）· 覆盖 {} 项 · 跳过 {} 项",
                        summary.name,
                        summary.version_id,
                        loader_label(summary.loader),
                        summary.required_files.len(),
                        format_bytes(summary.required_bytes),
                        summary.overrides.len(),
                        summary.skipped_files.len()
                    ),
                );
                if let Some(s) = &summary.summary {
                    widgets::muted(ui, p, s);
                }
                for w in &summary.warnings {
                    widgets::banner(ui, p, BannerLevel::Warn, w);
                }
                widgets::section_label(ui, p, "新实例名称");
                ui.text_edit_singleline(&mut self.dialogs.mrpack_name);
                widgets::section_label(ui, p, "可选文件（默认不下载，勾选才安装）");
                if summary.optional_files.is_empty() {
                    widgets::faint(ui, p, "该整合包没有客户端可选文件。");
                } else {
                    egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                        for f in &summary.optional_files {
                            let mut checked = self.dialogs.mrpack_optional_selected.contains(&f.path);
                            if ui.checkbox(&mut checked, format!("{} ({})", f.path, format_bytes(f.file_size))).changed() {
                                if checked {
                                    self.dialogs.mrpack_optional_selected.push(f.path.clone());
                                } else {
                                    self.dialogs.mrpack_optional_selected.retain(|x| x != &f.path);
                                }
                            }
                        }
                    });
                }
                widgets::faint(ui, p, "导入通过 ModProvider::import_mrpack 创建真实任务；失败回滚由 core 负责。");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if widgets::primary_btn(ui, p, "确认导入", !self.busy(RequestKind::MrpackImport)) {
                        let svc = self.service.clone();
                        let token = summary.token.clone();
                        let selected = self.dialogs.mrpack_optional_selected.clone();
                        self.dispatch(ctx, RequestKind::MrpackImport, move || {
                            let task = svc.mods.import_mrpack(&token, selected)?;
                            Ok(Payload::Unit(format!("已加入 .mrpack 导入任务：{}", task.id)))
                        });
                        *close = true;
                    }
                    if widgets::ghost_btn(ui, p, "取消", true) {
                        *close = true;
                    }
                });
            });
            if closed {
                self.dialogs.mrpack_preview = None;
                self.dialogs.mrpack_optional_selected.clear();
            }
        }

        if self.dialogs.account_center {
            let mut action = None;
            let closed = widgets::modal_window(ctx, &p, "startrail-account-center", "账号中心", |ui, p, _close| {
                let screen = ctx.content_rect();
                let target_w = (screen.width() - 108.0).clamp(280.0, 520.0);
                ui.set_min_width(target_w.min(460.0));
                ui.set_max_width(target_w);
                let busy = self.account_busy();
                let busy_label = self.account_busy_label();
                let snapshot = self.account.clone();
                let mut props = super::account_center::AccountCenterProps::new(&snapshot);
                props.busy = busy;
                props.busy_label = busy_label;
                props.compact_embed = screen.height() < 600.0;
                props.max_list_height = Some((screen.height() * 0.28).clamp(110.0, 240.0));
                action = self.account_ui.show_with_props(ui, p, props);
            });
            if let Some(act) = action {
                self.handle_account_action(ctx, act);
            }
            if closed {
                self.dialogs.account_center = false;
            }
        }

        if self.dialogs.path_picker.is_none() {
            if let Some(mut editor)=self.dialogs.skin_editor.clone(){
                let profile=self.account.offline_profiles.iter().find(|p|p.id==editor.id).cloned();
                if let Some(profile)=profile{
                    let closed=widgets::modal_window(ctx,&p,"startrail-offline-skin","离线自定义玩家皮肤",|ui,p,close|{
                        self.draw_offline_skin_editor(ctx,ui,p,&profile,&mut editor,close);
                    });
                    if closed {self.dialogs.skin_editor=None;self.dialogs.account_center=true;}
                    else{self.dialogs.skin_editor=Some(editor);}
                }else{self.dialogs.skin_editor=None; self.dialogs.account_center=true;}
            }
        }

        if self.dialogs.ms_login {
            let closed = widgets::modal_window(ctx, &p, "startrail-ms-login", "微软正版账号登录", |ui, p, _close| {
                self.draw_ms_login(ctx, ui, p);
            });
            if closed {
                self.cancel_auth_poll();
                self.dialogs.ms_login = false;
                self.dialogs.device_code = None;
                self.dialogs.auth_error = None;
            }
        }
    }

    fn draw_preset_preview_modal(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        p: &Palette,
        bundle: &AppearancePresetBundle,
        close: &mut bool,
    ) {
        let preview_appearance = bundle.to_appearance();
        let preview_pal = theme::palette_for(bundle.theme, &preview_appearance);

        widgets::banner(
            ui,
            p,
            BannerLevel::Info,
            "纯数据外观配置（startrail.appearance.v1）：不含任何账号、密钥或本地文件路径；确认后才会生效。",
        );
        ui.add_space(8.0);

        // 实时渲染导入配色的迷你星轨场景预览
        let (preview_rect, _) = ui.allocate_exact_size(vec2(ui.available_width().min(440.0), 86.0), Sense::hover());
        art::draw_preset_preview(ui.painter(), preview_rect, &preview_pal);
        ui.add_space(8.0);

        ui.label(TextToken::CardTitle.rich_text_static(&bundle.name).color(p.text));
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            widgets::badge(ui, p, if bundle.theme == ThemeMode::Dark { "深色主题" } else { "浅色主题" }, Some(preview_pal.accent));
            widgets::badge(ui, p, format!("预设：{}", preview_appearance.preset.label()), Some(preview_pal.accent));
            widgets::badge(
                ui,
                p,
                format!("主色：{}", preview_appearance.accent.as_deref().unwrap_or("跟随预设")),
                None,
            );
            widgets::badge(ui, p, format!("圆角 {:.0}px", preview_appearance.corner_radius), None);
            widgets::badge(
                ui,
                p,
                match preview_appearance.density {
                    LayoutDensity::Compact => "密度：紧凑",
                    LayoutDensity::Comfortable => "密度：舒适",
                    LayoutDensity::Spacious => "密度：宽松",
                },
                None,
            );
            widgets::badge(
                ui,
                p,
                match preview_appearance.background {
                    BackgroundKind::None => "背景：无",
                    BackgroundKind::Procedural => "背景：程序化星轨",
                    BackgroundKind::Image => "背景：程序化星轨",
                },
                None,
            );
            widgets::badge(
                ui,
                p,
                format!(
                    "亮度 {:.2} · 显现度 {:.0}%",
                    preview_appearance.background_brightness,
                    preview_appearance.background_opacity * 100.0
                ),
                None,
            );
            widgets::badge(
                ui,
                p,
                if preview_appearance.motion == MotionPreference::Reduced { "动效：减少" } else { "动效：标准" },
                None,
            );
        });
        ui.add_space(12.0);
        ui.horizontal_wrapped(|ui| {
            if widgets::primary_btn(ui, p, "应用并保存", true) {
                self.apply_imported_preset_bundle(ctx, bundle, true);
                *close = true;
            }
            if widgets::ghost_btn(ui, p, "载入为草稿预览", true) {
                self.apply_imported_preset_bundle(ctx, bundle, false);
                *close = true;
            }
            if widgets::ghost_btn(ui, p, "取消", true) {
                *close = true;
            }
        });
    }

    fn draw_instance_editor(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        p: &Palette,
        ed: &mut InstanceEditor,
        close: &mut bool,
        actions: bool,
    ) {
        if actions {
            ui.add_space(10.0);
            widgets::hairline(ui, p);
            ui.add_space(8.0);
            self.draw_instance_editor_actions(ctx, ui, p, ed, close);
            return;
        }
        widgets::muted(ui, p, "独立目录会为每个实例隔离存档、模组与配置；共享目录指向统一 .minecraft。");
        ui.add_space(6.0);

        widgets::form_row(ui, p, "实例名称", 88.0, |ui| {
            ui.add(egui::TextEdit::singleline(&mut ed.name).hint_text("例如：1.21.1 Fabric 生存").desired_width(240.0));
        });
        widgets::form_row(ui, p, "MC 版本 ID", 88.0, |ui| {
            ui.add(egui::TextEdit::singleline(&mut ed.version_id).desired_width(124.0));
            let mut candidates: Vec<String> = self.installed_versions.iter().map(|v| v.id.clone()).collect();
            for v in self.manifest.versions.iter().filter(|v| v.release_type == "release").take(30) {
                if !candidates.contains(&v.id) {
                    candidates.push(v.id.clone());
                }
            }
            egui::ComboBox::from_id_salt("inst-editor-version")
                .selected_text("从清单选择…")
                .show_ui(ui, |ui| {
                    for c in candidates {
                        if ui.selectable_label(false, &c).clicked() {
                            ed.version_id = c;
                        }
                    }
                });
        });
        widgets::form_row(ui, p, "加载器", 88.0, |ui| {
            for (loader, label) in [
                (LoaderType::Vanilla, "官方原版"),
                (LoaderType::Fabric, "Fabric"),
                (LoaderType::Forge, "Forge"),
                (LoaderType::NeoForge, "NeoForge"),
            ] {
                if widgets::choice_btn(ui, p, label, ed.loader == loader, true) {
                    ed.loader = loader;
                }
            }
            if ed.loader != LoaderType::Vanilla {
                ui.add(
                    egui::TextEdit::singleline(&mut ed.loader_version)
                        .hint_text("加载器版本")
                        .desired_width(110.0),
                );
            }
        });
        widgets::form_row(ui, p, "游戏目录", 88.0, |ui| {
            for (mode, label) in [("isolated", "独立游戏目录"), ("shared", "共享 .minecraft")] {
                if widgets::choice_btn(ui, p, label, ed.game_dir_mode == mode, true) {
                    ed.game_dir_mode = mode.into();
                }
            }
        });
        widgets::form_row(ui, p, "Java 路径", 88.0, |ui| {
            ui.add(egui::TextEdit::singleline(&mut ed.java_path).hint_text("留空自动检测").desired_width(210.0));
            if widgets::ghost_btn(ui, p, "浏览…", true) {
                self.dialogs.open_path_picker(ed.java_path.clone(), true, PathTarget::JavaPath);
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add(egui::Slider::new(&mut ed.memory_mb, 512..=16384).step_by(512.0).text("最大内存 MiB"));
        });
        widgets::form_row(ui, p, "窗口尺寸", 88.0, |ui| {
            ui.add(egui::DragValue::new(&mut ed.window_width).range(320..=7680).prefix("宽 "));
            ui.add(egui::DragValue::new(&mut ed.window_height).range(240..=4320).prefix("高 "));
            ui.checkbox(&mut ed.fullscreen, "全屏");
        });
        widgets::form_row(ui, p, "JVM 参数", 88.0, |ui| {
            ui.add(egui::TextEdit::singleline(&mut ed.jvm_args).desired_width(240.0));
        });
        widgets::form_row(ui, p, "备注", 88.0, |ui| {
            ui.add(egui::TextEdit::singleline(&mut ed.notes).desired_width(240.0));
        });
        widgets::form_row(ui, p, "实例识别色", 88.0, |ui| {
            let cur = theme::parse_hex_accent(&ed.accent).unwrap_or(p.accent).to_array();
            let rgb = &mut [cur[0], cur[1], cur[2]];
            if egui::color_picker::color_edit_button_srgb(ui, rgb).changed() {
                ed.accent = format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]);
            }
            ui.add(egui::TextEdit::singleline(&mut ed.accent).desired_width(90.0));
        });

    }

    fn draw_instance_editor_actions(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        p: &Palette,
        ed: &mut InstanceEditor,
        close: &mut bool,
    ) {
        ui.horizontal(|ui| {
            let ok = !ed.name.trim().is_empty() && !ed.version_id.trim().is_empty() && !ed.pending;
            if widgets::primary_btn(ui, p, if ed.editing_id.is_some() { "保存修改" } else { "创建实例" }, ok) {
                let svc = self.service.clone();
                if let Some(id) = ed.editing_id.clone() {
                    let patch = InstancePatch {
                        id,
                        name: Some(ed.name.trim().to_owned()),
                        version_id: Some(ed.version_id.trim().to_owned()),
                        loader: Some(ed.loader),
                        loader_version: (!ed.loader_version.trim().is_empty()).then(|| ed.loader_version.trim().to_owned()),
                        game_dir_mode: Some(ed.game_dir_mode.clone()),
                        java_path: Some(ed.java_path.trim().to_owned()),
                        memory_mb: Some(ed.memory_mb),
                        window_width: Some(ed.window_width),
                        window_height: Some(ed.window_height),
                        fullscreen: Some(ed.fullscreen),
                        jvm_args: Some(ed.jvm_args.clone()),
                        notes: Some(ed.notes.clone()),
                        accent: Some(ed.accent.trim().to_owned()),
                    };
                    self.dispatch(ctx, RequestKind::InstanceUpdate, move || {
                        let inst = svc.update_instance(patch)?;
                        Ok(Payload::Unit(format!("已保存实例「{}」", inst.name)))
                    });
                } else {
                    let create = InstanceCreate {
                        name: ed.name.trim().to_owned(),
                        version_id: ed.version_id.trim().to_owned(),
                        loader: ed.loader,
                        loader_version: (!ed.loader_version.trim().is_empty()).then(|| ed.loader_version.trim().to_owned()),
                        game_dir_mode: ed.game_dir_mode.clone(),
                        memory_mb: ed.memory_mb,
                        window_width: ed.window_width,
                        window_height: ed.window_height,
                        fullscreen: ed.fullscreen,
                        jvm_args: ed.jvm_args.clone(),
                        notes: (!ed.notes.trim().is_empty()).then(|| ed.notes.trim().to_owned()),
                        accent: Some(ed.accent.trim().to_owned()),
                        java_path: (!ed.java_path.trim().is_empty()).then(|| ed.java_path.trim().to_owned()),
                    };
                    self.dispatch(ctx, RequestKind::InstanceCreate, move || {
                        let inst = svc.create_instance(create)?;
                        Ok(Payload::Unit(format!("已创建实例「{}」", inst.name)))
                    });
                }
                *close = true;
            }
            if widgets::ghost_btn(ui, p, "取消", true) {
                *close = true;
            }
        });
    }

    fn draw_offline_skin_editor(
        &mut self,ctx:&egui::Context,ui:&mut Ui,p:&Palette,
        profile:&startrail_core::model::OfflineProfile,editor:&mut OfflineSkinEditor,close:&mut bool,
    ){
        use startrail_core::model::SkinModel;
        use super::account_center::{AccountAction,FeedbackKind};
        let busy=self.account_busy();
        ui.set_min_width((ctx.content_rect().width()-100.0).clamp(260.0,440.0));
        ui.label(TextToken::BodyStrong.rich_text(ctx,&profile.name).color(p.text));
        ui.label(TextToken::Caption.rich_text(ctx,if profile.skin.is_some(){"已保存本地自定义皮肤"}else{"使用默认星轨皮肤"}).color(p.muted));
        let reduced=self.active_appearance().motion==MotionPreference::Reduced;
        let h=if ctx.content_rect().height()<600.0{105.0}else{140.0};
        editor.preview.draw_with_skin(ui,p,h,reduced,&profile.id,profile.skin.as_ref());
        ui.horizontal_wrapped(|ui|{
            ui.label(TextToken::Body.rich_text(ctx,"手臂模型").color(p.text));
            if widgets::choice_btn(ui,p,"经典（4 像素）",editor.model==SkinModel::Classic,!busy){editor.model=SkinModel::Classic;}
            if widgets::choice_btn(ui,p,"纤细（3 像素）",editor.model==SkinModel::Slim,!busy){editor.model=SkinModel::Slim;}
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui|{
            ui.add(egui::TextEdit::singleline(&mut editor.path).hint_text("本地 .png 文件").desired_width(220.0).interactive(!busy));
            if widgets::ghost_btn(ui,p,"浏览 PNG",!busy){
                self.dialogs.open_path_picker(editor.path.clone(),true,PathTarget::OfflineSkinImport);
            }
        });
        ui.label(TextToken::Caption.rich_text(ctx,"支持 64×64、旧版 64×32（经典）。只保存本地像素，不上传。").color(p.muted));
        ui.horizontal_wrapped(|ui|{
            if widgets::primary_btn(ui,p,"导入并保存",!busy&&!editor.path.trim().is_empty()){
                self.account_ui.clear_feedback();
                self.handle_account_action(ctx,AccountAction::ImportOfflineSkin{id:profile.id.clone(),path:editor.path.trim().to_owned(),model:editor.model});
            }
            if profile.skin.is_some(){
                if widgets::ghost_btn(ui,p,"导出 PNG",!busy){
                    let dst=self.service.store.paths().root().join(format!("{}-skin.png",profile.name));
                    self.dialogs.open_path_picker(dst.to_string_lossy().into_owned(),true,PathTarget::OfflineSkinExport);
                }
                if widgets::ghost_btn(ui,p,"恢复默认",!busy){editor.reset_confirm=true;}
            }
        });
        if editor.reset_confirm{
            widgets::banner(ui,p,BannerLevel::Warn,"移除该档案已保存的自定义皮肤，原始 PNG 文件不会被删除。");
            ui.horizontal_wrapped(|ui|{
                if widgets::danger_btn(ui,p,"确认恢复",!busy){
                    self.account_ui.clear_feedback();
                    self.handle_account_action(ctx,AccountAction::ResetOfflineSkin(profile.id.clone()));
                    editor.reset_confirm=false;
                }
                if widgets::ghost_btn(ui,p,"取消",true){editor.reset_confirm=false;}
            });
        }
        ui.add_space(8.0);
        widgets::hairline(ui,p);
        ui.label(TextToken::BodyStrong.rich_text(ctx,"游戏内显示").color(p.text));
        widgets::muted(ui,p,"原版离线游戏不会自动读取此皮肤。已安装且启用 CustomSkinLoader 的 LocalSkin 时，可同步到当前实例（不安装模组、不改配置）。");
        let target=self.selected().map(|i|(i.id.clone(),i.name.clone()));
        if let Some((id,name))=target {
            ui.label(TextToken::Caption.rich_text(ctx,format!("目标实例：{name}")).color(p.muted));
            if widgets::ghost_btn(ui,p,"同步至当前实例",profile.skin.is_some()&&!busy){
                self.account_ui.clear_feedback();
                self.handle_account_action(ctx,AccountAction::SyncOfflineSkin{id:profile.id.clone(),instance_id:id});
            }
        }
        if let Some(label)=self.account_busy_label(){widgets::muted(ui,p,label);}
        if let Some(f)=&self.account_ui.feedback{
            let kind=match f.kind{FeedbackKind::Error=>BannerLevel::Error,FeedbackKind::Warn=>BannerLevel::Warn,FeedbackKind::Ok=>BannerLevel::Ok,_=>BannerLevel::Info};
            widgets::banner(ui,p,kind,&f.message);
        }
        if widgets::ghost_btn(ui,p,"返回账号中心",!busy){*close=true;}
    }

    fn draw_path_picker(&mut self, ctx: &egui::Context, ui: &mut Ui, p: &Palette, mut pk: PathPicker) {
        widgets::muted(
            ui,
            p,
            match pk.target {
                PathTarget::OfflineSkinImport => "请选择本地 64×64 或 64×32 PNG 皮肤。",
                PathTarget::OfflineSkinExport => "选择目录并填写 PNG 文件名；已有文件不会覆盖。",
                PathTarget::BackgroundImage => "仅选择你授权的本地 PNG / JPEG 图片（≤10 MiB、≤16 MP），不支持 URL。",
                PathTarget::PresetImport => "选择本地 .json 外观预设文件（≤16 KiB，纯外观数据，读取后先预览再决定是否应用）。",
                PathTarget::PresetExport => "填写要导出的本地 .json 文件路径（仅导出主题色/圆角/密度/亮度/动效，不含账号、密钥或图片路径）。",
                _ if pk.select_file => "选择本地文件（如 java.exe / .zip / .mrpack）。",
                _ => "选择本地文件或所在目录。",
            },
        );
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut pk.path_input).desired_width(320.0));
            if widgets::ghost_btn(ui, p, "进入 / 列出", true) {
                self.browse_path(ctx, PathBuf::from(pk.path_input.trim()));
            }
            let confirm_label = match pk.target {
                PathTarget::PresetExport | PathTarget::OfflineSkinExport => "导出到此路径",
                PathTarget::PresetImport => "读取并预览",
                _ => "选用此路径",
            };
            if widgets::primary_btn(ui, p, confirm_label, !pk.path_input.trim().is_empty()) {
                self.apply_picked_path(ctx, pk.target, pk.path_input.trim().to_owned());
                self.dialogs.path_picker = None;
                self.dialogs.path_picker_error = None;
                return;
            }
        });
        if let Some(err) = self.dialogs.path_picker_error.clone().or_else(|| pk.error.clone()) {
            ui.add_space(4.0);
            widgets::banner(ui, p, BannerLevel::Error, &err);
        }
        if let Some(cur) = pk.current.clone() {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                widgets::faint(ui, p, format!("当前目录：{}", cur.display()));
                if icons::compact_button(ui, Icon::ArrowUp, "上级目录", p, false, true) {
                    if let Some(parent) = cur.parent() {
                        self.browse_path(ctx, parent.to_path_buf());
                    }
                }
            });
            ui.add_space(4.0);
            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                for (name, is_dir, size) in pk.entries.clone() {
                    let label = if is_dir { name.clone() } else { format!("{name} ({})", format_bytes(size)) };
                    let icon = if is_dir { Icon::Folder } else { Icon::File };
                    if icons::button(ui, icon, &label, p, false, true) {
                        let candidate = cur.join(&name);
                        if is_dir {
                            if matches!(pk.target,PathTarget::PresetExport|PathTarget::OfflineSkinExport) {
                                let filename=if pk.target==PathTarget::OfflineSkinExport{"player-skin.png"}else{"startrail-appearance.json"};
                                pk.path_input=candidate.join(filename).to_string_lossy().into_owned();
                            } else {
                                pk.path_input = candidate.to_string_lossy().into_owned();
                            }
                            self.browse_path(ctx, candidate);
                        } else if pk.select_file
                            || name.to_ascii_lowercase().ends_with(".zip")
                            || name.to_ascii_lowercase().ends_with(".mrpack")
                            || name.to_ascii_lowercase().ends_with(".json")
                        {
                            self.apply_picked_path(ctx, pk.target, candidate.to_string_lossy().into_owned());
                            self.dialogs.path_picker = None;
                            self.dialogs.path_picker_error = None;
                            return;
                        } else {
                            pk.path_input = candidate.to_string_lossy().into_owned();
                        }
                    }
                }
            });
        }
        self.dialogs.path_picker = Some(pk);
    }

    fn browse_path(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.dialogs.path_picker_error = None;
        self.dispatch(ctx, RequestKind::PathBrowse, move || {
            let (dir, items) = platform::list_dir(&path).map_err(startrail_core::error::CoreError::Http)?;
            Ok(Payload::DirListing(dir, items))
        });
    }

    pub(super) fn path_browse_result(&mut self, dir: PathBuf, items: Vec<(String, bool, u64)>) {
        if let Some(pk) = self.dialogs.path_picker.as_mut() {
            pk.current = Some(dir.clone());
            if matches!(pk.target,PathTarget::PresetExport|PathTarget::OfflineSkinExport) {
                let filename=if pk.target==PathTarget::OfflineSkinExport{"player-skin.png"}else{"startrail-appearance.json"};
                pk.path_input=dir.join(filename).to_string_lossy().into_owned();
            } else {
                pk.path_input = dir.to_string_lossy().into_owned();
            }
            pk.entries = items;
            pk.error = None;
        }
    }

    fn apply_picked_path(&mut self, ctx: &egui::Context, target: PathTarget, path: String) {
        match target {
            PathTarget::JavaPath => {
                self.settings_ui.java_error = None;
                self.settings_ui.ms_error = None;
                if let Some(ed) = self.dialogs.instance_editor.as_mut() {
                    ed.java_path = path;
                } else if self.settings.java_path.as_deref() != Some(path.as_str()) {
                    self.patch_settings(
                        ctx,
                        startrail_core::model::SettingsPatch {
                            java_path: Some(path),
                            ..Default::default()
                        },
                    );
                }
            }
            PathTarget::OfflineSkinImport => {
                if let Some(editor)=self.dialogs.skin_editor.as_mut(){editor.path=path;}
            }
            PathTarget::OfflineSkinExport => {
                if let Some(id)=self.dialogs.skin_editor.as_ref().map(|e|e.id.clone()){
                    self.handle_account_action(ctx,super::account_center::AccountAction::ExportOfflineSkin{id,path});
                }
            }
            PathTarget::ZipPath => self.download.zip_path = path,
            PathTarget::MrpackPath => self.download.mrpack_path = path,
            PathTarget::PresetImport => {
                self.start_preset_import(ctx, PathBuf::from(path));
            }
            PathTarget::PresetExport => {
                self.start_preset_export(ctx, PathBuf::from(path));
            }
            PathTarget::BackgroundImage => {
                let picked = PathBuf::from(&path);
                if let Err(err) = super::background::validate_local_image(&picked) {
                    self.settings_ui.background_error = Some(err);
                    return;
                }
                if self.busy(RequestKind::BackgroundImport) {
                    self.settings_ui.background_error = Some("背景图导入正在进行，请等待完成后再选择".into());
                    return;
                }
                self.settings_ui.background_error = None;
                let gen = self.settings_ui.background_generation;
                let root = self.service.store.paths().root().to_path_buf();
                let seq = self.dispatch(ctx, RequestKind::BackgroundImport, move || {
                    let (rel, image) = super::background::process_local_image(&picked, &root)
                        .map_err(startrail_core::error::CoreError::Http)?;
                    Ok(Payload::BackgroundImported(gen, rel, image))
                });
                self.settings_ui.background_import_inflight = seq.map(|s| (s, gen));
            }
        }
    }

    fn draw_ms_login(&mut self, ctx: &egui::Context, ui: &mut Ui, p: &Palette) {
        widgets::banner(
            ui,
            p,
            BannerLevel::Info,
            "官方微软 OAuth 2.0 设备码流程；用于验证你已拥有的 Minecraft Java 版账号。",
        );
        if !self.auth.client_id_configured {
            ui.add_space(6.0);
            widgets::banner(
                ui,
                p,
                BannerLevel::Warn,
                &format!("请先在「设置」填入你的 Microsoft Client ID（当前占位符：{PLACEHOLDER_MS_CLIENT_ID}）。"),
            );
        }
        if let Some(err) = self.dialogs.auth_error.clone() {
            ui.add_space(6.0);
            widgets::banner(ui, p, BannerLevel::Error, &err);
        }
        if self.auth.signed_in {
            ui.add_space(6.0);
            widgets::banner(
                ui,
                p,
                BannerLevel::Ok,
                &format!(
                    "当前已登录：{}（UUID：{}）。获取新设备码不会提前清除现有凭据。",
                    self.auth.username.as_deref().unwrap_or("微软账号"),
                    self.auth.uuid.as_deref().unwrap_or("—")
                ),
            );
        }
        ui.add_space(8.0);
        if let Some(code) = self.dialogs.device_code.clone() {
            widgets::section_panel(ui, p, "设备验证码", |ui| {
                ui.vertical_centered(|ui| {
                    widgets::section_label(ui, p, "请在微软验证页面输入以下验证码");
                    ui.label(TextToken::HeroTitle.rich_text_static(&code.user_code).color(p.accent));
                    widgets::faint(ui, p, format!("验证地址：{}", code.verification_uri));
                    widgets::faint(ui, p, format!("有效期约 {} 分钟 · 轮询间隔 {} 秒", code.expires_in / 60, code.interval));
                    if !code.message.is_empty() {
                        widgets::muted(ui, p, &code.message);
                    }
                });
            });
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                if widgets::primary_btn(ui, p, "打开微软验证页面", !self.busy(RequestKind::OpenUrl)) {
                    self.open_ms_verification(ctx, &code.verification_uri);
                }
                if widgets::ghost_btn(ui, p, "我已完成授权，验证并登录", !self.busy(RequestKind::DevicePoll)) {
                    self.poll_device(ctx);
                }
                if self.auth_poll_cancel.is_some() && widgets::ghost_btn(ui, p, "取消本地轮询", true) {
                    self.cancel_auth_poll();
                    self.dialogs.device_code = None;
                    self.notify(BannerLevel::Warn, "已取消设备码本地轮询");
                }
                if widgets::ghost_btn(ui, p, "关闭", true) {
                    self.cancel_auth_poll();
                    self.dialogs.ms_login = false;
                    self.dialogs.device_code = None;
                }
            });
        } else {
            ui.horizontal(|ui| {
                if widgets::primary_btn(
                    ui,
                    p,
                    "获取设备码并开始登录",
                    self.auth.client_id_configured && !self.busy(RequestKind::DeviceStart),
                ) {
                    let svc = self.service.clone();
                    self.dialogs.auth_error = None;
                    self.dispatch(ctx, RequestKind::DeviceStart, move || {
                        Ok(Payload::DeviceCode(svc.auth.start_device()?))
                    });
                }
                if widgets::ghost_btn(ui, p, "取消", true) {
                    self.cancel_auth_poll();
                    self.dialogs.ms_login = false;
                }
            });
        }
    }

    fn open_ms_verification(&mut self, ctx: &egui::Context, url: &str) {
        if !self.service.auth.validate_verification_url(url) {
            self.dialogs.auth_error = Some("验证链接未通过服务白名单校验，已拒绝打开；请手动核对后复制链接。".into());
            return;
        }
        let url = url.to_owned();
        self.dispatch(ctx, RequestKind::OpenUrl, move || {
            platform::open_verified_url(&url).map_err(startrail_core::error::CoreError::Http)?;
            Ok(Payload::Unit("已请求系统浏览器打开微软验证页面".into()))
        });
    }

    pub(super) fn poll_device(&mut self, ctx: &egui::Context) {
        let cancel = self.auth_poll_cancel.clone().unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::DevicePoll, move || {
            if cancel.load(Ordering::Relaxed) {
                return Err(startrail_core::error::CoreError::Cancelled);
            }
            Ok(Payload::Auth(svc.auth.poll_device()?))
        });
        if let Some(interval) = self.dialogs.device_code.as_ref().map(|c| c.interval.max(5).min(60)) {
            self.next_auth_poll = Some(std::time::Instant::now() + std::time::Duration::from_secs(interval));
        }
    }
}
