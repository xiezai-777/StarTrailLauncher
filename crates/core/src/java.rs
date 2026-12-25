//! StarTrail 原生 Java 运行时提供器（无 async、无 shell、无凭据、不下载真实 JRE 除非用户显式请求）。
//!
//! 与 TypeScript 参考实现 `main/mc/java.ts`、`main/mc/runtime.ts`、
//! `main/mc/runtime-service.ts`、`shared/java.ts` 行为对齐：
//! - 安全有界执行 `java -version` 检测 / 解析版本、架构与来源；
//! - 严格版本需求推导（含 fabric/forge/neoforge 装饰版本 ID 与阈值）；
//! - 仅用户显式 `ensure_runtime` 才入队下载，官方 Adoptium Temurin JRE（JDK 回退）；
//! - 主机白名单 + 手工 redirect + SHA-256/大小校验 + 加固 ZIP 解压 + 原子发布/回滚；
//! - 每主版本在途请求复用、取消检查与 `apply_to` 变更保护。

use crate::config::{write_json_atomic, InstancePatch, Store};
use crate::constants::{
    ADOPTIUM_API_HOST, ADOPTIUM_API_ORIGIN, DEFAULT_MAX_DOWNLOAD_BYTES, MAX_REDIRECTS,
    MAX_ZIP_ENTRIES, OFFICIAL_DISTRIBUTION_HOSTS,
};
use crate::contracts::JavaProvider;
use crate::error::{CoreError, Result};
use crate::hash::{digest_file, is_valid_hex_digest, verify_digest, HashAlgorithm};
use crate::http::{DownloadSpec, HttpClient, HttpPolicy, RequestSpec, UrlParts};
use crate::model::{Instance, JavaInfo, JavaRuntimeResolution, TaskInfo, TaskKind};
use crate::paths::{contained_join, safe_instance_id};
use crate::tasks::{now_millis, TaskContext, TaskManager};
use crate::ziputil::{
    extract_zip_reader, has_dos_reparse_points, is_unsafe_raw_attributes, validate_entry_name,
    zip_entry_is_unsafe, ZipLimits,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub const MIN_JAVA_MAJOR: u32 = 8;
pub const MAX_JAVA_MAJOR: u32 = 30;
pub const ADOPTIUM_VENDOR: &str = "eclipse";
pub const NO_ASSET_SENTINEL: &str = "NO_ASSET|";
pub const RUNTIME_MARKER: &str = ".startrail-runtime.json";
pub const JAVA_INSPECT_TIMEOUT: Duration = Duration::from_secs(8);
pub const REGISTRY_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_JAVA_OUTPUT_BYTES: u64 = 64 * 1024;
pub const MAX_METADATA_BYTES: u64 = 4 * 1024 * 1024;
pub const DEFAULT_RUNTIME_MAX_DOWNLOAD_BYTES: u64 = 600 * 1024 * 1024;
pub const DEFAULT_RUNTIME_MAX_ENTRY_BYTES: u64 = 300 * 1024 * 1024;
pub const DEFAULT_RUNTIME_MAX_TOTAL_BYTES: u64 = 1024 * 1024 * 1024;

const WINDOWS_VENDORS: &[&str] = &[
    "Eclipse Adoptium",
    "Eclipse Temurin",
    "Microsoft",
    "Java",
    "BellSoft",
    "AZUL",
    "Azul Systems",
    "Amazon Corretto",
    "GraalVM",
    "Liberica",
    "OpenJDK",
    "Oracle",
    "Red Hat",
    "Semeru",
];

static STAGE_SEQ: AtomicU64 = AtomicU64::new(0);

/// 将 Rust 目标架构字符串规范化为参考实现使用的架构标识。
pub fn normalize_arch(arch: &str) -> &'static str {
    match arch {
        "x86_64" | "amd64" | "x64" => "x64",
        "x86" | "i386" | "i686" | "ia32" => "x86",
        "aarch64" | "arm64" => "arm64",
        _ => "x64",
    }
}

// ---------------------------------------------------------------------------
// 版本解析与需求推导（shared/java.ts、main/mc/java.ts）
// ---------------------------------------------------------------------------

/// 提取原版 Minecraft 版本号，剥离 fabric / forge / neoforge 装饰前缀与后缀。
pub fn minecraft_version_from_id(version_id: &str) -> String {
    let id = version_id.trim();
    if let Some(rest) = id.strip_prefix("fabric-") {
        if let Some(mc) = take_dotted_version_prefix(rest) {
            return mc;
        }
    }
    if let Some(mc) = take_dotted_version_prefix(id) {
        // 仅匹配 `<mc>-forge-` / `<mc>-neoforge-`，避免误匹配普通 `1.20.1` 版本。
        if id[mc.len()..].starts_with("-forge-") || id[mc.len()..].starts_with("-neoforge-") {
            return mc;
        }
    }
    if let Some(rest) = id.strip_prefix("neoforge-") {
        let mut parts = rest.split('.');
        let major: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let minor: u32 = parts
            .next()
            .and_then(|s| s.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok())
            .unwrap_or(0);
        if major > 0 && rest.starts_with(&format!("{major}.")) {
            return if major == 21 && minor == 0 {
                "1.21".into()
            } else {
                format!("1.{major}.{minor}")
            };
        }
    }
    id.to_owned()
}

fn take_dotted_version_prefix(s: &str) -> Option<String> {
    let mut end = 0;
    let mut dots = 0usize;
    for (i, b) in s.bytes().enumerate() {
        if b.is_ascii_digit() {
            end = i + 1;
        } else if b == b'.' && dots < 2 && end > 0 && i + 1 < s.len() && s.as_bytes()[i + 1].is_ascii_digit() {
            dots += 1;
            end = i + 1;
        } else {
            break;
        }
    }
    if end == 0 || !s.as_bytes()[end - 1].is_ascii_digit() {
        return None;
    }
    Some(s[..end].to_owned())
}

/// Minecraft 版本（或装饰版本 ID）所需的最低 Java 主版本。
pub fn required_java_major(version_id: &str) -> u32 {
    let base = minecraft_version_from_id(version_id);
    let mut nums = base.split('.');
    let major = nums.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
    let minor = nums.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    let patch = nums.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    if major >= 26 {
        25 // Mojang 26.x 使用 java-runtime-epsilon (Java 25)
    } else if major > 1 {
        21
    } else if minor > 20 || (minor == 20 && patch >= 5) {
        21
    } else if minor >= 18 {
        17
    } else if minor >= 17 {
        16
    } else {
        8
    }
}

/// 解析 `java -version` 输出（stdout + stderr）；支持 Java 8 `1.8.0_392`、
/// 现代 `21.0.5`、EA `25-ea` 及 `openjdk version "..."` / 无引号格式。
pub fn parse_java_version(output: &str) -> Option<(String, u32)> {
    let text = output.replace('\r', "");
    // 1. quoted: version "..."
    if let Some((idx, _)) = find_ascii_ci(&text, "version") {
        let after = &text[idx + 7..];
        if let Some(quote) = after.find('"') {
            let rest = &after[quote + 1..];
            if let Some(end) = rest.find('"') {
                let candidate = rest[..end].trim();
                if let Some(parsed) = parse_version_token(candidate) {
                    return Some(parsed);
                }
            }
        }
    }
    // 2. 行首 openjdk|java <version>
    for line in text.lines() {
        let l = line.trim_start();
        for prefix in ["openjdk", "java"] {
            if l.len() >= prefix.len() && l[..prefix.len()].eq_ignore_ascii_case(prefix) {
                let rest = l[prefix.len()..].trim_start();
                if rest.starts_with(|c: char| c.is_ascii_digit()) {
                    if let Some(tok) = take_version_token(rest) {
                        if let Some(parsed) = parse_version_token(tok) {
                            return Some(parsed);
                        }
                    }
                }
            }
        }
    }
    // 3. version <version>（无引号）
    if let Some((idx, _)) = find_ascii_ci(&text, "version") {
        let rest = text[idx + 7..].trim_start();
        if let Some(tok) = take_version_token(rest) {
            if let Some(parsed) = parse_version_token(tok) {
                return Some(parsed);
            }
        }
    }
    None
}

fn find_ascii_ci(haystack: &str, needle: &str) -> Option<(usize, usize)> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || n.len() > h.len() {
        return None;
    }
    for i in 0..=h.len() - n.len() {
        if h[i..i + n.len()].eq_ignore_ascii_case(n) {
            return Some((i, i + n.len()));
        }
    }
    None
}

fn take_version_token(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_digit() {
        return None;
    }
    let mut i = 0;
    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
        i += 1;
    }
    if i < bytes.len() && matches!(bytes[i], b'-' | b'+' | b'_') {
        let sep = i;
        i += 1;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'.' | b'_' | b'+' | b'-'))
        {
            i += 1;
        }
        if i == sep + 1 {
            i = sep; // 分隔符后无内容则忽略
        }
    }
    Some(&s[..i])
}

fn parse_version_token(token: &str) -> Option<(String, u32)> {
    let token = token.trim();
    if token.is_empty() {
        return None;
    }
    let major = if let Some(rest) = token.strip_prefix("1.") {
        rest.split(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|s| s.parse::<u32>().ok())
    } else {
        token
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|s| s.parse::<u32>().ok())
    }?;
    if major == 0 {
        return None;
    }
    Some((token.to_owned(), major))
}

/// 从 `java -version` 输出识别 JVM 位宽/架构，缺省回退到宿主架构。
pub fn parse_java_architecture(output: &str, host_arch: &str) -> &'static str {
    let text = output.replace('\r', "");
    let lower = text.to_ascii_lowercase();
    if contains_word(&lower, "64-bit") || contains_word(&lower, "64bit") {
        return "x64";
    }
    if contains_word(&lower, "32-bit") || contains_word(&lower, "32bit") {
        return "x86";
    }
    if lower.contains("aarch64") || lower.contains("arm64") {
        return "arm64";
    }
    match normalize_arch(host_arch) {
        "x86" => "x86",
        "arm64" => "arm64",
        _ => "x64",
    }
}

fn contains_word(lower: &str, needle: &str) -> bool {
    for (idx, _) in lower.match_indices(needle) {
        let before_ok = idx == 0 || !lower.as_bytes()[idx - 1].is_ascii_alphanumeric();
        let end = idx + needle.len();
        let after_ok = end == lower.len() || !lower.as_bytes()[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

/// 规范化版本用于比较：`1.8.0_452 -> 8.0.452`，`21.0.5+11 -> 21.0.5`。
pub fn numeric_version(text: &str) -> Option<String> {
    let t = text.trim();
    let rest = t.strip_prefix("1.").unwrap_or(t);
    let mut end = 0;
    let bytes = rest.as_bytes();
    while end < bytes.len()
        && (bytes[end].is_ascii_digit() || bytes[end] == b'.' || bytes[end] == b'_')
    {
        end += 1;
    }
    if end == 0 {
        return None;
    }
    Some(rest[..end].replace('_', "."))
}

pub fn version_compatible(java_version: &str, release_version: &str) -> bool {
    match (numeric_version(java_version), numeric_version(release_version)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// 将 JAVA_HOME / 安装根目录解析为 `java(.exe)` 可执行文件；已指向 `bin` 时不重复追加。
pub fn candidate_java_exe(dir: &Path, is_windows: bool) -> PathBuf {
    let exe = if is_windows { "java.exe" } else { "java" };
    if dir
        .file_name()
        .map(|n| n.eq_ignore_ascii_case("bin"))
        .unwrap_or(false)
    {
        dir.join(exe)
    } else {
        dir.join("bin").join(exe)
    }
}

/// 规范化并校验用户提供的完整 Java 路径；相对路径按工作目录解析，拒绝控制字符与超长输入。
pub fn validate_full_java_path(raw: &str) -> Result<PathBuf> {
    let t = raw.trim().trim_matches('"').trim_matches('\'');
    if t.is_empty() || t.len() > 1024 || t.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(CoreError::Path("Java 路径长度或字符非法".into()));
    }
    let mut p = PathBuf::from(t);
    if !p.is_absolute() {
        p = std::env::current_dir()?.join(p);
    }
    Ok(p)
}

fn drain_bounded_pipe<R: Read + Send + 'static>(
    pipe: Option<R>,
    cap: u64,
    tx: mpsc::Sender<(bool, Vec<u8>)>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        if let Some(pipe) = pipe {
            let mut buf = Vec::new();
            let ok = pipe.take(cap).read_to_end(&mut buf).is_ok();
            let _ = tx.send((ok, buf));
        }
    })
}

/// 有界执行单个绝对程序路径（无 shell、无 PATH 搜索；Windows 创建隐藏窗口）。
/// 子进程句柄由控制线程独占，stdout/stderr 在独立线程并发排空以避免管道写满死锁；
/// 超时直接通过 `Child::kill`/`wait` 终止句柄，绝不使用裸 kill/taskkill 与 PID（避免 PID 复用）。
pub fn run_bounded_process(
    program: &Path,
    args: &[&str],
    timeout: Duration,
    max_output: u64,
) -> Option<String> {
    if !program.is_absolute() || program.as_os_str().is_empty() {
        return None;
    }
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (drain_tx, drain_rx) = mpsc::channel::<(bool, Vec<u8>)>();
    let cap = max_output.saturating_add(1);
    let _out_drain = drain_bounded_pipe(stdout, cap, drain_tx.clone());
    let _err_drain = drain_bounded_pipe(stderr, cap, drain_tx.clone());
    drop(drain_tx);

    let (kill_tx, kill_rx) = mpsc::channel::<()>();
    let (status_tx, status_rx) = mpsc::channel::<Option<ExitStatus>>();
    let control = thread::spawn(move || {
        let status: Option<ExitStatus> = 'status: loop {
            match kill_rx.recv_timeout(Duration::from_millis(10)) {
                Ok(()) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break 'status None;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => match child.try_wait() {
                    Ok(Some(status)) => break 'status Some(status),
                    Ok(None) => continue 'status,
                    Err(_) => break 'status None,
                },
                Err(mpsc::RecvTimeoutError::Disconnected) => match child.try_wait() {
                    Ok(Some(status)) => break 'status Some(status),
                    Ok(None) => {
                        thread::sleep(Duration::from_millis(5));
                        continue 'status;
                    }
                    Err(_) => break 'status None,
                },
            }
        };
        let _ = status_tx.send(status);
    });
    match status_rx.recv_timeout(timeout) {
        Ok(Some(status)) => {
            let _ = control.join();
            // 非零退出状态一律视为探测失败，不得当作有效输出接受。
            if !status.success() {
                return None;
            }
            // 有限等待管道排空，防止孙进程继承句柄导致调用方挂起。
            let deadline = Instant::now() + Duration::from_millis(500);
            let mut out = None;
            let mut err = None;
            for slot in [&mut out, &mut err] {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    let _ = kill_tx.send(());
                    return None;
                }
                match drain_rx.recv_timeout(remaining) {
                    Ok(v) => *slot = Some(v),
                    Err(_) => {
                        let _ = kill_tx.send(());
                        return None;
                    }
                }
            }
            let (out_ok, mut out_bytes) = out.unwrap();
            let (err_ok, err_bytes) = err.unwrap();
            if !out_ok
                || !err_ok
                || out_bytes.len() as u64 > max_output
                || err_bytes.len() as u64 > max_output
            {
                return None;
            }
            out_bytes.push(b'\n');
            out_bytes.extend_from_slice(&err_bytes);
            return Some(String::from_utf8_lossy(&out_bytes).into_owned());
        }
        Ok(None) => {
            let _ = control.join();
        }
        Err(_) => {
            let _ = kill_tx.send(());
            let _ = control.join();
        }
    }
    None
}

/// 仅接受系统目录下普通非重解析点的 reg.exe，避免经由 PATH 执行被劫持的程序。
#[cfg(windows)]
fn safe_reg_exe_path() -> Option<PathBuf> {
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    use std::os::windows::fs::MetadataExt;
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    if !root.is_absolute()
        || root.components().any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }
    let candidate = root.join("System32").join("reg.exe");
    let meta = std::fs::symlink_metadata(&candidate).ok()?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return None;
    }
    Some(candidate)
}

// ---------------------------------------------------------------------------
// 官方 Adoptium Temurin 元数据严格校验（main/mc/runtime.ts）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeRelease {
    pub major: u32,
    pub version: String,
    pub image_type: String,
    pub os: String,
    pub architecture: String,
    pub vendor: String,
    pub format: String,
    pub checksum_type: String,
    pub sha256: String,
    pub size: u64,
    pub url: String,
    pub file_name: String,
}

pub fn assert_feature_major(major: u32) -> Result<()> {
    if !(MIN_JAVA_MAJOR..=MAX_JAVA_MAJOR).contains(&major) {
        return Err(CoreError::Http(format!("不支持的 Java 主版本号：{major}")));
    }
    Ok(())
}

pub fn assert_image_type(image_type: &str) -> Result<()> {
    if image_type != "jre" && image_type != "jdk" {
        return Err(CoreError::Http(format!("不支持的 Java 镜像类型：{image_type}")));
    }
    Ok(())
}

/// 构造官方 Eclipse Adoptium v3 Windows x64 Temurin 资产查询地址。
pub fn adoptium_assets_url(major: u32, image_type: &str) -> Result<String> {
    assert_feature_major(major)?;
    assert_image_type(image_type)?;
    Ok(format!(
        "{ADOPTIUM_API_ORIGIN}/v3/assets/latest/{major}/hotspot?vendor={ADOPTIUM_VENDOR}&os=windows&architecture=x64&image_type={image_type}"
    ))
}

pub fn is_no_asset(err: &CoreError) -> bool {
    match err {
        CoreError::Http(s) => s.starts_with(NO_ASSET_SENTINEL),
        _ => false,
    }
}

fn official_hosts() -> Vec<String> {
    OFFICIAL_DISTRIBUTION_HOSTS
        .iter()
        .map(|s| (*s).to_owned())
        .collect()
}

/// 官方下载使用的 HTTP 策略（暴露给测试核验 redirect 主机白名单）。
pub fn official_download_policy() -> HttpPolicy {
    HttpPolicy {
        allowed_hosts: Some(official_hosts()),
        allow_cross_origin: true,
        allow_remote_http: false,
        max_redirects: MAX_REDIRECTS,
        timeout: Duration::from_secs(120),
    }
}

fn asset_path_ok(major: u32, path: &str) -> bool {
    let prefix = format!("/adoptium/temurin{major}-binaries/releases/download/");
    path.len() > prefix.len() && path[..prefix.len()].eq_ignore_ascii_case(&prefix)
}

fn release_page_ok(major: u32, path: &str) -> bool {
    let prefix = format!("/adoptium/temurin{major}-binaries/releases/tag/");
    path.len() > prefix.len() && path[..prefix.len()].eq_ignore_ascii_case(&prefix)
}

fn assert_official_url(raw: &str, path_ok: impl Fn(&str) -> bool, label: &str) -> Result<UrlParts> {
    let parts = UrlParts::parse(raw)
        .map_err(|_| CoreError::Http(format!("{label}地址无效")))?;
    if parts.scheme != "https"
        || parts.path_and_query.contains('?')
        || parts.path_and_query.contains('#')
        || !official_hosts()
            .iter()
            .any(|h| h.eq_ignore_ascii_case(&parts.host))
    {
        return Err(CoreError::Http(format!(
            "{label}必须使用无凭据、无查询参数的 HTTPS 官方地址"
        )));
    }
    if !path_ok(&parts.path_and_query) {
        return Err(CoreError::Http(format!("{label}路径不是 Eclipse Adoptium 官方发布路径")));
    }
    Ok(parts)
}

fn decode_path_segment(raw: &str) -> Result<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(CoreError::Http("官方地址包含无效的路径编码".into()));
            }
            let hi = hex_val(bytes[i + 1]).ok_or_else(|| CoreError::Http("官方地址路径编码非法".into()))?;
            let lo = hex_val(bytes[i + 2]).ok_or_else(|| CoreError::Http("官方地址路径编码非法".into()))?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| CoreError::Http("官方地址路径不是合法 UTF-8".into()))
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn official_release_tag(path: &str) -> Result<String> {
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    // /adoptium/temurin<N>-binaries/releases/{download|tag}/<tag>[/<file>]
    if parts.len() < 5
        || parts[2] != "releases"
        || (parts[3] != "download" && parts[3] != "tag")
    {
        return Err(CoreError::Http("官方发布路径格式无效".into()));
    }
    decode_path_segment(parts[4])
}

fn last_path_segment(path: &str) -> Result<String> {
    decode_path_segment(path.rsplit('/').next().unwrap_or(""))
}

fn major_from_version(text: &str) -> Option<u32> {
    text.trim()
        .split(|c: char| !c.is_ascii_digit())
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|n| *n > 0)
}

fn version_matches_openjdk(semver: &str, openjdk_version: &str, major: u32) -> bool {
    if major_from_version(semver) != Some(major) {
        return false;
    }
    if numeric_version(semver).as_deref() != numeric_version(openjdk_version).as_deref() {
        return false;
    }
    let semver_build = semver
        .split_once('+')
        .and_then(|(_, b)| b.split('.').next())
        .and_then(|s| s.parse::<u64>().ok());
    let openjdk_build = openjdk_version
        .rsplit_once('+')
        .map(|(_, b)| b)
        .or_else(|| openjdk_version.rsplit_once("-b").map(|(_, b)| b))
        .and_then(|s| s.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse::<u64>().ok());
    !(semver_build.is_some() && openjdk_build.is_some() && semver_build != openjdk_build)
}

fn as_object<'a>(value: &'a Value, label: &str) -> Result<&'a Map<String, Value>> {
    value
        .as_object()
        .ok_or_else(|| CoreError::Http(format!("{label}格式无效")))
}

fn as_str<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(Value::as_str).map(str::trim)
}

fn as_u64(obj: &Map<String, Value>, key: &str) -> Option<u64> {
    obj.get(key).and_then(Value::as_u64)
}

/// 严格校验单条官方 Adoptium v3 BinaryAssetView。
pub fn validate_adoptium_asset(
    raw: &Value,
    major: u32,
    image_type: &str,
    max_download_bytes: u64,
) -> Result<RuntimeRelease> {
    assert_feature_major(major)?;
    assert_image_type(image_type)?;
    let asset = as_object(raw, "Adoptium 资产")?;
    let binary = as_object(asset.get("binary").unwrap_or(&Value::Null), "binary")?;
    let pkg = as_object(binary.get("package").unwrap_or(&Value::Null), "binary.package")?;
    let version_data = as_object(asset.get("version").unwrap_or(&Value::Null), "version")?;

    let eq_ci = |key: &str, expected: &str| -> bool {
        as_str(binary, key).map(|v| v.eq_ignore_ascii_case(expected)).unwrap_or(false)
    };
    if !eq_ci("os", "windows") {
        return Err(CoreError::Http("运行时操作系统不匹配".into()));
    }
    if !eq_ci("architecture", "x64") {
        return Err(CoreError::Http("运行时架构不匹配".into()));
    }
    if !eq_ci("image_type", image_type) {
        return Err(CoreError::Http(format!("运行时镜像类型不匹配：期望 {image_type}")));
    }
    if !eq_ci("jvm_impl", "hotspot") {
        return Err(CoreError::Http("运行时 JVM 实现不匹配".into()));
    }
    if !eq_ci("project", "jdk") {
        return Err(CoreError::Http("运行时项目不匹配".into()));
    }
    if as_str(asset, "vendor").map(|v| !v.eq_ignore_ascii_case(ADOPTIUM_VENDOR)).unwrap_or(true) {
        return Err(CoreError::Http("运行时发布方不可信".into()));
    }
    if as_u64(version_data, "major") != Some(major as u64) {
        return Err(CoreError::Http(format!("运行时主版本不匹配：期望 {major}")));
    }
    let semver = as_str(version_data, "semver").unwrap_or("");
    let openjdk_version = as_str(version_data, "openjdk_version").unwrap_or("");
    if semver.is_empty() || openjdk_version.is_empty() {
        return Err(CoreError::Http("运行时缺少官方版本号".into()));
    }
    if !version_matches_openjdk(semver, openjdk_version, major) {
        return Err(CoreError::Http("运行时版本与主版本或 openjdk_version 不一致".into()));
    }
    let release_name = as_str(asset, "release_name").unwrap_or("");
    if release_name.is_empty() {
        return Err(CoreError::Http("运行时缺少发布名称".into()));
    }

    let checksum = as_str(pkg, "checksum").unwrap_or("").to_ascii_lowercase();
    if !is_valid_hex_digest(HashAlgorithm::Sha256, &checksum) {
        return Err(CoreError::Http("官方 SHA-256 校验和格式无效".into()));
    }
    let size = as_u64(pkg, "size").unwrap_or(0);
    let cap = max_download_bytes.min(DEFAULT_RUNTIME_MAX_DOWNLOAD_BYTES);
    if size == 0 || size > cap {
        return Err(CoreError::Http("官方文件大小无效或超出上限".into()));
    }
    let file_name = as_str(pkg, "name").unwrap_or("");
    if file_name.is_empty()
        || file_name.contains(['/', '\\', '\0'])
        || !file_name.to_ascii_lowercase().ends_with(".zip")
        || !file_name
            .to_ascii_lowercase()
            .starts_with(&format!("openjdk{major}u-{image_type}_x64_windows_hotspot_"))
    {
        return Err(CoreError::Http("官方文件名与 Windows x64 构建不匹配".into()));
    }

    let link = as_str(pkg, "link").unwrap_or("");
    if link.is_empty() {
        return Err(CoreError::Http("官方下载链接缺失".into()));
    }
    let url = assert_official_url(link, |p| asset_path_ok(major, p), "运行时下载")?;
    if last_path_segment(&url.path_and_query)? != file_name {
        return Err(CoreError::Http("官方文件名与下载链接路径不一致".into()));
    }
    if !official_release_tag(&url.path_and_query)?.eq_ignore_ascii_case(release_name) {
        return Err(CoreError::Http("官方发布标签与 release_name 不一致".into()));
    }
    if let Some(checksum_link) = as_str(pkg, "checksum_link").filter(|s| !s.is_empty()) {
        let cu = assert_official_url(checksum_link, |p| asset_path_ok(major, p), "校验和链接")?;
        if last_path_segment(&cu.path_and_query)? != format!("{file_name}.sha256.txt") {
            return Err(CoreError::Http("官方校验和链接与下载地址不一致".into()));
        }
    }
    if let Some(release_link) = as_str(asset, "release_link").filter(|s| !s.is_empty()) {
        let ru = assert_official_url(release_link, |p| release_page_ok(major, p), "发布页面")?;
        if !official_release_tag(&ru.path_and_query)?.eq_ignore_ascii_case(release_name) {
            return Err(CoreError::Http("官方发布页面标签与 release_name 不一致".into()));
        }
    }
    Ok(RuntimeRelease {
        major,
        version: semver.to_owned(),
        image_type: image_type.to_owned(),
        os: "windows".into(),
        architecture: "x64".into(),
        vendor: ADOPTIUM_VENDOR.into(),
        format: "zip".into(),
        checksum_type: "sha256".into(),
        sha256: checksum,
        size,
        url: link.to_owned(),
        file_name: file_name.to_owned(),
    })
}

pub fn validate_adoptium_releases(
    raw: &Value,
    major: u32,
    image_type: &str,
) -> Result<Vec<RuntimeRelease>> {
    let arr = raw
        .as_array()
        .ok_or_else(|| CoreError::Http("Eclipse Adoptium 官方元数据格式无效".into()))?;
    if arr.len() > 512 {
        return Err(CoreError::LimitExceeded("官方元数据条目数超过上限".into()));
    }
    arr.iter()
        .map(|item| validate_adoptium_asset(item, major, image_type, DEFAULT_RUNTIME_MAX_DOWNLOAD_BYTES))
        .collect()
}

// ---------------------------------------------------------------------------
// 注入式测试接缝与默认实现（无 async、可 mock 全部网络与 java -version）
// ---------------------------------------------------------------------------

/// 可注入的宿主机与探测能力；默认直接读取当前进程环境。
#[derive(Debug, Clone)]
pub struct JavaHost {
    pub os: &'static str,
    pub arch: &'static str,
    /// 覆盖 JAVA_HOME；None 表示读取进程环境。
    pub java_home: Option<PathBuf>,
    /// 覆盖 PATH 目录；None 表示读取进程环境。
    pub path_entries: Option<Vec<PathBuf>>,
    /// 额外的常见 Java 安装根（用于隔离 fixture 测试）。
    pub extra_scan_roots: Vec<PathBuf>,
}

impl Default for JavaHost {
    fn default() -> Self {
        Self {
            os: std::env::consts::OS,
            arch: normalize_arch(std::env::consts::ARCH),
            java_home: None,
            path_entries: None,
            extra_scan_roots: Vec::new(),
        }
    }
}

impl JavaHost {
    pub fn fixture_windows_x64() -> Self {
        Self {
            os: "windows",
            arch: "x64",
            java_home: None,
            path_entries: Some(Vec::new()),
            extra_scan_roots: Vec::new(),
        }
    }

    pub fn is_windows_x64(&self) -> bool {
        self.os == "windows" && self.arch == "x64"
    }

    fn env_java_home(&self) -> Option<PathBuf> {
        if let Some(ref p) = self.java_home {
            return Some(p.clone());
        }
        std::env::var_os("JAVA_HOME")
            .map(|v| v.to_string_lossy().into_owned())
            .map(|s| s.trim().trim_matches('"').trim_matches('\'').trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    }

    fn env_path_entries(&self) -> Vec<PathBuf> {
        if let Some(ref entries) = self.path_entries {
            return entries.clone();
        }
        std::env::var_os("PATH")
            .map(|v| normalize_path_entries(&v))
            .unwrap_or_default()
    }
}

pub fn normalize_path_entries(raw: &std::ffi::OsStr) -> Vec<PathBuf> {
    std::env::split_paths(raw)
        .map(|p| {
            let s = p.to_string_lossy();
            let trimmed = s.trim().trim_matches('"');
            if trimmed.len() == s.len() {
                p
            } else {
                PathBuf::from(trimmed)
            }
        })
        .collect()
}

/// 网络/执行接缝：生产使用 `DefaultRuntimeAdapter`，测试可提供元数据/ZIP/伪 Java 执行。
pub trait RuntimeAdapter: Send + Sync {
    fn get_json(&self, url: &str, cancel: &AtomicBool) -> Result<Value>;
    fn download_zip(
        &self,
        release: &RuntimeRelease,
        dest: &Path,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(u64, u64),
    ) -> Result<()>;
    fn inspect_java(&self, bin_path: &Path, source: &str) -> Result<Option<JavaInfo>>;
}

pub struct DefaultRuntimeAdapter {
    http: Arc<HttpClient>,
    host: JavaHost,
}

impl DefaultRuntimeAdapter {
    pub fn new(http: Arc<HttpClient>, host: JavaHost) -> Self {
        Self { http, host }
    }

    fn validate_metadata_url(url: &str) -> Result<u32> {
        let parts = UrlParts::parse(url)
            .map_err(|_| CoreError::Http("Eclipse Adoptium 官方元数据地址无效".into()))?;
        if parts.scheme != "https" || !parts.host.eq_ignore_ascii_case(ADOPTIUM_API_HOST) {
            return Err(CoreError::Http("官方元数据请求主机或路径不受信任".into()));
        }
        let (path, query) = match parts.path_and_query.split_once('?') {
            Some((p, q)) => (p, q),
            None => return Err(CoreError::Http("官方元数据请求缺少查询参数".into())),
        };
        if query.contains('#') {
            return Err(CoreError::Http("官方元数据请求包含片段标识".into()));
        }
        let p = path.strip_prefix("/v3/assets/latest/").ok_or_else(|| {
            CoreError::Http("官方元数据请求路径不受信任".into())
        })?;
        let (major_str, tail) = p.split_once('/').ok_or_else(|| {
            CoreError::Http("官方元数据请求路径不受信任".into())
        })?;
        if major_str.is_empty() || !major_str.bytes().all(|b| b.is_ascii_digit())
            || !(tail == "hotspot" || tail == "hotspot/")
        {
            return Err(CoreError::Http("官方元数据请求路径不受信任".into()));
        }
        let major: u32 = major_str.parse().map_err(|_| CoreError::Http("官方元数据主版本非法".into()))?;
        assert_feature_major(major)?;
        let mut params = HashMap::new();
        for kv in query.split('&') {
            let (k, v) = kv.split_once('=').ok_or_else(|| CoreError::Http("查询参数格式非法".into()))?;
            if params.insert(k, v).is_some() {
                return Err(CoreError::Http("查询参数重复".into()));
            }
        }
        if params.len() != 4
            || params.get("vendor").copied() != Some(ADOPTIUM_VENDOR)
            || params.get("os").copied() != Some("windows")
            || params.get("architecture").copied() != Some("x64")
            || !matches!(params.get("image_type").copied(), Some("jre" | "jdk"))
        {
            return Err(CoreError::Http("官方元数据查询参数不受信任".into()));
        }
        Ok(major)
    }

    fn inspect_java_real(&self, bin_path: &Path, source: &str) -> Result<Option<JavaInfo>> {
        let meta = match std::fs::metadata(bin_path) {
            Ok(m) if m.is_file() => m,
            _ => return Ok(None),
        };
        let _ = meta;
        let output = match run_bounded_process(
            bin_path,
            &["-version"],
            JAVA_INSPECT_TIMEOUT,
            MAX_JAVA_OUTPUT_BYTES,
        ) {
            Some(o) => o,
            None => return Ok(None),
        };
        let (version, major) = match parse_java_version(&output) {
            Some(v) => v,
            None => return Ok(None),
        };
        let arch = parse_java_architecture(&output, self.host.arch);
        let path = validate_full_java_path(&bin_path.to_string_lossy())?;
        Ok(Some(JavaInfo {
            path: path.to_string_lossy().into_owned(),
            version,
            major,
            architecture: arch.to_owned(),
            source: source.to_owned(),
            valid: major >= MIN_JAVA_MAJOR,
        }))
    }
}

impl RuntimeAdapter for DefaultRuntimeAdapter {
    fn get_json(&self, url: &str, cancel: &AtomicBool) -> Result<Value> {
        if cancel.load(Ordering::Relaxed) {
            return Err(CoreError::Cancelled);
        }
        let major = Self::validate_metadata_url(url)?;
        let image_type = url.rsplit("image_type=").next().unwrap_or("");
        assert_image_type(image_type)?;
        // 与参考实现一致：直接构造严格 URL，禁止任何重定向。
        let expected = adoptium_assets_url(major, image_type)?;
        if url != expected {
            return Err(CoreError::Http("官方元数据请求地址不受信任".into()));
        }
        let policy = HttpPolicy {
            allowed_hosts: Some(vec![ADOPTIUM_API_HOST.to_owned()]),
            allow_cross_origin: false,
            allow_remote_http: false,
            max_redirects: 0,
            timeout: Duration::from_secs(20),
        };
        let client = self.http.clone();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let child_cancel = cancel_flag.clone();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let worker = thread::spawn(move || -> Result<Value> {
            let result = (|| -> Result<Value> {
                let (_, mut resp) = client.open(&RequestSpec::get(expected, policy))?;
                let status = resp.status().as_u16();
                if (301..=308).contains(&status) {
                    return Err(CoreError::Http("官方元数据响应要求重定向，已拒绝跨源跳转".into()));
                }
                if status == 404 {
                    return Err(CoreError::Http(format!("{NO_ASSET_SENTINEL}HTTP 404")));
                }
                if !(200..300).contains(&status) {
                    return Err(CoreError::Http(format!("获取官方元数据失败（HTTP {status}）")));
                }
                if child_cancel.load(Ordering::Relaxed) {
                    return Err(CoreError::Cancelled);
                }
                let mut buf = Vec::new();
                resp.body_mut()
                    .as_reader()
                    .take(MAX_METADATA_BYTES + 1)
                    .read_to_end(&mut buf)?;
                if buf.len() as u64 > MAX_METADATA_BYTES {
                    return Err(CoreError::LimitExceeded("官方元数据超过 4 MiB 上限".into()));
                }
                if child_cancel.load(Ordering::Relaxed) {
                    return Err(CoreError::Cancelled);
                }
                serde_json::from_slice(&buf).map_err(CoreError::Json)
            })();
            let _ = done_tx.send(());
            result
        });
        // 控制线程持续检查取消，即使 open() 阻塞在网络层也能立即返回 Cancelled。
        loop {
            if cancel.load(Ordering::Relaxed) {
                cancel_flag.store(true, Ordering::Relaxed);
                return Err(CoreError::Cancelled);
            }
            match done_rx.recv_timeout(Duration::from_millis(10)) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return worker
                        .join()
                        .unwrap_or_else(|_| Err(CoreError::Http("元数据请求线程异常终止".into())));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
            }
        }
    }

    fn download_zip(
        &self,
        release: &RuntimeRelease,
        dest: &Path,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(u64, u64),
    ) -> Result<()> {
        assert_official_url(&release.url, |p| asset_path_ok(release.major, p), "运行时下载")?;
        if !is_valid_hex_digest(HashAlgorithm::Sha256, &release.sha256) {
            return Err(CoreError::Http("官方 SHA-256 校验和格式无效".into()));
        }
        if release.size == 0 || release.size > DEFAULT_RUNTIME_MAX_DOWNLOAD_BYTES {
            return Err(CoreError::LimitExceeded("官方文件大小超出上限".into()));
        }
        let parent = dest
            .parent()
            .ok_or_else(|| CoreError::Path("下载目标缺少父目录".into()))?;
        let spec = DownloadSpec {
            url: release.url.clone(),
            dest: dest.to_path_buf(),
            policy: official_download_policy(),
            algorithm: HashAlgorithm::Sha256,
            expected_hash: Some(release.sha256.clone()),
            expected_size: Some(release.size),
            max_bytes: release.size.min(DEFAULT_MAX_DOWNLOAD_BYTES),
            retries: 1,
            allowed_dest_root: Some(parent.to_path_buf()),
        };
        // 复用共享下载器：手工 redirect、主机白名单、SHA-256/大小/取消、原子落盘。
        // 下载置于工作线程并由控制线程持续检查取消；进度经 channel 回到调用方，
        // 避免网络 open() 阻塞时任务无法取消。
        let (progress_tx, progress_rx) = mpsc::channel::<(u64, u64)>();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let child_cancel = cancel_flag.clone();
        let client = self.http.clone();
        let worker = thread::spawn(move || {
            client.download_to(&spec, &child_cancel, |done, total| {
                let _ = progress_tx.send((done, total));
            })
        });
        let outcome;
        loop {
            if cancel.load(Ordering::Relaxed) {
                cancel_flag.store(true, Ordering::Relaxed);
                return Err(CoreError::Cancelled);
            }
            match progress_rx.recv_timeout(Duration::from_millis(10)) {
                Ok((done, total)) => on_progress(done, total),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if worker.is_finished() {
                        while let Ok((done, total)) = progress_rx.try_recv() {
                            on_progress(done, total);
                        }
                        outcome = Some(
                            worker
                                .join()
                                .unwrap_or_else(|_| Err(CoreError::Http("下载线程异常终止".into()))),
                        );
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    outcome = Some(
                        worker
                            .join()
                            .unwrap_or_else(|_| Err(CoreError::Http("下载线程异常终止".into()))),
                    );
                    break;
                }
            }
        }
        let outcome = match outcome {
            Some(Ok(v)) => v,
            Some(Err(e)) => return Err(e),
            None => return Err(CoreError::Cancelled),
        };
        if cancel.load(Ordering::Relaxed) {
            return Err(CoreError::Cancelled);
        }
        if outcome.bytes != release.size {
            return Err(CoreError::SizeMismatch {
                expected: release.size,
                actual: outcome.bytes,
            });
        }
        let meta = std::fs::symlink_metadata(&outcome.path)?;
        if !meta.file_type().is_file() || meta.len() != release.size {
            return Err(CoreError::Http("下载后的 Java 压缩包不是普通文件或大小不符".into()));
        }
        let actual = digest_file(&outcome.path, HashAlgorithm::Sha256)?;
        verify_digest(HashAlgorithm::Sha256, &release.sha256, &actual)?;
        Ok(())
    }

    fn inspect_java(&self, bin_path: &Path, source: &str) -> Result<Option<JavaInfo>> {
        self.inspect_java_real(bin_path, source)
    }
}

// ---------------------------------------------------------------------------
// 安全 ZIP 解压、单二进制定位与托管运行时发现
// ---------------------------------------------------------------------------

pub fn runtime_zip_limits() -> ZipLimits {
    ZipLimits {
        max_entries: MAX_ZIP_ENTRIES,
        max_total_bytes: DEFAULT_RUNTIME_MAX_TOTAL_BYTES,
        max_file_bytes: DEFAULT_RUNTIME_MAX_ENTRY_BYTES,
        max_manifest_bytes: crate::constants::MAX_MANIFEST_BYTES,
        max_ratio: crate::constants::MAX_COMPRESSION_RATIO,
        ratio_min_bytes: crate::constants::RATIO_MIN_BYTES,
    }
}

/// 运行时 ZIP 条目额外收紧：禁止任何原始反斜杠（防御 Windows/Linux 路径混淆）与
/// DOS 目录属性携带数据；其余路径/符号链接/重复/炸弹检查复用加固 `ziputil`。
pub fn validate_runtime_zip_entry_name(raw: &str) -> Result<PathBuf> {
    if raw.is_empty() || raw.len() > 4096 || raw.contains('\\') || raw.contains('\0') {
        return Err(CoreError::Zip("运行时压缩包条目路径不安全".into()));
    }
    validate_entry_name(raw)
}

/// Central Directory 原始属性预检：zip 2 未暴露 external_attributes，
/// 需直接读取原始 ZIP 的目录项属性，拒绝 reparse point、Unix 特殊文件、
/// 目录属性携带数据、加密与不支持算法，并限制名称长度与条目数。
fn preflight_runtime_zip_central_directory<R: Read + Seek>(
    reader: &mut R,
    limits: &ZipLimits,
) -> Result<()> {
    let len = reader.seek(SeekFrom::End(0))?;
    if len < 22 {
        return Err(CoreError::Zip("Java 压缩包结构无效".into()));
    }
    let tail_len = (22 + 65535).min(len);
    let search_from = len - tail_len;
    reader.seek(SeekFrom::Start(search_from))?;
    let mut tail = Vec::new();
    reader.take(tail_len).read_to_end(&mut tail)?;
    let eocd_rel = tail
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .ok_or_else(|| CoreError::Zip("Java 压缩包缺少 EOCD".into()))?;
    let eocd = search_from + eocd_rel as u64;
    if eocd + 22 > len {
        return Err(CoreError::Zip("Java 压缩包 EOCD 越界".into()));
    }
    reader.seek(SeekFrom::Start(eocd + 10))?;
    let mut eocd_fields = [0u8; 10];
    reader.read_exact(&mut eocd_fields)?;
    let entries = u16::from_le_bytes([eocd_fields[0], eocd_fields[1]]) as usize;
    let cd_size = u32::from_le_bytes([eocd_fields[2], eocd_fields[3], eocd_fields[4], eocd_fields[5]]) as u64;
    let cd_offset = u32::from_le_bytes([eocd_fields[6], eocd_fields[7], eocd_fields[8], eocd_fields[9]]) as u64;
    if entries == u16::MAX as usize || cd_size == u32::MAX as u64 || cd_offset == u32::MAX as u64 {
        return Err(CoreError::Zip("Java 压缩包不支持 ZIP64".into()));
    }
    if entries > limits.max_entries {
        return Err(CoreError::LimitExceeded("Java 压缩包条目数超过上限".into()));
    }
    if cd_offset.checked_add(cd_size).map(|end| end > eocd).unwrap_or(true) {
        return Err(CoreError::Zip("Java 压缩包 Central Directory 越界".into()));
    }
    reader.seek(SeekFrom::Start(cd_offset))?;
    for _ in 0..entries {
        let mut h = [0u8; 46];
        reader.read_exact(&mut h)?;
        if &h[..4] != b"PK\x01\x02" {
            return Err(CoreError::Zip("Java 压缩包 Central Directory 损坏".into()));
        }
        let flags = u16::from_le_bytes([h[8], h[9]]);
        let method = u16::from_le_bytes([h[10], h[11]]);
        let comp_size = u32::from_le_bytes([h[20], h[21], h[22], h[23]]);
        let size = u32::from_le_bytes([h[24], h[25], h[26], h[27]]);
        let name_len = u16::from_le_bytes([h[28], h[29]]) as u64;
        let extra_len = u16::from_le_bytes([h[30], h[31]]) as u64;
        let comment_len = u16::from_le_bytes([h[32], h[33]]) as u64;
        let disk = u16::from_le_bytes([h[34], h[35]]);
        let attrs = u32::from_le_bytes([h[38], h[39], h[40], h[41]]);
        let host_os = h[5];
        if disk != 0 {
            return Err(CoreError::Zip("Java 压缩包不支持分卷".into()));
        }
        if is_unsafe_raw_attributes(attrs, host_os) {
            return Err(CoreError::Zip("Java 压缩包包含 reparse point 或特殊文件属性".into()));
        }
        if flags & 1 != 0 {
            return Err(CoreError::Zip("Java 压缩包包含加密条目".into()));
        }
        if method != 0 && method != 8 {
            return Err(CoreError::Zip("Java 压缩包压缩算法不受支持".into()));
        }
        let dos_dir = attrs & 0x10 != 0;
        let unix_dir = host_os == 3 && (attrs >> 16) & 0o170000 == 0o040000;
        if (dos_dir || unix_dir) && size != 0 {
            return Err(CoreError::Zip("Java 压缩包目录条目包含数据".into()));
        }
        if comp_size == u32::MAX || size == u32::MAX {
            return Err(CoreError::Zip("Java 压缩包不支持 ZIP64".into()));
        }
        let mut name = vec![0u8; name_len as usize];
        reader.read_exact(&mut name)?;
        let name = std::str::from_utf8(&name)
            .map_err(|_| CoreError::Zip("Java 压缩包条目名不是合法 UTF-8".into()))?;
        validate_runtime_zip_entry_name(name)?;
        reader.seek(SeekFrom::Current((extra_len + comment_len) as i64))?;
    }
    Ok(())
}

/// 对原始 ZIP 做有界预检（路径/名称、符号链接与目录属性、大小/压缩率/冲突），
/// 然后直接调用共享加固 `extract_zip_reader`；不重压缩、不重写、不复制归档。
pub fn extract_runtime_zip(
    zip_path: &Path,
    dest_dir: &Path,
    cancel: &AtomicBool,
) -> Result<()> {
    let meta = std::fs::symlink_metadata(zip_path)?;
    if !meta.file_type().is_file()
        || meta.len() == 0
        || meta.len() > DEFAULT_RUNTIME_MAX_DOWNLOAD_BYTES
    {
        return Err(CoreError::Zip("Java 压缩包大小无效或不是普通文件".into()));
    }
    let limits = runtime_zip_limits();
    if cancel.load(Ordering::Relaxed) {
        return Err(CoreError::Cancelled);
    }
    let mut file = std::fs::File::open(zip_path)?;
    if has_dos_reparse_points(&mut file)? {
        return Err(CoreError::Zip("ZIP 包含 Windows reparse point 条目".into()));
    }
    preflight_runtime_zip_central_directory(&mut file, &limits)?;
    {
        let mut archive = zip::ZipArchive::new(&mut file).map_err(|e| CoreError::Zip(e.to_string()))?;
        let count = archive.len();
        if count == 0 || count > limits.max_entries {
            return Err(CoreError::LimitExceeded("Java 压缩包条目数无效或超过上限".into()));
        }
        let mut total = 0u64;
        let mut compressed_total = 0u64;
        let mut seen_files: HashSet<String> = HashSet::new();
        let mut seen_dirs: HashSet<String> = HashSet::new();
        for i in 0..count {
            if cancel.load(Ordering::Relaxed) {
                return Err(CoreError::Cancelled);
            }
            let entry = archive.by_index(i).map_err(|e| CoreError::Zip(e.to_string()))?;
            let raw = entry.name().to_owned();
            let rel = validate_runtime_zip_entry_name(&raw)?;
            if entry.enclosed_name().is_none() {
                return Err(CoreError::Zip("Java 压缩包条目路径越界".into()));
            }
            if zip_entry_is_unsafe(&entry) || entry.encrypted() {
                return Err(CoreError::Zip("Java 压缩包包含符号链接、特殊文件或加密条目".into()));
            }
            if !matches!(entry.compression(), zip::CompressionMethod::Stored | zip::CompressionMethod::Deflated) {
                return Err(CoreError::Zip("Java 压缩包压缩算法不受支持".into()));
            }
            let size = entry.size();
            let comp = entry.compressed_size();
            let key = rel.to_string_lossy().to_ascii_lowercase();
            if entry.is_dir() {
                if size != 0 {
                    return Err(CoreError::Zip("Java 压缩包目录条目包含数据".into()));
                }
                if !seen_dirs.insert(key) {
                    return Err(CoreError::Zip("Java 压缩包存在重复目录条目".into()));
                }
            } else {
                if !seen_files.insert(key) {
                    return Err(CoreError::Zip("Java 压缩包存在重复文件条目".into()));
                }
                if size > limits.max_file_bytes {
                    return Err(CoreError::LimitExceeded("Java 压缩包单文件超过上限".into()));
                }
                if size >= limits.ratio_min_bytes && comp > 0 && size / comp > limits.max_ratio {
                    return Err(CoreError::LimitExceeded("Java 压缩包条目压缩率异常".into()));
                }
                total = total.saturating_add(size);
                compressed_total = compressed_total.saturating_add(comp);
                if total > limits.max_total_bytes {
                    return Err(CoreError::LimitExceeded("Java 压缩包解压总大小超过上限".into()));
                }
                if total >= 16 * 1024 * 1024 && compressed_total > 0 && total / compressed_total > 400 {
                    return Err(CoreError::LimitExceeded("Java 压缩包总压缩率异常".into()));
                }
            }
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(CoreError::Cancelled);
    }
    // 直接对原始 ZIP 调用共享加固解压；显式目录等共享修复由 foundation 同步。
    extract_zip_reader(file, dest_dir, None, &limits, Some(cancel))?;
    Ok(())
}

/// 在解压目录中定位恰好一个位于嵌套 `bin/` 下的 java 可执行文件，拒绝符号链接。
pub fn find_staged_java_binary(staging_dir: &Path, is_windows: bool) -> Result<PathBuf> {
    let exe_name = if is_windows { "java.exe" } else { "java" };
    let mut matches = Vec::new();
    let mut stack = vec![(staging_dir.to_path_buf(), 0usize)];
    let mut visited = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        if depth > 6 {
            return Err(CoreError::Zip("Java 压缩包目录层级超过上限".into()));
        }
        visited += 1;
        if visited > 20_000 {
            return Err(CoreError::LimitExceeded("Java 解压目录条目超过上限".into()));
        }
        let mut count = 0usize;
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            count += 1;
            if count > 4096 {
                return Err(CoreError::LimitExceeded("Java 解压目录单目录条目过多".into()));
            }
            let name = entry.file_name();
            let name = name.to_str().ok_or_else(|| CoreError::Path("非 UTF-8 文件名".into()))?;
            if name.contains('\0') {
                return Err(CoreError::Path("文件名包含空字符".into()));
            }
            let ft = entry.file_type()?;
            if ft.is_symlink() {
                return Err(CoreError::Path("Java 解压目录包含符号链接".into()));
            }
            let full = entry.path();
            // 防御任何越界路径。
            let _ = contained_join(staging_dir, Path::new(name))?;
            if ft.is_dir() {
                stack.push((full, depth + 1));
            } else if ft.is_file()
                && (if is_windows {
                    name.eq_ignore_ascii_case(exe_name)
                } else {
                    name == exe_name
                })
            {
                matches.push(full);
            }
        }
    }
    if matches.len() != 1 {
        return Err(CoreError::Zip(format!(
            "JRE/JDK 压缩包中必须恰好包含一个 {exe_name}（找到 {} 个）",
            matches.len()
        )));
    }
    let candidate = &matches[0];
    let rel = candidate
        .strip_prefix(staging_dir)
        .map_err(|_| CoreError::Path("Java 可执行文件越界".into()))?;
    let parts: Vec<&str> = rel.components().filter_map(|c| c.as_os_str().to_str()).collect();
    if parts.len() < 3 || !parts[parts.len() - 2].eq_ignore_ascii_case("bin") {
        return Err(CoreError::Zip(format!("{exe_name} 必须位于 JRE/JDK 发行目录的 bin 子目录中")));
    }
    let meta = std::fs::symlink_metadata(candidate)?;
    if !meta.file_type().is_file() {
        return Err(CoreError::Path("Java 可执行文件不是普通文件".into()));
    }
    Ok(candidate.clone())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeMarker {
    major: u32,
    image_type: String,
    version: String,
    sha256: String,
}

pub fn managed_runtimes_root(store: &Store) -> Result<PathBuf> {
    contained_join(store.paths().root(), Path::new("runtimes"))
}

pub fn target_dir_for_major(store: &Store, major: u32) -> Result<PathBuf> {
    contained_join(&managed_runtimes_root(store)?, Path::new(&format!("java-{major}-win-x64")))
}

fn read_runtime_marker(install_dir: &Path, expected_major: u32) -> Result<RuntimeMarker> {
    let marker = contained_join(install_dir, Path::new(RUNTIME_MARKER))?;
    let bytes = std::fs::read(marker)?;
    let m: RuntimeMarker = serde_json::from_slice(&bytes)?;
    if m.major != expected_major
        || (m.image_type != "jre" && m.image_type != "jdk")
        || m.version.is_empty()
        || !is_valid_hex_digest(HashAlgorithm::Sha256, &m.sha256)
    {
        return Err(CoreError::Http("托管运行时标记内容无效".into()));
    }
    Ok(m)
}

/// 仅返回标记/版本/架构/可执行文件全部通过校验的托管 Windows x64 运行时。
pub fn discover_managed_runtimes(
    store: &Store,
    host: &JavaHost,
    inspector: &dyn RuntimeAdapter,
) -> Result<Vec<JavaInfo>> {
    if !host.is_windows_x64() {
        return Ok(Vec::new());
    }
    let root = managed_runtimes_root(store)?;
    if !root.exists() {
        return Ok(Vec::new());
    }
    let mut found = Vec::new();
    let mut dirs = 0usize;
    for entry in std::fs::read_dir(&root)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        let name = entry.file_name();
        let name = name.to_str().unwrap_or("");
        if ft.is_symlink() || !ft.is_dir() || name.starts_with('.') {
            continue;
        }
        dirs += 1;
        if dirs > 128 {
            break;
        }
        let Some(expected_major) = parse_managed_dir_name(name) else {
            continue;
        };
        let dir = contained_join(&root, Path::new(name))?;
        let result = (|| -> Result<JavaInfo> {
            let marker = read_runtime_marker(&dir, expected_major)?;
            let binary = find_staged_java_binary(&dir, true)?;
            let info = inspector
                .inspect_java(&binary, "common")?
                .ok_or_else(|| CoreError::Http("托管运行时无法执行 java -version".into()))?;
            if !info.valid
                || info.architecture != "x64"
                || info.major != expected_major
                || !version_compatible(&info.version, &marker.version)
            {
                return Err(CoreError::Http("托管运行时版本或架构与标记不一致".into()));
            }
            Ok(JavaInfo { path: binary.to_string_lossy().into_owned(), ..info })
        })();
        if let Ok(info) = result {
            found.push(info);
        }
    }
    found.sort_by(|a, b| b.major.cmp(&a.major).then_with(|| b.version.cmp(&a.version)));
    Ok(found)
}

fn parse_managed_dir_name(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("java-")?.strip_suffix("-win-x64")?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse().ok()
}

// ---------------------------------------------------------------------------
// JavaProviderImpl
// ---------------------------------------------------------------------------

struct InFlightState {
    done: bool,
    result: Option<std::result::Result<JavaRuntimeResolution, String>>,
    cancelled: bool,
}

struct InFlight {
    claimed: AtomicBool,
    cancel: Arc<AtomicBool>,
    state: Mutex<InFlightState>,
    condvar: Condvar,
}

impl InFlight {
    fn new() -> Self {
        Self {
            claimed: AtomicBool::new(false),
            cancel: Arc::new(AtomicBool::new(false)),
            state: Mutex::new(InFlightState { done: false, result: None, cancelled: false }),
            condvar: Condvar::new(),
        }
    }

    fn finish(&self, result: Result<JavaRuntimeResolution>) {
        let cancelled = matches!(result, Err(CoreError::Cancelled));
        let result = result.map_err(|e| e.to_string());
        let mut st = self.state.lock().unwrap();
        st.cancelled = cancelled;
        st.result = Some(result);
        st.done = true;
        self.condvar.notify_all();
    }

    fn wait_result(&self, shared_cancel: &AtomicBool, ctx: &TaskContext) -> Result<Option<JavaRuntimeResolution>> {
        let mut st = self.state.lock().unwrap();
        loop {
            if ctx.is_cancelled() || shared_cancel.load(Ordering::Relaxed) {
                self.cancel.store(true, Ordering::Relaxed);
                return Err(CoreError::Cancelled);
            }
            if st.done {
                return match st.result.take() {
                    _ if st.cancelled => Err(CoreError::Cancelled),
                    Some(Ok(res)) => Ok(Some(res)),
                    Some(Err(msg)) => Err(CoreError::Http(msg)),
                    None => Ok(None),
                };
            }
            let (guard, _) = self
                .condvar
                .wait_timeout(st, Duration::from_millis(20))
                .unwrap();
            st = guard;
        }
    }
}

type ResultHolder = Arc<Mutex<Option<JavaRuntimeResolution>>>;

/// 可克隆的运行时安装上下文，允许安全移入 `TaskRunner` 闭包，无需 `Arc<Self>`。
#[derive(Clone)]
struct ProvisionCtx {
    store: Arc<Store>,
    adapter: Arc<dyn RuntimeAdapter>,
    host: JavaHost,
}

/// `contracts::JavaProvider` 的原生实现。
pub struct JavaProviderImpl {
    store: Arc<Store>,
    tasks: Arc<TaskManager>,
    ctx: ProvisionCtx,
    results: Arc<Mutex<VecDeque<(String, ResultHolder)>>>,
    in_flight: Arc<Mutex<HashMap<u32, Arc<InFlight>>>>,
}

impl JavaProviderImpl {
    /// 生产构造函数：注入 Store / TaskManager / HttpClient，使用真实宿主机与默认安全适配器。
    /// 集成方式：`Arc::new(JavaProviderImpl::new(store.clone(), tasks.clone(), http.clone()))`
    /// 作为 `AppService::new(..., java, ...)` 的第 6 个参数替换 `MockJavaProvider`。
    pub fn new(store: Arc<Store>, tasks: Arc<TaskManager>, http: Arc<HttpClient>) -> Arc<Self> {
        let host = JavaHost::default();
        let adapter: Arc<dyn RuntimeAdapter> = Arc::new(DefaultRuntimeAdapter::new(http.clone(), host.clone()));
        Self::with_adapter(store, tasks, http, adapter, host)
    }

    /// 测试/定制构造函数：可注入元数据/ZIP/伪 Java 执行接缝与宿主机能力。
    pub fn with_adapter(
        store: Arc<Store>,
        tasks: Arc<TaskManager>,
        _http: Arc<HttpClient>,
        adapter: Arc<dyn RuntimeAdapter>,
        host: JavaHost,
    ) -> Arc<Self> {
        let ctx = ProvisionCtx {
            store: store.clone(),
            adapter,
            host: host.clone(),
        };
        Arc::new(Self {
            store,
            tasks,
            ctx,
            results: Arc::new(Mutex::new(VecDeque::new())),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    fn remember_result(&self, task_id: String, holder: ResultHolder) {
        let mut results = self.results.lock().unwrap();
        if results.len() >= 32 {
            results.pop_front();
        }
        results.push_back((task_id, holder));
    }

    fn env_candidates(&self) -> Vec<(PathBuf, &'static str)> {
        let mut out = Vec::new();
        let is_windows = self.ctx.host.os == "windows";
        if let Some(java_home) = self.ctx.host.env_java_home() {
            if let Ok(p) = validate_full_java_path(&java_home.to_string_lossy()) {
                out.push((candidate_java_exe(&p, is_windows), "env"));
            }
        }
        let exe = if is_windows { "java.exe" } else { "java" };
        for dir in self.ctx.host.env_path_entries().into_iter().take(256) {
            let p = dir.join(exe);
            if std::fs::metadata(&p).map(|m| m.is_file()).unwrap_or(false) {
                out.push((p, "env"));
            }
        }
        out
    }

    fn common_candidates(&self) -> Vec<(PathBuf, &'static str)> {
        let mut dirs: Vec<PathBuf> = Vec::new();
        let is_windows = self.ctx.host.os == "windows";
        if is_windows {
            let mut roots: Vec<PathBuf> = Vec::new();
            #[cfg(windows)]
            {
                roots.push(std::env::var_os("ProgramFiles")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(r"C:\Program Files")));
                roots.push(std::env::var_os("ProgramFiles(x86)")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)")));
                if let Some(local) = std::env::var_os("LOCALAPPDATA") {
                    let local = PathBuf::from(local);
                    roots.push(local.join("Programs"));
                    roots.push(local);
                }
            }
            roots.extend(self.ctx.host.extra_scan_roots.iter().cloned());
            for root in roots.into_iter().take(32) {
                for vendor in WINDOWS_VENDORS {
                    push_child_dirs(&root.join(vendor), &mut dirs, 64);
                }
                // LOCALAPPDATA\Programs 等目录下按常见 Java 名称筛选。
                push_matching_child_dirs(&root, &mut dirs, 64);
            }
        } else {
            push_child_dirs(Path::new("/usr/lib/jvm"), &mut dirs, 64);
            for root in self.ctx.host.extra_scan_roots.iter().take(32) {
                push_child_dirs(root, &mut dirs, 64);
            }
        }
        dirs.truncate(512);
        let mut out = Vec::new();
        for dir in dirs {
            out.push((candidate_java_exe(&dir, is_windows), "common"));
        }
        out
    }

    fn registry_candidates(&self) -> Vec<(PathBuf, &'static str)> {
        query_windows_registry_on_host(&self.ctx.host)
    }

    fn inspect_candidates(&self, candidates: Vec<(PathBuf, &'static str)>) -> Vec<JavaInfo> {
        let mut seen = std::collections::HashSet::new();
        let mut results = Vec::new();
        for (path, source) in candidates {
            let key = path.to_string_lossy().to_ascii_lowercase();
            if !seen.insert(key) {
                continue;
            }
            if let Ok(Some(info)) = self.ctx.adapter.inspect_java(&path, source) {
                results.push(info);
            }
        }
        results.sort_by(|a, b| b.major.cmp(&a.major).then_with(|| a.source.cmp(&b.source)));
        results
    }

    fn exact_managed(&self, required_major: u32) -> Result<Option<JavaInfo>> {
        Ok(discover_managed_runtimes(&self.store, &self.ctx.host, self.ctx.adapter.as_ref())?
            .into_iter()
            .find(|info| info.major == required_major))
    }
}

impl ProvisionCtx {
    /// `cancel` 为组合取消标志（同时汇聚 leader 任务与所有 follower 任务的取消），
    /// `shared_cancel` 为在途请求共享取消标志，用于向 leader 传播 follower 取消。
    fn provision(
        &self,
        major: u32,
        cancel: &AtomicBool,
        shared_cancel: &AtomicBool,
        ctx: &TaskContext,
    ) -> Result<JavaRuntimeResolution> {
        let abort = |ctx: &TaskContext, cancel: &AtomicBool, shared: &AtomicBool| -> Result<()> {
            if ctx.is_cancelled() || cancel.load(Ordering::Relaxed) {
                shared.store(true, Ordering::Relaxed);
                Err(CoreError::Cancelled)
            } else {
                Ok(())
            }
        };
        abort(ctx, cancel, shared_cancel)?;
        if let Some(found) = discover_managed_runtimes(&self.store, &self.host, self.adapter.as_ref())?
            .into_iter()
            .find(|info| info.major == major)
        {
            abort(ctx, cancel, shared_cancel)?;
            let install_dir = target_dir_for_major(&self.store, major)?;
            let image_type = read_runtime_marker(&install_dir, major)
                .map(|m| m.image_type)
                .unwrap_or_else(|_| "jre".into());
            ctx.message(format!("复用已安装的 Java {}（{}）", found.version, found.architecture));
            return Ok(JavaRuntimeResolution {
                java: Some(found.clone()),
                java_path: Some(found.path.clone()),
                major,
                version: Some(found.version.clone()),
                image_type: Some(image_type),
                reused: true,
            });
        }
        abort(ctx, cancel, shared_cancel)?;

        ctx.message(format!("获取 Eclipse Adoptium 官方 Java {major} JRE 元数据…"));
        let jre_url = adoptium_assets_url(major, "jre")?;
        let jre = match self.adapter.get_json(&jre_url, cancel) {
            Ok(raw) => validate_adoptium_releases(&raw, major, "jre")?,
            Err(e) if is_no_asset(&e) => Vec::new(),
            Err(e) => return Err(e),
        };
        abort(ctx, cancel, shared_cancel)?;
        let release = if let Some(r) = jre.into_iter().next() {
            r
        } else {
            // JDK 回退仅在 JRE 官方响应为空 / 官方 404 后触发。
            ctx.message(format!("官方未提供 Java {major} JRE，查询 JDK 构建…"));
            let jdk_url = adoptium_assets_url(major, "jdk")?;
            let jdk = match self.adapter.get_json(&jdk_url, cancel) {
                Ok(raw) => validate_adoptium_releases(&raw, major, "jdk")?,
                Err(e) if is_no_asset(&e) => Vec::new(),
                Err(e) => return Err(e),
            };
            jdk.into_iter().next().ok_or_else(|| {
                CoreError::Http(format!("官方 API 未提供 Java {major} 的 JRE/JDK Windows x64 构建"))
            })?
        };
        abort(ctx, cancel, shared_cancel)?;

        let cache_dir = contained_join(&self.store.paths().cache_dir(), Path::new("runtimes"))?;
        std::fs::create_dir_all(&cache_dir)?;
        let cache_file = contained_join(&cache_dir, Path::new(&format!("{}.zip", release.sha256)))?;
        ctx.set_title(format!("安装托管 Java {major} {}（Windows x64）", release.image_type));
        ctx.message(format!("下载 Temurin {} {}…", release.image_type, release.version));
        self.adapter.download_zip(&release, &cache_file, cancel, &mut |done, total| {
            ctx.progress(done, total.max(release.size));
        })?;
        abort(ctx, cancel, shared_cancel)?;
        ctx.message("校验 Java 压缩包 SHA-256…");
        let actual = digest_file(&cache_file, HashAlgorithm::Sha256)?;
        verify_digest(HashAlgorithm::Sha256, &release.sha256, &actual)?;
        abort(ctx, cancel, shared_cancel)?;

        let runtime_root = managed_runtimes_root(&self.store)?;
        std::fs::create_dir_all(&runtime_root)?;
        let staging = unique_staging_dir(&runtime_root)?;
        let result = (|| -> Result<JavaRuntimeResolution> {
            ctx.message("安全解压 Java 运行时…");
            extract_runtime_zip(&cache_file, &staging, cancel)?;
            abort(ctx, cancel, shared_cancel)?;
            let staged_java = find_staged_java_binary(&staging, true)?;
            ctx.message("验证 Java 版本与架构…");
            let info = self
                .adapter
                .inspect_java(&staged_java, "common")?
                .ok_or_else(|| CoreError::Http("解压后的 Java 运行时未通过 java -version 校验".into()))?;
            if !info.valid || info.architecture != "x64" || info.major != release.major || info.major < major {
                return Err(CoreError::Http(format!(
                    "解压后的 Java 运行时版本或架构不匹配：期望 Java {} x64，实际 {} {}",
                    major, info.major, info.architecture
                )));
            }
            if !version_compatible(&info.version, &release.version) {
                return Err(CoreError::Http(format!(
                    "Java 版本与官方发布不一致：期望 {}，实际 {}",
                    release.version, info.version
                )));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&staged_java, std::fs::Permissions::from_mode(0o700));
            }
            abort(ctx, cancel, shared_cancel)?;
            let marker = RuntimeMarker {
                major: release.major,
                image_type: release.image_type.clone(),
                version: release.version.clone(),
                sha256: release.sha256.clone(),
            };
            write_json_atomic(&staging.join(RUNTIME_MARKER), &marker)?;
            ctx.message("安装 Java 运行时…");
            let target = target_dir_for_major(&self.store, major)?;
            // 若发布前已有同主版本有效运行时（例如外部并发安装），保留它而不覆盖。
            if target.exists() {
                if let Ok(existing) = read_runtime_marker(&target, major) {
                    let existing_bin = find_staged_java_binary(&target, true)?;
                    if let Ok(Some(existing_info)) = self.adapter.inspect_java(&existing_bin, "common") {
                        if existing_info.valid
                            && existing_info.architecture == "x64"
                            && existing_info.major == major
                            && version_compatible(&existing_info.version, &existing.version)
                        {
                            ctx.message(format!("复用已安装的 Java {}（{}）", existing_info.version, existing_info.architecture));
                            return Ok(JavaRuntimeResolution {
                                java: Some(existing_info.clone()),
                                java_path: Some(existing_info.path.clone()),
                                major,
                                version: Some(existing_info.version.clone()),
                                image_type: Some(existing.image_type),
                                reused: true,
                            });
                        }
                    }
                }
            }
            publish_staged_runtime(&staging, &target, ctx, shared_cancel)?;
            let rel = staged_java.strip_prefix(&staging).map_err(|_| CoreError::Path("Java 路径越界".into()))?;
            let published_java = target.join(rel);
            let meta = std::fs::symlink_metadata(&published_java)?;
            if !meta.file_type().is_file() {
                return Err(CoreError::Path("发布后的 Java 可执行文件异常".into()));
            }
            let mut published_info = info;
            published_info.path = published_java.to_string_lossy().into_owned();
            published_info.source = "common".into();
            ctx.progress(release.size, release.size);
            Ok(JavaRuntimeResolution {
                java: Some(published_info.clone()),
                java_path: Some(published_info.path.clone()),
                major,
                version: Some(published_info.version.clone()),
                image_type: Some(release.image_type.clone()),
                reused: false,
            })
        })();
        let _ = std::fs::remove_dir_all(&staging);
        result
    }

    fn apply_resolution(
        &self,
        major: u32,
        apply_to: Option<&str>,
        instance_id: Option<&str>,
        settings_snapshot: Option<String>,
        instance_snapshot: Option<String>,
        resolution: &JavaRuntimeResolution,
    ) -> Result<String> {
        let Some(target) = apply_to else {
            return Ok(String::new());
        };
        let Some(java_path) = resolution.java_path.as_deref() else {
            return Ok(String::new());
        };
        let java = resolution.java.as_ref();
        if resolution.major != major
            || java.map(|j| j.major != major || j.architecture != "x64" || !j.valid).unwrap_or(true)
        {
            return Ok("已跳过应用：解析结果与请求主版本不一致".into());
        }
        match target {
            "settings" => {
                let current = self.store.settings().java_path;
                if current != settings_snapshot {
                    return Ok("已跳过应用全局设置：安装期间手工 Java 选择已变更".into());
                }
                self.store.update_settings(crate::model::SettingsPatch {
                    java_path: Some(java_path.to_owned()),
                    ..Default::default()
                })?;
                Ok("已应用到全局设置".into())
            }
            "instance" => {
                let Some(id) = instance_id else {
                    return Ok("已跳过应用实例：缺少 instanceId".into());
                };
                if safe_instance_id(id).is_err() {
                    return Ok("已跳过应用实例：实例 ID 非法".into());
                }
                let inst = match self.store.instance(id) {
                    Ok(i) => i,
                    Err(_) => return Ok("已跳过应用实例：实例不存在".into()),
                };
                if inst.id != id || required_java_major(&inst.version_id) != major {
                    return Ok("已跳过应用实例：实例身份或所需 Java 主版本已变更".into());
                }
                if inst.java_path != instance_snapshot {
                    return Ok("已跳过应用实例：安装期间实例 Java 选择已变更".into());
                }
                self.store.update_instance(InstancePatch {
                    id: id.to_owned(),
                    java_path: Some(java_path.to_owned()),
                    ..Default::default()
                })?;
                Ok("已应用到实例".into())
            }
            _ => Ok(String::new()),
        }
    }
}

fn push_child_dirs(base: &Path, out: &mut Vec<PathBuf>, cap: usize) {
    let entries = match std::fs::read_dir(base) {
        Ok(e) => e,
        Err(_) => return,
    };
    let mut n = 0usize;
    for entry in entries.flatten() {
        if entry.file_type().map(|ft| ft.is_dir() && !ft.is_symlink()).unwrap_or(false) {
            out.push(entry.path());
            n += 1;
            if n >= cap {
                break;
            }
        }
    }
}

fn push_matching_child_dirs(base: &Path, out: &mut Vec<PathBuf>, cap: usize) {
    let entries = match std::fs::read_dir(base) {
        Ok(e) => e,
        Err(_) => return,
    };
    let mut n = 0usize;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let looks_java = name
            .to_ascii_lowercase()
            .contains(|c| matches!(c, 'j' | 'a' | 'v' | 'z' | 't' | 'c' | 'o'))
            && ["java", "jdk", "jre", "adoptium", "zulu", "corretto", "temurin", "yay"]
                .iter()
                .any(|k| name.to_ascii_lowercase().contains(k));
        if looks_java && entry.file_type().map(|ft| ft.is_dir() && !ft.is_symlink()).unwrap_or(false) {
            out.push(entry.path());
            n += 1;
            if n >= cap {
                break;
            }
        }
    }
}

fn query_windows_registry_on_host(host: &JavaHost) -> Vec<(PathBuf, &'static str)> {
    if host.os != "windows" {
        return Vec::new();
    }
    #[cfg(not(windows))]
    {
        let _ = host;
        Vec::new()
    }
    #[cfg(windows)]
    {
        const KEYS: &[&str] = &[
            r"HKLM\SOFTWARE\JavaSoft\JDK",
            r"HKLM\SOFTWARE\JavaSoft\Java Runtime Environment",
            r"HKLM\SOFTWARE\JavaSoft\Java Development Kit",
            r"HKCU\SOFTWARE\JavaSoft\JDK",
            r"HKCU\SOFTWARE\JavaSoft\Java Runtime Environment",
            r"HKLM\SOFTWARE\WOW6432Node\JavaSoft\JDK",
        ];
        let Some(reg_exe) = safe_reg_exe_path() else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for key in KEYS {
            let Some(output) = run_bounded_process(
                &reg_exe,
                &["query", key, "/v", "JavaHome", "/s"],
                REGISTRY_TIMEOUT,
                256 * 1024,
            ) else {
                continue;
            };
            for line in output.lines() {
                let lower = line.to_ascii_lowercase();
                if let Some(pos) = lower.find("javahome") {
                    let rest = &line[pos + "javahome".len()..];
                    let lower_rest = rest.to_ascii_lowercase();
                    if let Some(p) = lower_rest.find("reg_sz") {
                        let value = rest[p + "reg_sz".len()..].trim();
                        if !value.is_empty() {
                            if let Ok(dir) = validate_full_java_path(value) {
                                found.push((candidate_java_exe(&dir, true), "registry"));
                            }
                        }
                    }
                }
            }
        }
        found
    }
}

fn unique_staging_dir(runtime_root: &Path) -> Result<PathBuf> {
    for _ in 0..64 {
        let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = now_millis();
        let name = format!(".stage-{}-{nanos:x}-{seq:x}", std::process::id());
        let dir = contained_join(runtime_root, Path::new(&name))?;
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(CoreError::Io(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "无法创建唯一的运行时暂存目录",
    )))
}

fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// 原子发布暂存目录：保留已有有效安装，失败或发布后取消时回滚并恢复备份。
fn publish_staged_runtime(
    staging: &Path,
    target: &Path,
    ctx: &TaskContext,
    shared_cancel: &AtomicBool,
) -> Result<()> {
    if ctx.is_cancelled() || shared_cancel.load(Ordering::Relaxed) {
        shared_cancel.store(true, Ordering::Relaxed);
        return Err(CoreError::Cancelled);
    }
    if let Ok(meta) = std::fs::symlink_metadata(target) {
        if !meta.file_type().is_dir() {
            return Err(CoreError::Path("已有运行时安装目标不是普通目录，拒绝覆盖".into()));
        }
    }
    let backup = if target.exists() {
        let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let name = format!(
            ".old-{}-{}-{seq:x}",
            target.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "runtime".into()),
            now_millis()
        );
        let backup = contained_join(
            target.parent().ok_or_else(|| CoreError::Path("安装目标缺少父目录".into()))?,
            Path::new(&name),
        )?;
        std::fs::rename(target, &backup)?;
        Some(backup)
    } else {
        None
    };
    if let Err(e) = std::fs::rename(staging, target) {
        if let Some(backup) = backup {
            if let Err(cleanup) = remove_if_present(target) {
                return Err(CoreError::Http(format!(
                    "发布失败且无法清理新目标（备份 {} 已保留）：{}；原错误 {}",
                    backup.display(),
                    cleanup,
                    e
                )));
            }
            if let Err(restore) = std::fs::rename(&backup, target) {
                return Err(CoreError::Http(format!(
                    "发布失败且无法恢复旧运行时（备份 {}）：{}；原错误 {}",
                    backup.display(),
                    restore,
                    e
                )));
            }
        }
        return Err(e.into());
    }
    if ctx.is_cancelled() || shared_cancel.load(Ordering::Relaxed) {
        shared_cancel.store(true, Ordering::Relaxed);
        if let Some(backup) = backup {
            if let Err(cleanup) = remove_if_present(target) {
                return Err(CoreError::Http(format!(
                    "发布后取消且无法清理新目标（备份 {} 已保留）：{}",
                    backup.display(),
                    cleanup
                )));
            }
            if let Err(restore) = std::fs::rename(&backup, target) {
                return Err(CoreError::Http(format!(
                    "发布后取消且无法恢复旧运行时（备份 {}）：{}",
                    backup.display(),
                    restore
                )));
            }
        } else if let Err(cleanup) = remove_if_present(target) {
            return Err(CoreError::Http(format!(
                "发布后取消且无法清理新目标：{}",
                cleanup
            )));
        }
        return Err(CoreError::Cancelled);
    }
    if let Some(backup) = backup {
        let _ = remove_if_present(&backup);
    }
    Ok(())
}

impl JavaProvider for JavaProviderImpl {
    fn detect(&self) -> Result<Vec<JavaInfo>> {
        let mut candidates: Vec<(PathBuf, &'static str)> = Vec::new();
        // 手工路径（全局设置）最高优先；实例手工路径在 select_for_version 中单独处理。
        if let Some(raw) = self.store.settings().java_path.as_deref() {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let p = validate_full_java_path(trimmed)?;
                let p = if p.is_dir() { candidate_java_exe(&p, self.ctx.host.os == "windows") } else { p };
                candidates.push((p, "manual"));
            }
        }
        candidates.extend(self.env_candidates());
        candidates.extend(self.registry_candidates());
        candidates.extend(self.common_candidates());
        Ok(self.inspect_candidates(candidates))
    }

    fn managed_list(&self) -> Result<Vec<JavaInfo>> {
        discover_managed_runtimes(&self.store, &self.ctx.host, self.ctx.adapter.as_ref())
    }

    fn ensure_runtime(&self, major: u32, apply_to: Option<String>, instance_id: Option<String>) -> Result<TaskInfo> {
        assert_feature_major(major)?;
        if !self.ctx.host.is_windows_x64() {
            return Err(CoreError::Unsupported(
                "自动 Java 运行时仅支持 Windows x64；请手动安装并在设置或实例中指定 Java 路径".into(),
            ));
        }
        if let Some(ref a) = apply_to {
            if a != "settings" && a != "instance" {
                return Err(CoreError::Http("apply_to 仅支持 settings 或 instance".into()));
            }
        }
        let (settings_snapshot, instance_snapshot) = match apply_to.as_deref() {
            Some("settings") => (self.store.settings().java_path, None),
            Some("instance") => {
                let id = instance_id
                    .as_deref()
                    .ok_or_else(|| CoreError::Http("将运行时应用到实例需要指定 instanceId".into()))?;
                safe_instance_id(id)?;
                let inst = self.store.instance(id)?;
                if required_java_major(&inst.version_id) != major {
                    return Err(CoreError::Http(format!(
                        "实例 {} 需要 Java {}，不能应用 Java {} 运行时",
                        id,
                        required_java_major(&inst.version_id),
                        major
                    )));
                }
                (None, inst.java_path)
            }
            _ => (None, None),
        };

        // 每主版本共享一个在途请求；仅用户显式调用本方法时才会创建任务并入队。
        let in_flight = {
            let mut map = self.in_flight.lock().unwrap();
            map.entry(major).or_insert_with(|| Arc::new(InFlight::new())).clone()
        };
        let holder: ResultHolder = Arc::new(Mutex::new(None));
        let task_major = major;
        let task_apply = apply_to.clone();
        let task_instance = instance_id.clone();
        let shared = in_flight.clone();
        let provision_ctx = self.ctx.clone();
        let in_flight_map = self.in_flight.clone();
        let tasks = self.tasks.clone();

        let runner_holder = holder.clone();
        let task = tasks.create(
            TaskKind::Java,
            format!("安装托管 Java {major} 运行时（Windows x64）"),
            Some(format!("java-{major}-win-x64")),
            Arc::new(move |ctx| {
                // 组合取消标志：汇聚当前任务取消与在途 follower 取消，
                // 让网络下载/解压与元数据请求都能及时感知取消。
                let combined_cancel = Arc::new(AtomicBool::new(false));
                let stop_watch = Arc::new(AtomicBool::new(false));
                let watch_cancel = combined_cancel.clone();
                let watch_stop = stop_watch.clone();
                let task_cancel = ctx.cancel_flag();
                let shared_cancel_flag = shared.cancel.clone();
                let watcher = thread::spawn(move || {
                    while !watch_stop.load(Ordering::Relaxed) {
                        if task_cancel.load(Ordering::Relaxed)
                            || shared_cancel_flag.load(Ordering::Relaxed)
                        {
                            watch_cancel.store(true, Ordering::Relaxed);
                            break;
                        }
                        thread::sleep(Duration::from_millis(5));
                    }
                });
                ctx.check_cancelled()?;
                let leader = shared
                    .claimed
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok();
                let run = (|| -> Result<()> {
                    let outcome: Result<JavaRuntimeResolution> = if leader {
                        let res = provision_ctx.provision(
                            task_major,
                            &combined_cancel,
                            &shared.cancel,
                            &ctx,
                        );
                        shared.finish(match &res {
                            Ok(r) => Ok(r.clone()),
                            Err(CoreError::Cancelled) => Err(CoreError::Cancelled),
                            Err(e) => Err(CoreError::Http(e.to_string())),
                        });
                        res
                    } else {
                        match shared.wait_result(&shared.cancel, &ctx) {
                            Ok(Some(res)) => Ok(res),
                            Ok(None) => Err(CoreError::Http("共享 Java 运行时安装未返回结果".into())),
                            Err(e) => Err(e),
                        }
                    };
                    let resolution = outcome?;
                    ctx.check_cancelled()?;
                    let apply_note = provision_ctx.apply_resolution(
                        task_major,
                        task_apply.as_deref(),
                        task_instance.as_deref(),
                        settings_snapshot.clone(),
                        instance_snapshot.clone(),
                        &resolution,
                    )?;
                    ctx.check_cancelled()?;
                    let verb = if resolution.reused { "复用" } else { "安装" };
                    let description = format!(
                        "已{verb} Java {}（{}）：{}{}",
                        resolution.version.as_deref().unwrap_or(""),
                        resolution.java.as_ref().map(|j| j.architecture.as_str()).unwrap_or("x64"),
                        resolution.java_path.as_deref().unwrap_or(""),
                        if apply_note.is_empty() { String::new() } else { format!("；{apply_note}") }
                    );
                    if !apply_note.is_empty() {
                        // TaskManager 完成时会将 message 置为「完成」，将应用结果保留在 title 中。
                        ctx.set_title(format!("Java {task_major} 运行时已{verb}（{apply_note}）"));
                    }
                    *runner_holder.lock().unwrap() = Some(resolution);
                    ctx.message(description);
                    Ok(())
                })();
                stop_watch.store(true, Ordering::Relaxed);
                let _ = watcher.join();
                if leader {
                    let mut map = in_flight_map.lock().unwrap();
                    if map.get(&task_major).map(|v| Arc::ptr_eq(v, &shared)).unwrap_or(false) {
                        map.remove(&task_major);
                    }
                }
                run
            }),
        );
        self.remember_result(task.id.clone(), holder);
        Ok(task)
    }

    fn runtime_result(&self, task_id: &str) -> Option<JavaRuntimeResolution> {
        self.results
            .lock()
            .unwrap()
            .iter()
            .find(|(id, _)| id == task_id)
            .and_then(|(_, h)| h.lock().unwrap().clone())
    }

    fn select_for_version(&self, version_id: &str, instance: &Instance) -> Result<JavaRuntimeResolution> {
        let required = required_java_major(version_id);
        let is_windows = self.ctx.host.os == "windows";
        let settings_java = self.store.settings().java_path;
        let manual = instance
            .java_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| settings_java.as_deref().map(str::trim).filter(|s| !s.is_empty()));
        if let Some(raw) = manual {
            let path = validate_full_java_path(raw)?;
            let path = if path.is_dir() { candidate_java_exe(&path, is_windows) } else { path };
            let info = self.ctx.adapter.inspect_java(&path, "manual")?.filter(|i| i.valid);
            let Some(info) = info else {
                return Err(CoreError::Http(format!(
                    "手工指定的 Java 路径无效或不可执行（{raw}），请在设置或实例窗口重新选择。"
                )));
            };
            if info.major < required {
                return Err(CoreError::Http(format!(
                    "Minecraft {version_id} 需要 Java {required}+，手工指定的 Java {} 不满足要求（{raw}）。请更换手工路径，或清除后显式安装 Java {required} 托管运行时。",
                    info.major
                )));
            }
            return Ok(JavaRuntimeResolution {
                java: Some(info.clone()),
                java_path: Some(info.path.clone()),
                major: info.major,
                version: Some(info.version.clone()),
                image_type: None,
                reused: false,
            });
        }

        // 不盲目以更高主版本替代（特别是旧版 MC 需要 Java 8）。
        if let Some(info) = self.exact_managed(required)? {
            return Ok(JavaRuntimeResolution {
                java: Some(info.clone()),
                java_path: Some(info.path.clone()),
                major: info.major,
                version: Some(info.version.clone()),
                image_type: read_runtime_marker(
                    &target_dir_for_major(&self.store, required)?,
                    required,
                )
                .ok()
                .map(|m| m.image_type),
                reused: true,
            });
        }
        if let Some(info) = self
            .detect()?
            .into_iter()
            .find(|info| info.valid && info.major == required)
        {
            return Ok(JavaRuntimeResolution {
                java: Some(info.clone()),
                java_path: Some(info.path.clone()),
                major: info.major,
                version: Some(info.version.clone()),
                image_type: None,
                reused: false,
            });
        }
        let hint = if self.ctx.host.is_windows_x64() {
            format!("可在设置或实例窗口显式安装 Java {required} 托管运行时（Temurin，Windows x64），或手动选择已安装的 Java。")
        } else {
            format!("当前仅支持 Windows x64 自动安装；请手动安装 Java {required} 后在设置或实例窗口指定路径。")
        };
        Err(CoreError::Http(format!(
            "未找到满足 Minecraft {version_id} 所需 Java {required} 的可用运行时（不以更高主版本替代）。{hint}"
        )))
    }
}
