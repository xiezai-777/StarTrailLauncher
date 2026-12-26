//! UI 与 worker 线程之间的单向事件通道、防 stale 结果与单飞忙碌标记。

use startrail_core::error::CoreError;
use startrail_core::model::{
    AccountSnapshot, AuthStatus, CFFile, CFKeyStatus, DeviceCodeSession, InstalledVersion,
    Instance, InstanceDirSummary, JavaInfo, JavaRuntimeResolution, LaunchResult, LoaderListResult,
    LocalMod, LogEntry, ModpackMeta, ModrinthVersion, MrpackPickSummary, RunningProcess,
    Settings, TaskInfo, VersionManifest,
};
use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, Sender};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RequestKind {
    Bootstrap,
    Instances,
    Settings,
    Installed,
    Manifest,
    AccountSnapshot,
    AccountMutation,
    CfKeyStatus,
    JavaDetected,
    JavaManaged,
    Tasks,
    Poll,
    InstanceCreate,
    InstanceUpdate,
    InstanceClone,
    InstanceDelete,
    DirSummary,
    Launch,
    Stop,
    VersionInstall,
    VersionVerify,
    VersionDelete,
    LoaderList,
    LoaderInstall,
    CfSearch,
    CfFiles,
    CfDownloadResolve,
    ModrinthSearch,
    ModrinthVersions,
    LocalMods,
    ModToggle,
    ModDelete,
    FileDownload,
    CfKeySet,
    CfKeyClear,
    ZipPreview,
    CfZipImport,
    MrpackPreview,
    MrpackImport,
    JavaEnsure,
    JavaResult,
    DeviceStart,
    DevicePoll,
    AuthLogout,
    SettingsSave,
    BackgroundImport,
    BackgroundLoad,
    OpenLocal,
    OpenUrl,
    PathBrowse,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountOutcome {
    CreatedOffline(String),
    SelectedOffline(String),
    DeletedOffline {
        deleted_name: Option<String>,
        fell_back_to_ms: bool,
    },
    SwitchedMicrosoft,
    SkinSaved(String),
    SkinReset(String),
    SkinExported(String),
    SkinSynced(String),
}

pub enum Payload {
    Instances(Vec<Instance>),
    Settings(Settings),
    Installed(Vec<InstalledVersion>),
    Manifest(VersionManifest),
    Auth(AuthStatus),
    AccountSnapshot(AccountSnapshot, u64),
    AccountMutationDone(AccountOutcome, AccountSnapshot),
    DeviceCode(DeviceCodeSession),
    CfKey(CFKeyStatus),
    JavaDetected(Vec<JavaInfo>),
    JavaManaged(Vec<JavaInfo>),
    JavaResult(Option<JavaRuntimeResolution>),
    Tasks(Vec<TaskInfo>),
    TaskUpdate(TaskInfo),
    Poll(Vec<RunningProcess>, Vec<LogEntry>),
    Launch(LaunchResult),
    Stop(bool),
    Unit(String),
    DirSummary(InstanceDirSummary),
    VerifyVersion((bool, Vec<String>)),
    LoaderList(LoaderListResult),
    CfSearch(Vec<startrail_core::model::CFMod>),
    CfFiles(Vec<CFFile>),
    CfDownloadQueued(CFFile, TaskInfo),
    ModrinthSearch(startrail_core::model::Page<serde_json::Value>),
    ModrinthVersions(Vec<ModrinthVersion>),
    LocalMods(Vec<LocalMod>),
    ZipPreview(ModpackMeta),
    CfZipQueued(TaskInfo),
    MrpackPreview(MrpackPickSummary),
    DirListing(std::path::PathBuf, Vec<(String, bool, u64)>),
    /// (generation, canonical relative path, decoded image)
    BackgroundImported(u64, String, egui::ImageData),
    /// (generation, canonical relative path, decoded image)
    BackgroundLoaded(u64, String, egui::ImageData),
}

pub struct UiEvent {
    pub seq: u64,
    pub kind: Option<RequestKind>,
    pub payload: Result<Payload, String>,
}

pub struct Worker {
    pub tx: Sender<UiEvent>,
    pub rx: Receiver<UiEvent>,
    pub seq: u64,
    /// 单飞标记：同一 kind 同时只允许一个在途请求，值必须是其 seq，防止迟到结果污染。
    pub busy: BTreeMap<RequestKind, u64>,
}

impl Worker {
    pub fn new() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        Self { tx, rx, seq: 0, busy: BTreeMap::new() }
    }

    /// 返回本请求的序号；若同类型请求已在途，返回 None（不启动重复线程）。
    pub fn start(
        &mut self,
        kind: RequestKind,
        ctx: &egui::Context,
        closing: &std::sync::Arc<std::sync::atomic::AtomicBool>,
        job: impl FnOnce() -> Result<Payload, CoreError> + Send + 'static,
    ) -> Option<u64> {
        use std::sync::atomic::Ordering;
        if closing.load(Ordering::Relaxed) || self.busy.contains_key(&kind) {
            return None;
        }
        self.seq += 1;
        let seq = self.seq;
        self.busy.insert(kind, seq);
        let tx = self.tx.clone();
        let ctx_bg = ctx.clone();
        let closing = closing.clone();
        std::thread::spawn(move || {
            if closing.load(Ordering::Relaxed) {
                return;
            }
            let payload = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))
                .unwrap_or_else(|_| Err(CoreError::Http("后台任务内部异常".into())))
                .map_err(|e| e.to_string());
            if closing.load(Ordering::Relaxed) {
                return;
            }
            if tx.send(UiEvent { seq, kind: Some(kind), payload }).is_ok() {
                ctx_bg.request_repaint();
            }
        });
        ctx.request_repaint();
        Some(seq)
    }

    /// 取出所有非过期事件；过期事件（已被新请求取代）直接丢弃。
    pub fn drain(&mut self) -> Vec<UiEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.rx.try_recv() {
            if let Some(kind) = ev.kind {
                if self.busy.get(&kind) != Some(&ev.seq) {
                    continue; // stale
                }
                self.busy.remove(&kind);
            }
            out.push(ev);
        }
        out
    }

    pub fn is_busy(&self, kind: RequestKind) -> bool {
        self.busy.contains_key(&kind)
    }
}
