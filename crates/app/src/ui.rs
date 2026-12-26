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
mod skin_preview;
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

        let window_w = full_rect.width().max(ui.available_width());
        let (bar_rect, control_rects) = self.draw_top_bar(&ctx, ui, &p);
        // A tab click commits navigation for the next frame, avoiding a stale shell/content mismatch.
        if self.page != rendered_page { ctx.request_repaint(); }

        let central_frame = egui::Frame::default().fill(p.bg);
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
                let inner_left = bar_rect.left() + left_pad;
                let inner_w = (bar_rect.width() - left_pad).max(0.0);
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

                let account_icon_only = bar_rect.width() < 700.0;
                let account_raw = account_pill_label(&self.account);
                let util_font = TextToken::Aux.font_id(ctx);
                let max_acct_text_w = if compact_right { 84.0 } else { 112.0 };
                let account_shown = if account_icon_only {
                    String::new()
                } else {
                    account_center::elide_string(ui, &account_raw, &util_font, max_acct_text_w)
                };
                let account_text_w = if account_icon_only {
                    0.0
                } else {
                    ui.fonts_mut(|f| {
                        f.layout_no_wrap(account_shown.clone(), util_font.clone(), top_colors.fg_quiet)
                            .size()
                            .x
                            .ceil()
                    })
                };
                let util_h = 30.0_f32;
                let util_top = theme::snap_to_pixel(cy - util_h * 0.5, ppp);
                let account_w = if account_icon_only {
                    30.0
                } else {
                    (8.0 + 14.0 + 6.0 + account_text_w + 8.0).ceil()
                };
                let theme_btn_w = 30.0_f32;
                let util_gap = 4.0_f32;
                let right_cluster_w = theme_btn_w + util_gap + account_w + sep_total_w + win_controls_w;
                let right_cluster_left = (bar_rect.right() - right_cluster_w).max(inner_left);

                // 3) 预测量原创品牌字标与 6 个导航标签宽度，按实测宽度自适应档位并保留拖拽空隙。
                let brand_cn_font =
                    egui::FontId::new(15.5, TextToken::SectionTitle.font_id(ctx).family);
                let brand_en_font =
                    egui::FontId::new(13.0, TextToken::Button.font_id(ctx).family);
                let nav_font = TextToken::Button.font_id(ctx);
                let badge_font = TextToken::Badge.font_id(ctx);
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
                let mut badge_widths = [0.0_f32; 6];
                ui.fonts_mut(|f| {
                    for (idx, page) in Page::ALL.iter().enumerate() {
                        label_widths[idx] = f
                            .layout_no_wrap(page.label().to_owned(), nav_font.clone(), top_colors.fg_primary)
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
                                .layout_no_wrap(n.to_string(), badge_font.clone(), top_colors.fg_primary)
                                .size()
                                .x
                                .ceil();
                            badge_widths[idx] = (cw + 10.0).max(18.0);
                        }
                    }
                });

                let nav_gap_normal = 4.0_f32;
                let nav_gap_tight = 2.0_f32;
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
                    + nav_gap_normal * 5.0;
                let label_tabs_w: f32 = (0..6)
                    .map(|i| (16.0 + label_widths[i]).ceil())
                    .sum::<f32>()
                    + nav_gap_normal * 5.0;
                let tight_label_tabs_w: f32 = (0..6)
                    .map(|i| (12.0 + label_widths[i]).ceil())
                    .sum::<f32>()
                    + nav_gap_tight * 5.0;

                let min_drag_gap = if inner_w < 700.0 {
                    12.0
                } else if inner_w < 860.0 {
                    16.0
                } else {
                    24.0
                };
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
                    CompactLabelOnly,
                    IconOnly,
                }

                let (brand_mode, brand_gap, nav_mode, nav_gap) =
                    if brand_full_w + 24.0 + full_tabs_w <= left_budget {
                        (BrandMode::Full, 24.0, NavMode::IconAndLabel, nav_gap_normal)
                    } else if brand_short_w + 16.0 + full_tabs_w <= left_budget {
                        (BrandMode::Short, 16.0, NavMode::IconAndLabel, nav_gap_normal)
                    } else if brand_short_w + 14.0 + label_tabs_w <= left_budget {
                        (BrandMode::Short, 14.0, NavMode::LabelOnly, nav_gap_normal)
                    } else if brand_short_w + 10.0 + tight_label_tabs_w <= left_budget {
                        (BrandMode::Short, 10.0, NavMode::CompactLabelOnly, nav_gap_tight)
                    } else if brand_icon_w + 8.0 + tight_label_tabs_w <= left_budget {
                        (BrandMode::IconOnly, 8.0, NavMode::CompactLabelOnly, nav_gap_tight)
                    } else {
                        (BrandMode::IconOnly, 8.0, NavMode::IconOnly, nav_gap_tight)
                    };

                // 4) 左侧原创「星轨 StarTrail」品牌徽标（无外框，直接以纯白矢量星轨与双语字标呈现，保留为拖拽区）。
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

                let brand_right = match brand_mode {
                    BrandMode::Full => {
                        let tx = theme::snap_to_pixel(brand_icon_rect.right() + 8.0, ppp);
                        let ty = theme::snap_to_pixel(cy - brand_full_galley.size().y * 0.5, ppp);
                        ui.painter().galley(
                            egui::pos2(tx, ty),
                            brand_full_galley,
                            top_colors.fg_primary,
                        );
                        tx + brand_full_tw
                    }
                    BrandMode::Short => {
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
                    BrandMode::IconOnly => {
                        let _ = ui
                            .interact(brand_icon_rect, ui.id().with("brand_tip"), egui::Sense::hover())
                            .on_hover_text(format!(
                                "星轨 StarTrail v{}",
                                startrail_core::constants::LAUNCHER_VERSION
                            ));
                        brand_icon_rect.right()
                    }
                };

                // 5) 顶部水平 6 页导航标签：静息无底框/边框，选中仅用单一浅色半透填充，纯白图标与标签。
                let mut cursor_x = theme::snap_to_pixel(brand_right + brand_gap, ppp);
                let tab_h = 32.0_f32;
                let tab_top = theme::snap_to_pixel(cy - tab_h * 0.5, ppp);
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
                        NavMode::CompactLabelOnly => (12.0 + label_widths[idx]).ceil(),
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

                    let fill = if pressed {
                        if active {
                            top_colors.tab_selected_pressed
                        } else {
                            top_colors.tab_pressed
                        }
                    } else if active_t > 0.01 {
                        let active_fill = lerp_rgba(
                            top_colors.tab_selected,
                            top_colors.tab_selected_hover,
                            hover_t,
                        );
                        let idle_fill = lerp_rgba(
                            egui::Color32::TRANSPARENT,
                            top_colors.tab_hover,
                            hover_t,
                        );
                        lerp_rgba(idle_fill, active_fill, active_t)
                    } else if hover_t > 0.001 {
                        lerp_rgba(egui::Color32::TRANSPARENT, top_colors.tab_hover, hover_t)
                    } else {
                        egui::Color32::TRANSPARENT
                    };

                    let emphasis = if active || pressed {
                        1.0
                    } else {
                        active_t.max(hover_t)
                    };
                    let fg = lerp_rgba(top_colors.fg_quiet, top_colors.fg_primary, emphasis);

                    let painter = ui.painter();
                    if fill != egui::Color32::TRANSPARENT {
                        painter.rect_filled(rect, tab_r, fill);
                    }
                    if item_resp.has_focus() {
                        painter.rect_stroke(
                            rect,
                            tab_r,
                            egui::Stroke::new(1.8, top_colors.fg_primary),
                            egui::StrokeKind::Inside,
                        );
                    }

                    match nav_mode {
                        NavMode::IconAndLabel => {
                            let ir = egui::Rect::from_min_size(
                                egui::pos2(rect.left() + 10.0, theme::snap_to_pixel(cy - 7.0, ppp)),
                                egui::vec2(14.0, 14.0),
                            );
                            icons::paint(painter, ir, page.icon(), fg);
                            let label_x = ir.right() + 6.0;
                            painter.text(
                                egui::pos2(label_x, cy),
                                egui::Align2::LEFT_CENTER,
                                page.label(),
                                nav_font.clone(),
                                fg,
                            );
                            if badge_widths[idx] > 0.0 {
                                let count = if page == Page::Download {
                                    active_tasks
                                } else {
                                    active_procs
                                };
                                let pill_r = egui::Rect::from_min_size(
                                    egui::pos2(
                                        rect.right() - 10.0 - badge_widths[idx],
                                        theme::snap_to_pixel(cy - 8.0, ppp),
                                    ),
                                    egui::vec2(badge_widths[idx], 16.0),
                                );
                                painter.rect_filled(
                                    pill_r,
                                    egui::CornerRadius::same(8),
                                    top_colors.badge_bg,
                                );
                                painter.text(
                                    pill_r.center(),
                                    egui::Align2::CENTER_CENTER,
                                    count.to_string(),
                                    badge_font.clone(),
                                    top_colors.fg_primary,
                                );
                            }
                        }
                        NavMode::LabelOnly | NavMode::CompactLabelOnly => {
                            painter.text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                page.label(),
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
                        NavMode::IconOnly => {
                            let ir = egui::Rect::from_center_size(
                                rect.center(),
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
                    egui::pos2(theme::snap_to_pixel(right_cluster_left, ppp), util_top),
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
                let t_hover_t = if reduced_motion {
                    if t_hovered { 1.0 } else { 0.0 }
                } else {
                    ctx.animate_bool_with_time(theme_id.with("hover"), t_hovered, NAV_TRANSITION_SECS)
                };
                let t_fill = if t_pressed {
                    top_colors.tab_pressed
                } else if t_hover_t > 0.001 {
                    lerp_rgba(egui::Color32::TRANSPARENT, top_colors.tab_hover, t_hover_t)
                } else {
                    egui::Color32::TRANSPARENT
                };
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
                    if t_pressed { 1.0 } else { t_hover_t },
                );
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

                // 账号入口：静息无装饰按钮底板，纯白用户图标 + 安静白字；悬停呈现轻透白反馈。
                let acct_left = theme::snap_to_pixel(theme_rect.right() + util_gap, ppp);
                let acct_rect = egui::Rect::from_min_size(
                    egui::pos2(acct_left, util_top),
                    egui::vec2(account_w, util_h),
                );
                let acct_id = ui.id().with("top_account_btn");
                let acct_resp = ui.interact(acct_rect, acct_id, egui::Sense::click());
                control_rects.push(acct_rect);
                let a_hov = acct_resp.hovered();
                let a_prs = acct_resp.is_pointer_button_down_on();
                let a_hover_t = if reduced_motion {
                    if a_hov { 1.0 } else { 0.0 }
                } else {
                    ctx.animate_bool_with_time(acct_id.with("hover"), a_hov, NAV_TRANSITION_SECS)
                };
                let a_fill = if a_prs {
                    top_colors.tab_pressed
                } else if a_hover_t > 0.001 {
                    lerp_rgba(egui::Color32::TRANSPARENT, top_colors.tab_hover, a_hover_t)
                } else {
                    egui::Color32::TRANSPARENT
                };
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
                    if a_prs { 1.0 } else { a_hover_t },
                );
                if account_icon_only {
                    icons::paint(
                        ui.painter(),
                        egui::Rect::from_center_size(acct_rect.center(), egui::vec2(15.0, 15.0)),
                        icons::Icon::User,
                        a_fg,
                    );
                } else {
                    let ir = egui::Rect::from_min_size(
                        egui::pos2(acct_rect.left() + 8.0, theme::snap_to_pixel(cy - 7.0, ppp)),
                        egui::vec2(14.0, 14.0),
                    );
                    icons::paint(ui.painter(), ir, icons::Icon::User, a_fg);
                    ui.painter().text(
                        egui::pos2(ir.right() + 6.0, cy),
                        egui::Align2::LEFT_CENTER,
                        &account_shown,
                        util_font,
                        a_fg,
                    );
                }
                acct_resp.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, true, account_raw.clone())
                });
                let acct_tip = if account_icon_only || account_shown != account_raw {
                    format!("{account_raw} · 打开账号中心")
                } else {
                    "打开账号中心".to_owned()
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
                    let hover_t = if reduced_motion {
                        if hovered { 1.0 } else { 0.0 }
                    } else {
                        ctx.animate_bool_with_time(btn_id.with("hover"), hovered, NAV_TRANSITION_SECS)
                    };

                    let is_close = matches!(kind, WindowControlKind::Close);
                    let fill = if is_close {
                        if pressed {
                            WIN_CLOSE_PRESSED
                        } else if hover_t > 0.001 {
                            lerp_rgba(egui::Color32::TRANSPARENT, WIN_CLOSE_HOVER, hover_t)
                        } else {
                            egui::Color32::TRANSPARENT
                        }
                    } else if pressed {
                        top_colors.win_pressed
                    } else if hover_t > 0.001 {
                        lerp_rgba(egui::Color32::TRANSPARENT, top_colors.win_hover, hover_t)
                    } else {
                        egui::Color32::TRANSPARENT
                    };
                    let fg = lerp_rgba(
                        top_colors.fg_quiet,
                        top_colors.fg_primary,
                        if pressed { 1.0 } else { hover_t },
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
const TAB_PRESSED_ALPHA: u8 = 30;
const TAB_SELECTED_ALPHA: u8 = 36;
const TAB_SELECTED_HOVER_ALPHA: u8 = 42;
const TAB_SELECTED_PRESSED_ALPHA: u8 = 28;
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
    badge_bg: egui::Color32,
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
            badge_bg: egui::Color32::from_black_alpha(76),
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
    let target_white_contrast = if p.is_dark { 7.5 } else { 6.5 };
    let meets_contrast = |candidate: egui::Color32| -> bool {
        let quiet = theme::blend(candidate, egui::Color32::WHITE, 0.86);
        let selected_hover = composite_white_alpha(candidate, TAB_SELECTED_HOVER_ALPHA);
        theme::contrast_ratio(egui::Color32::WHITE, candidate) >= target_white_contrast
            && theme::contrast_ratio(egui::Color32::WHITE, selected_hover) >= 4.5
            && theme::contrast_ratio(quiet, candidate) >= 4.5
    };

    let mut base = if meets_contrast(p.accent) {
        p.accent
    } else {
        let mut lo = 0.0_f32;
        let mut hi = 1.0_f32;
        for _ in 0..14 {
            let mid = (lo + hi) * 0.5;
            if meets_contrast(saturate_darken(p.accent, mid)) {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        saturate_darken(p.accent, hi)
    };

    if theme::relative_luminance(base) < 0.008 {
        let lifted = theme::blend(base, theme::rgb(0x1c, 0x22, 0x2e), 0.55);
        if meets_contrast(lifted) {
            base = lifted;
        }
    }
    base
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
}
