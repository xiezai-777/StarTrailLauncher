//! 最小安全 HTTP：手工 redirect、跨域剥离敏感头、来源白名单、哈希/尺寸/取消校验。
//! 使用 ureq 3 + native-tls（Windows Schannel / OS root），不引入 Tokio/reqwest。

use crate::constants::{DEFAULT_MAX_DOWNLOAD_BYTES, MAX_JSON_BYTES, MAX_REDIRECTS};
use crate::error::{CoreError, Result};
use crate::hash::{digest_reader, verify_digest, HashAlgorithm};
use crate::paths::contained_join;
use serde::de::DeserializeOwned;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// 账号/API JSON 请求的硬上限（请求体与响应体均不超过 1 MiB）。
const MAX_REQUEST_JSON_BODY_BYTES: u64 = 1024 * 1024;
const MAX_REQUEST_JSON_RESPONSE_BYTES: u64 = 1024 * 1024;


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
}

/// 解析后的严格 URL 片段；拒绝 userinfo、控制字符、非 http(s)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlParts {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub origin: String,
    pub path_and_query: String,
}

impl UrlParts {
    pub fn parse(raw: &str) -> Result<Self> {
        if raw.is_empty() || raw.len() > 4096 {
            return Err(CoreError::Http("URL 长度非法".into()));
        }
        if raw.bytes().any(|b| b < 0x20 || b == 0x7f || b == b' ') {
            return Err(CoreError::Http("URL 包含控制字符或空格".into()));
        }
        let (scheme, rest) = raw
            .split_once("://")
            .ok_or_else(|| CoreError::Http("URL 缺少协议".into()))?;
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "https" && scheme != "http" {
            return Err(CoreError::Http(format!("不允许的协议: {scheme}")));
        }
        let (authority, path_and_query) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        let (host, port) = split_authority(authority)?;
        let default_port = if scheme == "https" { 443 } else { 80 };
        let port = port.unwrap_or(default_port);
        let origin = format!("{scheme}://{host}:{port}");
        Ok(Self {
            scheme,
            host,
            port,
            origin,
            path_and_query: path_and_query.to_owned(),
        })
    }

    pub fn is_loopback(&self) -> bool {
        matches!(
            self.host.as_str(),
            "localhost" | "127.0.0.1" | "::1" | "[::1]"
        )
    }

    pub fn full(&self) -> String {
        format!("{}{}", self.origin, self.path_and_query)
    }
}

fn split_authority(authority: &str) -> Result<(String, Option<u16>)> {
    if authority.is_empty() || authority.contains('@') {
        return Err(CoreError::Http("URL 不允许嵌入凭据或空主机".into()));
    }
    let (host_raw, port) = if let Some(rest) = authority.strip_prefix('[') {
        let end = rest
            .find(']')
            .ok_or_else(|| CoreError::Http("IPv6 主机缺少 ]".into()))?;
        let host = &rest[..end];
        let after = &rest[end + 1..];
        let port = match after {
            "" => None,
            s if s.starts_with(':') => Some(
                s[1..]
                    .parse::<u16>()
                    .map_err(|_| CoreError::Http("端口非法".into()))?,
            ),
            _ => return Err(CoreError::Http("IPv6 主机后包含非法字符".into())),
        };
        (format!("[{host}]"), port)
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (
                h.to_ascii_lowercase(),
                Some(
                    p.parse::<u16>()
                        .map_err(|_| CoreError::Http("端口非法".into()))?,
                ),
            ),
            None => (authority.to_ascii_lowercase(), None),
        }
    };
    if host_raw.is_empty() {
        return Err(CoreError::Http("主机为空".into()));
    }
    Ok((host_raw, port))
}

#[derive(Debug, Clone)]
pub struct HttpPolicy {
    /// 若 Some，仅允许列表中的精确主机名（不区分大小写）。
    pub allowed_hosts: Option<Vec<String>>,
    /// 是否允许跟随跨域 redirect。默认 false，开启时强制剥离敏感头。
    pub allow_cross_origin: bool,
    /// 是否允许非 loopback 明文 HTTP。默认 false。
    pub allow_remote_http: bool,
    pub max_redirects: u32,
    pub timeout: Duration,
}

impl Default for HttpPolicy {
    fn default() -> Self {
        Self {
            allowed_hosts: None,
            allow_cross_origin: false,
            allow_remote_http: false,
            max_redirects: MAX_REDIRECTS,
            timeout: Duration::from_secs(30),
        }
    }
}

impl HttpPolicy {
    pub fn strict_download(allowed_hosts: Vec<String>) -> Self {
        Self {
            allowed_hosts: Some(allowed_hosts),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone)]
pub struct RequestSpec {
    pub method: HttpMethod,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub policy: HttpPolicy,
}

impl RequestSpec {
    pub fn get(url: impl Into<String>, policy: HttpPolicy) -> Self {
        Self {
            method: HttpMethod::Get,
            url: url.into(),
            headers: Vec::new(),
            policy,
        }
    }
}

/// 名称含 key/token/secret/auth 的请求头一律视为敏感头。
pub fn is_secret_header(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    matches!(
        n.as_str(),
        "authorization"
            | "proxy-authorization"
            | "cookie"
            | "x-api-key"
            | "api-key"
            | "x-auth-token"
            | "x-ms-client-id"
    ) || n.contains("api_key")
        || n.contains("api-key")
        || n.contains("token")
        || n.contains("secret")
        || n.contains("auth")
}

/// 手工 redirect 的核心规则：协议降级、凭据、主机白名单、明文远程 HTTP 全部 fail-closed。
/// 返回 `stripped_headers = true` 表示发生了跨域跳转，调用方必须丢弃所有敏感头。
pub fn resolve_safe_redirect(
    current: &UrlParts,
    location: &str,
    policy: &HttpPolicy,
) -> Result<(UrlParts, bool)> {
    let next = UrlParts::parse(location)?;
    if current.scheme == "https" && next.scheme != "https" {
        return Err(CoreError::Http("禁止 HTTPS 降级到 HTTP".into()));
    }
    if next.scheme == "http" && !next.is_loopback() && !policy.allow_remote_http {
        return Err(CoreError::Http("禁止远程明文 HTTP".into()));
    }
    if let Some(hosts) = &policy.allowed_hosts {
        if !hosts
            .iter()
            .any(|h| h.eq_ignore_ascii_case(&next.host))
        {
            return Err(CoreError::Http(format!("目标主机不在白名单: {}", next.host)));
        }
    }
    let cross_origin = next.origin != current.origin;
    if cross_origin {
        if !policy.allow_cross_origin {
            return Err(CoreError::Http("禁止跨域跳转".into()));
        }
        // 注：跨域时由调用方过滤全部敏感头，且不得重新附加。
    }
    Ok((next, cross_origin))
}

pub fn filter_headers(headers: &[(String, String)], strip_secrets: bool) -> Vec<(String, String)> {
    if !strip_secrets {
        return headers.to_vec();
    }
    headers
        .iter()
        .filter(|(k, _)| !is_secret_header(k))
        .cloned()
        .collect()
}

/// 清除日志/错误信息中的 URL 查询密钥与 Bearer/JWT 片段；按 UTF-8 字符边界安全处理。
pub fn redact_secrets(text: &str, known: &[String]) -> String {
    let mut secrets: Vec<String> = known
        .iter()
        .filter(|s| s.len() >= 6)
        .cloned()
        .collect();
    // URL query: apiKey=..., token=..., access_token=...
    // `?`/`&`/` ` 均为 ASCII，故 start/end 与扫描位置始终位于 UTF-8 字符边界。
    let mut result = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'?' || bytes[i] == b'&' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end] != b'&' && bytes[end] != b' ' {
                end += 1;
            }
            let seg = &text[start..end];
            if let Some((k, v)) = seg.split_once('=') {
                let kl = k.to_ascii_lowercase();
                if kl.contains("key")
                    || kl.contains("token")
                    || kl.contains("secret")
                    || kl.contains("auth")
                    || kl.contains("password")
                {
                    result.push_str(&text[i..start]);
                    result.push_str(k);
                    result.push_str("=<REDACTED>");
                    if v.len() >= 6 {
                        secrets.push(v.to_owned());
                    }
                    i = end;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().expect("UTF-8 字符边界");
        result.push_str(&text[i..i + ch.len_utf8()]);
        i += ch.len_utf8();
    }
    for s in secrets {
        if s.len() < 6 {
            continue;
        }
        let utf8_pct: String = s.as_bytes().iter().map(|b| format!("%{b:02X}")).collect();
        let lower_pct = utf8_pct.to_ascii_lowercase();
        let char_pct: String = s.chars().map(|c| format!("%{:02X}", c as u32)).collect();
        for needle in [
            s.as_str(),
            utf8_pct.as_str(),
            lower_pct.as_str(),
            char_pct.as_str(),
        ] {
            if needle.len() >= 6 {
                result = result.replace(needle, "<REDACTED>");
            }
        }
    }
    result
}

#[derive(Debug, Clone)]
pub struct DownloadSpec {
    pub url: String,
    pub dest: PathBuf,
    pub policy: HttpPolicy,
    /// 期望哈希（SHA-1/SHA-256/SHA-512），None 表示不校验（不推荐用于官方资源）。
    pub algorithm: HashAlgorithm,
    pub expected_hash: Option<String>,
    pub expected_size: Option<u64>,
    pub max_bytes: u64,
    pub retries: u32,
    /// 若 Some，dest 必须位于该根目录下。
    pub allowed_dest_root: Option<PathBuf>,
}

impl DownloadSpec {
    pub fn verified_sha1(url: impl Into<String>, dest: PathBuf, sha1: &str, size: u64) -> Self {
        Self {
            url: url.into(),
            dest,
            policy: HttpPolicy::default(),
            algorithm: HashAlgorithm::Sha1,
            expected_hash: Some(sha1.to_owned()),
            expected_size: Some(size),
            max_bytes: DEFAULT_MAX_DOWNLOAD_BYTES,
            retries: 2,
            allowed_dest_root: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DownloadOutcome {
    pub path: PathBuf,
    pub bytes: u64,
    pub hash: String,
    pub from_cache: bool,
}

#[derive(Clone)]
pub struct HttpClient {
    agent: ureq::Agent,
}

impl Default for HttpClient {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpClient {
    pub fn new() -> Self {
        let agent = ureq::Agent::config_builder()
            // ureq defaults to Rustls even when only native-tls-no-default is
            // compiled in. Explicitly select the platform TLS stack and OS
            // trust store; otherwise the first HTTPS request panics on startup.
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .provider(ureq::tls::TlsProvider::NativeTls)
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .build(),
            )
            .max_redirects(0) // 全部交由 resolve_safe_redirect 手工控制
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_global(Some(Duration::from_secs(120)))
            .build()
            .into();
        Self { agent }
    }

    /// 打开手工 redirect 后的响应；返回最终 URL 与响应体。
    pub fn open(&self, spec: &RequestSpec) -> Result<(UrlParts, ureq::http::Response<ureq::Body>)> {
        self.open_with_body(spec, None)
    }

    /// POST 表单请求（用于 OAuth token 等）；301/302/303 自动降级为 GET 并丢弃请求体。
    pub fn post_form(
        &self,
        url: &str,
        headers: Vec<(String, String)>,
        body: &str,
        policy: &HttpPolicy,
    ) -> Result<(UrlParts, ureq::http::Response<ureq::Body>)> {
        self.open_with_body(
            &RequestSpec {
                method: HttpMethod::Post,
                url: url.to_owned(),
                headers,
                policy: policy.clone(),
            },
            Some(body),
        )
    }

    fn call_once(
        &self,
        current: &UrlParts,
        headers: &[(String, String)],
        body: Option<&str>,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let secrets = secret_values(headers);
        match body {
            None => {
                let mut req = self.agent.get(current.full());
                for (k, v) in headers {
                    req = req.header(k.as_str(), v.as_str());
                }
                req.call()
                    .map_err(|e| CoreError::Http(redact_secrets(&e.to_string(), &secrets)))
            }
            Some(b) => {
                let mut req = self.agent.post(current.full());
                for (k, v) in headers {
                    req = req.header(k.as_str(), v.as_str());
                }
                req.send(b)
                    .map_err(|e| CoreError::Http(redact_secrets(&e.to_string(), &secrets)))
            }
        }
    }

    fn open_with_body(
        &self,
        spec: &RequestSpec,
        body: Option<&str>,
    ) -> Result<(UrlParts, ureq::http::Response<ureq::Body>)> {
        let mut current = UrlParts::parse(&spec.url)?;
        check_initial(&current, &spec.policy)?;
        let mut headers = filter_headers(&spec.headers, false);
        let mut current_body = if spec.method == HttpMethod::Post { body } else { None };
        for hop in 0..=spec.policy.max_redirects {
            let resp = self.call_once(&current, &headers, current_body)?;
            let status = resp.status().as_u16();
            if (301..=308).contains(&status) {
                if hop == spec.policy.max_redirects {
                    return Err(CoreError::Http("重定向次数超过上限".into()));
                }
                let location = resp
                    .headers()
                    .get(ureq::http::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| CoreError::Http("重定向响应缺少 Location".into()))?;
                let (next, cross_origin) = resolve_safe_redirect(&current, location, &spec.policy)?;
                if cross_origin {
                    headers = filter_headers(&headers, true);
                }
                // 301/302/303 请求方法降级为 GET，丢弃敏感请求头与请求体。
                if matches!(status, 301 | 302 | 303) {
                    current_body = None;
                    headers = filter_headers(&headers, cross_origin || current.origin != next.origin);
                }
                current = next;
                continue;
            }
            return Ok((current, resp));
        }
        Err(CoreError::Http("重定向循环".into()))
    }

    pub fn get_json<T: DeserializeOwned>(
        &self,
        url: &str,
        policy: &HttpPolicy,
    ) -> Result<T> {
        let spec = RequestSpec::get(url, policy.clone());
        let (_, mut resp) = self.open(&spec)?;
        check_status(resp.status().as_u16())?;
        let mut reader = resp.body_mut().as_reader().take(MAX_JSON_BYTES + 1);
        let mut buf = Vec::new();
        reader.read_to_end(&mut buf)?;
        if buf.len() as u64 > MAX_JSON_BYTES {
            return Err(CoreError::LimitExceeded("JSON 响应超过 64 MiB".into()));
        }
        serde_json::from_slice(&buf).map_err(CoreError::Json)
    }

    /// 账号/API 场景的零重定向 JSON 请求，返回 `(HTTP 状态码, 已解析 JSON)`。
    ///
    /// 供 AccountService 等调用方使用：GET 可携带 `Authorization: Bearer ...`，
    /// POST 支持 `application/x-www-form-urlencoded` / `application/json`（由 `spec.headers`
    /// 指定 Content-Type）。复用本客户端既有 `agent`（`max_redirects = 0`）、`RequestSpec`
    /// 的 headers/policy 与初始主机校验；任何 3xx 均直接拒绝，不跟随也不重发敏感头。
    /// 远端强制 HTTPS（仅 loopback 允许明文，便于本机 mock 测试）；请求体 <= 1 MiB，
    /// 响应体 <= `min(max_bytes, 1 MiB)`。所有错误均为固定中文信息，不回显请求体、
    /// 请求头、密钥或服务端 `error_description`；4xx/5xx 的合法 JSON 正常返回状态码与值，
    /// 由调用方决定如何处理。
    pub fn request_json(
        &self,
        spec: &RequestSpec,
        body: Option<&[u8]>,
        max_bytes: u64,
    ) -> Result<(u16, serde_json::Value)> {
        if max_bytes == 0 {
            return Err(CoreError::LimitExceeded("响应大小上限非法".into()));
        }
        let response_limit = max_bytes.min(MAX_REQUEST_JSON_RESPONSE_BYTES);
        if let Some(b) = body {
            if b.len() as u64 > MAX_REQUEST_JSON_BODY_BYTES {
                return Err(CoreError::LimitExceeded("请求体超过 1 MiB 上限".into()));
            }
        }
        match (spec.method, body) {
            (HttpMethod::Get, Some(_)) => {
                return Err(CoreError::Http("GET 请求不允许携带请求体".into()));
            }
            (HttpMethod::Post, None) => {
                return Err(CoreError::Http("POST 请求缺少请求体".into()));
            }
            _ => {}
        }

        let target = UrlParts::parse(&spec.url)
            .map_err(|_| CoreError::Http("请求目标被安全策略拒绝".into()))?;
        check_initial(&target, &spec.policy)
            .map_err(|_| CoreError::Http("请求目标被安全策略拒绝".into()))?;
        if target.scheme != "https" && !target.is_loopback() {
            return Err(CoreError::Http("敏感请求必须使用 HTTPS".into()));
        }

        let mut resp = match spec.method {
            HttpMethod::Get => {
                let mut req = self.agent.get(target.full());
                for (k, v) in &spec.headers {
                    req = req.header(k.as_str(), v.as_str());
                }
                req.call()
            }
            HttpMethod::Post => {
                let mut req = self.agent.post(target.full());
                for (k, v) in &spec.headers {
                    req = req.header(k.as_str(), v.as_str());
                }
                req.send(body.unwrap_or(&[]))
            }
        }
        .map_err(|_| CoreError::Http("网络请求失败".into()))?;

        let status = resp.status().as_u16();
        if (300..400).contains(&status) {
            return Err(CoreError::Http("拒绝重定向响应".into()));
        }
        if resp
            .body_mut()
            .content_length()
            .is_some_and(|n| n > response_limit)
        {
            return Err(CoreError::LimitExceeded("响应超过允许大小".into()));
        }
        let mut buf = Vec::new();
        resp.body_mut()
            .as_reader()
            .take(response_limit + 1)
            .read_to_end(&mut buf)
            .map_err(|_| CoreError::Http("读取响应失败".into()))?;
        if buf.len() as u64 > response_limit {
            return Err(CoreError::LimitExceeded("响应超过允许大小".into()));
        }
        // 不回显 serde_json 错误内容（可能包含响应体片段或 error_description）。
        let value = serde_json::from_slice(&buf)
            .map_err(|_| CoreError::Http("响应不是合法 JSON".into()))?;
        Ok((status, value))
    }

    /// 下载并原子落盘；校验大小/哈希/取消，清理 `.part`。
    pub fn download_to<F>(&self, spec: &DownloadSpec, cancel: &AtomicBool, mut on_progress: F) -> Result<DownloadOutcome>
    where
        F: FnMut(u64, u64),
    {
        if cancel.load(Ordering::Relaxed) {
            return Err(CoreError::Cancelled);
        }
        let initial = UrlParts::parse(&spec.url)?;
        check_initial(&initial, &spec.policy)?;
        if spec.max_bytes > DEFAULT_MAX_DOWNLOAD_BYTES {
            return Err(CoreError::LimitExceeded("下载上限超过 2 GiB".into()));
        }
        if let Some(hash) = &spec.expected_hash {
            if !crate::hash::is_valid_hex_digest(spec.algorithm, hash) {
                return Err(CoreError::Http("期望哈希格式非法".into()));
            }
        }
        if let Some(root) = &spec.allowed_dest_root {
            let _ = contained_join(root, spec.dest.strip_prefix(root).map_err(|_| {
                CoreError::Path("下载目标不在允许目录内".into())
            })?)?;
        }
        let parent = spec
            .dest
            .parent()
            .ok_or_else(|| CoreError::Path("下载目标缺少父目录".into()))?;
        std::fs::create_dir_all(parent)?;

        // 缓存命中：仅接受普通文件（非符号链接），大小和哈希均匹配。
        if let Ok(meta) = std::fs::symlink_metadata(&spec.dest) {
            if !meta.file_type().is_file() {
                return Err(CoreError::Path("下载目标不是普通文件".into()));
            }
            if let (Some(expected), Some(hash)) = (spec.expected_size, &spec.expected_hash) {
                if meta.len() == expected
                    && digest_file(&spec.dest, spec.algorithm)
                        .map(|h| h.eq_ignore_ascii_case(hash))
                        .unwrap_or(false)
                {
                    return Ok(DownloadOutcome {
                        path: spec.dest.clone(),
                        bytes: expected,
                        hash: hash.to_ascii_lowercase(),
                        from_cache: true,
                    });
                }
            }
        }

        let mut last_err = None;
        for attempt in 0..=spec.retries {
            if cancel.load(Ordering::Relaxed) {
                return Err(CoreError::Cancelled);
            }
            match self.download_once(spec, cancel, &mut on_progress) {
                Ok(v) => return Ok(v),
                Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
                Err(e) => {
                    if is_non_retryable(&e) {
                        return Err(e);
                    }
                    last_err = Some(e);
                    if attempt < spec.retries {
                        std::thread::sleep(Duration::from_millis(300 * (1 << attempt.min(3))));
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| CoreError::Http("下载失败".into())))
    }

    fn download_once<F>(
        &self,
        spec: &DownloadSpec,
        cancel: &AtomicBool,
        on_progress: &mut F,
    ) -> Result<DownloadOutcome>
    where
        F: FnMut(u64, u64),
    {
        let req = RequestSpec::get(spec.url.clone(), spec.policy.clone());
        let (_, mut resp) = self.open(&req)?;
        check_status(resp.status().as_u16())?;
        let declared = resp.body_mut().content_length();
        if let Some(n) = declared {
            if n > spec.max_bytes {
                return Err(CoreError::LimitExceeded("Content-Length 超过上限".into()));
            }
            if let Some(expected) = spec.expected_size {
                if n != expected {
                    return Err(CoreError::SizeMismatch {
                        expected,
                        actual: n,
                    });
                }
            }
        }
        let part = unique_part_path(&spec.dest);
        let result = (|| -> Result<(u64, String)> {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&part)?;
            let mut reader = LimitedReader::new(resp.body_mut().as_reader(), spec.max_bytes, cancel);

            let mut buf = [0u8; 64 * 1024];
            let mut done = 0u64;
            let mut hasher = StreamHasher::new(spec.algorithm);
            loop {
                let n = reader.read(&mut buf).map_err(|e| {
                    if cancel.load(Ordering::Relaxed)
                        || (e.kind() == std::io::ErrorKind::Interrupted
                            && e.to_string() == CoreError::Cancelled.to_string())
                    {
                        CoreError::Cancelled
                    } else if is_stream_limit_error(&e) {
                        CoreError::LimitExceeded(STREAM_LIMIT_MSG.into())
                    } else {
                        CoreError::Io(e)
                    }
                })?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
                file.write_all(&buf[..n])?;
                done += n as u64;
                on_progress(done, declared.unwrap_or(spec.expected_size.unwrap_or(0)));
            }
            file.flush()?;
            drop(file);
            let hash = hasher.finalize();
            if let Some(expected) = declared {
                if done != expected {
                    return Err(CoreError::SizeMismatch {
                        expected,
                        actual: done,
                    });
                }
            }
            if let Some(expected) = spec.expected_size {
                if done != expected {
                    return Err(CoreError::SizeMismatch {
                        expected,
                        actual: done,
                    });
                }
            }
            if let Some(expected_hash) = &spec.expected_hash {
                verify_digest(spec.algorithm, expected_hash, &hash)?;
            }
            Ok((done, hash))
        })();
        match result {
            Ok((bytes, hash)) => {
                // 目标若为符号链接，先删除链接本身，绝不跟随写入外部文件。
                if let Ok(meta) = std::fs::symlink_metadata(&spec.dest) {
                    if meta.file_type().is_symlink() {
                        std::fs::remove_file(&spec.dest)?;
                    }
                }
                match std::fs::rename(&part, &spec.dest) {
                    Ok(()) => Ok(DownloadOutcome {
                        path: spec.dest.clone(),
                        bytes,
                        hash,
                        from_cache: false,
                    }),
                    Err(_) => {
                        // Windows 目标文件被占用时的兼容回退。
                        if spec.dest.exists() {
                            std::fs::remove_file(&spec.dest)?;
                        }
                        std::fs::rename(&part, &spec.dest)?;
                        Ok(DownloadOutcome {
                            path: spec.dest.clone(),
                            bytes,
                            hash,
                            from_cache: false,
                        })
                    }
                }
            }
            Err(e) => {
                let _ = std::fs::remove_file(&part);
                Err(e)
            }
        }
    }
}

enum StreamHasher {
    Sha1(sha1::Sha1),
    Sha256(sha2::Sha256),
    Sha512(sha2::Sha512),
}

impl StreamHasher {
    fn new(algorithm: HashAlgorithm) -> Self {
        use sha1::Digest as _;
        match algorithm {
            HashAlgorithm::Sha1 => StreamHasher::Sha1(sha1::Sha1::new()),
            HashAlgorithm::Sha256 => StreamHasher::Sha256(sha2::Sha256::new()),
            HashAlgorithm::Sha512 => StreamHasher::Sha512(sha2::Sha512::new()),
        }
    }
    fn update(&mut self, data: &[u8]) {
        use sha1::Digest as _;
        match self {
            StreamHasher::Sha1(h) => h.update(data),
            StreamHasher::Sha256(h) => h.update(data),
            StreamHasher::Sha512(h) => h.update(data),
        }
    }
    fn finalize(self) -> String {
        use sha1::Digest as _;
        match self {
            StreamHasher::Sha1(h) => hex::encode(h.finalize()),
            StreamHasher::Sha256(h) => hex::encode(h.finalize()),
            StreamHasher::Sha512(h) => hex::encode(h.finalize()),
        }
    }
}

const STREAM_LIMIT_MSG: &str = "下载字节超过上限";
/// 达到上限后 EOF 探测时最多容忍多少次瞬时 Interrupted，避免无界循环。
const MAX_EOF_PROBE_ATTEMPTS: usize = 8;

struct LimitedReader<'a, R> {
    inner: R,
    limit: u64,
    done: u64,
    cancel: &'a AtomicBool,
}

impl<'a, R: Read> LimitedReader<'a, R> {
    fn new(inner: R, limit: u64, cancel: &'a AtomicBool) -> Self {
        Self {
            inner,
            limit,
            done: 0,
            cancel,
        }
    }
}

fn cancelled_io_error() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::Interrupted,
        CoreError::Cancelled.to_string(),
    )
}

fn limit_exceeded_io_error() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        CoreError::LimitExceeded(STREAM_LIMIT_MSG.into()).to_string(),
    )
}

fn is_stream_limit_error(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::InvalidData && e.to_string().contains(STREAM_LIMIT_MSG)
}

impl<R: Read> Read for LimitedReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(cancelled_io_error());
        }
        if buf.is_empty() {
            return Ok(0);
        }
        let remaining = self.limit.saturating_sub(self.done);
        if remaining == 0 {
            // 恰好达到上限时仍须探测真实 EOF：只有多出至少一字节才判超限。
            let mut probe = [0u8; 1];
            let mut last_err = cancelled_io_error();
            for _ in 0..MAX_EOF_PROBE_ATTEMPTS {
                if self.cancel.load(Ordering::Relaxed) {
                    return Err(cancelled_io_error());
                }
                match self.inner.read(&mut probe) {
                    Ok(0) => return Ok(0),
                    Ok(_) => return Err(limit_exceeded_io_error()),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
                        last_err = e;
                        continue;
                    }
                    Err(e) => return Err(e),
                }
            }
            return Err(last_err);
        }
        let max = (buf.len() as u64).min(remaining) as usize;
        let n = self.inner.read(&mut buf[..max])?;
        self.done += n as u64;
        Ok(n)
    }
}

fn digest_file(path: &Path, algorithm: HashAlgorithm) -> Result<String> {
    let f = std::fs::File::open(path)?;
    digest_reader(algorithm, f)
}

fn check_initial(url: &UrlParts, policy: &HttpPolicy) -> Result<()> {
    if url.scheme == "http" && !url.is_loopback() && !policy.allow_remote_http {
        return Err(CoreError::Http("禁止远程明文 HTTP".into()));
    }
    if let Some(hosts) = &policy.allowed_hosts {
        if !hosts.iter().any(|h| h.eq_ignore_ascii_case(&url.host)) {
            return Err(CoreError::Http(format!("目标主机不在白名单: {}", url.host)));
        }
    }
    Ok(())
}

fn check_status(status: u16) -> Result<()> {
    if (200..300).contains(&status) {
        Ok(())
    } else {
        Err(CoreError::Http(format!("HTTP 状态 {status}")))
    }
}

fn is_non_retryable(e: &CoreError) -> bool {
    match e {
        CoreError::Http(s) => {
            ["HTTP 状态 400", "HTTP 状态 401", "HTTP 状态 403", "HTTP 状态 404", "HTTP 状态 410", "哈希格式非法", "主机不在白名单"]
                .iter()
                .any(|p| s.contains(p))
        }
        CoreError::HashMismatch { .. }
        | CoreError::SizeMismatch { .. }
        | CoreError::LimitExceeded(_)
        | CoreError::Path(_)
        | CoreError::Cancelled => true,
        _ => false,
    }
}

fn secret_values(headers: &[(String, String)]) -> Vec<String> {
    headers
        .iter()
        .filter(|(k, _)| is_secret_header(k))
        .map(|(_, v)| v.clone())
        .collect()
}

static PART_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn unique_part_path(dest: &Path) -> PathBuf {
    let seq = PART_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let name = dest
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    let tag = format!("{:x}{:x}{:x}", std::process::id(), nanos, seq);
    let mut part = dest.to_path_buf();
    part.set_file_name(format!("{name}.{tag}.part"));
    part
}

#[cfg(test)]
mod tests {
    #[test]
    fn production_https_uses_enabled_native_tls_and_platform_roots() {
        let client = super::HttpClient::new();
        let tls = client.agent.config().tls_config();
        assert!(matches!(tls.provider(), ureq::tls::TlsProvider::NativeTls));
        assert!(matches!(tls.root_certs(), ureq::tls::RootCerts::PlatformVerifier));
        assert!(!tls.disable_verification());
    }

    use super::*;
    use crate::hash::sha1_bytes;

    #[test]
    fn url_parsing_and_security() {
        let u = UrlParts::parse("https://Piston-Meta.Mojang.com/mc/game/version_manifest_v2.json").unwrap();
        assert_eq!(u.host, "piston-meta.mojang.com");
        assert_eq!(u.port, 443);
        assert_eq!(u.origin, "https://piston-meta.mojang.com:443");
        for bad in [
            "ftp://example.com/a",
            "https://user:pass@example.com/a",
            "https://exa mple.com/a",
            "https://example.com:abc/a",
            "http://[::1",
            "",
        ] {
            assert!(UrlParts::parse(bad).is_err(), "should reject {bad}");
        }
    }

    #[test]
    fn redirect_rules() {
        let policy = HttpPolicy {
            allowed_hosts: Some(vec!["a.example".into(), "b.example".into()]),
            allow_cross_origin: true,
            ..Default::default()
        };
        let a = UrlParts::parse("https://a.example/x").unwrap();
        let (b, cross) = resolve_safe_redirect(&a, "https://b.example/y", &policy).unwrap();
        assert!(cross);
        assert_eq!(b.host, "b.example");

        assert!(resolve_safe_redirect(&a, "http://a.example/y", &policy).is_err());
        assert!(resolve_safe_redirect(&a, "https://evil.example/y", &policy).is_err());
        assert!(resolve_safe_redirect(&a, "file:///etc/passwd", &policy).is_err());
        assert!(resolve_safe_redirect(&a, "https://u:p@b.example/y", &policy).is_err());

        let same_origin_only = HttpPolicy::default();
        assert!(resolve_safe_redirect(&a, "https://b.example/y", &same_origin_only).is_err());
    }

    #[test]
    fn secret_headers_stripped_on_cross_origin() {
        let hdrs = vec![
            ("X-Api-Key".into(), "secret".into()),
            ("Authorization".into(), "Bearer x".into()),
            ("Accept".into(), "application/json".into()),
        ];
        assert_eq!(filter_headers(&hdrs, false).len(), 3);
        let filtered = filter_headers(&hdrs, true);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].0, "Accept");
        assert!(is_secret_header("x-custom-token"));
    }

    #[test]
    fn redaction() {
        let s = redact_secrets(
            "GET https://api.curseforge.com/v1?apiKey=ABCDEFGH&q=iron",
            &[],
        );
        assert!(!s.contains("ABCDEFGH"));
        assert!(s.contains("apiKey=<REDACTED>"));
        let s2 = redact_secrets("token SECRETVALUE123 leaked", &["SECRETVALUE123".into()]);
        assert!(!s2.contains("SECRETVALUE123"));
    }

    #[test]
    fn redaction_preserves_utf8_and_masks_bilingual_secrets() {
        let known = vec![
            "中文私密令牌SECRET".to_owned(),
            "BEARER_中文_123456".to_owned(),
        ];
        let input = concat!(
            "下载失败：https://api.example.com/v1?apiKey=中文密钥ABC123&name=中文模组名&token=TOKEN_中文_987654 ",
            "密钥=中文私密令牌SECRET; 凭证=BEARER_中文_123456; 标题=星际轨迹模组"
        );
        let out = redact_secrets(input, &known);
        assert!(out.contains("下载失败："), "中文正文被破坏: {out}");
        assert!(out.contains("name=中文模组名"), "非敏感中文参数被破坏: {out}");
        assert!(out.contains("标题=星际轨迹模组"), "中文文本被破坏: {out}");
        assert!(out.contains("apiKey=<REDACTED>"), "{out}");
        assert!(out.contains("token=<REDACTED>"), "{out}");
        assert!(!out.chars().any(|c| ('\u{0080}'..='\u{00FF}').contains(&c)), "出现 mojibake: {out}");
        for leak in [
            "中文密钥ABC123",
            "TOKEN_中文_987654",
            "中文私密令牌SECRET",
            "BEARER_中文_123456",
        ] {
            assert!(!out.contains(leak), "密钥泄露: {leak} in {out}");
        }
        // 已知中英混合密钥：明文、UTF-8 字节百分号编码（大小写）均不得泄露。
        for (secret, pct_upper, pct_lower) in [
            (
                "中文私密令牌SECRET",
                "%E4%B8%AD%E6%96%87%E7%A7%81%E5%AF%86%E4%BB%A4%E7%89%8C%53%45%43%52%45%54",
                "%e4%b8%ad%e6%96%87%e7%a7%81%e5%af%86%e4%bb%a4%e7%89%8c%53%45%43%52%45%54",
            ),
            (
                "BEARER_中文_123456",
                "%42%45%41%52%45%52%5F%E4%B8%AD%E6%96%87%5F%31%32%33%34%35%36",
                "%42%45%41%52%45%52%5f%e4%b8%ad%e6%96%87%5f%31%32%33%34%35%36",
            ),
        ] {
            for form in [secret, pct_upper, pct_lower] {
                let with_leak = redact_secrets(&format!("前缀：{form} 后缀：中文正常"), &known);
                assert_eq!(with_leak, "前缀：<REDACTED> 后缀：中文正常", "{with_leak}");
                assert!(!with_leak.contains(form), "密钥泄露: {form}");
            }
        }
        // URL 中的百分号编码中文密钥值同样必须脱敏，且不影响路径中的中文。
        let pct_input = "GET https://api.example.com/模组?apiKey=%E4%B8%AD%E6%96%87%E5%AF%86%E9%92%A5ABC123&note=中文备注";
        let pct_out = redact_secrets(pct_input, &[]);
        assert!(pct_out.contains("/模组?apiKey=<REDACTED>&note=中文备注"), "{pct_out}");
        assert!(!pct_out.contains("ABC123"), "{pct_out}");
    }

    #[test]
    fn manual_redirect_strips_secrets_cross_origin_and_keeps_same_origin() {
        use std::io::{BufRead, BufReader};
        // 两个本地监听端口 => 不同 origin（scheme://host:port）
        let a = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let b = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port_a = a.local_addr().unwrap().port();
        let port_b = b.local_addr().unwrap().port();
        let seen_b = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let seen_b2 = seen_b.clone();
        let server_b = std::thread::spawn(move || {
            let (mut stream, _) = b.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut headers = String::new();
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                if line.trim().is_empty() {
                    break;
                }
                headers.push_str(&line);
            }
            *seen_b2.lock().unwrap() = headers;
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK")
                .unwrap();
        });
        let server_a = std::thread::spawn(move || {
            let (mut stream, _) = a.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap() == 0 || line.trim().is_empty() {
                    break;
                }
            }
            let loc = format!("http://127.0.0.1:{port_b}/target");
            stream
                .write_all(format!("HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes())
                .unwrap();
        });

        let policy = HttpPolicy {
            allow_cross_origin: true,
            ..Default::default()
        };
        let client = HttpClient::new();
        let (final_url, mut resp) = client
            .open(&RequestSpec {
                method: HttpMethod::Get,
                url: format!("http://127.0.0.1:{port_a}/start"),
                headers: vec![
                    ("X-Api-Key".into(), "SUPERSECRETKEY".into()),
                    ("Accept".into(), "*/*".into()),
                ],
                policy,
            })
            .unwrap();
        let mut body = String::new();
        resp.body_mut().as_reader().read_to_string(&mut body).unwrap();
        assert_eq!(body, "OK");
        assert_eq!(final_url.host, "127.0.0.1");
        assert_eq!(final_url.port, port_b);
        server_a.join().unwrap();
        server_b.join().unwrap();
        let forwarded = seen_b.lock().unwrap().clone();
        assert!(!forwarded.to_ascii_lowercase().contains("x-api-key"), "跨域泄露了密钥: {forwarded}");
        assert!(!forwarded.contains("SUPERSECRETKEY"));
        assert!(forwarded.to_ascii_lowercase().contains("accept"));
    }

    #[test]
    fn local_http_download_verifies_hash_size_and_cancel() {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let payload = b"startrail-test-payload".to_vec();
        let digest = sha1_bytes(&payload);
        let server_payload = payload.clone();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap() == 0 {
                        break;
                    }
                    if line.trim().is_empty() {
                        break;
                    }
                }
                let body: &[u8] = if line.len() < 4 { &server_payload } else { b"bad" };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(body).unwrap();
            }
        });
        let root = std::env::temp_dir().join(format!("startrail-http-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let dest = root.join("hello.bin");
        let cancel = AtomicBool::new(false);
        let client = HttpClient::new();
        let spec = DownloadSpec {
            url: format!("http://127.0.0.1:{port}/hello.bin"),
            dest: dest.clone(),
            policy: HttpPolicy::default(),
            algorithm: HashAlgorithm::Sha1,
            expected_hash: Some(digest.clone()),
            expected_size: Some(payload.len() as u64),
            max_bytes: 1024,
            retries: 0,
            allowed_dest_root: None,
        };
        let out = client.download_to(&spec, &cancel, |_, _| {}).unwrap();
        assert_eq!(out.bytes, payload.len() as u64);
        assert_eq!(out.hash, digest);
        assert_eq!(std::fs::read(&dest).unwrap(), payload);
        // 缓存命中
        let cached = client.download_to(&spec, &cancel, |_, _| {}).unwrap();
        assert!(cached.from_cache);

        // 哈希不符拒绝且无 .part 残留
        let mut bad = spec.clone();
        bad.dest = root.join("bad.bin");
        bad.expected_hash = Some("0".repeat(40));
        assert!(client.download_to(&bad, &cancel, |_, _| {}).is_err());
        assert!(!root.join("bad.bin").exists());
        assert_eq!(
            std::fs::read_dir(&root).unwrap().filter(|e| e.as_ref().unwrap().path().extension().map(|s| s == "part").unwrap_or(false)).count(),
            0
        );

        // 预取消
        cancel.store(true, Ordering::Relaxed);
        assert!(matches!(
            client.download_to(&spec, &cancel, |_, _| {}),
            Err(CoreError::Cancelled)
        ));
        server.join().unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn limited_reader_exact_limit_probes_eof_and_handles_empty_buf() {
        use std::io::Cursor;
        let cancel = AtomicBool::new(false);
        let payload = b"startrail-exact-limit".to_vec();
        let mut reader = LimitedReader::new(
            Cursor::new(payload.clone()),
            payload.len() as u64,
            &cancel,
        );
        assert_eq!(reader.read(&mut []).unwrap(), 0);
        assert_eq!(reader.done, 0);
        let mut out = Vec::new();
        reader.read_to_end(&mut out).unwrap();
        assert_eq!(out, payload);
        assert_eq!(reader.done, payload.len() as u64);
        assert_eq!(reader.read(&mut []).unwrap(), 0);
        assert_eq!(reader.read(&mut [0u8; 4]).unwrap(), 0);

        // 零上限的空流也应干净 EOF。
        let mut empty = LimitedReader::new(Cursor::new(Vec::new()), 0, &cancel);
        assert_eq!(empty.read(&mut [0u8; 8]).unwrap(), 0);
    }

    #[test]
    fn limited_reader_rejects_one_byte_over_and_bounds_cancellation() {
        use std::io::Cursor;
        let cancel = AtomicBool::new(false);
        let payload = b"startrail-exact-limit!".to_vec(); // 恰好比上限多 1 字节
        let cap = (payload.len() - 1) as u64;
        let mut reader = LimitedReader::new(Cursor::new(payload.clone()), cap, &cancel);
        let mut out = Vec::new();
        let err = reader.read_to_end(&mut out).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(
            err.to_string(),
            CoreError::LimitExceeded(STREAM_LIMIT_MSG.into()).to_string()
        );
        assert_eq!(out, &payload[..cap as usize]);

        // 达到上限后取消优先于 EOF 探测。
        let mut reader = LimitedReader::new(Cursor::new(payload.clone()), cap, &cancel);
        assert_eq!(reader.read(&mut [0u8; 64]).unwrap(), cap as usize);
        cancel.store(true, Ordering::Relaxed);
        let err = reader.read(&mut [0u8; 64]).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Interrupted);
        assert_eq!(err.to_string(), CoreError::Cancelled.to_string());
        assert_eq!(reader.read(&mut []).unwrap_err().to_string(), CoreError::Cancelled.to_string());

        struct FlakyEof {
            interrupts: usize,
            inner: Cursor<Vec<u8>>,
        }
        impl Read for FlakyEof {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                // 仅在 EOF 探测阶段注入瞬时 Interrupted。
                if self.interrupts > 0
                    && self.inner.position() as usize == self.inner.get_ref().len()
                {
                    self.interrupts -= 1;
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::Interrupted,
                        "transient",
                    ));
                }
                self.inner.read(buf)
            }
        }
        let cancel = AtomicBool::new(false);
        let mut reader = LimitedReader::new(
            FlakyEof {
                interrupts: 2,
                inner: Cursor::new(b"abcdef".to_vec()),
            },
            6,
            &cancel,
        );
        assert_eq!(reader.read(&mut [0u8; 8]).unwrap(), 6);
        assert_eq!(reader.read(&mut [0u8; 8]).unwrap(), 0);
        let mut reader = LimitedReader::new(
            FlakyEof {
                interrupts: MAX_EOF_PROBE_ATTEMPTS + 2,
                inner: Cursor::new(b"abcdef".to_vec()),
            },
            6,
            &cancel,
        );
        assert_eq!(reader.read(&mut [0u8; 8]).unwrap(), 6);
        assert_eq!(
            reader.read(&mut [0u8; 8]).unwrap_err().kind(),
            std::io::ErrorKind::Interrupted
        );
    }

    #[test]
    fn download_without_content_length_enforces_exact_cap_and_one_byte_over() {
        use std::io::{BufRead, BufReader};
        let payload: Vec<u8> = (0..256u32).map(|i| (i % 251) as u8).collect();
        let digest = sha1_bytes(&payload);
        let root = std::env::temp_dir().join(format!(
            "startrail-http-cap-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let client = HttpClient::new();
        let cancel = AtomicBool::new(false);

        for (case, body) in [
            ("exact", payload.clone()),
            ("one_over", [payload.clone(), vec![0x5A]].concat()),
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap() == 0 || line.trim().is_empty() {
                        break;
                    }
                }
                // 故意不发送 Content-Length：由 LimitedReader 的一字节 EOF 探测判定边界。
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
                    .unwrap();
                if let Err(e) = stream.write_all(&body).and_then(|_| stream.flush()) {
                    assert!(matches!(
                        e.kind(),
                        std::io::ErrorKind::BrokenPipe
                            | std::io::ErrorKind::ConnectionReset
                            | std::io::ErrorKind::ConnectionAborted
                    ), "fixture write error: {e}");
                }
            });
            let dest = root.join(format!("{case}.bin"));
            let spec = DownloadSpec {
                url: format!("http://127.0.0.1:{port}/{case}.bin"),
                dest: dest.clone(),
                policy: HttpPolicy::default(),
                algorithm: HashAlgorithm::Sha1,
                expected_hash: Some(digest.clone()),
                expected_size: Some(payload.len() as u64),
                max_bytes: payload.len() as u64,
                retries: 0,
                allowed_dest_root: None,
            };
            if case == "exact" {
                let out = client.download_to(&spec, &cancel, |_, _| {}).unwrap();
                assert_eq!(out.bytes, payload.len() as u64);
                assert_eq!(out.hash, digest);
                assert_eq!(std::fs::read(&dest).unwrap(), payload);
            } else {
                let err = client.download_to(&spec, &cancel, |_, _| {}).unwrap_err();
                assert_eq!(
                    err.to_string(),
                    CoreError::LimitExceeded(STREAM_LIMIT_MSG.into()).to_string(),
                    "{err}"
                );
                assert!(!dest.exists(), "超限文件不得落盘");
                assert_eq!(
                    std::fs::read_dir(&root)
                        .unwrap()
                        .filter(|e| e
                            .as_ref()
                            .unwrap()
                            .path()
                            .extension()
                            .map(|s| s == "part")
                            .unwrap_or(false))
                        .count(),
                    0
                );
            }
            server.join().unwrap();
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    // ---- request_json 专属安全 mock 测试：仅本机 loopback，无真实账号/外部网络 ----

    fn loopback_reply(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn spawn_loopback<F>(expected: usize, mut handler: F) -> (u16, std::thread::JoinHandle<()>)
    where
        F: FnMut(&str, &str) -> String + Send + 'static,
    {
        use std::io::{BufRead, BufReader, Read};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            for _ in 0..expected {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                let mut content_length = 0usize;
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':') {
                        if k.eq_ignore_ascii_case("content-length") {
                            content_length = v.trim().parse().unwrap();
                        }
                    }
                    head.push_str(&line);
                }
                let mut body = vec![0u8; content_length];
                if content_length > 0 {
                    reader.read_exact(&mut body).unwrap();
                }
                let reply = handler(&head, &String::from_utf8_lossy(&body));
                // An over-limit response is intentionally abandoned by the client.
                // Its fixture peer can observe a close while writing the oversized body.
                if let Err(e) = stream.write_all(reply.as_bytes()).and_then(|_| stream.flush()) {
                    assert!(matches!(e.kind(), std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted), "fixture write error: {e}");
                }
            }
        });
        (port, handle)
    }

    fn json_spec(
        port: u16,
        method: HttpMethod,
        path: &str,
        headers: Vec<(String, String)>,
    ) -> RequestSpec {
        RequestSpec {
            method,
            url: format!("http://127.0.0.1:{port}{path}"),
            headers,
            policy: HttpPolicy {
                max_redirects: 0,
                allowed_hosts: Some(vec!["127.0.0.1".into()]),
                ..HttpPolicy::default()
            },
        }
    }

    #[test]
    fn request_json_get_bearer_and_http_statuses() {
        let (port, server) = spawn_loopback(4, |head, body| {
            assert!(body.is_empty());
            assert!(head
                .to_ascii_lowercase()
                .contains("authorization: bearer secret_bearer_value_123"));
            if head.starts_with("GET /ok ") {
                loopback_reply("200 OK", r#"{"access_token":"ok","expires_in":3600}"#)
            } else if head.starts_with("GET /bad ") {
                loopback_reply(
                    "400 Bad Request",
                    r#"{"error":"invalid_grant","error_description":"Leaked desc 987654"}"#,
                )
            } else if head.starts_with("GET /unauth ") {
                loopback_reply("401 Unauthorized", r#"{"error":"invalid_token"}"#)
            } else {
                loopback_reply("500 Internal Server Error", r#"{"error":"server_error"}"#)
            }
        });
        let client = HttpClient::new();
        let bearer = vec![
            ("Authorization".into(), "Bearer SECRET_BEARER_VALUE_123".into()),
            ("Accept".into(), "application/json".into()),
        ];
        for (path, expected) in [("/ok", 200), ("/bad", 400), ("/unauth", 401), ("/err", 500)] {
            let spec = json_spec(port, HttpMethod::Get, path, bearer.clone());
            let (status, value) = client.request_json(&spec, None, 64 * 1024).unwrap();
            assert_eq!(status, expected);
            assert!(value.is_object());
            if path == "/bad" {
                assert_eq!(value["error"], "invalid_grant");
            }
        }
        server.join().unwrap();
    }

    #[test]
    fn request_json_post_form_and_json() {
        let (port, server) = spawn_loopback(2, |head, body| {
            assert!(head.starts_with("POST "));
            let head_l = head.to_ascii_lowercase();
            if head_l.contains("content-type: application/x-www-form-urlencoded") {
                assert_eq!(body, "client_id=abc&scope=XboxLive.signin%20offline_access");
                loopback_reply("200 OK", r#"{"user_code":"ABCD","device_code":"DEV123"}"#)
            } else {
                assert!(head_l.contains("content-type: application/json"));
                assert_eq!(body, r#"{"identity":"x"}"#);
                loopback_reply("200 OK", r#"{"Token":"XSTSTOKEN"}"#)
            }
        });
        let client = HttpClient::new();
        let form = b"client_id=abc&scope=XboxLive.signin%20offline_access";
        let form_spec = json_spec(
            port,
            HttpMethod::Post,
            "/devicecode",
            vec![
                ("Content-Type".into(), "application/x-www-form-urlencoded".into()),
                ("Accept".into(), "application/json".into()),
            ],
        );
        let (status, value) = client.request_json(&form_spec, Some(form), 4096).unwrap();
        assert_eq!(status, 200);
        assert_eq!(value["user_code"], "ABCD");

        let json_spec = json_spec(
            port,
            HttpMethod::Post,
            "/xsts",
            vec![
                ("Authorization".into(), "Bearer SECRET_BEARER_VALUE_123".into()),
                ("Content-Type".into(), "application/json".into()),
                ("Accept".into(), "application/json".into()),
            ],
        );
        let (status, value) = client
            .request_json(&json_spec, Some(br#"{"identity":"x"}"#), 4096)
            .unwrap();
        assert_eq!(status, 200);
        assert_eq!(value["Token"], "XSTSTOKEN");
        server.join().unwrap();
    }

    #[test]
    fn request_json_rejects_every_redirect_without_following() {
        let client = HttpClient::new();
        for status in [
            "301 Moved Permanently",
            "302 Found",
            "303 See Other",
            "307 Temporary Redirect",
            "308 Permanent Redirect",
        ] {
            let status_owned = status.to_owned();
            let (port, server) = spawn_loopback(1, move |head, _| {
                assert!(head.starts_with("GET /auth "));
                format!(
                    "HTTP/1.1 {status_owned}\r\nLocation: http://evil.example/steal?token=SECRET_REDIRECT_123\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
            });
            let spec = json_spec(
                port,
                HttpMethod::Get,
                "/auth",
                vec![
                    ("Authorization".into(), "Bearer SECRET_BEARER_VALUE_123".into()),
                ],
            );
            // 即使调用方 policy 允许跟随跳转，此 API 仍强制 0 重定向。
            let mut permissive = spec;
            permissive.policy.max_redirects = 5;
            permissive.policy.allow_cross_origin = true;
            let err = client
                .request_json(&permissive, None, 1024)
                .unwrap_err()
                .to_string();
            assert_eq!(
                err,
                CoreError::Http("拒绝重定向响应".into()).to_string(),
                "{err}"
            );
            for leak in [
                "evil.example",
                "SECRET_REDIRECT_123",
                "SECRET_BEARER_VALUE_123",
                "Location",
            ] {
                assert!(!err.contains(leak), "leaked {leak} in {err}");
            }
            server.join().unwrap();
        }
    }

    #[test]
    fn request_json_enforces_bounds_and_method_rules() {
        let client = HttpClient::new();
        let get = json_spec(1, HttpMethod::Get, "/x", vec![]);
        let post = json_spec(1, HttpMethod::Post, "/x", vec![]);

        assert_eq!(
            client.request_json(&get, Some(b"a"), 1024).unwrap_err().to_string(),
            CoreError::Http("GET 请求不允许携带请求体".into()).to_string()
        );
        assert_eq!(
            client.request_json(&post, None, 1024).unwrap_err().to_string(),
            CoreError::Http("POST 请求缺少请求体".into()).to_string()
        );
        let oversized = vec![b'a'; (MAX_REQUEST_JSON_BODY_BYTES + 1) as usize];
        assert_eq!(
            client
                .request_json(&post, Some(&oversized), 1024)
                .unwrap_err()
                .to_string(),
            CoreError::LimitExceeded("请求体超过 1 MiB 上限".into()).to_string()
        );
        assert_eq!(
            client.request_json(&get, None, 0).unwrap_err().to_string(),
            CoreError::LimitExceeded("响应大小上限非法".into()).to_string()
        );

        let body = format!("\"{}\"", "x".repeat(128));
        let (port, server) = spawn_loopback(1, move |_, _| loopback_reply("200 OK", &body));
        let spec = json_spec(port, HttpMethod::Get, "/x", vec![]);
        assert_eq!(
            client.request_json(&spec, None, 8).unwrap_err().to_string(),
            CoreError::LimitExceeded("响应超过允许大小".into()).to_string()
        );
        server.join().unwrap();

        // 调用方传入超过 1 MiB 的上限时仍受 1 MiB 硬上限约束。
        let payload = format!("\"{}\"", "y".repeat(MAX_REQUEST_JSON_RESPONSE_BYTES as usize));
        let (port2, server2) = spawn_loopback(1, move |_, _| loopback_reply("200 OK", &payload));
        let spec2 = json_spec(port2, HttpMethod::Get, "/x", vec![]);
        assert_eq!(
            client
                .request_json(&spec2, None, 4 * 1024 * 1024)
                .unwrap_err()
                .to_string(),
            CoreError::LimitExceeded("响应超过允许大小".into()).to_string()
        );
        server2.join().unwrap();
    }

    #[test]
    fn request_json_non_json_errors_are_fixed_and_sanitized() {
        let (port, server) = spawn_loopback(3, |head, _| {
            if head.starts_with("GET /html ") {
                loopback_reply(
                    "500 Internal Server Error",
                    "<html>error_description=LEAKED_DESC_987654321</html>",
                )
            } else if head.starts_with("GET /empty ") {
                loopback_reply("204 No Content", "")
            } else {
                loopback_reply("200 OK", "not-json SECRET_BODY_VALUE_987654")
            }
        });
        let client = HttpClient::new();
        let headers = vec![
            ("Authorization".into(), "Bearer SECRET_BEARER_VALUE_123".into()),
        ];
        let expected = CoreError::Http("响应不是合法 JSON".into()).to_string();
        for path in ["/html", "/empty", "/junk"] {
            let spec = json_spec(port, HttpMethod::Get, path, headers.clone());
            let err = client.request_json(&spec, None, 4096).unwrap_err().to_string();
            assert_eq!(err, expected, "{err}");
            for leak in [
                "LEAKED_DESC_987654321",
                "SECRET_BODY_VALUE_987654",
                "SECRET_BEARER_VALUE_123",
                "not-json",
                "html",
            ] {
                assert!(!err.contains(leak), "leaked {leak} in {err}");
            }
        }
        server.join().unwrap();
    }

    #[test]
    fn request_json_enforces_https_and_host_policy() {
        let client = HttpClient::new();
        let mut remote = json_spec(1, HttpMethod::Get, "/token", vec![]);
        remote.url = "http://login.example.com/token".into();
        remote.policy.allowed_hosts = None;
        remote.policy.allow_remote_http = true;
        assert_eq!(
            client.request_json(&remote, None, 1024).unwrap_err().to_string(),
            CoreError::Http("敏感请求必须使用 HTTPS".into()).to_string()
        );

        let mut bad_host = json_spec(1, HttpMethod::Get, "/token", vec![]);
        bad_host.url = "https://evil.example/token".into();
        let err = client.request_json(&bad_host, None, 1024).unwrap_err().to_string();
        assert_eq!(
            err,
            CoreError::Http("请求目标被安全策略拒绝".into()).to_string()
        );
        assert!(!err.contains("evil.example"), "{err}");

        let mut creds = json_spec(1, HttpMethod::Get, "/token", vec![]);
        creds.url = "https://user:TOPSECRET123@127.0.0.1/token".into();
        creds.policy.allowed_hosts = None;
        let err = client.request_json(&creds, None, 1024).unwrap_err().to_string();
        assert_eq!(
            err,
            CoreError::Http("请求目标被安全策略拒绝".into()).to_string()
        );
        assert!(!err.contains("TOPSECRET123"), "{err}");
    }
}
