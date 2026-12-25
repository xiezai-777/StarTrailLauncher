//! CurseForge 整合包 ZIP（`manifest.json` + `overrides/`）本地安全检查与导入。
//! 检查阶段纯只读；导入由显式调用触发，仅解压 overrides，模组文件下载由调用方使用官方 API 完成。

use crate::constants::{
    MAX_COMPRESSION_RATIO, MAX_MANIFEST_BYTES, MAX_ZIP_ENTRIES, MAX_ZIP_FILE_BYTES,
    MAX_ZIP_TOTAL_BYTES, RATIO_MIN_BYTES,
};
use crate::error::{CoreError, Result};
use crate::model::{LoaderType, RequiredFile};
use crate::mods::{safe_slash_key, slash_key};
use crate::paths::{contained_join, safe_relative_path};
use crate::ziputil::{
    has_dos_reparse_points, read_manifest_from_zip, validate_entry_name, validate_zip_reader,
    zip_entry_is_unsafe, ZipLimits,
};
use serde::Deserialize;
use std::collections::HashSet;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use zip::CompressionMethod;

const SAFE_VERSION: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz._+-";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CfZipManifest {
    pub manifest_type: String,
    pub manifest_version: u32,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default = "default_overrides")]
    pub overrides: String,
    pub minecraft: CfMinecraft,
    /// CurseForge 官方 manifest.json 使用 `projectID`/`fileID`（同时容忍 camelCase 变体）。
    #[serde(default, deserialize_with = "deserialize_cf_files")]
    pub files: Vec<RequiredFile>,
}

fn default_overrides() -> String {
    "overrides".into()
}

#[derive(Debug, Deserialize)]
struct CfFileRefRaw {
    #[serde(rename = "projectID", alias = "projectId", alias = "project_id")]
    project_id: u64,
    #[serde(rename = "fileID", alias = "fileId", alias = "file_id")]
    file_id: u64,
    #[serde(default)]
    required: Option<bool>,
}

fn deserialize_cf_files<'de, D>(de: D) -> std::result::Result<Vec<RequiredFile>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Vec::<CfFileRefRaw>::deserialize(de)?;
    Ok(raw
        .into_iter()
        .map(|f| RequiredFile {
            project_id: f.project_id,
            file_id: f.file_id,
            required: f.required,
        })
        .collect())
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CfMinecraft {
    pub version: String,
    pub mod_loaders: Vec<CfModLoader>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CfModLoader {
    pub id: String,
    #[serde(default)]
    pub primary: bool,
}

#[derive(Debug, Clone)]
pub struct CfLoader {
    pub loader: LoaderType,
    pub version: String,
}

#[derive(Debug, Clone)]
pub struct CfZipInspection {
    pub path: PathBuf,
    pub manifest: CfZipManifest,
    pub loader: CfLoader,
    pub overrides_prefix: String,
    pub override_files: Vec<String>,
    pub ignored_server_overrides: Vec<String>,
}

pub(crate) fn open_archive(path: &Path) -> Result<zip::ZipArchive<std::fs::File>> {
    let meta = std::fs::symlink_metadata(path).map_err(|_| CoreError::Path("整合包文件不存在".into()))?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(CoreError::Path("整合包必须是普通文件，拒绝符号链接".into()));
    }
    if meta.len() > MAX_ZIP_TOTAL_BYTES {
        return Err(CoreError::LimitExceeded("整合包文件过大".into()));
    }
    let mut f = std::fs::File::open(path)?;
    if has_dos_reparse_points(&mut f)? {
        return Err(CoreError::Zip("ZIP 包含 Windows reparse point 条目".into()));
    }
    validate_zip_reader(&mut f, &ZipLimits::default())?;
    f.rewind()?;
    zip::ZipArchive::new(f).map_err(|e| CoreError::Zip(e.to_string()))
}

/// 扫描归档全部条目：名称、符号链接/reparse、压缩方式、炸弹与大小写冲突。
pub(crate) fn validate_all_entries<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
) -> Result<Vec<(usize, String, u64, bool)>> {
    let count = archive.len();
    if count > MAX_ZIP_ENTRIES {
        return Err(CoreError::LimitExceeded("ZIP 条目数超过上限".into()));
    }
    let mut out = Vec::with_capacity(count);
    let mut seen: HashSet<String> = HashSet::new();
    let mut dirs: HashSet<String> = HashSet::new();
    let mut files: HashSet<String> = HashSet::new();
    let mut total = 0u64;
    let mut total_comp = 0u64;
    for i in 0..count {
        let entry = archive.by_index(i).map_err(|e| CoreError::Zip(e.to_string()))?;
        let raw = entry.name().to_owned();
        if entry.enclosed_name().is_none() {
            return Err(CoreError::Zip(format!("ZIP 条目越界: {raw}")));
        }
        let rel = validate_entry_name(&raw)?;
        if zip_entry_is_unsafe(&entry) || entry.encrypted() {
            return Err(CoreError::Zip("ZIP 包含符号链接、加密或特殊文件".into()));
        }
        if !matches!(entry.compression(), CompressionMethod::Stored | CompressionMethod::Deflated) {
            return Err(CoreError::Zip("ZIP 压缩算法不受支持".into()));
        }
        let posix = slash_key(&rel)?;
        let key = posix.to_ascii_lowercase();
        if !seen.insert(key.clone()) {
            return Err(CoreError::Zip(format!("ZIP 存在重复或大小写冲突条目: {posix}")));
        }
        let is_dir = entry.is_dir() || raw.ends_with('/');
        let size = entry.size();
        let comp = entry.compressed_size();
        if is_dir {
            if size != 0 {
                return Err(CoreError::Zip("ZIP 目录条目不应包含数据".into()));
            }
            dirs.insert(key.clone());
        } else {
            if size > MAX_ZIP_FILE_BYTES {
                return Err(CoreError::LimitExceeded("ZIP 单文件超过上限".into()));
            }
            if size >= RATIO_MIN_BYTES && comp > 0 && size / comp > MAX_COMPRESSION_RATIO {
                return Err(CoreError::LimitExceeded("ZIP 条目压缩率异常，疑似压缩炸弹".into()));
            }
            total = total.saturating_add(size);
            total_comp = total_comp.saturating_add(comp);
            if total > MAX_ZIP_TOTAL_BYTES {
                return Err(CoreError::LimitExceeded("ZIP 解压总大小超过上限".into()));
            }
            if total >= 16 * 1024 * 1024 && total_comp > 0 && total / total_comp > 400 {
                return Err(CoreError::LimitExceeded("ZIP 总压缩率异常，疑似压缩炸弹".into()));
            }
            files.insert(key.clone());
        }
        out.push((i, posix, size, is_dir));
    }
    // 与 ziputil::extract_zip_safe 一致：允许合法的显式/隐式目录祖先；
    // 拒绝同路径 file/dir（由 seen 覆盖大小写别名）以及任何路径的父级是文件。
    for key in &files {
        if dirs.contains(key) {
            return Err(CoreError::Zip("ZIP 文件与目录路径冲突".into()));
        }
    }
    for (set, label) in [
        (&files, "ZIP 文件互为路径前缀冲突"),
        (&dirs, "ZIP 文件与目录路径冲突"),
    ] {
        for key in set {
            for (sep, _) in key.match_indices('/') {
                if files.contains(&key[..sep]) {
                    return Err(CoreError::Zip(label.into()));
                }
            }
        }
    }
    Ok(out)
}

fn validate_manifest(raw: &[u8]) -> Result<(CfZipManifest, CfLoader, String)> {
    let manifest: CfZipManifest = serde_json::from_slice(raw).map_err(|e| {
        CoreError::Zip(format!("manifest.json 格式无效: {e}"))
    })?;
    if manifest.manifest_type != "minecraftModpack" || manifest.manifest_version != 1 {
        return Err(CoreError::Zip("manifest.json 类型或版本不受支持".into()));
    }
    if manifest.name.is_empty() || manifest.name.chars().count() > 256
        || manifest.version.is_empty() || manifest.version.chars().count() > 128
    {
        return Err(CoreError::Zip("manifest.json 名称或版本非法".into()));
    }
    if !valid_version(&manifest.minecraft.version) {
        return Err(CoreError::Zip("manifest.json Minecraft 版本非法".into()));
    }
    if manifest.minecraft.mod_loaders.is_empty() || manifest.minecraft.mod_loaders.len() > 10 {
        return Err(CoreError::Zip("manifest.json modLoaders 数量非法".into()));
    }
    if manifest.files.len() > 4000 {
        return Err(CoreError::LimitExceeded("manifest.json 文件列表过长".into()));
    }
    let mut seen = HashSet::new();
    for f in &manifest.files {
        if f.project_id == 0 || f.file_id == 0 {
            return Err(CoreError::Zip("manifest.json 包含非法 projectID/fileID".into()));
        }
        if !seen.insert((f.project_id, f.file_id)) {
            return Err(CoreError::Zip("manifest.json 存在重复文件条目".into()));
        }
    }
    let primary = manifest
        .minecraft
        .mod_loaders
        .iter()
        .find(|m| m.primary)
        .unwrap_or(&manifest.minecraft.mod_loaders[0]);
    let loader = parse_loader_id(&primary.id)?;
    let overrides_prefix = safe_slash_key(&manifest.overrides)
        .map_err(|_| CoreError::Zip("manifest.json overrides 目录不安全".into()))?;
    Ok((manifest, loader, overrides_prefix))
}

fn valid_version(v: &str) -> bool {
    !v.is_empty() && v.len() <= 96 && v.bytes().all(|b| SAFE_VERSION.as_bytes().contains(&b))
}

pub fn parse_loader_id(id: &str) -> Result<CfLoader> {
    let lower = id.to_ascii_lowercase();
    // CF 官方 manifest 常见 id：`fabric-loader-0.15.0`、`forge-43.2.0`、`neoforge-20.4.0`。
    for (prefix, loader) in [
        ("fabric-loader-", LoaderType::Fabric),
        ("neoforge-", LoaderType::NeoForge),
        ("forge-", LoaderType::Forge),
        ("fabric-", LoaderType::Fabric),
    ] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            if !valid_version(rest) {
                return Err(CoreError::Zip("整合包加载器版本非法".into()));
            }
            // 保留原始大小写版本串（长度受控），仅小写校验前缀。
            return Ok(CfLoader {
                loader,
                version: id[prefix.len()..].to_owned(),
            });
        }
    }
    Err(CoreError::Zip(format!("无法识别整合包加载器: {id}")))
}

/// 离线检查 CF ZIP：只读，不发起网络请求、不写任何文件。
pub fn inspect_cf_zip(path: &Path) -> Result<CfZipInspection> {
    let mut archive = open_archive(path)?;
    let entries = validate_all_entries(&mut archive)?;
    let manifest_bytes = read_manifest_from_zip(&mut archive, "manifest.json", MAX_MANIFEST_BYTES)?;
    let (manifest, loader, overrides_prefix) = validate_manifest(&manifest_bytes)?;
    let prefix = format!("{overrides_prefix}/");
    let mut override_files = Vec::new();
    let mut ignored_server_overrides = Vec::new();
    for (_, posix, _, is_dir) in entries {
        if is_dir {
            continue;
        }
        if let Some(rest) = posix.strip_prefix(&prefix) {
            override_files.push(rest.to_owned());
        } else if posix.starts_with("server-overrides/") {
            ignored_server_overrides.push(posix["server-overrides/".len()..].to_owned());
        }
    }
    Ok(CfZipInspection {
        path: path.to_path_buf(),
        manifest,
        loader,
        overrides_prefix,
        override_files,
        ignored_server_overrides,
    })
}

/// 解压 `overrides/`（剥离前缀）到 `game_dir`；再次校验全归档，失败回滚本次写入。
pub fn import_overrides(
    path: &Path,
    game_dir: &Path,
    inspection: &CfZipInspection,
    cancel: Option<&AtomicBool>,
) -> Result<usize> {
    let mut archive = open_archive(path)?;
    let entries = validate_all_entries(&mut archive)?;
    let prefix = format!("{}/", inspection.overrides_prefix);

    let root_meta = std::fs::symlink_metadata(game_dir)
        .map_err(|_| CoreError::Path("游戏目录不存在".into()))?;
    if root_meta.file_type().is_symlink() || !root_meta.file_type().is_dir() {
        return Err(CoreError::Path("游戏目录不是普通目录".into()));
    }

    let mut written: Vec<PathBuf> = Vec::new();
    let mut created_dirs: Vec<PathBuf> = Vec::new();
    let res = (|| -> Result<usize> {
        let mut count = 0usize;
        for (idx, posix, expected_size, is_dir) in entries {
            if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
                return Err(CoreError::Cancelled);
            }
            if is_dir {
                continue;
            }
            let Some(rel_str) = posix.strip_prefix(&prefix) else {
                continue;
            };
            let rel = safe_relative_path(rel_str)
                .map_err(|_| CoreError::Zip("overrides 条目路径不安全".into()))?;
            let dest = contained_join(game_dir, &rel)?;
            ensure_dir_chain(game_dir, dest.parent().unwrap_or(game_dir), &mut created_dirs)?;
            if std::fs::symlink_metadata(&dest).is_ok() {
                return Err(CoreError::Path("覆盖目标已存在，拒绝覆盖".into()));
            }
            let mut entry = archive.by_index(idx).map_err(|e| CoreError::Zip(e.to_string()))?;
            let mut tmp = dest.clone();
            tmp.set_file_name(format!(
                ".{}.{}.cfpart",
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
                        return Err(CoreError::Zip("ZIP 条目实际大小超过声明".into()));
                    }
                    out.write_all(&buf[..n])?;
                }
                out.flush()?;
            }
            if done != expected_size {
                let _ = std::fs::remove_file(&tmp);
                return Err(CoreError::Zip("ZIP 条目大小校验失败".into()));
            }
            if std::fs::symlink_metadata(&dest).is_ok() {
                let _ = std::fs::remove_file(&tmp);
                return Err(CoreError::Path("覆盖目标在写入期间出现，拒绝覆盖".into()));
            }
            std::fs::rename(&tmp, &dest)?;
            written.push(dest);
            count += 1;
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

fn ensure_dir_chain(root: &Path, parent: &Path, created: &mut Vec<PathBuf>) -> Result<()> {
    let mut stack = Vec::new();
    let mut cur = parent;
    while cur != root && cur.starts_with(root) {
        let meta = std::fs::symlink_metadata(cur);
        match meta {
            Ok(m) if m.file_type().is_dir() => break,
            Ok(_) => return Err(CoreError::Path("解压父目录为符号链接或非目录".into())),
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
