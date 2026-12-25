//! 路径安全：实例 ID 与相对路径白名单校验、目录 containment。
//! Windows 特别注意：盘符、UNC、ADS(`:`)、保留设备名、末尾空格/点、大小写不敏感。

use crate::error::{CoreError, Result};
use std::path::{Component, Path, PathBuf};

const RESERVED_WINDOWS_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "CLOCK$", "COM1", "COM2", "COM3", "COM4",
    "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6",
    "LPT7", "LPT8", "LPT9",
];

/// 目录/文件名组件校验：拒绝绝对路径语法、遍历、控制字符、ADS 与 Windows 保留名。
fn validate_component(raw: &str) -> Result<()> {
    if raw.is_empty() || raw == "." || raw == ".." {
        return Err(CoreError::Path("空路径或路径遍历".into()));
    }
    if raw.len() > 200 {
        return Err(CoreError::Path("路径组件过长".into()));
    }
    if raw.ends_with(' ') || raw.ends_with('.') {
        return Err(CoreError::Path("路径组件不能以空格或点结尾".into()));
    }
    if raw.contains(['\\', '/', ':', '\0', '*', '?', '"', '<', '>', '|']) {
        return Err(CoreError::Path("路径包含非法字符".into()));
    }
    if raw.chars().any(|c| (c as u32) < 0x20 || (c as u32) == 0x7f) {
        return Err(CoreError::Path("路径包含控制字符".into()));
    }
    let mut stem = raw.split('.').next().unwrap_or(raw).to_ascii_uppercase();
    // Windows 接受上标数字作为 COM¹/LPT¹ 等别名。
    for (from, to) in [('¹', '1'), ('²', '2'), ('³', '3')] {
        stem = stem.replace(from, &to.to_string());
    }
    if RESERVED_WINDOWS_NAMES.contains(&stem.as_str()) {
        return Err(CoreError::Path("使用了 Windows 保留设备名".into()));
    }
    Ok(())
}

/// 实例 ID：仅 ASCII 字母数字、`.`、`_`、`-`，长度 1..=64。
pub fn safe_instance_id(id: &str) -> Result<String> {
    if id.is_empty() || id.len() > 64 {
        return Err(CoreError::Path("实例 ID 长度必须在 1..=64".into()));
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(CoreError::Path("实例 ID 只能包含 ASCII 字母数字与 . _ -".into()));
    }
    validate_component(id)?;
    Ok(id.to_owned())
}

/// 将外部提供的相对路径（ZIP 条目、下载 URL 映射、模组文件路径）规范化为安全的相对 `PathBuf`。
/// 支持 `/` 与 `\` 分隔符；拒绝绝对、UNC、盘符、`..`、NUL 与 ADS。
pub fn safe_relative_path(input: &str) -> Result<PathBuf> {
    if input.is_empty() || input.len() > 4096 {
        return Err(CoreError::Path("相对路径长度非法".into()));
    }
    if input.starts_with('/') || input.starts_with('\\') || input.contains('\\') && input.starts_with("\\\\") {
        return Err(CoreError::Path("禁止绝对路径或 UNC".into()));
    }
    if input.as_bytes().get(1) == Some(&b':') && input.as_bytes()[0].is_ascii_alphabetic() {
        return Err(CoreError::Path("禁止 Windows 盘符路径".into()));
    }
    let normalized = input.replace('\\', "/");
    let mut out = PathBuf::new();
    for piece in normalized.split('/') {
        if piece.is_empty() {
            continue;
        }
        if piece == "." {
            continue;
        }
        if piece == ".." {
            return Err(CoreError::Path("禁止 .. 路径遍历".into()));
        }
        validate_component(piece)?;
        out.push(piece);
    }
    if out.as_os_str().is_empty() {
        return Err(CoreError::Path("相对路径为空".into()));
    }
    Ok(out)
}

/// 从 URL path 推导安全相对路径（percent-decoding 由调用方完成或在此做最小解码）。
pub fn relative_path_from_url_path(url_path: &str) -> Result<PathBuf> {
    if url_path.starts_with("//") || url_path.starts_with("\\\\") {
        return Err(CoreError::Path("禁止 UNC 路径".into()));
    }
    let decoded = percent_decode(url_path)?;
    safe_relative_path(decoded.trim_start_matches('/'))
}

fn percent_decode(input: &str) -> Result<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(CoreError::Path("URL 百分号编码不完整".into()));
            }
            let hi = hex_val(bytes[i + 1]).ok_or_else(|| CoreError::Path("非法百分号编码".into()))?;
            let lo = hex_val(bytes[i + 2]).ok_or_else(|| CoreError::Path("非法百分号编码".into()))?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| CoreError::Path("URL 路径不是合法 UTF-8".into()))
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// 校验 `rel` 在 `base` 内，返回拼接后的路径；不会创建文件。
pub fn contained_join(base: &Path, rel: &Path) -> Result<PathBuf> {
    if !rel.is_relative() {
        return Err(CoreError::Path("必须使用相对路径".into()));
    }
    let mut cur = base.to_path_buf();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => {
                let s = part.to_str().ok_or_else(|| CoreError::Path("非 UTF-8 路径".into()))?;
                validate_component(s)?;
                cur.push(part);
            }
            Component::CurDir => {}
            _ => return Err(CoreError::Path("路径包含不允许的组件".into())),
        }
    }
    if cur == base {
        return Err(CoreError::Path("目标不能等于根目录".into()));
    }
    // 若两端均存在，还要求 canonicalize 后仍在 base 内（防御符号链接/junction 逃逸）。
    if let (Ok(rb), Ok(rt)) = (base.canonicalize(), cur.canonicalize()) {
        if !is_prefix(&rb, &rt) {
            return Err(CoreError::Path("符号链接指向根目录之外".into()));
        }
    }
    Ok(cur)
}

/// 创建并校验目录一定是 `base` 的直接子目录，用于实例创建/复制/删除。
pub fn contained_child_dir(base: &Path, name: &str) -> Result<PathBuf> {
    let id = safe_instance_id(name)?;
    contained_join(base, Path::new(&id))
}

fn is_prefix(base: &Path, target: &Path) -> bool {
    #[cfg(windows)]
    {
        // Windows NTFS 默认大小写不敏感：逐组件做不区分大小写的前缀比较。
        let b: Vec<String> = base
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect();
        let t: Vec<String> = target
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect();
        t.len() >= b.len() && t[..b.len()] == b[..]
    }
    #[cfg(not(windows))]
    {
        target.starts_with(base)
    }
}

/// 启动器标准目录布局（所有写入限制在 root 内）。
#[derive(Debug, Clone)]
pub struct LauncherPaths {
    root: PathBuf,
}

impl LauncherPaths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn config_path(&self) -> PathBuf {
        self.root.join("config.json")
    }
    pub fn instances_dir(&self) -> PathBuf {
        self.root.join("instances")
    }
    pub fn versions_dir(&self) -> PathBuf {
        self.root.join("versions")
    }
    pub fn libraries_dir(&self) -> PathBuf {
        self.root.join("libraries")
    }
    pub fn assets_dir(&self) -> PathBuf {
        self.root.join("assets")
    }
    pub fn java_dir(&self) -> PathBuf {
        self.root.join("runtime")
    }
    pub fn cache_dir(&self) -> PathBuf {
        self.root.join("cache")
    }
    pub fn temp_dir(&self) -> PathBuf {
        self.root.join("temp")
    }
    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }
    pub fn backgrounds_dir(&self) -> PathBuf {
        self.root.join("backgrounds")
    }

    pub fn instance_dir(&self, id: &str) -> Result<PathBuf> {
        contained_child_dir(&self.instances_dir(), id)
    }
    pub fn instance_config(&self, id: &str) -> Result<PathBuf> {
        Ok(self.instance_dir(id)?.join("instance.json"))
    }
    pub fn instance_mods_dir(&self, id: &str) -> Result<PathBuf> {
        Ok(self.instance_dir(id)?.join("mods"))
    }
    pub fn instance_natives_dir(&self, id: &str) -> Result<PathBuf> {
        Ok(self.instance_dir(id)?.join("natives"))
    }

    pub fn ensure_layout(&self) -> Result<()> {
        for dir in [
            self.root.clone(),
            self.instances_dir(),
            self.versions_dir(),
            self.libraries_dir(),
            self.assets_dir(),
            self.java_dir(),
            self.cache_dir(),
            self.temp_dir(),
            self.logs_dir(),
            self.backgrounds_dir(),
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_id_rules() {
        assert_eq!(safe_instance_id("Alpha_1.0-beta").unwrap(), "Alpha_1.0-beta");
        for bad in [
            "", "..", ".", "../x", "a/b", "a\\b", "a:b", "CON", "nul.txt", "trail.",
            "trail ", "中文", "a\0b", &"x".repeat(65),
        ] {
            assert!(safe_instance_id(bad).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn relative_path_rules() {
        assert_eq!(
            safe_relative_path("assets/minecraft/textures/a.png").unwrap(),
            PathBuf::from("assets/minecraft/textures/a.png")
        );
        assert_eq!(
            safe_relative_path("a\\b\\c.jar").unwrap(),
            PathBuf::from("a/b/c.jar")
        );
        assert_eq!(
            relative_path_from_url_path("/assets/ob%20j/file.jar").unwrap(),
            PathBuf::from("assets/ob j/file.jar")
        );
        assert!(relative_path_from_url_path("/assets/%2e%2e/evil").is_err());
        for bad in [
            "/etc/passwd",
            "\\\\server\\share\\x",
            "C:/Windows/win.ini",
            "../../evil",
            "a/../b",
            "a/./../b",
            "a:stream",
            "a/NUL",
            "a/foo.",
            "a/foo ",
        ] {
            assert!(safe_relative_path(bad).is_err(), "should reject {bad:?}");
        }
        assert!(relative_path_from_url_path("/assets/obj%20/%2e%2e/a").is_err());
        assert!(safe_relative_path("CONIN$.txt").is_err());
        assert!(safe_relative_path("COM\u{00b9}.txt").is_err());
        assert!(safe_relative_path("..cache").is_ok());
        assert!(safe_relative_path("a..b/.hidden").is_ok());
        assert!(safe_relative_path("console.txt").is_ok());
        assert!(safe_relative_path("com10/con1.jar").is_ok());
    }

    #[test]
    fn contained_join_blocks_escape() {
        let base = std::env::temp_dir().join("startrail-path-test");
        std::fs::create_dir_all(&base).unwrap();
        assert!(contained_join(&base, Path::new("a/b.jar")).is_ok());
        assert!(contained_join(&base, Path::new("../escape")).is_err());
        assert!(contained_join(&base, Path::new("/abs")).is_err());
        assert!(contained_join(&base, Path::new(".")).is_err());
    }
}
