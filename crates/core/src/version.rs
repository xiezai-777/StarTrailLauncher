//! Minecraft 版本 JSON 解析、继承链合并、规则/参数评估与 classpath/原生库解析。
//!
//! 与参考实现保持行为一致：Mojang 官方版本 JSON、Fabric profile JSON 以及
//! 1.7/1.12 等旧版混合字符串/对象字段均可解析；所有路径均经安全白名单校验。

use crate::error::{CoreError, Result};
use crate::paths::{contained_join, safe_instance_id, safe_relative_path, LauncherPaths};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const DEFAULT_MOJANG_LIBRARIES: &str = "https://libraries.minecraft.net/";
const MAX_RULE_REGEX_LEN: usize = 256;
const MAX_OS_VERSION_LEN: usize = 256;

/// 规则评估上下文；默认模拟 Windows x64 + 自定义分辨率。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionContext {
    pub os: String,
    pub arch: String,
    pub os_version: String,
    pub features: BTreeMap<String, bool>,
}

impl Default for VersionContext {
    fn default() -> Self {
        let mut features = BTreeMap::new();
        features.insert("has_custom_resolution".into(), true);
        features.insert("is_demo_user".into(), false);
        Self {
            os: "windows".into(),
            arch: "x64".into(),
            os_version: "10.0.19045".into(),
            features,
        }
    }
}

impl VersionContext {
    /// 从实际 JVM 信息构造上下文（供启动器使用，规则与安装器共用同一套逻辑）。
    pub fn from_java(os: &str, arch: &str, os_version: &str, features: BTreeMap<String, bool>) -> Self {
        Self {
            os: normalize_os(os),
            arch: normalize_arch(arch),
            os_version: os_version.to_owned(),
            features,
        }
    }
}

pub fn normalize_os(raw: &str) -> String {
    match raw.to_ascii_lowercase().as_str() {
        "win32" | "windows" => "windows".into(),
        "darwin" | "osx" | "macos" => "osx".into(),
        other => other.to_owned(),
    }
}

pub fn normalize_arch(raw: &str) -> String {
    match raw.to_ascii_lowercase().as_str() {
        "ia32" | "x86" | "32" => "x86".into(),
        "amd64" | "x64" | "x86_64" | "64" => "x64".into(),
        "arm64" | "aarch64" => "arm64".into(),
        other => other.to_owned(),
    }
}

/// 平台对应的原生库扩展名。
pub fn native_extensions_for(os: &str) -> Vec<String> {
    match normalize_os(os).as_str() {
        "windows" => vec![".dll".into()],
        "osx" => vec![".dylib".into(), ".jnilib".into(), ".so".into()],
        _ => vec![".so".into()],
    }
}

/// 旧版版本 JSON 中 `${arch}` 占位符使用 32/64，现代版本使用 x86/x64/arm64。
pub fn native_arch_token(context: &VersionContext, legacy: bool) -> String {
    let arch = normalize_arch(&context.arch);
    if legacy {
        return if arch == "x86" { "32".into() } else { "64".into() };
    }
    match arch.as_str() {
        "x86" => "x86".into(),
        "arm64" => "arm64".into(),
        _ => "x64".into(),
    }
}

/// 下载描述符；兼容 Mojang `downloads` 对象与 Fabric/旧版顶层 `sha1`/`size`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DownloadDescriptor {
    pub url: String,
    pub path: Option<String>,
    pub id: Option<String>,
    pub sha1: Option<String>,
    pub size: Option<u64>,
}

fn deserialize_download_descriptor<'de, D>(d: D) -> std::result::Result<Option<DownloadDescriptor>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(d)?;
    match value {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(url)) => Ok(Some(DownloadDescriptor {
            url,
            ..Default::default()
        })),
        Some(v) => serde_json::from_value(v).map(Some).map_err(serde::de::Error::custom),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AssetIndexSpec {
    pub id: String,
    pub url: String,
    pub sha1: Option<String>,
    pub size: Option<u64>,
}

fn deserialize_asset_index<'de, D>(d: D) -> std::result::Result<Option<AssetIndexSpec>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(d)?;
    match value {
        None | Some(serde_json::Value::Null) => Ok(None),
        // 某些旧版/第三方派生 JSON 仅给出字符串 asset index id。
        Some(serde_json::Value::String(id)) => Ok(Some(AssetIndexSpec {
            id,
            ..Default::default()
        })),
        Some(v) => serde_json::from_value(v).map(Some).map_err(serde::de::Error::custom),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JavaVersionSpec {
    pub component: Option<String>,
    pub major_version: Option<u32>,
}

fn deserialize_java_version<'de, D>(d: D) -> std::result::Result<Option<JavaVersionSpec>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(d)?;
    match value {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::Number(n)) => Ok(Some(JavaVersionSpec {
            component: None,
            major_version: n.as_u64().and_then(|v| u32::try_from(v).ok()),
        })),
        Some(serde_json::Value::String(s)) => {
            let major = s.split(|c: char| !c.is_ascii_digit()).find(|p| !p.is_empty())
                .and_then(|p| p.parse::<u32>().ok());
            Ok(Some(JavaVersionSpec { component: None, major_version: major }))
        }
        Some(v) => serde_json::from_value(v).map(Some).map_err(serde::de::Error::custom),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LoggingClient {
    pub argument: String,
    #[serde(deserialize_with = "deserialize_logging_file", default)]
    pub file: DownloadDescriptor,
}

fn deserialize_logging_file<'de, D>(d: D) -> std::result::Result<DownloadDescriptor, D::Error>
where
    D: Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(d)?;
    match value {
        serde_json::Value::String(url) => Ok(DownloadDescriptor { url, ..Default::default() }),
        serde_json::Value::Null => Ok(DownloadDescriptor::default()),
        v => serde_json::from_value(v).map_err(serde::de::Error::custom),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LoggingSpec {
    pub client: Option<LoggingClient>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DownloadsSpec {
    #[serde(deserialize_with = "deserialize_download_descriptor", default)]
    pub client: Option<DownloadDescriptor>,
    #[serde(deserialize_with = "deserialize_download_descriptor", default)]
    pub server: Option<DownloadDescriptor>,
    #[serde(rename = "client-mappings", deserialize_with = "deserialize_download_descriptor", default)]
    pub client_mappings: Option<DownloadDescriptor>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OsRule {
    pub name: Option<String>,
    pub arch: Option<String>,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuleSpec {
    pub action: String,
    pub os: Option<OsRule>,
    pub features: Option<BTreeMap<String, bool>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExtractSpec {
    pub exclude: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryDownloads {
    #[serde(deserialize_with = "deserialize_download_descriptor", default)]
    pub artifact: Option<DownloadDescriptor>,
    #[serde(default)]
    pub classifiers: BTreeMap<String, DownloadDescriptor>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LibrarySpec {
    pub name: String,
    pub downloads: Option<LibraryDownloads>,
    pub natives: Option<BTreeMap<String, String>>,
    pub rules: Vec<RuleSpec>,
    pub extract: Option<ExtractSpec>,
    pub url: Option<String>,
    pub sha1: Option<String>,
    pub size: Option<u64>,
}

/// 参数条目：字符串或带规则的对象；value 可为单个字符串或数组。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ArgumentValue {
    One(String),
    Many(Vec<String>),
}

impl ArgumentValue {
    pub fn into_vec(self) -> Vec<String> {
        match self {
            ArgumentValue::One(s) => vec![s],
            ArgumentValue::Many(v) => v,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArgumentRule {
    #[serde(default)]
    pub rules: Vec<RuleSpec>,
    pub value: ArgumentValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ArgumentEntry {
    Text(String),
    Rule(ArgumentRule),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ArgumentsSpec {
    pub game: Vec<ArgumentEntry>,
    pub jvm: Vec<ArgumentEntry>,
}

fn deserialize_arguments<'de, D>(d: D) -> std::result::Result<Option<ArgumentsSpec>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(d)?;
    match value {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) => Ok(Some(ArgumentsSpec {
            game: vec![ArgumentEntry::Text(s)],
            jvm: Vec::new(),
        })),
        Some(v) => serde_json::from_value(v).map(Some).map_err(serde::de::Error::custom),
    }
}

/// 解析实际 Mojang/Fabric/旧版版本 JSON（字段大体兼容 `model::VersionJson` 但类型更严格）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VersionJson {
    pub id: String,
    #[serde(rename = "type")]
    pub release_type: Option<String>,
    pub inherits_from: Option<String>,
    pub jar: Option<String>,
    pub main_class: Option<String>,
    pub minecraft_version: Option<String>,
    #[serde(deserialize_with = "deserialize_java_version", default)]
    pub java_version: Option<JavaVersionSpec>,
    #[serde(deserialize_with = "deserialize_asset_index", default)]
    pub asset_index: Option<AssetIndexSpec>,
    pub assets: Option<String>,
    pub downloads: Option<DownloadsSpec>,
    pub libraries: Vec<LibrarySpec>,
    #[serde(deserialize_with = "deserialize_arguments", default)]
    pub arguments: Option<ArgumentsSpec>,
    pub minecraft_arguments: Option<String>,
    pub logging: Option<LoggingSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedVersion {
    pub id: String,
    pub jar_id: String,
    pub main_class: String,
    pub release_type: String,
    pub java_major: Option<u32>,
    pub asset_index: AssetIndexSpec,
    pub assets: String,
    pub logging: Option<LoggingClient>,
    pub game_arguments: Vec<String>,
    pub jvm_arguments: Vec<String>,
    pub libraries: Vec<LibrarySpec>,
    pub chain: Vec<VersionJson>,
}

pub fn parse_version_json(bytes: &[u8]) -> Result<VersionJson> {
    if bytes.len() as u64 > crate::constants::MAX_JSON_BYTES {
        return Err(CoreError::LimitExceeded("版本 JSON 超过上限".into()));
    }
    let v: VersionJson = serde_json::from_slice(bytes)?;
    Ok(v)
}

pub fn version_json_path(paths: &LauncherPaths, version_id: &str) -> Result<PathBuf> {
    let id = safe_instance_id(version_id)?;
    let dir = contained_join(&paths.versions_dir(), Path::new(&id))?;
    Ok(dir.join(format!("{id}.json")))
}

pub fn read_version_json(paths: &LauncherPaths, version_id: &str) -> Result<VersionJson> {
    let path = version_json_path(paths, version_id)?;
    let bytes = std::fs::read(&path)?;
    let mut parsed = parse_version_json(&bytes)?;
    if parsed.id.is_empty() {
        parsed.id = version_id.to_owned();
    }
    if parsed.id != version_id {
        return Err(CoreError::Path("版本 JSON 的 id 与文件名不一致".into()));
    }
    Ok(parsed)
}

/// 原子发布版本 JSON；绝不删除已存在的目标文件（失败仅清理临时文件）。
pub fn publish_version_json(paths: &LauncherPaths, json: &VersionJson) -> Result<()> {
    let id = safe_instance_id(&json.id)?;
    let path = version_json_path(paths, &id)?;
    let bytes = serde_json::to_vec_pretty(json)?;
    atomic_write(&path, &bytes)
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().ok_or_else(|| CoreError::Path("路径缺少父目录".into()))?;
    std::fs::create_dir_all(parent)?;
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    let tmp = parent.join(format!(
        ".{name}.{}.{}.{}.tmp",
        std::process::id(),
        crate::tasks::now_millis(),
        seq
    ));
    let result = (|| -> Result<()> {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        use std::io::Write;
        f.write_all(bytes)?;
        f.flush()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        drop(f);
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// 精确原生库目录：`versions/<resolved.id>/natives`。
pub fn version_natives_dir(paths: &LauncherPaths, version_id: &str) -> Result<PathBuf> {
    let id = safe_instance_id(version_id)?;
    let base = contained_join(&paths.versions_dir(), Path::new(&id))?;
    contained_join(&base, Path::new("natives"))
}

/// 原生库 JAR 缓存目录，与普通 libraries 目录严格分离。
pub fn native_jars_cache_dir(paths: &LauncherPaths) -> Result<PathBuf> {
    contained_join(&paths.temp_dir(), Path::new("native-jars"))
}

pub fn asset_index_path(paths: &LauncherPaths, index_id: &str) -> Result<PathBuf> {
    let rel = safe_relative_path(index_id)?;
    let mut rel_str = rel.to_string_lossy().into_owned();
    if !rel_str.ends_with(".json") {
        rel_str.push_str(".json");
    }
    let base = contained_join(&paths.assets_dir(), Path::new("indexes"))?;
    contained_join(&base, Path::new(&rel_str))
}

pub fn log_config_path(paths: &LauncherPaths, file_id: &str) -> Result<PathBuf> {
    let rel = safe_relative_path(file_id)?;
    let base = contained_join(&paths.assets_dir(), Path::new("log_configs"))?;
    contained_join(&base, &rel)
}

pub fn asset_object_path(paths: &LauncherPaths, hash: &str) -> Result<PathBuf> {
    if !crate::hash::is_valid_hex_digest(crate::hash::HashAlgorithm::Sha1, hash) {
        return Err(CoreError::Path("资源对象哈希格式非法".into()));
    }
    let base = contained_join(&paths.assets_dir(), Path::new("objects"))?;
    let prefix = contained_join(&base, Path::new(&hash[..2]))?;
    contained_join(&prefix, Path::new(hash))
}

pub fn legacy_virtual_dir(paths: &LauncherPaths) -> Result<PathBuf> {
    let virtual_root = contained_join(&paths.assets_dir(), Path::new("virtual"))?;
    contained_join(&virtual_root, Path::new("legacy"))
}

/// 按 OS / 架构 / 特性 / OS 版本正则评估 Mojang 规则。
pub fn rules_allow(rules: &[RuleSpec], context: &VersionContext) -> bool {
    if rules.is_empty() {
        return true;
    }
    let target_os = normalize_os(&context.os);
    let arch = normalize_arch(&context.arch);
    let os_version = context.os_version.as_str();
    let mut allowed = false;
    for rule in rules {
        if let Some(os) = &rule.os {
            if let Some(name) = &os.name {
                if normalize_os(name) != target_os {
                    continue;
                }
            }
            if let Some(req_arch) = &os.arch {
                let req = normalize_arch(req_arch);
                if req != arch {
                    // Mojang 规则：Windows ARM64 可运行 x64 Java。
                    if !(arch == "arm64" && req == "x64" && target_os == "windows") {
                        continue;
                    }
                }
            }
            if let Some(pattern) = &os.version {
                let hay = if os_version.len() > MAX_OS_VERSION_LEN {
                    &os_version[..MAX_OS_VERSION_LEN]
                } else {
                    os_version
                };
                if !regex_is_match(pattern, hay) {
                    continue;
                }
            }
        }
        if let Some(features) = &rule.features {
            let mut ok = true;
            for (raw_key, expected) in features {
                let (negated, key) = match raw_key.strip_prefix('!') {
                    Some(k) => (true, k),
                    None => (false, raw_key.as_str()),
                };
                let actual = context.features.get(key).copied().unwrap_or(false);
                let want = if negated { !*expected } else { *expected };
                if actual != want {
                    ok = false;
                    break;
                }
            }
            if !ok {
                continue;
            }
        }
        allowed = rule.action.eq_ignore_ascii_case("allow");
    }
    allowed
}

/// 引号感知的旧版 `minecraftArguments` 分词器。
pub fn tokenize_args(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for ch in raw.chars() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                cur.push(ch);
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            started = true;
            continue;
        }
        if ch.is_whitespace() {
            if started {
                out.push(std::mem::take(&mut cur));
                started = false;
            }
            continue;
        }
        cur.push(ch);
        started = true;
    }
    if started {
        out.push(cur);
    }
    out
}

pub fn expand_arguments(
    entries: Option<&[ArgumentEntry]>,
    legacy: Option<&str>,
    context: &VersionContext,
) -> Vec<String> {
    if let Some(entries) = entries {
        let mut out = Vec::new();
        for entry in entries {
            let (rules, values) = match entry {
                ArgumentEntry::Text(s) => (&[] as &[RuleSpec], vec![s.clone()]),
                ArgumentEntry::Rule(r) => (r.rules.as_slice(), r.value.clone().into_vec()),
            };
            if !rules_allow(rules, context) {
                continue;
            }
            out.extend(values);
        }
        out
    } else if let Some(raw) = legacy {
        tokenize_args(raw.trim())
    } else {
        Vec::new()
    }
}

/// 合并 base→child 有序版本链，保持子版本覆盖标量、依赖按坐标子优先去重。
pub fn merge_version_chain(chain: &[VersionJson], id: &str, context: &VersionContext) -> Result<ResolvedVersion> {
    if chain.is_empty() {
        return Err(CoreError::Http("无法解析版本配置".into()));
    }
    let mut merged = VersionJson {
        id: id.to_owned(),
        ..Default::default()
    };
    for json in chain {
        if json.release_type.is_some() { merged.release_type = json.release_type.clone(); }
        if json.inherits_from.is_some() { merged.inherits_from = json.inherits_from.clone(); }
        if json.jar.is_some() { merged.jar = json.jar.clone(); }
        if json.main_class.is_some() { merged.main_class = json.main_class.clone(); }
        if json.minecraft_version.is_some() { merged.minecraft_version = json.minecraft_version.clone(); }
        if json.java_version.is_some() { merged.java_version = json.java_version.clone(); }
        if json.asset_index.is_some() { merged.asset_index = json.asset_index.clone(); }
        if json.assets.is_some() { merged.assets = json.assets.clone(); }
        if json.downloads.is_some() { merged.downloads = json.downloads.clone(); }
        if json.arguments.is_some() { merged.arguments = json.arguments.clone(); }
        if json.minecraft_arguments.is_some() { merged.minecraft_arguments = json.minecraft_arguments.clone(); }
        if json.logging.is_some() { merged.logging = json.logging.clone(); }
    }

    let mut game_entries: Vec<ArgumentEntry> = Vec::new();
    let mut jvm_entries: Vec<ArgumentEntry> = Vec::new();
    let mut legacy_game: Option<Vec<String>> = None;
    let last = chain.len().saturating_sub(1);
    for (idx, json) in chain.iter().enumerate() {
        let modern = json.arguments.as_ref().map(|a| !a.game.is_empty() || !a.jvm.is_empty()).unwrap_or(false);
        if let Some(raw) = &json.minecraft_arguments {
            if !modern {
                legacy_game = Some(expand_arguments(None, Some(raw), context));
                if idx == last {
                    // legacy 子版本替换之前累积的现代参数。
                    game_entries.clear();
                    jvm_entries.clear();
                }
            }
        }
        if let Some(args) = &json.arguments {
            game_entries.extend(args.game.iter().cloned());
            jvm_entries.extend(args.jvm.iter().cloned());
        }
    }
    let mut game_arguments = legacy_game.unwrap_or_default();
    game_arguments.extend(expand_arguments(Some(&game_entries), None, context));
    let jvm_arguments = expand_arguments(Some(&jvm_entries), None, context);

    let mut libraries = Vec::new();
    let mut seen = BTreeSet::new();
    for json in chain.iter().rev() {
        for lib in &json.libraries {
            if !rules_allow(&lib.rules, context) {
                continue;
            }
            if !lib.name.is_empty() && seen.insert(lib.name.clone()) {
                libraries.push(lib.clone());
            }
        }
    }

    let jar_id = chain.iter().fold(chain[0].id.clone(), |acc, j| j.jar.clone().unwrap_or(acc));
    let main_class = merged.main_class.clone()
        .ok_or_else(|| CoreError::Http(format!("版本 {id} 缺少 mainClass")))?;
    let asset_index = merged.asset_index.clone()
        .ok_or_else(|| CoreError::Http(format!("版本 {id} 缺少 assetIndex")))?;
    let assets = merged.assets.clone()
        .ok_or_else(|| CoreError::Http(format!("版本 {id} 缺少 assets")))?;
    if asset_index.id.is_empty() {
        return Err(CoreError::Http(format!("版本 {id} 的 assetIndex 缺少 id")));
    }
    let java_major = chain.iter().rev().find_map(|j| {
        j.java_version.as_ref().and_then(|v| v.major_version)
    });
    let logging = merged.logging.as_ref().and_then(|l| l.client.clone());
    let release_type = merged.release_type.clone().unwrap_or_else(|| "release".into());

    Ok(ResolvedVersion {
        id: id.to_owned(),
        jar_id,
        main_class,
        release_type,
        java_major,
        asset_index,
        assets,
        logging,
        game_arguments,
        jvm_arguments,
        libraries,
        chain: chain.to_vec(),
    })
}

/// 读取并解析版本继承链（base→child），检测循环与路径逃逸。
pub fn resolve_version_chain(paths: &LauncherPaths, id: &str) -> Result<Vec<VersionJson>> {
    let root = safe_instance_id(id)?;
    let mut chain = Vec::new();
    let mut visited = BTreeSet::new();
    let mut current = Some(root);
    while let Some(cur) = current {
        if !visited.insert(cur.clone()) {
            return Err(CoreError::Http(format!("版本继承链存在循环：{cur}")));
        }
        let json = read_version_json(paths, &cur)?;
        current = match &json.inherits_from {
            Some(parent) => Some(safe_instance_id(parent)?),
            None => None,
        };
        chain.push(json);
    }
    chain.reverse();
    Ok(chain)
}

pub fn resolve_version(paths: &LauncherPaths, version_id: &str, context: &VersionContext) -> Result<ResolvedVersion> {
    let chain = resolve_version_chain(paths, version_id)?;
    merge_version_chain(&chain, version_id, context)
}

/// 判断版本链是否属于旧版（使用 `minecraftArguments` 或 Java <= 8）。
pub fn is_legacy_version(resolved: &ResolvedVersion) -> bool {
    resolved.chain.iter().any(|j| j.minecraft_arguments.is_some())
        || resolved.java_major.map(|m| m <= 8).unwrap_or(false)
}

/// `group:artifact:version[:classifier][@ext]` → Maven 绝对 URL。
pub fn build_maven_url(coords: &str, base_url: &str) -> Option<String> {
    let (without_ext, ext) = match coords.split_once('@') {
        Some((c, e)) => (c, e),
        None => (coords, "jar"),
    };
    if ext.is_empty() || ext.len() > 16 || !ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    let parts: Vec<&str> = without_ext.split(':').collect();
    if !(3..=4).contains(&parts.len()) {
        return None;
    }
    for (idx, p) in parts.iter().enumerate() {
        if p.is_empty() || p.len() > 128 || *p == "." || *p == ".." || p.chars().any(|c| c.is_control()) {
            return None;
        }
        let allowed = if idx == 0 {
            p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        } else {
            p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
        };
        if !allowed {
            return None;
        }
    }
    let [group, artifact, version, classifier @ ..] = parts.as_slice() else {
        return None;
    };
    let base = if base_url.ends_with('/') { base_url.to_owned() } else { format!("{base_url}/") };
    let group_path = group.replace('.', "/");
    let file = match classifier.first() {
        Some(c) => format!("{artifact}-{version}-{c}.{ext}"),
        None => format!("{artifact}-{version}.{ext}"),
    };
    Some(format!("{base}{group_path}/{artifact}/{version}/{file}"))
}

/// 将已通过 `safe_relative_path` 校验的仓库相对路径统一为 `/` 分隔的 URL 组件。
/// 不依赖 `PathBuf::to_string_lossy()`：Windows 上相对 `PathBuf` 会渲染为 `\`，
/// 从而破坏 `DownloadDescriptor.path` 的 Maven 仓库相对路径/URL 语义。
fn safe_maven_repo_rel(input: &str) -> Option<String> {
    let rel = safe_relative_path(input).ok()?;
    let mut out = String::new();
    for comp in rel.components() {
        match comp {
            std::path::Component::Normal(part) => {
                let s = part.to_str()?;
                if !out.is_empty() {
                    out.push('/');
                }
                out.push_str(s);
            }
            _ => return None,
        }
    }
    (!out.is_empty()).then_some(out)
}

fn maven_repo_path(file_url: &str, base_url: &str) -> Option<String> {
    let base = crate::http::UrlParts::parse(base_url).ok()?;
    let file = crate::http::UrlParts::parse(file_url).ok()?;
    if base.origin != file.origin {
        return None;
    }
    let rel = file.path_and_query.split('?').next().unwrap_or("");
    let base_path = base.path_and_query.split('?').next().unwrap_or("/");
    let rel = if base_path == "/" || base_path.is_empty() {
        rel
    } else if let Some(stripped) = rel.strip_prefix(base_path) {
        stripped
    } else {
        rel
    };
    let rel = rel.trim_start_matches('/');
    if rel.is_empty() {
        None
    } else {
        safe_maven_repo_rel(rel)
    }
}

fn coords_repo_path(coords: &str, ext: &str) -> Option<String> {
    let (without_ext, _) = match coords.split_once('@') {
        Some((c, e)) => (c, e),
        None => (coords, ext),
    };
    let parts: Vec<&str> = without_ext.split(':').collect();
    if !(3..=4).contains(&parts.len()) {
        return None;
    }
    let [group, artifact, version, classifier @ ..] = parts.as_slice() else {
        return None;
    };
    let file = match classifier.first() {
        Some(c) => format!("{artifact}-{version}-{c}.{ext}"),
        None => format!("{artifact}-{version}.{ext}"),
    };
    let rel = format!("{}/{artifact}/{version}/{file}", group.replace('.', "/"));
    safe_maven_repo_rel(&rel)
}

/// 普通 classpath artifact（含 Fabric / 旧版 Maven 坐标回退与顶层 sha1/size）。
pub fn library_artifact_spec(lib: &LibrarySpec, _context: &VersionContext) -> Option<DownloadDescriptor> {
    if let Some(artifact) = &lib.downloads.as_ref().and_then(|d| d.artifact.clone()) {
        if !artifact.url.is_empty() && artifact.path.is_some() {
            return Some(artifact.clone());
        }
    }
    if lib.name.is_empty() {
        return None;
    }
    // 无 downloads.artifact 且存在 classifiers 的说明是纯原生库条目。
    if lib.downloads.as_ref().map(|d| !d.classifiers.is_empty()).unwrap_or(false) {
        return None;
    }
    let base = lib.url.as_deref().unwrap_or(DEFAULT_MOJANG_LIBRARIES);
    let direct_url = lib.url.as_deref().filter(|u| !u.ends_with('/') && !u.is_empty());
    let (url, path) = if let Some(direct) = direct_url {
        let rel = coords_repo_path(&lib.name, "jar")
            .or_else(|| maven_repo_path(direct, DEFAULT_MOJANG_LIBRARIES));
        match rel {
            Some(p) => (direct.to_owned(), p),
            None => return None,
        }
    } else {
        let url = build_maven_url(&lib.name, base)?;
        let path = maven_repo_path(&url, base).or_else(|| coords_repo_path(&lib.name, "jar"))?;
        (url, path)
    };
    Some(DownloadDescriptor {
        url,
        path: Some(path),
        id: None,
        sha1: lib.sha1.clone(),
        size: lib.size,
    })
}

/// 匹配当前 OS/架构的原生 classifier 描述符。
pub fn library_native_spec(lib: &LibrarySpec, context: &VersionContext, legacy: bool) -> Option<DownloadDescriptor> {
    let natives = lib.natives.as_ref()?;
    let os = normalize_os(&context.os);
    let arch = normalize_arch(&context.arch);
    let template = natives
        .get(&format!("{os}-{arch}"))
        .or_else(|| natives.get(&os))
        .or_else(|| {
            natives
                .iter()
                .filter(|(k, _)| k.starts_with(&format!("{os}-")))
                .min_by_key(|(k, _)| *k)
                .map(|(_, v)| v)
        })?;
    let native_arch = native_arch_token(context, legacy);
    let classifier = template.replace("${arch}", &native_arch);
    if let Some(spec) = lib.downloads.as_ref().and_then(|d| d.classifiers.get(&classifier)) {
        if !spec.url.is_empty() && spec.path.is_some() {
            return Some(spec.clone());
        }
    }
    // 旧版 library 仅给出 natives 模板 + Maven 仓库地址时按原生 classifier 回退。
    if lib.name.is_empty() {
        return None;
    }
    let base = lib.url.as_deref().unwrap_or(DEFAULT_MOJANG_LIBRARIES);
    let coords = format!("{}:{classifier}@jar", lib.name);
    let url = build_maven_url(&coords, base)?;
    let path = maven_repo_path(&url, base).or_else(|| coords_repo_path(&coords, "jar"))?;
    Some(DownloadDescriptor {
        url,
        path: Some(path),
        id: None,
        sha1: lib.sha1.clone(),
        size: lib.size,
    })
}

pub fn library_dest_path(spec: &DownloadDescriptor) -> Result<PathBuf> {
    let rel = safe_relative_path(
        spec.path.as_deref().ok_or_else(|| CoreError::Path("依赖缺少 path".into()))?,
    )?;
    if !rel.to_string_lossy().to_ascii_lowercase().ends_with(".jar") {
        return Err(CoreError::Path("依赖路径必须以 .jar 结尾".into()));
    }
    Ok(rel)
}

/// 收集当前平台的普通依赖下载项（已规则过滤、按目标路径去重）。
pub fn collect_regular_library_work(
    paths: &LauncherPaths,
    resolved: &ResolvedVersion,
    context: &VersionContext,
) -> Result<Vec<(LibrarySpec, DownloadDescriptor, PathBuf)>> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for lib in &resolved.libraries {
        if !rules_allow(&lib.rules, context) {
            continue;
        }
        if let Some(spec) = library_artifact_spec(lib, context) {
            let rel = library_dest_path(&spec)?;
            let dest = contained_join(&paths.libraries_dir(), &rel)?;
            if seen.insert(dest.clone()) {
                out.push((lib.clone(), spec, dest));
            }
        }
    }
    Ok(out)
}

/// 收集当前平台的原生 classifier 下载项，缓存于独立目录 `temp/native-jars`。
pub fn collect_native_library_work(
    paths: &LauncherPaths,
    resolved: &ResolvedVersion,
    context: &VersionContext,
) -> Result<Vec<(LibrarySpec, DownloadDescriptor, PathBuf)>> {
    let legacy = is_legacy_version(resolved);
    let cache = native_jars_cache_dir(paths)?;
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for lib in &resolved.libraries {
        if !rules_allow(&lib.rules, context) {
            continue;
        }
        if let Some(spec) = library_native_spec(lib, context, legacy) {
            let file_name = spec.path.as_deref()
                .and_then(|p| Path::new(p).file_name())
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "native.jar".into());
            let dest = contained_join(&cache, Path::new(&file_name))?;
            if seen.insert(dest.clone()) {
                out.push((lib.clone(), spec, dest));
            }
        }
    }
    Ok(out)
}

/// 返回客户端 JAR + 普通依赖 classpath，绝不把原生 classifier 缓存 JAR 加入 classpath。
/// 现代 standalone 原生 artifact（声明为普通 artifact 的依赖）会被正常包含。
pub fn classpath_files(paths: &LauncherPaths, resolved: &ResolvedVersion, context: &VersionContext) -> Result<Vec<PathBuf>> {
    let jar_id = safe_instance_id(&resolved.jar_id)?;
    let jar_dir = contained_join(&paths.versions_dir(), Path::new(&jar_id))?;
    let client = contained_join(&jar_dir, Path::new(&format!("{jar_id}.jar")))?;
    let mut out = vec![client.clone()];
    let mut seen = BTreeSet::new();
    seen.insert(client);
    for (_, _, dest) in collect_regular_library_work(paths, resolved, context)? {
        if seen.insert(dest.clone()) {
            out.push(dest);
        }
    }
    Ok(out)
}

/// 从版本链中提取客户端 JAR 下载描述符。
pub fn client_download_spec(resolved: &ResolvedVersion) -> Option<DownloadDescriptor> {
    resolved.chain.iter().rev().find_map(|j| {
        j.downloads.as_ref().and_then(|d| d.client.clone())
    })
}

/// 无新增依赖的轻量正则子集匹配（`^ $ . \d \w \s [] * + ? | ()`），采用 NFA 避免回溯爆炸。
pub fn regex_is_match(pattern: &str, input: &str) -> bool {
    if pattern.is_empty() {
        return true;
    }
    if pattern.len() > MAX_RULE_REGEX_LEN || input.len() > MAX_OS_VERSION_LEN {
        return false;
    }
    let mut parser = RegexParser::new(pattern);
    let Ok(ast) = parser.parse_alt() else {
        return false;
    };
    let mut nfa = Nfa::default();
    nfa.build(&ast, !parser.anchored_start);
    nfa.matches(input)
}

#[derive(Debug, Clone)]
enum ReAst {
    Empty,
    AnchorStart,
    AnchorEnd,
    Pred(CharPred),
    Seq(Vec<ReAst>),
    Alt(Vec<ReAst>),
    Repeat(Box<ReAst>, usize, Option<usize>),
}

#[derive(Debug, Clone)]
enum CharPred {
    Any,
    Lit(char),
    Digit(bool),
    Word(bool),
    Space(bool),
    Class { ranges: Vec<(char, char)>, negated: bool },
}

impl CharPred {
    fn matches(&self, c: char) -> bool {
        match self {
            CharPred::Any => true,
            CharPred::Lit(x) => *x == c,
            CharPred::Digit(neg) => c.is_ascii_digit() != *neg,
            CharPred::Word(neg) => (c.is_ascii_alphanumeric() || c == '_') != *neg,
            CharPred::Space(neg) => c.is_whitespace() != *neg,
            CharPred::Class { ranges, negated } => {
                let hit = ranges.iter().any(|(a, b)| c >= *a && c <= *b);
                hit != *negated
            }
        }
    }
}

struct RegexParser<'a> {
    chars: Vec<char>,
    pos: usize,
    anchored_start: bool,
    _src: &'a str,
}

impl<'a> RegexParser<'a> {
    fn new(src: &'a str) -> Self {
        Self { chars: src.chars().collect(), pos: 0, anchored_start: false, _src: src }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        Some(c)
    }

    fn parse_alt(&mut self) -> std::result::Result<ReAst, ()> {
        let mut branches = vec![self.parse_seq()?];
        while self.peek() == Some('|') {
            self.pos += 1;
            branches.push(self.parse_seq()?);
        }
        if branches.len() == 1 {
            Ok(branches.pop().unwrap())
        } else {
            Ok(ReAst::Alt(branches))
        }
    }

    fn parse_seq(&mut self) -> std::result::Result<ReAst, ()> {
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            let atom = match c {
                '^' => {
                    self.pos += 1;
                    self.anchored_start |= self.pos == 1;
                    ReAst::AnchorStart
                }
                '$' => { self.pos += 1; ReAst::AnchorEnd }
                _ => {
                    let base = self.parse_atom()?;
                    match self.peek() {
                        Some('*') => { self.pos += 1; ReAst::Repeat(Box::new(base), 0, None) }
                        Some('+') => { self.pos += 1; ReAst::Repeat(Box::new(base), 1, None) }
                        Some('?') => { self.pos += 1; ReAst::Repeat(Box::new(base), 0, Some(1)) }
                        Some('{') => self.parse_brace(base)?,
                        _ => base,
                    }
                }
            };
            items.push(atom);
        }
        match items.len() {
            0 => Ok(ReAst::Empty),
            1 => Ok(items.pop().unwrap()),
            _ => Ok(ReAst::Seq(items)),
        }
    }

    fn parse_brace(&mut self, base: ReAst) -> std::result::Result<ReAst, ()> {
        self.pos += 1; // '{'
        let mut lo = 0usize;
        while let Some(c) = self.peek() {
            if c == ',' || c == '}' { break; }
            lo = lo * 10 + c.to_digit(10).ok_or(())? as usize;
            self.pos += 1;
            if lo > 64 { return Err(()); }
        }
        let mut hi = Some(lo);
        if self.peek() == Some(',') {
            self.pos += 1;
            hi = None;
            while let Some(c) = self.peek() {
                if c == '}' { break; }
                let d = c.to_digit(10).ok_or(())? as usize;
                hi = Some(hi.unwrap_or(0) * 10 + d);
                self.pos += 1;
                if hi.unwrap_or(0) > 64 { return Err(()); }
            }
        }
        if self.next() != Some('}') {
            return Err(());
        }
        Ok(ReAst::Repeat(Box::new(base), lo, hi))
    }

    fn parse_atom(&mut self) -> std::result::Result<ReAst, ()> {
        match self.next().ok_or(())? {
            '.' => Ok(ReAst::Pred(CharPred::Any)),
            '(' => {
                let inner = self.parse_alt()?;
                if self.next() != Some(')') {
                    return Err(());
                }
                Ok(inner)
            }
            '[' => {
                let negated = self.peek() == Some('^');
                if negated { self.pos += 1; }
                let mut ranges = Vec::new();
                loop {
                    let c = match self.next() {
                        Some(']') if !ranges.is_empty() => break,
                        Some(c) => c,
                        None => return Err(()),
                    };
                    let lo = if c == '\\' { self.parse_escape_char()? } else { c };
                    if self.peek() == Some('-') && self.chars.get(self.pos + 1).copied() != Some(']') {
                        self.pos += 1;
                        let hi = match self.next() {
                            Some('\\') => self.parse_escape_char()?,
                            Some(h) => h,
                            None => return Err(()),
                        };
                        ranges.push((lo, hi));
                    } else {
                        ranges.push((lo, lo));
                    }
                }
                Ok(ReAst::Pred(CharPred::Class { ranges, negated }))
            }
            '\\' => Ok(ReAst::Pred(self.parse_escape()?)),
            c => Ok(ReAst::Pred(CharPred::Lit(c))),
        }
    }

    fn parse_escape(&mut self) -> std::result::Result<CharPred, ()> {
        match self.next().ok_or(())? {
            'd' => Ok(CharPred::Digit(false)),
            'D' => Ok(CharPred::Digit(true)),
            'w' => Ok(CharPred::Word(false)),
            'W' => Ok(CharPred::Word(true)),
            's' => Ok(CharPred::Space(false)),
            'S' => Ok(CharPred::Space(true)),
            c => Ok(CharPred::Lit(c)),
        }
    }

    fn parse_escape_char(&mut self) -> std::result::Result<char, ()> {
        match self.next().ok_or(())? {
            'n' => Ok('\n'),
            'r' => Ok('\r'),
            't' => Ok('\t'),
            c => Ok(c),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Anchor {
    None,
    Start,
    End,
}

#[derive(Debug, Default)]
struct Nfa {
    eps: Vec<(usize, usize, Anchor)>,
    trans: Vec<(usize, CharPred, usize)>,
    start: usize,
    accept: usize,
    states: usize,
}

impl Nfa {
    fn new_state(&mut self) -> usize {
        let id = self.states;
        self.states += 1;
        id
    }

    /// 构建 Thompson NFA；`unanchored` 时允许从输入任意位置起始匹配。
    fn build(&mut self, ast: &ReAst, unanchored: bool) {
        let (s, e) = self.compile(ast);
        if unanchored {
            let root = self.new_state();
            self.eps.push((root, s, Anchor::None));
            self.trans.push((root, CharPred::Any, root));
            self.start = root;
        } else {
            self.start = s;
        }
        self.accept = e;
    }

    fn compile(&mut self, ast: &ReAst) -> (usize, usize) {
        match ast {
            ReAst::Empty => {
                let s = self.new_state();
                (s, s)
            }
            ReAst::AnchorStart => {
                let s = self.new_state();
                let e = self.new_state();
                self.eps.push((s, e, Anchor::Start));
                (s, e)
            }
            ReAst::AnchorEnd => {
                let s = self.new_state();
                let e = self.new_state();
                self.eps.push((s, e, Anchor::End));
                (s, e)
            }
            ReAst::Pred(p) => {
                let s = self.new_state();
                let e = self.new_state();
                self.trans.push((s, p.clone(), e));
                (s, e)
            }
            ReAst::Seq(items) => {
                if items.is_empty() {
                    return self.compile(&ReAst::Empty);
                }
                let (first_s, mut last_e) = self.compile(&items[0]);
                for item in &items[1..] {
                    let (s, e) = self.compile(item);
                    self.eps.push((last_e, s, Anchor::None));
                    last_e = e;
                }
                (first_s, last_e)
            }
            ReAst::Alt(branches) => {
                let s = self.new_state();
                let e = self.new_state();
                for b in branches {
                    let (bs, be) = self.compile(b);
                    self.eps.push((s, bs, Anchor::None));
                    self.eps.push((be, e, Anchor::None));
                }
                (s, e)
            }
            ReAst::Repeat(inner, min, max) => {
                let s = self.new_state();
                let mut cur = s;
                for _ in 0..*min {
                    let (is, ie) = self.compile(inner);
                    self.eps.push((cur, is, Anchor::None));
                    cur = ie;
                }
                match max {
                    None => {
                        let (is, ie) = self.compile(inner);
                        let e = self.new_state();
                        self.eps.push((cur, is, Anchor::None));
                        self.eps.push((cur, e, Anchor::None));
                        self.eps.push((ie, is, Anchor::None));
                        self.eps.push((ie, e, Anchor::None));
                        (s, e)
                    }
                    Some(max) => {
                        for _ in *min..*max {
                            let (is, ie) = self.compile(inner);
                            let e = self.new_state();
                            self.eps.push((cur, is, Anchor::None));
                            self.eps.push((cur, e, Anchor::None));
                            cur = ie;
                        }
                        (s, cur)
                    }
                }
            }
        }
    }

    fn matches(&self, input: &str) -> bool {
        let chars: Vec<char> = input.chars().collect();
        let mut cur = self.epsilon_closure(&[self.start], 0, chars.len());
        if cur.contains(&self.accept) {
            return true;
        }
        for (idx, ch) in chars.iter().enumerate() {
            let mut next = Vec::new();
            for s in &cur {
                for (from, pred, to) in &self.trans {
                    if from == s && pred.matches(*ch) {
                        next.push(*to);
                    }
                }
            }
            cur = self.epsilon_closure(&next, idx + 1, chars.len());
            // 正则匹配为前缀存在性匹配；`$` 的 Anchor::End 仅在输入末尾可通过。
            if cur.contains(&self.accept) {
                return true;
            }
            if cur.is_empty() {
                return false;
            }
        }
        false
    }

    fn epsilon_closure(&self, seeds: &[usize], pos: usize, len: usize) -> Vec<usize> {
        let mut seen = vec![false; self.states.max(1)];
        let mut stack = Vec::new();
        for s in seeds {
            if *s < seen.len() && !seen[*s] {
                seen[*s] = true;
                stack.push(*s);
            }
        }
        while let Some(s) = stack.pop() {
            for (from, to, anchor) in &self.eps {
                let ok = match anchor {
                    Anchor::None => true,
                    Anchor::Start => pos == 0,
                    Anchor::End => pos == len,
                };
                if ok && *from == s && !seen[*to] {
                    seen[*to] = true;
                    stack.push(*to);
                }
            }
        }
        seen.into_iter().enumerate().filter_map(|(i, hit)| if hit { Some(i) } else { None }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_paths(name: &str) -> (PathBuf, LauncherPaths) {
        let root = std::env::temp_dir().join(format!("startrail-ver-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        (root.clone(), LauncherPaths::new(root))
    }

    fn write_json(paths: &LauncherPaths, json: &VersionJson) {
        publish_version_json(paths, json).unwrap();
    }

    #[test]
    fn default_context_and_rules_features_os_arch() {
        let ctx = VersionContext::default();
        assert_eq!(ctx.os, "windows");
        assert_eq!(ctx.arch, "x64");
        assert_eq!(ctx.features.get("has_custom_resolution"), Some(&true));
        assert_eq!(ctx.features.get("is_demo_user"), Some(&false));
        assert!(rules_allow(&[], &ctx));
        assert!(rules_allow(&[RuleSpec { action: "allow".into(), os: Some(OsRule { name: Some("windows".into()), ..Default::default() }), ..Default::default() }], &ctx));
        assert!(!rules_allow(&[RuleSpec { action: "allow".into(), os: Some(OsRule { name: Some("osx".into()), ..Default::default() }), ..Default::default() }], &ctx));
        let win_x86 = [
            RuleSpec { action: "allow".into(), os: Some(OsRule { name: Some("windows".into()), ..Default::default() }), ..Default::default() },
            RuleSpec { action: "disallow".into(), os: Some(OsRule { arch: Some("x86".into()), ..Default::default() }), ..Default::default() },
        ];
        assert!(rules_allow(&win_x86, &ctx));
        let mut x86 = ctx.clone();
        x86.arch = "x86".into();
        assert!(!rules_allow(&win_x86, &x86));
        let mut arm = ctx.clone();
        arm.arch = "arm64".into();
        assert!(rules_allow(&[RuleSpec {
            action: "allow".into(),
            os: Some(OsRule { name: Some("windows".into()), arch: Some("x64".into()), ..Default::default() }),
            ..Default::default()
        }], &arm));
        let mut feats = BTreeMap::new();
        feats.insert("!is_demo_user".to_owned(), true);
        assert!(rules_allow(&[RuleSpec { action: "allow".into(), features: Some(feats.clone()), ..Default::default() }], &ctx));
        let mut demo = ctx.clone();
        demo.features.insert("is_demo_user".into(), true);
        assert!(!rules_allow(&[RuleSpec { action: "allow".into(), features: Some(feats), ..Default::default() }], &demo));
        let os_regex = RuleSpec {
            action: "allow".into(),
            os: Some(OsRule { name: Some("windows".into()), version: Some(r"^10\.".into()), ..Default::default() }),
            ..Default::default()
        };
        assert!(rules_allow(&[os_regex.clone()], &ctx));
        let mut old = ctx.clone();
        old.os_version = "6.1.7601".into();
        assert!(!rules_allow(&[os_regex], &old));
    }

    #[test]
    fn tokenizer_and_modern_legacy_argument_expansion() {
        assert_eq!(
            tokenize_args(r#"--username "Alex Smith" --userProperties "{}" --demo '#x'"#),
            vec!["--username", "Alex Smith", "--userProperties", "{}", "--demo", "#x"]
        );
        let ctx = VersionContext::default();
        let entries = vec![
            ArgumentEntry::Text("--base".into()),
            ArgumentEntry::Rule(ArgumentRule {
                rules: vec![RuleSpec { action: "allow".into(), features: Some(BTreeMap::from([("has_custom_resolution".into(), true)])), ..Default::default() }],
                value: ArgumentValue::Many(vec!["--width".into(), "${resolution_width}".into()]),
            }),
            ArgumentEntry::Rule(ArgumentRule {
                rules: vec![RuleSpec { action: "allow".into(), features: Some(BTreeMap::from([("is_demo_user".into(), true)])), ..Default::default() }],
                value: ArgumentValue::One("--demo".into()),
            }),
        ];
        assert_eq!(
            expand_arguments(Some(&entries), None, &ctx),
            vec!["--base", "--width", "${resolution_width}"]
        );
        assert_eq!(
            expand_arguments(None, Some("--username ${auth_player_name} --version ${version_name}"), &ctx),
            vec!["--username", "${auth_player_name}", "--version", "${version_name}"]
        );
    }

    #[test]
    fn chain_inheritance_child_precedence_and_dedup() {
        let (root, paths) = temp_paths("chain");
        let base = r#"{
            "id":"1.20.1","type":"release","mainClass":"net.minecraft.client.main.Main",
            "assets":"1.20","assetIndex":{"id":"1.20","sha1":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size":10,"url":"https://example.invalid/idx"},
            "downloads":{"client":{"sha1":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","size":20,"url":"https://example.invalid/client"}},
            "javaVersion":{"component":"jre-17","majorVersion":17},
            "libraries":[
                {"name":"com.example:base:1.0"},
                {"name":"com.example:mac-only:1.0","rules":[{"action":"allow","os":{"name":"osx"}}]}
            ],
            "arguments":{"game":["--base"],"jvm":["-Dbase=1"]}
        }"#;
        let child = r#"{
            "id":"fabric-1.20.1-0.16.0","inheritsFrom":"1.20.1","jar":"1.20.1",
            "mainClass":"net.fabricmc.loader.impl.launch.knot.KnotClient",
            "libraries":[{"name":"com.example:base:1.0","url":"https://maven.fabricmc.net/"},{"name":"net.fabricmc:fabric-loader:0.16.0"}],
            "arguments":{"game":["--fabric"],"jvm":["-Dfabric=1"]}
        }"#;
        std::fs::create_dir_all(paths.versions_dir().join("1.20.1")).unwrap();
        std::fs::create_dir_all(paths.versions_dir().join("fabric-1.20.1-0.16.0")).unwrap();
        std::fs::write(paths.versions_dir().join("1.20.1/1.20.1.json"), base).unwrap();
        std::fs::write(paths.versions_dir().join("fabric-1.20.1-0.16.0/fabric-1.20.1-0.16.0.json"), child).unwrap();
        let ctx = VersionContext::default();
        let resolved = resolve_version(&paths, "fabric-1.20.1-0.16.0", &ctx).unwrap();
        assert_eq!(resolved.chain.iter().map(|j| j.id.as_str()).collect::<Vec<_>>(), vec!["1.20.1", "fabric-1.20.1-0.16.0"]);
        assert_eq!(resolved.jar_id, "1.20.1");
        assert_eq!(resolved.main_class, "net.fabricmc.loader.impl.launch.knot.KnotClient");
        assert_eq!(resolved.java_major, Some(17));
        assert_eq!(resolved.libraries.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), vec!["com.example:base:1.0", "net.fabricmc:fabric-loader:0.16.0"]);
        assert_eq!(resolved.libraries[0].url.as_deref(), Some("https://maven.fabricmc.net/")); // 子优先
        assert_eq!(resolved.game_arguments, vec!["--base", "--fabric"]);
        assert_eq!(resolved.jvm_arguments, vec!["-Dbase=1", "-Dfabric=1"]);
        let cp = classpath_files(&paths, &resolved, &ctx).unwrap();
        assert_eq!(cp.len(), 3);
        assert_eq!(cp[0], paths.versions_dir().join("1.20.1/1.20.1.jar"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn maven_fallback_native_classifier_arch_placeholders_and_mixed_json() {
        let ctx = VersionContext::default();
        assert_eq!(
            build_maven_url("org.lwjgl:lwjgl-glfw:3.3.3:natives-windows", "https://libraries.minecraft.net/"),
            Some("https://libraries.minecraft.net/org/lwjgl/lwjgl-glfw/3.3.3/lwjgl-glfw-3.3.3-natives-windows.jar".into())
        );
        assert_eq!(build_maven_url("bad-coords", "https://x/"), None);
        // Fabric profile 的实际 Maven 回退路径必须使用其自身仓库地址
        let fabric_lib = LibrarySpec {
            name: "net.fabricmc:fabric-loader:0.16.10".into(),
            url: Some("https://maven.fabricmc.net/".into()),
            sha1: Some("c".repeat(40)),
            size: Some(1234),
            ..Default::default()
        };
        let spec = library_artifact_spec(&fabric_lib, &ctx).unwrap();
        assert_eq!(spec.url, "https://maven.fabricmc.net/net/fabricmc/fabric-loader/0.16.10/fabric-loader-0.16.10.jar");
        assert_eq!(spec.path.as_deref(), Some("net/fabricmc/fabric-loader/0.16.10/fabric-loader-0.16.10.jar"));
        assert_eq!(spec.sha1, Some("c".repeat(40)));

        // 旧版 ${arch} → 32/64；现代 → x64
        let legacy_lib: LibrarySpec = serde_json::from_str(r#"{
            "name":"org.lwjgl:lwjgl:2.9.3",
            "url":"https://libraries.minecraft.net/",
            "natives":{"windows":"natives-windows-${arch}"},
            "extract":{"exclude":["META-INF/"]}
        }"#).unwrap();
        assert_eq!(library_native_spec(&legacy_lib, &ctx, true).unwrap().path.as_deref(),
            Some("org/lwjgl/lwjgl/2.9.3/lwjgl-2.9.3-natives-windows-64.jar"));
        let mut x86 = ctx.clone();
        x86.arch = "x86".into();
        assert_eq!(library_native_spec(&legacy_lib, &x86, true).unwrap().path.as_deref(),
            Some("org/lwjgl/lwjgl/2.9.3/lwjgl-2.9.3-natives-windows-32.jar"));

        // 混合字符串/对象 JSON：assetIndex 字符串、javaVersion 数字、downloads.client 字符串、arguments 混合
        let mixed = r#"{
            "id":"weird-1.0","mainClass":"X","assets":"legacy","assetIndex":"legacy",
            "javaVersion":8,
            "downloads":{"client":"https://example.invalid/client.jar"},
            "libraries":[{"name":"org.lwjgl:lwjgl:3.3.3","natives":{"windows":"natives-windows"},
                "downloads":{"classifiers":{"natives-windows":{"path":"org/lwjgl/lwjgl/3.3.3/natives.jar","sha1":"1111111111111111111111111111111111111111","size":7,"url":"https://example.invalid/n.jar"}}}}],
            "arguments":{"game":["--a",{"rules":[{"action":"allow","features":{"has_custom_resolution":true}}],"value":["--w","800"]}],"jvm":["-Da=1"]},
            "logging":{"client":{"argument":"-Dlog4j.configurationFile=${path}","file":"https://example.invalid/log.xml"}}
        }"#;
        let json = parse_version_json(mixed.as_bytes()).unwrap();
        assert_eq!(json.asset_index.as_ref().unwrap().id, "legacy");
        assert_eq!(json.java_version.as_ref().unwrap().major_version, Some(8));
        assert_eq!(json.downloads.as_ref().unwrap().client.as_ref().unwrap().url, "https://example.invalid/client.jar");
        assert_eq!(json.logging.as_ref().unwrap().client.as_ref().unwrap().file.url, "https://example.invalid/log.xml");
        let resolved = merge_version_chain(&[json], "weird-1.0", &ctx).unwrap();
        assert_eq!(resolved.game_arguments, vec!["--a", "--w", "800"]);
        assert_eq!(resolved.java_major, Some(8));
        assert!(is_legacy_version(&resolved));
    }

    #[test]
    fn cycle_detection_and_path_validation() {
        let (_root, paths) = temp_paths("cycle");
        write_json(&paths, &VersionJson { id: "a".into(), inherits_from: Some("b".into()), ..Default::default() });
        write_json(&paths, &VersionJson { id: "b".into(), inherits_from: Some("a".into()), ..Default::default() });
        assert!(resolve_version(&paths, "a", &VersionContext::default()).is_err());
        assert!(version_json_path(&paths, "../evil").is_err());
        assert!(version_natives_dir(&paths, "../../escape").is_err());
    }

    #[test]
    fn regex_subset_matches_mojang_os_version_patterns() {
        assert!(regex_is_match(r"^10\.", "10.0.22631"));
        assert!(!regex_is_match(r"^10\.", "6.1.7601"));
        assert!(regex_is_match(r"^11\.[0-9]+$", "11.3"));
        assert!(regex_is_match(r"Windows 10", "Windows 10 Pro"));
        assert!(!regex_is_match(r"^(", "10.0"));
    }

    #[test]
    fn maven_repo_relative_paths_always_use_forward_slashes() {
        let ctx = VersionContext::default();
        let expected = "net/fabricmc/fabric-loader/0.16.10/fabric-loader-0.16.10.jar";
        assert_eq!(safe_maven_repo_rel(expected), Some(expected.into()));
        assert_eq!(
            safe_maven_repo_rel(r"net\fabricmc\.\fabric-loader//0.16.10\fabric-loader-0.16.10.jar"),
            Some(expected.into())
        );
        for bad in [
            "../escape.jar",
            "com/example/../../evil.jar",
            "/abs/path.jar",
            "C:/evil.jar",
            r"\\server\share\evil.jar",
            "net/fabricmc/CON.jar",
        ] {
            assert_eq!(safe_maven_repo_rel(bad), None, "should reject {bad:?}");
        }

        // Maven 回退（base URL 与 direct URL 分支）始终产出 '/' 相对路径
        let fabric = LibrarySpec {
            name: "net.fabricmc:fabric-loader:0.16.10".into(),
            url: Some("https://maven.fabricmc.net/".into()),
            ..Default::default()
        };
        let spec = library_artifact_spec(&fabric, &ctx).unwrap();
        assert_eq!(spec.path.as_deref(), Some(expected));
        assert_eq!(spec.url, format!("https://maven.fabricmc.net/{expected}"));
        let direct = LibrarySpec {
            url: Some("https://maven.fabricmc.net/releases".into()),
            ..fabric.clone()
        };
        let direct_spec = library_artifact_spec(&direct, &ctx).unwrap();
        assert_eq!(direct_spec.path.as_deref(), Some(expected));
        assert_eq!(direct_spec.url, "https://maven.fabricmc.net/releases");

        // 旧版 native classifier 的 Maven 回退同样使用 '/' 相对路径
        let native = LibrarySpec {
            name: "org.lwjgl:lwjgl:2.9.3".into(),
            natives: Some(BTreeMap::from([("windows".into(), "natives-windows-${arch}".into())])),
            ..Default::default()
        };
        let native_spec = library_native_spec(&native, &ctx, true).unwrap();
        let expected_native = "org/lwjgl/lwjgl/2.9.3/lwjgl-2.9.3-natives-windows-64.jar";
        assert_eq!(native_spec.path.as_deref(), Some(expected_native));
        assert_eq!(native_spec.url, format!("https://libraries.minecraft.net/{expected_native}"));
    }

    #[test]
    fn library_destinations_use_native_components_and_validate_paths() {
        let (root, paths) = temp_paths("native-dest");
        let ctx = VersionContext::default();
        let rel = Path::new("net/fabricmc/fabric-loader/0.16.10/fabric-loader-0.16.10.jar");
        let expected_dest = contained_join(&paths.libraries_dir(), rel).unwrap();
        let expected_display = [
            "net", "fabricmc", "fabric-loader", "0.16.10", "fabric-loader-0.16.10.jar",
        ].join(&std::path::MAIN_SEPARATOR.to_string());

        let fallback = LibrarySpec {
            name: "net.fabricmc:fabric-loader:0.16.10".into(),
            url: Some("https://maven.fabricmc.net/".into()),
            ..Default::default()
        };
        let spec = library_artifact_spec(&fallback, &ctx).unwrap();
        assert_eq!(library_dest_path(&spec).unwrap(), rel);
        assert_eq!(library_dest_path(&spec).unwrap().to_string_lossy(), expected_display);

        // 显式元数据 path 经 safe_relative_path 转成原生组件，与 Maven 回退路径严格分离
        let explicit_native_path = "org/lwjgl/lwjgl/2.9.3/lwjgl-2.9.3-natives-windows-x64.jar";
        let json = VersionJson {
            id: "1.20.1".into(),
            main_class: Some("net.minecraft.client.main.Main".into()),
            assets: Some("1.20".into()),
            asset_index: Some(AssetIndexSpec { id: "1.20".into(), ..Default::default() }),
            libraries: vec![
                fallback,
                LibrarySpec {
                    name: "org.lwjgl:lwjgl:2.9.3".into(),
                    natives: Some(BTreeMap::from([("windows".into(), "natives-windows-${arch}".into())])),
                    downloads: Some(LibraryDownloads {
                        classifiers: BTreeMap::from([(
                            "natives-windows-x64".into(),
                            DownloadDescriptor {
                                url: format!("https://libraries.minecraft.net/{explicit_native_path}"),
                                path: Some(explicit_native_path.into()),
                                ..Default::default()
                            },
                        )]),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let resolved = merge_version_chain(&[json], "1.20.1", &ctx).unwrap();
        let regular = collect_regular_library_work(&paths, &resolved, &ctx).unwrap();
        assert_eq!(regular.len(), 1);
        assert_eq!(regular[0].2, expected_dest);
        let cp = classpath_files(&paths, &resolved, &ctx).unwrap();
        assert_eq!(cp.len(), 2);
        assert_eq!(cp[1], expected_dest);
        let natives = collect_native_library_work(&paths, &resolved, &ctx).unwrap();
        assert_eq!(natives.len(), 1);
        assert_eq!(
            natives[0].2,
            contained_join(
                &native_jars_cache_dir(&paths).unwrap(),
                Path::new("lwjgl-2.9.3-natives-windows-x64.jar"),
            ).unwrap()
        );

        for bad in [
            "../escape.jar",
            "com/example/../../evil.jar",
            "/abs/evil.jar",
            "C:/evil.jar",
            "net/fabricmc/CON.jar",
            "net/fabricmc/not-a-jar.txt",
        ] {
            assert!(
                library_dest_path(&DownloadDescriptor { path: Some(bad.into()), ..Default::default() }).is_err(),
                "should reject {bad:?}"
            );
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}

