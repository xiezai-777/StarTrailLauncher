//! Minecraft 原版与加载器安装服务：`ManifestProvider` + `LoaderProvider` 实现。
//!
//! 官方清单 TTL 缓存/离线回退、全链路 SHA-1/size 校验、Maven checksum sidecar、
//! 有界并发下载与进度/取消、原生库安全解压与原子暂存、安装后完整性校验与失败回滚、
//! 原子/加锁的已安装版本索引与依赖感知删除。

use crate::config::Store;
use crate::contracts::{JavaProvider, LoaderProvider, ManifestProvider};
use crate::error::{CoreError, Result};
use crate::hash::{digest_file, is_valid_hex_digest, HashAlgorithm};
use crate::http::{DownloadSpec, HttpClient, HttpPolicy, UrlParts};
use crate::loaders;
use crate::model::{InstalledVersion, LoaderListResult, LoaderType, TaskInfo, TaskKind, VersionManifest, VersionManifestEntry};
use crate::paths::{contained_join, safe_instance_id, safe_relative_path, LauncherPaths};
use crate::tasks::{now_millis, TaskContext, TaskManager};
use crate::version::{
    self, asset_index_path, asset_object_path, client_download_spec, collect_native_library_work,
    collect_regular_library_work, legacy_virtual_dir, log_config_path, merge_version_chain,
    native_extensions_for, resolve_version, version_json_path, version_natives_dir,
    DownloadDescriptor, LibrarySpec, VersionContext, VersionJson,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

pub use crate::version::{atomic_write, publish_version_json};

const MANIFEST_CACHE_FILE: &str = "version_manifest_v2.json";
const MANIFEST_TTL: Duration = Duration::from_secs(30 * 60);
const INSTALLED_INDEX_FILE: &str = "installed_versions.json";
const MAX_PROBLEMS: usize = 16;
const MAX_INDEX_OBJECTS: usize = 100_000;
const MAX_JSON_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SIDECAR_BYTES: u64 = 1024;
const NATIVE_MAX_ENTRIES: usize = 4096;
const NATIVE_MAX_TOTAL: u64 = 128 * 1024 * 1024;
const NATIVE_MAX_FILE: u64 = 64 * 1024 * 1024;
const MAX_INSTALLER_NAME: usize = 128;

/// 官方下载端点；测试可替换为本地 HTTP loopback，默认严格使用官方 TLS 主机。
#[derive(Debug, Clone)]
pub struct InstallEndpoints {
    pub manifest_url: String,
    pub fabric_meta: String,
    pub forge_maven: String,
    pub neoforge_maven: String,
    pub resources_prefix: String,
    pub official_hosts: Vec<String>,
}

impl Default for InstallEndpoints {
    fn default() -> Self {
        Self {
            manifest_url: crate::constants::MOJANG_MANIFEST_URL.into(),
            fabric_meta: crate::constants::FABRIC_META.into(),
            forge_maven: crate::constants::FORGE_MAVEN.into(),
            neoforge_maven: crate::constants::NEOFORGE_MAVEN.into(),
            resources_prefix: "https://resources.download.minecraft.net".into(),
            official_hosts: vec![
                "piston-meta.mojang.com".into(),
                "piston-data.mojang.com".into(),
                "launchermeta.mojang.com".into(),
                "libraries.minecraft.net".into(),
                "resources.download.minecraft.net".into(),
                "meta.fabricmc.net".into(),
                "maven.fabricmc.net".into(),
                "maven.minecraftforge.net".into(),
                "maven.neoforged.net".into(),
            ],
        }
    }
}

/// 仅允许官方 HTTPS 主机；本地 loopback（测试 fixture）允许明文 HTTP。
pub fn official_policy(url: &str, hosts: &[String]) -> Result<HttpPolicy> {
    let parts = UrlParts::parse(url)?;
    if parts.is_loopback() {
        return Ok(HttpPolicy::default());
    }
    if parts.scheme != "https" {
        return Err(CoreError::Http(format!("官方资源必须使用 HTTPS: {}", parts.host)));
    }
    if !hosts.iter().any(|h| h.eq_ignore_ascii_case(&parts.host)) {
        return Err(CoreError::Http(format!("目标主机不在官方白名单: {}", parts.host)));
    }
    Ok(HttpPolicy::strict_download(hosts.to_vec()))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct InstalledIndex {
    versions: Vec<InstalledVersion>,
}

fn read_installed_index(path: &Path) -> Result<Vec<InstalledVersion>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let bytes = std::fs::read(path)?;
    let value: serde_json::Value = serde_json::from_slice(&bytes)?;
    let raw = match value {
        serde_json::Value::Array(items) => items,
        serde_json::Value::Object(map) => map
            .get("versions")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default(),
        _ => return Err(CoreError::Json(serde_json::Error::io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "已安装索引格式非法",
        )))),
    };
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for item in raw {
        let Ok(v) = serde_json::from_value::<InstalledVersion>(item) else { continue };
        if safe_instance_id(&v.id).is_err() || v.id.len() > 96 {
            continue;
        }
        if v.loader_version.as_deref().map(|s| s.len() > 96).unwrap_or(false) {
            continue;
        }
        if !seen.insert(v.id.clone()) {
            continue;
        }
        out.push(v);
    }
    Ok(out)
}

/// 进程内锁 + 独占锁文件，保证已安装索引的原子读写。
struct InstalledIndexLock {
    _guard: std::sync::MutexGuard<'static, ()>,
    _file: std::fs::File,
    lock_path: PathBuf,
}

static INDEX_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn lock_installed_index(paths: &LauncherPaths) -> Result<InstalledIndexLock> {
    let guard = INDEX_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let lock_path = paths.root().join(".installed_versions.json.lock");
    let start = SystemTime::now();
    loop {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&lock_path) {
            Ok(f) => return Ok(InstalledIndexLock { _guard: guard, _file: f, lock_path }),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if start.elapsed().unwrap_or_default() > Duration::from_secs(10) {
                    return Err(CoreError::Io(e));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(CoreError::Io(e)),
        }
    }
}

impl Drop for InstalledIndexLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.lock_path);
    }
}

fn installed_index_path(paths: &LauncherPaths) -> PathBuf {
    paths.root().join(INSTALLED_INDEX_FILE)
}

fn list_installed_unlocked(paths: &LauncherPaths) -> Result<Vec<InstalledVersion>> {
    let mut entries = read_installed_index(&installed_index_path(paths))?;
    // 仅返回真实存在版本 JSON 的条目，避免虚假“已安装”状态。
    entries.retain(|v| version_json_path(paths, &v.id).map(|p| p.is_file()).unwrap_or(false));
    entries.sort_by(|a, b| b.installed_at.cmp(&a.installed_at));
    Ok(entries)
}

fn add_installed_entry(paths: &LauncherPaths, entry: InstalledVersion) -> Result<()> {
    let _lock = lock_installed_index(paths)?;
    let path = installed_index_path(paths);
    let mut entries = read_installed_index(&path)?;
    entries.retain(|v| v.id != entry.id);
    entries.push(entry);
    atomic_write(&path, &serde_json::to_vec_pretty(&InstalledIndex { versions: entries })?)?;
    Ok(())
}

/// 调用方必须已持有 `lock_installed_index`；INDEX_MUTEX 不可重入。
fn remove_installed_entry_unlocked(paths: &LauncherPaths, id: &str) -> Result<()> {
    let path = installed_index_path(paths);
    let mut entries = read_installed_index(&path)?;
    entries.retain(|v| v.id != id);
    atomic_write(&path, &serde_json::to_vec_pretty(&InstalledIndex { versions: entries })?)?;
    Ok(())
}

pub struct MinecraftService {
    store: Arc<Store>,
    tasks: Arc<TaskManager>,
    http: Arc<HttpClient>,
    java: Arc<dyn JavaProvider>,
    endpoints: InstallEndpoints,
    context: VersionContext,
}

impl MinecraftService {
    pub fn new(
        store: Arc<Store>,
        tasks: Arc<TaskManager>,
        http: Arc<HttpClient>,
        java: Arc<dyn JavaProvider>,
    ) -> Self {
        Self {
            store,
            tasks,
            http,
            java,
            endpoints: InstallEndpoints::default(),
            context: VersionContext::default(),
        }
    }

    /// 查询某个安装任务失败的精确原因。
    pub fn task_error(&self, task_id: &str) -> Option<String> {
        self.tasks.get(task_id).and_then(|t| t.error)
    }

    /// 仅用于离线 fixture / 自定义端点注入。
    pub fn with_endpoints(mut self, endpoints: InstallEndpoints) -> Self {
        self.endpoints = endpoints;
        self
    }

    pub fn with_context(mut self, context: VersionContext) -> Self {
        self.context = context;
        self
    }

    pub fn endpoints(&self) -> &InstallEndpoints {
        &self.endpoints
    }

    pub fn context(&self) -> &VersionContext {
        &self.context
    }

    fn paths(&self) -> &LauncherPaths {
        self.store.paths()
    }

    fn fetch_manifest_internal(&self, force: bool) -> Result<(VersionManifest, bool)> {
        let cache = self.paths().cache_dir().join(MANIFEST_CACHE_FILE);
        let cached = read_manifest_cache(&cache);
        let fresh_enough = cached.as_ref()
            .map(|(m, mtime)| valid_manifest(m) && age(*mtime) < MANIFEST_TTL)
            .unwrap_or(false);
        if !force && fresh_enough {
            return Ok((cached.unwrap().0, true));
        }
        let policy = official_policy(&self.endpoints.manifest_url, &self.endpoints.official_hosts)?;
        match self.http.get_json::<VersionManifest>(&self.endpoints.manifest_url, &policy) {
            Ok(manifest) if valid_manifest(&manifest) => {
                atomic_write(&cache, &serde_json::to_vec_pretty(&manifest)?)?;
                Ok((manifest, false))
            }
            Ok(_) => Err(CoreError::Http("官方版本清单格式异常".into())),
            Err(e) => {
                if let Some((m, _)) = cached.filter(|(m, _)| valid_manifest(m)) {
                    Ok((m, true))
                } else {
                    Err(e)
                }
            }
        }
    }

    fn ensure_manifest_entry(&self, version_id: &str) -> Result<Option<VersionManifestEntry>> {
        let cache = self.paths().cache_dir().join(MANIFEST_CACHE_FILE);
        let cached = read_manifest_cache(&cache);
        if let Some((m, mtime)) = &cached {
            if valid_manifest(m) {
                if let Some(hit) = m.versions.iter().find(|v| v.id == version_id) {
                    if age(*mtime) < MANIFEST_TTL {
                        return Ok(Some(hit.clone()));
                    }
                }
            }
        }
        // 缓存过旧或缺少新发布版本：强制刷新一次。
        if let Ok((manifest, _)) = self.fetch_manifest_internal(true) {
            return Ok(manifest.versions.into_iter().find(|v| v.id == version_id));
        }
        Ok(cached
            .map(|(m, _)| m.versions.into_iter().find(|v| v.id == version_id))
            .flatten())
    }

    fn install_vanilla_task(&self, version_id: &str) -> Result<TaskInfo> {
        let id = safe_instance_id(version_id)?;
        let service = Arc::new(Self {
            store: self.store.clone(),
            tasks: self.tasks.clone(),
            http: self.http.clone(),
            java: self.java.clone(),
            endpoints: self.endpoints.clone(),
            context: self.context.clone(),
        });
        let task_id = id.clone();
        Ok(self.tasks.create(
            TaskKind::Version,
            format!("安装原版 {id}"),
            Some(id),
            Arc::new(move |ctx| {
                service.install_version_impl(&task_id, &task_id, LoaderType::Vanilla, None, None, None, &ctx)
            }),
        ))
    }

    fn install_fabric_task(&self, mc_version: &str, loader_version: &str) -> Result<TaskInfo> {
        let mc = safe_instance_id(mc_version)?;
        let lv = safe_instance_id(loader_version)?;
        let derived = format!("fabric-{mc}-{lv}");
        let _ = safe_instance_id(&derived)?;
        let profile_url = loaders::fabric_profile_url(&self.endpoints, &mc, &lv);
        let _ = official_policy(&profile_url, &self.endpoints.official_hosts)?;
        let service = Arc::new(Self {
            store: self.store.clone(),
            tasks: self.tasks.clone(),
            http: self.http.clone(),
            java: self.java.clone(),
            endpoints: self.endpoints.clone(),
            context: self.context.clone(),
        });
        Ok(self.tasks.create(
            TaskKind::Version,
            format!("安装 Fabric {mc} / {lv}"),
            Some(derived.clone()),
            Arc::new(move |ctx| {
                service.install_version_impl(
                    &derived, &mc, LoaderType::Fabric, Some(lv.clone()), None, Some(profile_url.clone()), &ctx,
                )
            }),
        ))
    }

    fn install_forge_neoforge_task(
        &self,
        mc_version: &str,
        loader: LoaderType,
        loader_version: &str,
    ) -> Result<TaskInfo> {
        let mc = safe_instance_id(mc_version)?;
        let lv = safe_instance_id(loader_version)?;
        let installer_url = match loader {
            LoaderType::Forge => loaders::forge_installer_url(&self.endpoints, &mc, &lv),
            LoaderType::NeoForge => loaders::neoforge_installer_url(&self.endpoints, &lv),
            _ => return Err(CoreError::Unsupported("不支持的加载器".into())),
        };
        let _ = official_policy(&installer_url, &self.endpoints.official_hosts)?;
        let service = Arc::new(Self {
            store: self.store.clone(),
            tasks: self.tasks.clone(),
            http: self.http.clone(),
            java: self.java.clone(),
            endpoints: self.endpoints.clone(),
            context: self.context.clone(),
        });
        let task_target = match loader {
            LoaderType::Forge => format!("{mc}-forge-{lv}"),
            _ => format!("neoforge-{lv}"),
        };
        Ok(self.tasks.create(
            TaskKind::Installer,
            format!("安装 {} {mc} / {lv}", loader.as_str()),
            Some(task_target),
            Arc::new(move |ctx| {
                service.install_official_loader_impl(&mc, loader, &lv, &installer_url, &ctx)
            }),
        ))
    }

    fn install_official_loader_impl(
        &self,
        mc_version: &str,
        loader: LoaderType,
        loader_version: &str,
        installer_url: &str,
        ctx: &TaskContext,
    ) -> Result<()> {
        // 执行前先核对官方元数据中已发布的精确版本与安装器 URL，拒绝任何未发布版本。
        let candidates = loaders::discover_loaders(&self.http, &self.endpoints, mc_version)?;
        if !candidates.iter().any(|c| {
            c.option.loader == loader
                && c.option.version == loader_version
                && c.installer_url.as_deref() == Some(installer_url)
        }) {
            return Err(CoreError::Http(format!(
                "{} {loader_version} for Minecraft {mc_version} not found in official metadata（官方元数据中不存在该版本，拒绝执行未验证安装器）",
                loader.as_str()
            )));
        }
        // 旧版 Forge 不支持无人值守安装，提前拒绝，不下载任何文件。
        loaders::ensure_unattended_installer_supported(loader, mc_version)?;
        // 先确保基础原版文件完整，安装器只需处理加载器派生版本。
        self.install_version_impl(mc_version, mc_version, LoaderType::Vanilla, None, None, None, ctx)?;
        ctx.message("校验并运行官方安装器…");
        let generated = loaders::run_official_installer(
            &self.http,
            &self.endpoints,
            self.java.as_ref(),
            self.paths(),
            &ctx.cancel_flag(),
            loader,
            mc_version,
            loader_version,
            installer_url,
            &|msg| ctx.message(msg),
        )?;
        ctx.check_cancelled()?;
        // 官方安装器不会填充 versions/<generated>/natives；从已校验的原生库缓存发布派生版本原生目录。
        let rollback = InstallRollback::new(self.paths(), &generated);
        self.ensure_derived_natives(&generated, &ctx.cancel_flag(), &rollback)?;
        // 再次确认生成的版本 JSON 可解析且完整。
        let (ok, problems) = self.verify_version(&generated);
        if !ok {
            return Err(CoreError::Http(format!(
                "安装器生成的版本 {generated} 完整性校验失败：{}",
                problems.iter().take(3).cloned().collect::<Vec<_>>().join("；")
            )));
        }
        let json = version::read_version_json(self.paths(), &generated)?;
        let installed = InstalledVersion {
            id: generated,
            release_type: json.release_type.clone().unwrap_or_else(|| "release".into()),
            loader,
            loader_version: Some(loader_version.to_owned()),
            inherits_from: json.inherits_from.clone(),
            main_class: json.main_class.clone(),
            installed_at: now_millis(),
            source: loader.as_str().into(),
            jar_sha1: None,
            json_sha1: None,
        };
        add_installed_entry(self.paths(), installed)
    }

    /// 为官方安装器生成的派生版本发布原生库目录（使用基础版已校验的原生 JAR 缓存）。
    fn ensure_derived_natives(
        &self,
        generated: &str,
        cancel: &AtomicBool,
        rollback: &InstallRollback,
    ) -> Result<()> {
        let paths = self.paths();
        let resolved = resolve_version(paths, generated, &self.context)?;
        let natives_dir = version_natives_dir(paths, &resolved.id)?;
        for (lib, spec, jar) in collect_native_library_work(paths, &resolved, &self.context)? {
            if let Some(expected) = spec.sha1.as_deref() {
                let actual = digest_file(&jar, HashAlgorithm::Sha1)?;
                if !actual.eq_ignore_ascii_case(expected) {
                    return Err(CoreError::HashMismatch {
                        expected: expected.to_ascii_lowercase(),
                        actual,
                    });
                }
            }
            let plan = NativePlan {
                excludes: lib.extract.map(|e| e.exclude).unwrap_or_default(),
                extensions: native_extensions_for(&self.context.os),
                natives_dir: natives_dir.clone(),
            };
            publish_natives(&self.http, &self.endpoints, paths.root(), &jar, &plan, cancel, rollback)?;
        }
        Ok(())
    }

    /// 完整安装流程：构建下载计划 → 有界并发下载校验 → 安全解压原生库 →
    /// 原子发布版本 JSON → 完整性校验 → 登记已安装索引；失败全面回滚。
    fn install_version_impl(
        &self,
        target_id: &str,
        base_version: &str,
        loader: LoaderType,
        loader_version: Option<String>,
        profile_json: Option<VersionJson>,
        profile_url: Option<String>,
        ctx: &TaskContext,
    ) -> Result<()> {
        let paths = self.paths();
        let context = self.context.clone();
        let target = safe_instance_id(target_id)?;
        let base = safe_instance_id(base_version)?;
        let derived = target != base;
        let cancel = ctx.cancel_flag();
        let rollback = InstallRollback::new(paths, &target);
        let result = (|| -> Result<()> {
            ctx.message("获取官方版本清单…");
            let entry = match self.ensure_manifest_entry(&base) {
                Ok(e) => e,
                Err(_) if version_json_path(paths, &base).map(|p| p.is_file()).unwrap_or(false) => None,
                Err(e) => return Err(e),
            };

            // 1. 基础版本 JSON：SHA-1 与 size 校验；损坏时刷新，离线时使用已校验缓存。
            let (base_json, base_new) = self.ensure_base_json(&base, entry.as_ref(), &cancel, ctx)?;
            let mut overrides: BTreeMap<String, VersionJson> = BTreeMap::new();
            overrides.insert(base.clone(), base_json.clone());

            // 2. 派生版本 profile JSON（如 Fabric）。
            let mut derived_new = false;
            let derived_json = if derived {
                let existing = version_json_path(paths, &target)
                    .ok()
                    .filter(|p| p.is_file())
                    .and_then(|_| version::read_version_json(paths, &target).ok());
                let json = match existing {
                    Some(j) => j,
                    None => {
                        let mut j = match profile_json {
                            Some(p) => p,
                            None => match profile_url {
                                Some(url) => self.fetch_profile_json(&url, &cancel, ctx)?,
                                None => return Err(CoreError::Http(format!("缺少派生版本配置：{target}"))),
                            },
                        };
                        j.id = target.clone();
                        if j.inherits_from.is_none() {
                            j.inherits_from = Some(base.clone());
                        }
                        derived_new = true;
                        j
                    }
                };
                overrides.insert(target.clone(), json.clone());
                Some(json)
            } else {
                None
            };

            // 3. 构建并合并继承链（安装与启动共用 context）。
            let chain = build_chain_with_overrides(paths, &target, &overrides)?;
            let resolved = merge_version_chain(&chain, &target, &context)?;
            let mut items: Vec<WorkItem> = Vec::new();

            // 客户端 JAR
            if let Some(client) = client_download_spec(&resolved) {
                let jar_id = safe_instance_id(&resolved.jar_id)?;
                let dir = contained_join(&paths.versions_dir(), Path::new(&jar_id))?;
                let dest = contained_join(&dir, Path::new(&format!("{jar_id}.jar")))?;
                items.push(WorkItem {
                    url: client.url,
                    dest,
                    sha1: client.sha1,
                    size: client.size,
                    label: format!("客户端 {jar_id}.jar"),
                    max_bytes: crate::constants::DEFAULT_MAX_DOWNLOAD_BYTES,
                    native: None,
                });
            }

            // 资源索引（先行下载以解析对象列表）
            let index_dest = asset_index_path(paths, &resolved.asset_index.id)?;
            items.push(WorkItem {
                url: resolved.asset_index.url.clone(),
                dest: index_dest.clone(),
                sha1: resolved.asset_index.sha1.clone(),
                size: resolved.asset_index.size,
                label: format!("资源索引 {}", resolved.asset_index.id),
                max_bytes: 64 * 1024 * 1024,
                native: None,
            });

            // 普通依赖 + 原生 classifier（目标路径严格分离）
            for (lib, spec, dest) in collect_regular_library_work(paths, &resolved, &context)? {
                items.push(WorkItem {
                    url: spec.url,
                    dest,
                    sha1: spec.sha1,
                    size: spec.size,
                    label: format!("依赖 {}", lib.name),
                    max_bytes: 256 * 1024 * 1024,
                    native: None,
                });
            }
            let natives_dir = version_natives_dir(paths, &target)?;
            for (lib, spec, dest) in collect_native_library_work(paths, &resolved, &context)? {
                items.push(WorkItem {
                    url: spec.url,
                    dest,
                    sha1: spec.sha1,
                    size: spec.size,
                    label: format!("原生库 {}", lib.name),
                    max_bytes: 256 * 1024 * 1024,
                    native: Some(NativePlan {
                        excludes: lib.extract.map(|e| e.exclude).unwrap_or_default(),
                        extensions: native_extensions_for(&context.os),
                        natives_dir: natives_dir.clone(),
                    }),
                });
            }

            // 日志配置
            if let Some(logging) = &resolved.logging {
                if !logging.file.id.as_deref().unwrap_or("").is_empty() {
                    let file_id = logging.file.id.as_deref().unwrap_or("");
                    let dest = log_config_path(paths, file_id)?;
                    items.push(WorkItem {
                        url: logging.file.url.clone(),
                        dest,
                        sha1: logging.file.sha1.clone(),
                        size: logging.file.size,
                        label: format!("日志配置 {file_id}"),
                        max_bytes: 16 * 1024 * 1024,
                        native: None,
                    });
                }
            }

            let total_bytes: u64 = items.iter().filter_map(|i| i.size).sum();
            let progress = Arc::new(AtomicU64::new(0));
            let emit = |done: u64, total: u64| ctx.progress(done, total);

            // 首批：仅下载资源索引，随后展开 asset objects。
            ctx.message("校验资源索引…");
            let index_item = items.remove(items.iter().position(|i| i.dest == index_dest)
                .ok_or_else(|| CoreError::Http("缺少资源索引下载项".into()))?);
            self.run_pool(
                &[index_item],
                1,
                &rollback,
                &cancel,
                &progress,
                total_bytes,
                &emit,
            )?;
            let index_bytes = std::fs::read(&index_dest)?;
            let index: AssetIndexFile = serde_json::from_slice(&index_bytes)?;
            let mut asset_dests = BTreeSet::new();
            for (key, obj) in index.objects.iter().take(MAX_INDEX_OBJECTS) {
                if !is_valid_hex_digest(HashAlgorithm::Sha1, &obj.hash) {
                    return Err(CoreError::Path(format!("资源 {} 哈希非法", key)));
                }
                let dest = asset_object_path(paths, &obj.hash)?;
                if !asset_dests.insert(dest.clone()) {
                    continue;
                }
                let url = format!("{}/{}/{}", self.endpoints.resources_prefix.trim_end_matches('/'), &obj.hash[..2], obj.hash);
                items.push(WorkItem {
                    url,
                    dest,
                    sha1: Some(obj.hash.clone()),
                    size: Some(obj.size),
                    label: format!("资源 {key}"),
                    max_bytes: 256 * 1024 * 1024,
                    native: None,
                });
            }

            ctx.message("下载并校验游戏文件…");
            let concurrency = self.store.settings().download_concurrency.clamp(1, 8) as usize;
            self.run_pool(&items, concurrency, &rollback, &cancel, &progress, total_bytes, &emit)?;
            ctx.check_cancelled()?;

            // 旧版 virtual/legacy 资源映射（${game_assets}）。
            if resolved.assets == "legacy" || resolved.game_arguments.iter().any(|a| a.contains("${game_assets}")) {
                let virtual_dir = legacy_virtual_dir(paths)?;
                for (key, obj) in &index.objects {
                    let rel = safe_relative_path(key)?;
                    let src = asset_object_path(paths, &obj.hash)?;
                    let dst = contained_join(&virtual_dir, &rel)?;
                    if dst.is_file() && digest_file(&dst, HashAlgorithm::Sha1).ok().as_deref() == Some(obj.hash.as_str()) {
                        continue;
                    }
                    std::fs::create_dir_all(dst.parent().ok_or_else(|| CoreError::Path("虚拟资源路径非法".into()))?)?;
                    atomic_write(&dst, &std::fs::read(&src)?)?;
                    rollback.track_file(&dst);
                }
            }

            // 4. 完整下载校验后才原子发布版本 JSON。
            if base_new {
                publish_version_json(paths, &base_json)?;
                rollback.track_file(&version_json_path(paths, &base)?);
            }
            if let Some(json) = &derived_json {
                if derived_new {
                    publish_version_json(paths, json)?;
                    rollback.track_file(&version_json_path(paths, &target)?);
                }
            }
            ctx.check_cancelled()?;

            // 5. 继承链与完整性校验，失败则回滚。
            let chain_check = resolve_version(paths, &target, &context)?;
            if chain_check.main_class != resolved.main_class || chain_check.jar_id != resolved.jar_id {
                return Err(CoreError::Http(format!("版本 {target} 继承链校验不一致")));
            }
            let (ok, problems) = self.verify_version(&target);
            if !ok {
                return Err(CoreError::Http(format!(
                    "版本 {target} 完整性校验失败：{}",
                    problems.iter().take(3).cloned().collect::<Vec<_>>().join("；")
                )));
            }

            let client_jar = contained_join(&paths.versions_dir(), Path::new(&resolved.jar_id))
                .ok()
                .and_then(|dir| contained_join(&dir, Path::new(&format!("{}.jar", resolved.jar_id))).ok())
                .filter(|p| p.is_file());
            let installed = InstalledVersion {
                id: target.clone(),
                release_type: resolved.release_type,
                loader,
                loader_version,
                inherits_from: derived_json.as_ref().and_then(|j| j.inherits_from.clone())
                    .or_else(|| base_json.inherits_from.clone()),
                main_class: Some(resolved.main_class),
                installed_at: now_millis(),
                source: match loader {
                    LoaderType::Vanilla => "mojang",
                    LoaderType::Fabric => "fabric",
                    LoaderType::Forge => "forge",
                    LoaderType::NeoForge => "neoforge",
                }.into(),
                jar_sha1: client_jar.and_then(|p| digest_file(&p, HashAlgorithm::Sha1).ok()),
                json_sha1: if derived { None } else { entry.as_ref().and_then(|e| e.sha1.clone()) },
            };
            ctx.check_cancelled()?;
            add_installed_entry(paths, installed)?;
            ctx.progress(total_bytes.max(1), total_bytes.max(1));
            ctx.message(format!("已安装 {target}"));
            Ok(())
        })();
        if result.is_err() || cancel.load(Ordering::Relaxed) {
            rollback.rollback();
        }
        result
    }

    fn ensure_base_json(
        &self,
        base: &str,
        entry: Option<&VersionManifestEntry>,
        cancel: &AtomicBool,
        ctx: &TaskContext,
    ) -> Result<(VersionJson, bool)> {
        let paths = self.paths();
        let path = version_json_path(paths, base)?;
        if path.is_file() {
            if let Some(expected) = entry.and_then(|e| e.sha1.as_deref()) {
                let actual = digest_file(&path, HashAlgorithm::Sha1)?;
                if !actual.eq_ignore_ascii_case(expected) {
                    // 缓存 JSON 与官方清单校验和不符：重新下载原始文件后替换。
                    let raw = self.download_raw_version_json(base, entry.unwrap(), cancel, ctx)?;
                    publish_version_json(paths, &raw)?;
                    return Ok((raw, false));
                }
            }
            return Ok((version::read_version_json(paths, base)?, false));
        }
        let Some(entry) = entry else {
            return Err(CoreError::Http(format!("官方清单中不存在版本 {base}，且本地无可用配置")));
        };
        let json = if entry.sha1.is_some() {
            self.download_raw_version_json(base, entry, cancel, ctx)?
        } else {
            let policy = official_policy(&entry.url, &self.endpoints.official_hosts)?;
            let value: serde_json::Value = self.http.get_json(&entry.url, &policy)?;
            let mut json: VersionJson = serde_json::from_value(value)?;
            if json.id.is_empty() { json.id = base.to_owned(); }
            json
        };
        if json.main_class.is_none() {
            return Err(CoreError::Http(format!("{base} 版本配置格式异常（缺少 mainClass）")));
        }
        Ok((json, true))
    }

    fn download_raw_version_json(
        &self,
        base: &str,
        entry: &VersionManifestEntry,
        cancel: &AtomicBool,
        ctx: &TaskContext,
    ) -> Result<VersionJson> {
        let policy = official_policy(&entry.url, &self.endpoints.official_hosts)?;
        let dest = contained_join(&self.paths().cache_dir(), Path::new("version-json"))?
            .join(format!("{base}.json"));
        let spec = DownloadSpec {
            url: entry.url.clone(),
            dest,
            policy,
            algorithm: HashAlgorithm::Sha1,
            expected_hash: entry.sha1.clone(),
            expected_size: None,
            max_bytes: MAX_JSON_FILE_BYTES,
            retries: 2,
            allowed_dest_root: Some(self.paths().root().to_path_buf()),
        };
        ctx.message(format!("下载 {base} 版本配置…"));
        self.http.download_to(&spec, cancel, |_, _| {})?;
        let bytes = std::fs::read(&spec.dest)?;
        let mut json = version::parse_version_json(&bytes)?;
        if json.id.is_empty() { json.id = base.to_owned(); }
        if json.main_class.is_none() {
            return Err(CoreError::Http(format!("{base} 版本配置格式异常（缺少 mainClass）")));
        }
        Ok(json)
    }

    fn fetch_profile_json(&self, url: &str, cancel: &AtomicBool, ctx: &TaskContext) -> Result<VersionJson> {
        let policy = official_policy(url, &self.endpoints.official_hosts)?;
        let file_name = UrlParts::parse(url)?
            .path_and_query
            .rsplit('/')
            .next()
            .unwrap_or("profile.json")
            .to_owned();
        let safe = safe_relative_path(&file_name)?;
        let dest = contained_join(&self.paths().cache_dir(), Path::new("profiles"))?
            .join(safe);
        ctx.message("下载加载器 profile…");
        let spec = DownloadSpec {
            url: url.to_owned(),
            dest,
            policy,
            algorithm: HashAlgorithm::Sha1,
            expected_hash: None,
            expected_size: None,
            max_bytes: MAX_JSON_FILE_BYTES,
            retries: 2,
            allowed_dest_root: Some(self.paths().root().to_path_buf()),
        };
        self.http.download_to(&spec, cancel, |_, _| {})?;
        let json = version::parse_version_json(&std::fs::read(&spec.dest)?)?;
        if json.main_class.is_none() {
            return Err(CoreError::Http("加载器 profile 缺少 mainClass".into()));
        }
        Ok(json)
    }

    fn run_pool(
        &self,
        items: &[WorkItem],
        concurrency: usize,
        rollback: &InstallRollback,
        cancel: &AtomicBool,
        progress: &AtomicU64,
        total_bytes: u64,
        on_progress: &(dyn Fn(u64, u64) + Sync),
    ) -> Result<()> {
        if items.is_empty() {
            on_progress(progress.load(Ordering::Relaxed), total_bytes);
            return Ok(());
        }
        let states: Vec<PoolItem> = items.iter().map(|it| PoolItem { item: it.clone(), reported: AtomicU64::new(0) }).collect();
        let next = AtomicUsize::new(0);
        let abort = AtomicBool::new(false);
        let first_error: Mutex<Option<CoreError>> = Mutex::new(None);
        let workers = concurrency.min(states.len()).max(1);
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..workers {
                let states = &states;
                let next = &next;
                let abort = &abort;
                let cancel = cancel;
                let first_error = &first_error;
                let progress = progress;
                let rollback = rollback;
                let total_bytes = total_bytes;
                let on_progress = on_progress;
                let http = self.http.as_ref();
                let endpoints = &self.endpoints;
                let root = self.paths().root();
                handles.push(scope.spawn(move || {
                    loop {
                        if abort.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        let idx = next.fetch_add(1, Ordering::Relaxed);
                        if idx >= states.len() {
                            return;
                        }
                        let state = &states[idx];
                        match download_one(state, http, endpoints, root, cancel, &abort, progress, total_bytes, on_progress) {
                            Ok(outcome) => {
                                if !outcome.from_cache {
                                    rollback.track_file(&state.item.dest);
                                }
                                if let Some(plan) = &state.item.native {
                                    if let Err(e) = publish_natives(http, endpoints, root, &state.item.dest, plan, cancel, rollback) {
                                        if !abort.swap(true, Ordering::Relaxed) {
                                            *first_error.lock().unwrap() = Some(e);
                                        }
                                        return;
                                    }
                                }
                            }
                            Err(CoreError::Cancelled) => {
                                abort.store(true, Ordering::Relaxed);
                                return;
                            }
                            Err(e) => {
                                if !abort.swap(true, Ordering::Relaxed) {
                                    *first_error.lock().unwrap() = Some(e);
                                }
                                return;
                            }
                        }
                    }
                }));
            }
            for h in handles {
                let _ = h.join();
            }
        });
        if cancel.load(Ordering::Relaxed) {
            return Err(CoreError::Cancelled);
        }
        if let Some(e) = first_error.lock().unwrap().take() {
            return Err(e);
        }
        Ok(())
    }

    /// 完整校验版本链、客户端 JAR、资源索引/对象、依赖、原生库与日志配置。
    pub fn verify_version(&self, version_id: &str) -> (bool, Vec<String>) {
        let mut problems = Vec::new();
        let ctx = self.context.clone();
        let paths = self.paths();
        let resolved = match resolve_version(paths, version_id, &ctx) {
            Ok(r) => r,
            Err(e) => {
                problems.push(e.to_string());
                return (false, problems);
            }
        };
        let check = |dest: &Path, spec: &DownloadDescriptor, label: &str, problems: &mut Vec<String>| {
            match std::fs::symlink_metadata(dest) {
                Err(_) => problems.push(format!("缺少{label}：{}", dest.file_name().unwrap_or_default().to_string_lossy())),
                Ok(meta) if !meta.file_type().is_file() => problems.push(format!("{label}不是普通文件")),
                Ok(meta) => {
                    if let Some(expected) = spec.size {
                        if meta.len() != expected {
                            problems.push(format!("{label}大小不符"));
                            return;
                        }
                    }
                    if let Some(expected) = spec.sha1.as_deref() {
                        if !is_valid_hex_digest(HashAlgorithm::Sha1, expected) {
                            problems.push(format!("{label}期望 SHA-1 格式非法"));
                        } else if let Ok(actual) = digest_file(dest, HashAlgorithm::Sha1) {
                            if !actual.eq_ignore_ascii_case(expected) {
                                problems.push(format!("{label} SHA-1 不匹配"));
                            }
                        } else {
                            problems.push(format!("{label}无法读取"));
                        }
                    } else if problems.len() < MAX_PROBLEMS {
                        // Maven 回退依赖 sidecar 校验值缓存
                        let sidecar = PathsWithSidecar::sidecar_path(paths, dest);
                        if let Ok(expected) = std::fs::read_to_string(&sidecar) {
                            let expected = expected.trim();
                            if is_valid_hex_digest(HashAlgorithm::Sha1, expected) {
                                if let Ok(actual) = digest_file(dest, HashAlgorithm::Sha1) {
                                    if !actual.eq_ignore_ascii_case(expected) {
                                        problems.push(format!("{label} SHA-1 不匹配"));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        };

        // 客户端 JAR
        if let Some(client) = client_download_spec(&resolved) {
            if let Ok(jar_dir) = contained_join(&paths.versions_dir(), Path::new(&resolved.jar_id)) {
                let jar = jar_dir.join(format!("{}.jar", resolved.jar_id));
                check(&jar, &client, "客户端 JAR", &mut problems);
            }
        } else {
            problems.push("版本配置缺少客户端 JAR 描述符".into());
        }

        // 资源索引与对象
        let idx_dest = match asset_index_path(paths, &resolved.asset_index.id) {
            Ok(p) => p,
            Err(e) => { problems.push(e.to_string()); return (false, problems); }
        };
        check(&idx_dest, &DownloadDescriptor { url: resolved.asset_index.url.clone(), sha1: resolved.asset_index.sha1.clone(), size: resolved.asset_index.size, ..Default::default() }, "资源索引", &mut problems);
        let mut index_objects: BTreeMap<String, AssetObject> = BTreeMap::new();
        if let Ok(bytes) = std::fs::read(&idx_dest) {
            match serde_json::from_slice::<AssetIndexFile>(&bytes) {
                Ok(idx) => index_objects = idx.objects,
                Err(e) => problems.push(format!("资源索引解析失败：{e}")),
            }
        }
        for (key, obj) in index_objects.iter().take(MAX_INDEX_OBJECTS) {
            if problems.len() >= MAX_PROBLEMS { break; }
            let spec = DownloadDescriptor {
                url: String::new(),
                sha1: Some(obj.hash.clone()),
                size: Some(obj.size),
                ..Default::default()
            };
            if let Ok(p) = asset_object_path(paths, &obj.hash) {
                check(&p, &spec, &format!("资源对象 {key}"), &mut problems);
            } else {
                problems.push(format!("资源对象 {key} 哈希非法"));
            }
        }

        // 日志配置
        if let Some(logging) = &resolved.logging {
            let id = logging.file.id.as_deref().unwrap_or("");
            match log_config_path(paths, id) {
                Ok(p) => check(&p, &logging.file, &format!("日志配置 {id}"), &mut problems),
                Err(e) => problems.push(e.to_string()),
            }
        }

        // 普通依赖与原生库
        match collect_regular_library_work(paths, &resolved, &ctx) {
            Ok(items) => for (lib, spec, dest) in items {
                if problems.len() >= MAX_PROBLEMS { break; }
                check(&dest, &spec, &format!("依赖 {}", lib.name), &mut problems);
            },
            Err(e) => problems.push(e.to_string()),
        }
        let natives_dir = match version_natives_dir(paths, &resolved.id) {
            Ok(p) => p,
            Err(e) => { problems.push(e.to_string()); return (false, problems); }
        };
        match collect_native_library_work(paths, &resolved, &ctx) {
            Ok(items) => for (lib, spec, dest) in items {
                if problems.len() >= MAX_PROBLEMS { break; }
                check(&dest, &spec, &format!("原生库 {}", lib.name), &mut problems);
                // 核对已提取的原生二进制是否存在
                let expected = list_native_extract_names(paths, &spec, &lib, &ctx);
                match expected {
                    Ok(names) if names.is_empty() => {}
                    Ok(names) => {
                        let mut missing = Vec::new();
                        for name in names {
                            match contained_join(&natives_dir, Path::new(&name)) {
                                Ok(p) if p.is_file() => {}
                                _ => missing.push(name),
                            }
                        }
                        if !missing.is_empty() {
                            problems.push(format!("缺少已提取原生库 {}：{}", lib.name, missing.join(", ")));
                        }
                    }
                    Err(e) => problems.push(e.to_string()),
                }
            },
            Err(e) => problems.push(e.to_string()),
        }

        // 旧版虚拟资源目录
        if resolved.assets == "legacy" || resolved.game_arguments.iter().any(|a| a.contains("${game_assets}")) {
            if let Ok(virtual_dir) = legacy_virtual_dir(paths) {
                for (key, obj) in index_objects.iter().take(MAX_INDEX_OBJECTS) {
                    if problems.len() >= MAX_PROBLEMS { break; }
                    if let Ok(rel) = safe_relative_path(key) {
                        if let Ok(dst) = contained_join(&virtual_dir, &rel) {
                            if !dst.is_file() {
                                problems.push(format!("缺少虚拟资源：{key}"));
                            } else if let Ok(actual) = digest_file(&dst, HashAlgorithm::Sha1) {
                                if !actual.eq_ignore_ascii_case(&obj.hash) {
                                    problems.push(format!("虚拟资源 SHA-1 不匹配：{key}"));
                                }
                            }
                        }
                    }
                }
            }
        }
        (problems.is_empty(), problems)
    }
}

impl ManifestProvider for MinecraftService {
    fn fetch_manifest(&self, force: bool) -> Result<VersionManifest> {
        Ok(self.fetch_manifest_internal(force)?.0)
    }

    fn list_installed(&self) -> Result<Vec<InstalledVersion>> {
        let _lock = lock_installed_index(self.paths())?;
        list_installed_unlocked(self.paths())
    }

    fn install_version(&self, version_id: &str, loader: LoaderType, loader_version: Option<String>) -> Result<TaskInfo> {
        let id = safe_instance_id(version_id)?;
        match loader {
            LoaderType::Vanilla => self.install_vanilla_task(&id),
            LoaderType::Fabric => {
                let lv = safe_instance_id(&loader_version.ok_or_else(|| CoreError::Http("安装 Fabric 需要指定加载器版本".into()))?)?;
                self.install_fabric_task(&id, &lv)
            }
            LoaderType::Forge | LoaderType::NeoForge => {
                let lv = safe_instance_id(&loader_version.ok_or_else(|| CoreError::Http("安装 Forge/NeoForge 需要指定加载器版本".into()))?)?;
                self.install_forge_neoforge_task(&id, loader, &lv)
            }
        }
    }

    fn verify_version(&self, version_id: &str) -> Result<(bool, Vec<String>)> {
        let _ = safe_instance_id(version_id)?;
        Ok(MinecraftService::verify_version(self, version_id))
    }

    fn delete_version(&self, version_id: &str) -> Result<()> {
        let id = safe_instance_id(version_id)?;
        let paths = self.paths();
        let _lock = lock_installed_index(paths)?;
        let installed = list_installed_unlocked(paths)?;
        if !installed.iter().any(|v| v.id == id) {
            return Err(CoreError::Http(format!("版本 {id} 未安装")));
        }
        // 存在子版本（已安装索引或磁盘上的继承 JSON）时禁止删除。
        let child_in_index = installed.iter().any(|v| v.inherits_from.as_deref() == Some(id.as_str()));
        let child_on_disk = std::fs::read_dir(&paths.versions_dir())
            .map(|entries| {
                entries.filter_map(|e| e.ok()).any(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    version_json_path(paths, &name)
                        .ok()
                        .and_then(|p| std::fs::read(p).ok())
                        .and_then(|b| serde_json::from_slice::<VersionJson>(&b).ok())
                        .map(|j| j.inherits_from.as_deref() == Some(id.as_str()))
                        .unwrap_or(false)
                })
            })
            .unwrap_or(false);
        if child_in_index || child_on_disk {
            return Err(CoreError::Http(format!("版本 {id} 仍被派生版本继承，无法删除")));
        }
        // 被任何实例引用时禁止删除。
        for inst in self.store.list_instances()? {
            if inst.version_id == id || inst.loader_version.as_deref() == Some(id.as_str()) {
                return Err(CoreError::Http(format!("版本 {id} 正被实例 {} 使用，无法删除", inst.id)));
            }
        }
        let dir = contained_join(&paths.versions_dir(), Path::new(&id))?;
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        remove_installed_entry_unlocked(paths, &id)
    }
}

impl LoaderProvider for MinecraftService {
    fn list_loaders(&self, version_id: &str) -> Result<LoaderListResult> {
        let candidates = loaders::discover_loaders(&self.http, &self.endpoints, version_id)?;
        let mut result = LoaderListResult::default();
        for c in candidates {
            match c.option.loader {
                LoaderType::Fabric => result.fabric.push(c.option),
                LoaderType::Forge => result.forge.push(c.option),
                LoaderType::NeoForge => result.neoforge.push(c.option),
                LoaderType::Vanilla => {}
            }
        }
        Ok(result)
    }

    fn install_loader(&self, version_id: &str, loader: LoaderType, loader_version: &str) -> Result<TaskInfo> {
        let mc = safe_instance_id(version_id)?;
        let lv = safe_instance_id(loader_version)?;
        match loader {
            LoaderType::Vanilla => Err(CoreError::Unsupported("加载器安装不支持 vanilla".into())),
            LoaderType::Fabric => self.install_fabric_task(&mc, &lv),
            LoaderType::Forge | LoaderType::NeoForge => self.install_forge_neoforge_task(&mc, loader, &lv),
        }
    }
}

// ---- 内部数据结构与下载/解压辅助 ----

#[derive(Debug, Clone, Deserialize)]
struct AssetIndexFile {
    #[serde(default)]
    objects: BTreeMap<String, AssetObject>,
}

#[derive(Debug, Clone, Deserialize)]
struct AssetObject {
    hash: String,
    size: u64,
}

#[derive(Debug, Clone, Default)]
struct NativePlan {
    excludes: Vec<String>,
    extensions: Vec<String>,
    natives_dir: PathBuf,
}

#[derive(Debug, Clone)]
struct WorkItem {
    url: String,
    dest: PathBuf,
    sha1: Option<String>,
    size: Option<u64>,
    label: String,
    max_bytes: u64,
    native: Option<NativePlan>,
}

struct PoolItem {
    item: WorkItem,
    reported: AtomicU64,
}

struct PathsWithSidecar;

impl PathsWithSidecar {
    fn sidecar_path(paths: &LauncherPaths, dest: &Path) -> PathBuf {
        let rel = dest.strip_prefix(paths.root()).unwrap_or(dest);
        let mut p = paths.cache_dir().join("checksums");
        for comp in rel.components() {
            p.push(comp.as_os_str());
        }
        let name = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "x".into());
        p.set_file_name(format!("{name}.sha1"));
        p
    }
}

struct InstallRollback {
    files: Mutex<Vec<PathBuf>>,
    natives_dir: PathBuf,
    natives_created: AtomicBool,
    natives_backup: Mutex<Option<PathBuf>>,
    seq: u64,
}

impl InstallRollback {
    fn new(paths: &LauncherPaths, target: &str) -> Self {
        let natives_dir = version_natives_dir(paths, target).unwrap_or_else(|_| paths.temp_dir().join("natives-unknown"));
        Self {
            files: Mutex::new(Vec::new()),
            natives_dir,
            natives_created: AtomicBool::new(false),
            natives_backup: Mutex::new(None),
            seq: now_millis() ^ (std::process::id() as u64),
        }
    }

    fn track_file(&self, path: &Path) {
        self.files.lock().unwrap().push(path.to_path_buf());
    }

    fn set_natives_published(&self, backup: Option<PathBuf>) {
        self.natives_created.store(true, Ordering::Relaxed);
        if let Some(b) = backup {
            *self.natives_backup.lock().unwrap() = Some(b);
        }
    }

    fn rollback(&self) {
        for p in self.files.lock().unwrap().iter().rev() {
            let _ = std::fs::remove_file(p);
        }
        if self.natives_created.load(Ordering::Relaxed) {
            let _ = std::fs::remove_dir_all(&self.natives_dir);
            if let Some(backup) = self.natives_backup.lock().unwrap().take() {
                let _ = std::fs::rename(&backup, &self.natives_dir);
            }
        }
        let _ = self.seq;
    }
}

fn valid_manifest(m: &VersionManifest) -> bool {
    !m.latest.release.is_empty() && !m.versions.is_empty()
}

fn age(mtime: SystemTime) -> Duration {
    SystemTime::now().duration_since(mtime).unwrap_or_default()
}

fn read_manifest_cache(path: &Path) -> Option<(VersionManifest, SystemTime)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    let bytes = std::fs::read(path).ok()?;
    let m: VersionManifest = serde_json::from_slice(&bytes).ok()?;
    Some((m, mtime))
}

fn build_chain_with_overrides(
    paths: &LauncherPaths,
    id: &str,
    overrides: &BTreeMap<String, VersionJson>,
) -> Result<Vec<VersionJson>> {
    let mut chain = Vec::new();
    let mut visited = BTreeSet::new();
    let mut current = Some(safe_instance_id(id)?);
    while let Some(cur) = current {
        if !visited.insert(cur.clone()) {
            return Err(CoreError::Http(format!("版本继承链存在循环：{cur}")));
        }
        let json = match overrides.get(&cur) {
            Some(j) => j.clone(),
            None => version::read_version_json(paths, &cur)?,
        };
        current = match &json.inherits_from {
            Some(p) => Some(safe_instance_id(p)?),
            None => None,
        };
        chain.push(json);
    }
    chain.reverse();
    Ok(chain)
}

fn resolve_checksum(
    http: &HttpClient,
    item: &WorkItem,
    policy: &HttpPolicy,
) -> Result<(HashAlgorithm, String, Option<u64>)> {
    let dest = &item.dest;
    let (alg, hash) = if let Some(sha1) = item.sha1.as_deref() {
        if !is_valid_hex_digest(HashAlgorithm::Sha1, sha1) {
            return Err(CoreError::Http("SHA-1 格式非法".into()));
        }
        (HashAlgorithm::Sha1, sha1.to_ascii_lowercase())
    } else {
        // 无内联校验和：使用官方/Maven 发布的 checksum sidecar，绝不静默跳过。
        let mut found = None;
        for (alg, suffix) in [(HashAlgorithm::Sha1, ".sha1"), (HashAlgorithm::Sha256, ".sha256")] {
            if let Ok(text) = loaders::read_text_bounded(http, &format!("{}{suffix}", item.url), policy, MAX_SIDECAR_BYTES) {
                if let Some(digest) = text.split(|c: char| !c.is_ascii_hexdigit())
                    .find(|tok| tok.len() == alg.hex_len() && is_valid_hex_digest(alg, tok))
                    .map(|s| s.to_ascii_lowercase())
                {
                    found = Some((alg, digest));
                    break;
                }
            }
        }
        found.ok_or_else(|| CoreError::Http(format!("缺少可用 checksum sidecar：{}", item.url)))?
    };
    // 仅当现有文件已通过哈希校验时才以其大小触发缓存命中，避免损坏缓存误导 expected_size。
    let size = item.size.or_else(|| {
        let meta = std::fs::metadata(dest).ok()?;
        if meta.is_file() && digest_file(dest, alg).ok().as_deref() == Some(hash.as_str()) {
            Some(meta.len())
        } else {
            None
        }
    });
    Ok((alg, hash, size))
}

fn download_one(
    state: &PoolItem,
    http: &HttpClient,
    endpoints: &InstallEndpoints,
    root: &Path,
    cancel: &AtomicBool,
    abort: &AtomicBool,
    progress: &AtomicU64,
    total_bytes: u64,
    on_progress: &dyn Fn(u64, u64),
) -> Result<crate::http::DownloadOutcome> {
    let item = &state.item;
    let _ = contained_join(root, item.dest.strip_prefix(root).map_err(|_| CoreError::Path("下载目标越界".into()))?)?;
    let policy = official_policy(&item.url, &endpoints.official_hosts)?;
    let (alg, hash, size) = resolve_checksum(http, item, &policy)?;
    let spec = DownloadSpec {
        url: item.url.clone(),
        dest: item.dest.clone(),
        policy,
        algorithm: alg,
        expected_hash: Some(hash.clone()),
        expected_size: size,
        max_bytes: item.max_bytes.min(crate::constants::DEFAULT_MAX_DOWNLOAD_BYTES),
        retries: 2,
        allowed_dest_root: Some(root.to_path_buf()),
    };
    let progress_ref = &state.reported;
    let outcome = http.download_to(&spec, cancel, |done, _| {
        let prev = progress_ref.swap(done, Ordering::Relaxed);
        let delta = done.saturating_sub(prev);
        if delta > 0 {
            let now = progress.fetch_add(delta, Ordering::Relaxed) + delta;
            on_progress(now, total_bytes);
        }
    });
    if abort.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed) {
        return Err(CoreError::Cancelled);
    }
    let outcome = outcome?;
    // 记录校验 sidecar，便于后续离线 verify。
    let sidecar = PathsWithSidecar::sidecar_path_from_root(root, &item.dest);
    atomic_write(&sidecar, hash.as_bytes())?;
    Ok(outcome)
}

impl PathsWithSidecar {
    fn sidecar_path_from_root(root: &Path, dest: &Path) -> PathBuf {
        Self::sidecar_path(&LauncherPaths::new(root), dest)
    }
}

/// 发原生库 ZIP：全条目安全校验，仅提取允许的扩展名并应用 exclude，原子替换 natives 目录。
fn publish_natives(
    http: &HttpClient,
    endpoints: &InstallEndpoints,
    root: &Path,
    jar: &Path,
    plan: &NativePlan,
    cancel: &AtomicBool,
    rollback: &InstallRollback,
) -> Result<()> {
    let paths = LauncherPaths::new(root);
    let base = plan.natives_dir.parent()
        .ok_or_else(|| CoreError::Path("原生库目录缺少父目录".into()))?;
    let target_name = plan.natives_dir.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "natives".into());
    let stage = contained_join(base, Path::new(&format!(
        ".{target_name}.stage-{}-{}",
        std::process::id(),
        now_millis()
    )))?;
    if stage.exists() {
        std::fs::remove_dir_all(&stage)?;
    }
    std::fs::create_dir_all(&stage)?;
    let result = extract_natives_safe(jar, &stage, &plan.excludes, &plan.extensions, cancel);
    let extracted = match result {
        Ok(v) => v,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&stage);
            return Err(e);
        }
    };
    let _ = http;
    let _ = endpoints;
    if cancel.load(Ordering::Relaxed) {
        let _ = std::fs::remove_dir_all(&stage);
        return Err(CoreError::Cancelled);
    }
    let mut backup: Option<PathBuf> = None;
    if plan.natives_dir.exists() {
        let old = contained_join(base, Path::new(&format!(
            ".{target_name}.old-{}-{}",
            std::process::id(),
            now_millis()
        )))?;
        if old.exists() {
            let _ = std::fs::remove_dir_all(&old);
        }
        std::fs::rename(&plan.natives_dir, &old)?;
        backup = Some(old.clone());
        if let Err(e) = std::fs::rename(&stage, &plan.natives_dir) {
            let _ = std::fs::rename(&old, &plan.natives_dir);
            let _ = std::fs::remove_dir_all(&stage);
            return Err(e.into());
        }
        let _ = std::fs::remove_dir_all(&old);
    } else if let Err(e) = std::fs::rename(&stage, &plan.natives_dir) {
        let _ = std::fs::remove_dir_all(&stage);
        return Err(e.into());
    }
    rollback.set_natives_published(backup);
    let _ = (paths, extracted);
    Ok(())
}

/// zip 2.6 兼容的条目安全检查：拒绝 Unix 符号链接/设备/FIFO 及 DOS 重解析点。
fn unsafe_zip_entry<R: Read>(entry: &zip::read::ZipFile<'_, R>) -> bool {
    if entry.is_symlink() {
        return true;
    }
    let (host_os, _) = entry.version_made_by();
    if let Some(mode) = entry.unix_mode() {
        let kind = mode & 0o170000;
        if kind != 0 && kind != 0o100000 && kind != 0o040000 {
            return true;
        }
    }
    let _ = host_os;
    false
}

/// 仅提取允许的原生库扩展名，但校验归档内全部条目（zip-slip、符号链接、重名、压缩炸弹）。
pub fn extract_natives_safe(
    jar: &Path,
    target_dir: &Path,
    excludes: &[String],
    extensions: &[String],
    cancel: &AtomicBool,
) -> Result<Vec<String>> {
    let limits = crate::ziputil::ZipLimits {
        max_entries: NATIVE_MAX_ENTRIES,
        max_total_bytes: NATIVE_MAX_TOTAL,
        max_file_bytes: NATIVE_MAX_FILE,
        ..Default::default()
    };
    let mut file = std::fs::File::open(jar)?;
    crate::ziputil::validate_zip_reader(&mut file, &limits)?;
    file.seek(SeekFrom::Start(0))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| CoreError::Zip(format!("无法读取原生库 JAR：{e}")))?;
    if archive.len() > limits.max_entries {
        return Err(CoreError::LimitExceeded("原生库 ZIP 条目数超过上限".into()));
    }
    let mut seen_all = HashSet::new();
    let mut seen_extract = HashSet::new();
    let mut total_uncompressed = 0u64;
    let mut total_compressed = 0u64;
    let mut selected: Vec<(usize, PathBuf, String, u64)> = Vec::new();
    let exts: Vec<String> = extensions.iter().map(|e| e.to_ascii_lowercase()).collect();
    let excl: Vec<String> = excludes.iter().map(|e| e.to_ascii_lowercase().trim_start_matches('/').to_owned()).collect();

    for idx in 0..archive.len() {
        if cancel.load(Ordering::Relaxed) {
            return Err(CoreError::Cancelled);
        }
        let entry = archive.by_index(idx).map_err(|e| CoreError::Zip(e.to_string()))?;
        let raw = entry.name().to_owned();
        if entry.enclosed_name().is_none() {
            return Err(CoreError::Zip(format!("ZIP 条目越界：{raw}")));
        }
        let rel = crate::ziputil::validate_entry_name(&raw)?;
        if unsafe_zip_entry(&entry) {
            return Err(CoreError::Zip("ZIP 包含符号链接或特殊文件".into()));
        }
        if !matches!(entry.compression(), zip::CompressionMethod::Stored | zip::CompressionMethod::Deflated) {
            return Err(CoreError::Zip("ZIP 压缩算法不受支持".into()));
        }
        let lower = raw.replace('\\', "/").to_ascii_lowercase();
        if !seen_all.insert(lower.clone()) {
            return Err(CoreError::Zip("ZIP 存在重复条目".into()));
        }
        if entry.is_dir() {
            if entry.size() != 0 {
                return Err(CoreError::Zip("ZIP 目录条目不应包含数据".into()));
            }
            continue;
        }
        let size = entry.size();
        let comp = entry.compressed_size();
        if size > limits.max_file_bytes {
            return Err(CoreError::LimitExceeded("ZIP 单文件超过上限".into()));
        }
        if size >= limits.ratio_min_bytes && comp > 0 && size / comp > limits.max_ratio {
            return Err(CoreError::LimitExceeded("ZIP 条目压缩率异常".into()));
        }
        total_uncompressed = total_uncompressed.saturating_add(size);
        total_compressed = total_compressed.saturating_add(comp);
        if total_uncompressed > limits.max_total_bytes {
            return Err(CoreError::LimitExceeded("ZIP 解压总大小超过上限".into()));
        }
        if total_uncompressed >= 16 * 1024 * 1024 && total_compressed > 0
            && total_uncompressed / total_compressed > 400
        {
            return Err(CoreError::LimitExceeded("ZIP 总压缩率异常".into()));
        }
        let ext_ok = exts.iter().any(|e| lower.ends_with(e));
        let meta_ok = !lower.starts_with("meta-inf/");
        let excluded = excl.iter().any(|e| lower.contains(e));
        if !ext_ok || !meta_ok || excluded {
            continue;
        }
        let base = rel.file_name().and_then(|s| s.to_str())
            .ok_or_else(|| CoreError::Zip("ZIP 条目文件名非 UTF-8".into()))?;
        let base_rel = safe_relative_path(base)
            .map_err(|_| CoreError::Zip("ZIP 条目文件名不安全".into()))?;
        if !seen_extract.insert(base.to_ascii_lowercase()) {
            return Err(CoreError::Zip("ZIP 存在重复原生库文件名".into()));
        }
        selected.push((idx, base_rel, base.to_owned(), size));
    }

    std::fs::create_dir_all(target_dir)?;
    let mut out = Vec::new();
    for (idx, rel, name, expected_size) in selected {
        if cancel.load(Ordering::Relaxed) {
            return Err(CoreError::Cancelled);
        }
        let dest = contained_join(target_dir, &rel)?;
        let mut entry = archive.by_index(idx).map_err(|e| CoreError::Zip(e.to_string()))?;
        let mut written = 0u64;
        let mut tmp = dest.clone();
        tmp.set_file_name(format!(".{name}.{idx}.part"));
        let res = (|| -> Result<()> {
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
            let mut buf = [0u8; 64 * 1024];
            loop {
                let n = entry.read(&mut buf)?;
                if n == 0 { break; }
                written += n as u64;
                if written > expected_size {
                    return Err(CoreError::Zip("ZIP 条目实际大小超过声明".into()));
                }
                std::io::Write::write_all(&mut f, &buf[..n])?;
            }
            f.flush()?;
            if written != expected_size {
                return Err(CoreError::Zip("ZIP 条目大小校验失败".into()));
            }
            Ok(())
        })();
        match res {
            Ok(()) => {
                std::fs::rename(&tmp, &dest)?;
                out.push(name);
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        }
    }
    Ok(out)
}

/// 列出当前平台应从原生 JAR 提取的文件名（用于 verify 与安装一致）。
pub fn list_native_extract_names(
    paths: &LauncherPaths,
    spec: &DownloadDescriptor,
    lib: &LibrarySpec,
    context: &VersionContext,
) -> Result<Vec<String>> {
    let file_name = spec.path.as_deref()
        .and_then(|p| Path::new(p).file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    if file_name.is_empty() {
        return Ok(Vec::new());
    }
    let jar = contained_join(&version::native_jars_cache_dir(paths)?, Path::new(&file_name))?;
    if !jar.is_file() {
        return Ok(Vec::new());
    }
    let limits = crate::ziputil::ZipLimits {
        max_entries: NATIVE_MAX_ENTRIES,
        max_total_bytes: NATIVE_MAX_TOTAL,
        max_file_bytes: NATIVE_MAX_FILE,
        ..Default::default()
    };
    let mut file = std::fs::File::open(&jar)?;
    crate::ziputil::validate_zip_reader(&mut file, &limits)?;
    file.seek(SeekFrom::Start(0))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| CoreError::Zip(e.to_string()))?;
    let exts: Vec<String> = native_extensions_for(&context.os).into_iter().map(|s| s.to_ascii_lowercase()).collect();
    let excl: Vec<String> = lib.extract.as_ref()
        .map(|e| e.exclude.iter().map(|s| s.to_ascii_lowercase().trim_start_matches('/').to_owned()).collect())
        .unwrap_or_default();
    let mut out = Vec::new();
    for idx in 0..archive.len() {
        let entry = archive.by_index(idx).map_err(|e| CoreError::Zip(e.to_string()))?;
        let raw = entry.name().replace('\\', "/").to_ascii_lowercase();
        if entry.is_dir()
            || unsafe_zip_entry(&entry)
            || !exts.iter().any(|e| raw.ends_with(e))
            || raw.starts_with("meta-inf/")
            || excl.iter().any(|e| raw.contains(e))
        {
            continue;
        }
        if let Some(name) = entry.name().replace('\\', "/").rsplit('/').next() {
            if !name.is_empty() {
                out.push(name.to_owned());
            }
        }
    }
    Ok(out)
}
