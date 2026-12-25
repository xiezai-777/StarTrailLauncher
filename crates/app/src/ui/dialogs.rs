//! 原生模态弹窗：实例创建/编辑、克隆、安全删除、路径浏览、设备码登录、整合包确认。

use super::helpers::{format_bytes, loader_label, task_status_label};
use super::platform;
use super::theme::Palette;
use super::widgets::{self, BannerLevel};
use super::worker::{Payload, RequestKind};
use super::StarTrailApp;
use egui::{RichText, Ui};
use startrail_core::config::{InstanceCreate, InstancePatch};
use startrail_core::constants::PLACEHOLDER_MS_CLIENT_ID;
use startrail_core::model::{
    DeviceCodeSession, LoaderType, LocalMod, ModpackMeta, MrpackPickSummary, TaskInfo, TaskStatus,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PathTarget {
    JavaPath,
    #[default]
    ZipPath,
    MrpackPath,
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
            accent: "#4f8cff".into(),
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

#[derive(Default)]
pub struct Dialogs {
    pub instance_editor: Option<InstanceEditor>,
    pub clone: Option<(String, String, bool)>, // id, new name, copy_game_files
    pub delete_instance: Option<(String, String, bool, String)>, // id, name, remove_files, typed confirmation
    pub delete_version: Option<String>,
    pub delete_mod: Option<LocalMod>,
    pub install_version: bool,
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
        let any_open = true;

        if let Some(editor) = self.dialogs.instance_editor.clone() {
            let close = false;
            let heading = if editor.editing_id.is_some() { "编辑实例" } else { "新建实例" };
            widgets::modal_window(ctx, &p, "startrail-instance-editor", heading, |ui, p, _close| {
                self.draw_instance_editor(ctx, ui, p, editor);
            });
            if close {
                self.dialogs.instance_editor = None;
            }
        }

        if let Some((id, mut new_name, mut copy_files)) = self.dialogs.clone.clone() {
            let close = false;
            widgets::modal_window(ctx, &p, "startrail-clone", "克隆实例", |ui, p, close| {
                widgets::muted(ui, p, "创建一个独立的新实例；仅当原实例使用独立目录时，才可复制游戏文件。");
                ui.text_edit_singleline(&mut new_name);
                ui.checkbox(&mut copy_files, "同时复制独立游戏目录中的文件（可能耗时）");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if widgets::primary_btn(ui, p, "确认克隆", !new_name.trim().is_empty() && !self.busy(RequestKind::InstanceClone)) {
                        let svc = self.service.clone();
                        let name = new_name.trim().to_owned();
                        self.dispatch(ctx, RequestKind::InstanceClone, move || {
                            let inst = svc.clone_instance(&id, &name, copy_files)?;
                            Ok(Payload::Unit(format!("已克隆为「{}」", inst.name)))
                        });
                        *close = true;
                    }
                    if widgets::ghost_btn(ui, p, "取消", true) {
                        *close = true;
                    }
                });
            });
            if close {
                self.dialogs.clone = None;
            }
        }

        if let Some((id, name, mut remove_files, mut typed)) = self.dialogs.delete_instance.clone() {
            let close = false;
            widgets::modal_window(ctx, &p, "startrail-delete-instance", "确认删除实例", |ui, p, close| {
                let summary = self.home.dir_summary.clone();
                let details = match &summary {
                    Some(s) if s.exists => format!("独立目录含 {} 个文件（{}）{}，含存档：{}",
                        s.file_count, format_bytes(s.total_bytes),
                        if s.mod_count > 0 { format!("，{} 个模组", s.mod_count) } else { String::new() },
                        if s.has_saves { "是" } else { "否" }),
                    _ => "无独立目录文件".into(),
                };
                widgets::banner(ui, p, BannerLevel::Error, &format!(
                    "将删除实例「{name}」。{details}。若勾选删除目录文件，此操作不可撤销。"
                ));
                ui.checkbox(&mut remove_files, "同时永久删除独立游戏目录及全部文件（存档、模组与配置）");
                widgets::section_label(ui, p, &format!("请输入实例名称「{name}」以确认"));
                ui.text_edit_singleline(&mut typed);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let ok = typed.trim() == name && !self.busy(RequestKind::InstanceDelete);
                    if widgets::danger_btn(ui, p, "永久删除", ok) {
                        let svc = self.service.clone();
                        self.dispatch(ctx, RequestKind::InstanceDelete, move || {
                            svc.delete_instance(&id, true, remove_files)?;
                            Ok(Payload::Unit("实例已删除".into()))
                        });
                        *close = true;
                    }
                    if widgets::ghost_btn(ui, p, "取消", true) {
                        *close = true;
                    }
                });
            });
            if close {
                self.dialogs.delete_instance = None;
            }
        }

        if let Some(version) = self.dialogs.delete_version.clone() {
            let close = false;
            widgets::modal_window(ctx, &p, "startrail-delete-version", "确认删除已安装版本", |ui, p, close| {
                widgets::banner(ui, p, BannerLevel::Warn,
                    &format!("将删除已安装版本 {version}。若仍被实例使用，core 会拒绝删除并回到实际错误。"));
                ui.horizontal(|ui| {
                    if widgets::danger_btn(ui, p, "确认删除", !self.busy(RequestKind::VersionDelete)) {
                        let svc = self.service.clone();
                        self.dispatch(ctx, RequestKind::VersionDelete, move || {
                            svc.manifests.delete_version(&version)?;
                            Ok(Payload::Unit("版本已删除".into()))
                        });
                        *close = true;
                    }
                    if widgets::ghost_btn(ui, p, "取消", true) {
                        *close = true;
                    }
                });
            });
            if close {
                self.dialogs.delete_version = None;
            }
        }

        if let Some(mod_file) = self.dialogs.delete_mod.clone() {
            let close = false;
            widgets::modal_window(ctx, &p, "startrail-delete-mod", "确认删除模组文件", |ui, p, close| {
                widgets::banner(ui, p, BannerLevel::Error, &format!(
                    "将永久删除 {}（{}），不可撤销。", mod_file.file_name, format_bytes(mod_file.size)));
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
            if close {
                self.dialogs.delete_mod = None;
            }
        }

        if self.dialogs.install_version {
            let close = false;
            widgets::modal_window(ctx, &p, "startrail-install-version", "安装 Minecraft / 加载器", |ui, p, _close| {
                self.draw_install_version_modal(ctx, ui, p);
            });
            if close {
                self.dialogs.install_version = false;
            }
        }

        if self.download.cf_detail.is_some() {
            let close = false;
            widgets::modal_window(ctx, &p, "startrail-cf-files", "CurseForge 文件列表", |ui, p, _close| {
                self.draw_cf_files_modal(ctx, ui, p);
            });
            if close {
                self.download.cf_detail = None;
            }
        }

        if let Some(picker) = self.dialogs.path_picker.clone() {
            let close = false;
            widgets::modal_window(ctx, &p, "startrail-path-picker", "选择本地路径", |ui, p, _close| {
                self.draw_path_picker(ctx, ui, p, picker);
            });
            if close {
                self.dialogs.path_picker = None;
            }
        }

        if let Some(meta) = self.dialogs.zip_preview.clone() {
            let close = false;
            widgets::modal_window(ctx, &p, "startrail-zip-preview", "确认导入 CurseForge 整合包 ZIP", |ui, p, close| {
                if let Some(path) = &self.dialogs.zip_preview_path {
                    widgets::faint(ui, p, format!("预览文件：{}", path.display()));
                }
                widgets::banner(ui, p, BannerLevel::Info,
                    "确认后将委派核心队列创建真实导入任务；进度与失败原因以 TaskInfo 为准，此处不提前宣称已安装完成。");
                widgets::muted(ui, p, format!("名称：{} · 版本：{}", meta.name, meta.version));
                widgets::muted(ui, p, format!("来源：{} · 项目 ID：{:?} · 文件 ID：{:?}",
                    meta.source.as_deref().unwrap_or("—"), meta.project_id, meta.file_id));
                widgets::muted(ui, p, format!("必需模组文件引用：{} 个", meta.required_files.len()));
                if !self.cf_key.configured && !meta.required_files.is_empty() {
                    widgets::banner(ui, p, BannerLevel::Warn, &format!(
                        "存在 {} 个必需文件但 CurseForge API key 未配置（占位符 {} 会被拒绝）；核心不会猜测下载地址，请先在下载中心配置密钥。",
                        meta.required_files.len(), startrail_core::constants::PLACEHOLDER_CF_KEY));
                }
                if let Some(mr) = &meta.mrpack {
                    widgets::muted(ui, p, format!("minecraft：{} · loader：{:?} · 覆盖文件：{}",
                        mr.game_version, mr.loader_version, mr.applied_overrides.len()));
                    widgets::faint(ui, p, format!("已安装可选：{} · 跳过：{}",
                        mr.optional_installed.len(), mr.skipped_files.len()));
                }
                egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                    for f in meta.required_files.iter().take(60) {
                        widgets::faint(ui, p, format!("project {} / file {}", f.project_id, f.file_id));
                    }
                });
                widgets::section_label(ui, p, "新实例名称（可选，留空由核心按 manifest 名称与版本生成）");
                ui.text_edit_singleline(&mut self.dialogs.zip_import_name);
                if !self.dialogs.zip_import_allowed(&self.download.zip_path) {
                    widgets::banner(ui, p, BannerLevel::Warn,
                        "当前 ZIP 路径与预览路径不一致，已阻止导入；请重新点击「预览 ZIP」。");
                }
                if let Some(err) = &self.dialogs.zip_import_error {
                    widgets::banner(ui, p, BannerLevel::Error, err);
                }
                if let Some(task) = self.dialogs.zip_import_status.clone() {
                    widgets::muted(ui, p, format!("导入任务 {} · {} · {:.0}% · {}",
                        task.id, task_status_label(task.status), (task.progress * 100.0).round(),
                        if task.message.is_empty() { "—".into() } else { task.message.clone() }));
                    if let Some(err) = &task.error {
                        widgets::banner(ui, p, BannerLevel::Error, err);
                    }
                    widgets::faint(ui, p, "真实进度与错误可在下方任务列表查看；任务完成后会刷新实例列表。");
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let active_task = self.dialogs.zip_import_status.as_ref()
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
            if close {
                self.dialogs.clear_zip_preview();
            }
        }

        if let Some(summary) = self.dialogs.mrpack_preview.clone() {
            let close = false;
            widgets::modal_window(ctx, &p, "startrail-mrpack-preview", "确认导入 Modrinth .mrpack", |ui, p, close| {
                widgets::banner(ui, p, BannerLevel::Info, &format!(
                    "{} · MC {} · {} · 必需文件 {} 个（{}）· 覆盖 {} 项 · 跳过 {} 项",
                    summary.name, summary.version_id, loader_label(summary.loader),
                    summary.required_files.len(), format_bytes(summary.required_bytes),
                    summary.overrides.len(), summary.skipped_files.len()));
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
            if close {
                self.dialogs.mrpack_preview = None;
                self.dialogs.mrpack_optional_selected.clear();
            }
        }

        if self.dialogs.ms_login {
            let close = false;
            widgets::modal_window(ctx, &p, "startrail-ms-login", "微软正版账号登录", |ui, p, _close| {
                self.draw_ms_login(ctx, ui, p);
            });
            if close {
                self.cancel_auth_poll();
                self.dialogs.ms_login = false;
                self.dialogs.device_code = None;
                self.dialogs.auth_error = None;
            }
        }

        if !any_open {
            // Esc 关闭任意弹窗：此处仅保留状态一致性，不做额外请求。
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.cancel_auth_poll();
            }
        }
    }

    fn draw_instance_editor(&mut self, ctx: &egui::Context, ui: &mut Ui, p: &Palette, mut ed: InstanceEditor) {
        let mut close = false;
        widgets::muted(ui, p, "独立目录会为每个实例隔离存档、模组与配置；共享目录指向统一 .minecraft。");
        ui.horizontal(|ui| {
            widgets::section_label(ui, p, "实例名称");
            ui.add(egui::TextEdit::singleline(&mut ed.name).desired_width(220.0));
        });
        ui.horizontal(|ui| {
            widgets::section_label(ui, p, "Minecraft 版本 ID");
            ui.add(egui::TextEdit::singleline(&mut ed.version_id).desired_width(140.0));
            let mut candidates: Vec<String> = self.installed_versions.iter().map(|v| v.id.clone()).collect();
            for v in self.manifest.versions.iter().filter(|v| v.release_type == "release").take(30) {
                if !candidates.contains(&v.id) {
                    candidates.push(v.id.clone());
                }
            }
            egui::ComboBox::from_label("")
                .selected_text("从清单选择…")
                .show_ui(ui, |ui| {
                    for c in candidates {
                        if ui.selectable_label(false, &c).clicked() {
                            ed.version_id = c;
                        }
                    }
                });
        });
        ui.horizontal_wrapped(|ui| {
            widgets::section_label(ui, p, "加载器");
            for (loader, label) in [
                (LoaderType::Vanilla, "官方原版"), (LoaderType::Fabric, "Fabric"),
                (LoaderType::Forge, "Forge"), (LoaderType::NeoForge, "NeoForge"),
            ] {
                let active = ed.loader == loader;
                let txt = if active { format!("● {label}") } else { label.to_owned() };
                if widgets::ghost_btn(ui, p, &txt, !active) {
                    ed.loader = loader;
                }
            }
            if ed.loader != LoaderType::Vanilla {
                ui.add(egui::TextEdit::singleline(&mut ed.loader_version).desired_width(110.0));
            }
        });
        ui.horizontal_wrapped(|ui| {
            widgets::section_label(ui, p, "游戏目录");
            for (mode, label) in [("isolated", "独立游戏目录"), ("shared", "共享 .minecraft")] {
                let active = ed.game_dir_mode == mode;
                let txt = if active { format!("● {label}") } else { label.to_owned() };
                if widgets::ghost_btn(ui, p, &txt, !active) {
                    ed.game_dir_mode = mode.into();
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            widgets::section_label(ui, p, "Java 路径（留空自动）");
            ui.add(egui::TextEdit::singleline(&mut ed.java_path).desired_width(220.0));
            if widgets::ghost_btn(ui, p, "浏览…", true) {
                self.dialogs.open_path_picker(ed.java_path.clone(), true, PathTarget::JavaPath);
            }
        });
        ui.horizontal(|ui| {
            ui.add(egui::Slider::new(&mut ed.memory_mb, 512..=16384).step_by(512.0).text("内存 MiB"));
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new("窗口").color(p.muted));
            ui.add(egui::DragValue::new(&mut ed.window_width).range(320..=7680).prefix("宽 "));
            ui.add(egui::DragValue::new(&mut ed.window_height).range(240..=4320).prefix("高 "));
            ui.checkbox(&mut ed.fullscreen, "全屏");
        });
        ui.horizontal(|ui| {
            widgets::section_label(ui, p, "JVM 参数");
            ui.add(egui::TextEdit::singleline(&mut ed.jvm_args).desired_width(240.0));
        });
        ui.horizontal(|ui| {
            widgets::section_label(ui, p, "备注");
            ui.add(egui::TextEdit::singleline(&mut ed.notes).desired_width(240.0));
        });
        ui.horizontal(|ui| {
            widgets::section_label(ui, p, "主题色");
            ui.add(egui::TextEdit::singleline(&mut ed.accent).desired_width(90.0));
        });
        ui.add_space(8.0);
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
                close = true;
            }
            if widgets::ghost_btn(ui, p, "取消", true) {
                close = true;
            }
        });
        self.dialogs.instance_editor = if close { None } else { Some(ed) };
    }

    fn draw_path_picker(&mut self, ctx: &egui::Context, ui: &mut Ui, p: &Palette, mut pk: PathPicker) {
        widgets::muted(ui, p, if pk.select_file { "选择本地文件（如 java.exe / .zip / .mrpack）。" } else { "选择本地文件或所在目录。" });
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut pk.path_input).desired_width(320.0));
            if widgets::ghost_btn(ui, &p, "进入 / 列出", true) {
                self.browse_path(ctx, PathBuf::from(pk.path_input.trim()));
            }
            if widgets::primary_btn(ui, &p, "选用此路径", !pk.path_input.trim().is_empty()) {
                self.apply_picked_path(ctx, pk.target, pk.path_input.trim().to_owned());
                self.dialogs.path_picker = None;
                self.dialogs.path_picker_error = None;
                return;
            }
        });
        if let Some(err) = self.dialogs.path_picker_error.clone().or_else(|| pk.error.clone()) {
            widgets::banner(ui, p, BannerLevel::Error, &err);
        }
        if let Some(cur) = pk.current.clone() {
            ui.horizontal(|ui| {
                widgets::faint(ui, p, format!("当前目录：{}", cur.display()));
                if widgets::ghost_btn(ui, &p, "↑ 上级目录", true) {
                    if let Some(parent) = cur.parent() {
                        self.browse_path(ctx, parent.to_path_buf());
                    }
                }
            });
            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                for (name, is_dir, size) in pk.entries.clone() {
                    let label = if is_dir { format!("📁 {name}") } else { format!("📄 {name} ({})", format_bytes(size)) };
                    if widgets::ghost_btn(ui, p, &label, true) {
                        let candidate = cur.join(&name);
                        if is_dir {
                            pk.path_input = candidate.to_string_lossy().into_owned();
                            self.browse_path(ctx, candidate);
                        } else if pk.select_file || name.to_ascii_lowercase().ends_with(".zip") || name.to_ascii_lowercase().ends_with(".mrpack") {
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
            pk.path_input = dir.to_string_lossy().into_owned();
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
                    ed.java_path = path.clone();
                }
                if self.settings.java_path.as_deref() != Some(path.as_str()) {
                    self.patch_settings(ctx, startrail_core::model::SettingsPatch {
                        java_path: Some(path),
                        ..Default::default()
                    });
                }
            }
            PathTarget::ZipPath => self.download.zip_path = path,
            PathTarget::MrpackPath => self.download.mrpack_path = path,
        }
    }

    fn draw_ms_login(&mut self, ctx: &egui::Context, ui: &mut Ui, p: &Palette) {
        widgets::banner(ui, p, BannerLevel::Info,
            "官方微软 OAuth 2.0 设备码流程；仅用于验证你已拥有的 Minecraft Java 版账号，不提供离线登录或绕过授权。");
        if !self.auth.client_id_configured {
            widgets::banner(ui, p, BannerLevel::Warn, &format!(
                "请先在「设置」填入你的 Microsoft Client ID（当前占位符：{PLACEHOLDER_MS_CLIENT_ID}）。"));
        }
        if let Some(err) = self.dialogs.auth_error.clone() {
            widgets::banner(ui, p, BannerLevel::Error, &err);
        }
        if self.auth.signed_in {
            widgets::banner(ui, p, BannerLevel::Ok, &format!(
                "当前已登录：{}（UUID：{}）。获取新设备码不会提前清除现有凭据。",
                self.auth.username.as_deref().unwrap_or("微软账号"), self.auth.uuid.as_deref().unwrap_or("—")));
        }
        if let Some(code) = self.dialogs.device_code.clone() {
            widgets::section_panel(ui, p, "设备验证码", |ui| {
                ui.vertical_centered(|ui| {
                    widgets::section_label(ui, p, "请在微软验证页面输入以下验证码");
                    ui.label(RichText::new(&code.user_code).size(28.0).strong().color(p.accent));
                    widgets::faint(ui, p, format!("验证地址：{}", code.verification_uri));
                    widgets::faint(ui, p, format!("有效期约 {} 分钟 · 轮询间隔 {} 秒", code.expires_in / 60, code.interval));
                    if !code.message.is_empty() {
                        widgets::muted(ui, p, &code.message);
                    }
                });
            });
            ui.horizontal_wrapped(|ui| {
                if widgets::primary_btn(ui, &p, "打开微软验证页面", !self.busy(RequestKind::OpenUrl)) {
                    self.open_ms_verification(ctx, &code.verification_uri);
                }
                if widgets::ghost_btn(ui, &p, "我已完成授权，验证并登录", !self.busy(RequestKind::DevicePoll)) {
                    self.poll_device(ctx);
                }
                if self.auth_poll_cancel.is_some() && widgets::ghost_btn(ui, &p, "取消本地轮询", true) {
                    self.cancel_auth_poll();
                    self.dialogs.device_code = None;
                    self.notify(BannerLevel::Warn, "已取消设备码本地轮询");
                }
                if widgets::ghost_btn(ui, &p, "关闭", true) {
                    self.cancel_auth_poll();
                    self.dialogs.ms_login = false;
                    self.dialogs.device_code = None;
                }
            });
        } else {
            ui.horizontal(|ui| {
                if widgets::primary_btn(ui, p, "获取设备码并开始登录",
                    self.auth.client_id_configured && !self.busy(RequestKind::DeviceStart)) {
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
        // 只有 AuthProvider 明确确认 url 属于允许的白名单时，才由用户点击触发打开浏览器。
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

