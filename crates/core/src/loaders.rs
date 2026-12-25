//! Fabric / Forge / NeoForge 官方元数据发现与官方安装器调用。
//!
//! - Fabric：嵌套 loader API + 官方 profile JSON；
//! - Forge/NeoForge：官方 Maven `maven-metadata.xml` 有界解析与精确版本映射；
//! - 官方安装器：先校验官方 `.sha1`/`.sha256` sidecar，再通过 JavaProvider 选择 Java，
//!   直接 spawn `java -jar <installer> --installClient <root>`（无 shell），有界取消/超时/输出。

use crate::contracts::JavaProvider;
use crate::error::{CoreError, Result};
use crate::hash::{digest_file, is_valid_hex_digest, HashAlgorithm};
use crate::http::{HttpClient, HttpPolicy};
use crate::install::{atomic_write, official_policy, InstallEndpoints};
use crate::model::{Instance, LoaderOption, LoaderType};
use crate::paths::{safe_instance_id, safe_relative_path, LauncherPaths};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const MAX_XML_BYTES: u64 = 4 * 1024 * 1024;
const MAX_MAVEN_VERSIONS: usize = 5000;
const MAX_OPTIONS: usize = 40;
const INSTALLER_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const MAX_INSTALLER_OUTPUT: usize = 128 * 1024;

#[derive(Debug, Clone)]
pub struct LoaderCandidate {
    pub option: LoaderOption,
    pub profile_url: Option<String>,
    pub installer_url: Option<String>,
}

/// 有界解析 Maven `maven-metadata.xml` 的 `<versions>` 列表。
pub fn parse_maven_versions(xml: &str) -> Vec<String> {
    let xml = if xml.len() > MAX_XML_BYTES as usize {
        &xml[..MAX_XML_BYTES as usize]
    } else {
        xml
    };
    let Some(start) = xml.find("<versions>") else { return Vec::new() };
    let rest = &xml[start + "<versions>".len()..];
    let Some(end) = rest.find("</versions>") else { return Vec::new() };
    let body = &rest[..end];
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while out.len() < MAX_MAVEN_VERSIONS {
        let Some(rel) = body[cursor..].find("<version>") else { break };
        let open = cursor + rel + "<version>".len();
        let Some(rel_end) = body[open..].find("</version>") else { break };
        let v = body[open..open + rel_end].trim();
        if !v.is_empty()
            && v.len() <= 128
            && !v.contains(['/', '\\', ';', ':', '\0'])
            && !v.chars().any(char::is_control)
        {
            out.push(v.to_owned());
        }
        cursor = open + rel_end + "</version>".len();
    }
    out
}

/// NeoForge 版本到 Minecraft 版本的映射：20.4.x→1.20.4, 21.0.x→1.21, 21.1.x→1.21.1, 26.1.x→26.1。
pub fn neo_forge_to_mc_version(neo_version: &str) -> Option<String> {
    let bytes = neo_version.as_bytes();
    let mut i = 0;
    let mut nums = Vec::new();
    while i < bytes.len() && nums.len() < 3 {
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            break;
        }
        nums.push(neo_version[start..i].parse::<u32>().ok()?);
        if i < bytes.len() && bytes[i] == b'.' {
            i += 1;
        } else {
            break;
        }
    }
    if nums.len() < 2 {
        return None;
    }
    let major = nums[0];
    let minor = nums[1];
    match major {
        20 => Some(format!("1.20.{minor}")),
        21 => Some(if minor == 0 { "1.21".into() } else { format!("1.21.{minor}") }),
        22.. => Some(format!("{major}.{minor}")),
        _ => Some(format!("1.{major}.{minor}")),
    }
}

/// 从原版或派生版本 ID 中提取 Minecraft 版本。
pub fn minecraft_version_from_id(id: &str) -> String {
    if let Some(rest) = id.strip_prefix("fabric-") {
        let mut parts = rest.splitn(2, '-');
        if let Some(mc) = parts.next() {
            return mc.to_owned();
        }
    }
    if let Some(rest) = id.strip_prefix("neoforge-") {
        return rest.to_owned();
    }
    if let Some(idx) = id.find("-forge-") {
        return id[..idx].to_owned();
    }
    if let Some(idx) = id.find("-neoforge-") {
        return id[..idx].to_owned();
    }
    id.to_owned()
}

/// 按 Minecraft 版本判断官方安装器所需 Java 主版本。
pub fn required_java_major(version_id: &str) -> u32 {
    let mc = minecraft_version_from_id(version_id);
    if mc.starts_with("26.") {
        return 25;
    }
    let parts: Vec<u32> = mc.split('.').filter_map(|p| p.parse().ok()).collect();
    match (parts.first().copied(), parts.get(1).copied()) {
        (Some(1), Some(minor)) if minor >= 20 => 21,
        (Some(1), Some(minor)) if minor >= 18 => 17,
        (Some(1), Some(17)) => 16,
        (Some(1), _) => 8,
        (Some(major), _) if major >= 2 => 21,
        _ => 8,
    }
}

pub fn fabric_profile_url(endpoints: &InstallEndpoints, mc_version: &str, loader_version: &str) -> String {
    format!("{}/versions/loader/{mc_version}/{loader_version}/profile/json", endpoints.fabric_meta.trim_end_matches('/'))
}

pub fn fabric_loader_list_url(endpoints: &InstallEndpoints, mc_version: &str) -> String {
    format!("{}/versions/loader/{mc_version}", endpoints.fabric_meta.trim_end_matches('/'))
}

fn maven_base(metadata_url: &str) -> &str {
    metadata_url
        .trim_end_matches('/')
        .strip_suffix("/maven-metadata.xml")
        .unwrap_or_else(|| metadata_url.trim_end_matches('/'))
}

pub fn forge_installer_url(endpoints: &InstallEndpoints, mc_version: &str, forge_version: &str) -> String {
    let full = format!("{mc_version}-{forge_version}");
    format!("{}/{full}/forge-{full}-installer.jar", maven_base(&endpoints.forge_maven))
}

pub fn neoforge_installer_url(endpoints: &InstallEndpoints, version: &str) -> String {
    format!("{}/{version}/neoforge-{version}-installer.jar", maven_base(&endpoints.neoforge_maven))
}

pub fn read_text_bounded(http: &HttpClient, url: &str, policy: &HttpPolicy, max_bytes: u64) -> Result<String> {
    let (_, mut resp) = http.open(&crate::http::RequestSpec::get(url, policy.clone()))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(CoreError::Http(format!("HTTP 状态 {status}")));
    }
    let mut buf = Vec::new();
    let _ = resp.body_mut().as_reader().take(max_bytes + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(CoreError::LimitExceeded("文本响应超过上限".into()));
    }
    String::from_utf8(buf).map_err(|_| CoreError::Http("文本响应不是 UTF-8".into()))
}

fn fetch_xml_versions(http: &HttpClient, url: &str, endpoints: &InstallEndpoints) -> Result<Vec<String>> {
    let policy = official_policy(url, &endpoints.official_hosts)?;
    let text = read_text_bounded(http, url, &policy, MAX_XML_BYTES)?;
    Ok(parse_maven_versions(&text))
}

/// 发现指定 Minecraft 版本的 Fabric/Forge/NeoForge 官方加载器候选。
pub fn discover_loaders(http: &HttpClient, endpoints: &InstallEndpoints, mc_version: &str) -> Result<Vec<LoaderCandidate>> {
    let _ = safe_instance_id(mc_version)?;
    let mut out = Vec::new();
    let mut errors = Vec::new();

    // Fabric：官方 meta 返回嵌套 loader 对象数组。
    let fabric_url = fabric_loader_list_url(endpoints, mc_version);
    let fabric_policy = official_policy(&fabric_url, &endpoints.official_hosts)?;
    match http.get_json::<serde_json::Value>(&fabric_url, &fabric_policy) {
        Ok(serde_json::Value::Array(items)) => {
            for item in items {
                let Some(version) = item.get("loader").and_then(|l| l.get("version")).and_then(|v| v.as_str()) else {
                    continue;
                };
                if version.is_empty() || version.len() > 96 {
                    continue;
                }
                let stable = item.get("loader").and_then(|l| l.get("stable")).and_then(|v| v.as_bool()).unwrap_or(false);
                let _note = item.get("intermediary").and_then(|i| i.get("version")).and_then(|v| v.as_str())
                    .map(|s| format!("intermediary {s}"));
                let option = LoaderOption {
                    loader: LoaderType::Fabric,
                    version: version.to_owned(),
                    recommended: stable,
                };
                out.push(LoaderCandidate {
                    option,
                    profile_url: Some(fabric_profile_url(endpoints, mc_version, version)),
                    installer_url: None,
                });
                if out.len() >= MAX_OPTIONS {
                    break;
                }
            }
        }
        Ok(_) => errors.push("Fabric 加载器列表格式异常（应为数组）".to_owned()),
        Err(CoreError::Http(s)) if s.contains("HTTP 状态 404") => {} // 该 MC 版本无 Fabric 构建
        Err(e) => errors.push(format!("Fabric 元数据：{e}")),
    }

    // Forge：官方 Maven metadata.xml，版本格式 <mc>-<forge>。
    match fetch_xml_versions(http, &endpoints.forge_maven, endpoints) {
        Ok(versions) => {
            let prefix = format!("{mc_version}-");
            let mut found: Vec<String> = versions.into_iter()
                .filter(|v| v.starts_with(&prefix))
                .map(|v| {
                    let rest = &v[prefix.len()..];
                    rest.strip_prefix("forge-").unwrap_or(rest).to_owned()
                })
                .collect();
            found.reverse();
            for version in found.into_iter().take(MAX_OPTIONS) {
                out.push(LoaderCandidate {
                    option: LoaderOption { loader: LoaderType::Forge, version: version.clone(), recommended: false },
                    profile_url: None,
                    installer_url: Some(forge_installer_url(endpoints, mc_version, &version)),
                });
            }
        }
        Err(CoreError::Http(s)) if s.contains("HTTP 状态 404") => {}
        Err(e) => errors.push(format!("Forge 元数据：{e}")),
    }

    // NeoForge：官方 Maven metadata.xml，版本按映射规则匹配 MC 版本。
    match fetch_xml_versions(http, &endpoints.neoforge_maven, endpoints) {
        Ok(versions) => {
            let mut found: Vec<String> = versions.into_iter()
                .filter(|v| neo_forge_to_mc_version(v).as_deref() == Some(mc_version))
                .collect();
            found.reverse();
            for version in found.into_iter().take(MAX_OPTIONS) {
                out.push(LoaderCandidate {
                    option: LoaderOption { loader: LoaderType::NeoForge, version: version.clone(), recommended: false },
                    profile_url: None,
                    installer_url: Some(neoforge_installer_url(endpoints, &version)),
                });
            }
        }
        Err(CoreError::Http(s)) if s.contains("HTTP 状态 404") => {}
        Err(e) => errors.push(format!("NeoForge 元数据：{e}")),
    }

    if !errors.is_empty() {
        return Err(CoreError::Http(errors.join("；")));
    }
    Ok(out)
}

/// 确认安装器生成的精确版本 ID，拒绝版本/继承/主类不匹配的目录。
pub fn find_installed_loader_version(
    paths: &LauncherPaths,
    loader: LoaderType,
    mc_version: &str,
    loader_version: &str,
) -> Result<String> {
    let _ = safe_instance_id(mc_version)?;
    let _ = safe_instance_id(loader_version)?;
    let versions = paths.versions_dir();
    if !versions.exists() {
        return Err(CoreError::Http("未检测到安装器生成的版本目录".into()));
    }
    let expected: Vec<String> = match loader {
        LoaderType::Forge => vec![format!("{mc_version}-forge-{loader_version}")],
        LoaderType::NeoForge => vec![
            format!("neoforge-{loader_version}"),
            format!("{mc_version}-neoforge-{loader_version}"),
        ],
        _ => return Err(CoreError::Unsupported("仅 Forge/NeoForge 使用官方安装器".into())),
    };
    let marker = if loader == LoaderType::NeoForge { "neoforge" } else { "forge" };
    for id in expected {
        let _ = safe_instance_id(&id)?;
        let json_path = match crate::version::version_json_path(paths, &id) {
            Ok(p) => p,
            Err(_) => continue,
        };
        let Ok(bytes) = std::fs::read(&json_path) else { continue };
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else { continue };
        if value.get("id").and_then(|v| v.as_str()).map(|s| s != id).unwrap_or(false) {
            continue;
        }
        if let Some(parent) = value.get("inheritsFrom").and_then(|v| v.as_str()) {
            if parent != mc_version { continue; }
        }
        if let Some(mc) = value.get("minecraftVersion").and_then(|v| v.as_str()) {
            if mc != mc_version { continue; }
        }
        let main_class = value.get("mainClass").and_then(|v| v.as_str()).unwrap_or("");
        if main_class.is_empty() { continue; }
        if !(main_class.to_ascii_lowercase().contains(marker) || id.to_ascii_lowercase().contains(marker)) {
            continue;
        }
        return Ok(id);
    }
    Err(CoreError::Http(format!(
        "安装器未生成可识别的 {} {} 版本（对应 Minecraft {mc_version}）；请确认安装器已选择 Install client，或手动安装后刷新已安装版本",
        loader.as_str(), loader_version
    )))
}

fn parse_digest_text(text: &str, len: usize) -> Option<String> {
    for token in text.split(|c: char| !c.is_ascii_hexdigit()) {
        if token.len() == len && is_valid_hex_digest(
            if len == 40 { HashAlgorithm::Sha1 } else { HashAlgorithm::Sha256 },
            token,
        ) {
            return Some(token.to_ascii_lowercase());
        }
    }
    None
}

/// 在执行安装器之前校验官方发布的 `.sha1` 或 `.sha256` sidecar。
pub fn fetch_installer_checksum(http: &HttpClient, installer_url: &str, policy: &HttpPolicy) -> Result<(HashAlgorithm, String)> {
    for (alg, suffix) in [(HashAlgorithm::Sha1, ".sha1"), (HashAlgorithm::Sha256, ".sha256")] {
        let sidecar = format!("{installer_url}{suffix}");
        if let Ok(text) = read_text_bounded(http, &sidecar, policy, 1024) {
            if let Some(digest) = parse_digest_text(&text, alg.hex_len()) {
                return Ok((alg, digest));
            }
        }
    }
    Err(CoreError::Http("官方安装器缺少有效 .sha1/.sha256 校验文件（SHA-1/SHA-256 sidecar missing），拒绝执行未校验安装器".into()))
}

fn select_installer_java(
    java: &dyn JavaProvider,
    mc_version: &str,
    loader: LoaderType,
    loader_version: &str,
) -> Result<String> {
    let required = required_java_major(mc_version);
    let instance = Instance {
        version_id: mc_version.to_owned(),
        loader,
        loader_version: Some(loader_version.to_owned()),
        ..Default::default()
    };
    if let Ok(res) = java.select_for_version(mc_version, &instance) {
        if let Some(path) = res.java_path {
            let arch_ok = res.java.as_ref()
                .map(|j| required < 17 || !j.architecture.eq_ignore_ascii_case("x86"))
                .unwrap_or(true);
            if res.major >= required && arch_ok && !path.is_empty() {
                return Ok(path);
            }
            return Err(CoreError::Http(format!(
                "所选 Java 不满足 {} {mc_version} 所需 Java {required}+{}",
                loader.as_str(),
                if required >= 17 { "（需 64 位）" } else { "" }
            )));
        }
    }
    let mut candidates = java.detect().unwrap_or_default();
    candidates.retain(|j| j.valid && j.major >= required && !(required >= 17 && j.architecture.eq_ignore_ascii_case("x86")));
    candidates.sort_by(|a, b| b.major.cmp(&a.major));
    candidates.into_iter().next().map(|j| j.path).ok_or_else(|| {
        CoreError::Http(format!("未找到满足 {} {mc_version} 所需 Java {required}+ 的运行时", loader.as_str()))
    })
}

fn ensure_minimal_profiles(paths: &LauncherPaths) -> Result<()> {
    let path = paths.root().join("launcher_profiles.json");
    if path.exists() {
        return Ok(());
    }
    atomic_write(&path, br#"{"profiles":{}}"#)
}

fn drain_bounded<R: Read + Send + 'static>(mut reader: R, limit: usize) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if out.len() < limit {
                        let take = (limit - out.len()).min(n);
                        out.extend_from_slice(&buf[..take]);
                    }
                }
            }
        }
        out
    })
}

/// 判断官方安装器是否支持无人值守 `--installClient`（旧版 Forge 不支持）。
pub fn ensure_unattended_installer_supported(loader: LoaderType, mc_version: &str) -> Result<()> {
    if loader != LoaderType::Forge {
        return Ok(());
    }
    let parts: Vec<u32> = mc_version.split('.').filter_map(|p| p.parse().ok()).collect();
    if parts.first().copied().unwrap_or(1) < 1
        || (parts.first().copied() == Some(1) && parts.get(1).copied().unwrap_or(0) < 13)
    {
        return Err(CoreError::Http(format!(
            "Minecraft {mc_version} 的 Forge 安装器不支持无人值守 --installClient（unattended --installClient unsupported）；请手动运行官方安装器并选择 Install client，完成后刷新已安装版本。"
        )));
    }
    Ok(())
}

/// 下载并校验官方 Forge/NeoForge 安装器，然后直接运行 java -jar（无 shell）。
pub fn run_official_installer(
    http: &HttpClient,
    endpoints: &InstallEndpoints,
    java: &dyn JavaProvider,
    paths: &LauncherPaths,
    cancel: &AtomicBool,
    loader: LoaderType,
    mc_version: &str,
    loader_version: &str,
    installer_url: &str,
    on_message: &dyn Fn(&str),
) -> Result<String> {
    if loader != LoaderType::Forge && loader != LoaderType::NeoForge {
        return Err(CoreError::Unsupported("仅 Forge/NeoForge 使用官方安装器".into()));
    }
    ensure_unattended_installer_supported(loader, mc_version)?;
    let policy = official_policy(installer_url, &endpoints.official_hosts)?;
    let file_name = crate::http::UrlParts::parse(installer_url)?
        .path_and_query
        .rsplit('/')
        .next()
        .unwrap_or("installer.jar")
        .split('?')
        .next()
        .unwrap_or("installer.jar")
        .to_owned();
    let safe_name = safe_relative_path(&file_name)
        .map_err(|_| CoreError::Path("安装器文件名不安全".into()))?;
    let java_path = select_installer_java(java, mc_version, loader, loader_version)?;

    on_message("校验官方安装器 checksum…");
    let (alg, expected_hash) = fetch_installer_checksum(http, installer_url, &policy)?;
    let installers_dir = crate::paths::contained_join(&paths.temp_dir(), Path::new("installers"))?;
    let installer_path = crate::paths::contained_join(&installers_dir, &safe_name)?;
    let spec = crate::http::DownloadSpec {
        url: installer_url.to_owned(),
        dest: installer_path.clone(),
        policy: policy.clone(),
        algorithm: alg,
        expected_hash: Some(expected_hash.clone()),
        expected_size: None,
        max_bytes: 256 * 1024 * 1024,
        retries: 2,
        allowed_dest_root: Some(paths.root().to_path_buf()),
    };
    http.download_to(&spec, cancel, |_, _| {})?;
    if cancel.load(Ordering::Relaxed) {
        return Err(CoreError::Cancelled);
    }
    // 二次确认落盘哈希（即便命中缓存）。
    let actual = digest_file(&installer_path, alg)?;
    crate::hash::verify_digest(alg, &expected_hash, &actual)?;

    ensure_minimal_profiles(paths)?;
    on_message("运行官方安装器（--installClient）…");
    run_java_installer_direct(&java_path, &installer_path, paths.root(), cancel)?;

    find_installed_loader_version(paths, loader, mc_version, loader_version)
}

fn run_java_installer_direct(java_path: &str, installer: &Path, root: &Path, cancel: &AtomicBool) -> Result<()> {
    let mut cmd = Command::new(java_path);
    cmd.arg("-jar")
        .arg(installer)
        .arg("--installClient")
        .arg(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| CoreError::Http(format!("无法启动官方安装器：{e}")))?;
    let out_handle = child.stdout.take().map(|s| drain_bounded(s, MAX_INSTALLER_OUTPUT));
    let err_handle = child.stderr.take().map(|s| drain_bounded(s, MAX_INSTALLER_OUTPUT));
    let started = Instant::now();
    let outcome = loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            break Err(CoreError::Cancelled);
        }
        if started.elapsed() > INSTALLER_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            break Err(CoreError::Http("官方安装器超时（5 分钟）".into()));
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status.code().unwrap_or(-1)),
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => break Err(CoreError::Http(format!("等待官方安装器失败：{e}"))),
        }
    };
    let stdout = out_handle.and_then(|h| h.join().ok()).unwrap_or_default();
    let stderr = err_handle.and_then(|h| h.join().ok()).unwrap_or_default();
    let code = outcome?;
    if cancel.load(Ordering::Relaxed) {
        return Err(CoreError::Cancelled);
    }
    if code != 0 {
        let tail = String::from_utf8_lossy(&stderr);
        let tail: String = tail.chars().rev().take(300).collect::<Vec<_>>().into_iter().rev().collect();
        return Err(CoreError::Http(format!(
            "官方安装器退出码 {code}。部分旧版 Forge 不支持无人值守 --installClient，请手动运行官方安装器并选择 Install client，安装后刷新已安装版本。{}{}",
            if tail.is_empty() { "" } else { " 输出：" }, tail
        )));
    }
    let _ = stdout;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maven_xml_parse_and_neoforge_mapping() {
        let xml = "<metadata><versioning><versions><version>1.20.1-forge-47.2.0</version><version>  </version><version>21.1.77</version></versions></versioning></metadata>";
        assert_eq!(parse_maven_versions(xml), vec!["1.20.1-forge-47.2.0", "21.1.77"]);
        assert_eq!(parse_maven_versions("<metadata></metadata>"), Vec::<String>::new());
        assert_eq!(neo_forge_to_mc_version("20.4.237").as_deref(), Some("1.20.4"));
        assert_eq!(neo_forge_to_mc_version("21.0.143").as_deref(), Some("1.21"));
        assert_eq!(neo_forge_to_mc_version("21.1.77").as_deref(), Some("1.21.1"));
        assert_eq!(neo_forge_to_mc_version("26.1.2.71").as_deref(), Some("26.1"));
        assert_eq!(neo_forge_to_mc_version("invalid"), None);
        assert_eq!(required_java_major("1.16.5"), 8);
        assert_eq!(required_java_major("1.18.2"), 17);
        assert_eq!(required_java_major("1.20.5"), 21);
        assert_eq!(required_java_major("26.4.1"), 25);
    }

    #[test]
    fn exact_official_installer_and_profile_urls() {
        let ep = InstallEndpoints::default();
        assert_eq!(ep.manifest_url, "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json");
        assert_eq!(fabric_profile_url(&ep, "1.20.1", "0.16.10"),
            "https://meta.fabricmc.net/v2/versions/loader/1.20.1/0.16.10/profile/json");
        assert_eq!(forge_installer_url(&ep, "1.20.1", "47.2.0"),
            "https://maven.minecraftforge.net/net/minecraftforge/forge/1.20.1-47.2.0/forge-1.20.1-47.2.0-installer.jar");
        assert_eq!(neoforge_installer_url(&ep, "21.1.1"),
            "https://maven.neoforged.net/releases/net/neoforged/neoforge/21.1.1/neoforge-21.1.1-installer.jar");
    }
}
