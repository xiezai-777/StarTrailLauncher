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

const SIDEBAR_WIDTH: f32 = 176.0;
const COMPACT_BREAKPOINT: f32 = 820.0;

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
    pub fn icon(self) -> icons::Icon {
        match self {
            Page::Home => icons::Icon::Home,
            Page::Download => icons::Icon::Download,
            Page::Versions => icons::Icon::Versions,
            Page::Logs => icons::Icon::Terminal,
            Page::Settings => icons::Icon::Settings,
        }
    }
    pub fn subtitle(self) -> &'static str {
        match self {
            Page::Home => "",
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
        self.handle_close(&ctx);

        // 快捷键 Ctrl+1..5 切换页面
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

        let window_w = ui.available_width();
        let compact = window_w < COMPACT_BREAKPOINT;
        if compact {
            self.draw_compact_top_nav(&ctx, ui, &p);
        } else {
            self.draw_desktop_sidebar(&ctx, ui, &p);
        }

        let appearance = self.active_appearance();
        let time = self.anim_time(&ctx);
        egui::CentralPanel::default()
            .frame(egui::Frame::default().fill(p.bg))
            .show(ui, |ui| {
                // 背景最先绘制，始终位于所有文字与控件之下；不使用透明窗口或系统玻璃合成。
                // 默认程序化背景在全站保持克制中性画布（首页视觉仅留给 Hero 舞台，下载/版本/日志/设置等功能页保持纯净中性背景）；
                // 当用户显式调整程序化背景亮度/透明度或自选背景图片时照常生效。
                let default_procedural = (appearance.background_brightness - 1.0).abs() < 0.01
                    && (appearance.background_opacity - 0.85).abs() < 0.01;
                match appearance.background {
                    startrail_core::model::BackgroundKind::Procedural => {
                        if appearance.background_opacity > 0.01 && !default_procedural {
                            art::draw_background(ui, &p, &appearance, time);
                        }
                    }
                    startrail_core::model::BackgroundKind::Image => {
                        if let Some(tex) = self.settings_ui.background_texture.clone() {
                            background::paint_user_background(
                                ui.painter(),
                                ui.max_rect(),
                                Some((&tex, appearance.background_brightness, appearance.background_opacity)),
                                &p,
                            );
                        } else if appearance.background_image.is_some() && self.page == Page::Home {
                            art::draw_background(ui, &p, &appearance, time);
                        }
                    }
                    startrail_core::model::BackgroundKind::None => {}
                }

                let pad = if window_w < 960.0 { 16.0 } else { 24.0 };
                let content_rect = ui.available_rect_before_wrap().shrink(pad);
                ui.allocate_rect(content_rect, egui::Sense::hover());
                let mut content = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(content_rect)
                        .layout(egui::Layout::top_down(egui::Align::LEFT)),
                );

                // 首页去除后台式顶部标题栏与横贯分割线，直入星轨舞台与实例陈列库；
                // 其他功能页保留轻量化编辑式页眉（无分割线）。
                if self.page != Page::Home {
                    widgets::page_header(&mut content, &p, self.page.label(), self.page.subtitle(), |ui| {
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
                        widgets::chip(ui, &p, self.cf_key.configured, if self.cf_key.configured { "CF 就绪" } else { "CF 需密钥" });
                        if self.active_task_count() > 0 {
                            widgets::badge(ui, &p, format!("{} 任务", self.active_task_count()), Some(p.accent));
                        }
                    });
                }

                if !self.font_installed {
                    widgets::banner(
                        &mut content,
                        &p,
                        BannerLevel::Warn,
                        "未检测到系统 CJK 字体，中文可能显示为方框；请安装系统微软雅黑/苹方/Noto Sans CJK 字体。启动器不会下载或嵌入字库。",
                    );
                    content.add_space(8.0);
                }

                if self.page == Page::Settings {
                    // The category rail stays visible; settings owns its content's scroll area.
                    self.draw_settings(&ctx, &mut content);
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt(self.page.label())
                        .auto_shrink([false, false])
                        .show(&mut content, |ui| match self.page {
                            Page::Home => self.draw_home(&ctx, ui),
                            Page::Download => self.draw_download(&ctx, ui),
                            Page::Versions => self.draw_versions(&ctx, ui),
                            Page::Logs => self.draw_logs(&ctx, ui),
                            Page::Settings => unreachable!("settings has its own content pane"),
                        });
                }
            });

        self.draw_dialogs(&ctx);
        widgets::toast_area(&ctx, &p, &self.toasts);
    }

    fn draw_compact_top_nav(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, p: &Palette) {
        let reduced_motion =
            self.active_appearance().motion == startrail_core::model::MotionPreference::Reduced;
        let active_tasks = self.active_task_count();
        let active_procs = self.active_running_count();
        let resp = egui::Panel::top("top_nav")
            .frame(
                egui::Frame::default()
                    .fill(p.sidebar_bg)
                    .stroke(egui::Stroke::NONE)
                    .inner_margin(egui::Margin::symmetric(12, 8)),
            )
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                    let (badge, _) =
                        ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::hover());
                    ui.painter()
                        .rect_filled(badge, egui::CornerRadius::same(6), p.brand_bg);
                    icons::paint(
                        ui.painter(),
                        badge.shrink(4.0),
                        icons::Icon::Brand,
                        p.brand_fg,
                    );
                    ui.add_space(4.0);
                    ui.label(
                        TextToken::BodyStrong
                            .rich_text(ui.ctx(), "星轨 StarTrail")
                            .color(p.text),
                    );
                    ui.add_space(8.0);

                    let nav_font = TextToken::Button.font_id(ui.ctx());
                    let pill_r =
                        egui::CornerRadius::same((p.radius - 2.0).clamp(4.0, 8.0) as u8);
                    for page in Page::ALL {
                        let active = self.page == page;
                        let font = nav_font.clone();
                        let label = page.label();
                        let tw = ui.fonts_mut(|f| {
                            f.layout_no_wrap(label.to_owned(), font.clone(), egui::Color32::WHITE)
                                .size()
                                .x
                        });
                        let (rect, item_resp) = ui.allocate_exact_size(
                            egui::vec2((tw + 16.0).ceil(), 28.0),
                            egui::Sense::click(),
                        );
                        let hovered = item_resp.hovered();
                        let pressed = item_resp.is_pointer_button_down_on();
                        let hover = if reduced_motion {
                            if hovered { 1.0 } else { 0.0 }
                        } else {
                            ctx.animate_bool_with_time(
                                item_resp.id.with("hover-tone"),
                                hovered,
                                0.14,
                            )
                        };
                        let fill = if active {
                            if pressed {
                                theme::blend(p.accent_soft, p.accent, 0.14)
                            } else if hovered {
                                theme::blend(p.accent_soft, p.accent, 0.06)
                            } else {
                                p.accent_soft
                            }
                        } else if pressed {
                            theme::blend(p.surface_elevated, p.border_subtle, 0.35)
                        } else if hover > 0.001 {
                            theme::blend(p.sidebar_bg, p.surface_elevated, hover)
                        } else {
                            egui::Color32::TRANSPARENT
                        };
                        let fg = if active {
                            p.accent_soft_text
                        } else if hovered || pressed {
                            p.text
                        } else {
                            p.muted
                        };
                        if fill != egui::Color32::TRANSPARENT {
                            ui.painter().rect_filled(rect, pill_r, fill);
                        }
                        ui.painter().rect_stroke(
                            rect.expand(1.0),
                            pill_r,
                            widgets::focus_stroke(p, &item_resp),
                            egui::StrokeKind::Outside,
                        );
                        ui.painter().text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            label,
                            font,
                            fg,
                        );
                        if page == Page::Download && active_tasks > 0 {
                            ui.painter().circle_filled(
                                egui::pos2(rect.right() - 5.0, rect.top() + 5.0),
                                2.5,
                                p.accent,
                            );
                        } else if page == Page::Logs && active_procs > 0 {
                            ui.painter().circle_filled(
                                egui::pos2(rect.right() - 5.0, rect.top() + 5.0),
                                2.5,
                                p.ok,
                            );
                        }
                        item_resp.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::Role::Button,
                                true,
                                label.to_owned(),
                            )
                        });
                        if item_resp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            self.page = page;
                        }
                    }

                    let draw_right = |app: &mut Self, ui: &mut egui::Ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let (t_icon, t_lbl) = if app.settings.theme == ThemeMode::Dark {
                            (icons::Icon::Sun, "浅色")
                        } else {
                            (icons::Icon::Moon, "深色")
                        };
                        if icons::quiet_button(ui, t_icon, t_lbl, p, true) {
                            app.toggle_theme(ctx);
                        }
                        if account_center::draw_compact_account_pill(ui, p, &app.account)
                            .clicked()
                        {
                            app.dialogs.account_center = true;
                        }
                    };
                    if ui.available_width() >= 180.0 {
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| draw_right(self, ui),
                        );
                    } else {
                        draw_right(self, ui);
                    }
                });
            });
        // 仅在顶栏底边保留一条极弱的 1px 界线
        let r = resp.response.rect;
        ui.painter().line_segment(
            [
                egui::pos2(r.left(), r.bottom()),
                egui::pos2(r.right(), r.bottom()),
            ],
            egui::Stroke::new(1.0, p.border_subtle),
        );
    }

    fn draw_desktop_sidebar(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, p: &Palette) {
        let reduced_motion =
            self.active_appearance().motion == startrail_core::model::MotionPreference::Reduced;
        let resp = egui::Panel::left("left_nav")
            .resizable(false)
            .exact_size(SIDEBAR_WIDTH)
            .frame(
                egui::Frame::default()
                    .fill(p.sidebar_bg)
                    .stroke(egui::Stroke::NONE)
                    .inner_margin(egui::Margin {
                        left: 12,
                        right: 12,
                        top: 16,
                        bottom: 12,
                    }),
            )
            .show(ui, |ui| {
                // 品牌印记：克制星轨徽章 + 单行字标（与导航文案共享左对齐轴线）
                let brand_w = ui.available_width();
                let (brand_rect, _) =
                    ui.allocate_exact_size(egui::vec2(brand_w, 28.0), egui::Sense::hover());
                let badge =
                    egui::Rect::from_min_size(brand_rect.min, egui::vec2(28.0, 28.0));
                let brand_font = TextToken::BodyStrong.font_id(ctx);
                let brand_text_w = (brand_rect.width() - 36.0).max(40.0);
                let brand_label =
                    widgets::elide_string(ui, "星轨 StarTrail", brand_font.clone(), brand_text_w);
                ui.painter()
                    .rect_filled(badge, egui::CornerRadius::same(8), p.brand_bg);
                icons::paint(
                    ui.painter(),
                    badge.shrink(5.0),
                    icons::Icon::Brand,
                    p.brand_fg,
                );
                ui.painter().text(
                    egui::pos2(badge.right() + 8.0, brand_rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    brand_label,
                    brand_font,
                    p.text,
                );

                ui.add_space(16.0);

                let active_tasks = self.active_task_count();
                let active_procs = self.active_running_count();
                let nav_font = TextToken::Button.font_id(ctx);
                let nav_radius =
                    egui::CornerRadius::same((p.radius - 2.0).clamp(4.0, 8.0) as u8);
                // 为底部账号卡、主题切换与版本印记预留空间，避免窄高窗口下导航滚动区遮挡页脚
                let nav_max_h = (ui.available_height() - 140.0).max(72.0);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, true])
                    .max_height(nav_max_h)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        for page in Page::ALL {
                            let active = self.page == page;
                            let (rect, item_resp) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), 36.0),
                                egui::Sense::click(),
                            );
                            let hovered = item_resp.hovered();
                            let pressed = item_resp.is_pointer_button_down_on();
                            let hover = if reduced_motion {
                                if hovered { 1.0 } else { 0.0 }
                            } else {
                                ctx.animate_bool_with_time(
                                    item_resp.id.with("hover-tone"),
                                    hovered,
                                    0.14,
                                )
                            };
                            let fill = if active {
                                if pressed {
                                    theme::blend(p.accent_soft, p.accent, 0.14)
                                } else if hovered {
                                    theme::blend(p.accent_soft, p.accent, 0.06)
                                } else {
                                    p.accent_soft
                                }
                            } else if pressed {
                                theme::blend(p.surface_elevated, p.border_subtle, 0.35)
                            } else if hover > 0.001 {
                                theme::blend(p.sidebar_bg, p.surface_elevated, hover)
                            } else {
                                egui::Color32::TRANSPARENT
                            };
                            let painter = ui.painter();
                            if fill != egui::Color32::TRANSPARENT {
                                painter.rect_filled(rect, nav_radius, fill);
                            }
                            if active {
                                let bar = egui::Rect::from_min_size(
                                    egui::pos2(rect.left() + 2.0, rect.center().y - 8.0),
                                    egui::vec2(2.5, 16.0),
                                );
                                painter.rect_filled(bar, egui::CornerRadius::same(2), p.accent);
                            }
                            painter.rect_stroke(
                                rect.expand(1.0),
                                nav_radius,
                                widgets::focus_stroke(p, &item_resp),
                                egui::StrokeKind::Outside,
                            );
                            let fg = if active {
                                p.accent_soft_text
                            } else if hovered || pressed {
                                p.text
                            } else {
                                p.muted
                            };
                            let icon_col = if active { p.accent } else { fg };
                            let ir = egui::Rect::from_min_size(
                                egui::pos2(rect.left() + 12.0, rect.center().y - 8.0),
                                egui::vec2(16.0, 16.0),
                            );
                            icons::paint(painter, ir, page.icon(), icon_col);
                            painter.text(
                                egui::pos2(ir.right() + 8.0, rect.center().y),
                                egui::Align2::LEFT_CENTER,
                                page.label(),
                                nav_font.clone(),
                                fg,
                            );

                            if page == Page::Download && active_tasks > 0 {
                                let count = active_tasks.to_string();
                                let badge_width = (count.len() as f32 * 7.0 + 10.0).max(20.0);
                                let pill_r = egui::Rect::from_min_size(
                                    egui::pos2(
                                        rect.right() - 8.0 - badge_width,
                                        rect.center().y - 8.0,
                                    ),
                                    egui::vec2(badge_width, 16.0),
                                );
                                painter.rect_filled(
                                    pill_r,
                                    egui::CornerRadius::same(8),
                                    p.accent,
                                );
                                painter.text(
                                    pill_r.center(),
                                    egui::Align2::CENTER_CENTER,
                                    count,
                                    TextToken::Badge.font_id(ctx),
                                    p.accent_text,
                                );
                            } else if page == Page::Logs && active_procs > 0 {
                                let count = active_procs.to_string();
                                let badge_width = (count.len() as f32 * 7.0 + 10.0).max(20.0);
                                let pill_r = egui::Rect::from_min_size(
                                    egui::pos2(
                                        rect.right() - 8.0 - badge_width,
                                        rect.center().y - 8.0,
                                    ),
                                    egui::vec2(badge_width, 16.0),
                                );
                                painter.rect_filled(pill_r, egui::CornerRadius::same(8), p.ok);
                                painter.text(
                                    pill_r.center(),
                                    egui::Align2::CENTER_CENTER,
                                    count,
                                    TextToken::Badge.font_id(ctx),
                                    theme::readable_text_on(p.ok),
                                );
                            }

                            item_resp.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::Role::Button,
                                    true,
                                    page.label().to_owned(),
                                )
                            });
                            if item_resp
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                self.page = page;
                            }
                        }
                    });

                // 底部静谧工具区：无框深浅主题切换 + 账号入口 + 极简版本印记
                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.horizontal(|ui| {
                        ui.add_space(12.0);
                        ui.label(
                            TextToken::Caption
                                .rich_text(
                                    ui.ctx(),
                                    format!("v{}", startrail_core::constants::LAUNCHER_VERSION),
                                )
                                .color(p.faint),
                        );
                    });
                    ui.add_space(8.0);

                    if account_center::draw_account_badge_card(
                        ui,
                        p,
                        &self.account,
                        self.account_busy(),
                    )
                    .clicked()
                    {
                        self.dialogs.account_center = true;
                    }
                    ui.add_space(8.0);

                    let (theme_icon, theme_label) = if self.settings.theme == ThemeMode::Dark {
                        (icons::Icon::Sun, "浅色主题")
                    } else {
                        (icons::Icon::Moon, "深色主题")
                    };
                    let (t_rect, t_resp) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 32.0),
                        egui::Sense::click(),
                    );
                    let t_r = nav_radius;
                    let t_hovered = t_resp.hovered();
                    let t_pressed = t_resp.is_pointer_button_down_on();
                    let hover = if reduced_motion {
                        if t_hovered { 1.0 } else { 0.0 }
                    } else {
                        ctx.animate_bool_with_time(
                            t_resp.id.with("hover-tone"),
                            t_hovered,
                            0.14,
                        )
                    };
                    let t_fill = if t_pressed {
                        theme::blend(p.surface_elevated, p.border_subtle, 0.35)
                    } else if hover > 0.001 {
                        theme::blend(p.sidebar_bg, p.surface_elevated, hover)
                    } else {
                        egui::Color32::TRANSPARENT
                    };
                    if t_fill != egui::Color32::TRANSPARENT {
                        ui.painter().rect_filled(t_rect, t_r, t_fill);
                    }
                    ui.painter().rect_stroke(
                        t_rect.expand(1.0),
                        t_r,
                        widgets::focus_stroke(p, &t_resp),
                        egui::StrokeKind::Outside,
                    );
                    let t_fg = if t_hovered || t_pressed {
                        p.text
                    } else {
                        p.muted
                    };
                    let t_ir = egui::Rect::from_min_size(
                        egui::pos2(t_rect.left() + 12.0, t_rect.center().y - 8.0),
                        egui::vec2(16.0, 16.0),
                    );
                    icons::paint(ui.painter(), t_ir, theme_icon, t_fg);
                    ui.painter().text(
                        egui::pos2(t_ir.right() + 8.0, t_rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        theme_label,
                        TextToken::Aux.font_id(ctx),
                        t_fg,
                    );
                    t_resp.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Button,
                            true,
                            theme_label.to_owned(),
                        )
                    });
                    if t_resp
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        self.toggle_theme(ctx);
                    }
                });
            });
        // 仅在侧栏右侧边缘绘制一条极淡的 1px 界线
        let r = resp.response.rect;
        ui.painter().line_segment(
            [
                egui::pos2(r.right(), r.top()),
                egui::pos2(r.right(), r.bottom()),
            ],
            egui::Stroke::new(1.0, p.border_subtle),
        );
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
        self.palette = theme::palette_for(self.settings.theme, &appearance);
        theme::apply_visuals(ctx, self.settings.theme, &appearance);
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
