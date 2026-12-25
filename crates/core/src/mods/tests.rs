//! Mods 模块独有测试：CF 官方双 ID 端点、信封/ID 校验、作者拒绝、真实 fileName 类型路由、
//! staging 完整后提交与失败/取消回滚；所有网络均为单测 test-only 环回 mock fixture。
//! 无真实凭据、无外部下载、无生产代码环回放行。

use super::*;
use crate::config::InstanceCreate;
use crate::hash::{digest_bytes, sha1_bytes, HashAlgorithm};
use crate::http::DownloadOutcome;
use crate::model::TaskStatus;
use std::io::{BufRead, BufReader, Cursor, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zip::write::{FileOptions, ZipWriter};
use zip::CompressionMethod;

fn temp_root(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "startrail-mods-{tag}-{}-{:x}",
        std::process::id(),
        crate::tasks::now_millis()
    ));
    let _ = std::fs::remove_dir_all(&p);
    p
}

fn make_provider(root: &Path) -> (Arc<Store>, Arc<TaskManager>, Arc<HttpClient>, NativeModProvider) {
    let store = Arc::new(Store::open(root).unwrap());
    let tasks = TaskManager::new(2);
    let http = Arc::new(HttpClient::new());
    let provider = NativeModProvider::new(store.clone(), tasks.clone(), http.clone());
    (store, tasks, http, provider)
}

fn root_provider_store(root: &Path) -> Arc<Store> {
    Arc::new(Store::open(root).unwrap())
}

fn wait_task(tasks: &TaskManager, id: &str) -> crate::model::TaskInfo {
    for _ in 0..400 {
        let info = tasks.get(id).unwrap();
        if matches!(info.status, TaskStatus::Done | TaskStatus::Error | TaskStatus::Cancelled) {
            return info;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("task did not finish");
}

fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut w = ZipWriter::new(&mut buf);
        for (name, data) in entries {
            let opt = FileOptions::<()>::default().compression_method(CompressionMethod::Deflated);
            if name.ends_with('/') {
                w.add_directory(*name, opt).unwrap();
            } else {
                w.start_file(*name, opt).unwrap();
                w.write_all(data).unwrap();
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

/// 等长改写第 `which` 个 Central Directory 文件名，构造 zip 2 会静默去重的 exact raw dup。
fn patch_cd_name(bytes: &mut Vec<u8>, which: usize, to: &str) {
    let cd = cd_offsets(bytes)[which];
    let len_off = cd + 28;
    let name_len = u16::from_le_bytes([bytes[len_off], bytes[len_off + 1]]) as usize;
    assert_eq!(name_len, to.len());
    let name_off = cd + 46;
    bytes[name_off..name_off + name_len].copy_from_slice(to.as_bytes());
}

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

// ---- 有 accept/read/write 截止期的单测环回 mock HTTP server ----

#[derive(Clone, Debug)]
struct MockRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
}

impl MockRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

type MockResponder = Arc<dyn Fn(&MockRequest, &AtomicBool) -> (u16, Vec<u8>) + Send + Sync>;

fn read_request(stream: &mut TcpStream) -> Option<MockRequest> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    if reader.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();
    let mut headers = Vec::new();
    for _ in 0..128 {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if trimmed.is_empty() {
                    break;
                }
                if let Some((k, v)) = trimmed.split_once(':') {
                    headers.push((k.trim().to_ascii_lowercase(), v.trim().to_owned()));
                }
            }
            Err(_) => return None,
        }
    }
    Some(MockRequest { method, path, headers })
}

struct MockServer {
    port: u16,
    stop: Arc<AtomicBool>,
    requests: Arc<Mutex<Vec<MockRequest>>>,
    handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl MockServer {
    fn start(responder: MockResponder) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let s = stop.clone();
        let r = requests.clone();
        let handle = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !s.load(Ordering::Relaxed) && Instant::now() < deadline {
                let (mut stream, _) = match listener.accept() {
                    Ok(v) => v,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(_) => break,
                };
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                let Some(req) = read_request(&mut stream) else {
                    continue;
                };
                r.lock().unwrap().push(req.clone());
                let (status, body) = responder(&req, &s);
                let head = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                if stream.write_all(head.as_bytes()).is_err()
                    || stream.write_all(&body).is_err()
                    || stream.flush().is_err()
                {
                    continue;
                }
            }
        });
        Self {
            port,
            stop,
            requests,
            handle: Mutex::new(Some(handle)),
        }
    }

    fn requests(&self) -> Vec<MockRequest> {
        self.requests.lock().unwrap().clone()
    }

    fn wait_requests(&self, n: usize) -> Vec<MockRequest> {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let got = self.requests();
            if got.len() >= n {
                return got;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        self.requests()
    }

    fn join(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.lock().unwrap().take() {
            h.join().unwrap();
        }
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.join();
    }
}

fn simple_server(body: Vec<u8>, serve_bad: bool) -> MockServer {
    MockServer::start(Arc::new(move |req, _| {
        assert!(
            req.header("x-api-key").is_none(),
            "CDN 请求不得携带 x-api-key"
        );
        let out: Vec<u8> = if serve_bad { b"tampered".to_vec() } else { body.clone() };
        (200, out)
    }))
}

fn url_path_encode(raw: &str) -> String {
    let mut out = String::new();
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode_simple(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16).unwrap_or(0) as u8;
            let lo = (bytes[i + 2] as char).to_digit(16).unwrap_or(0) as u8;
            out.push(hi * 16 + lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn json_response(v: &Value) -> (u16, Vec<u8>) {
    (200, serde_json::to_vec(v).unwrap())
}

#[derive(Clone)]
struct CfMockEntry {
    mod_id: u64,
    file_id: u64,
    class_id: u64,
    allow_distribution: bool,
    file_name: String,
    payload: Vec<u8>,
    sha1_override: Option<String>,
    length_override: Option<u64>,
    bad_download_url: Option<String>,
    mismatched_ids: bool,
}

impl CfMockEntry {
    fn new(mod_id: u64, file_id: u64, class_id: u32, file_name: &str, payload: Vec<u8>) -> Self {
        Self {
            mod_id,
            file_id,
            class_id: class_id as u64,
            allow_distribution: true,
            file_name: file_name.into(),
            payload,
            sha1_override: None,
            length_override: None,
            bad_download_url: None,
            mismatched_ids: false,
        }
    }

    fn file_json(&self) -> Value {
        let (id, mod_id) = if self.mismatched_ids {
            (self.file_id + 1, self.mod_id + 1)
        } else {
            (self.file_id, self.mod_id)
        };
        serde_json::json!({
            "id": id,
            "gameId": CURSEFORGE_GAME_ID,
            "modId": mod_id,
            "displayName": self.file_name,
            "fileName": self.file_name,
            "fileLength": self.length_override.unwrap_or(self.payload.len() as u64),
            "hashes": [{"algo": 1, "value": self.sha1_override.clone().unwrap_or_else(|| sha1_bytes(&self.payload))}],
            "releaseType": 1,
            "fileDate": "2026-01-01T00:00:00Z"
        })
    }
}

// ---- 基础策略与配置 ----

#[test]
fn cf_key_placeholder_and_search_params() {
    let root = temp_root("cfkey");
    let (_, _, _, provider) = make_provider(&root);
    assert!(!provider.cf_key_status().configured);
    assert!(provider.cf_search(&SearchQuery::default()).is_err());
    assert!(provider.cf_get_files(123, None).is_err());
    assert!(provider.cf_get_file(123, 456).is_err());
    assert!(provider.cf_download_url(123, 456).is_err());
    assert!(provider.set_cf_key(PLACEHOLDER_CF_KEY).is_err());
    assert!(provider.set_cf_key("YOUR_CUSTOM_PLACEHOLDER_KEY").is_err());
    assert!(provider.set_cf_key("abcdefgh12345678").is_ok());
    assert!(provider.cf_key_status().configured);
    let params = build_cf_search_params(&SearchQuery {
        source: "curseforge".into(),
        text: "JEI".into(),
        class_id: Some(6),
        game_version: Some("1.20.1".into()),
        loader: Some("fabric".into()),
        sort: Some("updated".into()),
        page: 2,
        page_size: 99,
    });
    assert!(params.contains("gameId=432"));
    assert!(params.contains("pageNumber=2"));
    assert!(params.contains("pageSize=50"));
    assert!(params.contains("sortField=3"));
    assert!(params.contains("searchFilter=JEI"));
    assert!(params.contains("classId=6"));
    assert!(params.contains("gameVersion=1.20.1"));
    assert!(params.contains("modLoaderType=4"));
    assert_eq!(cf_loader_type("forge"), Some(1));
    assert_eq!(cf_loader_type("FABRIC"), Some(4));
    assert_eq!(cf_loader_type("neoforge"), Some(6));
    assert_eq!(cf_loader_type("quilt"), None);
    let facets = build_modrinth_facets(&SearchQuery {
        class_id: Some(4471),
        game_version: Some("1.20.1".into()),
        loader: Some("fabric".into()),
        ..Default::default()
    });
    assert_eq!(facets[0], vec!["project_type:modpack"]);
    assert_eq!(facets[1], vec!["versions:1.20.1"]);
    assert_eq!(facets[2], vec!["categories:fabric"]);
    assert!(check_api_url("https://api.curseforge.com:443/v1/mods/search", CF_API_HOST).is_ok());
    assert!(check_api_url("http://api.curseforge.com/v1/mods/search", CF_API_HOST).is_err());
    assert!(check_api_url("https://api.curseforge.com.evil.com/v1", CF_API_HOST).is_err());
    assert!(validate_cf_download_url("https://media.forgecdn.net/files/1/2/a.jar").is_ok());
    assert!(validate_cf_download_url("https://edge.forgecdn.net/files/1/2/a.jar").is_ok());
    assert!(validate_cf_download_url("https://evil.example/a.jar").is_err());
    assert!(validate_cf_download_url("http://media.forgecdn.net/a.jar").is_err());
    assert!(validate_cf_download_url("http://127.0.0.1:8080/a.jar").is_err());
    assert!(validate_cf_download_url("https://media.forgecdn.net.evil.com/a.jar").is_err());
    // 生产策略禁止环回与非官方域
    for bad in [
        "http://127.0.0.1:8080/a.jar",
        "https://127.0.0.1:443/a.jar",
        "https://localhost/a.jar",
        "https://evil.example/a.jar",
        "http://cdn.modrinth.com/a.jar",
    ] {
        assert!(
            download_policy_for(&UrlParts::parse(bad).unwrap()).is_err(),
            "production policy must reject {bad}"
        );
    }
    assert!(download_policy_for(&UrlParts::parse("https://cdn.modrinth.com/a.jar").unwrap()).is_ok());
    assert!(download_policy_for(&UrlParts::parse("https://media.forgecdn.net/a.jar").unwrap()).is_ok());
    assert!(download_policy_for(&UrlParts::parse("https://github.com/a/b").unwrap()).is_ok());
    assert!(provider.clear_cf_key().is_ok());
    assert!(!provider.cf_key_status().configured);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn local_mods_list_toggle_delete_and_path_safety() {
    let root = temp_root("local");
    let (store, _, _, provider) = make_provider(&root);
    let inst = store.create_instance(InstanceCreate {
        name: "Local".into(),
        version_id: "1.20.1".into(),
        ..Default::default()
    }).unwrap();
    let mods = provider.resolve_mods_dir(&store, &inst.id).unwrap();
    std::fs::write(mods.join("alpha.jar"), b"A").unwrap();
    std::fs::write(mods.join("beta.jar.disabled"), b"B").unwrap();
    std::fs::write(mods.join("notes.txt"), b"ignore").unwrap();

    let list = provider.list_mods(&store, &inst.id).unwrap();
    assert_eq!(list.len(), 2);
    assert!(list[0].enabled);
    assert!(!list[1].enabled);
    assert_eq!(list[0].sha1.as_deref(), Some(sha1_bytes(b"A").as_str()));

    provider.toggle_mod(&store, &inst.id, "alpha.jar", false).unwrap();
    assert!(!mods.join("alpha.jar").exists());
    assert!(mods.join("alpha.jar.disabled").exists());
    provider.toggle_mod(&store, &inst.id, "alpha.jar.disabled", true).unwrap();
    assert!(mods.join("alpha.jar").exists());
    provider.delete_mod(&store, &inst.id, "alpha.jar").unwrap();
    assert_eq!(provider.list_mods(&store, &inst.id).unwrap().len(), 1);

    for bad in ["../evil.jar", "sub/a.jar", "/etc/passwd.jar", "a.txt", "..\\x.jar"] {
        assert!(provider.delete_mod(&store, &inst.id, bad).is_err(), "should reject {bad}");
        assert!(provider.toggle_mod(&store, &inst.id, bad, false).is_err());
    }
    std::fs::write(mods.join("gamma.jar"), b"G").unwrap();
    std::fs::write(mods.join("gamma.jar.disabled"), b"D").unwrap();
    assert!(provider.toggle_mod(&store, &inst.id, "gamma.jar", false).is_err());

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(mods.join("beta.jar.disabled"), mods.join("link.jar")).unwrap();
        assert!(provider.delete_mod(&store, &inst.id, "link.jar").is_err());
        assert!(mods.join("beta.jar.disabled").exists());
    }
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn download_verified_sha1_size_cancel_and_host_policy() {
    let payload = b"modrinth-test-bytes-0123456789".to_vec();
    let server = simple_server(payload.clone(), false);
    let root = temp_root("download");
    let (_, tasks, http, provider) = make_provider(&root);
    let url = format!("http://127.0.0.1:{}/file.jar", server.port);
    let sha1 = sha1_bytes(&payload);
    let cancel = AtomicBool::new(false);
    let dest = root.join("cache/downloads/file.jar");
    let outcome: DownloadOutcome = download_verified_for_test(
        &http, &url, &dest, &root.join("cache/downloads"), &sha1, payload.len() as u64, &cancel, |_, _| {},
    ).unwrap();
    assert_eq!(outcome.bytes, payload.len() as u64);
    assert_eq!(std::fs::read(&dest).unwrap(), payload);
    assert!(test_download_policy_for(&UrlParts::parse(&url).unwrap()).is_ok());
    assert!(download_policy_for(&UrlParts::parse(&url).unwrap()).is_err());

    let info = provider.download_file_for_test(
        &root_provider_store(&root), &url, "task.jar", Some(&sha1), Some(payload.len() as u64), None,
    ).unwrap();
    let done = wait_task(&tasks, &info.id);
    assert_eq!(done.status, TaskStatus::Done);
    assert!(root.join("cache/downloads/task.jar").exists());

    // 生产 download_file 拒绝环回
    assert!(provider.download_file(
        &root_provider_store(&root), &url, "prod.jar", Some(&sha1), Some(payload.len() as u64), None,
    ).is_err());

    let bad = provider.download_file_for_test(
        &root_provider_store(&root), &url, "bad.jar", Some(&"0".repeat(40)), Some(payload.len() as u64), None,
    ).unwrap();
    assert_eq!(wait_task(&tasks, &bad.id).status, TaskStatus::Error);
    assert!(!root.join("cache/downloads/bad.jar").exists());

    let pre_cancel = AtomicBool::new(true);
    assert!(matches!(
        download_verified_for_test(&http, &url, &root.join("cache/downloads/c.jar"), &root, &sha1, payload.len() as u64, &pre_cancel, |_, _| {}),
        Err(CoreError::Cancelled)
    ));
    server.join();
    std::fs::remove_dir_all(&root).unwrap();
}

// ---- CF 官方双 ID 端点 fixture / 信封 / ID 一致性 / 作者拒绝 ----

#[test]
fn cf_official_endpoints_envelope_ids_and_author_denial() {
    let root = temp_root("cfapi");
    let (_, _, http, _) = make_provider(&root);
    let key = "TESTKEY12345678";
    let payload = b"official-file-bytes".to_vec();
    let mut entry = CfMockEntry::new(238222, 456789, CF_CLASS_MODS, "Jei-1.20.1.jar", payload.clone());
    let server = cf_import_server(vec![entry.clone()], None);
    let transport = CfApiTransport::test_loopback(server.port);

    let file = cf_get_file_with(&http, key, &transport, 238222, 456789).unwrap();
    assert_eq!(file.id, 456789);
    assert_eq!(file.mod_id, 238222);
    assert_eq!(file.file_name, "Jei-1.20.1.jar");
    assert_eq!(file.file_length, payload.len() as u64);
    assert_eq!(file.sha1.as_deref(), Some(sha1_bytes(&payload).as_str()));
    assert_eq!(file.download_url, None, "绝不暴露缓存/猜测下载地址");

    let url = cf_download_url_with(&http, key, &transport, 238222, 456789).unwrap();
    assert!(url.starts_with(&format!("http://127.0.0.1:{}/cdn/", server.port)));

    let mod_info = cf_get_mod_with(&http, key, &transport, 238222).unwrap();
    assert_eq!(mod_info.get("classId").and_then(Value::as_u64), Some(CF_CLASS_MODS as u64));

    let reqs = server.wait_requests(3);
    assert_eq!(
        reqs.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(),
        vec![
            "/v1/mods/238222/files/456789",
            "/v1/mods/238222/files/456789/download-url",
            "/v1/mods/238222",
        ],
        "必须使用官方双 ID 端点"
    );
    assert!(reqs.iter().all(|r| r.method == "GET"));
    assert!(reqs.iter().all(|r| r.header("x-api-key") == Some(key)));
    server.join();

    // 信封缺 data / data 非对象 / IDs 不一致 / 旧单 ID 路径 404
    let bad_env = MockServer::start(Arc::new(|req, _| {
        if req.path == "/v1/mods/10/files/20" {
            return (200, b"{\"error\":\"no envelope\"}".to_vec());
        }
        if req.path == "/v1/mods/11/files/21" {
            return (200, b"{\"data\":\"not-an-object\"}".to_vec());
        }
        if req.path == "/v1/mods/12/files/22" {
            return (200, serde_json::to_vec(&serde_json::json!({
                "data": { "id": 99, "modId": 12, "fileName": "x.jar", "fileLength": 1, "hashes": [] }
            })).unwrap());
        }
        if req.path == "/v1/mods/13/files/23/download-url" {
            return (200, serde_json::to_vec(&serde_json::json!({"data": 123})).unwrap());
        }
        if req.path == "/v1/mods/14/files/24/download-url" {
            return (200, serde_json::to_vec(&serde_json::json!({"data": "https://evil.example/x.jar"})).unwrap());
        }
        if req.path == "/v1/mods/15" {
            return (200, serde_json::to_vec(&serde_json::json!({"data": {"id": 999}})).unwrap());
        }
        (404, b"not found".to_vec())
    }));
    let t = CfApiTransport::test_loopback(bad_env.port);
    assert!(cf_get_file_with(&http, key, &t, 10, 20).is_err());
    assert!(cf_get_file_with(&http, key, &t, 11, 21).is_err());
    assert!(cf_get_file_with(&http, key, &t, 12, 22).is_err());
    assert!(cf_get_download_url_expect_err(&http, key, &t, 13, 23).contains("data 字符串"));
    assert!(cf_get_download_url_expect_err(&http, key, &t, 14, 24).contains("evil.example"));
    assert!(validate_cf_download_url("http://127.0.0.1:9/cdn/x.jar").is_err());
    assert!(cf_get_mod_with(&http, key, &t, 15).unwrap_err().to_string().contains("ID 不一致"));
    let reqs = bad_env.wait_requests(6);
    assert!(reqs.iter().all(|r| !r.path.starts_with("/v1/mods/files/")));
    bad_env.join();

    // 作者拒绝 403 明确报错，不猜测 CDN
    entry.allow_distribution = false;
    let denied = cf_import_server(vec![entry], None);
    let dt = CfApiTransport::test_loopback(denied.port);
    let err = cf_download_url_with(&http, key, &dt, 238222, 456789).unwrap_err().to_string();
    assert!(err.contains("403") && err.contains("author denied"), "unexpected error: {err}");
    let reqs = denied.wait_requests(1);
    assert_eq!(reqs[0].path, "/v1/mods/238222/files/456789/download-url");
    assert!(reqs.iter().all(|r| !r.path.contains("/cdn/")));
    denied.join();

    // 响应 IDs 不一致（与请求 modId/fileId 不一致）拒绝
    let mut mismatch = CfMockEntry::new(238222, 456789, CF_CLASS_MODS, "a.jar", b"x".to_vec());
    mismatch.mismatched_ids = true;
    let ms = cf_import_server(vec![mismatch], None);
    let mt = CfApiTransport::test_loopback(ms.port);
    let err = cf_get_file_with(&http, key, &mt, 238222, 456789).unwrap_err().to_string();
    assert!(err.contains("IDs 不一致"), "unexpected error: {err}");
    ms.join();
    std::fs::remove_dir_all(&root).unwrap();
}

fn cf_get_download_url_expect_err(
    http: &HttpClient,
    key: &str,
    t: &CfApiTransport,
    mod_id: u64,
    file_id: u64,
) -> String {
    cf_download_url_with(http, key, t, mod_id, file_id)
        .unwrap_err()
        .to_string()
}

#[test]
fn cf_get_files_pagination_uses_index_and_total_count() {
    let root = temp_root("cffiles");
    let (_, _, http, _) = make_provider(&root);
    let key = "TESTKEY12345678";
    let server = MockServer::start(Arc::new(move |req, _| {
        assert_eq!(req.header("x-api-key"), Some(key));
        let (path, qs) = req.path.split_once('?').expect("missing query");
        assert_eq!(path, "/v1/mods/238222/files");
        let params: std::collections::HashMap<String, String> = qs
            .split('&')
            .filter_map(|seg| seg.split_once('='))
            .map(|(k, v)| (k.to_owned(), percent_decode_simple(v)))
            .collect();
        assert_eq!(params.get("pageSize").map(String::as_str), Some("50"));
        assert_eq!(params.get("gameVersion").map(String::as_str), Some("1.20.1"));
        assert!(!params.contains_key("pageNumber"), "official endpoint uses index");
        let index: u64 = params["index"].parse().unwrap();
        let total = 120u64;
        let count = (total - index).min(50);
        let data: Vec<Value> = (index..index + count)
            .map(|i| serde_json::json!({
                "id": 1000 + i,
                "modId": 238222,
                "fileName": format!("file-{i}.jar"),
                "displayName": format!("File {i}"),
                "fileLength": 16,
                "fileDate": "2026-01-01T00:00:00Z",
                "releaseType": 1,
                "gameVersions": ["1.20.1"],
                "loaders": ["Fabric"],
                "hashes": [{"algo": 1, "value": sha1_bytes(b"payload")}]
            }))
            .collect();
        json_response(&serde_json::json!({
            "data": data,
            "pagination": {
                "index": index,
                "pageSize": 50,
                "resultCount": count,
                "totalCount": total
            }
        }))
    }));
    let transport = CfApiTransport::test_loopback(server.port);
    let files = cf_get_files_with(&http, key, &transport, 238222, Some("1.20.1")).unwrap();
    assert_eq!(files.len(), 120);
    assert_eq!(files[0].id, 1000);
    assert_eq!(files[119].id, 1119);
    assert_eq!(files[0].mod_id, 238222);
    assert_eq!(files[0].sha1.as_deref(), Some(sha1_bytes(b"payload").as_str()));
    assert_eq!(files[0].loaders, vec!["fabric".to_owned()]);
    assert_eq!(files[0].game_versions, vec!["1.20.1".to_owned()]);
    assert_eq!(files[0].download_url, None);
    let reqs = server.requests();
    let indices: Vec<&str> = reqs.iter().map(|r| r.path.split_once("index=").unwrap().1.split('&').next().unwrap()).collect();
    assert_eq!(indices, vec!["0", "50", "100"], "must page by zero-based index");
    server.join();
    std::fs::remove_dir_all(&root).unwrap();
}

fn cf_zip_manifest(files: &[serde_json::Value]) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "manifestType": "minecraftModpack",
        "manifestVersion": 1,
        "name": "CF Test Pack",
        "version": "1.0.0",
        "overrides": "overrides",
        "minecraft": {
            "version": "1.20.1",
            "modLoaders": [{"id": "fabric-loader-0.15.0", "primary": true}]
        },
        "files": files
    })).unwrap()
}

/// 构造 mock CF 服务器；download-url 使用其自身Loopback端口（先建 listener 得到 port 再启动 responder）。
fn cf_import_server(entries: Vec<CfMockEntry>, cdn_gate: Option<Arc<AtomicBool>>) -> MockServer {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let s = stop.clone();
    let r = requests.clone();
    let handle = std::thread::spawn(move || {
        let responder = move |req: &MockRequest, stop: &AtomicBool| -> (u16, Vec<u8>) {
            let path = &req.path;
            if let Some(rest) = path.strip_prefix("/cdn/") {
                assert!(req.header("x-api-key").is_none(), "CDN 请求不得携带 x-api-key");
                let name = percent_decode_simple(rest);
                if let Some(gate) = &cdn_gate {
                    let start = Instant::now();
                    while !gate.load(Ordering::Relaxed)
                        && !stop.load(Ordering::Relaxed)
                        && start.elapsed() < Duration::from_secs(2)
                    {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                if let Some(entry) = entries.iter().find(|e| e.file_name == name) {
                    return (200, entry.payload.clone());
                }
                return (404, b"not found".to_vec());
            }
            if req.header("x-api-key").is_none() {
                return (403, b"missing api key".to_vec());
            }
            if let Some(rest) = path.strip_prefix("/v1/mods/") {
                for e in &entries {
                    if rest == format!("{}", e.mod_id) {
                        return json_response(&serde_json::json!({
                            "data": {
                                "id": e.mod_id,
                                "gameId": CURSEFORGE_GAME_ID,
                                "classId": e.class_id,
                                "allowModDistribution": e.allow_distribution
                            }
                        }));
                    }
                    let file_path = format!("{}/files/{}", e.mod_id, e.file_id);
                    if rest == file_path {
                        return json_response(&serde_json::json!({"data": e.file_json()}));
                    }
                    let url_path = format!("{file_path}/download-url");
                    if rest == url_path {
                        if !e.allow_distribution {
                            return (403, b"author denied".to_vec());
                        }
                        let data = e.bad_download_url.clone().unwrap_or_else(|| {
                            format!("http://127.0.0.1:{port}/cdn/{}", url_path_encode(&e.file_name))
                        });
                        return json_response(&serde_json::json!({"data": data}));
                    }
                }
            }
            (404, b"unexpected endpoint".to_vec())
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        while !s.load(Ordering::Relaxed) && Instant::now() < deadline {
            let (mut stream, _) = match listener.accept() {
                Ok(v) => v,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(_) => break,
            };
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
            let Some(req) = read_request(&mut stream) else { continue };
            r.lock().unwrap().push(req.clone());
            let (status, body) = responder(&req, &s);
            let head = format!(
                "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            if stream.write_all(head.as_bytes()).is_err() || stream.write_all(&body).is_err() {
                continue;
            }
            let _ = stream.flush();
        }
    });
    MockServer {
        port,
        stop,
        requests,
        handle: Mutex::new(Some(handle)),
    }
}

#[test]
fn cf_zip_inspect_and_override_import_security() {
    let root = temp_root("cfzip");
    let manifest = cf_zip_manifest(&[
        serde_json::json!({"projectID": 10, "fileID": 20, "required": true}),
        serde_json::json!({"projectID": 11, "fileID": 21, "required": false}),
    ]);
    let bytes = zip_bytes(&[
        ("manifest.json", &manifest),
        ("overrides/mods/a.jar", b"A"),
        ("overrides/config/x.cfg", b"X"),
        ("server-overrides/server.properties", b"S"),
    ]);
    let zip_path = root.join("pack.zip");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(&zip_path, &bytes).unwrap();
    let inspection = cf_zip::inspect_cf_zip(&zip_path).unwrap();
    assert_eq!(inspection.manifest.name, "CF Test Pack");
    assert_eq!(inspection.loader.loader, LoaderType::Fabric);
    assert_eq!(inspection.loader.version, "0.15.0");
    assert_eq!(inspection.manifest.files.len(), 2);
    assert_eq!(inspection.manifest.files[0].project_id, 10);
    assert_eq!(inspection.manifest.files[0].file_id, 20);
    assert_eq!(inspection.overrides_prefix, "overrides");
    assert_eq!(inspection.override_files.len(), 2);
    let game = root.join("game");
    std::fs::create_dir_all(&game).unwrap();
    let count = cf_zip::import_overrides(&zip_path, &game, &inspection, None).unwrap();
    assert_eq!(count, 2);
    assert_eq!(std::fs::read(game.join("mods/a.jar")).unwrap(), b"A");
    assert!(!game.join("server.properties").exists());
    // 不覆盖已有文件
    assert!(cf_zip::import_overrides(&zip_path, &game, &inspection, None).is_err());
    assert_eq!(std::fs::read(game.join("mods/a.jar")).unwrap(), b"A");

    let bad = zip_bytes(&[
        ("manifest.json", &manifest),
        ("overrides/../evil.jar", b"E"),
    ]);
    std::fs::write(&zip_path, &bad).unwrap();
    assert!(cf_zip::inspect_cf_zip(&zip_path).is_err());
    let dup = zip_bytes(&[
        ("manifest.json", &manifest),
        ("overrides/a.txt", b"1"),
        ("overrides/A.TXT", b"2"),
    ]);
    std::fs::write(&zip_path, &dup).unwrap();
    assert!(cf_zip::inspect_cf_zip(&zip_path).is_err());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn cf_zip_import_staging_real_filename_type_routing_and_metadata() {
    let root = temp_root("cfimport");
    let (store, tasks, _, provider) = make_provider(&root);
    provider.set_cf_key("TESTKEY12345678").unwrap();
    let mod_bytes = b"real-mod-content".to_vec();
    let rp_bytes = b"resource-pack-content".to_vec();
    let shader_bytes = b"shader-pack-content".to_vec();
    let entries = vec![
        CfMockEntry::new(10, 20, CF_CLASS_MODS, "JEI-1.20.1-fabric.jar", mod_bytes.clone()),
        CfMockEntry::new(30, 40, CF_CLASS_RESOURCE_PACKS, "Fancy RP.zip", rp_bytes.clone()),
        CfMockEntry::new(50, 60, CF_CLASS_SHADERS, "Iris Shaders.zip", shader_bytes.clone()),
    ];
    let server = cf_import_server(entries.clone(), None);

    let manifest = cf_zip_manifest(&[
        serde_json::json!({"projectID": 10, "fileID": 20, "required": true}),
        serde_json::json!({"projectID": 30, "fileID": 40, "required": true}),
        serde_json::json!({"projectID": 50, "fileID": 60, "required": true}),
        serde_json::json!({"projectID": 99, "fileID": 99, "required": false}),
    ]);
    let zip_path = root.join("pack.zip");
    std::fs::write(&zip_path, zip_bytes(&[
        ("manifest.json", &manifest),
        ("overrides/config/pack.cfg", b"CFG"),
    ])).unwrap();

    let task = provider
        .import_cf_zip_with(zip_path, Some("Imported CF Pack".into()), CfImportEndpoints::test_loopback(server.port))
        .unwrap();
    let result = wait_task(&tasks, &task.id);
    assert_eq!(result.status, TaskStatus::Done, "err={:?}", result.error);

    let instances = store.list_instances().unwrap();
    assert_eq!(instances.len(), 1);
    let game = store.paths().instance_dir(&instances[0].id).unwrap().join("game");
    assert_eq!(std::fs::read(game.join("config/pack.cfg")).unwrap(), b"CFG");
    // 真实 API fileName，不合成 project-X-file-Y.jar
    assert_eq!(std::fs::read(game.join("mods/JEI-1.20.1-fabric.jar")).unwrap(), mod_bytes);
    assert_eq!(std::fs::read(game.join("resourcepacks/Fancy RP.zip")).unwrap(), rp_bytes);
    assert_eq!(std::fs::read(game.join("shaderpacks/Iris Shaders.zip")).unwrap(), shader_bytes);
    assert!(!game.join("mods/project-10-file-20.jar").exists());

    let meta = instances[0].modpack.as_ref().unwrap();
    assert_eq!(meta.source.as_deref(), Some("curseforge"));
    assert_eq!(meta.name, "CF Test Pack");
    assert_eq!(meta.required_files.len(), 3);

    let reqs = server.wait_requests(12);
    for e in &entries {
        assert!(reqs.iter().any(|r| r.path == format!("/v1/mods/{}/files/{}", e.mod_id, e.file_id)));
        assert!(reqs.iter().any(|r| r.path == format!("/v1/mods/{}/files/{}/download-url", e.mod_id, e.file_id)));
        assert!(reqs.iter().any(|r| r.path == format!("/v1/mods/{}", e.mod_id)));
    }
    assert!(reqs.iter().filter(|r| r.path.starts_with("/cdn/")).all(|r| r.header("x-api-key").is_none()));
    assert!(reqs.iter().filter(|r| r.path.starts_with("/v1/")).all(|r| r.header("x-api-key") == Some("TESTKEY12345678")));
    server.join();
    assert!(!root.join("temp").read_dir().unwrap().any(|_| true), "staging 未清理");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn cf_zip_import_empty_required_no_key_saves_metadata() {
    let root = temp_root("cfempty");
    let (store, tasks, _, provider) = make_provider(&root);
    assert!(!provider.cf_key_status().configured);
    let server = cf_import_server(vec![], None);
    let zip_path = root.join("pack.zip");
    std::fs::write(&zip_path, zip_bytes(&[
        ("manifest.json", &cf_zip_manifest(&[
            serde_json::json!({"projectID": 10, "fileID": 20, "required": false}),
        ])),
        ("overrides/config/empty.cfg", b"E"),
    ])).unwrap();
    let task = provider
        .import_cf_zip_with(zip_path, Some("Offline CF".into()), CfImportEndpoints::test_loopback(server.port))
        .unwrap();
    let result = wait_task(&tasks, &task.id);
    assert_eq!(result.status, TaskStatus::Done, "err={:?}", result.error);
    assert!(server.requests().is_empty(), "空必需列表不应请求 key 或联网");
    let instances = store.list_instances().unwrap();
    assert_eq!(instances.len(), 1);
    let game = store.paths().instance_dir(&instances[0].id).unwrap().join("game");
    assert_eq!(std::fs::read(game.join("config/empty.cfg")).unwrap(), b"E");
    assert_eq!(instances[0].modpack.as_ref().unwrap().required_files.len(), 0);
    server.join();
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn cf_zip_import_rejects_unsafe_names_types_hash_and_overwrite() {
    let root = temp_root("cfbad");
    let (store, tasks, _, provider) = make_provider(&root);
    provider.set_cf_key("TESTKEY12345678").unwrap();
    // 用户已有实例与数据，导入失败不得影响
    let user_inst = store.create_instance(InstanceCreate {
        name: "User Data".into(),
        version_id: "1.20.1".into(),
        ..Default::default()
    }).unwrap();
    let user_game = store.paths().instance_dir(&user_inst.id).unwrap().join("game");
    std::fs::create_dir_all(&user_game).unwrap();
    std::fs::write(user_game.join("keep.txt"), b"user").unwrap();

    let run_case = |case: &str, entry: CfMockEntry, override_files: &[(&str, &[u8])], expect: &str| {
        let server = cf_import_server(vec![entry.clone()], None);
        let zip_path = root.join(format!("{case}.zip"));
        let mut owned: Vec<(&str, Vec<u8>)> = vec![(
            "manifest.json",
            cf_zip_manifest(&[serde_json::json!({
                "projectID": entry.mod_id,
                "fileID": entry.file_id,
                "required": true
            })]),
        )];
        owned.extend(override_files.iter().map(|(p, b)| (*p, b.to_vec())));
        let files: Vec<(&str, &[u8])> = owned.iter().map(|(p, b)| (*p, b.as_slice())).collect();
        std::fs::write(&zip_path, zip_bytes(&files)).unwrap();
        let task = provider
            .import_cf_zip_with(zip_path, Some(format!("Bad {case}")), CfImportEndpoints::test_loopback(server.port))
            .unwrap();
        let result = wait_task(&tasks, &task.id);
        assert_eq!(result.status, TaskStatus::Error, "case {case}: expected Error, got {:?}", result.status);
        let err = result.error.unwrap_or_default();
        assert!(err.contains(expect), "case {case}: unexpected error: {err}");
        server.join();
        assert_eq!(store.list_instances().unwrap().len(), 1, "case {case}: 残留了失败实例");
        assert_eq!(std::fs::read(user_game.join("keep.txt")).unwrap(), b"user");
        assert!(!root.join("temp").read_dir().unwrap().any(|_| true), "case {case}: staging 残留");
    };

    // 非单层/危险 fileName
    for (tag, name) in [
        ("traversal", "../evil.jar"),
        ("subdir", "sub/a.jar"),
        ("backslash", "a\\b.jar"),
        ("reserved", "CON.jar"),
    ] {
        run_case(tag, CfMockEntry::new(10, 20, CF_CLASS_MODS, name, b"X".to_vec()), &[], "fileName");
    }
    // 未知分类 / 分类与扩展名不匹配（仅匹配 ASCII 标记，避免共享任务错误脱敏破坏 UTF-8）
    run_case("unknown-class", CfMockEntry::new(10, 20, 4471, "pack.jar", b"X".to_vec()), &[], "classId=4471");
    run_case("class-ext", CfMockEntry::new(10, 20, CF_CLASS_MODS, "rp.zip", b"X".to_vec()), &[], "extension mismatch");
    // 缺少 classId
    {
        let server = MockServer::start(Arc::new(|req, _| {
            if req.path == "/v1/mods/10" {
                return json_response(&serde_json::json!({"data": {"id": 10}}));
            }
            if req.path == "/v1/mods/10/files/20" {
                return json_response(&serde_json::json!({"data": {
                    "id": 20, "modId": 10, "gameId": 432, "fileName": "A.jar",
                    "fileLength": 3, "hashes": [{"algo": 1, "value": sha1_bytes(b"abc")}]
                }}));
            }
            (404, b"nf".to_vec())
        }));
        let zip_path = root.join("no-class.zip");
        std::fs::write(&zip_path, zip_bytes(&[("manifest.json", &cf_zip_manifest(&[
            serde_json::json!({"projectID": 10, "fileID": 20, "required": true}),
        ]))])).unwrap();
        let task = provider.import_cf_zip_with(zip_path, Some("No Class".into()), CfImportEndpoints::test_loopback(server.port)).unwrap();
        let res = wait_task(&tasks, &task.id);
        assert_eq!(res.status, TaskStatus::Error);
        let err = res.error.unwrap_or_default();
        assert!(err.contains("classId"), "unexpected error: {err}");
        server.join();
        assert_eq!(store.list_instances().unwrap().len(), 1);
    }
    // SHA-1 错误 / 大小错误
    let mut bad_hash = CfMockEntry::new(10, 20, CF_CLASS_MODS, "A.jar", b"payload".to_vec());
    bad_hash.sha1_override = Some("0".repeat(40));
    run_case("bad-sha1", bad_hash, &[], &"0".repeat(40));
    let mut bad_size = CfMockEntry::new(10, 20, CF_CLASS_MODS, "B.jar", b"payload".to_vec());
    bad_size.length_override = Some(999);
    run_case("bad-size", bad_size, &[], "999");
    // 作者拒绝 403
    let mut denied = CfMockEntry::new(10, 20, CF_CLASS_MODS, "C.jar", b"payload".to_vec());
    denied.allow_distribution = false;
    run_case("author-denied", denied, &[], "author denied");
    // 非法 CDN（生产校验拒绝未知主机）
    let mut bad_cdn = CfMockEntry::new(10, 20, CF_CLASS_MODS, "D.jar", b"payload".to_vec());
    bad_cdn.bad_download_url = Some("https://evil.example/D.jar".into());
    run_case("bad-cdn", bad_cdn, &[], "evil.example");
    // overrides 已有同名文件，禁止覆盖
    run_case(
        "overwrite",
        CfMockEntry::new(10, 20, CF_CLASS_MODS, "Same.jar", b"payload".to_vec()),
        &[("overrides/mods/Same.jar", b"existing")],
        "refusing to overwrite",
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn cf_zip_import_cancel_rollback_preserves_user_data() {
    let root = temp_root("cfcancel");
    let (store, tasks, _, provider) = make_provider(&root);
    provider.set_cf_key("TESTKEY12345678").unwrap();
    let user_inst = store.create_instance(InstanceCreate {
        name: "Keep Me".into(),
        version_id: "1.20.1".into(),
        ..Default::default()
    }).unwrap();
    let user_game = store.paths().instance_dir(&user_inst.id).unwrap().join("game");
    std::fs::create_dir_all(&user_game).unwrap();
    std::fs::write(user_game.join("user.jar"), b"KEEP").unwrap();

    let gate = Arc::new(AtomicBool::new(false));
    let server = cf_import_server(
        vec![CfMockEntry::new(10, 20, CF_CLASS_MODS, "CancelMe.jar", b"payload".to_vec())],
        Some(gate.clone()),
    );
    let zip_path = root.join("cancel.zip");
    std::fs::write(&zip_path, zip_bytes(&[
        ("manifest.json", &cf_zip_manifest(&[
            serde_json::json!({"projectID": 10, "fileID": 20, "required": true}),
        ])),
        ("overrides/config/a.cfg", b"A"),
    ])).unwrap();
    let task = provider
        .import_cf_zip_with(zip_path, Some("Cancel CF".into()), CfImportEndpoints::test_loopback(server.port))
        .unwrap();
    let reqs = server.wait_requests(4); // mod, file, download-url, cdn
    assert!(reqs.iter().any(|r| r.path.starts_with("/cdn/")));
    assert!(tasks.cancel(&task.id));
    gate.store(true, Ordering::Relaxed);
    let result = wait_task(&tasks, &task.id);
    assert_eq!(result.status, TaskStatus::Cancelled);
    server.join();
    assert_eq!(store.list_instances().unwrap().len(), 1);
    assert_eq!(std::fs::read(user_game.join("user.jar")).unwrap(), b"KEEP");
    assert!(!root.join("temp").read_dir().unwrap().any(|_| true), "staging 残留");
    std::fs::remove_dir_all(&root).unwrap();
}

// ---- mrpack ----

fn mrpack_index(loader: &str, extra_deps: &[(&str, &str)], files: &[serde_json::Value]) -> Vec<u8> {
    let mut deps = serde_json::Map::new();
    deps.insert("minecraft".into(), serde_json::json!("1.20.1"));
    if !loader.is_empty() {
        deps.insert(loader.into(), serde_json::json!("1.0.0"));
    }
    for (k, v) in extra_deps {
        deps.insert((*k).into(), serde_json::json!(v));
    }
    serde_json::to_vec(&serde_json::json!({
        "formatVersion": 1,
        "game": "minecraft",
        "versionId": "1.0.0",
        "name": "Mrpack Test",
        "summary": "offline fixture",
        "files": files,
        "dependencies": deps
    })).unwrap()
}

fn mrpack_file(path: &str, env_client: &str, optional: bool, size: u64, downloads: &[String]) -> serde_json::Value {
    let data = vec![b'x'; size as usize];
    serde_json::json!({
        "path": path,
        "hashes": {
            "sha1": sha1_bytes(&data),
            "sha512": digest_bytes(HashAlgorithm::Sha512, &data)
        },
        "fileSize": size,
        "env": { "client": env_client, "server": "required" },
        "optional": optional,
        "downloads": downloads
    })
}

#[test]
fn mrpack_inspect_loader_layers_and_rejections() {
    let root = temp_root("mrpack");
    std::fs::create_dir_all(&root).unwrap();
    let official = vec!["https://cdn.modrinth.com/data/x/versions/1/f.jar".into()];
    let index = mrpack_index("fabric-loader", &[], &[
        mrpack_file("mods/required.jar", "required", false, 3, &official),
        mrpack_file("mods/optional.jar", "optional", false, 4, &official),
        mrpack_file("mods/server.jar", "unsupported", false, 5, &official),
    ]);
    let bytes = zip_bytes(&[
        ("modrinth.index.json", &index),
        ("overrides/config/common.cfg", b"C"),
        ("overrides/config/shared.cfg", b"1"),
        ("client-overrides/config/shared.cfg", b"2"),
        ("server-overrides/server.properties", b"S"),
    ]);
    let path = root.join("test.mrpack");
    std::fs::write(&path, &bytes).unwrap();
    let info = mrpack::inspect_mrpack(&path).unwrap();
    assert_eq!(info.loader.loader, LoaderType::Fabric);
    assert_eq!(info.loader.game_version, "1.20.1");
    assert_eq!(info.required_files.len(), 1);
    assert_eq!(info.optional_files.len(), 1);
    assert_eq!(info.skipped_files.len(), 1);
    // common.cfg + client-overrides 覆盖后的 shared.cfg，共 2 个有效条目
    assert_eq!(info.overrides.entries.len(), 2);
    assert!(info.overrides.common && info.overrides.client && info.overrides.server);
    assert_eq!(info.overrides.ignored_server_entries, vec!["server.properties"]);
    let shared = info.overrides.entries.iter().find(|e| e.path == "config/shared.cfg").unwrap();
    assert_eq!(shared.layer, "client-overrides");

    let quilt = mrpack_index("quilt-loader", &[], &[]);
    std::fs::write(&path, zip_bytes(&[("modrinth.index.json", &quilt)])).unwrap();
    assert!(mrpack::inspect_mrpack(&path).is_err());
    let multi = mrpack_index("fabric-loader", &[("forge", "1.0")], &[]);
    std::fs::write(&path, zip_bytes(&[("modrinth.index.json", &multi)])).unwrap();
    assert!(mrpack::inspect_mrpack(&path).is_err());

    let mut bad_url = mrpack_file("mods/a.jar", "required", false, 3, &official);
    bad_url["downloads"] = serde_json::json!(["https://evil.example/a.jar"]);
    let bad_index = mrpack_index("fabric-loader", &[], &[bad_url]);
    std::fs::write(&path, zip_bytes(&[("modrinth.index.json", &bad_index)])).unwrap();
    assert!(mrpack::inspect_mrpack(&path).is_err());

    let vanilla = mrpack_index("", &[], &[]);
    std::fs::write(&path, zip_bytes(&[("modrinth.index.json", &vanilla)])).unwrap();
    assert_eq!(mrpack::inspect_mrpack(&path).unwrap().loader.loader, LoaderType::Vanilla);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn mrpack_token_import_commit_and_cancel_rollback() {
    let root = temp_root("import");
    let (store, tasks, _, provider) = make_provider(&root);
    let payload = vec![b'x'; 4];
    let server = simple_server(payload.clone(), false);
    let url = format!("http://127.0.0.1:{}/f.jar", server.port);
    let index = mrpack_index("fabric-loader", &[], &[
        mrpack_file("mods/optional.jar", "optional", false, payload.len() as u64, &[url]),
    ]);
    let bytes = zip_bytes(&[
        ("modrinth.index.json", &index),
        ("overrides/config/a.cfg", b"A"),
        ("client-overrides/config/b.cfg", b"B"),
        ("server-overrides/server.properties", b"S"),
    ]);
    let path = root.join("pack.mrpack");
    std::fs::write(&path, &bytes).unwrap();

    let detail = provider.pick_mrpack_detail(path.clone()).unwrap();
    assert_eq!(detail.required_count, 0);
    assert_eq!(detail.optional_files.len(), 1);
    assert_eq!(detail.skipped_files.len(), 0);
    assert_eq!(detail.overrides.len(), 2);
    assert_eq!(detail.ignored_server_entries.len(), 1);

    let summary = provider.pick_mrpack(path.clone()).unwrap();
    assert!(summary.required_files.is_empty(), "mrpack 不伪造 CF 数字 ID");
    assert_eq!(summary.required_bytes, 0);
    assert_eq!(summary.optional_files.len(), 1);
    assert!(provider.import_mrpack("/etc/passwd", vec![]).is_err());

    let task = provider
        .import_mrpack(&summary.token, vec!["mods/optional.jar".into()])
        .unwrap();
    let result = wait_task(&tasks, &task.id);
    assert_eq!(result.status, TaskStatus::Done, "err={:?}", result.error);

    let instances = store.list_instances().unwrap();
    assert_eq!(instances.len(), 1);
    let game = store.paths().instance_dir(&instances[0].id).unwrap().join("game");
    assert_eq!(std::fs::read(game.join("config/a.cfg")).unwrap(), b"A");
    assert_eq!(std::fs::read(game.join("config/b.cfg")).unwrap(), b"B");
    assert_eq!(std::fs::read(game.join("mods/optional.jar")).unwrap(), payload);
    assert!(!game.join("server.properties").exists());
    let meta = instances[0].modpack.as_ref().unwrap();
    assert_eq!(meta.source.as_deref(), Some("modrinth"));
    assert!(meta.required_files.is_empty());
    assert_eq!(meta.mrpack.as_ref().unwrap().optional_installed, vec!["mods/optional.jar"]);
    assert_eq!(meta.mrpack.as_ref().unwrap().applied_overrides.len(), 2);

    let summary2 = provider.pick_mrpack(path.clone()).unwrap();
    tasks.cancel(&task.id);
    let cancel_task = provider.import_mrpack(&summary2.token, vec![]).unwrap();
    assert!(tasks.cancel(&cancel_task.id));
    assert_eq!(wait_task(&tasks, &cancel_task.id).status, TaskStatus::Cancelled);
    assert_eq!(store.list_instances().unwrap().len(), 1);
    assert_eq!(std::fs::read(game.join("config/a.cfg")).unwrap(), b"A");
    assert!(provider.import_mrpack(&summary2.token, vec![]).is_err());
    server.join();
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn mrpack_streaming_dual_hash_verification() {
    let payload = b"sha1-and-sha512-verified-bytes".to_vec();
    let server = simple_server(payload.clone(), false);
    let root = temp_root("dualhash");
    let (_, _, http, _) = make_provider(&root);
    let dest = root.join("verified.jar");
    let sha1 = sha1_bytes(&payload);
    let sha512 = digest_bytes(HashAlgorithm::Sha512, &payload);
    let cancel = AtomicBool::new(false);
    download_verified_for_test(
        &http, &format!("http://127.0.0.1:{}/f.jar", server.port), &dest, &root,
        &sha1, payload.len() as u64, &cancel, |_, _| {},
    ).unwrap();
    verify_mrpack_file(&dest, &sha1, &sha512, payload.len() as u64).unwrap();
    assert!(verify_mrpack_file(&dest, &sha1, &"0".repeat(128), payload.len() as u64).is_err());
    assert!(verify_mrpack_file(&dest, &sha1, &sha512, 1).is_err());
    server.join();
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn cf_zip_rejects_exact_raw_duplicate_in_inspect_and_extraction() {
    let root = temp_root("cfdup");
    std::fs::create_dir_all(&root).unwrap();
    let zip_path = root.join("pack.zip");
    let good = zip_bytes(&[
        ("manifest.json", &cf_zip_manifest(&[])),
        ("overrides/aa.txt", b"1"),
        ("overrides/bb.txt", b"2"),
    ]);
    std::fs::write(&zip_path, &good).unwrap();
    let inspection = cf_zip::inspect_cf_zip(&zip_path).unwrap();

    let mut dup = good;
    patch_cd_name(&mut dup, 2, "overrides/aa.txt");
    patch_local_name(&mut dup, 2, "overrides/aa.txt");
    assert_eq!(zip::ZipArchive::new(Cursor::new(&dup)).unwrap().len(), 2);
    std::fs::write(&zip_path, &dup).unwrap();
    let err = cf_zip::inspect_cf_zip(&zip_path).unwrap_err().to_string();
    assert!(err.contains("完全相同 raw 文件名"), "{err}");

    let game = root.join("game");
    std::fs::create_dir_all(&game).unwrap();
    let err = cf_zip::import_overrides(&zip_path, &game, &inspection, None)
        .unwrap_err()
        .to_string();
    assert!(err.contains("完全相同 raw 文件名"), "{err}");
    assert_eq!(std::fs::read_dir(&game).unwrap().count(), 0);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn mrpack_rejects_exact_raw_duplicate_in_inspect_and_pick() {
    let root = temp_root("mrdup");
    std::fs::create_dir_all(&root).unwrap();
    let index = mrpack_index("fabric-loader", &[], &[]);
    let mut dup = zip_bytes(&[
        ("modrinth.index.json", &index),
        ("overrides/aa.txt", b"1"),
        ("overrides/bb.txt", b"2"),
    ]);
    patch_cd_name(&mut dup, 2, "overrides/aa.txt");
    patch_local_name(&mut dup, 2, "overrides/aa.txt");
    assert_eq!(zip::ZipArchive::new(Cursor::new(&dup)).unwrap().len(), 2);
    let path = root.join("pack.mrpack");
    std::fs::write(&path, &dup).unwrap();
    let err = mrpack::inspect_mrpack(&path).unwrap_err().to_string();
    assert!(err.contains("完全相同 raw 文件名"), "{err}");
    let (_, _, _, provider) = make_provider(&root);
    assert!(provider.pick_mrpack(path).is_err());
    std::fs::remove_dir_all(&root).unwrap();
}

// ---- 跨平台路径键规范化语义回归（Windows CI 反斜杠 PathBuf 与 ZIP/manifest `/` 键一致） ----

#[test]
fn slash_key_is_host_independent_and_preserves_safety() {
    for key in [
        "overrides/config/pack.cfg",
        "overrides/mods/a.jar",
        "nested/overrides/config/deep/x.cfg",
    ] {
        // safe_relative_path 产出宿主原生分隔符的 PathBuf（Windows 上为 `\`），
        // slash_key 必须在任何平台都还原为同一 `/` 分隔规范键。
        let native = safe_relative_path(key).unwrap();
        assert_eq!(slash_key(&native).unwrap(), key);
        assert_eq!(safe_slash_key(key).unwrap(), key);
    }
    assert_eq!(
        safe_slash_key("nested\\overrides\\config/pack.cfg").unwrap(),
        "nested/overrides/config/pack.cfg"
    );
    assert_eq!(
        safe_slash_key("./overrides//config/a.cfg").unwrap(),
        "overrides/config/a.cfg"
    );
    assert!(slash_key(Path::new("")).is_err());
    assert!(slash_key(Path::new("..")).is_err());
    assert!(slash_key(Path::new("/abs")).is_err());
    assert!(safe_slash_key("overrides/../evil.jar").is_err());
    assert!(safe_slash_key("a\\..\\evil.jar").is_err());
    assert!(safe_slash_key("C:/evil.jar").is_err());
}

#[test]
fn cf_zip_nested_overrides_manifest_slash_keys_and_safety() {
    let root = temp_root("cfnested");
    std::fs::create_dir_all(&root).unwrap();
    let zip_path = root.join("nested.zip");
    let mut json: serde_json::Value =
        serde_json::from_slice(&cf_zip_manifest(&[])).unwrap();
    // manifest 中的嵌套 overrides 目录带反斜杠，必须规范化为 `/` 键而非按宿主分隔符输出。
    json["overrides"] = serde_json::json!("pack\\overrides");
    let manifest = serde_json::to_vec(&json).unwrap();

    let bytes = zip_bytes(&[
        ("manifest.json", &manifest),
        ("pack/overrides/", b""),
        ("pack/overrides/config/", b""),
        ("pack/overrides/config/pack.cfg", b"CFG"),
        ("pack/overrides/mods/nested.jar", b"JAR"),
        ("server-overrides/server.properties", b"S"),
    ]);
    std::fs::write(&zip_path, &bytes).unwrap();
    let inspection = cf_zip::inspect_cf_zip(&zip_path).unwrap();
    assert_eq!(inspection.overrides_prefix, "pack/overrides");
    assert_eq!(inspection.override_files, ["config/pack.cfg", "mods/nested.jar"]);
    assert_eq!(inspection.ignored_server_overrides, ["server.properties"]);
    assert!(!inspection.overrides_prefix.contains('\\'));
    assert!(inspection.override_files.iter().all(|p| !p.contains('\\')));

    let game = root.join("game");
    std::fs::create_dir_all(&game).unwrap();
    assert_eq!(cf_zip::import_overrides(&zip_path, &game, &inspection, None).unwrap(), 2);
    assert_eq!(std::fs::read(game.join("config/pack.cfg")).unwrap(), b"CFG");
    assert_eq!(std::fs::read(game.join("mods/nested.jar")).unwrap(), b"JAR");
    assert!(!game.join("server.properties").exists());
    assert!(cf_zip::import_overrides(&zip_path, &game, &inspection, None).is_err());

    // raw traversal / 绝对路径 / 大小写别名 / 文件目录冲突一律严格拒绝。
    std::fs::write(&zip_path, zip_bytes(&[
        ("manifest.json", &manifest),
        ("pack/overrides/../evil.jar", b"E"),
    ])).unwrap();
    assert!(cf_zip::inspect_cf_zip(&zip_path).is_err());
    std::fs::write(&zip_path, zip_bytes(&[
        ("manifest.json", &manifest),
        ("/abs/evil.jar", b"E"),
    ])).unwrap();
    assert!(cf_zip::inspect_cf_zip(&zip_path).is_err());
    std::fs::write(&zip_path, zip_bytes(&[
        ("manifest.json", &manifest),
        ("pack/overrides/config/a.cfg", b"1"),
        ("pack/overrides/config/A.CFG", b"2"),
    ])).unwrap();
    assert!(cf_zip::inspect_cf_zip(&zip_path).is_err());
    std::fs::write(&zip_path, zip_bytes(&[
        ("manifest.json", &manifest),
        ("pack/overrides/config", b"F"),
        ("pack/overrides/config/pack.cfg", b"C"),
    ])).unwrap();
    assert!(cf_zip::inspect_cf_zip(&zip_path).is_err());
    let mut bad_manifest: serde_json::Value = serde_json::from_slice(&cf_zip_manifest(&[])).unwrap();
    bad_manifest["overrides"] = serde_json::json!("pack/../overrides");
    std::fs::write(&zip_path, zip_bytes(&[
        ("manifest.json", &serde_json::to_vec(&bad_manifest).unwrap()),
    ])).unwrap();
    assert!(cf_zip::inspect_cf_zip(&zip_path).is_err());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn mrpack_canonical_slash_layers_optional_and_conflicts() {
    let root = temp_root("mrkeys");
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("keys.mrpack");
    let official = vec!["https://cdn.modrinth.com/data/x/versions/1/f.jar".into()];
    let index = mrpack_index("fabric-loader", &[], &[
        mrpack_file("mods\\required.jar", "required", false, 3, &official),
        mrpack_file("mods/optional.jar", "optional", false, 4, &official),
        mrpack_file("mods/server.jar", "unsupported", false, 5, &official),
    ]);
    std::fs::write(&path, zip_bytes(&[
        ("modrinth.index.json", &index),
        ("overrides/", b""),
        ("overrides/config/", b""),
        ("overrides/config/common.cfg", b"C"),
        ("overrides/config/shared.cfg", b"1"),
        ("client-overrides/config/shared.cfg", b"2"),
        ("server-overrides/server.properties", b"S"),
    ])).unwrap();
    let info = mrpack::inspect_mrpack(&path).unwrap();
    assert_eq!(info.required_files[0].path, "mods/required.jar");
    assert_eq!(info.optional_files[0].path, "mods/optional.jar");
    assert_eq!(info.skipped_files.len(), 1);
    assert_eq!(info.skipped_files[0].path, "mods/server.jar");
    assert!(info.metadata.files.iter().all(|f| !f.path.contains('\\')));

    // common/client 合法覆盖：client-overrides 胜出，server-overrides 被忽略。
    assert_eq!(info.overrides.entries.len(), 2);
    assert!(info.overrides.common && info.overrides.client && info.overrides.server);
    assert_eq!(info.overrides.ignored_server_entries, ["server.properties"]);
    assert!(info.overrides.entries.iter().all(|e| !e.path.contains('\\')));
    let shared = info.overrides.entries.iter().find(|e| e.path == "config/shared.cfg").unwrap();
    assert_eq!(shared.layer, "client-overrides");

    let chosen = mrpack::select_optional_files(&info, &["mods/optional.jar".into()]).unwrap();
    assert_eq!(chosen.len(), 1);
    assert_eq!(chosen[0].path, "mods/optional.jar");
    // optional 选择参数与检查产物必须使用同一种 canonical slash 格式。
    assert!(mrpack::select_optional_files(&info, &["mods\\optional.jar".into()]).is_err());

    // 大小写重复（manifest 与 overrides）、raw traversal、下载与覆盖大小写冲突均拒绝。
    let case_index = mrpack_index("fabric-loader", &[], &[
        mrpack_file("mods/A.jar", "required", false, 3, &official),
        mrpack_file("mods/a.jar", "required", false, 3, &official),
    ]);
    std::fs::write(&path, zip_bytes(&[("modrinth.index.json", &case_index)])).unwrap();
    assert!(mrpack::inspect_mrpack(&path).is_err());
    let traversal_index = mrpack_index("fabric-loader", &[], &[
        mrpack_file("mods/../evil.jar", "required", false, 3, &official),
    ]);
    std::fs::write(&path, zip_bytes(&[("modrinth.index.json", &traversal_index)])).unwrap();
    assert!(mrpack::inspect_mrpack(&path).is_err());
    std::fs::write(&path, zip_bytes(&[
        ("modrinth.index.json", &index),
        ("overrides/../evil.jar", b"E"),
    ])).unwrap();
    assert!(mrpack::inspect_mrpack(&path).is_err());
    std::fs::write(&path, zip_bytes(&[
        ("modrinth.index.json", &index),
        ("overrides/config/A.cfg", b"1"),
        ("overrides/config/a.cfg", b"2"),
    ])).unwrap();
    assert!(mrpack::inspect_mrpack(&path).is_err());
    let conflict_index = mrpack_index("fabric-loader", &[], &[
        mrpack_file("config/Shared.cfg", "required", false, 3, &official),
    ]);
    std::fs::write(&path, zip_bytes(&[
        ("modrinth.index.json", &conflict_index),
        ("client-overrides/config/shared.cfg", b"2"),
    ])).unwrap();
    assert!(mrpack::inspect_mrpack(&path).is_err());
    std::fs::remove_dir_all(&root).unwrap();
}
