//! StarTrail 原生启动链路（直接使用 `crate::version` 真实 resolver，不重复解析版本 JSON）。
//!
//! ## Root 集成映射
//! `LauncherService::new` 注入：
//! - `Arc<dyn JavaProvider>`（Java worker 的实现）
//! - `Arc<dyn ManifestProvider>`（安装 worker 的实现，用于 `list_installed` 与 `verify_version`）
//! - `Arc<dyn Fn(&Store) -> Result<StoredAuth> + Send + Sync>`（正式 auth worker 的
//!   `AccountService::ensure_valid_auth()`；启动时始终调用，不接受调用方令牌绕过）
//! - `Arc<dyn VersionResolver>`：生产环境传 `delegate_resolver(resolve_launch_data)`，
//!   或直接使用 `LauncherService::with_real_resolver(...)`；测试可通过
//!   `with_resolver_fn` / `with_spawner` 注入 fake。
//!
//! `resolve_launch_data` 是 `crate::version` 与启动器之间的唯一适配层，负责把
//! `LaunchContext` 转为 `VersionContext`、调用 `resolve_version` / `classpath_files` /
//! `version_natives_dir` / `log_config_path` / `version_json_path` 等真实 API 并映射字段。
//!
//! 账号身份由 [`LaunchIdentity`] 明确区分：Microsoft 分支使用已验证的 `StoredAuth`
//! 并调用正式 auth 刷新；Offline 分支仅使用本地 `OfflineProfile`，绝不调用微软/XSTS、
//! 不构造伪造的在线 `StoredAuth`、不注入第三方认证，也不绕过服务器 online-mode。
//!
//! 注意：此模块只负责构建与运行本地 Java 进程，不发起网络登录。

mod command;
mod process;

#[cfg(test)]
mod tests;

use crate::config::Store;
use crate::contracts::{JavaProvider, LaunchProvider, ManifestProvider};
use crate::error::{CoreError, Result};
#[cfg(test)]
use crate::model::InstalledVersion;
use crate::model::{
    AccountMode, Instance, JavaInfo, LaunchResult, LoaderType, LogEntry, OfflineProfile,
    RunningProcess, StoredAuth,
};
use crate::paths::{contained_join, safe_instance_id, LauncherPaths};
use crate::tasks::now_millis;
use crate::version::{
    is_legacy_version, log_config_path, normalize_arch, normalize_os, resolve_version,
    version_json_path, version_natives_dir, VersionContext,
};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

pub use process::{ProcessHandle, ProcessSpawner, RealSpawner};

/// 启动身份：严格区分微软正版已验证凭据与本地离线档案。
///
/// - 仅 `Microsoft(StoredAuth)` 分支使用正式 auth 刷新（`auth_refresh`）与 `msa` 会话；
/// - `Offline(OfflineProfile)` 分支不调用微软/XSTS、不构造伪造的在线 `StoredAuth`、
///   不写入假认证数据、不注入第三方 auth，也不绕过服务器 online-mode。
#[derive(Clone, PartialEq, Eq)]
pub enum LaunchIdentity {
    Microsoft(StoredAuth),
    Offline(OfflineProfile),
}

/// 脱敏 Debug：只保留身份类型与公开昵称/UUID，绝不输出 access_token、
/// refresh_token、xuid 或其他认证凭据，避免误打印造成凭据泄露。
impl std::fmt::Debug for LaunchIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Microsoft(auth) => f
                .debug_struct("LaunchIdentity::Microsoft")
                .field("username", &auth.username)
                .field("uuid", &auth.uuid)
                .field("credentials", &"<REDACTED>")
                .finish(),
            Self::Offline(profile) => f
                .debug_struct("LaunchIdentity::Offline")
                .field("name", &profile.name)
                .field("uuid", &profile.uuid)
                .finish(),
        }
    }
}

impl LaunchIdentity {
    /// 按 Store 当前账号模式解析启动身份；不做任何网络调用。
    pub fn from_store(store: &Store) -> Result<Self> {
        match store.settings().account_mode {
            AccountMode::Microsoft => {
                let auth = store.get_auth().ok_or_else(|| {
                    CoreError::Auth("尚未登录，请先完成 Microsoft 正版登录或选择本地离线档案".into())
                })?;
                Ok(Self::Microsoft(auth))
            }
            AccountMode::Offline => {
                let profile = store.active_offline_profile().ok_or_else(|| {
                    CoreError::Auth("未选择有效的本地离线档案，请重新选择或切回微软账号".into())
                })?;
                Ok(Self::Offline(profile))
            }
        }
    }

    pub fn is_offline(&self) -> bool {
        matches!(self, Self::Offline(_))
    }

    pub fn username(&self) -> &str {
        match self {
            Self::Microsoft(auth) => &auth.username,
            Self::Offline(profile) => &profile.name,
        }
    }

    /// 用于 `${auth_uuid}` 的 32 位无连字符 UUID；离线档案为经典 `OfflinePlayer:<name>` UUID。
    pub fn uuid_hex(&self) -> String {
        match self {
            Self::Microsoft(auth) => auth.uuid.replace('-', ""),
            Self::Offline(profile) => profile.uuid.replace('-', ""),
        }
    }

    /// 仅在 Microsoft 分支收集需要脱敏的真实凭据；离线分支无凭据可泄露。
    pub(crate) fn secrets(&self) -> Vec<String> {
        match self {
            Self::Microsoft(auth) => auth_secrets(auth),
            Self::Offline(_) => Vec::new(),
        }
    }
}

/// 版本解析上下文；字段与版本 worker 的 `VersionContext` 一一对应。
/// `os` / `arch` 必须来自实际被选中的 JVM（host OS + JavaInfo.architecture）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchContext {
    pub os: String,
    pub arch: String,
    pub os_version: String,
    pub features: BTreeMap<String, bool>,
}

impl LaunchContext {
    pub fn for_java(java_arch: &str) -> Result<Self> {
        let mut features = BTreeMap::new();
        features.insert("is_demo_user".into(), false);
        features.insert("has_custom_resolution".into(), true);
        features.insert("has_quick_plays_support".into(), false);
        features.insert("is_quick_play_singleplayer".into(), false);
        features.insert("is_quick_play_multiplayer".into(), false);
        features.insert("is_quick_play_realms".into(), false);
        Ok(Self {
            os: java_os_token()?,
            arch: java_arch_token(java_arch)?,
            os_version: host_os_version(),
            features,
        })
    }
}

/// `LaunchContext` → `version::VersionContext`，统一使用 version worker 的 token 归一化规则。
pub(crate) fn to_version_context(ctx: &LaunchContext) -> VersionContext {
    VersionContext::from_java(&ctx.os, &ctx.arch, &ctx.os_version, ctx.features.clone())
}

/// 读取真实宿主 OS 版本，供 Mojang `os.version` 正则规则评估。
/// Windows 使用 `ntdll!RtlGetVersion`（不受兼容层清单伪装影响），不硬编码 10.0；
/// 其他平台使用标准库可读的最小来源，无法获取时返回空串（明确可预知失败，不伪造）。
pub(crate) fn host_os_version() -> String {
    #[cfg(windows)]
    {
        windows_os_version().unwrap_or_default()
    }
    #[cfg(target_os = "linux")]
    {
        linux_os_version().unwrap_or_default()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        String::new()
    }
}

#[cfg(windows)]
fn windows_os_version() -> Option<String> {
    #[repr(C)]
    struct OsVersionInfoW {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform_id: u32,
        csd_version: [u16; 128],
    }
    extern "system" {
        fn RtlGetVersion(info: *mut OsVersionInfoW) -> i32;
    }
    let mut info = OsVersionInfoW {
        size: std::mem::size_of::<OsVersionInfoW>() as u32,
        major: 0,
        minor: 0,
        build: 0,
        platform_id: 0,
        csd_version: [0; 128],
    };
    // SAFETY: RtlGetVersion 是 ntdll 的稳定系统导出，传入有效且大小正确的结构体指针；
    // NT_SUCCESS(status) == status >= 0，仅在此后读取输出字段。
    let status = unsafe { RtlGetVersion(&mut info) };
    if status < 0 || info.major == 0 {
        return None;
    }
    Some(format!("{}.{}.{}", info.major, info.minor, info.build))
}

#[cfg(target_os = "linux")]
fn linux_os_version() -> Option<String> {
    let content = std::fs::read_to_string("/etc/os-release").ok()?;
    for line in content.lines() {
        if let Some(v) = line.strip_prefix("VERSION_ID=") {
            let v = v.trim().trim_matches('"').trim_matches('\'');
            if !v.is_empty() && v.len() <= 64 && v.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')) {
                return Some(v.to_owned());
            }
        }
    }
    None
}

/// 真实版本解析器适配：把 `crate::version` 的解析结果映射为启动器所需的最小数据。
/// 所有路径均由 version worker 的安全路径 API 生成（contained_join / safe_relative_path）。
pub fn resolve_launch_data(
    paths: &LauncherPaths,
    id: &str,
    ctx: &LaunchContext,
) -> Result<ResolvedLaunchData> {
    let vc = to_version_context(ctx);
    let resolved = resolve_version(paths, id, &vc)?;
    let classpath = crate::version::classpath_files(paths, &resolved, &vc)?;
    let natives_dir = version_natives_dir(paths, &resolved.id)?;
    let metadata_path = version_json_path(paths, &resolved.id)?;
    let legacy_assets = is_legacy_version(&resolved) || resolved.assets == "legacy";

    let mut logging_argument = None;
    let mut logging_file = None;
    if let Some(client) = &resolved.logging {
        if let Some(file_id) = client
            .file
            .id
            .as_deref()
            .or(client.file.path.as_deref())
            .filter(|s| !s.is_empty())
        {
            logging_argument = Some(client.argument.clone());
            logging_file = Some(log_config_path(paths, file_id)?);
        }
    }

    Ok(ResolvedLaunchData {
        id: resolved.id,
        jar_id: resolved.jar_id,
        main_class: resolved.main_class,
        release_type: resolved.release_type,
        java_major: resolved.java_major,
        asset_index_name: resolved.asset_index.id,
        legacy_assets,
        assets_id: Some(resolved.assets),
        logging_argument,
        logging_file,
        game_arguments: resolved.game_arguments,
        jvm_arguments: resolved.jvm_arguments,
        classpath,
        natives_dir,
        chain: resolved.chain.iter().map(|j| j.id.clone()).collect(),
        metadata_path: Some(metadata_path),
    })
}

/// 启动器需要的最小版本解析结果（由 root 的 version adapter 提供）。
/// 所有文件路径必须是明确且已校验过的绝对路径；本模块仍会二次校验 containment。
#[derive(Debug, Clone, Default)]
pub struct ResolvedLaunchData {
    /// 派生版本 ID（与已安装的 loader 版本一致）。
    pub id: String,
    /// 实际 client jar 所属版本 ID。
    pub jar_id: String,
    pub main_class: String,
    /// release | snapshot | old_alpha | old_beta | modified。
    pub release_type: String,
    /// 版本元数据要求的 Java 主版本（javaVersion.majorVersion）。
    pub java_major: Option<u32>,
    pub asset_index_name: String,
    /// 旧版 (assets == "legacy") 需要 virtual/legacy 资产目录。
    pub legacy_assets: bool,
    pub assets_id: Option<String>,
    /// 例如 `-Dlog4j.configurationFile=${path}`；可选。
    pub logging_argument: Option<String>,
    pub logging_file: Option<PathBuf>,
    /// 已按规则解析的 modern game arguments 或 legacy `minecraftArguments` 分词。
    pub game_arguments: Vec<String>,
    /// 已按规则解析的 jvm arguments（trusted，可含加载器 --add-opens/--module-path）。
    pub jvm_arguments: Vec<String>,
    /// 有序 classpath：第 1 项必须是 client jar，其余为 libraries，均由 adapter 明确给出。
    pub classpath: Vec<PathBuf>,
    /// 应为 `paths.versions_dir()/resolved.id/natives`。
    pub natives_dir: PathBuf,
    pub chain: Vec<String>,
    /// 派生版本 JSON 元数据路径（`version_json_path`），用于校验来源。
    pub metadata_path: Option<PathBuf>,
}

/// 版本解析 trait；可直接由符合签名的闭包实现（见 blanket impl）。
pub trait VersionResolver: Send + Sync {
    fn resolve(
        &self,
        paths: &LauncherPaths,
        version_id: &str,
        context: &LaunchContext,
    ) -> Result<ResolvedLaunchData>;
}

impl<F> VersionResolver for F
where
    F: Fn(&LauncherPaths, &str, &LaunchContext) -> Result<ResolvedLaunchData> + Send + Sync + 'static,
{
    fn resolve(
        &self,
        paths: &LauncherPaths,
        version_id: &str,
        context: &LaunchContext,
    ) -> Result<ResolvedLaunchData> {
        (self)(paths, version_id, context)
    }
}

/// 把 delegate fn `(&LauncherPaths, &str, &LaunchContext) -> Result<ResolvedLaunchData>`
/// 适配为 `Arc<dyn VersionResolver>`，供 root 接入真实 `startrail_core::version` API。
pub fn delegate_resolver<F>(f: F) -> Arc<dyn VersionResolver>
where
    F: Fn(&LauncherPaths, &str, &LaunchContext) -> Result<ResolvedLaunchData> + Send + Sync + 'static,
{
    Arc::new(f)
}

/// 启动器核心服务：状态共享、Send + Sync，互斥锁 poison 时恢复而非 panic。
pub struct LauncherService {
    java: Arc<dyn JavaProvider>,
    manifests: Arc<dyn ManifestProvider>,
    auth_refresh: Arc<dyn Fn(&Store) -> Result<StoredAuth> + Send + Sync>,
    resolver: Arc<dyn VersionResolver>,
    spawner: Arc<dyn ProcessSpawner>,
    state: Arc<Mutex<process::LaunchState>>,
}

impl LauncherService {
    pub fn new(
        java: Arc<dyn JavaProvider>,
        manifests: Arc<dyn ManifestProvider>,
        auth_refresh: Arc<dyn Fn(&Store) -> Result<StoredAuth> + Send + Sync>,
        resolver: Arc<dyn VersionResolver>,
    ) -> Self {
        Self::with_spawner(java, manifests, auth_refresh, resolver, Arc::new(RealSpawner))
    }

    /// 生产默认构造：使用真实 `resolve_launch_data` 适配 `crate::version` 与 `RealSpawner`。
    pub fn with_real_resolver(
        java: Arc<dyn JavaProvider>,
        manifests: Arc<dyn ManifestProvider>,
        auth_refresh: Arc<dyn Fn(&Store) -> Result<StoredAuth> + Send + Sync>,
    ) -> Self {
        Self::with_resolver_fn(java, manifests, auth_refresh, resolve_launch_data)
    }

    /// 直接使用 delegate fn 构造：可传 `resolve_launch_data`（真实）或 fake resolver（测试）。
    pub fn with_resolver_fn<F>(
        java: Arc<dyn JavaProvider>,
        manifests: Arc<dyn ManifestProvider>,
        auth_refresh: Arc<dyn Fn(&Store) -> Result<StoredAuth> + Send + Sync>,
        resolver: F,
    ) -> Self
    where
        F: Fn(&LauncherPaths, &str, &LaunchContext) -> Result<ResolvedLaunchData> + Send + Sync + 'static,
    {
        Self::with_spawner(
            java,
            manifests,
            auth_refresh,
            delegate_resolver(resolver),
            Arc::new(RealSpawner),
        )
    }

    /// 注入 fake spawner（仅测试用；生产通过 `new` 使用 `RealSpawner`）。
    pub fn with_spawner(
        java: Arc<dyn JavaProvider>,
        manifests: Arc<dyn ManifestProvider>,
        auth_refresh: Arc<dyn Fn(&Store) -> Result<StoredAuth> + Send + Sync>,
        resolver: Arc<dyn VersionResolver>,
        spawner: Arc<dyn ProcessSpawner>,
    ) -> Self {
        Self {
            java,
            manifests,
            auth_refresh,
            resolver,
            spawner,
            state: Arc::new(Mutex::new(process::LaunchState::default())),
        }
    }

    /// 按当前账号模式校验启动身份；Microsoft 分支保持原有合法验证链不变，
    /// Offline 分支绝不触发 `auth_refresh` 或任何微软/XSTS 请求。
    fn validate_identity(
        &self,
        store: &Store,
        auth_token: Option<&str>,
    ) -> Result<LaunchIdentity> {
        if store.settings().demo_mode {
            return Err(CoreError::Auth(
                "演示模式禁止启动，请先完成正版 Microsoft 登录或选择本地离线档案".into(),
            ));
        }
        let identity = LaunchIdentity::from_store(store)?;
        match identity {
            LaunchIdentity::Microsoft(_auth) => {
                // 始终调用统一正式 auth refresh（AccountService::ensure_valid_auth），
                // 调用方传入的 auth_token 绝不构成绕过或覆盖。
                let refreshed = (self.auth_refresh)(store)?;
                let current = store
                    .get_auth()
                    .ok_or_else(|| CoreError::Auth("未找到正式授权，请重新登录".into()))?;
                if current.access_token != refreshed.access_token || current.uuid != refreshed.uuid {
                    return Err(CoreError::Auth("正式授权刷新结果与存储不一致，已拒绝启动".into()));
                }
                if let Some(token) = auth_token {
                    if token != current.access_token {
                        return Err(CoreError::Auth("调用方令牌与正式授权不一致，禁止覆盖授权启动".into()));
                    }
                }
                if current.expires_at <= now_millis() {
                    return Err(CoreError::Auth("正版授权已过期，请重新登录".into()));
                }
                validate_stored_auth(&current)?;
                Ok(LaunchIdentity::Microsoft(current))
            }
            LaunchIdentity::Offline(profile) => {
                // 离线分支不接受任何调用方令牌，杜绝第三方 auth 注入或在线凭据混入。
                if auth_token.is_some() {
                    return Err(CoreError::Auth("离线档案启动不接受调用方认证令牌".into()));
                }
                Ok(LaunchIdentity::Offline(profile))
            }
        }
    }
}

impl LaunchProvider for LauncherService {
    fn launch(
        &self,
        store: &Store,
        instance: &Instance,
        auth_token: Option<&str>,
    ) -> Result<LaunchResult> {
        let instance_id = safe_instance_id(&instance.id)?;
        if self.is_running(&instance_id) {
            return Err(CoreError::Http("该实例已在运行中".into()));
        }
        let identity = self.validate_identity(store, auth_token)?;
        let secrets = identity.secrets();

        let derived_id = select_installed_version(self.manifests.as_ref(), instance)?;
        let (verified, issues) = self.manifests.verify_version(&derived_id)?;
        if !verified {
            let detail = redact_launch_text(&issues.join("；"), &secrets);
            return Err(CoreError::Path(format!("版本 {derived_id} 完整性校验失败: {detail}")));
        }

        let java_resolution = self.java.select_for_version(&derived_id, instance)?;
        let java_info = java_resolution
            .java
            .or_else(|| {
                let path = java_resolution.java_path.as_deref()?;
                self.java
                    .detect()
                    .ok()?
                    .into_iter()
                    .chain(self.java.managed_list().ok()?.into_iter())
                    .find(|j| j.path == path)
            })
            .ok_or_else(|| CoreError::Http("未找到已检测的有效 Java 运行时".into()))?;
        let (java_exe, java_arch, mut java_warnings) = validate_java_executable(&java_info, &java_resolution.major)?;
        let context = LaunchContext::for_java(&java_arch)?;
        let mut resolved = self.resolver.resolve(store.paths(), &derived_id, &context)?;
        if resolved.id != derived_id {
            return Err(CoreError::Path("版本解析结果与已安装派生 ID 不一致".into()));
        }
        if resolved.release_type.trim().is_empty() {
            resolved.release_type = "release".into();
        }
        java_warnings.extend(check_java_compatibility(&java_info, &resolved, &context)?);
        validate_resolved_files(store.paths(), &resolved)?;

        let mut warnings = java_warnings;
        let game_dir = resolve_game_dir(store.paths(), &instance_id, instance, &mut warnings)?;
        std::fs::create_dir_all(&game_dir)?;
        std::fs::create_dir_all(game_dir.join("mods"))?;

        let client_id = store.settings().microsoft_client_id;
        let client_id = if store.is_client_id_configured() { client_id.as_str() } else { "" };
        let built = command::build_launch_command(command::BuildInput {
            java_exe: &java_exe,
            resolved: &resolved,
            paths: store.paths(),
            game_dir: &game_dir,
            instance,
            identity: &identity,
            client_id,
            is_windows: context.os == "windows",
        })
        .map_err(|e| {
            CoreError::Path(redact_launch_text(&e.to_string(), &secrets))
        })?;
        if secrets.iter().any(|s| s.len() >= 6 && built.preview.contains(s.as_str())) {
            return Err(CoreError::Path("启动命令预览脱敏失败，已阻止启动".into()));
        }
        warnings.extend(built.warnings);

        let mut cmd = Command::new(&built.java_exe);
        cmd.args(&built.args);
        let mut st = process::lock(&self.state);
        if st.is_running(&instance_id) {
            return Err(CoreError::Http("该实例已在运行中".into()));
        }
        let mut handle = self.spawner.spawn(&mut cmd, &built.cwd).map_err(|e| {
            let reason = redact_launch_text(&e.to_string(), &secrets);
            st.append_log(
                &instance_id,
                "error",
                "launcher",
                &format!("无法启动 Java 进程：{reason}"),
                &secrets,
            );
            CoreError::Http("无法启动 Java 进程：请检查 Java 路径与权限".into())
        })?;
        let pid = handle.id();
        if pid == 0 {
            return Err(CoreError::Http("无法启动 Java 进程：未获得进程 PID".into()));
        }
        let stdout = handle.take_stdout();
        let stderr = handle.take_stderr();
        let record = Arc::new(process::ProcessRecord {
            instance_id: instance_id.clone(),
            pid,
            started_at: now_millis(),
            handle: Mutex::new(handle),
            secrets: secrets.clone(),
            finished: std::sync::atomic::AtomicBool::new(false),
            // stdout/stderr 两个 pump 线程（即使 reader 为 None 也会结束并递减）。
            streams_remaining: std::sync::atomic::AtomicUsize::new(2),
            streams_done: std::sync::atomic::AtomicBool::new(false),
            reaper_done: std::sync::atomic::AtomicBool::new(false),
            exit_code: std::sync::atomic::AtomicI32::new(-1),
        });
        st.running.insert(instance_id.clone(), Arc::clone(&record));
        for w in &warnings {
            st.append_log(&instance_id, "warn", "launcher", w, &secrets);
        }
        st.append_log(
            &instance_id,
            "info",
            "launcher",
            &format!("启动实例「{}」，版本 {derived_id}，Java {}", instance.name, java_exe.display()),
            &secrets,
        );
        st.append_log(
            &instance_id,
            "debug",
            "launcher",
            &format!("命令（已隐藏凭据）：{}", built.preview),
            &secrets,
        );
        drop(st);

        // pipe 在持锁期间已取出，避免 pump 与 spawn 竞态。
        let launched_at = record.started_at;
        process::attach_pumps_with_readers(record, Arc::clone(&self.state), stdout, stderr);
        // 游戏已实际启动；记录失败仅提示，不把已启动的进程误报为失败。
        if store.record_instance_launch(&instance_id, launched_at).is_err() {
            process::lock(&self.state).append_log(&instance_id, "warn", "launcher", "最近游玩记录未能保存", &secrets);
        }

        Ok(LaunchResult {
            ok: true,
            pid: Some(pid),
            reason: None,
            warning: if warnings.is_empty() { None } else { Some(warnings.join("；")) },
            command_preview: Some(built.preview),
        })
    }

    fn stop(&self, instance_id: &str) -> bool {
        let Ok(id) = safe_instance_id(instance_id) else {
            return false;
        };
        let record = process::lock(&self.state).running.get(&id).cloned();
        match record {
            Some(rec) => process::stop_record(&rec, &self.state),
            None => false,
        }
    }

    fn status(&self) -> Vec<RunningProcess> {
        process::lock(&self.state).status()
    }

    fn is_running(&self, instance_id: &str) -> bool {
        let Ok(id) = safe_instance_id(instance_id) else {
            return false;
        };
        process::lock(&self.state).is_running(&id)
    }

    fn logs(&self, instance_id: Option<&str>, limit: usize) -> Vec<LogEntry> {
        process::lock(&self.state).logs(instance_id, limit)
    }

    fn clear_logs(&self) {
        process::lock(&self.state).clear_logs();
    }
}

/// 统一日志/错误信息脱敏入口（复用 `http::redact_secrets`）。
pub fn redact_launch_text(text: &str, secrets: &[String]) -> String {
    command::redact_for_log(text, secrets)
}

fn auth_secrets(auth: &StoredAuth) -> Vec<String> {
    let mut v = vec![auth.access_token.clone(), auth.uuid.clone(), auth.uuid.replace('-', "")];
    if let Some(rt) = &auth.refresh_token {
        if rt.len() >= 6 {
            v.push(rt.clone());
        }
    }
    if let Some(xuid) = &auth.xuid {
        if xuid.len() >= 6 {
            v.push(xuid.clone());
        }
    }
    v
}

fn validate_stored_auth(auth: &StoredAuth) -> Result<()> {
    let token = &auth.access_token;
    if token.len() < 8
        || token.len() > 8192
        || token.bytes().any(|b| b < 0x20 || b == 0x7f)
        || token.to_ascii_lowercase().starts_with("your_")
        || token.to_ascii_lowercase().starts_with("offline")
        || token.to_ascii_lowercase().starts_with("demo")
    {
        return Err(CoreError::Auth("启动凭据无效，请重新登录".into()));
    }
    let name = auth.username.trim();
    if name.is_empty()
        || name.len() > 64
        || name.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return Err(CoreError::Auth("正版账户名无效".into()));
    }
    let uuid = auth.uuid.replace('-', "");
    if uuid.len() != 32 || !uuid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(CoreError::Auth("正版账户 UUID 无效".into()));
    }
    if let Some(xuid) = &auth.xuid {
        if !xuid.is_empty() && (xuid.len() > 32 || !xuid.bytes().all(|b| b.is_ascii_digit())) {
            return Err(CoreError::Auth("XUID 无效".into()));
        }
    }
    Ok(())
}

fn valid_version_component(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 96
        && raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
        && !matches!(raw, "." | "..")
        && !raw.ends_with(' ')
        && !raw.ends_with('.')
}

/// 严格匹配已安装的 loader 派生版本；缺少或歧义一律拒绝，绝不假装原版。
fn select_installed_version(manifests: &dyn ManifestProvider, instance: &Instance) -> Result<String> {
    let installed = manifests.list_installed()?;
    let base = instance.version_id.trim();
    if !valid_version_component(base) {
        return Err(CoreError::Path("实例版本 ID 非法".into()));
    }
    if instance.loader == LoaderType::Vanilla {
        let mut matched = BTreeSet::new();
        for v in &installed {
            if v.loader == LoaderType::Vanilla && v.id == base {
                matched.insert((v.id.clone(), v.loader_version.clone()));
            }
        }
        return match matched.len() {
            0 => Err(CoreError::Path(format!("原版版本 {base} 未安装"))),
            1 => Ok(base.to_owned()),
            _ => Err(CoreError::Path(format!("原版版本 {base} 存在多个歧义安装记录"))),
        };
    }

    let mut matched: BTreeSet<(String, Option<String>)> = BTreeSet::new();
    for v in &installed {
        if v.loader != instance.loader {
            continue;
        }
        if let Some(lv) = instance.loader_version.as_deref() {
            if !lv.is_empty() && v.loader_version.as_deref() != Some(lv) {
                continue;
            }
        }
        // 支持 instance.version_id 已是 derived ID，或为被继承的原版基础版本。
        if v.id == base || v.inherits_from.as_deref() == Some(base) {
            matched.insert((v.id.clone(), v.loader_version.clone()));
        }
    }
    // 若存在精确 derived ID 匹配，优先于按 inherits_from 匹配到的其他派生版本。
    let exact: BTreeSet<_> = matched.iter().filter(|(id, _)| id == base).cloned().collect();
    let candidates = if exact.is_empty() { matched } else { exact };
    match candidates.len() {
        0 => Err(CoreError::Path(format!(
            "未找到与实例匹配的已安装 {} 派生版本（基础版本 {base}），禁止回退原版启动",
            instance.loader.as_str()
        ))),
        1 => Ok(candidates.into_iter().next().unwrap().0),
        _ => Err(CoreError::Path(format!(
            "基础版本 {base} 匹配到多个 {} 派生版本，请明确 loader 版本",
            instance.loader.as_str()
        ))),
    }
}

fn java_os_token() -> Result<String> {
    // 与 version::normalize_os/rules_allow 使用完全相同的 token。
    let os = normalize_os(std::env::consts::OS);
    if matches!(os.as_str(), "windows" | "osx" | "linux") {
        Ok(os)
    } else {
        Err(CoreError::Http(format!("不支持的宿主系统: {}", std::env::consts::OS)))
    }
}

fn java_arch_token(arch: &str) -> Result<String> {
    // i386/i686 等 32 位 JVM 别名先规整为 x86，再复用 version worker 的归一化，
    // 保证最终 x86/x64/arm64 token 与规则匹配完全一致。
    let lowered = arch.to_ascii_lowercase();
    let alias = if ["i386", "i486", "i586", "i686"]
        .iter()
        .any(|p| lowered.contains(p))
    {
        "x86"
    } else {
        arch
    };
    let normalized = normalize_arch(alias);
    if matches!(normalized.as_str(), "x86" | "x64" | "arm64") {
        Ok(normalized)
    } else {
        Err(CoreError::Http("无法识别 Java 架构".into()))
    }
}

fn validate_java_executable(
    info: &JavaInfo,
    resolution_major: &u32,
) -> Result<(PathBuf, String, Vec<String>)> {
    if !info.valid {
        return Err(CoreError::Http("Java 运行时未通过有效性检测".into()));
    }
    if info.major == 0 {
        return Err(CoreError::Http("Java 运行时主版本未知".into()));
    }
    if *resolution_major != 0 && info.major != *resolution_major {
        return Err(CoreError::Http(
            "JavaProvider 返回的版本与 JavaInfo 主版本不一致".into(),
        ));
    }
    let raw = Path::new(&info.path);
    if raw.as_os_str().is_empty() || raw.as_os_str().len() > 1024 || !raw.is_absolute() {
        return Err(CoreError::Path("Java 路径必须是绝对路径".into()));
    }
    if info.path.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(CoreError::Path("Java 路径包含控制字符".into()));
    }
    let canonical = raw.canonicalize().map_err(|_| {
        CoreError::Path("Java 路径不存在或无法 canonicalize".into())
    })?;
    if !canonical.is_file() {
        return Err(CoreError::Path("Java 路径不是可执行文件".into()));
    }
    let name = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| CoreError::Path("Java 文件名非法".into()))?
        .to_ascii_lowercase();
    #[cfg(windows)]
    let allowed = matches!(name.as_str(), "java.exe" | "javaw.exe");
    #[cfg(not(windows))]
    let allowed = name == "java";
    if !allowed {
        return Err(CoreError::Path("Java 路径不是已检测的 java/javaw 可执行文件".into()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&canonical)?.permissions().mode();
        if mode & 0o111 == 0 {
            return Err(CoreError::Path("Java 文件缺少可执行权限".into()));
        }
    }
    let arch = java_arch_token(&info.architecture)?;
    let mut warnings = Vec::new();
    if arch == "x86" && std::env::consts::ARCH.contains("64") {
        warnings.push("当前使用 32 位 Java，建议匹配 64 位运行时".into());
    }
    Ok((canonical, arch, warnings))
}

fn check_java_compatibility(
    info: &JavaInfo,
    resolved: &ResolvedLaunchData,
    context: &LaunchContext,
) -> Result<Vec<String>> {
    let mut warnings = Vec::new();
    if let Some(required) = resolved.java_major {
        if required > 0 && info.major < required {
            return Err(CoreError::Http(format!(
                "Java 主版本不兼容：版本 {} 需要 Java {required}，当前为 Java {}",
                resolved.id, info.major
            )));
        }
    }
    if context.arch == "x86" && resolved.java_major.unwrap_or(0) >= 17 {
        return Err(CoreError::Http("该版本需要 64 位 Java 17+ 运行时".into()));
    }
    if context.os == "windows" && context.arch == "arm64" {
        warnings.push("Windows ARM64 上应使用与 Java 架构一致的原生库".into());
    }
    Ok(warnings)
}

fn canonical_inside(root: &Path, target: &Path) -> bool {
    let (Ok(r), Ok(t)) = (root.canonicalize(), target.canonicalize()) else {
        return false;
    };
    #[cfg(windows)]
    {
        let rb: Vec<String> = r.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect();
        let tb: Vec<String> = t.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect();
        tb.len() > rb.len() && tb[..rb.len()] == rb[..]
    }
    #[cfg(not(windows))]
    {
        t.starts_with(&r) && t != r
    }
}

fn validate_resolved_files(paths: &LauncherPaths, resolved: &ResolvedLaunchData) -> Result<()> {
    if !valid_version_component(&resolved.id) || !valid_version_component(&resolved.jar_id) {
        return Err(CoreError::Path("版本或 client jar ID 非法".into()));
    }
    let libraries = paths.libraries_dir();
    let versions = paths.versions_dir();
    if let Some(meta) = &resolved.metadata_path {
        if !meta.is_absolute() || !canonical_inside(&versions, meta) || !meta.is_file() {
            return Err(CoreError::Path("版本元数据路径非法或逃逸出 versions 目录".into()));
        }
    }
    if resolved.classpath.is_empty() {
        return Err(CoreError::Path("classpath 为空".into()));
    }
    let expected_client = versions
        .join(&resolved.jar_id)
        .join(format!("{}.jar", resolved.jar_id));
    let mut seen = HashSet::new();
    for (idx, file) in resolved.classpath.iter().enumerate() {
        if file.as_os_str().is_empty() || !file.is_absolute() {
            return Err(CoreError::Path("classpath 条目必须是绝对路径".into()));
        }
        let lexical_ok = starts_with_any(file, &libraries) || starts_with_any(file, &versions);
        if !lexical_ok {
            return Err(CoreError::Path(format!(
                "classpath 文件逃逸出 libraries/versions 目录: {}",
                file.display()
            )));
        }
        if !file.is_file() {
            return Err(CoreError::Path(format!("classpath 文件缺失: {}", file.display())));
        }
        if !canonical_inside(&libraries, file) && !canonical_inside(&versions, file) {
            return Err(CoreError::Path(format!(
                "classpath 符号链接逃逸出 libraries/versions 目录: {}",
                file.display()
            )));
        }
        let real = file.canonicalize()?;
        if idx == 0 {
            if !canonical_inside(&versions, file)
                || expected_client.canonicalize().ok() != Some(real.clone())
            {
                return Err(CoreError::Path("classpath 首项必须是当前 jar_id 的 client jar".into()));
            }
        }
        if !seen.insert(real) {
            return Err(CoreError::Path("classpath 存在重复条目".into()));
        }
    }

    let expected_natives = contained_join(&versions.join(&resolved.id), Path::new("natives"))?;
    let same = resolved.natives_dir == expected_natives
        || (resolved.natives_dir.canonicalize().ok() == expected_natives.canonicalize().ok()
            && expected_natives.canonicalize().is_ok());
    if !same || !canonical_inside(&versions, &expected_natives) || !expected_natives.is_dir() {
        return Err(CoreError::Path(format!(
            "natives 目录与版本 {} 不匹配或缺失",
            resolved.id
        )));
    }

    // 资产索引与资产根目录检查，兼容 legacy virtual assets 与 modern objects。
    let assets = paths.assets_dir();
    if !assets.is_dir() {
        return Err(CoreError::Path("assets 目录缺失".into()));
    }
    if !valid_version_component(&resolved.asset_index_name) {
        return Err(CoreError::Path("assets index 名称非法".into()));
    }
    let index = contained_join(&assets.join("indexes"), Path::new(&format!("{}.json", resolved.asset_index_name)))?;
    if !index.is_file() {
        return Err(CoreError::Path(format!("资产索引缺失: {}", index.display())));
    }
    if resolved.legacy_assets || resolved.assets_id.as_deref() == Some("legacy") {
        let virtual_dir = contained_join(&assets.join("virtual"), Path::new("legacy"))?;
        if !virtual_dir.is_dir() {
            return Err(CoreError::Path("legacy virtual assets 目录缺失".into()));
        }
    } else {
        let objects = contained_join(&assets, Path::new("objects"))?;
        if !objects.is_dir() {
            return Err(CoreError::Path("assets/objects 目录缺失".into()));
        }
    }

    if let Some(log_file) = &resolved.logging_file {
        if !log_file.is_absolute() || !canonical_inside(&assets, log_file) || !log_file.is_file() {
            return Err(CoreError::Path("logging 配置文件缺失或逃逸出 assets 目录".into()));
        }
    }
    Ok(())
}

fn starts_with_any(path: &Path, root: &Path) -> bool {
    path.components()
        .zip(root.components())
        .all(|(a, b)| a == b)
        && path.components().count() >= root.components().count()
}

/// 与 config/mod provider 保持一致的隔离/共享游戏目录。
/// 模式非法时按已存在的目录推断并给出明确 warning，不静默选择。
fn resolve_game_dir(
    paths: &LauncherPaths,
    instance_id: &str,
    instance: &Instance,
    warnings: &mut Vec<String>,
) -> Result<PathBuf> {
    let game_dir = match instance.game_dir_mode.as_str() {
        "isolated" => contained_join(&paths.instance_dir(instance_id)?, Path::new("game"))?,
        "shared" => paths.root().to_path_buf(),
        other => {
            let isolated = contained_join(&paths.instance_dir(instance_id)?, Path::new("game"))?;
            let shared_mods = paths.root().join("mods");
            if isolated.is_dir() && !shared_mods.is_dir() {
                warnings.push(format!("实例游戏目录模式 {other:?} 不明确，按已存在的隔离目录使用"));
                isolated
            } else if shared_mods.is_dir() && !isolated.is_dir() {
                warnings.push(format!("实例游戏目录模式 {other:?} 不明确，按已存在的共享目录使用"));
                paths.root().to_path_buf()
            } else {
                warnings.push(format!("实例游戏目录模式 {other:?} 不明确，默认使用隔离目录"));
                isolated
            }
        }
    };
    if game_dir != paths.root() && !canonical_inside(paths.root(), &game_dir) && game_dir.exists() {
        return Err(CoreError::Path("游戏目录逃逸出数据根目录".into()));
    }
    Ok(game_dir)
}
