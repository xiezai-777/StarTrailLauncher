//! 原生 Rust Mods 模块：CurseForge / Modrinth API、本地模组管理、CF ZIP 与 .mrpack 安全导入。
//!
//! 所有网络访问复用 `crate::http::HttpClient`/`HttpPolicy`，所有路径校验复用 `crate::paths` 与
//! `crate::ziputil`；本模块不猜测下载地址、不绕过作者授权、不发送密钥到 CDN。

pub mod cf_zip;
pub mod mrpack;

#[cfg(test)]
mod tests;

use crate::config::{write_json_atomic, Store};
use crate::constants::{
    CURSEFORGE_API, CURSEFORGE_GAME_ID, MODRINTH_API, PLACEHOLDER_CF_KEY,
};
use crate::contracts::ModProvider;
use crate::error::{CoreError, Result};
use crate::hash::{digest_file, is_valid_hex_digest, HashAlgorithm};
use crate::http::{
    redact_secrets, DownloadSpec, HttpClient, HttpPolicy, RequestSpec, UrlParts,
};
use crate::model::{
    CFFile, CFKeyStatus, CFMod, LocalMod, LoaderType, ModpackMeta, ModrinthFile,
    ModrinthVersion, MrpackOptionalFile, MrpackPickSummary, Page, RequiredFile, SearchQuery,
    TaskInfo, TaskKind,
};
use crate::paths::{contained_join, safe_relative_path};
use crate::tasks::TaskManager;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const CF_API_HOST: &str = "api.curseforge.com";
const MODRINTH_API_HOST: &str = "api.modrinth.com";

/// 官方 CF 分发域名；下载 URL 只能由官方
/// `GET /v1/mods/{modId}/files/{fileId}/download-url` 返回，绝不猜测。
/// 已按 https://docs.curseforge.com/rest-api/ 核实：单文件详情为
/// `GET /v1/mods/{modId}/files/{fileId}`，旧版 `/mods/files/{fileId}` 不存在。
pub const CF_OFFICIAL_CDN_HOSTS: &[&str] = &["media.forgecdn.net", "edge.forgecdn.net"];

/// 官方 Modrinth mrpack 文件首跳域名（不含任意第三方站）。
pub const MRPACK_FIRST_HOP_HOSTS: &[&str] = &[
    "cdn.modrinth.com",
    "github.com",
    "raw.githubusercontent.com",
    "gitlab.com",
];

/// GitHub 发布资产的官方重定向目标；其它首跳仅允许同域。
pub const MRPACK_REDIRECT_HOSTS: &[&str] = &[
    "cdn.modrinth.com",
    "github.com",
    "raw.githubusercontent.com",
    "gitlab.com",
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
    "user-images.githubusercontent.com",
];

const MAX_DOWNLOAD_FILE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_CF_SEARCH_PAGE: u32 = 50;
const MAX_CF_FILE_PAGES: u32 = 20;
const CF_CLASS_MODS: u32 = 6;
const CF_CLASS_RESOURCE_PACKS: u32 = 12;
const CF_CLASS_MODPACKS: u32 = 4471;
const CF_CLASS_SHADERS: u32 = 6552;

/// mrpack 的真实预览结构：以实际数量与相对路径描述，不伪造 CF 数字 ID。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MrpackPickDetail {
    pub file_name: String,
    pub name: String,
    pub version_id: String,
    pub game_version: String,
    pub summary: Option<String>,
    pub loader: LoaderType,
    pub loader_version: Option<String>,
    pub required_count: usize,
    pub required_bytes: u64,
    pub required_files: Vec<MrpackOptionalFile>,
    pub optional_files: Vec<MrpackOptionalFile>,
    pub skipped_files: Vec<String>,
    pub warnings: Vec<String>,
    pub overrides: Vec<String>,
    pub ignored_server_entries: Vec<String>,
    pub dependencies: BTreeMap<String, String>,
}

impl MrpackPickDetail {
    /// 填充现有窄 trait 契约中类型匹配的字段；required_files 留空，避免伪造 CF fileID。
    pub fn to_summary(&self, token: String) -> MrpackPickSummary {
        MrpackPickSummary {
            token,
            file_name: self.file_name.clone(),
            name: self.name.clone(),
            version_id: self.version_id.clone(),
            summary: self.summary.clone(),
            loader: self.loader,
            loader_version: self.loader_version.clone(),
            required_files: Vec::new(),
            required_bytes: self.required_bytes,
            optional_files: self.optional_files.clone(),
            skipped_files: self.skipped_files.clone(),
            warnings: self.warnings.clone(),
            overrides: self.overrides.clone(),
            ignored_server_entries: self.ignored_server_entries.clone(),
        }
    }
}

/// 本地选择令牌绑定的已检查归档；token 只是随机键，绝不用于访问任意本地路径。
struct MrpackPick {
    fingerprint: mrpack::ArchiveFingerprint,
    inspection: mrpack::MrpackInspection,
    detail: MrpackPickDetail,
}

pub struct NativeModProvider {
    store: Arc<Store>,
    tasks: Arc<TaskManager>,
    http: Arc<HttpClient>,
    picks: Mutex<HashMap<String, MrpackPick>>,
    pick_seq: AtomicU64,
}

impl NativeModProvider {
    pub fn new(store: Arc<Store>, tasks: Arc<TaskManager>, http: Arc<HttpClient>) -> Self {
        Self {
            store,
            tasks,
            http,
            picks: Mutex::new(HashMap::new()),
            pick_seq: AtomicU64::new(0),
        }
    }

    // ---- 配置与密钥 ----

    pub fn is_placeholder_key(key: &str) -> bool {
        let k = key.trim();
        k.is_empty()
            || k == PLACEHOLDER_CF_KEY
            || k.to_ascii_uppercase().contains("YOUR_")
    }

    fn cf_api_key(&self) -> Result<String> {
        let key = self.store.cf_key().unwrap_or_default();
        if Self::is_placeholder_key(&key) {
            return Err(CoreError::Auth(
                "尚未配置 CurseForge API key（或仍为占位符）；未配置时不会调用 CurseForge 接口".into(),
            ));
        }
        Ok(key)
    }

    fn cf_get_json<T: DeserializeOwned>(&self, path_and_query: &str) -> Result<T> {
        let key = self.cf_api_key()?;
        cf_get_json_with(&self.http, &key, path_and_query)
    }

    fn modrinth_get_json<T: DeserializeOwned>(&self, path_and_query: &str) -> Result<T> {
        let url = format!("{MODRINTH_API}{path_and_query}");
        check_api_url(&url, MODRINTH_API_HOST)?;
        self.http
            .get_json(&url, &strict_api_policy(MODRINTH_API_HOST))
            .map_err(|e| redacted(e, None))
    }

    // ---- 具体扩展方法（不在 ModProvider trait 中，需主代理接入） ----

    /// 真实 CurseForge 分页搜索（含分页元数据）。
    pub fn cf_search_page(&self, query: &SearchQuery) -> Result<Page<CFMod>> {
        let params = build_cf_search_params(query);
        let res: CFPaged<Value> = self.cf_get_json(&format!("/mods/search?{params}"))?;
        let pagination = res.pagination.unwrap_or(serde_json::json!({}));
        Ok(Page {
            items: res.data.iter().map(map_cf_mod).collect(),
            total_items: pagination.get("totalItems").and_then(Value::as_u64).unwrap_or(0),
            page: pagination.get("page").and_then(Value::as_u64).unwrap_or(query.page as u64) as u32,
            page_size: pagination.get("pageSize").and_then(Value::as_u64).unwrap_or(query.page_size as u64) as u32,
            total_pages: pagination.get("totalPages").and_then(Value::as_u64).unwrap_or(0) as u32,
        })
    }

    /// 获取单个 CurseForge 项目详情（官方 `GET /v1/mods/{modId}`，含 classId 与分发授权）。
    pub fn cf_get_mod(&self, mod_id: u64) -> Result<Value> {
        if mod_id == 0 {
            return Err(CoreError::Http("CurseForge modId 非法".into()));
        }
        cf_get_mod_with(&self.http, &self.cf_api_key()?, &CfApiTransport::production(), mod_id)
    }

    /// 获取单个 CurseForge 文件详情（官方 `GET /v1/mods/{modId}/files/{fileId}`）。
    /// 校验 envelope `data` 与返回的 `id`/`modId` 与请求双 ID 一致，含 SHA-1 与文件长度。
    pub fn cf_get_file(&self, mod_id: u64, file_id: u64) -> Result<CFFile> {
        if mod_id == 0 || file_id == 0 {
            return Err(CoreError::Http("CurseForge modId/fileId 非法".into()));
        }
        cf_get_file_with(
            &self.http,
            &self.cf_api_key()?,
            &CfApiTransport::production(),
            mod_id,
            file_id,
        )
    }

    /// 即时请求官方 `GET /v1/mods/{modId}/files/{fileId}/download-url`；
    /// 失败（含 403 作者未授权）时明确报错，绝不猜测或绕过 CDN。
    pub fn cf_download_url(&self, mod_id: u64, file_id: u64) -> Result<String> {
        if mod_id == 0 || file_id == 0 {
            return Err(CoreError::Http("CurseForge modId/fileId 非法".into()));
        }
        cf_download_url_with(
            &self.http,
            &self.cf_api_key()?,
            &CfApiTransport::production(),
            mod_id,
            file_id,
        )
    }

    /// 官方分类列表（gameId=432）。
    pub fn cf_get_categories(&self) -> Result<Vec<Value>> {
        let res: CFData<Vec<Value>> =
            self.cf_get_json(&format!("/categories?gameId={CURSEFORGE_GAME_ID}"))?;
        Ok(res.data)
    }

    /// 官方 Minecraft 游戏版本列表。
    pub fn cf_get_game_versions(&self) -> Result<Vec<String>> {
        let res: CFData<Vec<Value>> =
            self.cf_get_json(&format!("/games/{CURSEFORGE_GAME_ID}/versions"))?;
        Ok(res.data
            .iter()
            .filter_map(|v| v.get("gameVersion").and_then(Value::as_str).map(str::to_owned))
            .collect())
    }

    /// Modrinth 搜索：facets 项目类型/游戏版本/加载器，分页 offset，排序。
    pub fn modrinth_search(&self, query: &SearchQuery) -> Result<Page<Value>> {
        let page_size = query.page_size.clamp(1, 50);
        let offset = query.page.saturating_mul(page_size);
        let facets = build_modrinth_facets(query);
        let sort = match query.sort.as_deref() {
            Some("updated") => "updated",
            Some("name") => "name",
            _ => "downloads",
        };
        let qs = format!(
            "query={}&facets={}&sort={}&limit={}&offset={}",
            url_encode(query.text.trim()),
            url_encode(&serde_json::to_string(&facets)?),
            sort,
            page_size,
            offset
        );
        let res: Value = self.modrinth_get_json(&format!("/search?{qs}"))?;
        let hits = res.get("hits").and_then(Value::as_array).cloned().unwrap_or_default();
        let total = res.get("total_hits").and_then(Value::as_u64).unwrap_or(0);
        let total_pages = ((total + page_size as u64 - 1) / page_size as u64) as u32;
        Ok(Page {
            items: hits,
            total_items: total,
            page: query.page,
            page_size,
            total_pages,
        })
    }

    /// 按游戏版本与加载器过滤 Modrinth 版本。
    pub fn modrinth_get_versions(
        &self,
        project_id: &str,
        game_version: Option<&str>,
        loader: Option<&str>,
    ) -> Result<Vec<ModrinthVersion>> {
        let mut params = Vec::new();
        if let Some(v) = game_version.filter(|s| !s.is_empty()) {
            params.push(format!(
                "game_versions={}",
                url_encode(&serde_json::to_string(&[v])?)
            ));
        }
        if let Some(l) = loader.filter(|s| !s.is_empty() && *s != "vanilla") {
            params.push(format!(
                "loaders={}",
                url_encode(&serde_json::to_string(&[l])?)
            ));
        }
        let qs = if params.is_empty() {
            String::new()
        } else {
            format!("?{}", params.join("&"))
        };
        let segment = url_encode(project_id);
        if segment.is_empty() || segment.contains('/') {
            return Err(CoreError::Http("Modrinth 项目 ID 非法".into()));
        }
        let raw: Vec<Value> = self.modrinth_get_json(&format!("/project/{segment}/version{qs}"))?;
        Ok(raw.iter().map(map_modrinth_version).collect())
    }

    /// 离线检查 CF ZIP 清单与覆盖层详情，不做网络请求、不写盘。
    pub fn pick_cf_zip_detail(&self, path: PathBuf) -> Result<cf_zip::CfZipInspection> {
        cf_zip::inspect_cf_zip(&path)
    }

    /// 离线检查 .mrpack，返回真实 required/optional/skipped 数量与路径。
    pub fn pick_mrpack_detail(&self, path: PathBuf) -> Result<MrpackPickDetail> {
        let inspection = mrpack::inspect_mrpack(&path)?;
        Ok(detail_from_inspection(&path, &inspection))
    }

    /// 按 token 查看已缓存的 mrpack 预览（只读，不授权文件访问）。
    pub fn mrpack_detail_for_token(&self, token: &str) -> Option<MrpackPickDetail> {
        self.picks.lock().unwrap().get(token).map(|p| p.detail.clone())
    }

    /// 显式导入 CF ZIP：先在隔离 staging 解压 overrides、下载并校验全部必需文件，
    /// 全部完成后才创建实例并原子提交；失败/取消仅回滚本次新建实例与 staging。
    /// 签名供主代理接入：`import_cf_zip(&self, path: PathBuf, instance_name: Option<String>) -> Result<TaskInfo>`
    pub fn import_cf_zip(
        &self,
        path: PathBuf,
        instance_name: Option<String>,
    ) -> Result<TaskInfo> {
        self.import_cf_zip_with(path, instance_name, CfImportEndpoints::production())
    }

    pub(crate) fn import_cf_zip_with(
        &self,
        path: PathBuf,
        instance_name: Option<String>,
        endpoints: CfImportEndpoints,
    ) -> Result<TaskInfo> {
        let inspection = cf_zip::inspect_cf_zip(&path)?;
        let http = self.http.clone();
        let provider_store = self.store.clone();
        let download_files: Vec<RequiredFile> = inspection
            .manifest
            .files
            .iter()
            .filter(|f| f.required != Some(false))
            .cloned()
            .collect();
        let title = format!("导入 CurseForge 整合包 {}", inspection.manifest.name);
        let zip_name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "modpack.zip".into());
        Ok(self.tasks.create(
            TaskKind::Modpack,
            title,
            Some(zip_name),
            Arc::new(move |ctx| -> Result<()> {
                ctx.check_cancelled()?;
                let stage_root = mrpack::create_stage_root(&provider_store)?;
                let res = (|| -> Result<()> {
                    let work = stage_root.join("work");
                    std::fs::create_dir(&work)?;
                    if mrpack::device_id(&work)?
                        != mrpack::device_id(&provider_store.paths().instances_dir())?
                    {
                        return Err(CoreError::Io(std::io::Error::new(
                            std::io::ErrorKind::Other,
                            "staging 与目标实例不在同一文件系统，无法原子提交",
                        )));
                    }
                    ctx.message("解压 overrides…");
                    cf_zip::import_overrides(&path, &work, &inspection, Some(&ctx.cancel_flag()))?;

                    let total = download_files.len() as u64;
                    if total > 0 {
                        // 空必需列表时不访问密钥，也不发起任何联网请求。
                        let key = provider_store.cf_key().unwrap_or_default();
                        if NativeModProvider::is_placeholder_key(&key) {
                            return Err(CoreError::Auth(
                                "尚未配置 CurseForge API key（或仍为占位符）；不会猜测下载地址".into(),
                            ));
                        }
                        let mut seen: HashSet<String> = HashSet::new();
                        for (i, f) in download_files.iter().enumerate() {
                            ctx.check_cancelled()?;
                            if f.project_id == 0 || f.file_id == 0 {
                                return Err(CoreError::Http("manifest 包含非法 projectID/fileID".into()));
                            }
                            let mod_info = cf_get_mod_with(
                                &http,
                                &key,
                                &endpoints.api,
                                f.project_id,
                            )?;
                            if mod_info.get("allowModDistribution").and_then(Value::as_bool) == Some(false) {
                                return Err(CoreError::Http(format!(
                                    "author denied CurseForge API distribution for projectId={}; no CDN fallback",
                                    f.project_id
                                )));
                            }
                            let info = cf_get_file_with(
                                &http,
                                &key,
                                &endpoints.api,
                                f.project_id,
                                f.file_id,
                            )?;
                            let file_name = cf_safe_file_name(&info.file_name)?;
                            let content_dir = cf_content_dir_for(
                                mod_info.get("classId").and_then(Value::as_u64),
                                &file_name,
                            )?;
                            let dir_name = content_dir.dir_name();
                            let dir_path = contained_join(&work, Path::new(dir_name))?;
                            std::fs::create_dir_all(&dir_path)?;
                            let dest = assert_no_existing_target(&dir_path, &file_name)?;
                            let key_of_file = format!("{dir_name}/{}", file_name.to_ascii_lowercase());
                            if !seen.insert(key_of_file) {
                                return Err(CoreError::Path(format!(
                                    "必需文件重名或大小写冲突，拒绝覆盖: {file_name}"
                                )));
                            }
                            let sha1 = info.sha1.ok_or_else(|| {
                                CoreError::Http(format!("{file_name} 缺少 SHA-1，拒绝下载"))
                            })?;
                            let size = if info.file_length > 0
                                && info.file_length <= MAX_DOWNLOAD_FILE_BYTES
                            {
                                info.file_length
                            } else {
                                return Err(CoreError::Http(format!(
                                    "{file_name} 缺少有效大小信息，拒绝下载"
                                )));
                            };
                            let url = cf_download_url_with(
                                &http,
                                &key,
                                &endpoints.api,
                                f.project_id,
                                f.file_id,
                            )?;
                            ctx.message(format!("下载 {dir_name}/{file_name} ({}/{})", i + 1, total));
                            download_verified_impl(
                                &http,
                                &url,
                                &dest,
                                &dir_path,
                                &sha1,
                                size,
                                &ctx.cancel_flag(),
                                endpoints.allow_test_loopback,
                                |done, tot| ctx.progress(done + i as u64 * size, total.saturating_mul(size).min(tot.max(done))),
                            )?;
                            ctx.progress((i + 1) as u64, total);
                        }
                    }

                    // 归档在导入过程中不得变化；复核后全部 staging 完成才创建实例。
                    let recheck = cf_zip::inspect_cf_zip(&path)?;
                    let same_files = recheck.manifest.files.len() == inspection.manifest.files.len()
                        && recheck.manifest.files.iter().zip(&inspection.manifest.files).all(|(a, b)| {
                            a.project_id == b.project_id
                                && a.file_id == b.file_id
                                && a.required == b.required
                        });
                    if recheck.manifest.name != inspection.manifest.name
                        || recheck.manifest.version != inspection.manifest.version
                        || !same_files
                    {
                        return Err(CoreError::Zip("整合包在导入过程中发生变化，已中止".into()));
                    }
                    ctx.check_cancelled()?;

                    let inst_name = instance_name.clone().unwrap_or_else(|| {
                        format!("{} {}", inspection.manifest.name, inspection.manifest.version)
                            .chars()
                            .take(64)
                            .collect()
                    });
                    let created = provider_store.create_instance(crate::config::InstanceCreate {
                        name: inst_name,
                        version_id: inspection.manifest.minecraft.version.clone(),
                        loader: inspection.loader.loader,
                        loader_version: Some(inspection.loader.version.clone()),
                        game_dir_mode: "isolated".into(),
                        ..Default::default()
                    })?;
                    let inst_dir = provider_store.paths().instance_dir(&created.id)?;
                    let commit = (|| -> Result<()> {
                        let game_dir = contained_join(&inst_dir, Path::new("game"))?;
                        let game_meta = std::fs::symlink_metadata(&game_dir)?;
                        if game_meta.file_type().is_symlink()
                            || !game_meta.file_type().is_dir()
                            || std::fs::read_dir(&game_dir)?.next().is_some()
                        {
                            return Err(CoreError::Path("目标游戏目录非空或不是普通目录，拒绝覆盖".into()));
                        }
                        ctx.check_cancelled()?;
                        ctx.message("原子提交新游戏目录…");
                        std::fs::remove_dir(&game_dir)?;
                        if let Err(e) = std::fs::rename(&work, &game_dir) {
                            if std::fs::symlink_metadata(&game_dir).is_err() {
                                let _ = std::fs::create_dir(&game_dir);
                            }
                            return Err(e.into());
                        }
                        let mut meta = provider_store.instance(&created.id)?;
                        meta.modpack = Some(ModpackMeta {
                            source: Some("curseforge".into()),
                            name: inspection.manifest.name.clone(),
                            version: inspection.manifest.version.clone(),
                            project_id: None,
                            file_id: None,
                            required_files: download_files.clone(),
                            mrpack: None,
                        });
                        write_json_atomic(&provider_store.paths().instance_config(&created.id)?, &meta)?;
                        ctx.check_cancelled()?;
                        Ok(())
                    })();
                    if commit.is_err() {
                        // 仅清理本次新建的隔离实例，绝不触碰已有实例/共享数据。
                        let _ = std::fs::remove_dir_all(&inst_dir);
                    }
                    commit
                })();
                let _ = std::fs::remove_dir_all(&stage_root);
                res
            }),
        ))
    }

    // ---- 内部下载/本地模组工具 ----

    #[cfg(test)]
    pub(crate) fn download_file_for_test(
        &self,
        store: &Store,
        url: &str,
        file_name: &str,
        sha1: Option<&str>,
        size: Option<u64>,
        instance_id: Option<&str>,
    ) -> Result<TaskInfo> {
        self.download_file_impl(store, url, file_name, sha1, size, instance_id, true)
    }

    fn download_file_impl(
        &self,
        store: &Store,
        url: &str,
        file_name: &str,
        sha1: Option<&str>,
        size: Option<u64>,
        instance_id: Option<&str>,
        allow_test_loopback: bool,
    ) -> Result<TaskInfo> {
        let url_parts = UrlParts::parse(url)?;
        // 生产只允许官方 HTTPS exact-host；test-only 环回仅限单测 fixture。
        if !allow_test_loopback {
            download_policy_for(&url_parts)?;
        }
        let clean_name = sanitize_download_name(file_name)?;
        let sha1 = sha1
            .filter(|s| is_valid_hex_digest(HashAlgorithm::Sha1, s))
            .map(str::to_ascii_lowercase)
            .ok_or_else(|| CoreError::Http("缺少有效 SHA-1 校验值，拒绝下载".into()))?;
        let size = size
            .filter(|n| *n > 0 && *n <= MAX_DOWNLOAD_FILE_BYTES)
            .ok_or_else(|| CoreError::Http("缺少有效文件大小，拒绝下载".into()))?;
        let (dest, root) = if let Some(id) = instance_id {
            let inst = store.instance(id)?;
            if inst.game_dir_mode != "isolated" {
                return Err(CoreError::Http("模组下载仅支持隔离游戏目录的实例".into()));
            }
            let game = contained_join(&store.paths().instance_dir(&inst.id)?, Path::new("game"))?;
            let mods = contained_join(&game, Path::new("mods"))?;
            std::fs::create_dir_all(&mods)?;
            (contained_join(&mods, Path::new(&clean_name))?, mods)
        } else {
            let root = store.paths().cache_dir().join("downloads");
            std::fs::create_dir_all(&root)?;
            (contained_join(&root, Path::new(&clean_name))?, root)
        };
        let http = self.http.clone();
        let url = redact_secrets(url, &[]);
        Ok(self.tasks.create(
            TaskKind::Mod,
            format!("下载 {clean_name}"),
            Some(clean_name.clone()),
            Arc::new(move |ctx| -> Result<()> {
                ctx.check_cancelled()?;
                download_verified_impl(
                    &http,
                    &url,
                    &dest,
                    &root,
                    &sha1,
                    size,
                    &ctx.cancel_flag(),
                    allow_test_loopback,
                    |done, total| ctx.progress(done, total),
                )?;
                Ok(())
            }),
        ))
    }

    fn resolve_mods_dir(&self, store: &Store, instance_id: &str) -> Result<PathBuf> {
        let inst = store.instance(instance_id)?;
        if inst.game_dir_mode != "isolated" {
            return Err(CoreError::Http("模组管理仅支持隔离游戏目录的实例".into()));
        }
        let game = contained_join(&store.paths().instance_dir(&inst.id)?, Path::new("game"))?;
        let mods = contained_join(&game, Path::new("mods"))?;
        std::fs::create_dir_all(&mods)?;
        Ok(mods)
    }
}

impl ModProvider for NativeModProvider {
    fn modrinth_search(&self, query: &SearchQuery) -> Result<crate::model::Page<serde_json::Value>> {
        NativeModProvider::modrinth_search(self, query)
    }
    fn cf_get_file(&self, mod_id: u64, file_id: u64) -> Result<CFFile> {
        NativeModProvider::cf_get_file(self, mod_id, file_id)
    }
    fn cf_download_url(&self, mod_id: u64, file_id: u64) -> Result<String> {
        NativeModProvider::cf_download_url(self, mod_id, file_id)
    }
    fn import_cf_zip(&self, path: PathBuf, instance_name: Option<String>) -> Result<TaskInfo> {
        NativeModProvider::import_cf_zip(self, path, instance_name)
    }

    fn cf_key_status(&self) -> CFKeyStatus {
        self.store.get_cf_key_status()
    }

    fn set_cf_key(&self, key: &str) -> Result<CFKeyStatus> {
        if Self::is_placeholder_key(key) {
            return Err(CoreError::Http("CurseForge API Key 非法或仍为占位符".into()));
        }
        self.store.set_cf_key(key)
    }

    fn clear_cf_key(&self) -> Result<CFKeyStatus> {
        self.store.clear_cf_key()
    }

    fn cf_search(&self, query: &SearchQuery) -> Result<Vec<CFMod>> {
        Ok(self.cf_search_page(query)?.items)
    }

    fn cf_get_files(&self, mod_id: u64, game_version: Option<&str>) -> Result<Vec<CFFile>> {
        cf_get_files_with(
            &self.http,
            &self.cf_api_key()?,
            &CfApiTransport::production(),
            mod_id,
            game_version,
        )
    }

    fn modrinth_versions(&self, project_id: &str) -> Result<Vec<ModrinthVersion>> {
        self.modrinth_get_versions(project_id, None, None)
    }

    fn list_mods(&self, store: &Store, instance_id: &str) -> Result<Vec<LocalMod>> {
        let mods = self.resolve_mods_dir(store, instance_id)?;
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&mods)? {
            let entry = entry?;
            let meta = entry.metadata().map_err(|_| {
                CoreError::Path("无法读取模组文件元数据".into())
            })?;
            let ft = entry.file_type()?;
            if ft.is_symlink() || !ft.is_file() || is_hardlink(&meta) {
                continue;
            }
            let name = match entry.file_name().to_str() {
                Some(n) => n.to_owned(),
                None => continue,
            };
            let lower = name.to_ascii_lowercase();
            let enabled = if lower.ends_with(".jar") {
                true
            } else if lower.ends_with(".jar.disabled") {
                false
            } else {
                continue;
            };
            let sha1 = digest_file(&entry.path(), HashAlgorithm::Sha1).ok();
            out.push(LocalMod {
                file_name: name,
                size: meta.len(),
                enabled,
                sha1,
                title: None,
            });
        }
        out.sort_by(|a, b| a.file_name.cmp(&b.file_name));
        Ok(out)
    }

    fn toggle_mod(&self, store: &Store, instance_id: &str, file_name: &str, enabled: bool) -> Result<()> {
        let mods = self.resolve_mods_dir(store, instance_id)?;
        let name = validate_mod_file_name(file_name)?;
        let (src_name, dst_name) = match (enabled, name.ends_with(".jar.disabled")) {
            (true, true) => (name.clone(), name[..name.len() - ".disabled".len()].to_owned()),
            (false, false) => (name.clone(), format!("{name}.disabled")),
            _ => return Ok(()),
        };
        let src = contained_join(&mods, Path::new(&src_name))?;
        let dst = contained_join(&mods, Path::new(&dst_name))?;
        assert_plain_file(&src)?;
        match std::fs::symlink_metadata(&dst) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => return Err(CoreError::Http("目标文件名已存在，拒绝覆盖".into())),
            Err(e) => return Err(e.into()),
        }
        std::fs::rename(&src, &dst)?;
        Ok(())
    }

    fn delete_mod(&self, store: &Store, instance_id: &str, file_name: &str) -> Result<()> {
        let mods = self.resolve_mods_dir(store, instance_id)?;
        let name = validate_mod_file_name(file_name)?;
        let path = contained_join(&mods, Path::new(&name))?;
        assert_plain_file(&path)?;
        std::fs::remove_file(&path)?;
        Ok(())
    }

    fn download_file(
        &self,
        store: &Store,
        url: &str,
        file_name: &str,
        sha1: Option<&str>,
        size: Option<u64>,
        instance_id: Option<&str>,
    ) -> Result<TaskInfo> {
        self.download_file_impl(store, url, file_name, sha1, size, instance_id, false)
    }

    fn pick_modpack_zip(&self, path: PathBuf) -> Result<ModpackMeta> {
        let inspection = cf_zip::inspect_cf_zip(&path)?;
        Ok(ModpackMeta {
            source: Some("curseforge".into()),
            name: inspection.manifest.name,
            version: inspection.manifest.version,
            project_id: None,
            file_id: None,
            required_files: inspection.manifest.files,
            mrpack: None,
        })
    }

    fn pick_mrpack(&self, path: PathBuf) -> Result<MrpackPickSummary> {
        let fingerprint = mrpack::archive_fingerprint(&path)?;
        let inspection = mrpack::inspect_mrpack(&path)?;
        mrpack::assert_same_archive(&path, &fingerprint)?;
        let detail = detail_from_inspection(&path, &inspection);
        let seq = self.pick_seq.fetch_add(1, Ordering::Relaxed);
        let entropy = format!(
            "{:x}:{}:{:x}:{}",
            std::process::id(),
            crate::tasks::now_millis(),
            seq,
            mrpack::fingerprint_hex(&fingerprint)
        );
        let token = crate::hash::digest_bytes(
            HashAlgorithm::Sha256,
            format!("mrpack-pick|{}|{}", path.display(), entropy).as_bytes(),
        );
        let summary = detail.to_summary(token.clone());
        self.picks.lock().unwrap().insert(
            token,
            MrpackPick {
                fingerprint,
                inspection,
                detail,
            },
        );
        Ok(summary)
    }

    fn import_mrpack(&self, token: &str, selected_optional_paths: Vec<String>) -> Result<TaskInfo> {
        let pick = self
            .picks
            .lock()
            .unwrap()
            .remove(token)
            .ok_or_else(|| CoreError::Http("整合包选择令牌无效或已使用，请重新选择 .mrpack".into()))?;
        let path = pick.inspection.file_path.clone();
        let inspection = pick.inspection;
        let detail = pick.detail;
        // token 绝不作为路径使用；重新校验已检查过的真实归档指纹。
        mrpack::assert_same_archive(&path, &pick.fingerprint)?;
        let selected = mrpack::select_optional_files(&inspection, &selected_optional_paths)?;
        let http = self.http.clone();
        let store = self.store.clone();
        let title = format!("导入 Modrinth 整合包 {}", detail.name);
        Ok(self.tasks.create(
            TaskKind::Modpack,
            title,
            Some(detail.file_name.clone()),
            Arc::new(move |ctx| -> Result<()> {
                ctx.check_cancelled()?;
                mrpack::assert_same_archive(&path, &pick.fingerprint)?;
                let result = mrpack::import_mrpack_into_new_instance(
                    &store,
                    &http,
                    &path,
                    &pick.fingerprint,
                    &inspection,
                    &detail,
                    &selected,
                    &ctx,
                );
                if result.is_err() {
                    ctx.message("导入失败，已回滚本次新建实例与 staging");
                }
                result
            }),
        ))
    }
}

// ---- 辅助数据结构与映射 ----

/// 将已通过 `safe_relative_path` / `validate_entry_name` 校验的相对路径规范化为
/// host-independent 的 `/` 分隔键（逐 `Normal(path component)` UTF-8 join `/`）。
/// 不能依赖 `PathBuf::to_string_lossy()`：Windows 上产物使用 `\`，与 ZIP 条目名、
/// manifest 路径及所有 `/` 前缀/冲突比较不一致，会造成 overrides 丢失与覆盖检查失效。
/// 写入磁盘时仍须经 `safe_relative_path` + `contained_join` 构造 `PathBuf`。
pub(crate) fn slash_key(rel: &Path) -> Result<String> {
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => {
                let s = part.to_str().ok_or_else(|| CoreError::Path("路径不是合法 UTF-8".into()))?;
                parts.push(s.to_owned());
            }
            _ => return Err(CoreError::Path("路径包含不允许的组件".into())),
        }
    }
    if parts.is_empty() {
        return Err(CoreError::Path("相对路径为空".into()));
    }
    Ok(parts.join("/"))
}

/// 校验外部相对路径字符串并直接产出 canonical slash key；不绕过 `safe_relative_path`。
pub(crate) fn safe_slash_key(raw: &str) -> Result<String> {
    slash_key(&safe_relative_path(raw)?)
}

#[derive(Debug, serde::Deserialize)]
struct CFData<T> {
    data: T,
}

#[derive(Debug, serde::Deserialize)]
struct CFPaged<T> {
    data: Vec<T>,
    pagination: Option<Value>,
}

fn url_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn build_cf_search_params(query: &SearchQuery) -> String {
    let sort_field = match query.sort.as_deref() {
        Some("updated") => 3,
        Some("name") => 4,
        _ => 6,
    };
    let mut params = vec![
        ("gameId", CURSEFORGE_GAME_ID.to_string()),
        ("pageSize", query.page_size.clamp(1, MAX_CF_SEARCH_PAGE).to_string()),
        ("pageNumber", query.page.to_string()),
        ("sortField", sort_field.to_string()),
        ("sortOrder", "desc".into()),
    ];
    let text = query.text.trim();
    if !text.is_empty() {
        params.push(("searchFilter", text.chars().take(100).collect()));
    }
    if let Some(class_id) = query.class_id.filter(|c| *c > 0) {
        params.push(("classId", class_id.to_string()));
    }
    if let Some(v) = query.game_version.as_ref().filter(|s| !s.is_empty()) {
        params.push(("gameVersion", v.to_owned()));
    }
    if let Some(l) = query.loader.as_deref().filter(|s| !s.is_empty() && *s != "vanilla") {
        if let Some(code) = cf_loader_type(l) {
            params.push(("modLoaderType", code.to_string()));
        }
    }
    params
        .into_iter()
        .map(|(k, v)| format!("{}={}", url_encode(k), url_encode(&v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn cf_loader_type(loader: &str) -> Option<u32> {
    match loader.to_ascii_lowercase().as_str() {
        "forge" => Some(1),
        "fabric" => Some(4),
        "neoforge" => Some(6),
        _ => None,
    }
}

pub fn build_modrinth_facets(query: &SearchQuery) -> Vec<Vec<String>> {
    let project_type = match query.class_id {
        Some(CF_CLASS_MODPACKS) => "modpack",
        Some(CF_CLASS_RESOURCE_PACKS) => "resourcepack",
        Some(CF_CLASS_SHADERS) => "shader",
        _ => "mod",
    };
    let mut facets = vec![vec![format!("project_type:{project_type}")]];
    if let Some(v) = query.game_version.as_ref().filter(|s| !s.is_empty()) {
        facets.push(vec![format!("versions:{v}")]);
    }
    if let Some(l) = query.loader.as_deref().filter(|s| !s.is_empty() && *s != "vanilla") {
        facets.push(vec![format!("categories:{}", l.to_ascii_lowercase())]);
    }
    facets
}

fn map_cf_mod(raw: &Value) -> CFMod {
    let mut m = BTreeMap::new();
    let latest = raw
        .get("latestFiles")
        .and_then(Value::as_array)
        .map(|files| {
            files
                .iter()
                .max_by(|a, b| {
                    a.get("fileDate")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .cmp(b.get("fileDate").and_then(Value::as_str).unwrap_or(""))
                })
        })
        .flatten();
    let mut loaders: Vec<String> = Vec::new();
    if let Some(files) = raw.get("latestFiles").and_then(Value::as_array) {
        for f in files {
            if let Some(arr) = f.get("loaders").and_then(Value::as_array) {
                for l in arr.iter().filter_map(Value::as_str) {
                    let lower = l.to_ascii_lowercase();
                    if !loaders.contains(&lower) {
                        loaders.push(lower);
                    }
                }
            }
        }
    }
    loaders.sort();
    for key in [
        "id", "name", "slug", "summary", "authors", "classId", "categories",
        "gameVersions", "logo", "downloads", "dateCreated", "dateModified",
        "allowModDistribution", "links",
    ] {
        if let Some(v) = raw.get(key) {
            m.insert(key.to_owned(), v.clone());
        }
    }
    m.insert("classId".into(), raw.get("classId").cloned().unwrap_or(Value::from(CF_CLASS_MODS)));
    m.insert("categoryIds".into(), Value::Array(
        raw.get("categories")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(|c| c.get("id").cloned()).collect())
            .unwrap_or_default(),
    ));
    m.insert("gameVersions".into(), raw.get("gameVersions").cloned().unwrap_or(Value::Array(vec![])));
    m.insert("loaders".into(), Value::Array(loaders.into_iter().map(Value::from).collect()));
    m.insert("downloadCount".into(), raw.get("downloads").cloned().unwrap_or(Value::from(0)));
    m.insert(
        "logoUrl".into(),
        raw.get("logo").and_then(|l| l.get("url")).cloned().unwrap_or(Value::Null),
    );
    if let Some(id) = latest.and_then(|f| f.get("id")) {
        m.insert("latestFileId".into(), id.clone());
    }
    m
}

fn map_cf_file(raw: &Value, mod_id: u64) -> CFFile {
    let sha1 = raw
        .get("hashes")
        .and_then(Value::as_array)
        .and_then(|hashes| {
            hashes.iter().find(|h| h.get("algo").and_then(Value::as_u64) == Some(1))
        })
        .and_then(|h| h.get("value"))
        .and_then(Value::as_str)
        .filter(|s| is_valid_hex_digest(HashAlgorithm::Sha1, s))
        .map(str::to_ascii_lowercase);
    let loaders = raw
        .get("loaders")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_ascii_lowercase).collect())
        .unwrap_or_default();
    let game_versions = raw
        .get("gameVersions")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    let file_name = raw.get("fileName").and_then(Value::as_str).unwrap_or("");
    CFFile {
        id: raw.get("id").and_then(Value::as_u64).unwrap_or(0),
        mod_id: raw.get("modId").and_then(Value::as_u64).unwrap_or(mod_id),
        display_name: raw
            .get("displayName")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(file_name)
            .to_owned(),
        file_name: file_name.to_owned(),
        release_type: raw.get("releaseType").and_then(Value::as_u64).unwrap_or(1) as u32,
        file_date: raw.get("fileDate").and_then(Value::as_str).unwrap_or("").to_owned(),
        file_length: raw.get("fileLength").and_then(Value::as_u64).unwrap_or(0),
        game_versions,
        loaders,
        // CF 要求下载时即时请求 /download-url；不暴露可能失效或被拒的静态地址。
        download_url: None,
        sha1,
    }
}

fn map_modrinth_version(raw: &Value) -> ModrinthVersion {
    let files = raw
        .get("files")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|f| ModrinthFile {
                    filename: f.get("filename").and_then(Value::as_str).unwrap_or("").to_owned(),
                    url: f.get("url").and_then(Value::as_str).unwrap_or("").to_owned(),
                    sha1: f
                        .get("hashes")
                        .and_then(|h| h.get("sha1"))
                        .and_then(Value::as_str)
                        .map(str::to_ascii_lowercase),
                    sha512: f
                        .get("hashes")
                        .and_then(|h| h.get("sha512"))
                        .and_then(Value::as_str)
                        .map(str::to_ascii_lowercase),
                    size: f.get("size").and_then(Value::as_u64).unwrap_or(0),
                    primary: f.get("primary").and_then(Value::as_bool).unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default();
    ModrinthVersion {
        id: raw.get("id").and_then(Value::as_str).unwrap_or("").to_owned(),
        project_id: raw.get("project_id").and_then(Value::as_str).unwrap_or("").to_owned(),
        name: raw.get("name").and_then(Value::as_str).unwrap_or("").to_owned(),
        version_number: raw.get("version_number").and_then(Value::as_str).unwrap_or("").to_owned(),
        game_versions: raw
            .get("game_versions")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default(),
        loaders: raw
            .get("loaders")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default(),
        release_type: raw.get("release_type").and_then(Value::as_str).unwrap_or("").to_owned(),
        date_published: raw.get("date_published").and_then(Value::as_str).unwrap_or("").to_owned(),
        files,
    }
}

/// 生产仅接受官方 HTTPS exact-host CF CDN（443，无环回、无明文、无猜测）。
pub fn validate_cf_download_url(raw: &str) -> Result<String> {
    validate_cf_download_url_impl(raw, false)
}

#[cfg(test)]
pub(crate) fn validate_cf_download_url_for_test(raw: &str) -> Result<String> {
    validate_cf_download_url_impl(raw, true)
}

fn validate_cf_download_url_impl(raw: &str, allow_test_loopback: bool) -> Result<String> {
    if raw.is_empty() || raw.len() > 4096 {
        return Err(CoreError::Http("CurseForge 下载地址无效或过长".into()));
    }
    let parts = UrlParts::parse(raw)?;
    if allow_test_loopback && cfg!(test) && parts.is_loopback() {
        return Ok(raw.to_owned());
    }
    if parts.scheme != "https" || parts.port != 443 || parts.is_loopback() {
        return Err(CoreError::Http("拒绝非 HTTPS、非标准端口或环回的下载地址".into()));
    }
    let host = parts.host.as_str();
    if !CF_OFFICIAL_CDN_HOSTS.iter().any(|h| host.eq_ignore_ascii_case(h)) {
        return Err(CoreError::Http(format!("不允许的 CurseForge CDN 主机: {host}")));
    }
    Ok(raw.to_owned())
}

/// 生产下载策略：首跳与每一跳均限制在官方 HTTPS exact-host，敏感头绝不附加；
/// 环回地址在生产构建中一律拒绝（仅 `test_download_policy_for` 可用于单测 fixture）。
pub fn download_policy_for(initial: &UrlParts) -> Result<HttpPolicy> {
    download_policy_impl(initial, false)
}

#[cfg(test)]
pub(crate) fn test_download_policy_for(initial: &UrlParts) -> Result<HttpPolicy> {
    download_policy_impl(initial, true)
}

fn download_policy_impl(initial: &UrlParts, allow_test_loopback: bool) -> Result<HttpPolicy> {
    let host = initial.host.as_str();
    if allow_test_loopback && cfg!(test) && initial.is_loopback() {
        return Ok(HttpPolicy {
            allowed_hosts: Some(vec![initial.host.clone()]),
            allow_cross_origin: false,
            allow_remote_http: false,
            ..HttpPolicy::default()
        });
    }
    if initial.scheme != "https" || initial.port != 443 || initial.is_loopback() {
        return Err(CoreError::Http(
            "生产下载只允许官方 HTTPS（443）精确主机，拒绝环回或明文地址".into(),
        ));
    }
    let allowed = if MRPACK_FIRST_HOP_HOSTS.iter().any(|h| host.eq_ignore_ascii_case(h)) {
        mrpack::allowed_redirect_hosts_for_first_hop(host)
    } else if CF_OFFICIAL_CDN_HOSTS.iter().any(|h| host.eq_ignore_ascii_case(h)) {
        CF_OFFICIAL_CDN_HOSTS.iter().map(|s| (*s).to_owned()).collect()
    } else {
        return Err(CoreError::Http(format!("不允许的下载地址主机: {host}")));
    };
    Ok(HttpPolicy {
        allowed_hosts: Some(allowed),
        allow_cross_origin: true, // 下载不携带任何密钥，且每跳主机受限。
        allow_remote_http: false,
        ..HttpPolicy::default()
    })
}

/// 流式下载并校验 SHA-1 与大小，再流式复核普通文件属性（生产仅官方 HTTPS）。
pub fn download_verified<F>(
    http: &HttpClient,
    url: &str,
    dest: &Path,
    dest_root: &Path,
    sha1: &str,
    size: u64,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<crate::http::DownloadOutcome>
where
    F: FnMut(u64, u64),
{
    download_verified_impl(http, url, dest, dest_root, sha1, size, cancel, false, on_progress)
}

#[cfg(test)]
pub(crate) fn download_verified_for_test<F>(
    http: &HttpClient,
    url: &str,
    dest: &Path,
    dest_root: &Path,
    sha1: &str,
    size: u64,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<crate::http::DownloadOutcome>
where
    F: FnMut(u64, u64),
{
    download_verified_impl(http, url, dest, dest_root, sha1, size, cancel, true, on_progress)
}

pub(crate) fn download_verified_impl<F>(
    http: &HttpClient,
    url: &str,
    dest: &Path,
    dest_root: &Path,
    sha1: &str,
    size: u64,
    cancel: &AtomicBool,
    allow_test_loopback: bool,
    on_progress: F,
) -> Result<crate::http::DownloadOutcome>
where
    F: FnMut(u64, u64),
{
    if cancel.load(Ordering::Relaxed) {
        return Err(CoreError::Cancelled);
    }
    let initial = UrlParts::parse(url)?;
    let policy = download_policy_impl(&initial, allow_test_loopback)?;
    if !is_valid_hex_digest(HashAlgorithm::Sha1, sha1) || size == 0 || size > MAX_DOWNLOAD_FILE_BYTES {
        return Err(CoreError::Http("下载校验参数非法".into()));
    }
    let spec = DownloadSpec {
        url: url.to_owned(),
        dest: dest.to_path_buf(),
        policy,
        algorithm: HashAlgorithm::Sha1,
        expected_hash: Some(sha1.to_ascii_lowercase()),
        expected_size: Some(size),
        max_bytes: size,
        retries: 2,
        allowed_dest_root: Some(dest_root.to_path_buf()),
    };
    let out = http.download_to(&spec, cancel, on_progress)?;
    assert_plain_file(&out.path)?;
    Ok(out)
}

/// 流式复核 mrpack 文件 SHA-1 + SHA-512 + 大小与硬链/符号链接属性。
pub fn verify_mrpack_file(path: &Path, sha1: &str, sha512: &str, size: u64) -> Result<()> {
    assert_plain_file(path)?;
    let f = std::fs::File::open(path)?;
    let mut reader = std::io::BufReader::new(f);
    use sha1::Digest as _;
    let mut h1 = sha1::Sha1::new();
    let mut h512 = sha2::Sha512::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > size || total > MAX_DOWNLOAD_FILE_BYTES {
            return Err(CoreError::SizeMismatch { expected: size, actual: total });
        }
        h1.update(&buf[..n]);
        h512.update(&buf[..n]);
    }
    if total != size {
        return Err(CoreError::SizeMismatch { expected: size, actual: total });
    }
    let actual1 = hex::encode(h1.finalize());
    let actual512 = hex::encode(h512.finalize());
    crate::hash::verify_digest(HashAlgorithm::Sha1, sha1, &actual1)?;
    crate::hash::verify_digest(HashAlgorithm::Sha512, sha512, &actual512)?;
    Ok(())
}

#[cfg(unix)]
pub fn is_hardlink(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.nlink() > 1
}

#[cfg(not(unix))]
pub fn is_hardlink(_meta: &std::fs::Metadata) -> bool {
    false
}

/// 检查目标是普通文件、非符号链接、非硬链接。
pub fn assert_plain_file(path: &Path) -> Result<std::fs::Metadata> {
    let meta = std::fs::symlink_metadata(path).map_err(|_| {
        CoreError::Path("目标文件不存在或无法读取".into())
    })?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() || is_hardlink(&meta) {
        return Err(CoreError::Path("目标不是普通文件（拒绝符号链接或硬链接）".into()));
    }
    Ok(meta)
}

fn validate_mod_file_name(file_name: &str) -> Result<String> {
    if file_name.is_empty() || file_name.len() > 255 || file_name.contains(['/', '\\']) {
        return Err(CoreError::Path("模组文件名非法".into()));
    }
    let rel = safe_relative_path(file_name).map_err(|_| CoreError::Path("模组文件名非法".into()))?;
    if rel.components().count() != 1 {
        return Err(CoreError::Path("模组文件名不能包含目录".into()));
    }
    let lower = file_name.to_ascii_lowercase();
    if !(lower.ends_with(".jar") || lower.ends_with(".jar.disabled")) {
        return Err(CoreError::Path("仅支持 .jar 或 .jar.disabled 模组文件".into()));
    }
    slash_key(&rel)
}

fn sanitize_download_name(file_name: &str) -> Result<String> {
    let base = file_name.replace('\\', "/");
    let last = base.rsplit('/').next().unwrap_or("");
    if last.is_empty() || last == "." || last == ".." || last.len() > 255 {
        return Err(CoreError::Path("下载文件名非法".into()));
    }
    validate_mod_file_name(last)
}

fn detail_from_inspection(path: &Path, inspection: &mrpack::MrpackInspection) -> MrpackPickDetail {
    let optional_files = inspection
        .optional_files
        .iter()
        .map(|f| MrpackOptionalFile { path: f.path.clone(), file_size: f.file_size })
        .collect();
    let required_files = inspection
        .required_files
        .iter()
        .map(|f| MrpackOptionalFile { path: f.path.clone(), file_size: f.file_size })
        .collect();
    MrpackPickDetail {
        file_name: path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
        name: inspection.metadata.name.clone(),
        version_id: inspection.loader.game_version.clone(),
        game_version: inspection.loader.game_version.clone(),
        summary: inspection.metadata.summary.clone(),
        loader: inspection.loader.loader,
        loader_version: if inspection.loader.loader_version.is_empty() {
            None
        } else {
            Some(inspection.loader.loader_version.clone())
        },
        required_count: inspection.required_files.len(),
        required_bytes: inspection.required_files.iter().map(|f| f.file_size).sum(),
        required_files,
        optional_files,
        skipped_files: inspection.skipped_files.iter().map(|f| f.path.clone()).collect(),
        warnings: inspection.warnings.clone(),
        overrides: inspection.overrides.entries.iter().map(|e| e.path.clone()).collect(),
        ignored_server_entries: inspection.overrides.ignored_server_entries.clone(),
        dependencies: inspection.metadata.dependencies.clone(),
    }
}

fn redacted(err: CoreError, key: Option<&str>) -> CoreError {
    let known: Vec<String> = key
        .filter(|k| k.len() >= 6)
        .map(|k| vec![k.to_owned()])
        .unwrap_or_default();
    match err {
        CoreError::Http(msg) => CoreError::Http(redact_secrets(&msg, &known)),
        other => other,
    }
}

fn strict_api_policy(host: &str) -> HttpPolicy {
    HttpPolicy {
        allowed_hosts: Some(vec![host.to_owned()]),
        allow_cross_origin: false,
        allow_remote_http: false,
        ..HttpPolicy::default()
    }
}

fn check_api_url(raw: &str, expected_host: &str) -> Result<UrlParts> {
    let parts = UrlParts::parse(raw)?;
    if parts.scheme != "https"
        || !parts.host.eq_ignore_ascii_case(expected_host)
        || parts.port != 443
        || parts.origin != format!("https://{expected_host}:443")
    {
        return Err(CoreError::Http(format!("仅允许访问官方 API 域: {expected_host}")));
    }
    Ok(parts)
}

/// CF ZIP 导入端点：生产恒为官方 HTTPS exact-host；test-only 环回仅供单测 mock fixture。
#[derive(Clone)]
pub(crate) struct CfImportEndpoints {
    api: CfApiTransport,
    allow_test_loopback: bool,
}

impl CfImportEndpoints {
    fn production() -> Self {
        Self {
            api: CfApiTransport::production(),
            allow_test_loopback: false,
        }
    }

    #[cfg(test)]
    pub(crate) fn test_loopback(port: u16) -> Self {
        Self {
            api: CfApiTransport::test_loopback(port),
            allow_test_loopback: true,
        }
    }
}

/// CF API 传输配置：生产恒为官方 HTTPS exact-host；test-only 环回仅供单测 mock fixture。
#[derive(Clone)]
pub(crate) struct CfApiTransport {
    base: String,
    policy: HttpPolicy,
    production: bool,
}

impl CfApiTransport {
    fn production() -> Self {
        Self {
            base: CURSEFORGE_API.to_owned(),
            policy: strict_api_policy(CF_API_HOST),
            production: true,
        }
    }

    #[cfg(test)]
    pub(crate) fn test_loopback(port: u16) -> Self {
        Self {
            base: format!("http://127.0.0.1:{port}/v1"),
            policy: HttpPolicy {
                allowed_hosts: Some(vec!["127.0.0.1".into()]),
                allow_cross_origin: false,
                allow_remote_http: false,
                ..HttpPolicy::default()
            },
            production: false,
        }
    }

    fn get_json<T: DeserializeOwned>(
        &self,
        http: &HttpClient,
        key: &str,
        path_and_query: &str,
    ) -> Result<T> {
        let url = format!("{}{}", self.base, path_and_query);
        let parts = UrlParts::parse(&url)?;
        if self.production {
            check_api_url(&url, CF_API_HOST)?;
        } else if !parts.is_loopback() {
            return Err(CoreError::Http("测试传输仅允许环回 mock fixture".into()));
        }
        let spec = RequestSpec {
            method: crate::http::HttpMethod::Get,
            url,
            headers: vec![
                ("x-api-key".into(), key.to_owned()),
                ("Accept".into(), "application/json".into()),
            ],
            policy: self.policy.clone(),
        };
        http.open(&spec)
            .and_then(|(_, resp)| {
                check_api_status(resp.status().as_u16(), path_and_query)?;
                Ok(resp)
            })
            .and_then(|mut resp| {
                let mut buf = Vec::new();
                resp.body_mut()
                    .as_reader()
                    .take(crate::constants::MAX_JSON_BYTES + 1)
                    .read_to_end(&mut buf)?;
                if buf.len() as u64 > crate::constants::MAX_JSON_BYTES {
                    return Err(CoreError::LimitExceeded("JSON 响应超过 64 MiB".into()));
                }
                serde_json::from_slice(&buf).map_err(CoreError::Json)
            })
            .map_err(|e| redacted(e, Some(key)))
    }
}

fn cf_get_json_with<T: DeserializeOwned>(
    http: &HttpClient,
    key: &str,
    path_and_query: &str,
) -> Result<T> {
    CfApiTransport::production().get_json(http, key, path_and_query)
}

/// 官方 `GET /v1/mods/{modId}/files/{fileId}`。
fn cf_file_path(mod_id: u64, file_id: u64) -> String {
    format!("/mods/{mod_id}/files/{file_id}")
}

/// 官方 `GET /v1/mods/{modId}/files/{fileId}/download-url`。
fn cf_download_url_path(mod_id: u64, file_id: u64) -> String {
    format!("/mods/{mod_id}/files/{file_id}/download-url")
}

fn cf_get_mod_with(
    http: &HttpClient,
    key: &str,
    transport: &CfApiTransport,
    mod_id: u64,
) -> Result<Value> {
    if mod_id == 0 {
        return Err(CoreError::Http("CurseForge modId 非法".into()));
    }
    let env: CFData<Value> = transport.get_json(http, key, &format!("/mods/{mod_id}"))?;
    if env.data.get("id").and_then(Value::as_u64) != Some(mod_id) {
        return Err(CoreError::Http(format!(
            "CF 项目响应 ID 不一致：期望 modId={mod_id}"
        )));
    }
    Ok(env.data)
}

fn cf_get_file_with(
    http: &HttpClient,
    key: &str,
    transport: &CfApiTransport,
    mod_id: u64,
    file_id: u64,
) -> Result<CFFile> {
    if mod_id == 0 || file_id == 0 {
        return Err(CoreError::Http("CurseForge modId/fileId 非法".into()));
    }
    let env: CFData<Value> = transport.get_json(http, key, &cf_file_path(mod_id, file_id))?;
    let data = &env.data;
    if !data.is_object() {
        return Err(CoreError::Http("CF 文件响应缺少 data 对象".into()));
    }
    if let Some(game_id) = data.get("gameId").and_then(Value::as_u64) {
        if game_id != CURSEFORGE_GAME_ID as u64 {
            return Err(CoreError::Http(format!("CF 文件不属于 Minecraft(gameId={game_id})")));
        }
    }
    let got_file = data.get("id").and_then(Value::as_u64);
    let got_mod = data.get("modId").and_then(Value::as_u64);
    if got_file != Some(file_id) || got_mod != Some(mod_id) {
        return Err(CoreError::Http(format!(
            "CF 文件响应 IDs 不一致：期望 modId={mod_id}/fileId={file_id}，实际 modId={got_mod:?}/id={got_file:?}"
        )));
    }
    Ok(map_cf_file(data, mod_id))
}

/// 官方 `GET /v1/mods/{modId}/files`：分页参数是零基偏移 `index`（非 `pageNumber`），
/// 响应 pagination 提供 `totalCount`（无 `totalPages`），上限 `index + pageSize <= 10000`。
fn cf_get_files_with(
    http: &HttpClient,
    key: &str,
    transport: &CfApiTransport,
    mod_id: u64,
    game_version: Option<&str>,
) -> Result<Vec<CFFile>> {
    if mod_id == 0 {
        return Err(CoreError::Http("CurseForge modId 非法".into()));
    }
    const PAGE_SIZE: u32 = 50;
    let mut out = Vec::new();
    let mut version_qs = String::new();
    if let Some(v) = game_version.filter(|s| !s.is_empty()) {
        version_qs = format!("&gameVersion={}", url_encode(v));
    }
    for page in 0..MAX_CF_FILE_PAGES {
        let index = page * PAGE_SIZE;
        if index + PAGE_SIZE > 10_000 {
            break;
        }
        let res: CFPaged<Value> = transport.get_json(
            http,
            key,
            &format!("/mods/{mod_id}/files?index={index}&pageSize={PAGE_SIZE}{version_qs}"),
        )?;
        let total_count = res
            .pagination
            .as_ref()
            .and_then(|p| p.get("totalCount"))
            .and_then(Value::as_u64);
        let count = res.data.len();
        out.extend(res.data.iter().map(|f| map_cf_file(f, mod_id)));
        if count == 0 || (count as u32) < PAGE_SIZE {
            break;
        }
        if let Some(total) = total_count {
            if out.len() as u64 >= total {
                break;
            }
        }
    }
    Ok(out)
}

fn cf_download_url_with(
    http: &HttpClient,
    key: &str,
    transport: &CfApiTransport,
    mod_id: u64,
    file_id: u64,
) -> Result<String> {
    if mod_id == 0 || file_id == 0 {
        return Err(CoreError::Http("CurseForge modId/fileId 非法".into()));
    }
    let env: CFData<Value> =
        transport.get_json(http, key, &cf_download_url_path(mod_id, file_id))?;
    let raw = env
        .data
        .as_str()
        .ok_or_else(|| CoreError::Http("CF download-url 响应缺少 data 字符串".into()))?;
    #[cfg(test)]
    if !transport.production {
        return validate_cf_download_url_for_test(raw);
    }
    validate_cf_download_url(raw)
}

/// CF 官方 `fileName` 只允许合法安全单层名称；绝不合成 `.jar` 文件名。
fn cf_safe_file_name(raw: &str) -> Result<String> {
    if raw.is_empty() || raw.len() > 200 {
        return Err(CoreError::Http("invalid CF API fileName: empty or too long".into()));
    }
    let rel = safe_relative_path(raw)
        .map_err(|_| CoreError::Path(format!("invalid CF API fileName (unsafe): {raw}")))?;
    if rel.components().count() != 1 {
        return Err(CoreError::Path(format!("invalid CF API fileName (must be single layer): {raw}")));
    }
    slash_key(&rel)
}

/// 按 CF 官方项目 classId 与真实文件名扩展名判定内容目录；未知/不匹配一律明确拒绝。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CfContentDir {
    Mods,
    ResourcePacks,
    ShaderPacks,
}

impl CfContentDir {
    fn dir_name(self) -> &'static str {
        match self {
            CfContentDir::Mods => "mods",
            CfContentDir::ResourcePacks => "resourcepacks",
            CfContentDir::ShaderPacks => "shaderpacks",
        }
    }
}

fn cf_content_dir_for(class_id: Option<u64>, file_name: &str) -> Result<CfContentDir> {
    let lower = file_name.to_ascii_lowercase();
    match class_id {
        Some(id) if id == CF_CLASS_MODS as u64 => {
            if lower.ends_with(".jar") {
                Ok(CfContentDir::Mods)
            } else {
                Err(CoreError::Unsupported(format!(
                    "extension mismatch for CF Mods file: {file_name}"
                )))
            }
        }
        Some(id) if id == CF_CLASS_RESOURCE_PACKS as u64 => {
            if lower.ends_with(".zip") {
                Ok(CfContentDir::ResourcePacks)
            } else {
                Err(CoreError::Unsupported(format!(
                    "extension mismatch for CF Resource Packs file: {file_name}"
                )))
            }
        }
        Some(id) if id == CF_CLASS_SHADERS as u64 => {
            if lower.ends_with(".zip") {
                Ok(CfContentDir::ShaderPacks)
            } else {
                Err(CoreError::Unsupported(format!(
                    "extension mismatch for CF Shaders file: {file_name}"
                )))
            }
        }
        Some(other) => Err(CoreError::Unsupported(format!(
            "unsupported CurseForge content classId={other} for {file_name}"
        ))),
        None => Err(CoreError::Http(format!(
            "missing classId: cannot determine real type of {file_name}"
        ))),
    }
}

/// 目标文件（含大小写不敏感冲突）已存在或为链接时一律拒绝覆盖。
fn assert_no_existing_target(dir: &Path, name: &str) -> Result<PathBuf> {
    let dest = contained_join(dir, Path::new(name))?;
    if std::fs::symlink_metadata(&dest).is_ok() {
        return Err(CoreError::Path(format!("target already exists, refusing to overwrite: {name}")));
    }
    let lower = name.to_ascii_lowercase();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().to_ascii_lowercase() == lower {
            return Err(CoreError::Path(format!(
                "target already exists (case-insensitive), refusing to overwrite: {name}"
            )));
        }
    }
    Ok(dest)
}

fn check_api_status(status: u16, endpoint: &str) -> Result<()> {
    if (200..300).contains(&status) {
        return Ok(());
    }
    if status == 403 && endpoint.ends_with("/download-url") {
        return Err(CoreError::Http(
            "HTTP 状态 403 / author denied download-url（作者未授权通过 CurseForge API 分发该文件，或密钥无下载权限；请前往网页下载，绝不猜测或绕过 CDN）".into(),
        ));
    }
    if status == 403 {
        return Err(CoreError::Http(
            "HTTP 状态 403（请确认 API key 有效、已绑定应用且内容获得作者分发授权）".into(),
        ));
    }
    Err(CoreError::Http(format!("HTTP 状态 {status}")))
}

