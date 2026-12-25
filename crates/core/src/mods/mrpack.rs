//! Modrinth `.mrpack` 规范实现：离线检查、分层覆盖、白名单下载、SHA-1/SHA-512/大小流式校验、
//! 隔离 staging 与原子提交/回滚。

use crate::config::{write_json_atomic, InstanceCreate, Store};
use crate::error::{CoreError, Result};
use crate::model::{LoaderType, ModpackMeta, MrpackMeta};
use crate::mods::{download_policy_for, verify_mrpack_file};
use crate::paths::{contained_join, safe_relative_path};
use crate::tasks::TaskContext;
use crate::ziputil::read_manifest_from_zip;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub const MRPACK_INDEX_NAME: &str = "modrinth.index.json";
const MRPACK_MAX_ARCHIVE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MRPACK_MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;
const MRPACK_MAX_FILES: usize = 4000;
const MRPACK_MAX_URL_LEN: usize = 2048;
const MRPACK_MAX_DOWNLOADS: usize = 16;
const MRPACK_MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;
const SAFE_VERSION: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz._+-";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EnvValue {
    Required,
    Optional,
    Unsupported,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MrpackEnv {
    pub client: EnvValue,
    pub server: EnvValue,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MrpackHashes {
    pub sha1: String,
    pub sha512: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MrpackFileRaw {
    pub path: String,
    pub hashes: MrpackHashes,
    pub file_size: u64,
    #[serde(default)]
    pub env: Option<MrpackEnv>,
    #[serde(default)]
    pub optional: bool,
    pub downloads: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MrpackIndexRaw {
    pub format_version: u32,
    pub game: String,
    pub version_id: String,
    pub name: String,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub files: Vec<MrpackFileRaw>,
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct MrpackManifestFile {
    pub path: String,
    pub sha1: String,
    pub sha512: String,
    pub file_size: u64,
    pub downloads: Vec<String>,
    pub optional: bool,
}

#[derive(Debug, Clone)]
pub struct MrpackMetadata {
    pub format_version: u32,
    pub game: String,
    pub version_id: String,
    pub name: String,
    pub summary: Option<String>,
    pub files: Vec<MrpackManifestFile>,
    pub dependencies: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct MrpackLoader {
    pub loader: LoaderType,
    pub loader_version: String,
    pub game_version: String,
}

#[derive(Debug, Clone)]
pub struct MrpackOverrideEntry {
    pub path: String,
    pub layer: &'static str,
    pub zip_index: usize,
    pub size: u64,
}

#[derive(Debug, Clone, Default)]
pub struct MrpackOverridesInfo {
    pub common: bool,
    pub client: bool,
    pub server: bool,
    pub entries: Vec<MrpackOverrideEntry>,
    pub ignored_server_entries: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct MrpackInspection {
    pub file_path: PathBuf,
    pub metadata: MrpackMetadata,
    pub loader: MrpackLoader,
    pub required_files: Vec<MrpackManifestFile>,
    pub optional_files: Vec<MrpackManifestFile>,
    pub skipped_files: Vec<MrpackManifestFile>,
    pub warnings: Vec<String>,
    pub overrides: MrpackOverridesInfo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchiveFingerprint {
    pub size: u64,
    pub mtime_nanos: u128,
    pub ino: u64,
}

pub fn allowed_redirect_hosts_for_first_hop(first_hop_host: &str) -> Vec<String> {
    let host = first_hop_host.to_ascii_lowercase();
    if host == "github.com" {
        return crate::mods::MRPACK_REDIRECT_HOSTS
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
    }
    if crate::mods::MRPACK_FIRST_HOP_HOSTS
        .iter()
        .any(|h| host.eq_ignore_ascii_case(h))
    {
        return vec![host];
    }
    Vec::new()
}

/// 严格 RFC 3986 HTTPS：无 userinfo、无片段、无未编码空格、仅 443、首跳精确域。
pub fn validate_mrpack_download_url(raw: &str, allowed_hosts: &[String]) -> Result<()> {
    if raw.is_empty() || raw.len() > MRPACK_MAX_URL_LEN || raw.contains('#') {
        return Err(CoreError::Http("下载地址不符合严格 HTTPS 格式".into()));
    }
    let parts = crate::http::UrlParts::parse(raw)?;
    if parts.scheme != "https" || parts.port != 443 {
        return Err(CoreError::Http("下载地址必须为标准 HTTPS（443）".into()));
    }
    if !allowed_hosts
        .iter()
        .any(|h| h.eq_ignore_ascii_case(&parts.host))
    {
        return Err(CoreError::Http(format!("不允许的文件下载主机: {}", parts.host)));
    }
    Ok(())
}

#[cfg(unix)]
fn file_ino(meta: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.ino()
}

#[cfg(not(unix))]
fn file_ino(_meta: &std::fs::Metadata) -> u64 {
    0
}

pub fn archive_fingerprint(path: &Path) -> Result<ArchiveFingerprint> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|_| CoreError::Path("整合包文件不存在".into()))?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(CoreError::Path("整合包必须是普通文件，拒绝符号链接".into()));
    }
    if meta.len() > MRPACK_MAX_ARCHIVE_BYTES {
        return Err(CoreError::LimitExceeded("整合包文件过大".into()));
    }
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Ok(ArchiveFingerprint {
        size: meta.len(),
        mtime_nanos,
        ino: file_ino(&meta),
    })
}

pub fn assert_same_archive(path: &Path, expected: &ArchiveFingerprint) -> Result<()> {
    let current = archive_fingerprint(path)?;
    if current != *expected {
        return Err(CoreError::Path("整合包文件在导入过程中发生变化，已中止".into()));
    }
    Ok(())
}

pub fn fingerprint_hex(f: &ArchiveFingerprint) -> String {
    crate::hash::digest_bytes(
        crate::hash::HashAlgorithm::Sha256,
        format!("{}|{}|{}", f.size, f.mtime_nanos, f.ino).as_bytes(),
    )
}

fn valid_version(v: &str) -> bool {
    !v.is_empty() && v.len() <= 96 && v.bytes().all(|b| SAFE_VERSION.as_bytes().contains(&b))
}

/// 仅单测 fixture 允许明文环回下载地址；生产构建中恒为 false。
#[cfg(test)]
pub(crate) fn is_test_only_loopback_url(raw: &str) -> bool {
    crate::http::UrlParts::parse(raw)
        .map(|p| p.is_loopback() && p.scheme == "http")
        .unwrap_or(false)
}

fn validate_mrpack_url(raw: &str) -> Result<()> {
    #[cfg(test)]
    if is_test_only_loopback_url(raw) {
        return Ok(());
    }
    let allowed: Vec<String> = crate::mods::MRPACK_FIRST_HOP_HOSTS
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    validate_mrpack_download_url(raw, &allowed)
}

fn parse_index(raw: &[u8]) -> Result<MrpackIndexRaw> {
    let text = std::str::from_utf8(raw)
        .map_err(|_| CoreError::Zip("modrinth.index.json 必须为 UTF-8".into()))?;
    let index: MrpackIndexRaw = serde_json::from_str(text)
        .map_err(|e| CoreError::Zip(format!("modrinth.index.json 格式无效: {e}")))?;
    if index.format_version != 1 || index.game != "minecraft" {
        return Err(CoreError::Zip("仅支持 formatVersion=1 且 game=minecraft 的 mrpack".into()));
    }
    if index.name.is_empty() || index.name.chars().count() > 256
        || index.version_id.is_empty() || index.version_id.chars().count() > 256
    {
        return Err(CoreError::Zip("modrinth.index.json 名称或版本 ID 非法".into()));
    }
    if index.summary.as_deref().map(|s| s.chars().count() > 4096).unwrap_or(false) {
        return Err(CoreError::Zip("modrinth.index.json summary 过长".into()));
    }
    if index.files.len() > MRPACK_MAX_FILES {
        return Err(CoreError::LimitExceeded("mrpack 文件数量超过上限".into()));
    }
    for (k, v) in &index.dependencies {
        if k.is_empty() || k.len() > 128 || v.is_empty() || v.len() > 128 {
            return Err(CoreError::Zip("dependencies 键值长度非法".into()));
        }
    }
    Ok(index)
}

fn resolve_loader(dependencies: &BTreeMap<String, String>) -> Result<MrpackLoader> {
    let game_version = dependencies
        .get("minecraft")
        .ok_or_else(|| CoreError::Zip("dependencies 必须包含合法的 minecraft 版本".into()))?;
    if !valid_version(game_version) {
        return Err(CoreError::Zip("dependencies.minecraft 版本非法".into()));
    }
    if dependencies.contains_key("quilt-loader") {
        return Err(CoreError::Unsupported("当前启动器不支持 Quilt 加载器".into()));
    }
    let supported = [
        ("fabric-loader", LoaderType::Fabric),
        ("forge", LoaderType::Forge),
        ("neoforge", LoaderType::NeoForge),
    ];
    let mut found: Option<(&str, LoaderType)> = None;
    for key in dependencies.keys() {
        if key == "minecraft" {
            continue;
        }
        match supported.iter().find(|(k, _)| *k == key.as_str()) {
            Some((k, loader)) => {
                if found.is_some() {
                    return Err(CoreError::Zip("整合包声明了多个加载器，拒绝安装".into()));
                }
                found = Some((k, *loader));
            }
            None => {
                return Err(CoreError::Unsupported(format!(
                    "整合包包含未识别的依赖（可能是不支持的加载器）: {key}"
                )));
            }
        }
    }
    match found {
        None => Ok(MrpackLoader {
            loader: LoaderType::Vanilla,
            loader_version: String::new(),
            game_version: game_version.clone(),
        }),
        Some((key, loader)) => {
            let version = &dependencies[key];
            if !valid_version(version) {
                return Err(CoreError::Zip(format!("加载器版本非法: {key}={version}")));
            }
            Ok(MrpackLoader {
                loader,
                loader_version: version.clone(),
                game_version: game_version.clone(),
            })
        }
    }
}

fn classify_files(index: &MrpackIndexRaw, warnings: &mut Vec<String>) -> Result<MrpackMetadata> {
    let mut seen = HashSet::new();
    let mut files = Vec::with_capacity(index.files.len());
    for raw in &index.files {
        let posix = safe_relative_path(&raw.path)
            .map_err(|_| CoreError::Zip(format!("files[].path 不安全: {}", raw.path)))?
            .to_string_lossy()
            .into_owned();
        let key = posix.to_ascii_lowercase();
        if !seen.insert(key) {
            return Err(CoreError::Zip(format!("modrinth.index.json 包含重复路径: {posix}")));
        }
        if !crate::hash::is_valid_hex_digest(crate::hash::HashAlgorithm::Sha1, &raw.hashes.sha1)
            || !crate::hash::is_valid_hex_digest(crate::hash::HashAlgorithm::Sha512, &raw.hashes.sha512)
        {
            return Err(CoreError::Zip(format!("文件 {posix} 缺少有效 SHA-1/SHA-512")));
        }
        if raw.file_size == 0 || raw.file_size > MRPACK_MAX_DOWNLOAD_BYTES {
            return Err(CoreError::Zip(format!("文件 {posix} 大小非法")));
        }
        if raw.downloads.is_empty() || raw.downloads.len() > MRPACK_MAX_DOWNLOADS {
            return Err(CoreError::Zip(format!("文件 {posix} 下载地址数量非法")));
        }
        for url in &raw.downloads {
            validate_mrpack_url(url)?;
        }
        let optional = match raw.env.as_ref().map(|e| e.client) {
            Some(EnvValue::Optional) => true,
            Some(_) => false,
            None => raw.optional,
        };
        if raw.env.is_none() && raw.optional && raw.downloads.len() > 1 {
            warnings.push(format!("旧版 optional 标记文件使用了多个下载源: {posix}"));
        }
        files.push(MrpackManifestFile {
            path: posix,
            sha1: raw.hashes.sha1.to_ascii_lowercase(),
            sha512: raw.hashes.sha512.to_ascii_lowercase(),
            file_size: raw.file_size,
            downloads: raw.downloads.clone(),
            optional,
        });
    }
    Ok(MrpackMetadata {
        format_version: index.format_version,
        game: index.game.clone(),
        version_id: index.version_id.clone(),
        name: index.name.clone(),
        summary: index.summary.clone(),
        files,
        dependencies: index.dependencies.clone(),
    })
}

fn detect_layer(posix: &str, is_dir: bool) -> Option<(&'static str, &str)> {
    for layer in ["overrides", "client-overrides", "server-overrides"] {
        let prefix = format!("{layer}/");
        if let Some(rest) = posix.strip_prefix(&prefix) {
            return Some((layer, rest));
        }
        if is_dir && posix == layer {
            return Some((layer, ""));
        }
    }
    None
}

/// 校验每个覆盖层内部重复/大小写冲突，再按 overrides -> client-overrides 优先级合并。
fn build_overrides(
    entries: &[(usize, String, u64, bool)],
    manifest_files: &[MrpackManifestFile],
) -> Result<MrpackOverridesInfo> {
    let mut layer_files: [HashMap<String, MrpackOverrideEntry>; 3] =
        [HashMap::new(), HashMap::new(), HashMap::new()];
    let mut layer_dirs: [HashSet<String>; 3] = [HashSet::new(), HashSet::new(), HashSet::new()];
    let mut ignored_server_entries = Vec::new();
    let mut has_common = false;
    let mut has_client = false;
    let mut has_server = false;

    for (idx, posix, size, is_dir) in entries {
        let is_dir = *is_dir;
        let Some((layer, dest)) = detect_layer(posix, is_dir) else {
            continue;
        };
        let slot = match layer {
            "overrides" => { has_common = true; 0 }
            "client-overrides" => { has_client = true; 1 }
            _ => { has_server = true; 2 }
        };
        if dest.is_empty() {
            if is_dir {
                layer_dirs[slot].insert(String::new());
            }
            continue;
        }
        let key = dest.to_ascii_lowercase();
        if is_dir {
            layer_dirs[slot].insert(key);
        } else {
            if layer == "server-overrides" {
                ignored_server_entries.push(dest.to_owned());
            }
            if layer_files[slot].insert(
                key.clone(),
                MrpackOverrideEntry { path: dest.to_owned(), layer, zip_index: *idx, size: *size },
            ).is_some() {
                return Err(CoreError::Zip(format!("{layer} 包含重复或大小写冲突条目: {dest}")));
            }
            let mut parent = posix_parent(dest);
            while !parent.is_empty() {
                layer_dirs[slot].insert(parent.to_ascii_lowercase());
                parent = posix_parent(parent);
            }
        }
    }
    for slot in 0..3 {
        for dir in &layer_dirs[slot] {
            if layer_files[slot].contains_key(dir) {
                return Err(CoreError::Zip("覆盖层存在文件与目录冲突".into()));
            }
        }
    }

    // 合并 common / client；client-overrides 覆盖 common 同名项。
    let mut effective: HashMap<String, MrpackOverrideEntry> = HashMap::new();
    for (i, layer) in ["overrides", "client-overrides"].iter().enumerate() {
        for (key, entry) in &layer_files[i] {
            let path = entry.path.clone();
            if effective.contains_key(key) && effective[key].path != path {
                return Err(CoreError::Zip(format!(
                    "overrides 与 client-overrides 存在大小写冲突: {path}"
                )));
            }
            effective.insert(key.clone(), MrpackOverrideEntry {
                path,
                layer,
                zip_index: entry.zip_index,
                size: entry.size,
            });
        }
    }
    // 与下载文件做全路径冲突检查（大小写不敏感）。
    let mut all_files: HashMap<String, String> = HashMap::new();
    let mut all_dirs: HashSet<String> = HashSet::new();
    for f in manifest_files {
        let key = f.path.to_ascii_lowercase();
        if let Some(prev) = all_files.get(&key) {
            if prev != &f.path {
                return Err(CoreError::Zip(format!("安装内容存在大小写冲突: {prev} / {}", f.path)));
            }
        }
        all_files.insert(key, f.path.clone());
        let mut parent = posix_parent(&f.path);
        while !parent.is_empty() {
            all_dirs.insert(parent.to_ascii_lowercase());
            parent = posix_parent(parent);
        }
    }
    for entry in effective.values() {
        let key = entry.path.to_ascii_lowercase();
        if let Some(prev) = all_files.get(&key) {
            if prev != &entry.path {
                return Err(CoreError::Zip(format!(
                    "安装内容存在大小写冲突: {prev} / {}", entry.path
                )));
            }
        }
        all_files.insert(key, entry.path.clone());
        let mut parent = posix_parent(&entry.path);
        while !parent.is_empty() {
            all_dirs.insert(parent.to_ascii_lowercase());
            parent = posix_parent(parent);
        }
    }
    for i in 0..2 {
        for dir in &layer_dirs[i] {
            all_dirs.insert(dir.clone());
        }
    }
    for dir in all_dirs {
        if all_files.contains_key(&dir) {
            return Err(CoreError::Zip(format!("安装内容存在文件与目录冲突: {dir}")));
        }
    }

    let mut entries: Vec<MrpackOverrideEntry> = effective.into_values().collect();
    entries.sort_by(|a, b| a.layer.cmp(b.layer).then_with(|| a.path.cmp(&b.path)));
    Ok(MrpackOverridesInfo {
        common: has_common,
        client: has_client,
        server: has_server,
        entries,
        ignored_server_entries,
    })
}

fn posix_parent(path: &str) -> &str {
    match path.rfind('/') {
        Some(i) => &path[..i],
        None => "",
    }
}

/// 本地离线检查 .mrpack：不联网、不写盘；校验全归档条目、压缩炸弹、清单与所有冲突。
pub fn inspect_mrpack(path: &Path) -> Result<MrpackInspection> {
    let fingerprint = archive_fingerprint(path)?;
    let mut archive = crate::mods::cf_zip::open_archive(path)?;
    let entries = crate::mods::cf_zip::validate_all_entries(&mut archive)?;
    let raw = read_manifest_from_zip(&mut archive, MRPACK_INDEX_NAME, MRPACK_MAX_MANIFEST_BYTES)?;
    let index = parse_index(&raw)?;
    let loader = resolve_loader(&index.dependencies)?;
    let mut warnings = Vec::new();
    let metadata = classify_files(&index, &mut warnings)?;
    let overrides = build_overrides(&entries, &metadata.files)?;
    let mut required_files = Vec::new();
    let mut optional_files = Vec::new();
    let mut skipped_files = Vec::new();
    for f in metadata.files.clone() {
        // Env 严格 schema 已在 serde 中确保 client/server 均存在；unsupported 永不安装。
        if raw_is_unsupported(&index, &f.path) {
            skipped_files.push(f);
        } else if f.optional {
            optional_files.push(f);
        } else {
            required_files.push(f);
        }
    }
    assert_same_archive(path, &fingerprint)?;
    Ok(MrpackInspection {
        file_path: path.to_path_buf(),
        metadata: MrpackMetadata {
            files: [required_files.clone(), optional_files.clone(), skipped_files.clone()]
                .concat(),
            ..metadata
        },
        loader,
        required_files,
        optional_files,
        skipped_files,
        warnings,
        overrides,
    })
}

fn raw_is_unsupported(index: &MrpackIndexRaw, posix: &str) -> bool {
    index.files.iter().any(|f| f.path == posix && f.env.as_ref().map(|e| e.client == EnvValue::Unsupported).unwrap_or(false))
}

pub fn select_optional_files(
    inspection: &MrpackInspection,
    selected: &[String],
) -> Result<Vec<MrpackManifestFile>> {
    let by_path: HashMap<&str, &MrpackManifestFile> = inspection
        .optional_files
        .iter()
        .map(|f| (f.path.as_str(), f))
        .collect();
    let mut chosen: HashMap<String, MrpackManifestFile> = HashMap::new();
    for raw in selected {
        let f = by_path.get(raw.as_str()).ok_or_else(|| {
            CoreError::Http(format!("未知的可选文件路径: {raw}"))
        })?;
        chosen.insert(f.path.clone(), (*f).clone());
    }
    let mut out: Vec<_> = chosen.into_values().collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

fn ensure_dir_chain(root: &Path, parent: &Path, created: &mut Vec<PathBuf>) -> Result<()> {
    let mut stack = Vec::new();
    let mut cur = parent;
    while cur != root && cur.starts_with(root) {
        match std::fs::symlink_metadata(cur) {
            Ok(m) if m.file_type().is_dir() => break,
            Ok(_) => return Err(CoreError::Path("目录链包含符号链接或非目录".into())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                stack.push(cur.to_path_buf());
                match cur.parent() {
                    Some(p) => cur = p,
                    None => break,
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
    for p in stack.into_iter().rev() {
        std::fs::create_dir(&p)?;
        created.push(p);
    }
    Ok(())
}

fn rel_from_posix(rel: &str) -> Result<PathBuf> {
    safe_relative_path(rel).map_err(|_| CoreError::Zip(format!("安装路径不安全: {rel}")))
}

fn download_manifest_files(
    http: &Arc<crate::http::HttpClient>,
    files: &[MrpackManifestFile],
    work: &Path,
    ctx: &TaskContext,
) -> Result<u64> {
    let total_bytes: u64 = files.iter().map(|f| f.file_size).sum();
    let mut done_bytes = 0u64;
    let mut created_dirs = Vec::new();
    for file in files {
        ctx.check_cancelled()?;
        let rel = rel_from_posix(&file.path)?;
        let dest = contained_join(work, &rel)?;
        ensure_dir_chain(work, dest.parent().unwrap_or(work), &mut created_dirs)?;
        if let Ok(meta) = std::fs::symlink_metadata(&dest) {
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return Err(CoreError::Path(format!("下载目标不是普通文件: {}", file.path)));
            }
            std::fs::remove_file(&dest)?;
        }
        let mut last_err: Option<CoreError> = None;
        for url in &file.downloads {
            ctx.check_cancelled()?;
            validate_mrpack_url(url)?;
            let initial = crate::http::UrlParts::parse(url)?;
            #[cfg(test)]
            let test_loopback = is_test_only_loopback_url(url);
            #[cfg(not(test))]
            let test_loopback = false;
            if !test_loopback {
                let _ = download_policy_for(&initial)?;
            }
            let res = crate::mods::download_verified_impl(
                http,
                url,
                &dest,
                work,
                &file.sha1,
                file.file_size,
                &ctx.cancel_flag(),
                test_loopback,
                |done, _| ctx.progress(done_bytes.saturating_add(done), total_bytes),
            )
            .and_then(|_| verify_mrpack_file(&dest, &file.sha1, &file.sha512, file.file_size));
            match res {
                Ok(()) => {
                    last_err = None;
                    break;
                }
                Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
                Err(e) => {
                    let _ = std::fs::remove_file(&dest);
                    last_err = Some(e);
                }
            }
        }
        if let Some(e) = last_err {
            return Err(CoreError::Http(format!(
                "文件 {} 全部候选地址下载/校验失败: {}",
                file.path, e
            )));
        }
        done_bytes = done_bytes.saturating_add(file.file_size);
        ctx.progress(done_bytes, total_bytes);
    }
    Ok(done_bytes)
}

/// 提取指定覆盖层（仅 effective entries），再次校验全归档，路径/链接/大小失败即回滚本次写入。
fn extract_layer(
    zip_path: &Path,
    layer: &'static str,
    work: &Path,
    wanted: &[&MrpackOverrideEntry],
    ctx: &TaskContext,
) -> Result<usize> {
    let wanted_indexes: HashSet<usize> = wanted.iter().map(|e| e.zip_index).collect();
    if wanted_indexes.is_empty() {
        return Ok(0);
    }
    let mut archive = crate::mods::cf_zip::open_archive(zip_path)?;
    let entries = crate::mods::cf_zip::validate_all_entries(&mut archive)?;
    let mut created_dirs = Vec::new();
    let mut written = Vec::new();
    let res = (|| -> Result<usize> {
        let mut count = 0usize;
        for (idx, posix, expected_size, is_dir) in entries {
            ctx.check_cancelled()?;
            if is_dir || !wanted_indexes.contains(&idx) {
                continue;
            }
            let Some((found_layer, dest_rel)) = detect_layer(&posix, false) else {
                continue;
            };
            if found_layer != layer {
                continue;
            }
            let rel = rel_from_posix(dest_rel)?;
            let dest = contained_join(work, &rel)?;
            ensure_dir_chain(work, dest.parent().unwrap_or(work), &mut created_dirs)?;
            if let Ok(meta) = std::fs::symlink_metadata(&dest) {
                if meta.file_type().is_symlink()
                    || !meta.file_type().is_file()
                    || crate::mods::is_hardlink(&meta)
                {
                    return Err(CoreError::Path(format!("覆盖目标为链接或非普通文件: {dest_rel}")));
                }
            }
            let mut entry = archive.by_index(idx).map_err(|e| CoreError::Zip(e.to_string()))?;
            let mut tmp = dest.clone();
            tmp.set_file_name(format!(
                ".{}.{}.mrpackpart",
                dest.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "f".into()),
                idx
            ));
            let mut done = 0u64;
            {
                let mut out = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
                let mut buf = [0u8; 64 * 1024];
                loop {
                    let n = entry.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    done += n as u64;
                    if done > expected_size {
                        let _ = std::fs::remove_file(&tmp);
                        return Err(CoreError::Zip("覆盖条目实际大小超过声明".into()));
                    }
                    out.write_all(&buf[..n])?;
                }
                out.flush()?;
            }
            if done != expected_size {
                let _ = std::fs::remove_file(&tmp);
                return Err(CoreError::Zip("覆盖条目大小校验失败".into()));
            }
            if let Ok(after) = std::fs::symlink_metadata(&dest) {
                if after.file_type().is_symlink()
                    || !after.file_type().is_file()
                    || crate::mods::is_hardlink(&after)
                {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(CoreError::Path("覆盖目标在写入期间变为链接".into()));
                }
            }
            std::fs::rename(&tmp, &dest)?;
            written.push(dest);
            count += 1;
            ctx.message(format!("解压覆盖文件 {count}/{}", wanted.len()));
        }
        Ok(count)
    })();
    if res.is_err() {
        for f in written.into_iter().rev() {
            let _ = std::fs::remove_file(f);
        }
        for d in created_dirs.into_iter().rev() {
            let _ = std::fs::remove_dir(d);
        }
    }
    res
}

#[cfg(unix)]
pub(crate) fn device_id(path: &Path) -> Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(std::fs::metadata(path)?.dev())
}

#[cfg(not(unix))]
pub(crate) fn device_id(_path: &Path) -> Result<u64> {
    Ok(0)
}

pub(crate) fn create_stage_root(store: &Store) -> Result<PathBuf> {
    let parent = store.paths().temp_dir();
    std::fs::create_dir_all(&parent)?;
    let meta = std::fs::symlink_metadata(&parent)?;
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return Err(CoreError::Path("staging 父目录不是普通目录".into()));
    }
    let real_parent = parent.canonicalize()?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    for seq in 0..64u64 {
        let candidate = parent.join(format!(
            ".mrpack-stage-{}-{nanos:x}-{seq:x}",
            std::process::id()
        ));
        match std::fs::create_dir(&candidate) {
            Ok(()) => {
                let real = candidate.canonicalize()?;
                if !real.starts_with(&real_parent) || real == real_parent {
                    let _ = std::fs::remove_dir_all(&candidate);
                    return Err(CoreError::Path("staging 目录逃逸出允许范围".into()));
                }
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(CoreError::Io(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "无法创建隔离 staging 目录",
    )))
}

/// 显式导入：下载+提取全部在隔离 staging 完成，成功后原子提交新实例目录；失败/取消完全回滚。
pub fn import_mrpack_into_new_instance(
    store: &Store,
    http: &Arc<crate::http::HttpClient>,
    zip_path: &Path,
    fingerprint: &ArchiveFingerprint,
    inspection: &MrpackInspection,
    detail: &crate::mods::MrpackPickDetail,
    selected_optional: &[MrpackManifestFile],
    ctx: &TaskContext,
) -> Result<()> {
    ctx.check_cancelled()?;
    assert_same_archive(zip_path, fingerprint)?;
    let name: String = if detail.name.trim().is_empty() {
        "Imported Modpack".into()
    } else {
        detail.name.chars().take(50).collect()
    };
    let inst = store.create_instance(InstanceCreate {
        name,
        version_id: inspection.loader.game_version.clone(),
        loader: inspection.loader.loader,
        loader_version: if inspection.loader.loader_version.is_empty() {
            None
        } else {
            Some(inspection.loader.loader_version.clone())
        },
        game_dir_mode: "isolated".into(),
        ..Default::default()
    })?;
    let inst_dir = store.paths().instance_dir(&inst.id)?;
    let res = (|| -> Result<()> {
        let game_dir = contained_join(&inst_dir, Path::new("game"))?;
        let stage_root = create_stage_root(store)?;
        let commit_result = (|| -> Result<()> {
            ctx.check_cancelled()?;
            let work = stage_root.join("work");
            std::fs::create_dir(&work)?;
            if device_id(&work)? != device_id(inst_dir.parent().unwrap_or(&work))? {
                return Err(CoreError::Io(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    "staging 与目标实例不在同一文件系统，无法原子提交",
                )));
            }
            let mut files = inspection.required_files.clone();
            files.extend_from_slice(selected_optional);
            ctx.message("下载必需文件并校验 SHA-1 / SHA-512 / 大小…");
            download_manifest_files(http, &files, &work, ctx)?;

            assert_same_archive(zip_path, fingerprint)?;
            let common: Vec<&MrpackOverrideEntry> = inspection
                .overrides
                .entries
                .iter()
                .filter(|e| e.layer == "overrides")
                .collect();
            let client: Vec<&MrpackOverrideEntry> = inspection
                .overrides
                .entries
                .iter()
                .filter(|e| e.layer == "client-overrides")
                .collect();
            let mut applied = 0usize;
            applied += extract_layer(zip_path, "overrides", &work, &common, ctx)?;
            applied += extract_layer(zip_path, "client-overrides", &work, &client, ctx)?;
            if applied != inspection.overrides.entries.len() {
                return Err(CoreError::Zip("覆盖层文件数量与检查结果不一致".into()));
            }
            assert_same_archive(zip_path, fingerprint)?;
            ctx.check_cancelled()?;

            // 原子提交：目标 game 目录必须为空且无符号链接；用 staging/work 替换。
            let game_meta = std::fs::symlink_metadata(&game_dir)?;
            if game_meta.file_type().is_symlink()
                || !game_meta.file_type().is_dir()
                || std::fs::read_dir(&game_dir)?.next().is_some()
            {
                return Err(CoreError::Path("目标游戏目录非空或不是普通目录，拒绝覆盖".into()));
            }
            ctx.message("原子提交新游戏目录…");
            std::fs::remove_dir(&game_dir)?;
            if let Err(e) = std::fs::rename(&work, &game_dir) {
                if std::fs::symlink_metadata(&game_dir).is_err() {
                    let _ = std::fs::create_dir(&game_dir);
                }
                return Err(e.into());
            }

            let mut meta = store.instance(&inst.id)?;
            meta.modpack = Some(ModpackMeta {
                source: Some("modrinth".into()),
                name: detail.name.clone(),
                version: inspection.loader.game_version.clone(),
                project_id: None,
                file_id: None,
                // mrpack 无 CF 数字 ID，留空避免伪造；真实路径/数量见 appliedOverrides/skippedFiles。
                required_files: Vec::new(),
                mrpack: Some(MrpackMeta {
                    game_version: inspection.loader.game_version.clone(),
                    loader_version: if inspection.loader.loader_version.is_empty() {
                        None
                    } else {
                        Some(inspection.loader.loader_version.clone())
                    },
                    required_files: Vec::new(),
                    optional_installed: selected_optional.iter().map(|f| f.path.clone()).collect(),
                    skipped_files: detail.skipped_files.clone(),
                    applied_overrides: detail.overrides.clone(),
                }),
            });
            write_json_atomic(&store.paths().instance_config(&inst.id)?, &meta)?;
            ctx.progress(100, 100);
            Ok(())
        })();
        let _ = std::fs::remove_dir_all(&stage_root);
        commit_result
    })();
    if res.is_err() {
        // 仅回滚本次新建实例目录；旧实例/共享数据完全不受影响。
        let _ = std::fs::remove_dir_all(&inst_dir);
    }
    res
}
