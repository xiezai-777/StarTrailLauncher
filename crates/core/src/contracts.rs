//! 供并行 worker 独立实现的稳定 trait 契约与可编译 mock。
//! worker 只需在隔离副本实现对应 trait，再在 `AppService::builder` 中替换 provider。

use crate::config::{InstanceCreate, InstancePatch, Store};
use crate::error::{CoreError, Result};
use crate::http::HttpClient;
use crate::model::{
    AccountSnapshot, AuthStatus, CFFile, CFKeyStatus, DeviceCodeSession, Instance,
    InstanceDirSummary, JavaInfo, JavaRuntimeResolution, LaunchResult, LoaderListResult,
    LoaderType, LocalMod, LogEntry, MrpackPickSummary, RunningProcess, SearchQuery, TaskInfo,
    VersionManifest,
};
use crate::tasks::TaskManager;
use std::path::PathBuf;
use std::sync::Arc;

pub trait ManifestProvider: Send + Sync {
    fn fetch_manifest(&self, force: bool) -> Result<VersionManifest>;
    fn list_installed(&self) -> Result<Vec<crate::model::InstalledVersion>>;
    fn install_version(&self, version_id: &str, loader: LoaderType, loader_version: Option<String>) -> Result<TaskInfo>;
    fn verify_version(&self, version_id: &str) -> Result<(bool, Vec<String>)>;
    fn delete_version(&self, version_id: &str) -> Result<()>;
}

pub trait AuthProvider: Send + Sync {
    fn status(&self) -> AuthStatus;
    fn start_device(&self) -> Result<DeviceCodeSession>;
    fn poll_device(&self) -> Result<AuthStatus>;
    fn logout(&self) -> Result<AuthStatus>;
    fn validate_verification_url(&self, url: &str) -> bool;
    /// 取消进行中的设备码轮询 / 令牌刷新。真实实现必须使 in-flight 凭据操作失效，
    /// 而不能只在 UI 侧设置一个本地标志；默认 false 供无状态测试 provider 使用。
    fn cancel_device(&self) -> bool {
        false
    }
}

pub trait JavaProvider: Send + Sync {
    fn detect(&self) -> Result<Vec<JavaInfo>>;
    fn managed_list(&self) -> Result<Vec<JavaInfo>>;
    fn ensure_runtime(&self, major: u32, apply_to: Option<String>, instance_id: Option<String>) -> Result<TaskInfo>;
    fn runtime_result(&self, task_id: &str) -> Option<JavaRuntimeResolution>;
    fn select_for_version(&self, version_id: &str, instance: &Instance) -> Result<JavaRuntimeResolution>;
}

pub trait LoaderProvider: Send + Sync {
    fn list_loaders(&self, version_id: &str) -> Result<LoaderListResult>;
    fn install_loader(&self, version_id: &str, loader: LoaderType, loader_version: &str) -> Result<TaskInfo>;
}

pub trait LaunchProvider: Send + Sync {
    fn launch(&self, store: &Store, instance: &Instance, auth_token: Option<&str>) -> Result<LaunchResult>;
    fn stop(&self, instance_id: &str) -> bool;
    fn status(&self) -> Vec<RunningProcess>;
    fn is_running(&self, instance_id: &str) -> bool;
    fn logs(&self, instance_id: Option<&str>, limit: usize) -> Vec<LogEntry>;
    fn clear_logs(&self);
}

pub trait ModProvider: Send + Sync {
    fn cf_key_status(&self) -> CFKeyStatus;
    fn set_cf_key(&self, key: &str) -> Result<CFKeyStatus>;
    fn clear_cf_key(&self) -> Result<CFKeyStatus>;
    fn cf_search(&self, query: &SearchQuery) -> Result<Vec<crate::model::CFMod>>;
    fn cf_get_files(&self, mod_id: u64, game_version: Option<&str>) -> Result<Vec<CFFile>>;
    fn modrinth_versions(&self, project_id: &str) -> Result<Vec<crate::model::ModrinthVersion>>;
    fn list_mods(&self, store: &Store, instance_id: &str) -> Result<Vec<LocalMod>>;
    fn toggle_mod(&self, store: &Store, instance_id: &str, file_name: &str, enabled: bool) -> Result<()>;
    fn delete_mod(&self, store: &Store, instance_id: &str, file_name: &str) -> Result<()>;
    fn download_file(
        &self,
        store: &Store,
        url: &str,
        file_name: &str,
        sha1: Option<&str>,
        size: Option<u64>,
        instance_id: Option<&str>,
    ) -> Result<TaskInfo>;
    fn pick_modpack_zip(&self, path: PathBuf) -> Result<crate::model::ModpackMeta>;
    fn pick_mrpack(&self, path: PathBuf) -> Result<MrpackPickSummary>;
    fn import_mrpack(&self, token: &str, selected_optional_paths: Vec<String>) -> Result<TaskInfo>;

    // 原生模组/整合包真实接口：默认明确 unsupported，保证旧 mock/provider 仍可编译；
    // concrete backend 接线后覆写以下四个 object-safe 方法。
    fn modrinth_search(
        &self,
        _query: &SearchQuery,
    ) -> Result<crate::model::Page<serde_json::Value>> {
        Err(AppService::unsupported("Modrinth 搜索"))
    }

    fn cf_get_file(&self, _mod_id: u64, _file_id: u64) -> Result<CFFile> {
        Err(AppService::unsupported("CurseForge 文件详情"))
    }

    fn cf_download_url(&self, _mod_id: u64, _file_id: u64) -> Result<String> {
        Err(AppService::unsupported("CurseForge 下载地址"))
    }

    fn import_cf_zip(
        &self,
        _path: PathBuf,
        _instance_name: Option<String>,
    ) -> Result<TaskInfo> {
        Err(AppService::unsupported("CurseForge ZIP 导入"))
    }
}

/// 聚合服务：GUI 与 worker 的唯一交互入口；每个 provider 可独立替换。
pub struct AppService {
    pub store: Arc<Store>,
    pub tasks: Arc<TaskManager>,
    pub http: Arc<HttpClient>,
    pub manifests: Arc<dyn ManifestProvider>,
    pub auth: Arc<dyn AuthProvider>,
    pub java: Arc<dyn JavaProvider>,
    pub loaders: Arc<dyn LoaderProvider>,
    pub launcher: Arc<dyn LaunchProvider>,
    pub mods: Arc<dyn ModProvider>,
}

impl AppService {
    pub fn new(
        store: Arc<Store>,
        tasks: Arc<TaskManager>,
        http: Arc<HttpClient>,
        manifests: Arc<dyn ManifestProvider>,
        auth: Arc<dyn AuthProvider>,
        java: Arc<dyn JavaProvider>,
        loaders: Arc<dyn LoaderProvider>,
        launcher: Arc<dyn LaunchProvider>,
        mods: Arc<dyn ModProvider>,
    ) -> Self {
        Self { store, tasks, http, manifests, auth, java, loaders, launcher, mods }
    }

    pub fn unsupported(message: &str) -> CoreError {
        CoreError::Unsupported(format!("{message} 尚未移植（等待对应 worker 实现）"))
    }

    /// 当前账号快照：微软正版状态来自 `AuthProvider::status()`（离线档案不会标为正版登录），
    /// 账号模式与离线档案来自受控 `Store`。UI 可在 worker 线程调用并整体替换状态。
    pub fn account_snapshot(&self) -> AccountSnapshot {
        self.store.account_snapshot(self.auth.status())
    }

    // 通用实例管理在 Store 中实现，所有 worker 直接复用。
    pub fn list_instances(&self) -> Result<Vec<Instance>> {
        self.store.list_instances()
    }
    pub fn create_instance(&self, input: InstanceCreate) -> Result<Instance> {
        self.store.create_instance(input)
    }
    pub fn update_instance(&self, patch: InstancePatch) -> Result<Instance> {
        self.store.update_instance(patch)
    }
    pub fn clone_instance(&self, id: &str, name: &str, copy_game_files: bool) -> Result<Instance> {
        self.store.clone_instance(id, name, copy_game_files)
    }
    pub fn delete_instance(&self, id: &str, confirm: bool, remove_files: bool) -> Result<bool> {
        if self.launcher.is_running(id) {
            return Err(CoreError::Http("实例正在运行，无法删除".into()));
        }
        self.store.delete_instance(id, confirm, remove_files)
    }
    pub fn instance_dir_summary(&self, id: &str) -> Result<InstanceDirSummary> {
        self.store.instance_dir_summary(id)
    }
}

// ---- 可编译 mock：保证第一阶段 GUI/测试可运行，明确标注未实现 ----

pub struct MockManifestProvider;
impl ManifestProvider for MockManifestProvider {
    fn fetch_manifest(&self, _force: bool) -> Result<VersionManifest> {
        Err(AppService::unsupported("官方版本清单"))
    }
    fn list_installed(&self) -> Result<Vec<crate::model::InstalledVersion>> {
        Ok(Vec::new())
    }
    fn install_version(&self, _v: &str, _l: LoaderType, _lv: Option<String>) -> Result<TaskInfo> {
        Err(AppService::unsupported("原版下载"))
    }
    fn verify_version(&self, _v: &str) -> Result<(bool, Vec<String>)> {
        Err(AppService::unsupported("版本完整性校验"))
    }
    fn delete_version(&self, _v: &str) -> Result<()> {
        Err(AppService::unsupported("版本删除"))
    }
}

pub struct MockAuthProvider;
impl AuthProvider for MockAuthProvider {
    fn status(&self) -> AuthStatus {
        AuthStatus::default()
    }
    fn start_device(&self) -> Result<DeviceCodeSession> {
        Err(AppService::unsupported("Microsoft 设备码登录"))
    }
    fn poll_device(&self) -> Result<AuthStatus> {
        Err(AppService::unsupported("Microsoft 登录轮询"))
    }
    fn logout(&self) -> Result<AuthStatus> {
        Ok(AuthStatus::default())
    }
    fn validate_verification_url(&self, _url: &str) -> bool {
        false
    }
}

pub struct MockJavaProvider;
impl JavaProvider for MockJavaProvider {
    fn detect(&self) -> Result<Vec<JavaInfo>> {
        Ok(Vec::new())
    }
    fn managed_list(&self) -> Result<Vec<JavaInfo>> {
        Ok(Vec::new())
    }
    fn ensure_runtime(&self, _major: u32, _apply: Option<String>, _id: Option<String>) -> Result<TaskInfo> {
        Err(AppService::unsupported("Java 显式安全下载"))
    }
    fn runtime_result(&self, _task_id: &str) -> Option<JavaRuntimeResolution> {
        None
    }
    fn select_for_version(&self, _v: &str, _inst: &Instance) -> Result<JavaRuntimeResolution> {
        Err(AppService::unsupported("Java 版本选择"))
    }
}

pub struct MockLoaderProvider;
impl LoaderProvider for MockLoaderProvider {
    fn list_loaders(&self, _v: &str) -> Result<LoaderListResult> {
        Err(AppService::unsupported("Fabric/Forge/NeoForge 列表"))
    }
    fn install_loader(&self, _v: &str, _l: LoaderType, _lv: &str) -> Result<TaskInfo> {
        Err(AppService::unsupported("加载器安装"))
    }
}

pub struct MockLaunchProvider;
impl LaunchProvider for MockLaunchProvider {
    fn launch(&self, _s: &Store, _i: &Instance, _t: Option<&str>) -> Result<LaunchResult> {
        Err(AppService::unsupported("游戏启动"))
    }
    fn stop(&self, _id: &str) -> bool { false }
    fn status(&self) -> Vec<RunningProcess> { Vec::new() }
    fn is_running(&self, _id: &str) -> bool { false }
    fn logs(&self, _id: Option<&str>, _limit: usize) -> Vec<LogEntry> { Vec::new() }
    fn clear_logs(&self) {}
}

pub struct MockModProvider;
impl ModProvider for MockModProvider {
    fn cf_key_status(&self) -> CFKeyStatus { CFKeyStatus::default() }
    fn set_cf_key(&self, _k: &str) -> Result<CFKeyStatus> { Err(AppService::unsupported("CurseForge API Key")) }
    fn clear_cf_key(&self) -> Result<CFKeyStatus> { Ok(CFKeyStatus::default()) }
    fn cf_search(&self, _q: &SearchQuery) -> Result<Vec<crate::model::CFMod>> { Err(AppService::unsupported("模组搜索")) }
    fn cf_get_files(&self, _m: u64, _v: Option<&str>) -> Result<Vec<CFFile>> { Err(AppService::unsupported("CurseForge 文件列表")) }
    fn modrinth_versions(&self, _p: &str) -> Result<Vec<crate::model::ModrinthVersion>> { Err(AppService::unsupported("Modrinth 版本")) }
    fn list_mods(&self, _s: &Store, _id: &str) -> Result<Vec<LocalMod>> { Ok(Vec::new()) }
    fn toggle_mod(&self, _s: &Store, _id: &str, _f: &str, _e: bool) -> Result<()> { Err(AppService::unsupported("模组启停")) }
    fn delete_mod(&self, _s: &Store, _id: &str, _f: &str) -> Result<()> { Err(AppService::unsupported("模组删除")) }
    fn download_file(&self, _s: &Store, _u: &str, _f: &str, _h: Option<&str>, _z: Option<u64>, _i: Option<&str>) -> Result<TaskInfo> {
        Err(AppService::unsupported("模组下载"))
    }
    fn pick_modpack_zip(&self, _p: PathBuf) -> Result<crate::model::ModpackMeta> { Err(AppService::unsupported("CurseForge 整合包导入")) }
    fn pick_mrpack(&self, _p: PathBuf) -> Result<MrpackPickSummary> { Err(AppService::unsupported("mrpack 预览")) }
    fn import_mrpack(&self, _t: &str, _o: Vec<String>) -> Result<TaskInfo> { Err(AppService::unsupported("mrpack 导入")) }
}

pub fn mock_service(store: Arc<Store>) -> AppService {
    AppService::new(
        store.clone(),
        TaskManager::new(store.settings().download_concurrency),
        Arc::new(HttpClient::new()),
        Arc::new(MockManifestProvider),
        Arc::new(MockAuthProvider),
        Arc::new(MockJavaProvider),
        Arc::new(MockLoaderProvider),
        Arc::new(MockLaunchProvider),
        Arc::new(MockModProvider),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_service_exposes_working_instance_crud() {
        let root = std::env::temp_dir().join(format!("startrail-mock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::open(&root).unwrap();
        let svc = mock_service(Arc::new(store));
        let inst = svc.create_instance(InstanceCreate {
            name: "Mock 实例".into(),
            version_id: "1.20.1".into(),
            ..Default::default()
        }).unwrap();
        assert_eq!(svc.list_instances().unwrap().len(), 1);
        assert!(svc.manifests.fetch_manifest(false).is_err());
        assert!(svc.launcher.stop(&inst.id) == false);

        // 默认正版在线模式，离线档案增删与选择通过 account_snapshot 暴露给 UI。
        let snap = svc.account_snapshot();
        assert_eq!(snap.mode, crate::model::AccountMode::Microsoft);
        assert!(!snap.is_official_signed_in());
        let profile = svc.store.create_offline_profile("Steve").unwrap();
        let snap = svc.account_snapshot();
        assert_eq!(snap.mode, crate::model::AccountMode::Offline);
        assert_eq!(snap.display_name(), Some("Steve"));
        assert!(!snap.is_official_signed_in());
        assert_eq!(snap.active_offline, Some(profile.clone()));
        assert_eq!(snap.offline_profiles, vec![profile]);
        svc.store.select_microsoft_account().unwrap();
        assert_eq!(svc.account_snapshot().mode, crate::model::AccountMode::Microsoft);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
