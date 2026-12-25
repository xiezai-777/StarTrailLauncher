//! 平台安全调用：仅使用 std::process::Command 直接传参，绝不调用 shell。
//! 目录必须是已验证的本地目录；验证链接必须先经 AuthProvider::validate_verification_url 白名单确认。

use std::path::{Path, PathBuf};

pub fn safe_local_dir(root: &Path, target: &Path) -> Result<PathBuf, String> {
    let real_root = std::fs::canonicalize(root).map_err(|e| format!("数据目录不可访问: {e}"))?;
    let real_target = std::fs::canonicalize(target)
        .map_err(|_| "目标目录不存在或不可访问".to_string())?;
    if !real_target.is_dir() {
        return Err("目标不是目录".into());
    }
    #[cfg(windows)]
    {
        // NTFS 默认大小写不敏感，按组件比较。
        let rb: Vec<String> = real_root.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect();
        let rt: Vec<String> = real_target.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect();
        if rt.len() < rb.len() || rt[..rb.len()] != rb[..] {
            return Err("目录逃逸出启动器数据根目录".into());
        }
    }
    #[cfg(not(windows))]
    {
        if !real_target.starts_with(&real_root) {
            return Err("目录逃逸出启动器数据根目录".into());
        }
    }
    Ok(real_target)
}

pub fn open_local_dir(root: &Path, target: &Path) -> Result<(), String> {
    let dir = safe_local_dir(root, target)?;
    #[cfg(windows)]
    let out = std::process::Command::new("explorer.exe").arg(&dir).status();
    #[cfg(target_os = "macos")]
    let out = std::process::Command::new("open").arg(&dir).status();
    #[cfg(not(any(windows, target_os = "macos")))]
    let out = std::process::Command::new("xdg-open").arg(&dir).status();
    match out {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("系统文件管理器返回状态 {s}")),
        Err(e) => Err(format!("无法启动文件管理器: {e}")),
    }
}

pub fn valid_https_url(url: &str) -> bool {
    url.starts_with("https://")
        && url.len() <= 2048
        && !url.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// 仅在 service 白名单确认后调用；不拼接 shell 命令。
pub fn open_verified_url(url: &str) -> Result<(), String> {
    if !valid_https_url(url) {
        return Err("验证链接不是合法的 HTTPS 地址".into());
    }
    #[cfg(windows)]
    let out = std::process::Command::new("rundll32.exe")
        .arg("url.dll,FileProtocolHandler")
        .arg(url)
        .status();
    #[cfg(target_os = "macos")]
    let out = std::process::Command::new("open").arg(url).status();
    #[cfg(not(any(windows, target_os = "macos")))]
    let out = std::process::Command::new("xdg-open").arg(url).status();
    match out {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("未能打开浏览器（状态 {s}），请手动复制链接")),
        Err(e) => Err(format!("未能打开浏览器: {e}；请手动复制链接")),
    }
}

/// 轻量文件/目录浏览：在 worker 线程调用，避免 UI 阻塞。
pub fn list_dir(path: &Path) -> Result<(PathBuf, Vec<(String, bool, u64)>), String> {
    let p = std::fs::canonicalize(path).map_err(|e| format!("路径不存在: {e}"))?;
    if !p.is_dir() {
        return Err("只能浏览目录".into());
    }
    let mut items = Vec::new();
    for entry in std::fs::read_dir(&p).map_err(|e| format!("读取目录失败: {e}"))? {
        let entry = entry.map_err(|e| format!("读取目录项失败: {e}"))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        if ft.is_symlink() {
            continue;
        }
        let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
        items.push((name, ft.is_dir(), len));
    }
    items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    items.truncate(300);
    Ok((p, items))
}
