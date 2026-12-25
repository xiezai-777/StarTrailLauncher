//! ZIP/mrpack 安全解压：zip-slip、符号链接/reparse point、压缩炸弹、路径冲突、原子回滚。

use crate::constants::{
    MAX_COMPRESSION_RATIO, MAX_MANIFEST_BYTES, MAX_ZIP_ENTRIES, MAX_ZIP_FILE_BYTES,
    MAX_ZIP_TOTAL_BYTES, RATIO_MIN_BYTES,
};
use crate::error::{CoreError, Result};
use crate::paths::{contained_join, safe_relative_path};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use zip::CompressionMethod;

#[derive(Debug, Clone)]
pub struct ZipLimits {
    pub max_entries: usize,
    pub max_total_bytes: u64,
    pub max_file_bytes: u64,
    pub max_manifest_bytes: u64,
    pub max_ratio: u64,
    pub ratio_min_bytes: u64,
}

impl Default for ZipLimits {
    fn default() -> Self {
        Self {
            max_entries: MAX_ZIP_ENTRIES,
            max_total_bytes: MAX_ZIP_TOTAL_BYTES,
            max_file_bytes: MAX_ZIP_FILE_BYTES,
            max_manifest_bytes: MAX_MANIFEST_BYTES,
            max_ratio: MAX_COMPRESSION_RATIO,
            ratio_min_bytes: RATIO_MIN_BYTES,
        }
    }
}

/// 原始 external_attributes 校验：DOS reparse point(0x400) 与 Unix 非普通文件类型。
pub fn is_unsafe_raw_attributes(external_attributes: u32, host_os: u8) -> bool {
    if external_attributes & 0x400 != 0 {
        return true;
    }
    if host_os == 3 {
        // Unix: 高 16 位为 st_mode；0 = 未指定，否则只允许 regular(0o100000) / dir(0o040000)
        let mode = (external_attributes >> 16) & 0o170000;
        if mode != 0 && mode != 0o100000 && mode != 0o040000 {
            return true;
        }
    }
    false
}

/// 通过 zip 2 的公开 API 检查条目类型。
pub fn zip_entry_is_unsafe<R: Read>(file: &zip::read::ZipFile<'_, R>) -> bool {
    if file.is_symlink() {
        return true;
    }
    let host_os = file.version_made_by().0;
    if let Some(mode) = file.unix_mode() {
        let kind = mode & 0o170000;
        if kind != 0 && kind != 0o100000 && kind != 0o040000 {
            return true;
        }
    }
    let _ = host_os;
    false
}

/// 直接扫描 Central Directory 检测 DOS reparse point 位（zip 2 API 未暴露 external_attributes）。
/// 返回 Err 仅在 ZIP 结构明显损坏；正常无 reparse 返回 Ok(false)。
pub fn has_dos_reparse_points<R: Read + Seek>(reader: &mut R) -> Result<bool> {
    let len = reader.seek(SeekFrom::End(0))?;
    if len < 22 {
        return Ok(false);
    }
    let search_from = len.saturating_sub(22 + 65535);
    reader.seek(SeekFrom::Start(search_from))?;
    let mut tail = Vec::new();
    reader.take(22 + 65535).read_to_end(&mut tail)?;
    let eocd_pos = tail
        .windows(4)
        .rposition(|w| w == [0x50, 0x4b, 0x05, 0x06])
        .map(|i| search_from + i as u64);
    let Some(eocd) = eocd_pos else {
        return Ok(false); // ZipArchive 会给出正式错误
    };
    reader.seek(SeekFrom::Start(eocd + 16))?;
    let mut off = [0u8; 4];
    reader.read_exact(&mut off)?;
    let cd_offset = u32::from_le_bytes(off) as u64;
    reader.seek(SeekFrom::Start(eocd + 10))?;
    reader.read_exact(&mut off)?;
    let entries = u32::from_le_bytes(off);
    if cd_offset == u32::MAX as u64 || entries == u32::MAX {
        return Ok(false); // ZIP64 由 ZipArchive 处理
    }
    reader.seek(SeekFrom::Start(cd_offset))?;
    for _ in 0..entries.min(20_000) {
        let mut hdr = [0u8; 46];
        if reader.read_exact(&mut hdr).is_err() || &hdr[..4] != b"PK\x01\x02" {
            return Ok(false);
        }
        let attrs = u32::from_le_bytes([hdr[38], hdr[39], hdr[40], hdr[41]]);
        if attrs & 0x400 != 0 {
            return Ok(true);
        }
        let name_len = u16::from_le_bytes([hdr[28], hdr[29]]) as u64;
        let extra_len = u16::from_le_bytes([hdr[30], hdr[31]]) as u64;
        let comment_len = u16::from_le_bytes([hdr[32], hdr[33]]) as u64;
        reader.seek(SeekFrom::Current(
            (name_len + extra_len + comment_len) as i64,
        ))?;
    }
    Ok(false)
}

/// Central Directory 固定头（46 字节）与合法终结记录签名。
const CD_HEADER_SIG: [u8; 4] = *b"PK\x01\x02";
const EOCD_SIG: [u8; 4] = *b"PK\x05\x06";
const ZIP64_EOCD_SIG: [u8; 4] = *b"PK\x06\x06";
const ZIP64_LOCATOR_SIG: [u8; 4] = *b"PK\x06\x07";
const DIGITAL_SIGNATURE_SIG: [u8; 4] = *b"PK\x05\x05";
const CD_FIXED_HEADER_LEN: u64 = 46;
/// 与 `validate_entry_name` 一致：raw 文件名长度不超过 UTF-8 解码后的 2048 字节上限。
const MAX_RAW_NAME_LEN: usize = 2048;

fn terminator_fits(pos: u64, min_len: u64, file_len: u64) -> Result<()> {
    if pos.checked_add(min_len).is_none_or(|end| end > file_len) {
        return Err(CoreError::Zip("ZIP 中央目录终结记录被截断".into()));
    }
    Ok(())
}

/// 严格预检原始 reader 的 Central Directory，返回真实 raw 条目数。
///
/// 先由 zip 2 正常解析（正确处理 SFX 前缀、ZIP64、ZIP 注释与 archive offset），
/// 记录 `central_directory_start()`、`len()`、`offset()` 后通过 `into_inner()` 取回 reader；
/// 再从实际 central start 按 46 字节固定头逐项扫描，检测：
/// - raw 条目总数与 `ZipArchive::len()` 不一致（zip 2 的 `IndexMap` 会静默吞掉完全同名条目）
/// - 精确相同 raw filename bytes（哈希索引 + 命中时原始字节逐字节复核）
/// - 原始 external_attributes 的 DOS reparse point 位（0x400），包括 SFX / ZIP64 下的精确位置
/// - raw 文件名长度、条目上限、长度/溢出和中央目录终结 signature（EOCD / ZIP64 EOCD /
///   ZIP64 locator / 合法 digital signature）
///
/// 不缓存全部 raw 文件名，仅在哈希冲突时回读已见名字做精确比对；条目数受 `limits.max_entries` 约束。
/// 独立调用者可在打开 `ZipArchive` 前使用本 helper 预检，调用后需自行将 reader 复位。
pub fn validate_zip_reader<R: Read + Seek>(reader: &mut R, limits: &ZipLimits) -> Result<usize> {
    let (cd_start, visible_len, archive_offset) = {
        let archive =
            zip::ZipArchive::new(&mut *reader).map_err(|e| CoreError::Zip(e.to_string()))?;
        (
            archive.central_directory_start(),
            archive.len(),
            archive.offset(),
        )
    };
    let file_len = reader.seek(SeekFrom::End(0))?;
    if cd_start > file_len || archive_offset > cd_start {
        return Err(CoreError::Zip("ZIP 中央目录偏移非法".into()));
    }
    if visible_len > limits.max_entries {
        return Err(CoreError::LimitExceeded("ZIP 条目数超过上限".into()));
    }
    reader.seek(SeekFrom::Start(cd_start))?;

    let mut raw_count = 0usize;
    // hash -> 已见 raw filename 的 (文件内偏移, 长度)；命中时回读原字节精确比较。
    let mut seen: HashMap<u64, Vec<(u64, usize)>> = HashMap::new();
    let mut name_buf = Vec::new();

    loop {
        let pos = reader.stream_position()?;
        if pos > file_len {
            return Err(CoreError::Zip("ZIP 中央目录超出文件末尾".into()));
        }
        let mut sig = [0u8; 4];
        if let Err(e) = reader.read_exact(&mut sig) {
            return if e.kind() == std::io::ErrorKind::UnexpectedEof {
                Err(CoreError::Zip("ZIP 中央目录缺少完整终结 signature".into()))
            } else {
                Err(e.into())
            };
        }
        match sig {
            CD_HEADER_SIG => {
                if raw_count >= limits.max_entries {
                    return Err(CoreError::LimitExceeded("ZIP 原始条目数超过上限".into()));
                }
                // sig 已读取，余下 42 字节；偏移相对 46 字节固定头起始位置减 4。
                let mut rest = [0u8; 42];
                reader.read_exact(&mut rest)?;
                let name_len = u16::from_le_bytes([rest[24], rest[25]]) as usize;
                let extra_len = u16::from_le_bytes([rest[26], rest[27]]) as u64;
                let comment_len = u16::from_le_bytes([rest[28], rest[29]]) as u64;
                let attrs = u32::from_le_bytes([rest[34], rest[35], rest[36], rest[37]]);
                if attrs & 0x400 != 0 {
                    return Err(CoreError::Zip("ZIP 包含 Windows reparse point 条目".into()));
                }
                if name_len > MAX_RAW_NAME_LEN {
                    return Err(CoreError::Zip("ZIP raw 条目名过长".into()));
                }
                let name_pos = pos.checked_add(CD_FIXED_HEADER_LEN)
                    .ok_or_else(|| CoreError::Zip("ZIP 中央目录偏移溢出".into()))?;
                let after_name = name_pos
                    .checked_add(name_len as u64)
                    .and_then(|p| p.checked_add(extra_len))
                    .and_then(|p| p.checked_add(comment_len))
                    .ok_or_else(|| CoreError::Zip("ZIP 中央目录长度溢出".into()))?;
                if after_name > file_len {
                    return Err(CoreError::Zip("ZIP 中央目录条目被截断".into()));
                }
                name_buf.resize(name_len, 0);
                reader.read_exact(&mut name_buf)?;
                let hash = {
                    let mut hasher = std::collections::hash_map::DefaultHasher::new();
                    name_buf.hash(&mut hasher);
                    hasher.finish()
                };
                if let Some(prev_list) = seen.get_mut(&hash) {
                    let mut prev_buf = Vec::new();
                    for &(prev_pos, prev_len) in prev_list.iter() {
                        prev_buf.resize(prev_len, 0);
                        let cur = reader.stream_position()?;
                        reader.seek(SeekFrom::Start(prev_pos))?;
                        reader.read_exact(&mut prev_buf)?;
                        reader.seek(SeekFrom::Start(cur))?;
                        if prev_buf == name_buf {
                            return Err(CoreError::Zip(
                                "ZIP 含完全相同 raw 文件名（zip 2 会静默去重）".into(),
                            ));
                        }
                    }
                    prev_list.push((name_pos, name_len));
                } else {
                    seen.insert(hash, vec![(name_pos, name_len)]);
                }
                reader.seek(SeekFrom::Start(after_name))?;
                raw_count += 1;
            }
            EOCD_SIG => {
                terminator_fits(pos, 22, file_len)?;
                break;
            }
            ZIP64_EOCD_SIG => {
                terminator_fits(pos, 56, file_len)?;
                break;
            }
            ZIP64_LOCATOR_SIG => {
                terminator_fits(pos, 20, file_len)?;
                break;
            }
            DIGITAL_SIGNATURE_SIG => {
                terminator_fits(pos, 6, file_len)?;
                break;
            }
            _ => return Err(CoreError::Zip("ZIP 中央目录结构非法".into())),
        }
    }
    if raw_count != visible_len {
        return Err(CoreError::Zip(
            "ZIP 原始条目数与 zip crate 可见条目数不一致（疑似同名去重）".into(),
        ));
    }
    Ok(raw_count)
}

pub fn validate_entry_name(name: &str) -> Result<PathBuf> {
    if name.len() > 2048 || name.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7f) {
        return Err(CoreError::Zip("ZIP 条目名包含控制字符或过长".into()));
    }
    if name.contains(['<', '>', '"', '|', '?', '*']) {
        return Err(CoreError::Zip("ZIP 条目名包含非法字符".into()));
    }
    safe_relative_path(name).map_err(|_| CoreError::Zip(format!("ZIP 条目路径不安全: {name}")))
}

/// 将已校验的相对路径按组件统一为 `/` 分隔的键（保留原始大小写）。
/// 不依赖 `PathBuf::to_string_lossy()`：Windows 上 `PathBuf` 显示为 `\` 分隔。
fn slash_key(rel: &Path) -> Result<String> {
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => {
                let s = part
                    .to_str()
                    .ok_or_else(|| CoreError::Zip("ZIP 条目路径非 UTF-8".into()))?;
                parts.push(s.to_owned());
            }
            _ => return Err(CoreError::Zip("ZIP 条目路径不安全".into())),
        }
    }
    if parts.is_empty() {
        return Err(CoreError::Zip("ZIP 条目路径为空".into()));
    }
    Ok(parts.join("/"))
}

/// 读取并校验小型 manifest（如 `manifest.json` / `modrinth.index.json`）。
pub fn read_manifest_from_zip<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    name: &str,
    limit: u64,
) -> Result<Vec<u8>> {
    let _rel = validate_entry_name(name)?;
    let mut file = archive
        .by_name(name)
        .map_err(|_| CoreError::Zip(format!("缺少 {name}")))?;
    if file.is_dir() || zip_entry_is_unsafe(&file) || file.encrypted() {
        return Err(CoreError::Zip("manifest 条目类型非法".into()));
    }
    if !matches!(file.compression(), CompressionMethod::Stored | CompressionMethod::Deflated) {
        return Err(CoreError::Zip("manifest 压缩算法不受支持".into()));
    }
    let expected_size = file.size();
    if expected_size > limit {
        return Err(CoreError::LimitExceeded("manifest 超过大小上限".into()));
    }
    let mut buf = Vec::new();
    (&mut file).take(limit + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > limit || buf.len() as u64 != expected_size {
        return Err(CoreError::LimitExceeded("manifest 大小不符".into()));
    }
    Ok(buf)
}

/// 推荐入口：从原始 reader 严格预检 Central Directory（raw 精确重名去重、reparse point、
/// 上限与结构完整性），再重开 `ZipArchive` 安全解压。
pub fn extract_zip_reader<R: Read + Seek>(
    mut reader: R,
    target_dir: &Path,
    prefix_filter: Option<&str>,
    limits: &ZipLimits,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<Vec<PathBuf>> {
    validate_zip_reader(&mut reader, limits)?;
    reader.rewind()?;
    let mut archive = zip::ZipArchive::new(reader).map_err(|e| CoreError::Zip(e.to_string()))?;
    extract_zip_safe(&mut archive, target_dir, prefix_filter, limits, cancel)
}

/// 安全解压整个 ZIP 到 `target_dir`；`prefix_filter` 为 Some 时只解压该前缀下的条目，
/// 但仍会校验归档内全部条目以防 zip-slip / 符号链接 / 重名 / 炸弹。
/// 失败时回滚本次创建的所有文件和目录。
///
/// 注意：本入口只拿到已构造的 `ZipArchive`，无法访问原始 reader；zip 2 的 `IndexMap`
/// 可能在构造时静默吞掉完全相同 central directory 名字的条目。因此本函数仅适用于
/// 已经由 `validate_zip_reader` / `extract_zip_reader` 预检过的 archive；未经预检的
/// 原始字节流必须使用 `extract_zip_reader`（或先调用 `validate_zip_reader`）以获得
/// raw exact duplicate / raw reparse point 防护。
pub fn extract_zip_safe<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    target_dir: &Path,
    prefix_filter: Option<&str>,
    limits: &ZipLimits,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<Vec<PathBuf>> {
    use std::sync::atomic::Ordering;
    std::fs::create_dir_all(target_dir)?;
    let count = archive.len();
    if count > limits.max_entries {
        return Err(CoreError::LimitExceeded("ZIP 条目数超过上限".into()));
    }
    let filter = match prefix_filter {
        Some(p) => Some(
            slash_key(&safe_relative_path(p).map_err(|_| CoreError::Zip("解压前缀不安全".into()))?)?,
        ),
        None => None,
    };

    // 第一遍：验证所有条目名称、类型、冲突、压缩率与总大小。
    let mut files: Vec<(usize, PathBuf, u64)> = Vec::new();
    let mut dirs: HashSet<String> = HashSet::new();
    let mut file_set: HashSet<String> = HashSet::new();
    let mut total_uncompressed = 0u64;
    let mut total_compressed = 0u64;
    for i in 0..count {
        if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
            return Err(CoreError::Cancelled);
        }
        let f = archive.by_index(i).map_err(|e| CoreError::Zip(e.to_string()))?;
        let raw = f.name().to_owned();
        if f.enclosed_name().is_none() {
            return Err(CoreError::Zip(format!("ZIP 条目越界: {raw}")));
        }
        let rel = validate_entry_name(&raw)?;
        if zip_entry_is_unsafe(&f) || f.encrypted() {
            return Err(CoreError::Zip("ZIP 包含符号链接、加密或特殊文件".into()));
        }
        if !matches!(f.compression(), CompressionMethod::Stored | CompressionMethod::Deflated) {
            return Err(CoreError::Zip("ZIP 压缩算法不受支持".into()));
        }
        let key = slash_key(&rel)?;
        // Windows/NTFS 大小写不敏感：统一折叠大小写，保守拒绝大小写别名。
        let lower = key.to_lowercase();
        if f.is_dir() {
            if f.size() != 0 {
                return Err(CoreError::Zip("目录条目不应包含数据".into()));
            }
            if !dirs.insert(lower) {
                return Err(CoreError::Zip("ZIP 存在重复目录条目".into()));
            }
        } else {
            if !file_set.insert(lower) {
                return Err(CoreError::Zip("ZIP 存在重复文件条目".into()));
            }
            let size = f.size();
            let comp = f.compressed_size();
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
            if total_uncompressed >= 16 * 1024 * 1024
                && total_compressed > 0
                && total_uncompressed / total_compressed > 400
            {
                return Err(CoreError::LimitExceeded("ZIP 总压缩率异常".into()));
            }
            let keep = match &filter {
                Some(p) => key == *p || key.starts_with(&format!("{p}/")),
                None => true,
            };
            if keep {
                files.push((i, rel, size));
            }
        }
    }
    // 全量收集后检查冲突（无顺序依赖）：
    // 允许合法的显式/隐式目录祖先；拒绝同路径 file/dir，以及任何路径的父级是文件(file/file、file/dir)。
    for key in &file_set {
        if dirs.contains(key) {
            return Err(CoreError::Zip("ZIP 文件与目录路径冲突".into()));
        }
    }
    for (set, label) in [(&file_set, "ZIP 文件互为路径前缀冲突"), (&dirs, "ZIP 文件与目录路径冲突")] {
        for key in set {
            for (sep, _) in key.match_indices('/') {
                if file_set.contains(&key[..sep]) {
                    return Err(CoreError::Zip(label.into()));
                }
            }
        }
    }

    // 第二遍：逐个解压到 .part 后原子 rename；任何失败全部回滚。
    let mut written: Vec<PathBuf> = Vec::new();
    let mut created_dirs: Vec<PathBuf> = Vec::new();
    let res = (|| -> Result<Vec<PathBuf>> {
        let mut out_paths = Vec::new();
        for (idx, rel, expected_size) in files {
            if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
                return Err(CoreError::Cancelled);
            }
            let dest = contained_join(target_dir, &rel)?;
            if let Ok(meta) = std::fs::symlink_metadata(&dest) {
                if !meta.file_type().is_file() {
                    return Err(CoreError::Path("解压目标已存在且不是普通文件".into()));
                }
            }
            if let Some(parent) = dest.parent() {
                ensure_dirs_recorded(parent, target_dir, &mut created_dirs)?;
            }
            let mut f = archive.by_index(idx).map_err(|e| CoreError::Zip(e.to_string()))?;
            let mut tmp = dest.to_path_buf();
            tmp.set_file_name(format!(
                ".{}.{}.importpart",
                dest.file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "file".into()),
                idx
            ));
            let mut nread = 0u64;
            {
                let mut out = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&tmp)?;
                use std::io::Write;
                let mut buf = [0u8; 64 * 1024];
                loop {
                    let n = f.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    out.write_all(&buf[..n])?;
                    nread += n as u64;
                    if nread > expected_size {
                        return Err(CoreError::Zip("ZIP 条目实际大小超过声明".into()));
                    }
                }
                out.flush()?;
            }
            if expected_size != nread {
                let _ = std::fs::remove_file(&tmp);
                return Err(CoreError::Zip("ZIP 条目大小校验失败".into()));
            }
            std::fs::rename(&tmp, &dest)?;
            written.push(dest.clone());
            out_paths.push(dest);
        }
        Ok(out_paths)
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

fn ensure_dirs_recorded(dir: &Path, root: &Path, created: &mut Vec<PathBuf>) -> Result<()> {
    let mut stack = Vec::new();
    let mut cur = dir;
    while cur != root && cur.starts_with(root) {
        if cur.exists() {
            let meta = std::fs::symlink_metadata(cur)?;
            if meta.file_type().is_symlink() {
                return Err(CoreError::Path("解压父目录为符号链接".into()));
            }
            break;
        }
        stack.push(cur.to_path_buf());
        match cur.parent() {
            Some(p) => cur = p,
            None => break,
        }
    }
    for p in stack.into_iter().rev() {
        std::fs::create_dir(&p)?;
        created.push(p);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use std::sync::atomic::{AtomicU64, Ordering};
    use zip::write::{FileOptions, ZipWriter};

    enum Entry<'a> {
        Dir(&'a str),
        File(&'a str, &'a [u8]),
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "startrail-ziputil-{}-{}-{}",
                tag,
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let owned: Vec<Entry<'_>> = entries
            .iter()
            .map(|(name, data)| Entry::File(name, data))
            .collect();
        make_zip_entries(&owned)
    }

    fn make_zip_entries(entries: &[Entry<'_>]) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut w = ZipWriter::new(&mut buf);
            for entry in entries {
                let opt = || {
                    FileOptions::<()>::default().compression_method(CompressionMethod::Deflated)
                };
                match *entry {
                    Entry::Dir(name) => w.add_directory(name, opt()).unwrap(),
                    Entry::File(name, data) => {
                        w.start_file(name, opt()).unwrap();
                        w.write_all(data).unwrap();
                    }
                }
            }
            w.finish().unwrap();
        }
        buf.into_inner()
    }

    fn cd_offsets(bytes: &[u8]) -> Vec<usize> {
        bytes
            .windows(4)
            .enumerate()
            .filter(|(_, w)| *w == b"PK\x01\x02")
            .map(|(i, _)| i)
            .collect()
    }

    /// 将第 `which` 个 Central Directory 文件名改写为等长的 `to`，
    /// 构造 ZipWriter 拒绝创建的重复/别名 ZIP（真实可读的两条独立条目）。
    fn patch_cd_name(bytes: &mut Vec<u8>, which: usize, to: &str) {
        let cd = cd_offsets(bytes)[which];
        let len_off = cd + 28;
        let name_len = u16::from_le_bytes([bytes[len_off], bytes[len_off + 1]]) as usize;
        assert_eq!(name_len, to.len());
        let name_off = cd + 46;
        bytes[name_off..name_off + name_len].copy_from_slice(to.as_bytes());
    }

    /// 改写 Central Directory 的 external_attributes（+38, u32 LE）。
    fn patch_cd_attrs(bytes: &mut Vec<u8>, which: usize, attrs: u32) {
        let off = cd_offsets(bytes)[which] + 38;
        bytes[off..off + 4].copy_from_slice(&attrs.to_le_bytes());
    }

    /// 改写第 `which` 个 Local File Header 的文件名为等长 `to`，与 CD 改写配套。
    fn patch_local_name(bytes: &mut Vec<u8>, which: usize, to: &str) {
        let local: Vec<usize> = bytes
            .windows(4)
            .enumerate()
            .filter(|(_, w)| *w == b"PK\x03\x04")
            .map(|(i, _)| i)
            .collect();
        let hdr = local[which];
        let len_off = hdr + 26;
        let name_len = u16::from_le_bytes([bytes[len_off], bytes[len_off + 1]]) as usize;
        assert_eq!(name_len, to.len());
        let name_off = hdr + 30;
        bytes[name_off..name_off + name_len].copy_from_slice(to.as_bytes());
    }

    fn make_zip_comment(
        entries: &[Entry<'_>],
        comment: &str,
        zip64_comment: Option<&str>,
    ) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut w = ZipWriter::new(&mut buf);
            for entry in entries {
                let opt = || {
                    FileOptions::<()>::default().compression_method(CompressionMethod::Deflated)
                };
                match *entry {
                    Entry::Dir(name) => w.add_directory(name, opt()).unwrap(),
                    Entry::File(name, data) => {
                        w.start_file(name, opt()).unwrap();
                        w.write_all(data).unwrap();
                    }
                }
            }
            w.set_comment(comment);
            if let Some(z64) = zip64_comment {
                w.set_zip64_comment(Some(z64));
            }
            w.finish().unwrap();
        }
        buf.into_inner()
    }

    fn eocd_offset(bytes: &[u8]) -> usize {
        assert!(bytes.len() >= 22);
        bytes
            .windows(4)
            .rposition(|w| w == b"PK\x05\x06")
            .unwrap()
    }

    /// 将 EOCD 的 ZIP64 哨兵值置位，使 zip 2 真正走 EOCD64 + locator 解析分支。
    fn force_zip64_eocd_sentinel(bytes: &mut [u8]) {
        let eocd = eocd_offset(bytes);
        bytes[eocd + 8..eocd + 10].copy_from_slice(&u16::MAX.to_le_bytes());
        bytes[eocd + 10..eocd + 12].copy_from_slice(&u16::MAX.to_le_bytes());
        bytes[eocd + 16..eocd + 20].copy_from_slice(&u32::MAX.to_le_bytes());
    }

    /// 在最后一个 CD 条目与 EOCD 之间插入合法 digital signature 记录（PK\x05\x05）。
    fn insert_digital_signature(bytes: &mut Vec<u8>) {
        let eocd = eocd_offset(bytes);
        let record: &[u8] = b"PK\x05\x05\x04\x00SIG!";
        bytes.splice(eocd..eocd, record.iter().copied());
        let size_off = eocd + record.len() + 12; // EOCD central_directory_size
        let old = u32::from_le_bytes([
            bytes[size_off],
            bytes[size_off + 1],
            bytes[size_off + 2],
            bytes[size_off + 3],
        ]);
        bytes[size_off..size_off + 4].copy_from_slice(&(old + record.len() as u32).to_le_bytes());
    }

    fn extract(bytes: Vec<u8>, root: &Path, prefix: Option<&str>) -> Result<Vec<PathBuf>> {
        extract_zip_reader(
            Cursor::new(bytes),
            root,
            prefix,
            &ZipLimits::default(),
            None,
        )
    }

    #[test]
    fn rejects_traversal_and_symlink_unsafe_entries() {
        assert!(validate_entry_name("../evil").is_err());
        assert!(validate_entry_name("/abs").is_err());
        assert!(validate_entry_name("C:/evil").is_err());
        assert!(validate_entry_name("a\\..\\b").is_err());
        assert!(is_unsafe_raw_attributes(0x400, 0));
        // Unix symlink 0o120000 in high 16 bits, host OS 3 = Unix
        assert!(is_unsafe_raw_attributes(0o120000 << 16, 3));
        assert!(!is_unsafe_raw_attributes(0o100644 << 16, 3));
    }

    #[test]
    fn extracts_valid_zip_and_rejects_duplicate() {
        let root = TempDir::new("base");
        let bytes = make_zip(&[("overrides/mods/a.jar", b"A"), ("manifest.json", b"{}")]);
        assert!(!has_dos_reparse_points(&mut Cursor::new(&bytes)).unwrap());
        let out = extract(bytes, root.path(), Some("overrides")).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(std::fs::read(root.path().join("overrides/mods/a.jar")).unwrap(), b"A");
        assert!(!root.path().join("manifest.json").exists());

        let dup_case = make_zip(&[("a.txt", b"1"), ("A.TXT", b"2")]);
        assert!(extract(dup_case, root.path(), None).is_err());
    }

    #[test]
    fn detects_dos_reparse_attribute_in_central_directory() {
        let mut bytes = make_zip(&[("evil.txt", b"x")]);
        // Central directory 固定头 +38 为 external_attributes(u32 LE)，0x400 落在第 2 字节。
        let cd = bytes.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        bytes[cd + 39] |= 0x04;
        assert!(has_dos_reparse_points(&mut Cursor::new(&bytes)).unwrap());
    }

    #[test]
    fn extracts_jre_explicit_dirs_and_prefix_filter() {
        let root = TempDir::new("jre");
        let bytes = make_zip_entries(&[
            Entry::Dir("root/"),
            Entry::Dir("root/bin/"),
            Entry::File("root/bin/java.exe", b"JAVA_EXE"),
            Entry::Dir("root/lib/"),
            Entry::File("root/lib/rt.jar", b"RT_JAR"),
            Entry::File("manifest.json", b"{}"),
        ]);
        let out = extract(bytes.clone(), root.path(), Some("root")).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(
            std::fs::read(root.path().join("root/bin/java.exe")).unwrap(),
            b"JAVA_EXE"
        );
        assert_eq!(
            std::fs::read(root.path().join("root/lib/rt.jar")).unwrap(),
            b"RT_JAR"
        );
        assert!(!root.path().join("manifest.json").exists());

        // 子前缀与 Windows 反斜杠前缀都按统一 `/` 键匹配。
        let sub = TempDir::new("jre-sub");
        let out = extract(bytes.clone(), sub.path(), Some("root/bin")).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(
            std::fs::read(sub.path().join("root/bin/java.exe")).unwrap(),
            b"JAVA_EXE"
        );
        let win_filter = TempDir::new("jre-win-filter");
        let out = extract(bytes, win_filter.path(), Some("root\\bin")).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(
            std::fs::read(win_filter.path().join("root/bin/java.exe")).unwrap(),
            b"JAVA_EXE"
        );
    }

    #[test]
    fn explicit_dirs_and_implicit_parents_are_order_independent() {
        let root = TempDir::new("order");
        // 显式目录出现在文件之后
        let dirs_after = make_zip_entries(&[
            Entry::File("root/bin/java.exe", b"JAVA_EXE"),
            Entry::Dir("root/bin/"),
            Entry::Dir("root/"),
        ]);
        let out = extract(dirs_after, root.path(), Some("root")).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(
            std::fs::read(root.path().join("root/bin/java.exe")).unwrap(),
            b"JAVA_EXE"
        );

        // 无显式目录（隐式父目录）
        let implicit = make_zip_entries(&[Entry::File("root/bin/java.exe", b"IMPLICIT")]);
        let out = extract(implicit, root.path(), Some("root")).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(
            std::fs::read(root.path().join("root/bin/java.exe")).unwrap(),
            b"IMPLICIT"
        );

        // 仅部分显式目录
        let partial = make_zip_entries(&[
            Entry::Dir("root/bin/"),
            Entry::File("root/bin/java.exe", b"PARTIAL"),
        ]);
        assert!(extract(partial, root.path(), Some("root")).is_ok());
    }

    #[test]
    fn rejects_file_as_ancestor_in_any_order_case_and_slash_alias() {
        let root = TempDir::new("ancestor");
        let cases = [
            // file/file，父先子后
            vec![Entry::File("a", b"1"), Entry::File("a/b.txt", b"2")],
            // file/file，子先父后
            vec![Entry::File("a/b.txt", b"2"), Entry::File("a", b"1")],
            // file/dir，两种顺序
            vec![Entry::File("a", b"1"), Entry::Dir("a/b/")],
            vec![Entry::Dir("a/b/"), Entry::File("a", b"1")],
            // file/dir 大小写别名，两种顺序
            vec![Entry::File("A", b"1"), Entry::Dir("a/b/")],
            vec![Entry::Dir("a/b/"), Entry::File("A", b"1")],
            // 大小写不敏感祖先冲突
            vec![Entry::File("A", b"1"), Entry::File("a/b.txt", b"2")],
            vec![Entry::File("a/b.txt", b"2"), Entry::File("A", b"1")],
            // Windows 反斜杠 + 大小写别名
            vec![Entry::File("root\\bin", b"1"), Entry::File("ROOT/bin/java.exe", b"2")],
            // 冲突位于 prefix_filter 忽略的路径，也必须拒绝
            vec![
                Entry::File("keep/ok.txt", b"ok"),
                Entry::File("other/x", b"1"),
                Entry::File("OTHER/x/y", b"2"),
            ],
        ];
        for (i, entries) in cases.iter().enumerate() {
            let prefix = if i == cases.len() - 1 { Some("keep") } else { None };
            assert!(
                extract(make_zip_entries(entries), root.path(), prefix).is_err(),
                "case {i} should be rejected"
            );
        }
    }

    #[test]
    fn rejects_same_key_file_and_dir_in_both_orders() {
        let root = TempDir::new("samekey");
        let cases: &[Vec<Entry<'_>>] = &[
            vec![Entry::Dir("root/bin/"), Entry::File("root/bin", b"x")],
            vec![Entry::File("root/bin", b"x"), Entry::Dir("root/bin/")],
            vec![Entry::Dir("root/"), Entry::File("ROOT", b"x")],
            vec![Entry::File("root\\bin", b"x"), Entry::Dir("root/bin/")],
            vec![
                Entry::Dir("keep/"),
                Entry::File("other/dir", b"x"),
                Entry::Dir("OTHER/DIR/"),
            ],
        ];
        for (i, entries) in cases.iter().enumerate() {
            let prefix = if i == cases.len() - 1 { Some("keep") } else { None };
            assert!(
                extract(make_zip_entries(entries), root.path(), prefix).is_err(),
                "case {i} should be rejected"
            );
        }
    }

    #[test]
    fn rejects_duplicate_dirs_and_files_including_raw_cd_alias() {
        let root = TempDir::new("dup");
        // ZipWriter 允许大小写变体和反斜杠别名，这些必须被拒绝。
        assert!(extract(make_zip_entries(&[Entry::Dir("root/"), Entry::Dir("ROOT/")]), root.path(), None).is_err());
        assert!(extract(make_zip(&[("a.txt", b"1"), ("A.TXT", b"2")]), root.path(), None).is_err());
        assert!(extract(make_zip(&[("a/b.txt", b"1"), ("a\\b.txt", b"2")]), root.path(), None).is_err());

        // 等长原始 Central Directory 改写：zip 2 的 IndexMap 会折叠精确同名条目，
        // 因此构造大小写别名（ZipWriter 拒绝、但归档 reader 真实可见的两条独立条目）。
        let mut dup_files = make_zip(&[("a.txt", b"1"), ("b.txt", b"2")]);
        patch_cd_name(&mut dup_files, 1, "A.TXT");
        assert_eq!(zip::ZipArchive::new(Cursor::new(&dup_files)).unwrap().len(), 2);
        assert!(extract(dup_files, root.path(), None).is_err());

        let mut dup_dirs = make_zip_entries(&[Entry::Dir("d/"), Entry::Dir("e/")]);
        patch_cd_name(&mut dup_dirs, 1, "D/");
        assert_eq!(zip::ZipArchive::new(Cursor::new(&dup_dirs)).unwrap().len(), 2);
        assert!(extract(dup_dirs, root.path(), None).is_err());
    }

    #[test]
    fn malicious_entries_outside_prefix_filter_still_rejected() {
        let root = TempDir::new("malicious");
        // zip-slip 位于 filter 之外
        let slip = make_zip_entries(&[
            Entry::File("root/ok.txt", b"ok"),
            Entry::File("../evil.txt", b"evil"),
        ]);
        assert!(extract(slip, root.path(), Some("root")).is_err());
        assert!(!root.path().join("root/ok.txt").exists());

        // Unix 符号链接（0o120777）位于 filter 之外
        let mut symlink = make_zip_entries(&[
            Entry::File("root/ok.txt", b"ok"),
            Entry::File("other/link", b"../escape"),
        ]);
        patch_cd_attrs(&mut symlink, 1, (0o120777 << 16) | 0x10);
        assert!(extract(symlink, root.path(), Some("root")).is_err());

        // DOS reparse point 位于 filter 之外
        let mut reparse = make_zip_entries(&[
            Entry::File("root/ok.txt", b"ok"),
            Entry::File("other/evil.txt", b"evil"),
        ]);
        patch_cd_attrs(&mut reparse, 1, 0x400);
        assert!(extract(reparse, root.path(), Some("root")).is_err());

        // 大小/条目上限在 filter 之外仍生效
        let mut limits = ZipLimits::default();
        limits.max_entries = 1;
        assert!(extract_zip_reader(
            Cursor::new(make_zip(&[("root/ok.txt", b"ok"), ("other/big", b"x")])),
            root.path(),
            Some("root"),
            &limits,
            None
        )
        .is_err());
        limits = ZipLimits::default();
        limits.max_total_bytes = 1;
        assert!(extract_zip_reader(
            Cursor::new(make_zip(&[("root/ok.txt", b"ok"), ("other/big", b"0123456789")])),
            root.path(),
            Some("root"),
            &limits,
            None
        )
        .is_err());
    }

    #[test]
    fn rejects_exact_raw_duplicate_silently_deduped_by_zip2() {
        let root = TempDir::new("exact-dup");
        let mut bytes = make_zip(&[("a.txt", b"1"), ("b.txt", b"2")]);
        patch_cd_name(&mut bytes, 1, "a.txt");
        patch_local_name(&mut bytes, 1, "a.txt");

        // 证明 zip 2 在公开 len()/by_index() 前静默吞掉完全相同的 central directory 名字。
        let mut archive = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
        assert_eq!(archive.len(), 1);
        assert_eq!(archive.by_index(0).unwrap().name(), "a.txt");
        drop(archive);

        assert!(validate_zip_reader(&mut Cursor::new(&bytes), &ZipLimits::default())
            .unwrap_err()
            .to_string()
            .contains("完全相同 raw 文件名"));
        assert!(extract(bytes, root.path(), None).is_err());
        assert!(!root.path().join("a.txt").exists());
    }

    #[test]
    fn rejects_exact_raw_duplicate_dirs_and_outside_prefix_filter() {
        let root = TempDir::new("exact-dup-prefix");
        // "keep/ok.txt" 与 "other/x.txt" 均为 11 字节，可等长替换。
        let mut files = make_zip(&[("keep/ok.txt", b"ok"), ("other/x.txt", b"evil")]);
        patch_cd_name(&mut files, 1, "keep/ok.txt");
        patch_local_name(&mut files, 1, "keep/ok.txt");
        assert_eq!(zip::ZipArchive::new(Cursor::new(&files)).unwrap().len(), 1);
        assert!(extract(files, root.path(), Some("keep")).is_err());
        assert!(!root.path().join("keep/ok.txt").exists());

        let mut dirs = make_zip_entries(&[Entry::Dir("d/"), Entry::Dir("e/")]);
        patch_cd_name(&mut dirs, 1, "d/");
        assert_eq!(zip::ZipArchive::new(Cursor::new(&dirs)).unwrap().len(), 1);
        assert!(validate_zip_reader(&mut Cursor::new(&dirs), &ZipLimits::default()).is_err());
        assert!(extract(dirs, root.path(), None).is_err());
    }

    #[test]
    fn sfx_zip_extracts_and_rejects_raw_reparse_and_exact_dup() {
        let root = TempDir::new("sfx");
        let prefix = b"#!/bin/sh\necho self-extracting-stub\n";
        let mut bytes = prefix.to_vec();
        bytes.extend(make_zip_entries(&[
            Entry::Dir("root/"),
            Entry::File("root/bin/java.exe", b"JAVA"),
        ]));
        let archive = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
        assert_eq!(archive.offset(), prefix.len() as u64);
        assert_eq!(archive.central_directory_start() > prefix.len() as u64, true);
        drop(archive);
        assert_eq!(validate_zip_reader(&mut Cursor::new(&bytes), &ZipLimits::default()).unwrap(), 2);
        let out = extract(bytes.clone(), root.path(), Some("root")).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(std::fs::read(root.path().join("root/bin/java.exe")).unwrap(), b"JAVA");

        // 旧 has_dos_reparse_points 在 SFX 下会按相对 CD 偏移误读前缀而漏报；严格 scanner 必须抓到。
        let mut reparse = bytes.clone();
        patch_cd_attrs(&mut reparse, 1, 0x400);
        assert!(!has_dos_reparse_points(&mut Cursor::new(&reparse)).unwrap());
        assert!(extract(reparse, root.path(), Some("root")).is_err());

        let mut dup = prefix.to_vec();
        let mut inner = make_zip(&[("a.txt", b"1"), ("b.txt", b"2")]);
        patch_cd_name(&mut inner, 1, "a.txt");
        patch_local_name(&mut inner, 1, "a.txt");
        dup.extend(inner);
        assert_eq!(zip::ZipArchive::new(Cursor::new(&dup)).unwrap().len(), 1);
        assert!(extract(dup, root.path(), None).is_err());
    }

    #[test]
    fn zip64_and_zip_comment_fixtures_accepted_and_malicious_variants_rejected() {
        let root = TempDir::new("zip64");
        // set_zip64_comment 生成 EOCD64 + locator；将 EOCD 置为 ZIP64 哨兵使 zip 2 真正走 ZIP64 分支，
        // 无需 >4 GiB 数据即可覆盖真实 ZIP64 结构。
        let mut zip64 = make_zip_comment(
            &[Entry::Dir("root/"), Entry::File("root/a.txt", b"A"), Entry::File("m.json", b"{}")],
            "zip64-comment",
            Some("z64-ext"),
        );
        force_zip64_eocd_sentinel(&mut zip64);
        let archive = zip::ZipArchive::new(Cursor::new(&zip64)).unwrap();
        assert!(archive.zip64_comment().is_some());
        assert_eq!(archive.comment(), b"zip64-comment");
        drop(archive);
        assert_eq!(validate_zip_reader(&mut Cursor::new(&zip64), &ZipLimits::default()).unwrap(), 3);
        let out = extract(zip64.clone(), root.path(), Some("root")).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(std::fs::read(root.path().join("root/a.txt")).unwrap(), b"A");

        let mut reparse = zip64.clone();
        patch_cd_attrs(&mut reparse, 1, 0x400);
        assert!(extract(reparse, root.path(), Some("root")).is_err());

        let mut zip64_dup = make_zip_comment(
            &[Entry::File("a.txt", b"1"), Entry::File("b.txt", b"2")],
            "zip64-comment",
            Some("z64"),
        );
        force_zip64_eocd_sentinel(&mut zip64_dup);
        patch_cd_name(&mut zip64_dup, 1, "a.txt");
        patch_local_name(&mut zip64_dup, 1, "a.txt");
        assert_eq!(zip::ZipArchive::new(Cursor::new(&zip64_dup)).unwrap().len(), 1);
        assert!(extract(zip64_dup, root.path(), None).is_err());

        // 普通 ZIP 注释 + 合法 digital signature 终结特殊情况。
        let mut comment = make_zip_comment(&[Entry::File("ok.txt", b"OK")], "normal-comment", None);
        assert_eq!(extract(comment.clone(), root.path(), None).unwrap().len(), 1);
        insert_digital_signature(&mut comment);
        assert!(zip::ZipArchive::new(Cursor::new(&comment)).is_ok());
        assert_eq!(validate_zip_reader(&mut Cursor::new(&comment), &ZipLimits::default()).unwrap(), 1);
        assert_eq!(extract(comment, root.path(), None).unwrap().len(), 1);
    }

    #[test]
    fn rejects_truncated_headers_non_utf8_and_entry_limit_in_raw_scan() {
        let root = TempDir::new("trunc");
        let valid = make_zip(&[("ok.txt", b"ok")]);
        // 截断 EOCD 头部。
        assert!(extract(valid[..valid.len() - 3].to_vec(), root.path(), None).is_err());
        // 截断中央目录固定头，但保留完整 EOCD（伪造 EOCD 条目数 1）。
        let mut truncated_cd = make_zip(&[("ok.txt", b"ok")]);
        let cd = cd_offsets(&truncated_cd)[0];
        let eocd = eocd_offset(&truncated_cd);
        truncated_cd.drain(cd + 10..eocd); // 保留 CD 前 10 字节 + EOCD
        assert!(validate_zip_reader(&mut Cursor::new(&truncated_cd), &ZipLimits::default()).is_err());
        assert!(extract(truncated_cd, root.path(), None).is_err());

        // 非 UTF-8 raw 文件名：不崩溃，且被安全处理（拒绝或仅作为合法路径）。
        let mut non_utf8 = make_zip(&[("café.txt", b"1")]); // UTF-8 flag，多字节名字
        let cd = cd_offsets(&non_utf8)[0];
        non_utf8[cd + 46] = 0xFF; // 破坏 UTF-8，zip 2 保守 lossy 解码
        let _ = validate_zip_reader(&mut Cursor::new(&non_utf8), &ZipLimits::default());
        let _ = extract(non_utf8, root.path(), None);

        // max_entries 在 raw 预检阶段生效（包括 exact duplicate）。
        let mut dup = make_zip(&[("a.txt", b"1"), ("b.txt", b"2")]);
        patch_cd_name(&mut dup, 1, "a.txt");
        patch_local_name(&mut dup, 1, "a.txt");
        let mut limits = ZipLimits::default();
        limits.max_entries = 1;
        assert!(matches!(
            validate_zip_reader(&mut Cursor::new(&dup), &limits),
            Err(CoreError::LimitExceeded(_))
        ));
        assert!(extract_zip_reader(Cursor::new(dup), root.path(), None, &limits, None).is_err());
    }
}
