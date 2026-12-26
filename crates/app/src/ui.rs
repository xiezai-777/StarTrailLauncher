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
mod platform;
pub(crate) mod settings;
mod theme;
mod versions;
mod widgets;
mod worker;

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
const NAV_TRANSITION_SECS: f32 = 0.18;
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
            AccountAction::CreateOffline(_)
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
                AccountAction::SwitchMicrosoft => {
                    svc.store.select_microsoft_account()?;
                    AccountOutcome::SwitchedMicrosoft
                }
                AccountAction::OpenMsLogin | AccountAction::LogoutMicrosoft => {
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
                            Some(RequestKind::SettingsSave) => self.on_settings_save_failed(ctx, ev.seq),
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

        // 首页场景最先绘制于整个视口底层，确保位于半透明顶部导航栏与首页内容之后。
        if is_home {
            let scene_painter = ui.painter().with_clip_rect(full_rect);
            self.paint_home_scene(&ctx, &scene_painter, full_rect);
        }

        let window_w = full_rect.width().max(ui.available_width());
        let (bar_rect, control_rects) = self.draw_top_bar(&ctx, ui, &p, is_home);
        // A tab click commits navigation for the next frame, avoiding a stale shell/content mismatch.
        if self.page != rendered_page { ctx.request_repaint(); }

        let central_frame = if is_home {
            egui::Frame::default().fill(egui::Color32::TRANSPARENT)
        } else {
            egui::Frame::default().fill(p.bg)
        };
        egui::CentralPanel::default()
            .frame(central_frame)
            .show(ui, |ui| {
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
                    // 首页不使用外层滚动容器，将完整矩形内容区交给首页舞台与底部固定启动坞。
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

                widgets::page_header(&mut content, &p, rendered_page.label(), rendered_page.subtitle(), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if self.account.is_official_signed_in() {
                        widgets::chip(ui, &p, true, "正版已登录");
                    } else if self.account.mode == AccountMode::Offline {
                        widgets::badge(
                            ui,
                            &p,
                            format!("离线 · {}", self.account.display_name().unwrap_or("未选择")),
                            Some(p.accent),
                        );
                    } else {
                        widgets::chip(ui, &p, false, "未登录");
                    }
                    widgets::chip(
                        ui,
                        &p,
                        self.cf_key.configured,
                        if self.cf_key.configured { "CF 就绪" } else { "CF 需密钥" },
                    );
                    if self.active_task_count() > 0 {
                        widgets::badge(ui, &p, format!("{} 任务", self.active_task_count()), Some(p.accent));
                    }
                });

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
            let frame_col = if is_home {
                glass_white(0.14)
            } else {
                p.border_subtle
            };
            ui.painter().with_clip_rect(full_rect).rect_stroke(
                full_rect,
                egui::CornerRadius::ZERO,
                egui::Stroke::new(1.0, frame_col),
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
        is_home: bool,
    ) -> (egui::Rect, Vec<egui::Rect>) {
        let reduced_motion =
            self.active_appearance().motion == startrail_core::model::MotionPreference::Reduced;
        let active_tasks = self.active_task_count();
        let active_procs = self.active_running_count();
        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let ppp = ctx.pixels_per_point();
        let mut control_rects = Vec::with_capacity(12);

        let header_p = header_palette(p, is_home);
        let nav_accent = header_p.accent;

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

                // 1) 顶栏底板：首页半透明深色玻璃条（高对比），功能页简洁主题表面。
                if is_home {
                    paint_vertical_gradient(
                        ui.painter(),
                        bar_rect,
                        egui::Color32::from_rgba_unmultiplied(8, 12, 22, 198),
                        egui::Color32::from_rgba_unmultiplied(12, 18, 32, 152),
                    );
                    let y = theme::snap_stroke_center(bar_rect.bottom() - 0.5, ppp);
                    ui.painter().line_segment(
                        [egui::pos2(bar_rect.left(), y), egui::pos2(bar_rect.right(), y)],
                        egui::Stroke::new(1.0, egui::Color32::from_rgba_unmultiplied(215, 232, 255, 36)),
                    );
                } else {
                    ui.painter()
                        .rect_filled(bar_rect, egui::CornerRadius::ZERO, p.surface);
                    let y = theme::snap_stroke_center(bar_rect.bottom() - 0.5, ppp);
                    ui.painter().line_segment(
                        [egui::pos2(bar_rect.left(), y), egui::pos2(bar_rect.right(), y)],
                        egui::Stroke::new(1.0, p.border_subtle),
                    );
                }

                let left_pad = if bar_rect.width() < 860.0 { 12.0 } else { 16.0 };
                let right_pad = 8.0_f32;
                let inner_left = bar_rect.left() + left_pad;
                let inner_right = bar_rect.right() - right_pad;
                let inner_w = (inner_right - inner_left).max(0.0);
                let cy = theme::snap_to_pixel(bar_rect.center().y, ppp);

                // 2) 预测量右侧工具区与窗口控制按钮，确保任意宽度/DPI 均零重叠。
                let compact_right = inner_w < 860.0;
                let win_btn_w = if compact_right { 28.0 } else { 32.0 };
                let win_btn_h = 28.0_f32;
                let win_gap = 4.0_f32;
                let win_controls_w = win_btn_w * 3.0 + win_gap * 2.0;
                let sep_pad = if compact_right { 6.0 } else { 8.0 };
                let sep_total_w = sep_pad * 2.0 + 1.0;

                let account_icon_only = inner_w < 680.0;
                let account_raw = account_pill_label(&self.account);
                let pill_font = egui::TextStyle::Button.resolve(ui.style());
                let account_text_w = ui
                    .fonts_mut(|f| {
                        f.layout_no_wrap(account_raw.clone(), pill_font, egui::Color32::WHITE)
                            .size()
                            .x
                    })
                    .min(96.0);
                let account_w = if account_icon_only {
                    28.0
                } else {
                    (36.0 + account_text_w).ceil() + 2.0
                };
                let theme_btn_w = 28.0_f32;
                let util_gap = 6.0_f32;
                let right_cluster_w = theme_btn_w + util_gap + account_w + sep_total_w + win_controls_w;
                let right_cluster_left = (inner_right - right_cluster_w).max(inner_left);

                // 3) 预测量品牌与 6 个导航标签宽度，按实测宽度自适应档位并保留拖拽空隙。
                let brand_font = TextToken::BodyStrong.font_id(ctx);
                let nav_font = TextToken::Button.font_id(ctx);
                let badge_font = TextToken::Badge.font_id(ctx);
                let brand_badge_s = 28.0_f32;
                let (brand_full_tw, brand_short_tw) = ui.fonts_mut(|f| {
                    let full = f
                        .layout_no_wrap("星轨 StarTrail".to_owned(), brand_font.clone(), egui::Color32::WHITE)
                        .size()
                        .x;
                    let short = f
                        .layout_no_wrap("星轨".to_owned(), brand_font.clone(), egui::Color32::WHITE)
                        .size()
                        .x;
                    (full.ceil(), short.ceil())
                });
                let brand_full_w = brand_badge_s + 8.0 + brand_full_tw;
                let brand_short_w = brand_badge_s + 6.0 + brand_short_tw;
                let brand_icon_w = brand_badge_s;

                let mut label_widths = [0.0_f32; 6];
                let mut badge_widths = [0.0_f32; 6];
                ui.fonts_mut(|f| {
                    for (idx, page) in Page::ALL.iter().enumerate() {
                        label_widths[idx] = f
                            .layout_no_wrap(page.label().to_owned(), nav_font.clone(), egui::Color32::WHITE)
                            .size()
                            .x
                            .ceil();
                        let count = match page {
                            Page::Download if active_tasks > 0 => Some(active_tasks),
                            Page::Logs if active_procs > 0 => Some(active_procs),
                            _ => None,
                        };
                        if let Some(n) = count {
                            let cw = f
                                .layout_no_wrap(n.to_string(), badge_font.clone(), egui::Color32::WHITE)
                                .size()
                                .x
                                .ceil();
                            badge_widths[idx] = (cw + 10.0).max(18.0);
                        }
                    }
                });

                let nav_gap = 4.0_f32;
                let full_tabs_w: f32 = (0..6)
                    .map(|i| {
                        let badge_extra = if badge_widths[i] > 0.0 {
                            6.0 + badge_widths[i]
                        } else {
                            0.0
                        };
                        (20.0 + 14.0 + 6.0 + label_widths[i] + badge_extra).ceil()
                    })
                    .sum::<f32>()
                    + nav_gap * 5.0;
                let label_tabs_w: f32 = (0..6)
                    .map(|i| (16.0 + label_widths[i]).ceil())
                    .sum::<f32>()
                    + nav_gap * 5.0;

                let min_drag_gap = if inner_w < 700.0 { 12.0 } else { 24.0 };
                let left_budget = (right_cluster_left - inner_left - min_drag_gap).max(0.0);

                #[derive(Clone, Copy, PartialEq, Eq)]
                enum BrandMode {
                    Full,
                    Short,
                    IconOnly,
                }
                #[derive(Clone, Copy, PartialEq, Eq)]
                enum NavMode {
                    IconAndLabel,
                    LabelOnly,
                    IconOnly,
                }

                let (brand_mode, brand_gap, nav_mode) =
                    if brand_full_w + 16.0 + full_tabs_w <= left_budget {
                        (BrandMode::Full, 16.0, NavMode::IconAndLabel)
                    } else if brand_short_w + 12.0 + full_tabs_w <= left_budget {
                        (BrandMode::Short, 12.0, NavMode::IconAndLabel)
                    } else if brand_short_w + 10.0 + label_tabs_w <= left_budget {
                        (BrandMode::Short, 10.0, NavMode::LabelOnly)
                    } else if brand_icon_w + 8.0 + label_tabs_w <= left_budget {
                        (BrandMode::IconOnly, 8.0, NavMode::LabelOnly)
                    } else {
                        (BrandMode::IconOnly, 8.0, NavMode::IconOnly)
                    };

                // 4) 左侧原创「星轨 StarTrail」品牌徽标（保留为拖拽区域的一部分，无冗余聚焦停靠）。
                let badge_rect = egui::Rect::from_min_size(
                    egui::pos2(inner_left, theme::snap_to_pixel(cy - brand_badge_s * 0.5, ppp)),
                    egui::vec2(brand_badge_s, brand_badge_s),
                );
                let badge_r = egui::CornerRadius::same(8);
                ui.painter().rect_filled(badge_rect, badge_r, p.brand_bg);
                if is_home {
                    ui.painter().rect_stroke(
                        badge_rect,
                        badge_r,
                        egui::Stroke::new(1.0, glass_white(0.22)),
                        egui::StrokeKind::Inside,
                    );
                }
                icons::paint(ui.painter(), badge_rect.shrink(5.0), icons::Icon::Brand, p.brand_fg);

                let brand_right = match brand_mode {
                    BrandMode::Full => {
                        let tx = badge_rect.right() + 8.0;
                        ui.painter().text(
                            egui::pos2(tx, cy),
                            egui::Align2::LEFT_CENTER,
                            "星轨 StarTrail",
                            brand_font,
                            header_p.text,
                        );
                        tx + brand_full_tw
                    }
                    BrandMode::Short => {
                        let tx = badge_rect.right() + 6.0;
                        ui.painter().text(
                            egui::pos2(tx, cy),
                            egui::Align2::LEFT_CENTER,
                            "星轨",
                            brand_font,
                            header_p.text,
                        );
                        tx + brand_short_tw
                    }
                    BrandMode::IconOnly => {
                        let _ = ui
                            .interact(badge_rect, ui.id().with("brand_tip"), egui::Sense::hover())
                            .on_hover_text(format!(
                                "星轨 StarTrail v{}",
                                startrail_core::constants::LAUNCHER_VERSION
                            ));
                        badge_rect.right()
                    }
                };

                // 5) 顶部水平 6 页导航标签（支持悬停/按下/激活/聚焦态与 180ms 动效，遵循减少动效）。
                let mut cursor_x = brand_right + brand_gap;
                let tab_h = 32.0_f32;
                let tab_top = theme::snap_to_pixel(cy - tab_h * 0.5, ppp);
                let tab_r = egui::CornerRadius::same((p.radius - 2.0).clamp(4.0, 8.0) as u8);
                let nav_avail = (right_cluster_left - cursor_x - min_drag_gap).max(0.0);
                let icon_only_tab_w = if nav_mode == NavMode::IconOnly {
                    ((nav_avail - nav_gap * 5.0) / 6.0).clamp(22.0, 32.0)
                } else {
                    32.0
                };

                for (idx, page) in Page::ALL.iter().copied().enumerate() {
                    let tab_w = match nav_mode {
                        NavMode::IconAndLabel => {
                            let badge_extra = if badge_widths[idx] > 0.0 {
                                6.0 + badge_widths[idx]
                            } else {
                                0.0
                            };
                            (20.0 + 14.0 + 6.0 + label_widths[idx] + badge_extra).ceil()
                        }
                        NavMode::LabelOnly => (16.0 + label_widths[idx]).ceil(),
                        NavMode::IconOnly => icon_only_tab_w,
                    };
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(cursor_x, tab_top),
                        egui::vec2(tab_w, tab_h),
                    );
                    cursor_x = rect.right() + nav_gap;

                    let tab_id = ui.id().with(("top_nav_tab", idx));
                    let item_resp = ui.interact(rect, tab_id, egui::Sense::click());
                    control_rects.push(rect);

                    let active = self.page == page;
                    let hovered = item_resp.hovered();
                    let pressed = item_resp.is_pointer_button_down_on();
                    let hover_t = if reduced_motion {
                        if hovered { 1.0 } else { 0.0 }
                    } else {
                        ctx.animate_bool_with_time(tab_id.with("hover"), hovered, NAV_TRANSITION_SECS)
                    };
                    let active_t = if reduced_motion {
                        if active { 1.0 } else { 0.0 }
                    } else {
                        ctx.animate_bool_with_time(tab_id.with("active"), active, NAV_TRANSITION_SECS)
                    };

                    let fill = if is_home {
                        if pressed {
                            glass_white(0.20)
                        } else if active_t > 0.01 {
                            lerp_rgba(
                                glass_white(0.11 * hover_t),
                                glass_white(0.14 + 0.05 * hover_t),
                                active_t,
                            )
                        } else if hover_t > 0.001 {
                            glass_white(0.11 * hover_t)
                        } else {
                            egui::Color32::TRANSPARENT
                        }
                    } else if pressed {
                        if active {
                            p.accent_soft_pressed()
                        } else {
                            p.control_pressed()
                        }
                    } else if active_t > 0.01 {
                        let active_fill = lerp_rgba(p.accent_soft, p.accent_soft_hover(), hover_t);
                        let idle_fill = lerp_rgba(egui::Color32::TRANSPARENT, p.control_hover(), hover_t);
                        lerp_rgba(idle_fill, active_fill, active_t)
                    } else if hover_t > 0.001 {
                        lerp_rgba(egui::Color32::TRANSPARENT, p.control_hover(), hover_t)
                    } else {
                        egui::Color32::TRANSPARENT
                    };

                    let fg = if active {
                        header_p.accent_soft_text
                    } else if hovered || pressed {
                        header_p.text
                    } else {
                        header_p.muted
                    };
                    let icon_col = if active { nav_accent } else { fg };

                    let painter = ui.painter();
                    if fill != egui::Color32::TRANSPARENT {
                        painter.rect_filled(rect, tab_r, fill);
                    }
                    if is_home && active_t > 0.05 {
                        painter.rect_stroke(
                            rect,
                            tab_r,
                            egui::Stroke::new(1.0, glass_white(0.18 * active_t)),
                            egui::StrokeKind::Inside,
                        );
                    }
                    // 底部激活指示条（随 180ms 动效平滑展开）
                    if active_t > 0.05 {
                        let ind_w = (16.0 * active_t).min((rect.width() - 8.0).max(4.0));
                        let ind_rect = egui::Rect::from_center_size(
                            egui::pos2(rect.center().x, rect.bottom() - 2.25),
                            egui::vec2(ind_w, 2.5),
                        );
                        painter.rect_filled(ind_rect, egui::CornerRadius::same(2), nav_accent);
                    }
                    if item_resp.has_focus() {
                        painter.rect_stroke(
                            rect.expand(1.0),
                            tab_r,
                            egui::Stroke::new(1.6, nav_accent),
                            egui::StrokeKind::Outside,
                        );
                    }

                    match nav_mode {
                        NavMode::IconAndLabel => {
                            let ir = egui::Rect::from_min_size(
                                egui::pos2(rect.left() + 10.0, theme::snap_to_pixel(cy - 7.0, ppp)),
                                egui::vec2(14.0, 14.0),
                            );
                            icons::paint(painter, ir, page.icon(), icon_col);
                            let label_x = ir.right() + 6.0;
                            painter.text(
                                egui::pos2(label_x, cy),
                                egui::Align2::LEFT_CENTER,
                                page.label(),
                                nav_font.clone(),
                                fg,
                            );
                            if badge_widths[idx] > 0.0 {
                                let (count, badge_bg, badge_fg) = if page == Page::Download {
                                    (active_tasks, nav_accent, theme::readable_text_on(nav_accent))
                                } else {
                                    (active_procs, p.ok, theme::readable_text_on(p.ok))
                                };
                                let pill_r = egui::Rect::from_min_size(
                                    egui::pos2(
                                        rect.right() - 10.0 - badge_widths[idx],
                                        theme::snap_to_pixel(cy - 8.0, ppp),
                                    ),
                                    egui::vec2(badge_widths[idx], 16.0),
                                );
                                painter.rect_filled(pill_r, egui::CornerRadius::same(8), badge_bg);
                                painter.text(
                                    pill_r.center(),
                                    egui::Align2::CENTER_CENTER,
                                    count.to_string(),
                                    badge_font.clone(),
                                    badge_fg,
                                );
                            }
                        }
                        NavMode::LabelOnly => {
                            painter.text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                page.label(),
                                nav_font.clone(),
                                fg,
                            );
                            if page == Page::Download && active_tasks > 0 {
                                painter.circle_filled(
                                    egui::pos2(rect.right() - 5.0, rect.top() + 5.0),
                                    2.5,
                                    nav_accent,
                                );
                            } else if page == Page::Logs && active_procs > 0 {
                                painter.circle_filled(
                                    egui::pos2(rect.right() - 5.0, rect.top() + 5.0),
                                    2.5,
                                    p.ok,
                                );
                            }
                        }
                        NavMode::IconOnly => {
                            let ir = egui::Rect::from_center_size(
                                rect.center(),
                                egui::vec2(16.0, 16.0),
                            );
                            icons::paint(painter, ir, page.icon(), icon_col);
                            if page == Page::Download && active_tasks > 0 {
                                painter.circle_filled(
                                    egui::pos2(rect.right() - 5.0, rect.top() + 5.0),
                                    2.5,
                                    nav_accent,
                                );
                            } else if page == Page::Logs && active_procs > 0 {
                                painter.circle_filled(
                                    egui::pos2(rect.right() - 5.0, rect.top() + 5.0),
                                    2.5,
                                    p.ok,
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
                    egui::pos2(right_cluster_left, theme::snap_to_pixel(cy - 14.0, ppp)),
                    egui::vec2(theme_btn_w, 28.0),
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
                let t_hover_t = if reduced_motion {
                    if t_hovered { 1.0 } else { 0.0 }
                } else {
                    ctx.animate_bool_with_time(theme_id.with("hover"), t_hovered, NAV_TRANSITION_SECS)
                };
                let t_fill = if is_home {
                    if t_pressed {
                        glass_white(0.22)
                    } else if t_hover_t > 0.001 {
                        glass_white(0.13 * t_hover_t)
                    } else {
                        egui::Color32::TRANSPARENT
                    }
                } else if t_pressed {
                    p.control_pressed()
                } else if t_hover_t > 0.001 {
                    lerp_rgba(egui::Color32::TRANSPARENT, p.control_hover(), t_hover_t)
                } else {
                    egui::Color32::TRANSPARENT
                };
                if t_fill != egui::Color32::TRANSPARENT {
                    ui.painter().rect_filled(theme_rect, tab_r, t_fill);
                }
                if theme_resp.has_focus() {
                    ui.painter().rect_stroke(
                        theme_rect.expand(1.0),
                        tab_r,
                        egui::Stroke::new(1.6, nav_accent),
                        egui::StrokeKind::Outside,
                    );
                }
                let t_fg = if t_hovered || t_pressed {
                    header_p.text
                } else {
                    header_p.muted
                };
                icons::paint(
                    ui.painter(),
                    egui::Rect::from_center_size(theme_rect.center(), egui::vec2(15.0, 15.0)),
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

                // 账号入口（标准宽度复用紧凑账号胶囊，极窄宽度切换为高辨识图标按钮+提示）。
                let acct_left = theme_rect.right() + util_gap;
                let acct_slot = egui::Rect::from_min_size(
                    egui::pos2(acct_left, theme::snap_to_pixel(cy - 14.0, ppp)),
                    egui::vec2(account_w, 28.0),
                );
                if account_icon_only {
                    let acct_id = ui.id().with("top_account_icon");
                    let acct_resp = ui.interact(acct_slot, acct_id, egui::Sense::click());
                    control_rects.push(acct_slot);
                    let a_hov = acct_resp.hovered();
                    let a_prs = acct_resp.is_pointer_button_down_on();
                    let a_fill = if is_home {
                        if a_prs {
                            glass_white(0.22)
                        } else if a_hov {
                            glass_white(0.14)
                        } else {
                            glass_white(0.08)
                        }
                    } else if a_prs {
                        p.control_pressed()
                    } else if a_hov {
                        p.control_hover()
                    } else {
                        p.control_bg()
                    };
                    ui.painter().rect_filled(acct_slot, tab_r, a_fill);
                    if acct_resp.has_focus() {
                        ui.painter().rect_stroke(
                            acct_slot.expand(1.0),
                            tab_r,
                            egui::Stroke::new(1.6, nav_accent),
                            egui::StrokeKind::Outside,
                        );
                    }
                    icons::paint(
                        ui.painter(),
                        egui::Rect::from_center_size(acct_slot.center(), egui::vec2(15.0, 15.0)),
                        icons::Icon::User,
                        if a_hov || a_prs { header_p.text } else { header_p.muted },
                    );
                    let dot_col = if self.account.is_official_signed_in() {
                        p.ok
                    } else if self.account.mode == AccountMode::Offline {
                        nav_accent
                    } else {
                        p.warn
                    };
                    ui.painter().circle_filled(
                        egui::pos2(acct_slot.right() - 5.0, acct_slot.bottom() - 5.0),
                        2.5,
                        dot_col,
                    );
                    acct_resp.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, account_raw.clone())
                    });
                    if acct_resp
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(account_raw)
                        .clicked()
                    {
                        self.dialogs.account_center = true;
                    }
                } else {
                    let mut acct_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(acct_slot)
                            .layout(egui::Layout::right_to_left(egui::Align::Center)),
                    );
                    let acct_resp = account_center::draw_compact_account_pill(
                        &mut acct_ui,
                        &header_p,
                        &self.account,
                    );
                    control_rects.push(acct_resp.rect);
                    if acct_resp.has_focus() {
                        let r = egui::CornerRadius::same(header_p.radius.clamp(4.0, 12.0) as u8);
                        ui.painter().rect_stroke(
                            acct_resp.rect.expand(1.5),
                            r,
                            egui::Stroke::new(1.6, nav_accent),
                            egui::StrokeKind::Outside,
                        );
                    }
                    if acct_resp.clicked() {
                        self.dialogs.account_center = true;
                    }
                }

                // 工具区与原生窗口控制之间的克制分隔线
                let sep_x = theme::snap_stroke_center(acct_slot.right() + sep_pad, ppp);
                let sep_col = if is_home {
                    glass_white(0.18)
                } else {
                    p.border_subtle
                };
                ui.painter().line_segment(
                    [egui::pos2(sep_x, cy - 8.0), egui::pos2(sep_x, cy + 8.0)],
                    egui::Stroke::new(1.0, sep_col),
                );

                // 原生窗口控制按钮：最小化 / 最大化(还原) / 关闭
                let win_start_x = acct_slot.right() + sep_total_w;
                let win_top = theme::snap_to_pixel(cy - win_btn_h * 0.5, ppp);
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
                    let btn_rect = egui::Rect::from_min_size(
                        egui::pos2(win_start_x + w_idx as f32 * (win_btn_w + win_gap), win_top),
                        egui::vec2(win_btn_w, win_btn_h),
                    );
                    let btn_id = ui.id().with(("win_ctrl", w_idx));
                    let btn_resp = ui.interact(btn_rect, btn_id, egui::Sense::click());
                    #[cfg(test)]
                    ctx.memory_mut(|m| m.data.insert_temp(egui::Id::new(("startrail-test-window-control", w_idx)), btn_resp.rect));
                    control_rects.push(btn_rect);

                    let hovered = btn_resp.hovered();
                    let pressed = btn_resp.is_pointer_button_down_on();
                    let hover_t = if reduced_motion {
                        if hovered { 1.0 } else { 0.0 }
                    } else {
                        ctx.animate_bool_with_time(btn_id.with("hover"), hovered, NAV_TRANSITION_SECS)
                    };

                    let is_close = matches!(kind, WindowControlKind::Close);
                    let fill = if is_close {
                        if pressed {
                            egui::Color32::from_rgb(0xa3, 0x22, 0x16)
                        } else if hover_t > 0.001 {
                            lerp_rgba(
                                egui::Color32::TRANSPARENT,
                                egui::Color32::from_rgb(0xc4, 0x2b, 0x1c),
                                hover_t,
                            )
                        } else {
                            egui::Color32::TRANSPARENT
                        }
                    } else if is_home {
                        if pressed {
                            glass_white(0.22)
                        } else if hover_t > 0.001 {
                            glass_white(0.13 * hover_t)
                        } else {
                            egui::Color32::TRANSPARENT
                        }
                    } else if pressed {
                        p.control_pressed()
                    } else if hover_t > 0.001 {
                        lerp_rgba(egui::Color32::TRANSPARENT, p.control_hover(), hover_t)
                    } else {
                        egui::Color32::TRANSPARENT
                    };
                    let fg = if is_close && (hovered || pressed) {
                        egui::Color32::WHITE
                    } else if hovered || pressed {
                        header_p.text
                    } else {
                        header_p.muted
                    };

                    if fill != egui::Color32::TRANSPARENT {
                        ui.painter().rect_filled(btn_rect, tab_r, fill);
                    }
                    if btn_resp.has_focus() {
                        ui.painter().rect_stroke(
                            btn_rect.expand(1.0),
                            tab_r,
                            egui::Stroke::new(1.6, if is_close { p.danger } else { nav_accent }),
                            egui::StrokeKind::Outside,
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

#[derive(Clone, Copy)]
enum WindowControlKind {
    Minimize,
    Maximize,
    Restore,
    Close,
}

fn glass_white(alpha: f32) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(
        255,
        255,
        255,
        (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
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

fn readable_accent_on_dark(raw: egui::Color32, dark_base: egui::Color32) -> egui::Color32 {
    if theme::contrast_ratio(raw, dark_base) >= 4.5 {
        return raw;
    }
    let lift_target = egui::Color32::from_rgb(0xf4, 0xf8, 0xff);
    for step in 1..=16 {
        let candidate = theme::blend(raw, lift_target, step as f32 / 16.0);
        if theme::contrast_ratio(candidate, dark_base) >= 4.5 {
            return candidate;
        }
    }
    lift_target
}

fn header_palette(p: &Palette, is_home: bool) -> Palette {
    if !is_home {
        return *p;
    }
    let dark_base = egui::Color32::from_rgb(16, 22, 36);
    let bright_accent = readable_accent_on_dark(p.accent, dark_base);
    Palette {
        bg: egui::Color32::from_rgb(14, 20, 34),
        surface: egui::Color32::from_rgb(20, 28, 44),
        surface_alt: glass_white(0.09),
        surface_elevated: glass_white(0.15),
        border: glass_white(0.18),
        border_subtle: glass_white(0.12),
        text: egui::Color32::from_rgb(0xf4, 0xf7, 0xfc),
        muted: egui::Color32::from_rgb(0xc6, 0xd2, 0xe4),
        faint: egui::Color32::from_rgb(0x98, 0xa8, 0xc2),
        accent: bright_accent,
        accent_soft: glass_white(0.16),
        accent_soft_text: egui::Color32::from_rgb(0xf8, 0xfa, 0xff),
        is_dark: true,
        ..*p
    }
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

fn paint_vertical_gradient(
    painter: &egui::Painter,
    rect: egui::Rect,
    top: egui::Color32,
    bottom: egui::Color32,
) {
    if !rect.is_positive()
        || !rect.min.x.is_finite()
        || !rect.min.y.is_finite()
        || !rect.max.x.is_finite()
        || !rect.max.y.is_finite()
    {
        return;
    }
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(egui::Shape::Mesh(Arc::new(mesh)));
}

fn paint_window_control_icon(
    painter: &egui::Painter,
    rect: egui::Rect,
    kind: WindowControlKind,
    color: egui::Color32,
    ppp: f32,
) {
    let cx = theme::snap_to_pixel(rect.center().x, ppp);
    let cy = theme::snap_to_pixel(rect.center().y, ppp);
    let stroke = egui::Stroke::new(1.3, color);
    match kind {
        WindowControlKind::Minimize => {
            let y = theme::snap_stroke_center(cy + 0.5, ppp);
            painter.line_segment([egui::pos2(cx - 5.0, y), egui::pos2(cx + 5.0, y)], stroke);
        }
        WindowControlKind::Maximize => {
            let box_rect = egui::Rect::from_min_max(
                egui::pos2(theme::snap_to_pixel(cx - 4.5, ppp), theme::snap_to_pixel(cy - 4.5, ppp)),
                egui::pos2(theme::snap_to_pixel(cx + 5.0, ppp), theme::snap_to_pixel(cy + 5.0, ppp)),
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
                egui::pos2(theme::snap_to_pixel(cx - 4.5, ppp), theme::snap_to_pixel(cy - 2.5, ppp)),
                egui::pos2(theme::snap_to_pixel(cx + 3.0, ppp), theme::snap_to_pixel(cy + 5.0, ppp)),
            );
            painter.rect_stroke(
                front,
                egui::CornerRadius::same(1),
                stroke,
                egui::StrokeKind::Inside,
            );
            let back_l = theme::snap_stroke_center(cx - 2.0, ppp);
            let back_t = theme::snap_stroke_center(cy - 4.5, ppp);
            let back_r = theme::snap_stroke_center(cx + 4.5, ppp);
            let back_b = theme::snap_stroke_center(cy + 2.5, ppp);
            painter.line_segment([egui::pos2(back_l, front.top()), egui::pos2(back_l, back_t)], stroke);
            painter.line_segment([egui::pos2(back_l, back_t), egui::pos2(back_r, back_t)], stroke);
            painter.line_segment([egui::pos2(back_r, back_t), egui::pos2(back_r, back_b)], stroke);
            painter.line_segment([egui::pos2(back_r, back_b), egui::pos2(front.right(), back_b)], stroke);
        }
        WindowControlKind::Close => {
            let d = 4.5_f32;
            let x_stroke = egui::Stroke::new(1.4, color);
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
    fn home_glass_header_palette_guarantees_wcag_contrast_across_all_presets() {
        let dark_base = egui::Color32::from_rgb(16, 22, 36);
        for preset in [
            AppearancePreset::Starport,
            AppearancePreset::Aomori,
            AppearancePreset::Amber,
            AppearancePreset::Twilight,
        ] {
            for mode in [ThemeMode::Dark, ThemeMode::Light] {
                let appearance = AppearanceSettings { preset, ..Default::default() };
                let p = theme::palette_for(mode, &appearance);
                let hp = header_palette(&p, true);
                assert!(theme::contrast_ratio(hp.text, dark_base) >= 7.0);
                assert!(theme::contrast_ratio(hp.muted, dark_base) >= 4.5);
                assert!(theme::contrast_ratio(hp.accent, dark_base) >= 4.5);
            }
        }
    }
}
