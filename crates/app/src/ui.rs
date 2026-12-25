//! StarTrail 原生中文 GUI（eframe/egui 0.38 + glow）。
//! 所有磁盘/网络/provider 调用均在 worker 线程执行，UI 只收集事件与绘制。

mod dialogs;
mod download;
mod helpers;
mod home;
mod logs;
mod platform;
mod settings;
mod theme;
mod versions;
mod widgets;
mod worker;

#[cfg(test)]
mod tests;

use dialogs::Dialogs;
use download::DownloadUi;
use eframe::App;
use home::HomeUi;
use logs::LogsUi;
use settings::SettingsUi;
use startrail_core::contracts::AppService;
use startrail_core::error::CoreError;
use startrail_core::model::{
    AuthStatus, CFKeyStatus, InstalledVersion, Instance, JavaInfo, LogEntry, RunningProcess,
    Settings, TaskInfo, TaskStatus, ThemeMode, VersionManifest,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use theme::Palette;
use versions::VersionsUi;
use widgets::BannerLevel;
use worker::{Payload, RequestKind, UiEvent, Worker};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Home,
    Download,
    Versions,
    Logs,
    Settings,
}

impl Page {
    pub const ALL: [Page; 5] = [
        Page::Home,
        Page::Download,
        Page::Versions,
        Page::Logs,
        Page::Settings,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Page::Home => "首页",
            Page::Download => "下载中心",
            Page::Versions => "版本管理",
            Page::Logs => "运行日志",
            Page::Settings => "设置",
        }
    }
    pub fn subtitle(self) -> &'static str {
        match self {
            Page::Home => "实例总览与快速启动",
            Page::Download => "CurseForge / Modrinth / 本地模组 / 整合包",
            Page::Versions => "官方版本清单、加载器与完整性校验",
            Page::Logs => "启动命令与游戏输出实时追踪",
            Page::Settings => "账号、Java、密钥与外观",
        }
    }
}

pub struct StarTrailApp {
    pub(super) service: Arc<AppService>,
    pub(super) worker: Worker,
    pub(super) closing: Arc<AtomicBool>,
    pub(super) page: Page,
    pub(super) palette: Palette,
    pub(super) font_installed: bool,
    pub(super) settings: Settings,
    pub(super) instances: Vec<Instance>,
    pub(super) selected_instance: Option<String>,
    pub(super) installed_versions: Vec<InstalledVersion>,
    pub(super) manifest: VersionManifest,
    pub(super) tasks: Vec<TaskInfo>,
    pub(super) logs: Vec<LogEntry>,
    pub(super) running: Vec<RunningProcess>,
    pub(super) auth: AuthStatus,
    pub(super) cf_key: CFKeyStatus,
    pub(super) java_detected: Vec<JavaInfo>,
    pub(super) java_managed: Vec<JavaInfo>,
    pub(super) toasts: Vec<(BannerLevel, String)>,
    pub(super) next_poll: Instant,
    pub(super) next_auth_poll: Option<Instant>,
    pub(super) auth_poll_cancel: Option<Arc<AtomicBool>>,
    pub(super) home: HomeUi,
    pub(super) versions: VersionsUi,
    pub(super) download: DownloadUi,
    pub(super) logs_ui: LogsUi,
    pub(super) settings_ui: SettingsUi,
    pub(super) dialogs: Dialogs,
}

impl StarTrailApp {
    pub fn new(cc: &eframe::CreationContext<'_>, service: Arc<AppService>) -> Self {
        Self::from_ctx(&cc.egui_ctx, service)
    }

    /// 测试与嵌入宿主可直接从已有 egui Context 构造。
    pub fn from_ctx(ctx: &egui::Context, service: Arc<AppService>) -> Self {
        let font_installed = theme::install_system_font(ctx);
        let settings = service.store.settings();
        theme::apply_visuals(ctx, settings.theme);
        let worker = Worker::new();
        let tx = worker.tx.clone();
        let ctx_bg = ctx.clone();
        service.tasks.on_update(Arc::new(move |task| {
            let _ = tx.send(UiEvent {
                seq: 0,
                kind: None,
                payload: Ok(Payload::TaskUpdate(task)),
            });
            ctx_bg.request_repaint();
        }));
        let mut app = Self {
            service,
            worker,
            closing: Arc::new(AtomicBool::new(false)),
            page: Page::Home,
            palette: Palette::for_mode(settings.theme),
            font_installed,
            settings,
            instances: Vec::new(),
            selected_instance: None,
            installed_versions: Vec::new(),
            manifest: VersionManifest::default(),
            tasks: Vec::new(),
            logs: Vec::new(),
            running: Vec::new(),
            auth: AuthStatus::default(),
            cf_key: CFKeyStatus::default(),
            java_detected: Vec::new(),
            java_managed: Vec::new(),
            toasts: Vec::new(),
            next_poll: Instant::now() + Duration::from_millis(900),
            next_auth_poll: None,
            auth_poll_cancel: None,
            home: HomeUi::default(),
            versions: VersionsUi::default(),
            download: DownloadUi { mr_compat_only: true, ..Default::default() },
            logs_ui: LogsUi::default(),
            settings_ui: SettingsUi::default(),
            dialogs: Dialogs::default(),
        };
        app.bootstrap(ctx);
        app
    }

    fn bootstrap(&mut self, ctx: &egui::Context) {
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::Bootstrap, move || {
            Ok(Payload::Instances(svc.list_instances()?))
        });
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::Settings, move || Ok(Payload::Settings(svc.store.settings())));
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::Installed, move || Ok(Payload::Installed(svc.manifests.list_installed()?)));
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::Manifest, move || Ok(Payload::Manifest(svc.manifests.fetch_manifest(false)?)));
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::AuthStatus, move || Ok(Payload::Auth(svc.auth.status())));
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::CfKeyStatus, move || Ok(Payload::CfKey(svc.mods.cf_key_status())));
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::JavaDetected, move || Ok(Payload::JavaDetected(svc.java.detect()?)));
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::JavaManaged, move || Ok(Payload::JavaManaged(svc.java.managed_list()?)));
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::Tasks, move || Ok(Payload::Tasks(svc.tasks.list())));
        self.refresh_poll(ctx);
    }

    pub(super) fn dispatch(
        &mut self,
        ctx: &egui::Context,
        kind: RequestKind,
        job: impl FnOnce() -> Result<Payload, CoreError> + Send + 'static,
    ) -> Option<u64> {
        self.worker.start(kind, ctx, &self.closing, job)
    }

    pub(super) fn notify(&mut self, level: BannerLevel, text: impl Into<String>) {
        let mut msg = text.into();
        msg.truncate(700);
        self.toasts.push((level, msg));
        if self.toasts.len() > 6 {
            self.toasts.remove(0);
        }
    }

    pub(super) fn notify_err(&mut self, err: impl Into<String>) {
        self.notify(BannerLevel::Error, err);
    }

    pub(super) fn busy(&self, kind: RequestKind) -> bool {
        self.worker.is_busy(kind)
    }

    pub(super) fn refresh_instances(&mut self, ctx: &egui::Context) {
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::Instances, move || {
            Ok(Payload::Instances(svc.list_instances()?))
        });
    }

    pub(super) fn refresh_installed(&mut self, ctx: &egui::Context) {
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::Installed, move || {
            Ok(Payload::Installed(svc.manifests.list_installed()?))
        });
    }

    pub(super) fn refresh_poll(&mut self, ctx: &egui::Context) {
        let svc = self.service.clone();
        let selected = self.selected_instance.clone();
        self.dispatch(ctx, RequestKind::Poll, move || {
            let running = svc.launcher.status();
            let logs = svc.launcher.logs(selected.as_deref(), 400);
            Ok(Payload::Poll(running, logs))
        });
    }

    pub(super) fn refresh_auth(&mut self, ctx: &egui::Context) {
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::AuthStatus, move || Ok(Payload::Auth(svc.auth.status())));
    }

    pub(super) fn refresh_java(&mut self, ctx: &egui::Context) {
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::JavaDetected, move || Ok(Payload::JavaDetected(svc.java.detect()?)));
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::JavaManaged, move || Ok(Payload::JavaManaged(svc.java.managed_list()?)));
    }

    pub(super) fn selected(&self) -> Option<&Instance> {
        let id = self.selected_instance.as_deref()?;
        self.instances.iter().find(|i| i.id == id)
    }

    pub(super) fn is_running(&self, id: &str) -> bool {
        self.running.iter().any(|r| r.instance_id == id && r.running)
    }

    pub(super) fn version_installed(&self, id: &str) -> bool {
        self.installed_versions.iter().any(|v| v.id == id)
    }

    /// 每次逻辑帧调用：收集 worker 事件、刷新状态、驱动轮询。
    pub(super) fn tick(&mut self, ctx: &egui::Context) {
        let events: Vec<UiEvent> = self.worker.drain();
        let mut refresh_after_done = false;
        let mut java_task_to_check: Option<String> = None;
        for ev in events {
            let succeeded = ev.payload.is_ok();
            match ev.payload {
                Ok(p) => match p {
                    Payload::Instances(list) => {
                        if let Some(cur) = self.selected_instance.clone() {
                            if !list.iter().any(|i| i.id == cur) {
                                self.selected_instance = list.first().map(|i| i.id.clone());
                            }
                        } else {
                            self.selected_instance = list.first().map(|i| i.id.clone());
                        }
                        if self.home.dir_summary_for.as_deref() != self.selected_instance.as_deref() {
                            self.home.dir_summary_for = self.selected_instance.clone();
                            self.home.dir_summary = None;
                            let svc = self.service.clone();
                            let id = self.selected_instance.clone();
                            if let Some(id) = id {
                                self.dispatch(ctx, RequestKind::DirSummary, move || {
                                    Ok(Payload::DirSummary(svc.instance_dir_summary(&id)?))
                                });
                            }
                        }
                        self.instances = list;
                    }
                    Payload::Settings(s) => {
                        if s.theme != self.settings.theme {
                            self.palette = Palette::for_mode(s.theme);
                            theme::apply_visuals(ctx, s.theme);
                        }
                        self.settings = s;
                    }
                    Payload::Installed(v) => self.installed_versions = v,
                    Payload::Manifest(m) => self.manifest = m,
                    Payload::CfKey(k) => self.cf_key = k,
                    Payload::JavaDetected(j) => self.java_detected = j,
                    Payload::JavaManaged(j) => self.java_managed = j,
                    Payload::JavaResult(res) => {
                        if let Some(r) = res {
                            match r.java.map(|j| j.path).or(r.java_path) {
                                Some(path) => self.notify(BannerLevel::Ok, format!("Java 运行时就绪：{path:?}")),
                                None => self.notify(BannerLevel::Warn, "Java 运行时任务完成，但未提供路径"),
                            }
                        }
                    }
                    Payload::Tasks(t) => self.tasks = t,
                    Payload::TaskUpdate(t) => {
                        if let Some(pos) = self.tasks.iter().position(|x| x.id == t.id) {
                            self.tasks[pos] = t.clone();
                        } else {
                            self.tasks.insert(0, t.clone());
                        }
                        if self.dialogs.zip_import_task.as_deref() == Some(t.id.as_str()) {
                            self.dialogs.zip_import_status = Some(t.clone());
                            match t.status {
                                TaskStatus::Error | TaskStatus::Cancelled => {
                                    self.dialogs.zip_import_error = Some(t.error.clone().unwrap_or_else(|| {
                                        format!("导入任务状态：{}", helpers::task_status_label(t.status))
                                    }));
                                }
                                TaskStatus::Done => self.dialogs.zip_import_error = None,
                                _ => {}
                            }
                        }
                        if t.status == TaskStatus::Done {
                            refresh_after_done = true;
                            if t.kind == startrail_core::model::TaskKind::Java {
                                java_task_to_check = Some(t.id.clone());
                            }
                        }
                    }
                    Payload::Poll(running, logs) => {
                        self.running = running;
                        self.logs = logs;
                    }
                    Payload::Launch(res) => {
                        if res.ok {
                            self.notify(BannerLevel::Ok, match &res.warning {
                                Some(w) => format!("已启动游戏：{w}"),
                                None => "已启动游戏".into(),
                            });
                            self.refresh_poll(ctx);
                        } else {
                            self.notify_err(res.reason.unwrap_or_else(|| "启动失败，请查看日志".into()));
                        }
                    }
                    Payload::Stop(ok) => {
                        self.notify(if ok { BannerLevel::Ok } else { BannerLevel::Warn },
                            if ok { "已请求停止游戏进程" } else { "未找到可停止的运行进程" });
                        self.refresh_poll(ctx);
                    }
                    Payload::DirSummary(s) => self.home.dir_summary = Some(s),
                    Payload::VerifyVersion((ok, problems)) => {
                        if ok {
                            self.notify(BannerLevel::Ok, "版本完整性校验通过");
                        } else {
                            self.notify(BannerLevel::Warn, format!("校验发现 {} 项问题：{}", problems.len(), problems.first().cloned().unwrap_or_default()));
                        }
                    }
                    Payload::LoaderList(r) => {
                        self.versions.loader_list = Some(r);
                    }
                    Payload::CfSearch(list) => {
                        if self.download.cf_search_seq.map(|s| s == ev.seq).unwrap_or(false) {
                            self.download.cf_results = list;
                            self.download.search_error = None;
                            self.download.cf_search_seq = None;
                        }
                    }
                    Payload::CfFiles(list) => {
                        if self.download.cf_files_seq.map(|s| s == ev.seq).unwrap_or(false) {
                            self.download.cf_files = list;
                            self.download.files_error = None;
                            self.download.cf_files_seq = None;
                        }
                    }
                    Payload::CfDownloadQueued(file, task) => {
                        if self.download.cf_resolve_seq == Some(ev.seq) {
                            if let Some(row) = self.download.cf_files.iter_mut()
                                .find(|f| f.id == file.id && f.mod_id == file.mod_id)
                            {
                                *row = file.clone();
                            }
                            self.download.cf_resolving = None;
                            self.download.cf_resolve_seq = None;
                            self.download.cf_file_error = None;
                            self.notify(BannerLevel::Info, format!(
                                "已加入下载队列：{} ({})", file.file_name, task.id));
                        }
                    }
                    Payload::ModrinthSearch(page) => {
                        if self.download.mr_search_seq == Some(ev.seq) {
                            self.download.mr_search = page;
                            self.download.mr_searched = true;
                            self.download.mr_search_error = None;
                            self.download.mr_search_seq = None;
                        }
                    }
                    Payload::ModrinthVersions(list) => {
                        if self.download.mr_versions_seq.map(|s| s == ev.seq).unwrap_or(false) {
                            self.download.mr_versions = list;
                            self.download.files_error = None;
                            self.download.mr_versions_seq = None;
                        }
                    }
                    Payload::LocalMods(list) => {
                        self.download.local_mods = list;
                        self.download.mods_error = None;
                    }
                    Payload::DeviceCode(code) => {
                        self.cancel_auth_poll();
                        self.notify(BannerLevel::Info, "设备码已获取，请在微软验证页面输入验证码");
                        self.dialogs.device_code = Some(code);
                        self.dialogs.auth_error = None;
                        // 按服务给出的 interval 做本地单飞轮询；用户可随时取消。
                        let interval = self.dialogs.device_code.as_ref().map(|c| c.interval.max(5).min(60)).unwrap_or(10);
                        let cancel = Arc::new(AtomicBool::new(false));
                        self.auth_poll_cancel = Some(cancel);
                        self.next_auth_poll = Some(Instant::now() + Duration::from_secs(interval));
                    }
                    Payload::Auth(a) => {
                        if a.signed_in {
                            self.cancel_auth_poll();
                            self.dialogs.device_code = None;
                            self.dialogs.ms_login = false;
                            self.notify(BannerLevel::Ok, format!("已登录：{}", a.username.as_deref().unwrap_or("微软账号")));
                        }
                        self.auth = a;
                    }
                    Payload::Unit(msg) => self.notify(BannerLevel::Ok, msg),
                    Payload::ZipPreview(meta) => {
                        if self.dialogs.zip_preview_seq == Some(ev.seq) {
                            self.dialogs.zip_preview = Some(meta);
                            self.dialogs.zip_preview_seq = None;
                        }
                    }
                    Payload::CfZipQueued(task) => {
                        if self.dialogs.zip_import_seq == Some(ev.seq) {
                            self.dialogs.zip_import_task = Some(task.id.clone());
                            self.dialogs.zip_import_status = Some(task.clone());
                            self.dialogs.zip_import_error = None;
                            self.dialogs.zip_import_seq = None;
                            self.notify(BannerLevel::Info, format!(
                                "已加入 CurseForge ZIP 导入队列：{}（进度见任务列表，不表示已安装完成）",
                                task.id));
                        }
                    }
                    Payload::MrpackPreview(summary) => {
                        self.dialogs.mrpack_name = format!("{} {}", summary.name, summary.version_id);
                        self.dialogs.mrpack_optional_selected.clear();
                        self.dialogs.mrpack_preview = Some(summary);
                    }
                    Payload::DirListing(path, items) => {
                        self.path_browse_result(path, items);
                    }
                },
                Err(ref e) => {
                    let stale = match ev.kind {
                        Some(RequestKind::CfSearch) => self.download.cf_search_seq != Some(ev.seq),
                        Some(RequestKind::CfFiles) => self.download.cf_files_seq != Some(ev.seq),
                        Some(RequestKind::CfDownloadResolve) => self.download.cf_resolve_seq != Some(ev.seq),
                        Some(RequestKind::ModrinthSearch) => self.download.mr_search_seq != Some(ev.seq),
                        Some(RequestKind::ModrinthVersions) => self.download.mr_versions_seq != Some(ev.seq),
                        Some(RequestKind::ZipPreview) => self.dialogs.zip_preview_seq != Some(ev.seq),
                        Some(RequestKind::CfZipImport) => self.dialogs.zip_import_seq != Some(ev.seq),
                        _ => false,
                    };
                    if !stale {
                        match ev.kind {
                        Some(RequestKind::CfSearch) => {
                            self.download.cf_search_seq = None;
                            self.download.search_error = Some(e.clone());
                        }
                        Some(RequestKind::CfFiles | RequestKind::ModrinthVersions) => {
                            if ev.kind == Some(RequestKind::CfFiles) {
                                self.download.cf_files_seq = None;
                            } else {
                                self.download.mr_versions_seq = None;
                            }
                            self.download.files_error = Some(e.clone());
                        }
                        Some(RequestKind::CfDownloadResolve) => {
                            self.download.cf_resolving = None;
                            self.download.cf_resolve_seq = None;
                            self.download.cf_file_error = Some(e.clone());
                        }
                        Some(RequestKind::ModrinthSearch) => {
                            self.download.mr_search_seq = None;
                            self.download.mr_search_error = Some(e.clone());
                        }
                        Some(RequestKind::ZipPreview) => {
                            self.dialogs.zip_preview_seq = None;
                            self.dialogs.zip_import_error = Some(e.clone());
                        }
                        Some(RequestKind::CfZipImport) => {
                            self.dialogs.zip_import_seq = None;
                            self.dialogs.zip_import_error = Some(e.clone());
                        }
                        Some(RequestKind::LocalMods | RequestKind::ModToggle | RequestKind::ModDelete) => self.download.mods_error = Some(e.clone()),
                        Some(RequestKind::LoaderList) => self.versions.loader_error = Some(e.clone()),
                        Some(RequestKind::JavaDetected | RequestKind::JavaManaged | RequestKind::JavaEnsure) => self.settings_ui.java_error = Some(e.clone()),
                        Some(RequestKind::DeviceStart | RequestKind::DevicePoll) => {
                            self.settings_ui.ms_error = Some(e.clone());
                            self.dialogs.auth_error = Some(e.clone());
                            self.cancel_auth_poll();
                        }
                        Some(RequestKind::PathBrowse) => self.dialogs.path_picker_error = Some(e.clone()),
                        _ => {}
                        }
                        self.notify_err(e);
                    }
                }
            }
            if succeeded {
            if let Some(kind) = ev.kind {
                if matches!(kind, RequestKind::InstanceCreate | RequestKind::InstanceUpdate) {
                    self.dialogs.instance_editor = None;
                    self.refresh_instances(ctx);
                } else if matches!(kind, RequestKind::InstanceClone) {
                    self.dialogs.clone = None;
                    self.refresh_instances(ctx);
                } else if matches!(kind, RequestKind::InstanceDelete) {
                    self.dialogs.delete_instance = None;
                    self.refresh_instances(ctx);
                    self.refresh_installed(ctx);
                } else if kind == RequestKind::ModDelete {
                    self.dialogs.delete_mod = None;
                    self.refresh_local_mods(ctx);
                } else if kind == RequestKind::VersionDelete {
                    self.dialogs.delete_version = None;
                    self.refresh_installed(ctx);
                } else if kind == RequestKind::MrpackImport {
                    self.dialogs.mrpack_preview = None;
                    self.refresh_instances(ctx);
                }
            }
            }
        }

        if refresh_after_done {
            let svc = self.service.clone();
            self.dispatch(ctx, RequestKind::Installed, move || {
                Ok(Payload::Installed(svc.manifests.list_installed()?))
            });
            self.refresh_instances(ctx);
            self.refresh_poll(ctx);
        }
        if let Some(task_id) = java_task_to_check {
            let svc = self.service.clone();
            self.dispatch(ctx, RequestKind::JavaResult, move || {
                Ok(Payload::JavaResult(svc.java.runtime_result(&task_id)))
            });
            self.refresh_java(ctx);
        }

        // 到期的本地轮询（日志/运行状态）与设备码轮询。
        let now = Instant::now();
        if now >= self.next_poll {
            self.refresh_poll(ctx);
            self.next_poll = now + Duration::from_millis(1200);
        }
        if let Some(due) = self.next_auth_poll {
            if now >= due && self.dialogs.device_code.is_some() {
                self.next_auth_poll = None;
                self.poll_device(ctx);
            }
        }

        let repaint_in = if self.auth_poll_cancel.is_some() {
            Duration::from_millis(600)
        } else if self.worker.busy.values().next().is_some()
            || self.running.iter().any(|r| r.running)
            || self.tasks.iter().any(|t| matches!(t.status, startrail_core::model::TaskStatus::Running | startrail_core::model::TaskStatus::Queued))
        {
            Duration::from_millis(400)
        } else {
            Duration::from_millis(1200)
        };
        ctx.request_repaint_after(repaint_in);
    }

    pub(super) fn cancel_auth_poll(&mut self) {
        self.next_auth_poll = None;
        if let Some(flag) = self.auth_poll_cancel.take() {
            flag.store(true, Ordering::Relaxed);
            // Invalidate the actual provider's in-flight request as well as the UI flag.
            let _ = self.service.auth.cancel_device();
        }
    }

    fn handle_close(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) {
            self.closing.store(true, Ordering::Relaxed);
            self.cancel_auth_poll();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// 绘制完整原生界面；测试也可以直接调用（不依赖 eframe::Frame）。
    pub fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let p = self.palette;
        self.handle_close(&ctx);

        // 快捷键 Ctrl+1..5 与 Esc 关闭弹窗。
        let mut nav_to: Option<Page> = None;
        ctx.input(|i| {
            if i.modifiers.ctrl || i.modifiers.command {
                for (idx, page) in Page::ALL.iter().enumerate() {
                    let key = match idx {
                        0 => egui::Key::Num1,
                        1 => egui::Key::Num2,
                        2 => egui::Key::Num3,
                        3 => egui::Key::Num4,
                        4 => egui::Key::Num5,
                        _ => continue,
                    };
                    if i.key_pressed(key) {
                        nav_to = Some(*page);
                    }
                }
            }
        });
        if let Some(pg) = nav_to {
            self.page = pg;
        }

        let compact = ui.available_width() < 860.0;
        if compact {
            egui::Panel::top("top_nav").show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new("✦ 星轨 StarTrail").strong().color(p.accent));
                    ui.separator();
                    for page in Page::ALL {
                        let active = self.page == page;
                        let btn = egui::Button::new(egui::RichText::new(page.label()).color(if active { p.accent } else { p.muted }))
                            .fill(if active { p.accent_soft } else { p.surface })
                            .stroke(egui::Stroke::NONE)
                            .corner_radius(egui::CornerRadius::same(6));
                        if ui.add(btn).clicked() {
                            self.page = page;
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::ghost_btn(ui, &p, if p.bg.r() < 100 { "☀ 浅色" } else { "☾ 深色" }, true) {
                            self.toggle_theme(&ctx);
                        }
                        if widgets::ghost_btn(ui, &p, if self.auth.signed_in { "● 已登录" } else { "○ 登录" }, true) {
                            self.dialogs.ms_login = true;
                        }
                    });
                });
            });
        } else {
            egui::Panel::left("left_nav")
                .resizable(false)
                .exact_size(206.0)
                .frame(egui::Frame::default().fill(p.surface).stroke(egui::Stroke::new(1.0, p.border)))
                .show(ui, |ui| {
                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("✦").size(28.0).color(p.accent));
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new("星轨启动器").size(16.0).strong().color(p.text));
                            ui.label(egui::RichText::new("StarTrail · Rust").size(10.5).color(p.faint));
                        });
                    });
                    ui.add_space(16.0);
                    ui.separator();
                    ui.add_space(8.0);
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        for (idx, page) in Page::ALL.iter().enumerate() {
                            let active = self.page == *page;
                            let label = if page == &Page::Download && self.active_task_count() > 0 {
                                format!("{}  · {}", page.label(), self.active_task_count())
                            } else {
                                format!("{}  ", page.label())
                            };
                            let btn = egui::Button::new(
                                egui::RichText::new(label).size(13.5).strong().color(if active { p.text } else { p.muted }),
                            )
                            .fill(if active { p.accent_soft } else { p.surface })
                            .stroke(egui::Stroke::new(if active { 1.2 } else { 0.0 }, p.accent))
                            .corner_radius(egui::CornerRadius::same(8))
                            .min_size(egui::vec2(170.0, 36.0));
                            if ui.add(btn).clicked() {
                                self.page = *page;
                            }
                            if idx == 0 {
                                widgets::faint(ui, &p, "Ctrl+1–5 切换页面");
                            }
                        }
                    });
                    ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                        ui.add_space(8.0);
                        widgets::faint(ui, &p, format!("v{} · eframe/glow", startrail_core::constants::LAUNCHER_VERSION));
                        ui.add_space(4.0);
                        let account_text = if self.auth.signed_in {
                            format!("● {}", self.auth.username.as_deref().unwrap_or("已登录"))
                        } else {
                            "○ 未登录 · 点击登录".into()
                        };
                        if widgets::ghost_btn(ui, &p, &account_text, true) {
                            self.dialogs.ms_login = true;
                        }
                        ui.add_space(6.0);
                    });
                });
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::default().fill(p.bg))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        widgets::title(ui, &p, self.page.label());
                        widgets::faint(ui, &p, self.page.subtitle());
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !compact && widgets::ghost_btn(ui, &p, if self.settings.theme == ThemeMode::Dark { "☀ 浅色主题" } else { "☾ 深色主题" }, true) {
                            self.toggle_theme(&ctx);
                        }
                        widgets::chip(ui, &p, self.auth.signed_in, if self.auth.signed_in { "正版已登录" } else { "未登录" });
                        widgets::chip(ui, &p, self.cf_key.configured, if self.cf_key.configured { "CF 就绪" } else { "CF 需密钥" });
                        if self.active_task_count() > 0 {
                            widgets::badge(ui, &p, format!("{} 个任务进行中", self.active_task_count()), Some(p.accent));
                        }
                    });
                });
                ui.separator();
                if !self.font_installed {
                    widgets::banner(ui, &p, BannerLevel::Warn,
                        "未检测到系统 CJK 字体，中文可能显示为方框；请安装系统微软雅黑/苹方/Noto Sans CJK 字体。启动器不会下载或嵌入字库。");
                }
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.page {
                        Page::Home => self.draw_home(&ctx, ui),
                        Page::Download => self.draw_download(&ctx, ui),
                        Page::Versions => self.draw_versions(&ctx, ui),
                        Page::Logs => self.draw_logs(&ctx, ui),
                        Page::Settings => self.draw_settings(&ctx, ui),
                    });
            });

        self.draw_dialogs(&ctx);
        widgets::toast_area(&ctx, &p, &self.toasts);
    }

    pub(super) fn active_task_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|t| matches!(t.status, startrail_core::model::TaskStatus::Running | startrail_core::model::TaskStatus::Queued))
            .count()
    }

    fn toggle_theme(&mut self, ctx: &egui::Context) {
        let next = match self.settings.theme {
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
        };
        self.settings.theme = next;
        self.palette = Palette::for_mode(next);
        theme::apply_visuals(ctx, next);
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::SettingsSave, move || {
            let s = svc.store.update_settings(startrail_core::model::SettingsPatch {
                theme: Some(next),
                ..Default::default()
            })?;
            Ok(Payload::Settings(s))
        });
    }
}

impl App for StarTrailApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.tick(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }
}
