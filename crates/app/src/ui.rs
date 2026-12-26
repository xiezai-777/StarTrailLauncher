//! StarTrail 原生中文 GUI（eframe/egui 0.38 + glow）。
//! 所有磁盘/网络/provider 调用均在 worker 线程执行，UI 只收集事件与绘制。

pub mod account_center;
mod art;
mod background;
mod dialogs;
mod download;
mod helpers;
mod home;
mod icons;
mod logs;
pub(crate) mod offline_skin;
mod platform;
pub(crate) mod settings;
mod skin_preview;
pub(crate) mod theme;
mod versions;
mod widgets;
mod worker;
pub(crate) mod window_icon;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod visual;
#[cfg(test)]
mod visual_tests;

use account_center::{AccountAction, AccountCenterUi};
use dialogs::Dialogs;
use download::DownloadUi;
use eframe::App;
use home::HomeUi;
use logs::LogsUi;
use settings::SettingsUi;
use startrail_core::contracts::AppService;
use startrail_core::error::CoreError;
use startrail_core::model::{
    AccountMode, AccountSnapshot, AuthStatus, CFKeyStatus, InstalledVersion, Instance, JavaInfo,
    LogEntry, RunningProcess, Settings, TaskInfo, TaskStatus, ThemeMode, VersionManifest,
};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use theme::Palette;
use theme::typography::TextToken;
use versions::VersionsUi;
use widgets::BannerLevel;
use worker::{AccountOutcome, Payload, RequestKind, UiEvent, Worker};

pub(super) const TOP_BAR_HEIGHT: f32 = 48.0;
const NAV_TRANSITION_SECS: f32 = theme::STATE_SECS;
const WINDOW_RESIZE_EDGE: f32 = 5.0;
const WINDOW_RESIZE_CORNER: f32 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Home,
    Instances,
    Download,
    Versions,
    Logs,
    Settings,
}

impl Page {
    pub const ALL: [Page; 6] = [
        Page::Home,
        Page::Instances,
        Page::Download,
        Page::Versions,
        Page::Logs,
        Page::Settings,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Page::Home => "首页",
            Page::Instances => "实例管理",
            Page::Download => "下载中心",
            Page::Versions => "版本管理",
            Page::Logs => "运行日志",
            Page::Settings => "设置",
        }
    }
    pub fn nav_label(self) -> &'static str {
        match self {
            Page::Home => "首页",
            Page::Instances => "实例",
            Page::Download => "下载",
            Page::Versions => "版本",
            Page::Logs => "日志",
            Page::Settings => "设置",
        }
    }
    pub fn icon(self) -> icons::Icon {
        match self {
            Page::Home => icons::Icon::Home,
            Page::Instances => icons::Icon::Cube,
            Page::Download => icons::Icon::Download,
            Page::Versions => icons::Icon::Versions,
            Page::Logs => icons::Icon::Terminal,
            Page::Settings => icons::Icon::Settings,
        }
    }
    pub fn subtitle(self) -> &'static str {
        match self {
            Page::Home => "",
            Page::Instances => "游戏实例、独立版本目录与运行配置",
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
    pub(super) account: AccountSnapshot,
    pub(super) account_ui: AccountCenterUi,
    pub(super) account_queue: VecDeque<AccountAction>,
    pub(super) account_inflight: Option<(u64, AccountAction)>,
    pub(super) account_generation: u64,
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
    titlebar_drag_sent: bool,
}

impl StarTrailApp {
    pub fn new(cc: &eframe::CreationContext<'_>, service: Arc<AppService>) -> Self {
        Self::from_ctx(&cc.egui_ctx, service)
    }

    /// 测试与嵌入宿主可直接从已有 egui Context 构造。
    pub fn from_ctx(ctx: &egui::Context, service: Arc<AppService>) -> Self {
        let font_installed = theme::install_system_font(ctx);
        let settings = service.store.settings();
        theme::apply_visuals(ctx, settings.theme, &settings.appearance);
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
            palette: theme::palette_for(settings.theme, &settings.appearance),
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
            account: AccountSnapshot::default(),
            account_ui: AccountCenterUi::default(),
            account_queue: VecDeque::new(),
            account_inflight: None,
            account_generation: 0,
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
            titlebar_drag_sent: false,
        };
        app.bootstrap(ctx);
        let initial_appearance = app.settings.appearance.clone();
        app.apply_appearance_preview(ctx, &initial_appearance);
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
        let gen = self.account_generation;
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::AccountSnapshot, move || {
            Ok(Payload::AccountSnapshot(svc.account_snapshot(), gen))
        });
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

    pub(super) fn refresh_account(&mut self, ctx: &egui::Context) {
        let gen = self.account_generation;
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::AccountSnapshot, move || {
            Ok(Payload::AccountSnapshot(svc.account_snapshot(), gen))
        });
    }

    pub(super) fn account_busy(&self) -> bool {
        self.busy(RequestKind::AccountMutation)
            || self.busy(RequestKind::AccountSnapshot)
            || self.busy(RequestKind::AuthLogout)
            || !self.account_queue.is_empty()
    }

    pub(super) fn account_busy_label(&self) -> Option<&'static str> {
        if let Some((_, ref action)) = self.account_inflight {
            return Some(match action {
                AccountAction::CreateOffline(_) => "正在创建并切换离线档案…",
                AccountAction::SelectOffline(_) => "正在切换本地离线档案…",
                AccountAction::DeleteOffline(_) => "正在删除本地离线档案…",
                AccountAction::SwitchMicrosoft => "正在切回微软正版模式…",
                AccountAction::OpenOfflineSkin(_) => "正在打开皮肤编辑器…",
                AccountAction::ImportOfflineSkin { .. } => "正在验证和保存皮肤…",
                AccountAction::ResetOfflineSkin(_) => "正在恢复默认皮肤…",
                AccountAction::ExportOfflineSkin { .. } => "正在导出皮肤…",
                AccountAction::SyncOfflineSkin { .. } => "正在同步本地皮肤…",
                AccountAction::OpenMsLogin => "正在准备微软登录…",
                AccountAction::LogoutMicrosoft => "正在退出微软登录…",
            });
        }
        if self.busy(RequestKind::AuthLogout) {
            Some("正在退出微软登录…")
        } else if self.busy(RequestKind::AccountSnapshot) {
            Some("正在同步账号状态…")
        } else {
            None
        }
    }

    /// 接收纯 UI 组件 `AccountCenterUi` 返回的类型化意图并路由至后台 Worker。
    /// 账号变更进入 FIFO 串行队列，避免单飞忙时丢失用户操作。
    pub(super) fn handle_account_action(&mut self, ctx: &egui::Context, action: AccountAction) {
        match action {
            AccountAction::OpenMsLogin => {
                self.dialogs.account_center = false;
                self.dialogs.ms_login = true;
            }
            AccountAction::LogoutMicrosoft => {
                let gen = self.account_generation;
                let svc = self.service.clone();
                self.dispatch(ctx, RequestKind::AuthLogout, move || {
                    let _ = svc.auth.logout()?;
                    Ok(Payload::AccountSnapshot(svc.account_snapshot(), gen))
                });
            }
            AccountAction::OpenOfflineSkin(id) => {
                if let Some(profile)=self.account.offline_profiles.iter().find(|p|p.id==id) {
                    self.dialogs.account_center=false;
                    self.account_ui.clear_feedback();
                    self.dialogs.skin_editor=Some(dialogs::OfflineSkinEditor::new(profile));
                }
            }
            AccountAction::CreateOffline(_)
            | AccountAction::ImportOfflineSkin { .. }
            | AccountAction::ResetOfflineSkin(_)
            | AccountAction::ExportOfflineSkin { .. }
            | AccountAction::SyncOfflineSkin { .. }
            | AccountAction::SelectOffline(_)
            | AccountAction::DeleteOffline(_)
            | AccountAction::SwitchMicrosoft => {
                self.account_queue.push_back(action);
                self.pump_account_queue(ctx);
            }
        }
    }

    pub(super) fn pump_account_queue(&mut self, ctx: &egui::Context) {
        if self.busy(RequestKind::AccountMutation) || self.account_inflight.is_some() {
            return;
        }
        let Some(action) = self.account_queue.pop_front() else {
            return;
        };
        let svc = self.service.clone();
        let tracked = action.clone();
        let seq = self.dispatch(ctx, RequestKind::AccountMutation, move || {
            let outcome = match action {
                AccountAction::CreateOffline(name) => {
                    let created = svc.store.create_offline_profile(&name)?;
                    AccountOutcome::CreatedOffline(created.name)
                }
                AccountAction::SelectOffline(id) => {
                    let selected = svc.store.select_offline_profile(&id)?;
                    AccountOutcome::SelectedOffline(selected.name)
                }
                AccountAction::DeleteOffline(id) => {
                    let was_active = svc
                        .store
                        .active_offline_profile()
                        .map(|p| p.id == id)
                        .unwrap_or(false);
                    let deleted_name = svc
                        .store
                        .list_offline_profiles()
                        .into_iter()
                        .find(|p| p.id == id)
                        .map(|p| p.name);
                    svc.store.delete_offline_profile(&id)?;
                    AccountOutcome::DeletedOffline {
                        deleted_name,
                        fell_back_to_ms: was_active,
                    }
                }
                AccountAction::ImportOfflineSkin{id,path,model}=>{
                    let skin=offline_skin::import(std::path::Path::new(&path),model)?;
                    let profile=svc.store.set_offline_skin(&id,Some(skin))?;
                    AccountOutcome::SkinSaved(profile.name)
                }
                AccountAction::ResetOfflineSkin(id)=>{
                    let profile=svc.store.set_offline_skin(&id,None)?;
                    AccountOutcome::SkinReset(profile.name)
                }
                AccountAction::ExportOfflineSkin{id,path}=>{
                    let profile=svc.store.list_offline_profiles().into_iter().find(|p|p.id==id)
                        .ok_or_else(||startrail_core::error::CoreError::Http("离线档案不存在".into()))?;
                    let skin=profile.skin.as_ref().ok_or_else(||startrail_core::error::CoreError::Http("尚未导入皮肤".into()))?;
                    offline_skin::export(std::path::Path::new(&path),skin)?;
                    AccountOutcome::SkinExported(path)
                }
                AccountAction::SyncOfflineSkin{id,instance_id}=>{
                    let path=offline_skin::sync_to_instance(&svc.store,&id,&instance_id)?;
                    AccountOutcome::SkinSynced(path.to_string_lossy().into_owned())
                }
                AccountAction::SwitchMicrosoft => {
                    svc.store.select_microsoft_account()?;
                    AccountOutcome::SwitchedMicrosoft
                }
                AccountAction::OpenMsLogin | AccountAction::LogoutMicrosoft | AccountAction::OpenOfflineSkin(_) => {
                    AccountOutcome::SwitchedMicrosoft
                }
            };
            let snapshot = svc.account_snapshot();
            Ok(Payload::AccountMutationDone(outcome, snapshot))
        });
        if let Some(seq) = seq {
            self.account_inflight = Some((seq, tracked));
        } else if !self.closing.load(Ordering::Relaxed) {
            self.account_queue.push_front(tracked);
        }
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

    pub(super) fn active_running_count(&self) -> usize {
        self.running.iter().filter(|r| r.running).count()
    }

    pub(super) fn version_installed(&self, id: &str) -> bool {
        self.installed_versions.iter().any(|v| v.id == id)
    }

    /// 每次逻辑帧调用：收集 worker 事件、刷新状态、驱动轮询。
    pub(super) fn tick(&mut self, ctx: &egui::Context) {
        self.poll_preset_io();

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
                        let changed = s.theme != self.settings.theme || s.appearance != self.settings.appearance;
                        self.settings = s;
                        if changed && self.settings_ui.appearance_draft.is_none() {
                            self.sync_visuals(ctx);
                        }
                        if ev.kind == Some(RequestKind::SettingsSave)
                            && self.settings_ui.appearance_pending_seq.is_some_and(|s| s == ev.seq)
                        {
                            self.on_settings_saved(ctx);
                        }
                        if ev.kind == Some(RequestKind::SettingsSave) {
                            self.on_home_sections_saved(ev.seq);
                        }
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
                    Payload::Tasks(t) => {
                        for task in t {
                            match self.tasks.iter_mut().find(|x| x.id == task.id) {
                                Some(cur) if task.updated_at > cur.updated_at => *cur = task,
                                Some(_) => {}
                                None => self.tasks.push(task),
                            }
                        }
                    }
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
                            self.refresh_instances(ctx); // 刷新真实最近游玩记录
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
                        self.auth = a.clone();
                        self.account.microsoft = a;
                        self.account_ui.sync_snapshot(&self.account);
                    }
                    Payload::AccountSnapshot(snap, gen) => {
                        let logout = ev.kind == Some(RequestKind::AuthLogout);
                        if gen >= self.account_generation || logout {
                            if logout {
                                self.account_generation = self.account_generation.saturating_add(1);
                                self.account_ui.on_ms_logged_out();
                                self.notify(BannerLevel::Info, "已退出微软正版登录");
                            }
                            self.auth = snap.microsoft.clone();
                            self.account = snap;
                            self.account_ui.sync_snapshot(&self.account);
                        }
                    }
                    Payload::AccountMutationDone(outcome, snap) => {
                        self.account_inflight = None;
                        self.account_generation = self.account_generation.saturating_add(1);
                        self.auth = snap.microsoft.clone();
                        self.account = snap;
                        self.account_ui.sync_snapshot(&self.account);
                        match outcome {
                            AccountOutcome::CreatedOffline(name) => {
                                self.account_ui.on_offline_created(&name);
                                self.notify(BannerLevel::Ok, format!("已创建并启用离线档案「{name}」"));
                            }
                            AccountOutcome::SelectedOffline(name) => {
                                self.account_ui.on_offline_selected(&name);
                                self.notify(BannerLevel::Ok, format!("已切换至离线档案「{name}」"));
                            }
                            AccountOutcome::DeletedOffline { deleted_name, fell_back_to_ms } => {
                                self.account_ui.on_offline_deleted(deleted_name.as_deref(), fell_back_to_ms);
                                self.notify(
                                    BannerLevel::Info,
                                    if fell_back_to_ms {
                                        "已删除当前离线档案并回退微软模式（已保留正版凭据）"
                                    } else {
                                        "已删除本地离线档案"
                                    },
                                );
                            }
                            AccountOutcome::SkinSaved(name) => {
                                self.account_ui.feedback=Some(account_center::InlineFeedback::ok(format!("已保存「{name}」的自定义皮肤")));
                                self.notify(BannerLevel::Ok,"本地皮肤已保存");
                            }
                            AccountOutcome::SkinReset(name) => {
                                self.account_ui.feedback=Some(account_center::InlineFeedback::ok(format!("已恢复「{name}」的默认皮肤")));
                                self.notify(BannerLevel::Ok,"已恢复默认皮肤");
                            }
                            AccountOutcome::SkinExported(path) => {
                                self.account_ui.feedback=Some(account_center::InlineFeedback::ok(format!("PNG 已导出：{path}")));
                                self.notify(BannerLevel::Ok,"皮肤 PNG 已导出");
                            }
                            AccountOutcome::SkinSynced(path) => {
                                self.account_ui.feedback=Some(account_center::InlineFeedback::ok(format!("本地 CSL 皮肤已同步：{path}")));
                                self.notify(BannerLevel::Ok,"已同步至实例的 LocalSkin 目录");
                            }
                            AccountOutcome::SwitchedMicrosoft => {
                                self.account_ui.on_switched_microsoft(self.account.microsoft.signed_in);
                                self.notify(BannerLevel::Ok, "已切回微软正版模式（已保留既有正版凭据）");
                            }
                        }
                        self.pump_account_queue(ctx);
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
                    Payload::BackgroundImported(gen, rel, image) => {
                        let current = self.settings_ui.background_import_inflight == Some((ev.seq, gen))
                            && gen == self.settings_ui.background_generation;
                        self.settings_ui.background_import_inflight = None;
                        if current {
                            let tex = ctx.load_texture("startrail-user-background", image, egui::TextureOptions::LINEAR);
                            self.settings_ui.background_texture_for = Some(rel.clone());
                            self.settings_ui.background_texture = Some(tex);
                            self.settings_ui.background_error = None;
                            self.settings_ui.background_generation = self.settings_ui.background_generation.wrapping_add(1);
                            self.settings_ui.background_target = Some(rel.clone());
                            self.settings_ui.background_inflight = None;
                            self.settings_ui.background_queued = None;
                            let mut a = self.active_appearance();
                            a.background_image = Some(rel);
                            a.background = startrail_core::model::BackgroundKind::Image;
                            self.apply_appearance_now(ctx, a);
                            self.notify(BannerLevel::Info, "本地背景图已导入，正在应用并保存");
                        }
                    }
                    Payload::BackgroundLoaded(gen, rel, image) => {
                        let valid = self.settings_ui.background_inflight == Some((ev.seq, gen, rel.clone()))
                            && gen == self.settings_ui.background_generation
                            && self.settings_ui.background_target.as_deref() == Some(rel.as_str());
                        self.settings_ui.background_inflight = None;
                        if valid {
                            let tex = ctx.load_texture("startrail-user-background", image, egui::TextureOptions::LINEAR);
                            self.settings_ui.background_texture_for = Some(rel);
                            self.settings_ui.background_texture = Some(tex);
                            self.settings_ui.background_error = None;
                        }
                        self.flush_background_load_queue(ctx);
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
                        Some(RequestKind::BackgroundLoad) => self.settings_ui.background_inflight.as_ref()
                            .map(|(seq, gen, _)| *seq != ev.seq || *gen != self.settings_ui.background_generation)
                            .unwrap_or(true),
                        Some(RequestKind::BackgroundImport) => self.settings_ui.background_import_inflight
                            .map(|(seq, gen)| seq != ev.seq || gen != self.settings_ui.background_generation)
                            .unwrap_or(true),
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
                                self.account_ui.on_error(e.clone());
                                self.cancel_auth_poll();
                            }
                            Some(RequestKind::AccountMutation) => {
                                self.account_inflight = None;
                                self.account_ui.on_error(e.clone());
                                self.pump_account_queue(ctx);
                                self.refresh_account(ctx);
                            }
                            Some(RequestKind::AuthLogout) => {
                                self.account_ui.on_error(e.clone());
                            }
                            Some(RequestKind::PathBrowse) => self.dialogs.path_picker_error = Some(e.clone()),
                            Some(RequestKind::SettingsSave) => {
                                self.on_settings_save_failed(ctx, ev.seq);
                                self.on_home_sections_save_failed(ev.seq);
                            }
                            Some(RequestKind::BackgroundLoad) => {
                                self.settings_ui.background_inflight = None;
                                self.settings_ui.background_error = Some(e.clone());
                                self.settings_ui.background_texture = None;
                                self.settings_ui.background_texture_for = None;
                                self.flush_background_load_queue(ctx);
                            }
                            Some(RequestKind::BackgroundImport) => {
                                self.settings_ui.background_import_inflight = None;
                                self.settings_ui.background_error = Some(e.clone());
                            }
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
            || self.tasks.iter().any(|t| matches!(t.status, TaskStatus::Running | TaskStatus::Queued))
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
        let full_rect = ui.max_rect();
        self.handle_close(&ctx);

        // 快捷键 Ctrl+1..6 切换页面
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
                        5 => egui::Key::Num6,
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

        let rendered_page = self.page;
        let is_home = rendered_page == Page::Home;
        let reduced_motion = self.active_appearance().motion == startrail_core::model::MotionPreference::Reduced;
        let now = ctx.input(|i| i.time);
        let page_anim_id = egui::Id::new("startrail-r12-page-transition");
        let page_alpha = ctx.data_mut(|d| {
            let (previous, mut began) = d.get_temp::<(Page, f64)>(page_anim_id).unwrap_or((rendered_page, now - 1.0));
            if previous != rendered_page { began = now; }
            d.insert_temp(page_anim_id, (rendered_page, began));
            let t = ((now - began) as f32 / theme::PAGE_SECS).clamp(0.0, 1.0);
            if reduced_motion { 1.0 } else { 0.80 + 0.20 * (1.0 - (1.0 - t).powi(3)) }
        });
        if page_alpha < 0.999 { ctx.request_repaint(); }

        let window_w = full_rect.width().max(ui.available_width());
        let (bar_rect, control_rects) = self.draw_top_bar(&ctx, ui, &p);
        // A tab click commits navigation for the next frame, avoiding a stale shell/content mismatch.
        if self.page != rendered_page { ctx.request_repaint(); }

        let central_frame = egui::Frame::default().fill(p.bg);
        egui::CentralPanel::default()
            .frame(central_frame)
            .show(ui, |ui| {
                ui.multiply_opacity(page_alpha);
                if is_home {
                    if !self.font_installed {
                        let warn_margin = if window_w < 960.0 { 16 } else { 24 };
                        egui::Frame::default()
                            .inner_margin(egui::Margin {
                                left: warn_margin,
                                right: warn_margin,
                                top: 8,
                                bottom: 0,
                            })
                            .show(ui, |ui| {
                                widgets::banner(
                                    ui,
                                    &p,
                                    BannerLevel::Warn,
                                    "未检测到系统 CJK 字体，中文可能显示为方框；请安装系统微软雅黑/苹方/Noto Sans CJK 字体。启动器不会下载或嵌入字库。",
                                );
                            });
                    }
                    // 首页采用左侧固定启动面板 + 右侧独立滚动自定义主页结构，由 draw_home 内部管理左右布局与滚动。
                    let home_rect = ui.available_rect_before_wrap();
                    ui.allocate_rect(home_rect, egui::Sense::hover());
                    let mut home_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(home_rect)
                            .layout(egui::Layout::top_down(egui::Align::LEFT)),
                    );
                    self.draw_home(&ctx, &mut home_ui);
                    return;
                }

                // 功能页保持纯净主题画布，不使用全局背景图干扰阅读与操作效率。
                let pad = if window_w < 960.0 { 16.0 } else { 24.0 };
                let content_rect = ui.available_rect_before_wrap().shrink(pad);
                ui.allocate_rect(content_rect, egui::Sense::hover());
                let mut content = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(content_rect)
                        .layout(egui::Layout::top_down(egui::Align::LEFT)),
                );

                widgets::page_header(&mut content, &p, rendered_page.label(), "", |_ui| {});

                if !self.font_installed {
                    widgets::banner(
                        &mut content,
                        &p,
                        BannerLevel::Warn,
                        "未检测到系统 CJK 字体，中文可能显示为方框；请安装系统微软雅黑/苹方/Noto Sans CJK 字体。启动器不会下载或嵌入字库。",
                    );
                    content.add_space(8.0);
                }

                if rendered_page == Page::Settings {
                    // 保留设置页吸顶分类导航；右侧由设置页自行管理滚动区域。
                    self.draw_settings(&ctx, &mut content);
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt(rendered_page.label())
                        .auto_shrink([false, false])
                        .show(&mut content, |ui| match rendered_page {
                            Page::Instances => self.draw_instances(&ctx, ui),
                            Page::Download => self.draw_download(&ctx, ui),
                            Page::Versions => self.draw_versions(&ctx, ui),
                            Page::Logs => self.draw_logs(&ctx, ui),
                            Page::Home | Page::Settings => {
                                unreachable!("home and settings manage their own layout")
                            }
                        });
                }
            });

        self.handle_titlebar_drag(&ctx, bar_rect, &control_rects);
        self.handle_window_resize(&ctx, full_rect, &control_rects);

        let (is_maximized, is_fullscreen) = ctx.input(|i| {
            let vp = i.viewport();
            (
                vp.maximized.unwrap_or(false),
                vp.fullscreen.unwrap_or(false),
            )
        });
        if !is_maximized && !is_fullscreen && full_rect.is_positive() {
            ui.painter().with_clip_rect(full_rect).rect_stroke(
                full_rect,
                egui::CornerRadius::ZERO,
                egui::Stroke::new(1.0, p.border_subtle),
                egui::StrokeKind::Inside,
            );
        }

        self.draw_dialogs(&ctx);
        widgets::toast_area(&ctx, &p, &self.toasts);
    }

    fn draw_top_bar(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        p: &Palette,
    ) -> (egui::Rect, Vec<egui::Rect>) {
        let reduced_motion =
            self.active_appearance().motion == startrail_core::model::MotionPreference::Reduced;
        let active_tasks = self.active_task_count();
        let active_procs = self.active_running_count();
        let account_busy = self.account_busy();
        let account_busy_label = self.account_busy_label();
        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let ppp = ctx.pixels_per_point();
        let top_colors = TopBarColors::from_palette(p);
        let mut control_rects = Vec::with_capacity(12);

        let resp = egui::Panel::top("top_nav")
            .resizable(false)
            .exact_size(TOP_BAR_HEIGHT)
            .frame(
                egui::Frame::default()
                    .fill(egui::Color32::TRANSPARENT)
                    .stroke(egui::Stroke::NONE)
                    .inner_margin(egui::Margin::ZERO),
            )
            .show(ui, |ui| {
                let bar_rect = ui.max_rect();
                ui.allocate_rect(bar_rect, egui::Sense::hover());

                // 1) 顶栏底板：主题联动饱和纯色表面（无渐变/玻璃装饰），保持整条顶栏克制连贯。
                ui.painter()
                    .rect_filled(bar_rect, egui::CornerRadius::ZERO, top_colors.bg);

                let left_pad = if bar_rect.width() < 860.0 { 12.0 } else { 16.0 };
                let inner_left = theme::snap_to_pixel(bar_rect.left() + left_pad, ppp);
                let cy = theme::snap_to_pixel(bar_rect.center().y, ppp);
                let tab_r = if p.radius <= 0.5 {
                    egui::CornerRadius::ZERO
                } else {
                    egui::CornerRadius::same((p.radius - 3.0).clamp(4.0, 6.0).round() as u8)
                };

                // 2) 预测量右侧原生 Windows 窗口控制与轻量工具区（无装饰底框，纯白图标与安静白字）。
                let compact_right = bar_rect.width() < 900.0;
                let win_btn_w = if compact_right { 38.0 } else { 46.0 };
                let win_controls_w = win_btn_w * 3.0;
                let win_start_x = (bar_rect.right() - win_controls_w).max(inner_left);

                let sep_pad = if compact_right { 6.0 } else { 8.0 };
                let sep_total_w = sep_pad * 2.0 + 1.0;

                let account_raw = account_pill_label(&self.account);
                let util_h = 30.0_f32;
                let util_top = theme::snap_to_pixel(cy - util_h * 0.5, ppp);
                let account_w = 30.0_f32;
                let theme_btn_w = 30.0_f32;
                let util_gap = 4.0_f32;
                let right_cluster_w = theme_btn_w + util_gap + account_w + sep_total_w + win_controls_w;
                let right_cluster_left = (bar_rect.right() - right_cluster_w).max(inner_left);
                let theme_left = theme::snap_to_pixel(right_cluster_left, ppp);

                // 3) 预测量原创品牌字标与 6 个导航标签宽度，优先围绕窗口物理中心居中导航，
                // 空间受限时在品牌与右侧工具区之间有界求解并确保非重叠命中区与拖拽空隙。
                let brand_cn_font =
                    egui::FontId::new(15.5, TextToken::SectionTitle.font_id(ctx).family);
                let brand_en_font =
                    egui::FontId::new(13.0, TextToken::Button.font_id(ctx).family);
                let nav_font = TextToken::Button.font_id(ctx);
                let brand_icon_s = 24.0_f32;

                let mut brand_full_job = egui::text::LayoutJob::default();
                brand_full_job.append(
                    "星轨",
                    0.0,
                    egui::text::TextFormat {
                        font_id: brand_cn_font.clone(),
                        color: top_colors.fg_primary,
                        valign: egui::Align::BOTTOM,
                        ..egui::text::TextFormat::default()
                    },
                );
                brand_full_job.append(
                    " StarTrail",
                    2.0,
                    egui::text::TextFormat {
                        font_id: brand_en_font,
                        extra_letter_spacing: 0.35,
                        color: top_colors.fg_brand_latin,
                        valign: egui::Align::BOTTOM,
                        ..egui::text::TextFormat::default()
                    },
                );
                let (brand_full_galley, brand_short_tw) = ui.fonts_mut(|f| {
                    let full = f.layout_job(brand_full_job);
                    let short = f
                        .layout_no_wrap("星轨".to_owned(), brand_cn_font.clone(), top_colors.fg_primary)
                        .size()
                        .x
                        .ceil();
                    (full, short)
                });
                let brand_full_tw = brand_full_galley.size().x.ceil();
                let brand_full_w = brand_icon_s + 8.0 + brand_full_tw;
                let brand_short_w = brand_icon_s + 7.0 + brand_short_tw;
                let brand_icon_w = brand_icon_s;

                let mut label_widths = [0.0_f32; 6];
                ui.fonts_mut(|f| {
                    for (idx, page) in Page::ALL.iter().enumerate() {
                        label_widths[idx] = f.layout_no_wrap(page.nav_label().to_owned(), nav_font.clone(), top_colors.fg_primary).size().x.ceil();
                    }
                });
                let label_tabs_w: f32 = (0..6)
                    .map(|i| (26.0 + label_widths[i]).ceil())
                    .sum::<f32>()
                    + 4.0 * 5.0;
                let tight_label_tabs_w: f32 = (0..6)
                    .map(|i| (12.0 + label_widths[i]).ceil())
                    .sum::<f32>()
                    + 2.0 * 5.0;

                let layout = solve_top_bar_layout(
                    bar_rect.left(),
                    bar_rect.right(),
                    inner_left,
                    theme_left,
                    brand_full_w,
                    brand_short_w,
                    brand_icon_w,
                    label_tabs_w,
                    tight_label_tabs_w,
                );

                // 4) 左侧原创「星轨 StarTrail」品牌徽标（无外框，直接以纯白矢量星轨方晶与双语字标呈现，保留为拖拽区）。
                let brand_icon_rect = egui::Rect::from_min_size(
                    egui::pos2(inner_left, theme::snap_to_pixel(cy - brand_icon_s * 0.5, ppp)),
                    egui::vec2(brand_icon_s, brand_icon_s),
                );
                icons::paint_styled(
                    ui.painter(),
                    brand_icon_rect,
                    icons::Icon::Brand,
                    top_colors.fg_primary,
                    icons::IconStyle::Filled,
                );

                let brand_right = match layout.brand_mode {
                    TopBarBrandMode::Full => {
                        let tx = theme::snap_to_pixel(brand_icon_rect.right() + 8.0, ppp);
                        let ty = theme::snap_to_pixel(cy - brand_full_galley.size().y * 0.5, ppp);
                        ui.painter().galley(
                            egui::pos2(tx, ty),
                            brand_full_galley,
                            top_colors.fg_primary,
                        );
                        tx + brand_full_tw
                    }
                    TopBarBrandMode::Short => {
                        let tx = theme::snap_to_pixel(brand_icon_rect.right() + 7.0, ppp);
                        ui.painter().text(
                            egui::pos2(tx, cy),
                            egui::Align2::LEFT_CENTER,
                            "星轨",
                            brand_cn_font,
                            top_colors.fg_primary,
                        );
                        tx + brand_short_tw
                    }
                    TopBarBrandMode::IconOnly => {
                        let _ = ui
                            .interact(brand_icon_rect, ui.id().with("brand_tip"), egui::Sense::hover())
                            .on_hover_text(format!(
                                "星轨 StarTrail v{}",
                                startrail_core::constants::LAUNCHER_VERSION
                            ));
                        brand_icon_rect.right()
                    }
                };

                // 5) 顶部居中 6 页导航组：静息无底框/边框，选中以平滑滑移浅白半透胶囊呈现，纯白标签与柔和按压反馈。
                let tab_h = 32.0_f32;
                let tab_top = theme::snap_to_pixel(cy - tab_h * 0.5, ppp);
                let tab_bottom = theme::snap_to_pixel(tab_top + tab_h, ppp);
                let nav_start_x = if layout.nav_left + layout.nav_width <= theme_left {
                    layout.nav_left.max(brand_right)
                } else {
                    (theme_left - layout.nav_width).max(brand_right)
                };
                let mut raw_x = nav_start_x;
                let mut tab_rects = [egui::Rect::NOTHING; 6];
                let mut tab_resps: Vec<egui::Response> = Vec::with_capacity(6);
                let mut tab_hover_t = [0.0_f32; 6];
                let mut tab_press_t = [0.0_f32; 6];
                let mut tab_active_t = [0.0_f32; 6];

                for (idx, page) in Page::ALL.iter().copied().enumerate() {
                    let tab_w = match layout.nav_mode {
                        TopBarNavMode::LabelOnly => (26.0 + label_widths[idx]).ceil(),
                        TopBarNavMode::CompactLabelOnly => (12.0 + label_widths[idx]).ceil(),
                        TopBarNavMode::IconOnly => layout.icon_only_tab_w,
                    };
                    let x0 = theme::snap_to_pixel(raw_x, ppp);
                    let x1 = theme::snap_to_pixel(raw_x + tab_w, ppp)
                        .min(theme_left)
                        .max(x0 + 1.0);
                    let rect = egui::Rect::from_min_max(
                        egui::pos2(x0, tab_top),
                        egui::pos2(x1, tab_bottom),
                    );
                    raw_x += tab_w + layout.nav_gap;
                    tab_rects[idx] = rect;

                    let tab_id = ui.id().with(("top_nav_tab", idx));
                    let item_resp = ui.interact(rect, tab_id, egui::Sense::click());
                    control_rects.push(rect);

                    let active = self.page == page;
                    let hovered = item_resp.hovered();
                    let pressed = item_resp.is_pointer_button_down_on();
                    tab_hover_t[idx] = top_bar_anim_bool(
                        ctx,
                        tab_id.with("hover"),
                        hovered,
                        reduced_motion,
                        theme::HOVER_SECS,
                    );
                    tab_press_t[idx] = top_bar_anim_bool(
                        ctx,
                        tab_id.with("press"),
                        pressed,
                        reduced_motion,
                        theme::HOVER_SECS,
                    );
                    tab_active_t[idx] = top_bar_anim_bool(
                        ctx,
                        tab_id.with("active"),
                        active,
                        reduced_motion,
                        NAV_TRANSITION_SECS,
                    );
                    tab_resps.push(item_resp);
                }

                let active_idx = Page::ALL
                    .iter()
                    .position(|&pg| pg == self.page)
                    .unwrap_or(0);
                let now = ctx.input(|i| i.time);
                let safe_now = if now.is_finite() { now } else { 0.0 };
                let nav_glide_id = egui::Id::new("startrail-r13-nav-indicator");
                let (nav_sel_pos, nav_animating) = if reduced_motion || !now.is_finite() {
                    ctx.data_mut(|d| {
                        d.insert_temp(nav_glide_id, (active_idx as f32, active_idx, safe_now - 1.0));
                    });
                    (active_idx as f32, false)
                } else {
                    ctx.data_mut(|d| {
                        let (mut from, mut to, mut began) = d
                            .get_temp::<(f32, usize, f64)>(nav_glide_id)
                            .unwrap_or((active_idx as f32, active_idx, safe_now - 1.0));
                        if to != active_idx {
                            let prev_elapsed = if began.is_finite() {
                                (safe_now - began).max(0.0)
                            } else {
                                f64::from(NAV_TRANSITION_SECS)
                            };
                            let prev_t = (prev_elapsed as f32 / NAV_TRANSITION_SECS).clamp(0.0, 1.0);
                            let prev_eased = 1.0 - (1.0 - prev_t).powi(3);
                            from = from + (to as f32 - from) * prev_eased;
                            to = active_idx;
                            began = safe_now;
                        }
                        d.insert_temp(nav_glide_id, (from, to, began));
                        let elapsed = if began.is_finite() {
                            (safe_now - began).max(0.0)
                        } else {
                            f64::from(NAV_TRANSITION_SECS)
                        };
                        let t = (elapsed as f32 / NAV_TRANSITION_SECS).clamp(0.0, 1.0);
                        let eased = 1.0 - (1.0 - t).powi(3);
                        let pos = from + (to as f32 - from) * eased;
                        (pos, t < 1.0 && (to as f32 - from).abs() > 1e-4)
                    })
                };
                if nav_animating {
                    ctx.request_repaint();
                }

                let s = nav_sel_pos.clamp(0.0, (Page::ALL.len() - 1) as f32);
                let i0 = (s.floor() as usize).min(Page::ALL.len() - 1);
                let i1 = (s.ceil() as usize).min(Page::ALL.len() - 1);
                let frac = s - i0 as f32;
                let pill_left = theme::snap_to_pixel(
                    tab_rects[i0].left() + (tab_rects[i1].left() - tab_rects[i0].left()) * frac,
                    ppp,
                );
                let pill_right = theme::snap_to_pixel(
                    tab_rects[i0].right() + (tab_rects[i1].right() - tab_rects[i0].right()) * frac,
                    ppp,
                )
                .max(pill_left + 1.0);
                let pill_rect = egui::Rect::from_min_max(
                    egui::pos2(pill_left, tab_top),
                    egui::pos2(pill_right, tab_bottom),
                );
                let sel_hover_fill = lerp_rgba(
                    top_colors.tab_selected,
                    top_colors.tab_selected_hover,
                    tab_hover_t[active_idx],
                );
                let pill_fill = lerp_rgba(
                    sel_hover_fill,
                    top_colors.tab_selected_pressed,
                    tab_press_t[active_idx],
                );
                ui.painter().rect_filled(pill_rect, tab_r, pill_fill);

                for (idx, (page, item_resp)) in Page::ALL.iter().copied().zip(tab_resps).enumerate() {
                    let rect = tab_rects[idx];
                    let active = idx == active_idx;
                    let hover_t = tab_hover_t[idx];
                    let press_t = tab_press_t[idx];
                    let active_t = tab_active_t[idx];

                    let painter = ui.painter();
                    if !active && (hover_t > 0.001 || press_t > 0.001) {
                        let idle_hover = lerp_rgba(
                            egui::Color32::TRANSPARENT,
                            top_colors.tab_hover,
                            hover_t,
                        );
                        let idle_fill = lerp_rgba(idle_hover, top_colors.tab_pressed, press_t);
                        if idle_fill != egui::Color32::TRANSPARENT {
                            painter.rect_filled(rect, tab_r, idle_fill);
                        }
                    }
                    if item_resp.has_focus() {
                        painter.rect_stroke(
                            rect,
                            tab_r,
                            egui::Stroke::new(1.8, top_colors.fg_primary),
                            egui::StrokeKind::Inside,
                        );
                    }

                    let emphasis = if active {
                        1.0
                    } else {
                        active_t.max(hover_t).max(press_t)
                    };
                    let fg = lerp_rgba(top_colors.fg_quiet, top_colors.fg_primary, emphasis);
                    let press_dy = if reduced_motion { 0.0 } else { press_t * 0.5 };
                    let content_center = egui::pos2(rect.center().x, rect.center().y + press_dy);

                    match layout.nav_mode {
                        TopBarNavMode::LabelOnly | TopBarNavMode::CompactLabelOnly => {
                            painter.text(
                                content_center,
                                egui::Align2::CENTER_CENTER,
                                page.nav_label(),
                                nav_font.clone(),
                                fg,
                            );
                            if (page == Page::Download && active_tasks > 0)
                                || (page == Page::Logs && active_procs > 0)
                            {
                                painter.circle_filled(
                                    egui::pos2(rect.right() - 5.0, rect.top() + 5.0),
                                    2.5,
                                    top_colors.fg_primary,
                                );
                            }
                        }
                        TopBarNavMode::IconOnly => {
                            let ir = egui::Rect::from_center_size(
                                content_center,
                                egui::vec2(16.0, 16.0),
                            );
                            icons::paint(painter, ir, page.icon(), fg);
                            if (page == Page::Download && active_tasks > 0)
                                || (page == Page::Logs && active_procs > 0)
                            {
                                painter.circle_filled(
                                    egui::pos2(rect.right() - 5.0, rect.top() + 5.0),
                                    2.5,
                                    top_colors.fg_primary,
                                );
                            }
                        }
                    }

                    item_resp.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Button,
                            true,
                            page.label().to_owned(),
                        )
                    });
                    let tip = format!("{} (Ctrl+{})", page.label(), idx + 1);
                    if item_resp
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(tip)
                        .clicked()
                    {
                        self.page = page;
                    }
                }

                // 6) 右侧工具区（按左到右注册以保持自然键盘 Tab 焦点顺序）：主题切换 + 账号入口 + 分隔线 + 窗口控制。
                let theme_rect = egui::Rect::from_min_size(
                    egui::pos2(theme_left, util_top),
                    egui::vec2(theme_btn_w, util_h),
                );
                let (theme_icon, theme_label, theme_tip) = if self.settings.theme == ThemeMode::Dark {
                    (icons::Icon::Sun, "浅色主题", "切换为浅色主题")
                } else {
                    (icons::Icon::Moon, "深色主题", "切换为深色主题")
                };
                let theme_id = ui.id().with("top_theme_toggle");
                let theme_resp = ui.interact(theme_rect, theme_id, egui::Sense::click());
                #[cfg(test)]
                ctx.memory_mut(|m| m.data.insert_temp(egui::Id::new("startrail-test-top-theme-rect"), theme_resp.rect));
                control_rects.push(theme_rect);
                let t_hovered = theme_resp.hovered();
                let t_pressed = theme_resp.is_pointer_button_down_on();
                let t_hover_t = top_bar_anim_bool(
                    ctx,
                    theme_id.with("hover"),
                    t_hovered,
                    reduced_motion,
                    theme::HOVER_SECS,
                );
                let t_press_t = top_bar_anim_bool(
                    ctx,
                    theme_id.with("press"),
                    t_pressed,
                    reduced_motion,
                    theme::HOVER_SECS,
                );
                let t_base = lerp_rgba(egui::Color32::TRANSPARENT, top_colors.tab_hover, t_hover_t);
                let t_fill = lerp_rgba(t_base, top_colors.tab_pressed, t_press_t);
                if t_fill != egui::Color32::TRANSPARENT {
                    ui.painter().rect_filled(theme_rect, tab_r, t_fill);
                }
                if theme_resp.has_focus() {
                    ui.painter().rect_stroke(
                        theme_rect,
                        tab_r,
                        egui::Stroke::new(1.8, top_colors.fg_primary),
                        egui::StrokeKind::Inside,
                    );
                }
                let t_fg = lerp_rgba(
                    top_colors.fg_quiet,
                    top_colors.fg_primary,
                    t_hover_t.max(t_press_t),
                );
                let t_dy = if reduced_motion { 0.0 } else { t_press_t * 0.5 };
                icons::paint(
                    ui.painter(),
                    egui::Rect::from_center_size(
                        egui::pos2(theme_rect.center().x, theme_rect.center().y + t_dy),
                        egui::vec2(15.0, 15.0),
                    ),
                    theme_icon,
                    t_fg,
                );
                theme_resp.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, true, theme_label.to_owned())
                });
                if theme_resp
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(theme_tip)
                    .clicked()
                {
                    self.toggle_theme(ctx);
                }

                // 账号入口：静息无装饰按钮底板，纯白用户图标；悬停/打开态/按压呈现柔和轻透白反馈。
                let acct_left = theme::snap_to_pixel(theme_rect.right() + util_gap, ppp);
                let acct_rect = egui::Rect::from_min_size(
                    egui::pos2(acct_left, util_top),
                    egui::vec2(account_w, util_h),
                );
                let acct_id = ui.id().with("top_account_btn");
                let acct_resp = ui.interact(acct_rect, acct_id, egui::Sense::click());
                control_rects.push(acct_rect);
                let a_active = self.dialogs.account_center;
                let a_hov = acct_resp.hovered();
                let a_prs = acct_resp.is_pointer_button_down_on();
                let a_hover_t = top_bar_anim_bool(
                    ctx,
                    acct_id.with("hover"),
                    a_hov,
                    reduced_motion,
                    theme::HOVER_SECS,
                );
                let a_press_t = top_bar_anim_bool(
                    ctx,
                    acct_id.with("press"),
                    a_prs,
                    reduced_motion,
                    theme::HOVER_SECS,
                );
                let a_active_t = top_bar_anim_bool(
                    ctx,
                    acct_id.with("active"),
                    a_active,
                    reduced_motion,
                    NAV_TRANSITION_SECS,
                );
                let a_idle_base = lerp_rgba(egui::Color32::TRANSPARENT, top_colors.tab_hover, a_hover_t);
                let a_idle_fill = lerp_rgba(a_idle_base, top_colors.tab_pressed, a_press_t);
                let a_sel_base = lerp_rgba(top_colors.tab_selected, top_colors.tab_selected_hover, a_hover_t);
                let a_sel_fill = lerp_rgba(a_sel_base, top_colors.tab_selected_pressed, a_press_t);
                let a_fill = lerp_rgba(a_idle_fill, a_sel_fill, a_active_t);
                if a_fill != egui::Color32::TRANSPARENT {
                    ui.painter().rect_filled(acct_rect, tab_r, a_fill);
                }
                if acct_resp.has_focus() {
                    ui.painter().rect_stroke(
                        acct_rect,
                        tab_r,
                        egui::Stroke::new(1.8, top_colors.fg_primary),
                        egui::StrokeKind::Inside,
                    );
                }
                let a_fg = lerp_rgba(
                    top_colors.fg_quiet,
                    top_colors.fg_primary,
                    if a_active { 1.0 } else { a_active_t.max(a_hover_t).max(a_press_t) },
                );
                let a_dy = if reduced_motion { 0.0 } else { a_press_t * 0.5 };
                icons::paint(
                    ui.painter(),
                    egui::Rect::from_center_size(
                        egui::pos2(acct_rect.center().x, acct_rect.center().y + a_dy),
                        egui::vec2(15.0, 15.0),
                    ),
                    icons::Icon::User,
                    a_fg,
                );
                if account_busy {
                    ui.painter().circle_filled(
                        egui::pos2(acct_rect.right() - 5.0, acct_rect.top() + 5.0),
                        2.5,
                        top_colors.fg_primary,
                    );
                }
                acct_resp.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, true, account_raw.clone())
                });
                let acct_tip = match account_busy_label {
                    Some(busy_text) => format!("{account_raw} · {busy_text}"),
                    None => format!("{account_raw} · 打开账号中心"),
                };
                if acct_resp
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(acct_tip)
                    .clicked()
                {
                    self.dialogs.account_center = true;
                }

                // 工具区与原生 Windows 窗口控制之间的克制细分隔线
                if win_start_x - acct_rect.right() >= 4.0 {
                    let sep_x = theme::snap_stroke_center((acct_rect.right() + win_start_x) * 0.5, ppp);
                    ui.painter().line_segment(
                        [egui::pos2(sep_x, cy - 8.0), egui::pos2(sep_x, cy + 8.0)],
                        egui::Stroke::new(1.0, top_colors.divider),
                    );
                }

                // 原生 Windows 窗口控制按钮：贴顶贴右满高矩形命中区（最小化 / 最大化(还原) / 关闭，关闭悬停红）
                let win_btns = [
                    (WindowControlKind::Minimize, "最小化", "最小化"),
                    (
                        if is_maximized {
                            WindowControlKind::Restore
                        } else {
                            WindowControlKind::Maximize
                        },
                        if is_maximized { "还原" } else { "最大化" },
                        if is_maximized { "还原窗口" } else { "最大化窗口" },
                    ),
                    (WindowControlKind::Close, "关闭", "关闭启动器"),
                ];
                for (w_idx, (kind, label, tip)) in win_btns.into_iter().enumerate() {
                    let x0 = theme::snap_to_pixel(win_start_x + w_idx as f32 * win_btn_w, ppp);
                    let x1 = if w_idx == 2 {
                        bar_rect.right()
                    } else {
                        theme::snap_to_pixel(win_start_x + (w_idx + 1) as f32 * win_btn_w, ppp)
                    };
                    let btn_rect = egui::Rect::from_min_max(
                        egui::pos2(x0, bar_rect.top()),
                        egui::pos2(x1.max(x0 + 1.0), bar_rect.bottom()),
                    );
                    let btn_id = ui.id().with(("win_ctrl", w_idx));
                    let btn_resp = ui.interact(btn_rect, btn_id, egui::Sense::click());
                    #[cfg(test)]
                    ctx.memory_mut(|m| m.data.insert_temp(egui::Id::new(("startrail-test-window-control", w_idx)), btn_resp.rect));
                    control_rects.push(btn_rect);

                    let hovered = btn_resp.hovered();
                    let pressed = btn_resp.is_pointer_button_down_on();
                    let hover_t = top_bar_anim_bool(
                        ctx,
                        btn_id.with("hover"),
                        hovered,
                        reduced_motion,
                        theme::HOVER_SECS,
                    );
                    let press_t = top_bar_anim_bool(
                        ctx,
                        btn_id.with("press"),
                        pressed,
                        reduced_motion,
                        theme::HOVER_SECS,
                    );

                    let is_close = matches!(kind, WindowControlKind::Close);
                    let fill = if is_close {
                        let base = lerp_rgba(egui::Color32::TRANSPARENT, WIN_CLOSE_HOVER, hover_t);
                        lerp_rgba(base, WIN_CLOSE_PRESSED, press_t)
                    } else {
                        let base = lerp_rgba(egui::Color32::TRANSPARENT, top_colors.win_hover, hover_t);
                        lerp_rgba(base, top_colors.win_pressed, press_t)
                    };
                    let fg = lerp_rgba(
                        top_colors.fg_quiet,
                        top_colors.fg_primary,
                        hover_t.max(press_t),
                    );

                    if fill != egui::Color32::TRANSPARENT {
                        ui.painter()
                            .rect_filled(btn_rect, egui::CornerRadius::ZERO, fill);
                    }
                    if btn_resp.has_focus() && btn_rect.width() > 4.0 && btn_rect.height() > 4.0 {
                        ui.painter().rect_stroke(
                            btn_rect.shrink(1.0),
                            egui::CornerRadius::ZERO,
                            egui::Stroke::new(1.8, top_colors.fg_primary),
                            egui::StrokeKind::Inside,
                        );
                    }
                    paint_window_control_icon(ui.painter(), btn_rect, kind, fg, ppp);

                    btn_resp.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, label.to_owned())
                    });
                    if btn_resp
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(tip)
                        .clicked()
                    {
                        match kind {
                            WindowControlKind::Minimize => {
                                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                            }
                            WindowControlKind::Maximize => {
                                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
                            }
                            WindowControlKind::Restore => {
                                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
                            }
                            WindowControlKind::Close => {
                                self.closing.store(true, Ordering::Relaxed);
                                self.cancel_auth_poll();
                                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                        }
                    }
                }

                // 底部 1px 克制收边，清晰衔接主体工作区
                let bottom_y = theme::snap_stroke_center(bar_rect.bottom() - 0.5, ppp);
                ui.painter().line_segment(
                    [egui::pos2(bar_rect.left(), bottom_y), egui::pos2(bar_rect.right(), bottom_y)],
                    egui::Stroke::new(1.0, top_colors.bottom_hairline),
                );
            });

        (resp.response.rect, control_rects)
    }

    fn handle_titlebar_drag(
        &mut self,
        ctx: &egui::Context,
        bar_rect: egui::Rect,
        control_rects: &[egui::Rect],
    ) {
        let (is_maximized, is_fullscreen, pointer_down, pointer_pressed, double_clicked, pos, origin) =
            ctx.input(|i| {
                let vp = i.viewport();
                (
                    vp.maximized.unwrap_or(false),
                    vp.fullscreen.unwrap_or(false),
                    i.pointer.button_down(egui::PointerButton::Primary),
                    i.pointer.button_pressed(egui::PointerButton::Primary),
                    i.pointer.button_double_clicked(egui::PointerButton::Primary),
                    i.pointer.hover_pos().or_else(|| i.pointer.interact_pos()),
                    i.pointer.press_origin(),
                )
            });

        if !pointer_down || pointer_pressed {
            self.titlebar_drag_sent = false;
        }

        let drag_rect = if is_maximized || is_fullscreen {
            bar_rect
        } else {
            egui::Rect::from_min_max(
                egui::pos2(bar_rect.left() + WINDOW_RESIZE_EDGE, bar_rect.top() + WINDOW_RESIZE_EDGE),
                egui::pos2(bar_rect.right() - WINDOW_RESIZE_EDGE, bar_rect.bottom()),
            )
        };
        if !drag_rect.is_positive() {
            return;
        }

        let on_empty_strip = |pt: egui::Pos2| -> bool {
            drag_rect.contains(pt)
                && is_base_layer_at(ctx, pt)
                && !control_rects.iter().any(|r| r.contains(pt))
        };

        if double_clicked {
            if let Some(pt) = pos {
                if on_empty_strip(pt) {
                    self.titlebar_drag_sent = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized));
                    return;
                }
            }
        }

        if pointer_down && !self.titlebar_drag_sent {
            if let (Some(pt), Some(orig)) = (pos, origin) {
                if on_empty_strip(orig) && pt.distance(orig) >= 3.0 {
                    self.titlebar_drag_sent = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
            }
        }
    }

    fn handle_window_resize(
        &self,
        ctx: &egui::Context,
        full_rect: egui::Rect,
        control_rects: &[egui::Rect],
    ) {
        let (is_maximized, is_fullscreen, pos, pressed) = ctx.input(|i| {
            let vp = i.viewport();
            (
                vp.maximized.unwrap_or(false),
                vp.fullscreen.unwrap_or(false),
                i.pointer.hover_pos(),
                i.pointer.button_pressed(egui::PointerButton::Primary),
            )
        });
        if is_maximized || is_fullscreen || ctx.egui_is_using_pointer() {
            return;
        }
        let Some(pos) = pos else {
            return;
        };
        if !is_base_layer_at(ctx, pos) || control_rects.iter().any(|r| r.contains(pos)) {
            return;
        }
        if let Some(dir) = resize_direction(full_rect, pos) {
            ctx.set_cursor_icon(resize_cursor(dir));
            if pressed {
                ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
            }
        }
    }

    pub(super) fn active_task_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|t| matches!(t.status, TaskStatus::Running | TaskStatus::Queued))
            .count()
    }

    /// 按当前主题与（可能处于草稿状态的）外观同步全局视觉，不写磁盘。
    pub(super) fn sync_visuals(&mut self, ctx: &egui::Context) {
        let appearance = self.active_appearance();
        self.apply_appearance_preview(ctx, &appearance);
    }

    fn toggle_theme(&mut self, ctx: &egui::Context) {
        let next = match self.settings.theme {
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
        };
        self.settings.theme = next;
        self.sync_visuals(ctx);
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

const TAB_HOVER_ALPHA: u8 = 20;
const TAB_PRESSED_ALPHA: u8 = 22;
const TAB_SELECTED_ALPHA: u8 = 20;
const TAB_SELECTED_HOVER_ALPHA: u8 = 24;
const TAB_SELECTED_PRESSED_ALPHA: u8 = 18;
const WIN_CTRL_HOVER_ALPHA: u8 = 24;
const WIN_CTRL_PRESSED_ALPHA: u8 = 38;
const WIN_CLOSE_HOVER: egui::Color32 = egui::Color32::from_rgb(0xc4, 0x2b, 0x1c);
const WIN_CLOSE_PRESSED: egui::Color32 = egui::Color32::from_rgb(0xa3, 0x22, 0x16);

#[derive(Debug, Clone, Copy)]
struct TopBarColors {
    bg: egui::Color32,
    bottom_hairline: egui::Color32,
    divider: egui::Color32,
    fg_primary: egui::Color32,
    fg_quiet: egui::Color32,
    fg_brand_latin: egui::Color32,
    tab_hover: egui::Color32,
    tab_pressed: egui::Color32,
    tab_selected: egui::Color32,
    tab_selected_hover: egui::Color32,
    tab_selected_pressed: egui::Color32,
    win_hover: egui::Color32,
    win_pressed: egui::Color32,
}

impl TopBarColors {
    fn from_palette(p: &Palette) -> Self {
        let bg = derive_top_bar_bg(p);
        Self {
            bg,
            bottom_hairline: theme::blend(bg, egui::Color32::BLACK, if p.is_dark { 0.34 } else { 0.16 }),
            divider: egui::Color32::from_white_alpha(52),
            fg_primary: egui::Color32::WHITE,
            fg_quiet: theme::blend(bg, egui::Color32::WHITE, 0.86),
            fg_brand_latin: theme::blend(bg, egui::Color32::WHITE, 0.90),
            tab_hover: egui::Color32::from_white_alpha(TAB_HOVER_ALPHA),
            tab_pressed: egui::Color32::from_white_alpha(TAB_PRESSED_ALPHA),
            tab_selected: egui::Color32::from_white_alpha(TAB_SELECTED_ALPHA),
            tab_selected_hover: egui::Color32::from_white_alpha(TAB_SELECTED_HOVER_ALPHA),
            tab_selected_pressed: egui::Color32::from_white_alpha(TAB_SELECTED_PRESSED_ALPHA),
            win_hover: egui::Color32::from_white_alpha(WIN_CTRL_HOVER_ALPHA),
            win_pressed: egui::Color32::from_white_alpha(WIN_CTRL_PRESSED_ALPHA),
        }
    }
}

fn composite_white_alpha(bg: egui::Color32, alpha: u8) -> egui::Color32 {
    let inv = 1.0 - (alpha as f32 / 255.0);
    let mix = |ch: u8| -> u8 {
        (alpha as f32 + ch as f32 * inv).round().clamp(0.0, 255.0) as u8
    };
    egui::Color32::from_rgb(mix(bg.r()), mix(bg.g()), mix(bg.b()))
}

fn saturate_darken(c: egui::Color32, amount: f32) -> egui::Color32 {
    let t = amount.clamp(0.0, 1.0);
    let scale = 1.0 - t;
    let gamma = 1.0 + 0.60 * t;
    let map = |ch: u8| -> u8 {
        let x = (ch as f32 / 255.0).clamp(0.0, 1.0);
        let y = if x <= 0.0 { 0.0 } else { x.powf(gamma) * scale };
        (y * 255.0).round().clamp(0.0, 255.0) as u8
    };
    egui::Color32::from_rgb(map(c.r()), map(c.g()), map(c.b()))
}

fn derive_top_bar_bg(p: &Palette) -> egui::Color32 {
    // 从主题主色派生克制高饱和顶栏底色；按需压深，确保白色文字/图标、静息白字与选中轻透白层在全预设/自定义色/深色模式下均 >= 4.5:1。
    // Keep the default Starport title bar vivid in both modes. User-defined accents
    // still follow the original contrast-preserving derivation.
    let default_dark_blue = p.is_dark && p.accent == theme::rgb(0x70, 0xb5, 0xff);
    let seed = if default_dark_blue { theme::rgb(0x20, 0x67, 0xc5) } else { p.accent };
    let target_white_contrast = if p.is_dark { 5.5 } else { 5.1 };
    let meets_contrast = |candidate: egui::Color32| -> bool {
        let quiet = theme::blend(candidate, egui::Color32::WHITE, 0.86);
        let selected_hover = composite_white_alpha(candidate, TAB_SELECTED_HOVER_ALPHA);
        theme::contrast_ratio(egui::Color32::WHITE, candidate) >= target_white_contrast
            && theme::contrast_ratio(egui::Color32::WHITE, selected_hover) >= 4.5
            && theme::contrast_ratio(quiet, candidate) >= 4.5
    };

    let mut base = if meets_contrast(seed) {
        seed
    } else {
        let mut lo = 0.0_f32;
        let mut hi = 1.0_f32;
        for _ in 0..14 {
            let mid = (lo + hi) * 0.5;
            if meets_contrast(saturate_darken(seed, mid)) {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        saturate_darken(seed, hi)
    };

    if theme::relative_luminance(base) < 0.008 {
        let lifted = theme::blend(base, theme::rgb(0x1c, 0x22, 0x2e), 0.55);
        if meets_contrast(lifted) {
            base = lifted;
        }
    }
    base
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TopBarBrandMode {
    Full,
    Short,
    IconOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TopBarNavMode {
    LabelOnly,
    CompactLabelOnly,
    IconOnly,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct TopBarLayout {
    brand_mode: TopBarBrandMode,
    nav_mode: TopBarNavMode,
    nav_gap: f32,
    nav_left: f32,
    nav_width: f32,
    icon_only_tab_w: f32,
}

#[allow(clippy::too_many_arguments)]
fn solve_top_bar_layout(
    bar_left: f32,
    bar_right: f32,
    inner_left: f32,
    right_cluster_left: f32,
    brand_full_w: f32,
    brand_short_w: f32,
    brand_icon_w: f32,
    label_tabs_w: f32,
    tight_label_tabs_w: f32,
) -> TopBarLayout {
    const NAV_GAP_NORMAL: f32 = 4.0;
    const NAV_GAP_TIGHT: f32 = 2.0;

    let bar_w = (bar_right - bar_left).max(0.0);
    let inner_w = (bar_right - inner_left).max(0.0);
    let window_center_x = bar_left + bar_w * 0.5;
    let base_side_gap = if inner_w < 700.0 {
        12.0
    } else if inner_w < 860.0 {
        16.0
    } else {
        24.0
    };

    let fits = |brand_w: f32, nav_w: f32, side_gap: f32| -> bool {
        inner_left + brand_w + side_gap * 2.0 + nav_w <= right_cluster_left
    };

    let (brand_mode, brand_w, nav_mode, nav_gap, nav_width, icon_only_tab_w, side_gap) =
        if fits(brand_full_w, label_tabs_w, base_side_gap) {
            (
                TopBarBrandMode::Full,
                brand_full_w,
                TopBarNavMode::LabelOnly,
                NAV_GAP_NORMAL,
                label_tabs_w,
                32.0,
                base_side_gap,
            )
        } else if fits(brand_short_w, label_tabs_w, base_side_gap.min(16.0)) {
            (
                TopBarBrandMode::Short,
                brand_short_w,
                TopBarNavMode::LabelOnly,
                NAV_GAP_NORMAL,
                label_tabs_w,
                32.0,
                base_side_gap.min(16.0),
            )
        } else if fits(brand_short_w, tight_label_tabs_w, 12.0) {
            (
                TopBarBrandMode::Short,
                brand_short_w,
                TopBarNavMode::CompactLabelOnly,
                NAV_GAP_TIGHT,
                tight_label_tabs_w,
                32.0,
                12.0,
            )
        } else if fits(brand_icon_w, tight_label_tabs_w, 8.0) {
            (
                TopBarBrandMode::IconOnly,
                brand_icon_w,
                TopBarNavMode::CompactLabelOnly,
                NAV_GAP_TIGHT,
                tight_label_tabs_w,
                32.0,
                8.0,
            )
        } else {
            let brand_right = inner_left + brand_icon_w;
            let raw_corridor = (right_cluster_left - brand_right).max(0.0);
            let gap = 8.0_f32.min(raw_corridor * 0.1);
            let avail = (raw_corridor - gap * 2.0).max(0.0);
            let (nav_gap, tab_w) = if avail >= 16.0 {
                (
                    NAV_GAP_TIGHT,
                    ((avail - NAV_GAP_TIGHT * 5.0) / 6.0).clamp(1.0, 32.0),
                )
            } else {
                (0.0, (avail / 6.0).max(0.0))
            };
            let total_w = tab_w * 6.0 + nav_gap * 5.0;
            (
                TopBarBrandMode::IconOnly,
                brand_icon_w,
                TopBarNavMode::IconOnly,
                nav_gap,
                total_w,
                tab_w,
                gap,
            )
        };

    let brand_right = inner_left + brand_w;
    let min_nav_left = brand_right + side_gap;
    let max_nav_left = (right_cluster_left - side_gap - nav_width).max(min_nav_left);
    let ideal_left = window_center_x - nav_width * 0.5;
    let nav_left = if min_nav_left <= right_cluster_left - nav_width {
        ideal_left.clamp(min_nav_left, max_nav_left)
    } else {
        brand_right.min((right_cluster_left - nav_width).max(brand_right))
    };

    TopBarLayout {
        brand_mode,
        nav_mode,
        nav_gap,
        nav_left,
        nav_width,
        icon_only_tab_w,
    }
}

fn top_bar_anim_bool(
    ctx: &egui::Context,
    id: egui::Id,
    value: bool,
    reduced_motion: bool,
    duration_secs: f32,
) -> f32 {
    if reduced_motion {
        if value { 1.0 } else { 0.0 }
    } else {
        ctx.animate_bool_with_time(id, value, duration_secs)
    }
}

#[derive(Clone, Copy)]
enum WindowControlKind {
    Minimize,
    Maximize,
    Restore,
    Close,
}

fn lerp_rgba(a: egui::Color32, b: egui::Color32, t: f32) -> egui::Color32 {
    let t = t.clamp(0.0, 1.0);
    let [ar, ag, ab, aa] = a.to_array();
    let [br, bg, bb, ba] = b.to_array();
    let mix = |x: u8, y: u8| (x as f32 * (1.0 - t) + y as f32 * t).round() as u8;
    egui::Color32::from_rgba_premultiplied(mix(ar, br), mix(ag, bg), mix(ab, bb), mix(aa, ba))
}

fn is_base_layer_at(ctx: &egui::Context, pos: egui::Pos2) -> bool {
    ctx.layer_id_at(pos).map_or(true, |l| l.order == egui::Order::Background)
}

fn account_pill_label(snapshot: &AccountSnapshot) -> String {
    let is_official = snapshot.is_official_signed_in();
    match (snapshot.mode, snapshot.display_name()) {
        (AccountMode::Offline, Some(name)) => format!("离线 · {name}"),
        (AccountMode::Offline, None) => "离线档案".into(),
        (AccountMode::Microsoft, Some(name)) if is_official => format!("正版 · {name}"),
        _ => "账号中心".into(),
    }
}

fn paint_window_control_icon(
    painter: &egui::Painter,
    rect: egui::Rect,
    kind: WindowControlKind,
    color: egui::Color32,
    ppp: f32,
) {
    let safe_ppp = if ppp.is_finite() && ppp > 0.0 { ppp } else { 1.0 };
    let cx = theme::snap_to_pixel(rect.center().x, safe_ppp);
    let cy = theme::snap_to_pixel(rect.center().y, safe_ppp);
    let phys_px = (1.15 * safe_ppp).round().max(1.0);
    let sw = phys_px / safe_ppp;
    let stroke = egui::Stroke::new(sw, color);
    match kind {
        WindowControlKind::Minimize => {
            let y = if (phys_px as i32) % 2 == 1 {
                theme::snap_stroke_center(cy, safe_ppp)
            } else {
                theme::snap_to_pixel(cy, safe_ppp)
            };
            let x0 = theme::snap_to_pixel(cx - 5.0, safe_ppp);
            let x1 = theme::snap_to_pixel(cx + 5.0, safe_ppp);
            painter.line_segment([egui::pos2(x0, y), egui::pos2(x1, y)], stroke);
        }
        WindowControlKind::Maximize => {
            let box_rect = egui::Rect::from_min_max(
                egui::pos2(theme::snap_to_pixel(cx - 5.0, safe_ppp), theme::snap_to_pixel(cy - 5.0, safe_ppp)),
                egui::pos2(theme::snap_to_pixel(cx + 5.0, safe_ppp), theme::snap_to_pixel(cy + 5.0, safe_ppp)),
            );
            painter.rect_stroke(
                box_rect,
                egui::CornerRadius::same(1),
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        WindowControlKind::Restore => {
            let front = egui::Rect::from_min_max(
                egui::pos2(theme::snap_to_pixel(cx - 5.0, safe_ppp), theme::snap_to_pixel(cy - 3.0, safe_ppp)),
                egui::pos2(theme::snap_to_pixel(cx + 3.0, safe_ppp), theme::snap_to_pixel(cy + 5.0, safe_ppp)),
            );
            painter.rect_stroke(
                front,
                egui::CornerRadius::same(1),
                stroke,
                egui::StrokeKind::Inside,
            );
            let inset = sw * 0.5;
            let back_l = theme::snap_to_pixel(cx - 3.0, safe_ppp) + inset;
            let back_t = theme::snap_to_pixel(cy - 5.0, safe_ppp) + inset;
            let back_r = theme::snap_to_pixel(cx + 5.0, safe_ppp) - inset;
            let back_b = theme::snap_to_pixel(cy + 3.0, safe_ppp) - inset;
            painter.add(egui::Shape::Path(egui::epaint::PathShape::line(
                vec![
                    egui::pos2(back_l, front.top()),
                    egui::pos2(back_l, back_t),
                    egui::pos2(back_r, back_t),
                    egui::pos2(back_r, back_b),
                    egui::pos2(front.right(), back_b),
                ],
                stroke,
            )));
        }
        WindowControlKind::Close => {
            let d = 4.6_f32;
            let x_stroke = egui::Stroke::new(1.25, color);
            painter.line_segment(
                [egui::pos2(cx - d, cy - d), egui::pos2(cx + d, cy + d)],
                x_stroke,
            );
            painter.line_segment(
                [egui::pos2(cx + d, cy - d), egui::pos2(cx - d, cy + d)],
                x_stroke,
            );
        }
    }
}

fn resize_direction(rect: egui::Rect, pos: egui::Pos2) -> Option<egui::ResizeDirection> {
    if !rect.is_positive() || !rect.contains(pos) {
        return None;
    }
    let near_left = pos.x - rect.left() <= WINDOW_RESIZE_EDGE;
    let near_right = rect.right() - pos.x <= WINDOW_RESIZE_EDGE;
    let near_top = pos.y - rect.top() <= WINDOW_RESIZE_EDGE;
    let near_bottom = rect.bottom() - pos.y <= WINDOW_RESIZE_EDGE;

    let corner_left = pos.x - rect.left() <= WINDOW_RESIZE_CORNER;
    let corner_right = rect.right() - pos.x <= WINDOW_RESIZE_CORNER;
    let corner_top = pos.y - rect.top() <= WINDOW_RESIZE_CORNER;
    let corner_bottom = rect.bottom() - pos.y <= WINDOW_RESIZE_CORNER;

    use egui::ResizeDirection;
    if (near_top && corner_left) || (near_left && corner_top) {
        Some(ResizeDirection::NorthWest)
    } else if (near_top && corner_right) || (near_right && corner_top) {
        Some(ResizeDirection::NorthEast)
    } else if (near_bottom && corner_left) || (near_left && corner_bottom) {
        Some(ResizeDirection::SouthWest)
    } else if (near_bottom && corner_right) || (near_right && corner_bottom) {
        Some(ResizeDirection::SouthEast)
    } else if near_top {
        Some(ResizeDirection::North)
    } else if near_bottom {
        Some(ResizeDirection::South)
    } else if near_left {
        Some(ResizeDirection::West)
    } else if near_right {
        Some(ResizeDirection::East)
    } else {
        None
    }
}

fn resize_cursor(dir: egui::ResizeDirection) -> egui::CursorIcon {
    use egui::{CursorIcon, ResizeDirection};
    match dir {
        ResizeDirection::North | ResizeDirection::South => CursorIcon::ResizeVertical,
        ResizeDirection::East | ResizeDirection::West => CursorIcon::ResizeHorizontal,
        ResizeDirection::NorthEast | ResizeDirection::SouthWest => CursorIcon::ResizeNeSw,
        ResizeDirection::NorthWest | ResizeDirection::SouthEast => CursorIcon::ResizeNwSe,
    }
}

#[cfg(test)]
mod shell_unit_tests {
    use super::*;
    use startrail_core::model::{AppearancePreset, AppearanceSettings};

    #[test]
    fn page_all_contains_six_pages_including_instances() {
        assert_eq!(
            Page::ALL,
            [
                Page::Home,
                Page::Instances,
                Page::Download,
                Page::Versions,
                Page::Logs,
                Page::Settings,
            ]
        );
        assert_eq!(Page::Instances.label(), "实例管理");
        assert_eq!(Page::Instances.icon(), icons::Icon::Cube);
        assert!(!Page::Instances.subtitle().is_empty());
    }

    #[test]
    fn resize_direction_covers_all_eight_edges_and_excludes_interior() {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1160.0, 760.0));
        use egui::ResizeDirection;
        assert_eq!(resize_direction(rect, egui::pos2(2.0, 2.0)), Some(ResizeDirection::NorthWest));
        assert_eq!(resize_direction(rect, egui::pos2(1158.0, 2.0)), Some(ResizeDirection::NorthEast));
        assert_eq!(resize_direction(rect, egui::pos2(2.0, 758.0)), Some(ResizeDirection::SouthWest));
        assert_eq!(resize_direction(rect, egui::pos2(1158.0, 758.0)), Some(ResizeDirection::SouthEast));
        assert_eq!(resize_direction(rect, egui::pos2(500.0, 2.0)), Some(ResizeDirection::North));
        assert_eq!(resize_direction(rect, egui::pos2(500.0, 758.0)), Some(ResizeDirection::South));
        assert_eq!(resize_direction(rect, egui::pos2(2.0, 300.0)), Some(ResizeDirection::West));
        assert_eq!(resize_direction(rect, egui::pos2(1158.0, 300.0)), Some(ResizeDirection::East));
        assert_eq!(resize_direction(rect, egui::pos2(500.0, 24.0)), None);
        assert_eq!(resize_direction(rect, egui::pos2(-1.0, 10.0)), None);
    }

    #[test]
    fn native_top_bar_palette_guarantees_wcag_contrast_across_all_presets() {
        assert_eq!(ThemeMode::default(), ThemeMode::Light);
        for preset in [
            AppearancePreset::Starport,
            AppearancePreset::Aomori,
            AppearancePreset::Amber,
            AppearancePreset::Twilight,
        ] {
            for mode in [ThemeMode::Dark, ThemeMode::Light] {
                let appearance = AppearanceSettings { preset, ..Default::default() };
                let p = theme::palette_for(mode, &appearance);
                assert!(theme::contrast_ratio(p.text, p.surface) >= 7.0);
                assert!(theme::contrast_ratio(p.muted, p.surface) >= 4.5);
                assert!(theme::contrast_ratio(p.accent, p.surface) >= 4.5);
                assert!(theme::contrast_ratio(p.accent_soft_text, p.accent_soft) >= 4.5);
            }
        }
    }

    #[test]
    fn top_bar_saturated_surface_guarantees_wcag_white_contrast_across_presets_and_custom_accents() {
        let custom_accents: [Option<&str>; 12] = [
            None,
            Some("#ffffff"),
            Some("#000000"),
            Some("#111111"),
            Some("#808080"),
            Some("#ffff00"),
            Some("#00ff00"),
            Some("#5b9bff"),
            Some("#2ed4bc"),
            Some("#f5a242"),
            Some("#ef476f"),
            Some("#4ade80"),
        ];
        for preset in [
            AppearancePreset::Starport,
            AppearancePreset::Aomori,
            AppearancePreset::Amber,
            AppearancePreset::Twilight,
        ] {
            for mode in [ThemeMode::Dark, ThemeMode::Light] {
                for accent in custom_accents {
                    let appearance = AppearanceSettings {
                        preset,
                        accent: accent.map(str::to_owned),
                        ..Default::default()
                    };
                    let p = theme::palette_for(mode, &appearance);
                    let tc = TopBarColors::from_palette(&p);
                    assert_eq!(tc.bg.a(), 255, "top bar surface must be opaque");
                    assert!(
                        theme::contrast_ratio(tc.fg_primary, tc.bg) >= 4.5,
                        "white text on top bar contrast < 4.5 for {preset:?}/{mode:?}/{accent:?}"
                    );
                    assert!(
                        theme::contrast_ratio(tc.fg_quiet, tc.bg) >= 4.5,
                        "quiet white text contrast < 4.5 for {preset:?}/{mode:?}/{accent:?}"
                    );
                    assert!(
                        theme::contrast_ratio(tc.fg_brand_latin, tc.bg) >= 4.5,
                        "brand latin text contrast < 4.5 for {preset:?}/{mode:?}/{accent:?}"
                    );
                    let selected_bg = composite_white_alpha(tc.bg, TAB_SELECTED_ALPHA);
                    let selected_hover_bg = composite_white_alpha(tc.bg, TAB_SELECTED_HOVER_ALPHA);
                    assert!(
                        theme::contrast_ratio(tc.fg_primary, selected_bg) >= 4.5,
                        "white text on selected tab contrast < 4.5 for {preset:?}/{mode:?}/{accent:?}"
                    );
                    assert!(
                        theme::contrast_ratio(tc.fg_primary, selected_hover_bg) >= 4.5,
                        "white text on hovered selected tab contrast < 4.5 for {preset:?}/{mode:?}/{accent:?}"
                    );
                }
            }
        }
        assert!(theme::contrast_ratio(egui::Color32::WHITE, WIN_CLOSE_HOVER) >= 4.5);
        assert!(theme::contrast_ratio(egui::Color32::WHITE, WIN_CLOSE_PRESSED) >= 4.5);
    }

    #[test]
    fn top_bar_nav_centers_on_window_when_possible_and_bounds_cleanly_when_tight() {
        let brand_full_w = 132.0;
        let brand_short_w = 62.0;
        let brand_icon_w = 24.0;
        let label_tabs_w = 344.0;
        let tight_label_tabs_w = 250.0;

        for (bar_w, left_pad, right_w, min_gap) in [
            (1600.0_f32, 16.0_f32, 219.0_f32, 24.0_f32),
            (1160.0, 16.0, 219.0, 24.0),
            (800.0, 12.0, 191.0, 16.0),
        ] {
            let right_left = bar_w - right_w;
            let layout = solve_top_bar_layout(
                0.0,
                bar_w,
                left_pad,
                right_left,
                brand_full_w,
                brand_short_w,
                brand_icon_w,
                label_tabs_w,
                tight_label_tabs_w,
            );
            assert_eq!(layout.brand_mode, TopBarBrandMode::Full);
            assert_eq!(layout.nav_mode, TopBarNavMode::LabelOnly);
            let nav_center = layout.nav_left + layout.nav_width * 0.5;
            assert!(
                (nav_center - bar_w * 0.5).abs() < 0.01,
                "nav should center around physical window center at width {bar_w}"
            );
            assert!(layout.nav_left - (left_pad + brand_full_w) >= min_gap);
            assert!(right_left - (layout.nav_left + layout.nav_width) >= min_gap);
        }

        // Wide fonts at 800px where physical center would touch right tools: solve bounded between brand and tools.
        let bounded = solve_top_bar_layout(
            0.0,
            800.0,
            12.0,
            609.0,
            150.0,
            66.0,
            24.0,
            400.0,
            280.0,
        );
        assert_eq!(bounded.brand_mode, TopBarBrandMode::Full);
        assert_eq!(bounded.nav_mode, TopBarNavMode::LabelOnly);
        assert!(bounded.nav_left - (12.0 + 150.0) >= 16.0);
        assert!(609.0 - (bounded.nav_left + bounded.nav_width) >= 16.0);

        // Narrow fallback widths must never overlap brand or right system operations.
        for bar_w in [600.0_f32, 480.0, 360.0, 260.0] {
            let right_left = (bar_w - 191.0).max(12.0);
            let layout = solve_top_bar_layout(
                0.0,
                bar_w,
                12.0,
                right_left,
                brand_full_w,
                brand_short_w,
                brand_icon_w,
                label_tabs_w,
                tight_label_tabs_w,
            );
            let brand_w = match layout.brand_mode {
                TopBarBrandMode::Full => brand_full_w,
                TopBarBrandMode::Short => brand_short_w,
                TopBarBrandMode::IconOnly => brand_icon_w,
            };
            assert!(layout.nav_left >= 12.0 + brand_w - 0.01);
            assert!(layout.nav_left + layout.nav_width <= right_left + 0.01);
        }
    }
}
