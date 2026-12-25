//! 离线确定性集成测试：本地 HTTP loopback fixture + 假 Java 进程，不访问真实 Mojang/账号/GB 级下载。

use startrail_core::config::Store;
use startrail_core::constants::MOJANG_MANIFEST_URL;
use startrail_core::contracts::{JavaProvider, ManifestProvider, LoaderProvider, MockJavaProvider};
use startrail_core::error::CoreError;
use startrail_core::hash::{digest_file, sha1_bytes, HashAlgorithm};
use startrail_core::http::{DownloadSpec, HttpClient};
use startrail_core::install::{extract_natives_safe, official_policy, InstallEndpoints, MinecraftService};
use startrail_core::model::{Instance, JavaInfo, JavaRuntimeResolution, LoaderType, TaskStatus};
use startrail_core::tasks::TaskManager;
use startrail_core::version::{
    classpath_files, resolve_version, version_natives_dir, VersionContext,
};
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use zip::write::FileOptions;
use zip::CompressionMethod;

fn ctx() -> VersionContext {
    VersionContext {
        os: "windows".into(),
        arch: "x64".into(),
        os_version: "10.0.19045".into(),
        features: BTreeMap::new(),
    }
}

const IO_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_GATE_WAIT: Duration = Duration::from_secs(15);
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_HEADER_LINE: usize = 8 * 1024;

/// 受控节流门：周期性输出合法字节，直到测试放行、超时或客户端断开（不会无限阻塞）。
struct DelayGate {
    released: Mutex<bool>,
    cv: std::sync::Condvar,
    created: Instant,
}

impl DelayGate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            released: Mutex::new(false),
            cv: std::sync::Condvar::new(),
            created: Instant::now(),
        })
    }

    /// 返回 true 表示已被测试放行或超时，应尽快发完剩余字节。
    fn wait_chunk(&self, interval: Duration) -> bool {
        let guard = self.released.lock().unwrap();
        if *guard {
            return true;
        }
        let remaining = MAX_GATE_WAIT.saturating_sub(self.created.elapsed());
        if remaining == Duration::ZERO {
            return true;
        }
        let (guard, _) = self.cv.wait_timeout(guard, interval.min(remaining)).unwrap();
        *guard || self.created.elapsed() >= MAX_GATE_WAIT
    }

    fn release(&self) {
        *self.released.lock().unwrap() = true;
        self.cv.notify_all();
    }
}

type GateMap = Arc<Mutex<BTreeMap<String, Arc<DelayGate>>>>;

struct TestServer {
    files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    hits: Arc<Mutex<BTreeMap<String, usize>>>,
    delayed: GateMap,
    stop: Arc<AtomicBool>,
    addr: SocketAddr,
    handle: Option<JoinHandle<()>>,
}

impl TestServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let files = Arc::new(Mutex::new(BTreeMap::new()));
        let hits = Arc::new(Mutex::new(BTreeMap::new()));
        let delayed: GateMap = Arc::new(Mutex::new(BTreeMap::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let f = files.clone();
        let h = hits.clone();
        let d = delayed.clone();
        let s = stop.clone();
        let handle = std::thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let f = f.clone();
                        let h = h.clone();
                        let d = d.clone();
                        std::thread::spawn(move || serve(stream, f, h, d));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self { files, hits, delayed, stop, addr, handle: Some(handle) }
    }

    fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.addr.port())
    }

    fn put(&self, path: impl AsRef<str>, body: impl Into<Vec<u8>>) -> Spec {
        let key = format!("/{}", path.as_ref().trim_start_matches('/'));
        let body = body.into();
        let spec = Spec {
            sha1: sha1_bytes(&body),
            size: body.len() as u64,
            url: format!("{}{}", self.base(), key),
            path: key.clone(),
        };
        self.files.lock().unwrap().insert(key, body);
        spec
    }

    fn get(&self, path: &str) -> Option<Vec<u8>> {
        self.files.lock().unwrap().get(&format!("/{}", path.trim_start_matches('/'))).cloned()
    }

    fn hits(&self, path: &str) -> usize {
        self.hits.lock().unwrap().get(&format!("/{}", path.trim_start_matches('/'))).copied().unwrap_or(0)
    }

    fn delay(&self, path: &str) {
        let key = format!("/{}", path.trim_start_matches('/'));
        self.delayed.lock().unwrap().insert(key, DelayGate::new());
    }

    fn undelay(&self, path: &str) {
        let key = format!("/{}", path.trim_start_matches('/'));
        if let Some(gate) = self.delayed.lock().unwrap().get(&key).cloned() {
            gate.release();
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for gate in self.delayed.lock().unwrap().values() {
            gate.release();
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// 有界读取一行 HTTP 头（含 CRLF/LF），防止换行拆分或部分写入时被误判为 EOF。
fn read_header_line<R: BufRead>(reader: &mut R, used: &mut usize) -> io::Result<Option<String>> {
    let mut buf = Vec::new();
    loop {
        let avail = reader.fill_buf()?;
        if avail.is_empty() {
            return Ok(if buf.is_empty() {
                None
            } else {
                Some(String::from_utf8_lossy(&buf).trim_end_matches(&['\r', '\n'][..]).to_owned())
            });
        }
        let room = MAX_HEADER_BYTES.saturating_sub(*used);
        if room == 0 {
            return Err(io::Error::new(ErrorKind::InvalidData, "HTTP headers too large"));
        }
        let take = avail.len().min(room);
        if let Some(pos) = avail[..take].iter().position(|&b| b == b'\n') {
            buf.extend_from_slice(&avail[..=pos]);
            reader.consume(pos + 1);
            *used += pos + 1;
            return Ok(Some(String::from_utf8_lossy(&buf).trim_end_matches(&['\r', '\n'][..]).to_owned()));
        }
        buf.extend_from_slice(&avail[..take]);
        reader.consume(take);
        *used += take;
        if buf.len() > MAX_HEADER_LINE {
            return Err(io::Error::new(ErrorKind::InvalidData, "HTTP header line too long"));
        }
    }
}

/// 按 Content-Length 完整发送响应体后 flush 并半关闭写端，确保客户端看到干净 EOF。
fn send_response(
    stream: &mut TcpStream,
    status: &str,
    body: &[u8],
    gate: Option<&DelayGate>,
) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    if let Some(gate) = gate {
        // 周期发送合法字节：ureq 仅能在读取间隔响应取消；测试放行/超时后补齐剩余字节。
        let mut sent = 0usize;
        for chunk in body.chunks(4096) {
            if gate.wait_chunk(Duration::from_millis(25)) {
                break;
            }
            stream.write_all(chunk)?;
            sent += chunk.len();
        }
        if sent < body.len() {
            stream.write_all(&body[sent..])?;
        }
    } else {
        stream.write_all(body)?;
    }
    stream.flush()?;
    stream.shutdown(Shutdown::Write)
}

fn serve(
    mut stream: TcpStream,
    files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    hits: Arc<Mutex<BTreeMap<String, usize>>>,
    delayed: GateMap,
) {
    // Windows 的 accept() 会继承监听器的 nonblocking；必须显式恢复阻塞后再设置有限超时。
    if stream.set_nonblocking(false).is_err()
        || stream.set_read_timeout(Some(IO_TIMEOUT)).is_err()
        || stream.set_write_timeout(Some(IO_TIMEOUT)).is_err()
    {
        return;
    }
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    let mut used = 0usize;
    let Some(request_line) = read_header_line(&mut reader, &mut used).ok().flatten() else {
        return;
    };
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let version = parts.next().unwrap_or("");
    let mut content_length = 0usize;
    loop {
        match read_header_line(&mut reader, &mut used) {
            Ok(Some(line)) if !line.is_empty() => {
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        content_length = value.trim().parse().unwrap_or(0);
                    }
                }
            }
            Ok(Some(_)) => break,
            _ => return,
        }
    }
    if content_length > MAX_HEADER_BYTES
        || method != "GET"
        || !version.starts_with("HTTP/1.")
        || !target.starts_with('/')
    {
        let _ = send_response(&mut stream, "400 Bad Request", b"bad request", None);
        return;
    }
    if content_length > 0
        && io::copy(&mut (&mut reader).take(content_length as u64), &mut io::sink()).is_err()
    {
        return;
    }
    let path = target.split('?').next().unwrap_or("/").to_owned();
    *hits.lock().unwrap().entry(path.clone()).or_insert(0) += 1;
    let gate = delayed.lock().unwrap().get(&path).cloned();
    let body = files.lock().unwrap().get(&path).cloned();
    match body {
        Some(body) => {
            let _ = send_response(&mut stream, "200 OK", &body, gate.as_deref());
        }
        None => {
            let _ = send_response(&mut stream, "404 Not Found", b"not found", None);
        }
    }
}

#[derive(Debug, Clone)]
struct Spec {
    sha1: String,
    size: u64,
    url: String,
    path: String,
}

fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut w = zip::ZipWriter::new(&mut buf);
        for (name, data) in entries {
            let opt = FileOptions::<()>::default().compression_method(CompressionMethod::Deflated);
            w.start_file(*name, opt).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap();
    }
    buf.into_inner()
}

fn make_symlink_zip() -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut w = zip::ZipWriter::new(&mut buf);
        let opt = FileOptions::<()>::default().compression_method(CompressionMethod::Stored);
        w.add_symlink("org/lwjgl/glfw.dll", "/etc/passwd", opt).unwrap();
        w.finish().unwrap();
    }
    buf.into_inner()
}

/// 退出时自动清理测试临时目录，避免污染系统 tmp。
struct TempRoot(PathBuf);

impl std::ops::Deref for TempRoot {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp_root(name: &str) -> TempRoot {
    let p = std::env::temp_dir().join(format!("startrail-mi-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    TempRoot(p)
}

fn endpoints_for(server: &TestServer) -> InstallEndpoints {
    let base = server.base();
    InstallEndpoints {
        manifest_url: format!("{base}/version_manifest_v2.json"),
        fabric_meta: format!("{base}/fabric"),
        forge_maven: format!("{base}/forge/maven-metadata.xml"),
        neoforge_maven: format!("{base}/neoforge/maven-metadata.xml"),
        resources_prefix: format!("{base}/objects"),
        official_hosts: vec!["127.0.0.1".into()],
    }
}

fn make_service(root: &Path, server: &TestServer) -> (Arc<Store>, Arc<TaskManager>, MinecraftService) {
    make_service_with_java(root, server, Arc::new(MockJavaProvider))
}

fn make_service_with_java(
    root: &Path,
    server: &TestServer,
    java: Arc<dyn JavaProvider>,
) -> (Arc<Store>, Arc<TaskManager>, MinecraftService) {
    let store = Arc::new(Store::open(root).unwrap());
    let tasks = TaskManager::new(4);
    let http = Arc::new(HttpClient::new());
    let svc = MinecraftService::new(store.clone(), tasks.clone(), http, java)
        .with_endpoints(endpoints_for(server));
    (store, tasks, svc)
}

fn wait_status(tasks: &TaskManager, id: &str) -> TaskStatus {
    let start = Instant::now();
    loop {
        if let Some(info) = tasks.get(id) {
            if matches!(info.status, TaskStatus::Done | TaskStatus::Error | TaskStatus::Cancelled) {
                return info.status;
            }
        }
        assert!(start.elapsed() < Duration::from_secs(30), "任务 {id} 超时");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn write_manifest(server: &TestServer, id: &str, spec: &Spec) {
    let mut versions: Vec<serde_json::Value> = server.get("/version_manifest_v2.json")
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|m| m.get("versions").and_then(|v| v.as_array()).cloned())
        .unwrap_or_default();
    versions.retain(|v| v.get("id").and_then(|s| s.as_str()) != Some(id));
    versions.push(serde_json::json!({
        "id": id, "type": "release", "url": spec.url, "sha1": spec.sha1,
        "time": "2024-01-01T00:00:00+00:00", "releaseTime": "2024-01-01T00:00:00+00:00"
    }));
    let manifest = serde_json::json!({
        "latest": { "release": id, "snapshot": id },
        "versions": versions
    });
    server.put("/version_manifest_v2.json", serde_json::to_vec(&manifest).unwrap());
}

struct Fixture {
    version_spec: Spec,
    client: Spec,
    plain: Spec,
    win_native: Spec,
    fallback: Spec,
    index: Spec,
    log: Spec,
    asset_hash: String,
    asset_body: Vec<u8>,
}

fn build_fixture(server: &TestServer, mc: &str, native_zip: Vec<u8>) -> Fixture {
    let assets_id = if mc == "1.20.1" { "1.20" } else { mc };
    let client = server.put(format!("client-{mc}.jar"), format!("fake-{mc}-client-bytes").into_bytes());
    let plain = server.put("libs/plain-1.0.jar", b"plain-library-bytes".to_vec());
    let glfw = server.put("libs/glfw.jar", b"glfw-plain-bytes".to_vec());
    let win_native = server.put("libs/lwjgl-glfw-3.3.3-natives-windows.jar", native_zip);
    let fallback_body = b"maven-fallback-bytes".to_vec();
    let fallback = server.put("maven/com/legacy/helper/1.2/helper-1.2.jar", fallback_body.clone());
    server.put("maven/com/legacy/helper/1.2/helper-1.2.jar.sha1", sha1_bytes(&fallback_body));
    let log = server.put(format!("logs/client-{mc}.xml"), b"<log4j/>".to_vec());
    let asset_body = b"fake-asset-object-content".to_vec();
    let asset_hash = sha1_bytes(&asset_body);
    server.put(format!("objects/{}/{}", &asset_hash[..2], asset_hash), asset_body.clone());
    let index_body = serde_json::to_vec(&serde_json::json!({
        "objects": {
            "minecraft/sounds/a.ogg": { "hash": asset_hash, "size": asset_body.len() },
            "minecraft/sounds/b.ogg": { "hash": asset_hash, "size": asset_body.len() }
        }
    })).unwrap();
    let index = server.put(format!("indexes/{assets_id}.json"), index_body);

    let version = serde_json::json!({
        "id": mc,
        "type": "release",
        "mainClass": "net.minecraft.client.main.Main",
        "assets": assets_id,
        "assetIndex": { "id": assets_id, "sha1": index.sha1, "size": index.size, "url": index.url },
        "downloads": { "client": { "sha1": client.sha1, "size": client.size, "url": client.url } },
        "javaVersion": { "component": "jre-17", "majorVersion": 17 },
        "logging": {
            "client": {
                "argument": "-Dlog4j.configurationFile=${path}",
                "file": { "id": format!("client-{mc}.xml"), "sha1": log.sha1, "size": log.size, "url": log.url }
            }
        },
        "arguments": {
            "jvm": ["-Djava.library.path=${natives_directory}"],
            "game": ["--username", "${auth_player_name}", "--assetIndex", "${assets_index_name}"]
        },
        "libraries": [
            { "name": "com.example:plain:1.0", "downloads": { "artifact": {
                "path": "com/example/plain/1.0/plain-1.0.jar", "sha1": plain.sha1, "size": plain.size, "url": plain.url } } },
            { "name": "org.lwjgl:lwjgl-glfw:3.3.3",
              "natives": { "windows": "natives-windows", "linux": "natives-linux" },
              "extract": { "exclude": ["META-INF/", "org/lwjgl/excluded"] },
              "downloads": {
                "artifact": { "path": "org/lwjgl/lwjgl-glfw/3.3.3/lwjgl-glfw-3.3.3.jar", "sha1": glfw.sha1, "size": glfw.size, "url": glfw.url },
                "classifiers": { "natives-windows": {
                    "path": "org/lwjgl/lwjgl-glfw/3.3.3/lwjgl-glfw-3.3.3-natives-windows.jar",
                    "sha1": win_native.sha1, "size": win_native.size, "url": win_native.url } }
              } },
            { "name": "com.legacy:helper:1.2", "url": format!("{}/maven/", server.base()) },
            { "name": "com.example:mac-only:1.0", "rules": [{ "action": "allow", "os": { "name": "osx" } }],
              "downloads": { "artifact": { "path": "com/example/mac-only/1.0/mac-only-1.0.jar", "sha1": "0".repeat(40), "size": 1, "url": format!("{}/libs/mac.jar", server.base()) } } }
        ]
    });
    let version_spec = server.put(format!("{mc}.json"), serde_json::to_vec(&version).unwrap());
    write_manifest(server, mc, &version_spec);
    Fixture { version_spec, client, plain, win_native, fallback, index, log, asset_hash, asset_body }
}

/// 整体替换 fixture 的客户端 JAR（同时同步版本 JSON 的 sha1/size 与清单）。
fn replace_client_file(server: &TestServer, f: &mut Fixture, mc: &str, body: Vec<u8>) {
    let path = f.client.path.clone();
    f.client = server.put(&path, body);
    let mut version: serde_json::Value = serde_json::from_slice(&server.get(&format!("{mc}.json")).unwrap()).unwrap();
    version["downloads"]["client"]["sha1"] = serde_json::json!(f.client.sha1);
    version["downloads"]["client"]["size"] = serde_json::json!(f.client.size);
    let spec = server.put(format!("{mc}.json"), serde_json::to_vec(&version).unwrap());
    write_manifest(server, mc, &spec);
}

fn default_native_zip() -> Vec<u8> {
    make_zip(&[
        ("org/lwjgl/glfw.dll", b"dll-payload"),
        ("org/lwjgl/excluded.dll", b"excluded-payload"),
        ("META-INF/MANIFEST.MF", b"meta"),
        ("org/lwjgl/libglfw.so", b"so-payload"),
    ])
}

fn assert_no_part_files(root: &Path) {
    for entry in std::fs::read_dir(root).unwrap().flatten() {
        let p = entry.path();
        if p.is_dir() {
            assert_no_part_files(&p);
        } else {
            assert!(!p.to_string_lossy().ends_with(".part"), "残留临时文件: {}", p.display());
        }
    }
}

#[test]
fn vanilla_install_verifies_caches_and_builds_classpath() {
    let server = TestServer::start();
    let f = build_fixture(&server, "1.20.1", default_native_zip());
    let root = temp_root("vanilla");
    let (store, tasks, svc) = make_service(&root, &server);
    let paths = store.paths();

    let task = svc.install_version("1.20.1", LoaderType::Vanilla, None).unwrap();
    assert_eq!(wait_status(&tasks, &task.id), TaskStatus::Done, "{:?}", svc.task_error(&task.id));
    assert_eq!(svc.list_installed().unwrap().len(), 1);
    assert_eq!(svc.list_installed().unwrap()[0].jar_sha1, Some(f.client.sha1.clone()));
    assert_eq!(svc.list_installed().unwrap()[0].json_sha1, Some(f.version_spec.sha1.clone()));
    assert_eq!(ManifestProvider::verify_version(&svc,"1.20.1").unwrap(), (true, Vec::new()));

    let client_jar = paths.versions_dir().join("1.20.1/1.20.1.jar");
    assert_eq!(std::fs::read(&client_jar).unwrap(), b"fake-1.20.1-client-bytes");
    assert_eq!(digest_file(&paths.libraries_dir().join("com/example/plain/1.0/plain-1.0.jar"), HashAlgorithm::Sha1).unwrap(), f.plain.sha1);
    assert_eq!(digest_file(&paths.libraries_dir().join("com/legacy/helper/1.2/helper-1.2.jar"), HashAlgorithm::Sha1).unwrap(), f.fallback.sha1);
    assert!(paths.libraries_dir().join("org/lwjgl/lwjgl-glfw/3.3.3/lwjgl-glfw-3.3.3.jar").is_file());
    assert!(paths.assets_dir().join("log_configs/client-1.20.1.xml").is_file());
    assert_eq!(digest_file(&paths.assets_dir().join(format!("objects/{}/{}", &f.asset_hash[..2], f.asset_hash)), HashAlgorithm::Sha1).unwrap(), f.asset_hash);
    assert_eq!(server.hits(&format!("/objects/{}/{}", &f.asset_hash[..2], f.asset_hash)), 1);

    let natives = version_natives_dir(paths, "1.20.1").unwrap();
    assert_eq!(std::fs::read_dir(&natives).unwrap().count(), 1);
    assert_eq!(std::fs::read(natives.join("glfw.dll")).unwrap(), b"dll-payload");
    let native_cache = paths.temp_dir().join("native-jars/lwjgl-glfw-3.3.3-natives-windows.jar");
    assert_eq!(digest_file(&native_cache, HashAlgorithm::Sha1).unwrap(), f.win_native.sha1);

    let resolved = resolve_version(paths, "1.20.1", &ctx()).unwrap();
    let cp = classpath_files(paths, &resolved, &ctx()).unwrap();
    assert_eq!(cp.len(), 4);
    assert_eq!(cp[0], client_jar);
    assert!(cp.iter().all(|p| !p.to_string_lossy().contains("natives-windows")));
    assert!(cp.contains(&paths.libraries_dir().join("com/legacy/helper/1.2/helper-1.2.jar")));

    let before_client = server.hits(&f.client.path);
    let before_plain = server.hits(&f.plain.path);
    let before_index = server.hits(&f.index.path);
    let before_asset = server.hits(&format!("/objects/{}/{}", &f.asset_hash[..2], f.asset_hash));
    let task2 = svc.install_version("1.20.1", LoaderType::Vanilla, None).unwrap();
    assert_eq!(wait_status(&tasks, &task2.id), TaskStatus::Done);
    assert_eq!(server.hits(&f.client.path), before_client);
    assert_eq!(server.hits(&f.plain.path), before_plain);
    assert_eq!(server.hits(&f.index.path), before_index);
    assert_eq!(server.hits(&format!("/objects/{}/{}", &f.asset_hash[..2], f.asset_hash)), before_asset);
}

#[test]
fn checksum_mismatch_rolls_back_without_false_installed() {
    let server = TestServer::start();
    let mut f = build_fixture(&server, "1.20.1", default_native_zip());
    let root = temp_root("sha1-fail");
    let (store, tasks, svc) = make_service(&root, &server);
    // 同样大小的篡改内容：绕过 size 检查，必须触发类型化 HashMismatch。
    let expected_sha1 = f.client.sha1.clone();
    let tampered = b"tampered-client-content!".to_vec();
    assert_eq!(tampered.len() as u64, f.client.size);
    f.client = server.put(&f.client.path, tampered);

    // 直接验证 HTTP 下载层返回类型化 CoreError::HashMismatch。
    let direct_root = temp_root("sha1-direct");
    let direct = HttpClient::new().download_to(
        &DownloadSpec {
            url: f.client.url.clone(),
            dest: direct_root.join("client.jar"),
            policy: official_policy(&f.client.url, &endpoints_for(&server).official_hosts).unwrap(),
            algorithm: HashAlgorithm::Sha1,
            expected_hash: Some(expected_sha1.clone()),
            expected_size: Some(f.client.size),
            max_bytes: 1024 * 1024,
            retries: 0,
            allowed_dest_root: None,
        },
        &AtomicBool::new(false),
        |_, _| {},
    );
    assert!(matches!(direct, Err(CoreError::HashMismatch { .. })), "direct={direct:?}");

    let task = svc.install_version("1.20.1", LoaderType::Vanilla, None).unwrap();
    assert_eq!(wait_status(&tasks, &task.id), TaskStatus::Error);
    let err = svc.task_error(&task.id).unwrap_or_default();
    assert!(err.contains(&expected_sha1), "任务错误必须包含期望 SHA-1: {err}");
    assert!(svc.list_installed().unwrap().is_empty());
    assert!(!store.paths().versions_dir().join("1.20.1/1.20.1.json").exists());
    assert!(!store.paths().versions_dir().join("1.20.1/1.20.1.jar").exists());
    assert!(!version_natives_dir(store.paths(), "1.20.1").unwrap().exists());
    assert_no_part_files(&root);
    assert!(!ManifestProvider::verify_version(&svc,"1.20.1").unwrap().0);
}

#[test]
fn index_and_logging_corruption_abort_install() {
    for target in ["index", "log"] {
        let server = TestServer::start();
        let f = build_fixture(&server, "1.20.1", default_native_zip());
        let root = temp_root(&format!("corrupt-{target}"));
        let (store, tasks, svc) = make_service(&root, &server);
        if target == "index" {
            server.put(&f.index.path, b"{\"objects\":{}}".to_vec());
        } else {
            server.put(&f.log.path, b"corrupted-log-config".to_vec());
        }
        let task = svc.install_version("1.20.1", LoaderType::Vanilla, None).unwrap();
        assert_eq!(wait_status(&tasks, &task.id), TaskStatus::Error, "target={target}");
        assert!(svc.list_installed().unwrap().is_empty());
        assert!(!store.paths().versions_dir().join("1.20.1/1.20.1.json").exists());
        assert_no_part_files(&root);
    }
}

#[test]
fn cancel_install_aborts_and_rolls_back() {
    let server = TestServer::start();
    let mut f = build_fixture(&server, "1.20.1", default_native_zip());
    // 大体积合法客户端 JAR，由节流门周期性输出合法字节（无 SHA/大小伪造）。
    replace_client_file(&server, &mut f, "1.20.1", vec![0x5Au8; 256 * 1024]);
    let root = temp_root("cancel");
    let (store, tasks, svc) = make_service(&root, &server);
    server.delay(&f.client.path);

    let task = svc.install_version("1.20.1", LoaderType::Vanilla, None).unwrap();
    let start = Instant::now();
    while server.hits(&f.client.path) == 0 {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    // wait_status 只等待终态；取消前必须直接读取当前任务状态。
    assert_eq!(tasks.get(&task.id).map(|t| t.status), Some(TaskStatus::Running), "err={:?}", svc.task_error(&task.id));
    assert!(tasks.cancel(&task.id));
    server.undelay(&f.client.path);
    assert_eq!(wait_status(&tasks, &task.id), TaskStatus::Cancelled);
    assert!(svc.list_installed().unwrap().is_empty());
    assert!(!store.paths().versions_dir().join("1.20.1/1.20.1.json").exists());
    assert_no_part_files(&root);
}

#[test]
fn verify_detects_missing_and_corrupted_files() {
    let server = TestServer::start();
    let f = build_fixture(&server, "1.20.1", default_native_zip());
    let root = temp_root("verify");
    let (store, tasks, svc) = make_service(&root, &server);
    let task = svc.install_version("1.20.1", LoaderType::Vanilla, None).unwrap();
    assert_eq!(wait_status(&tasks, &task.id), TaskStatus::Done);
    let paths = store.paths();

    let client = paths.versions_dir().join("1.20.1/1.20.1.jar");
    let index = paths.assets_dir().join("indexes/1.20.json");
    let object = paths.assets_dir().join(format!("objects/{}/{}", &f.asset_hash[..2], f.asset_hash));
    let lib = paths.libraries_dir().join("com/example/plain/1.0/plain-1.0.jar");
    let native_jar = paths.temp_dir().join("native-jars/lwjgl-glfw-3.3.3-natives-windows.jar");
    let log = paths.assets_dir().join("log_configs/client-1.20.1.xml");
    let extracted = version_natives_dir(paths, "1.20.1").unwrap().join("glfw.dll");

    std::fs::write(&client, b"tampered").unwrap();
    assert!(!ManifestProvider::verify_version(&svc,"1.20.1").unwrap().0);
    std::fs::write(&client, b"fake-1.20.1-client-bytes").unwrap();
    assert!(ManifestProvider::verify_version(&svc,"1.20.1").unwrap().0);

    std::fs::write(&index, b"{}").unwrap();
    assert!(ManifestProvider::verify_version(&svc,"1.20.1").unwrap().1.iter().any(|p| p.contains("资源索引")));
    std::fs::remove_file(&index).unwrap();
    assert!(ManifestProvider::verify_version(&svc,"1.20.1").unwrap().1.iter().any(|p| p.contains("缺少资源索引")));
    let task2 = svc.install_version("1.20.1", LoaderType::Vanilla, None).unwrap();
    assert_eq!(wait_status(&tasks, &task2.id), TaskStatus::Done);

    std::fs::write(&object, b"bad").unwrap();
    assert!(!ManifestProvider::verify_version(&svc,"1.20.1").unwrap().0);
    std::fs::write(&object, &f.asset_body).unwrap();
    std::fs::write(&lib, b"bad").unwrap();
    assert!(!ManifestProvider::verify_version(&svc,"1.20.1").unwrap().0);
    std::fs::write(&lib, b"plain-library-bytes").unwrap();
    std::fs::write(&native_jar, b"bad").unwrap();
    assert!(ManifestProvider::verify_version(&svc,"1.20.1").unwrap().1.iter().any(|p| p.contains("原生库")));
    std::fs::remove_file(&native_jar).unwrap();
    std::fs::remove_file(&extracted).unwrap();
    assert!(!ManifestProvider::verify_version(&svc,"1.20.1").unwrap().0);
    std::fs::write(&log, b"bad").unwrap();
    assert!(!ManifestProvider::verify_version(&svc,"1.20.1").unwrap().0);
    std::fs::remove_file(&log).unwrap();
    assert!(ManifestProvider::verify_version(&svc,"1.20.1").unwrap().1.iter().any(|p| p.contains("日志配置")));
}

#[test]
fn malicious_metadata_paths_are_rejected() {
    let cases: Vec<serde_json::Value> = vec![
        serde_json::json!({ "path": "../escape.jar" }),
        serde_json::json!({ "id": "../evil-index" }),
        serde_json::json!({ "path": "com/example/../../evil.jar" }),
    ];
    for (i, mutation) in cases.into_iter().enumerate() {
        let server = TestServer::start();
        let _f = build_fixture(&server, "1.20.1", default_native_zip());
        let mut version: serde_json::Value = serde_json::from_slice(&server.get("1.20.1.json").unwrap()).unwrap();
        match i {
            0 => version["downloads"]["client"]["path"] = mutation,
            1 => version["assetIndex"] = mutation,
            _ => version["libraries"][0]["downloads"]["artifact"]["path"] = mutation,
        }
        let bad_spec = server.put("1.20.1.json", serde_json::to_vec(&version).unwrap());
        write_manifest(&server, "1.20.1", &bad_spec);
        let root = temp_root(&format!("bad-path-{i}"));
        let (store, tasks, svc) = make_service(&root, &server);
        let task = svc.install_version("1.20.1", LoaderType::Vanilla, None).unwrap();
        assert_eq!(wait_status(&tasks, &task.id), TaskStatus::Error, "case {i}");
        assert!(svc.list_installed().unwrap().is_empty(), "case {i}");
        assert!(!store.paths().versions_dir().join("1.20.1/1.20.1.json").exists(), "case {i}");
        assert!(!root.parent().unwrap().join("escape.jar").exists(), "case {i}");
    }
}

#[test]
fn malicious_native_zip_traversal_symlink_duplicate_and_bomb_rejected() {
    let cancel = AtomicBool::new(false);
    let stage = temp_root("native-stage");

    let traversal = make_zip(&[("../evil.dll", b"escape"), ("org/lwjgl/glfw.dll", b"ok")]);
    std::fs::write(stage.join("traversal.jar"), traversal).unwrap();
    assert!(extract_natives_safe(&stage.join("traversal.jar"), &stage.join("out1"), &[], &[".dll".into()], &cancel).is_err());

    std::fs::write(stage.join("symlink.jar"), make_symlink_zip()).unwrap();
    let symlink_err = extract_natives_safe(&stage.join("symlink.jar"), &stage.join("out2"), &[], &[".dll".into()], &cancel)
        .unwrap_err().to_string();
    assert!(symlink_err.contains("符号链接"), "应识别真实 ZIP 符号链接条目: {symlink_err}");

    let duplicate = make_zip(&[("a/glfw.dll", b"1"), ("b/glfw.dll", b"2")]);
    std::fs::write(stage.join("dup.jar"), duplicate).unwrap();
    assert!(extract_natives_safe(&stage.join("dup.jar"), &stage.join("out3"), &[], &[".dll".into()], &cancel).is_err());

    let bomb = make_zip(&[("org/lwjgl/huge.dll", &vec![0u8; 2 * 1024 * 1024])]);
    std::fs::write(stage.join("bomb.jar"), bomb).unwrap();
    assert!(extract_natives_safe(&stage.join("bomb.jar"), &stage.join("out4"), &[], &[".dll".into()], &cancel).is_err());

    // 通过完整安装链路验证恶意原生 ZIP 不发布 natives、不登记已安装。
    let server = TestServer::start();
    build_fixture(&server, "1.20.1", make_symlink_zip());
    let root = temp_root("native-install-malicious");
    let (store, tasks, svc) = make_service(&root, &server);
    let task = svc.install_version("1.20.1", LoaderType::Vanilla, None).unwrap();
    assert_eq!(wait_status(&tasks, &task.id), TaskStatus::Error);
    assert!(svc.list_installed().unwrap().is_empty());
    assert!(!version_natives_dir(store.paths(), "1.20.1").unwrap().exists());
}

#[test]
fn manifest_ttl_cache_offline_fallback_and_missing_version_refresh() {
    let server = TestServer::start();
    let spec = server.put("1.20.1.json", b"{}".to_vec());
    write_manifest(&server, "1.20.1", &spec);
    let root = temp_root("manifest-cache");
    let (_, _, svc) = make_service(&root, &server);
    assert_eq!(MOJANG_MANIFEST_URL, "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json");

    let m1 = svc.fetch_manifest(false).unwrap();
    assert_eq!(m1.versions.len(), 1);
    let m2 = svc.fetch_manifest(false).unwrap();
    assert_eq!(m2.versions.len(), 1);
    assert_eq!(server.hits("/version_manifest_v2.json"), 1);
    svc.fetch_manifest(true).unwrap();
    assert_eq!(server.hits("/version_manifest_v2.json"), 2);

    // 离线回退到有效缓存。
    drop(server);
    let offline = svc.fetch_manifest(false).unwrap();
    assert_eq!(offline.versions[0].id, "1.20.1");
    assert!(svc.fetch_manifest(true).is_ok()); // 网络失败同样回退缓存
}

#[test]
fn legacy_minecraft_arguments_and_virtual_assets() {
    let server = TestServer::start();
    let client = server.put("legacy/client.jar", b"legacy-client".to_vec());
    let asset_body = b"legacy-asset".to_vec();
    let asset_hash = sha1_bytes(&asset_body);
    server.put(format!("objects/{}/{}", &asset_hash[..2], asset_hash), asset_body.clone());
    let index = server.put("legacy/legacy.json", serde_json::to_vec(&serde_json::json!({
        "objects": { "minecraft/sounds/a.ogg": { "hash": asset_hash, "size": asset_body.len() } }
    })).unwrap());
    let version = serde_json::json!({
        "id": "1.7.10", "type": "release", "mainClass": "net.minecraft.client.main.Main",
        "assets": "legacy",
        "assetIndex": { "id": "legacy", "sha1": index.sha1, "size": index.size, "url": index.url },
        "downloads": { "client": { "sha1": client.sha1, "size": client.size, "url": client.url } },
        "libraries": [],
        "minecraftArguments": "--username ${auth_player_name} --version ${version_name} --assetsDir \"${game_assets}\" --userProperties \"{}\""
    });
    let spec = server.put("1.7.10.json", serde_json::to_vec(&version).unwrap());
    write_manifest(&server, "1.7.10", &spec);
    let root = temp_root("legacy");
    let (store, tasks, svc) = make_service(&root, &server);

    let task = svc.install_version("1.7.10", LoaderType::Vanilla, None).unwrap();
    assert_eq!(wait_status(&tasks, &task.id), TaskStatus::Done, "{:?}", svc.task_error(&task.id));
    let resolved = resolve_version(store.paths(), "1.7.10", &ctx()).unwrap();
    assert_eq!(resolved.game_arguments, vec![
        "--username", "${auth_player_name}", "--version", "${version_name}",
        "--assetsDir", "${game_assets}", "--userProperties", "{}"
    ]);
    let virtual_asset = store.paths().assets_dir().join("virtual/legacy/minecraft/sounds/a.ogg");
    assert_eq!(std::fs::read(&virtual_asset).unwrap(), asset_body);
    assert_eq!(ManifestProvider::verify_version(&svc,"1.7.10").unwrap(), (true, Vec::new()));
    std::fs::remove_file(&virtual_asset).unwrap();
    assert!(ManifestProvider::verify_version(&svc,"1.7.10").unwrap().1.iter().any(|p| p.contains("虚拟资源")));
}

#[test]
fn installed_index_validation_and_delete_dependencies() {
    let server = TestServer::start();
    let f = build_fixture(&server, "1.20.1", default_native_zip());
    let root = temp_root("index-delete");
    let (store, tasks, svc) = make_service(&root, &server);
    let task = svc.install_version("1.20.1", LoaderType::Vanilla, None).unwrap();
    assert_eq!(wait_status(&tasks, &task.id), TaskStatus::Done);

    // 派生子版本写入磁盘（未登记索引也应阻止删除父版本）
    let child = serde_json::json!({
        "id": "child-1.20.1", "inheritsFrom": "1.20.1", "mainClass": "ChildMain", "libraries": []
    });
    startrail_core::version::publish_version_json(store.paths(), &serde_json::from_value(child).unwrap()).unwrap();
    assert!(svc.delete_version("1.20.1").is_err());

    // 索引中非法条目（路径逃逸、重复、缺少 JSON）必须被过滤。
    std::fs::write(store.paths().root().join("installed_versions.json"), r#"{
        "versions": [
            {"id":"../escape","type":"release","loader":"vanilla"},
            {"id":"ghost","type":"release","loader":"vanilla"},
            {"id":"1.20.1","type":"release","loader":"vanilla"},
            {"id":"1.20.1","type":"release","loader":"fabric"}
        ]
    }"#).unwrap();
    assert_eq!(svc.list_installed().unwrap().len(), 1);
    assert_eq!(svc.list_installed().unwrap()[0].id, "1.20.1");
    assert_eq!(svc.list_installed().unwrap()[0].loader, LoaderType::Vanilla);

    // 实例引用阻止删除
    let inst = store.create_instance(startrail_core::config::InstanceCreate {
        name: "Test".into(), version_id: "1.20.1".into(), ..Default::default()
    }).unwrap();
    assert!(svc.delete_version("1.20.1").is_err());
    // 清理未登记索引的测试子版本后，删除仍受实例依赖限制
    std::fs::remove_dir_all(store.paths().versions_dir().join("child-1.20.1")).unwrap();
    assert!(svc.delete_version("1.20.1").is_err());
    store.delete_instance(&inst.id, true, true).unwrap();
    assert!(svc.delete_version("1.20.1").is_ok());
    assert!(svc.list_installed().unwrap().is_empty());

    // 删除后共享 assets/libraries 不被移除。
    assert!(store.paths().libraries_dir().join("com/example/plain/1.0/plain-1.0.jar").is_file());
    assert!(store.paths().assets_dir().join("indexes/1.20.json").is_file());
    assert_eq!(f.index.sha1, digest_file(&store.paths().assets_dir().join("indexes/1.20.json"), HashAlgorithm::Sha1).unwrap());
}

#[test]
fn fabric_nested_list_and_derived_profile_install() {
    let server = TestServer::start();
    let f = build_fixture(&server, "1.20.1", default_native_zip());
    server.put("fabric/versions/loader/1.20.1", serde_json::to_vec(&serde_json::json!([
        { "loader": { "version": "0.16.10", "stable": true, "maven": "net.fabricmc:fabric-loader:0.16.10" }, "intermediary": { "version": "v2" } },
        { "loader": { "version": "0.17.0", "stable": false }, "intermediary": { "version": "v2" } },
        { "loader": { "version": null } }
    ])).unwrap());
    let fabric_lib_body = b"fabric-loader-bytes".to_vec();
    let fabric_lib = server.put("fabric-maven/net/fabricmc/fabric-loader/0.16.10/fabric-loader-0.16.10.jar", fabric_lib_body.clone());
    let profile = serde_json::json!({
        "id": "fabric-1.20.1-0.16.10",
        "inheritsFrom": "1.20.1",
        "mainClass": "net.fabricmc.loader.impl.launch.knot.KnotClient",
        "libraries": [{
            "name": "net.fabricmc:fabric-loader:0.16.10",
            "url": format!("{}/fabric-maven/", server.base()),
            "sha1": fabric_lib.sha1,
            "size": fabric_lib.size
        }]
    });
    server.put("fabric/versions/loader/1.20.1/0.16.10/profile/json", serde_json::to_vec(&profile).unwrap());

    let root = temp_root("fabric");
    let (store, tasks, svc) = make_service(&root, &server);
    let list = svc.list_loaders("1.20.1").unwrap();
    assert_eq!(list.fabric.len(), 2);
    assert_eq!(list.fabric[0].version, "0.16.10");
    assert!(list.fabric[0].recommended);
    assert!(!list.fabric[1].recommended);

    let task = svc.install_loader("1.20.1", LoaderType::Fabric, "0.16.10").unwrap();
    assert_eq!(wait_status(&tasks, &task.id), TaskStatus::Done, "{:?}", svc.task_error(&task.id));
    let installed = svc.list_installed().unwrap();
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].id, "fabric-1.20.1-0.16.10");
    assert_eq!(installed[0].loader, LoaderType::Fabric);
    assert_eq!(installed[0].inherits_from.as_deref(), Some("1.20.1"));
    assert_eq!(ManifestProvider::verify_version(&svc,"fabric-1.20.1-0.16.10").unwrap(), (true, Vec::new()));
    assert_eq!(digest_file(&store.paths().libraries_dir().join("net/fabricmc/fabric-loader/0.16.10/fabric-loader-0.16.10.jar"), HashAlgorithm::Sha1).unwrap(), fabric_lib.sha1);
    let resolved = resolve_version(store.paths(), "fabric-1.20.1-0.16.10", &ctx()).unwrap();
    let cp = classpath_files(store.paths(), &resolved, &ctx()).unwrap();
    assert!(cp.iter().any(|p| p.to_string_lossy().contains("fabric-loader-0.16.10.jar")));
    assert_eq!(f.client.sha1, digest_file(&store.paths().versions_dir().join("1.20.1/1.20.1.jar"), HashAlgorithm::Sha1).unwrap());
}

#[test]
fn forge_neoforge_xml_mapping_and_exact_installer_urls() {
    let server = TestServer::start();
    let base = server.base();
    server.put("forge/maven-metadata.xml", br#"<metadata><versioning><versions>
        <version>1.20.1-47.2.0</version><version>1.20.1-47.3.0</version>
        <version>1.12.2-14.23.5.2859</version>
    </versions></versioning></metadata>"#.to_vec());
    server.put("neoforge/maven-metadata.xml", br#"<metadata><versioning><versions>
        <version>20.4.237</version><version>21.0.143</version><version>21.1.1</version><version>21.1.77</version>
    </versions></versioning></metadata>"#.to_vec());

    let root = temp_root("xml-map");
    let (_, _, svc) = make_service(&root, &server);
    // 1.20.1：Forge 源版本带 MC 前缀，正确拆分；NeoForge 21.1.* 不属于 1.20.1。
    let list = svc.list_loaders("1.20.1").unwrap();
    assert_eq!(list.forge.iter().map(|o| o.version.as_str()).collect::<Vec<_>>(), vec!["47.3.0", "47.2.0"]);
    assert!(list.neoforge.is_empty());
    assert!(list.fabric.is_empty());
    let candidates = startrail_core::loaders::discover_loaders(&HttpClient::new(), svc.endpoints(), "1.20.1").unwrap();
    assert_eq!(candidates.iter().find(|c| c.option.version == "47.2.0").unwrap().installer_url.as_deref(),
        Some(format!("{base}/forge/1.20.1-47.2.0/forge-1.20.1-47.2.0-installer.jar").as_str()));
    assert!(!candidates.iter().any(|c| c.option.loader == LoaderType::NeoForge));

    // 1.21.1：NeoForge 21.1.* 映射到 1.21.1（不是 1.20.1）。
    let neo_list = svc.list_loaders("1.21.1").unwrap();
    assert_eq!(neo_list.neoforge.iter().map(|o| o.version.as_str()).collect::<Vec<_>>(), vec!["21.1.77", "21.1.1"]);
    assert!(neo_list.forge.is_empty());
    let neo_candidates = startrail_core::loaders::discover_loaders(&HttpClient::new(), svc.endpoints(), "1.21.1").unwrap();
    assert_eq!(neo_candidates.iter().find(|c| c.option.version == "21.1.1").unwrap().installer_url.as_deref(),
        Some(format!("{base}/neoforge/21.1.1/neoforge-21.1.1-installer.jar").as_str()));

    // 部分发现：Fabric/Forge 元数据不可用时仍返回可用的 NeoForge，不伪造其它加载器成功。
    let mut partial_ep = endpoints_for(&server);
    partial_ep.fabric_meta = format!("{base}/fabric-missing");
    partial_ep.forge_maven = format!("{base}/forge/missing-maven-metadata.xml");
    let (_, _, partial_svc) = make_service(&temp_root("xml-partial"), &server);
    let partial = partial_svc.with_endpoints(partial_ep).list_loaders("1.21.1").unwrap();
    assert_eq!(partial.neoforge.iter().map(|o| o.version.as_str()).collect::<Vec<_>>(), vec!["21.1.77", "21.1.1"]);
    assert!(partial.forge.is_empty() && partial.fabric.is_empty());

    assert_eq!(startrail_core::loaders::neo_forge_to_mc_version("20.4.237").as_deref(), Some("1.20.4"));
    assert_eq!(startrail_core::loaders::neo_forge_to_mc_version("21.0.143").as_deref(), Some("1.21"));
    assert_eq!(startrail_core::loaders::neo_forge_to_mc_version("21.1.1").as_deref(), Some("1.21.1"));
    assert_eq!(startrail_core::loaders::neo_forge_to_mc_version("21.1.77").as_deref(), Some("1.21.1"));
    assert_ne!(startrail_core::loaders::neo_forge_to_mc_version("21.1.1").as_deref(), Some("1.20.1"));
    assert_eq!(startrail_core::loaders::neo_forge_to_mc_version("26.1.2.71").as_deref(), Some("26.1"));
}

#[cfg(unix)]
struct FakeJavaProvider {
    path: String,
}

#[cfg(unix)]
impl JavaProvider for FakeJavaProvider {
    fn detect(&self) -> startrail_core::Result<Vec<JavaInfo>> {
        Ok(vec![JavaInfo {
            path: self.path.clone(), version: "21.0.5".into(), major: 21,
            architecture: "x64".into(), source: "manual".into(), valid: true,
        }])
    }
    fn managed_list(&self) -> startrail_core::Result<Vec<JavaInfo>> { Ok(Vec::new()) }
    fn ensure_runtime(&self, _major: u32, _a: Option<String>, _b: Option<String>) -> startrail_core::Result<startrail_core::model::TaskInfo> {
        Err(startrail_core::CoreError::Unsupported("test".into()))
    }
    fn runtime_result(&self, _task_id: &str) -> Option<JavaRuntimeResolution> { None }
    fn select_for_version(&self, _v: &str, _inst: &Instance) -> startrail_core::Result<JavaRuntimeResolution> {
        Ok(JavaRuntimeResolution {
            java: Some(JavaInfo {
                path: self.path.clone(), version: "21.0.5".into(), major: 21,
                architecture: "x64".into(), source: "manual".into(), valid: true,
            }),
            java_path: Some(self.path.clone()), major: 21, version: Some("21.0.5".into()),
            image_type: None, reused: false,
        })
    }
}

#[cfg(unix)]
fn make_fake_java_script(root: &Path, log: &Path, generated_id: &str, mc: &str, main_class: &str, exit_code: &str) -> String {
    let path = root.join("fake-java.sh");
    let log_display = log.display();
    let script = format!(r#"#!/bin/sh
if [ "$1" = "-version" ]; then
  echo 'openjdk version "21.0.5" 2024-10-15' >&2
  echo 'OpenJDK 64-Bit Server VM' >&2
  exit 0
fi
if [ "$1" = "-jar" ]; then
  echo "$@" >> "{log_display}"
  root="$4"
  if [ ! -f "$root/launcher_profiles.json" ]; then
    echo "missing launcher_profiles.json" >&2
    exit 42
  fi
  mkdir -p "$root/versions/{generated_id}"
  cat > "$root/versions/{generated_id}/{generated_id}.json" <<'EOF'
{{"id":"{generated_id}","inheritsFrom":"{mc}","mainClass":"{main_class}","libraries":[]}}
EOF
  exit {exit_code}
fi
exit 1
"#);
    std::fs::write(&path, script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.to_string_lossy().into_owned()
}

#[cfg(unix)]
#[test]
fn official_installer_verifies_sidecar_and_runs_fake_java() {
    let server = TestServer::start();
    let base = server.base();
    let f_neo = build_fixture(&server, "1.21.1", default_native_zip());
    let f_forge = build_fixture(&server, "1.20.1", default_native_zip());
    server.put("forge/maven-metadata.xml", br#"<metadata><versioning><versions>
        <version>1.20.1-47.2.0</version><version>1.12.2-14.23.5.2859</version>
    </versions></versioning></metadata>"#.to_vec());
    server.put("neoforge/maven-metadata.xml", br#"<metadata><versioning><versions>
        <version>21.1.1</version>
    </versions></versioning></metadata>"#.to_vec());
    server.put("bad/maven-metadata.xml", br#"<metadata><versioning><versions>
        <version>21.1.1</version>
    </versions></versioning></metadata>"#.to_vec());
    let installer_body = b"fake-official-installer-jar".to_vec();
    let installer_sha1 = sha1_bytes(&installer_body);
    let installer_sha256 = startrail_core::hash::digest_bytes(HashAlgorithm::Sha256, &installer_body);
    server.put("neoforge/21.1.1/neoforge-21.1.1-installer.jar", installer_body.clone());
    server.put("neoforge/21.1.1/neoforge-21.1.1-installer.jar.sha1", format!("{installer_sha1}\n"));
    server.put("forge/1.20.1-47.2.0/forge-1.20.1-47.2.0-installer.jar", installer_body.clone());
    server.put("forge/1.20.1-47.2.0/forge-1.20.1-47.2.0-installer.jar.sha256", format!("{installer_sha256}\n"));
    server.put("bad/21.1.1/neoforge-21.1.1-installer.jar", b"tampered-installer".to_vec());
    let bad_sidecar = "0".repeat(40);
    server.put("bad/21.1.1/neoforge-21.1.1-installer.jar.sha1", format!("{bad_sidecar}\n"));

    // 1. NeoForge 成功：.sha1 sidecar + 基础 MC 已安装 + 精确登记 + 最小 launcher_profiles.json
    let root = temp_root("neo-success");
    let log = root.join("installer.log");
    let java_path = make_fake_java_script(&root, &log, "neoforge-21.1.1", "1.21.1", "cpw.mods.modlauncher.Launcher", "0");
    let java: Arc<dyn JavaProvider> = Arc::new(FakeJavaProvider { path: java_path });
    let (store, tasks, svc) = make_service_with_java(&root, &server, java);
    let task = svc.install_loader("1.21.1", LoaderType::NeoForge, "21.1.1").unwrap();
    assert_eq!(wait_status(&tasks, &task.id), TaskStatus::Done, "{:?}", svc.task_error(&task.id));
    let installed = svc.list_installed().unwrap();
    assert!(installed.iter().any(|v| v.id == "1.21.1" && v.loader == LoaderType::Vanilla));
    assert!(installed.iter().any(|v| v.id == "neoforge-21.1.1" && v.loader == LoaderType::NeoForge
        && v.loader_version.as_deref() == Some("21.1.1") && v.inherits_from.as_deref() == Some("1.21.1")));
    assert_eq!(installed.len(), 2);
    assert_eq!(digest_file(&store.paths().versions_dir().join("1.21.1/1.21.1.jar"), HashAlgorithm::Sha1).unwrap(), f_neo.client.sha1);
    assert!(root.join("launcher_profiles.json").is_file());
    let args = std::fs::read_to_string(&log).unwrap();
    let installer = store.paths().temp_dir().join("installers/neoforge-21.1.1-installer.jar");
    assert!(args.contains(&format!("-jar {} --installClient {}", installer.display(), root.display())));
    assert_eq!(digest_file(&installer, HashAlgorithm::Sha1).unwrap(), installer_sha1);
    assert!(ManifestProvider::verify_version(&svc, "neoforge-21.1.1").unwrap().0);

    // 2. 篡改 .sha1：绝不执行安装器、绝不登记已安装
    let root2 = temp_root("neo-bad-sha1");
    let log2 = root2.join("installer.log");
    let java_path2 = make_fake_java_script(&root2, &log2, "neoforge-21.1.1", "1.21.1", "cpw.mods.modlauncher.Launcher", "0");
    let java2: Arc<dyn JavaProvider> = Arc::new(FakeJavaProvider { path: java_path2 });
    let (store2, tasks2, svc2) = make_service_with_java(&root2, &server, java2);
    let mut ep = endpoints_for(&server);
    ep.neoforge_maven = format!("{base}/bad/maven-metadata.xml");
    let svc2 = svc2.with_endpoints(ep.clone());
    let task2 = svc2.install_loader("1.21.1", LoaderType::NeoForge, "21.1.1").unwrap();
    assert_eq!(wait_status(&tasks2, &task2.id), TaskStatus::Error);
    let err2 = svc2.task_error(&task2.id).unwrap_or_default();
    assert!(err2.contains(&bad_sidecar) || err2.contains("SHA-1"), "实际错误: {err2}");
    assert!(!log2.exists());
    // 基础原版已合法预装；不得登记任何 NeoForge 版本。
    let installed2 = svc2.list_installed().unwrap();
    assert_eq!(installed2.len(), 1);
    assert_eq!(installed2[0].id, "1.21.1");
    assert_eq!(installed2[0].loader, LoaderType::Vanilla);
    assert!(!store2.paths().temp_dir().join("installers/neoforge-21.1.1-installer.jar").exists());
    // 缺少 sidecar 时诚实报错，不执行安装器
    let policy = official_policy(&format!("{base}/missing-installer.jar"), &ep.official_hosts).unwrap();
    assert!(startrail_core::loaders::fetch_installer_checksum(
        &HttpClient::new(), &format!("{base}/missing-installer.jar"), &policy
    ).is_err());
    assert_eq!(f_neo.client.sha1.len(), 40);

    // 3. 非法/未发布加载器版本在执行前被拒绝（不下载安装器、不启动 Java、不登记）
    let root5 = temp_root("invalid-loader-version");
    let log5 = root5.join("installer.log");
    let java_path5 = make_fake_java_script(&root5, &log5, "neoforge-99.99.99", "1.21.1", "cpw.mods.modlauncher.Launcher", "0");
    let java5: Arc<dyn JavaProvider> = Arc::new(FakeJavaProvider { path: java_path5 });
    let (store5, tasks5, svc5) = make_service_with_java(&root5, &server, java5);
    let task5 = svc5.install_loader("1.21.1", LoaderType::NeoForge, "99.99.99").unwrap();
    assert_eq!(wait_status(&tasks5, &task5.id), TaskStatus::Error);
    assert!(svc5.task_error(&task5.id).unwrap_or_default().contains("not found in official metadata"));
    assert!(!store5.paths().temp_dir().join("installers").exists());
    assert!(!log5.exists());
    assert!(svc5.list_installed().unwrap().is_empty());

    // 4. 旧版 Forge 1.12.2 提前诚实拒绝，不下载安装器
    let root3 = temp_root("legacy-forge");
    let log3 = root3.join("installer.log");
    let java_path3 = make_fake_java_script(&root3, &log3, "1.12.2-forge-14.23.5.2859", "1.12.2", "net.minecraft.launchwrapper.Launch", "0");
    let java3: Arc<dyn JavaProvider> = Arc::new(FakeJavaProvider { path: java_path3 });
    let (store3, tasks3, svc3) = make_service_with_java(&root3, &server, java3);
    let task3 = svc3.install_loader("1.12.2", LoaderType::Forge, "14.23.5.2859").unwrap();
    assert_eq!(wait_status(&tasks3, &task3.id), TaskStatus::Error);
    assert!(svc3.task_error(&task3.id).unwrap_or_default().contains("unattended --installClient unsupported"));
    assert!(!store3.paths().temp_dir().join("installers").exists());
    assert!(!log3.exists());

    // 5. Forge 1.20.1 成功：.sha256 sidecar + 精确 Forge 生成 ID + 基础 MC 已登记
    let root4 = temp_root("forge-success");
    let log4 = root4.join("installer.log");
    let java_path4 = make_fake_java_script(&root4, &log4, "1.20.1-forge-47.2.0", "1.20.1", "cpw.mods.modlauncher.Launcher", "0");
    let java4: Arc<dyn JavaProvider> = Arc::new(FakeJavaProvider { path: java_path4 });
    let (store4, tasks4, svc4) = make_service_with_java(&root4, &server, java4);
    let task4 = svc4.install_loader("1.20.1", LoaderType::Forge, "47.2.0").unwrap();
    assert_eq!(wait_status(&tasks4, &task4.id), TaskStatus::Done, "{:?}", svc4.task_error(&task4.id));
    let installed4 = svc4.list_installed().unwrap();
    assert_eq!(installed4.len(), 2);
    assert!(installed4.iter().any(|v| v.id == "1.20.1" && v.loader == LoaderType::Vanilla));
    assert!(installed4.iter().any(|v| v.id == "1.20.1-forge-47.2.0" && v.loader == LoaderType::Forge
        && v.loader_version.as_deref() == Some("47.2.0") && v.inherits_from.as_deref() == Some("1.20.1")));
    assert_eq!(digest_file(&store4.paths().versions_dir().join("1.20.1/1.20.1.jar"), HashAlgorithm::Sha1).unwrap(), f_forge.client.sha1);
    assert!(ManifestProvider::verify_version(&svc4, "1.20.1-forge-47.2.0").unwrap().0);
}

#[test]
fn split_request_headers_across_writes_get_complete_response_and_eof() {
    let server = TestServer::start();
    let body = b"split-request-complete-body".to_vec();
    let spec = server.put("split-probe", body.clone());
    let mut stream = TcpStream::connect(server.addr).unwrap();
    stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(IO_TIMEOUT)).unwrap();

    // 请求行与头部分多次写入，未发空行前服务端不得提前响应（确定性协调，无任意 sleep）。
    stream.write_all(b"GE").unwrap();
    stream.write_all(b"T /split-probe HTTP/1.1\r\n").unwrap();
    stream.write_all(b"Host: 127.0.0.1\r\n").unwrap();
    stream.write_all(b"X-Split: yes\r\n").unwrap();
    assert_eq!(server.hits(&spec.path), 0);
    stream.write_all(b"\r\n").unwrap();

    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    let text = String::from_utf8(response).unwrap();
    let (head, got_body) = text.split_once("\r\n\r\n").expect("HTTP 响应头完整");
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "head={head}");
    assert!(head.contains(&format!("Content-Length: {}", body.len())), "head={head}");
    assert!(head.contains("Connection: close"), "head={head}");
    assert_eq!(got_body.as_bytes(), body.as_slice());
    assert_eq!(server.hits(&spec.path), 1);

    // 404 同样发送完整 Content-Length 后关闭写端。
    let mut missing = TcpStream::connect(server.addr).unwrap();
    missing.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
    missing.set_write_timeout(Some(IO_TIMEOUT)).unwrap();
    missing.write_all(b"GET /not-found-split HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
    let mut not_found = Vec::new();
    missing.read_to_end(&mut not_found).unwrap();
    assert_eq!(
        String::from_utf8(not_found).unwrap(),
        "HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found"
    );
}

#[test]
fn official_policy_rejects_unknown_tls_hosts() {
    let hosts = InstallEndpoints::default().official_hosts;
    assert!(official_policy("https://piston-meta.mojang.com/mc/game/version_manifest_v2.json", &hosts).is_ok());
    assert!(official_policy("https://evil.example/installer.jar", &hosts).is_err());
    assert!(official_policy("http://piston-meta.mojang.com/x", &hosts).is_err());
    assert!(official_policy("http://127.0.0.1:8080/fixture", &hosts).is_ok());
}

#[test]
fn concurrent_native_classifiers_all_published() {
    let server = TestServer::start();
    let _f = build_fixture(&server, "1.20.1", default_native_zip());
    let second_zip = make_zip(&[("org/lwjgl/openal.dll", b"openal-payload")]);
    let second = server.put("libs/lwjgl-openal-3.3.3-natives-windows.jar", second_zip);
    let mut version: serde_json::Value = serde_json::from_slice(&server.get("1.20.1.json").unwrap()).unwrap();
    let mut second_lib = version["libraries"].as_array().unwrap().iter()
        .find(|l| l["name"] == "org.lwjgl:lwjgl-glfw:3.3.3")
        .unwrap()
        .clone();
    second_lib["name"] = serde_json::json!("org.lwjgl:lwjgl-openal:3.3.3");
    second_lib["downloads"]["artifact"]["path"] =
        serde_json::json!("org/lwjgl/lwjgl-openal/3.3.3/lwjgl-openal-3.3.3.jar");
    let cls = &mut second_lib["downloads"]["classifiers"]["natives-windows"];
    cls["path"] = serde_json::json!("org/lwjgl/lwjgl-openal/3.3.3/lwjgl-openal-3.3.3-natives-windows.jar");
    cls["sha1"] = serde_json::json!(second.sha1);
    cls["size"] = serde_json::json!(second.size);
    cls["url"] = serde_json::json!(second.url);
    version["libraries"].as_array_mut().unwrap().push(second_lib);
    let spec = server.put("1.20.1.json", serde_json::to_vec(&version).unwrap());
    write_manifest(&server, "1.20.1", &spec);

    let root = temp_root("native-multi");
    let (store, tasks, svc) = make_service(&root, &server);
    let task = svc.install_version("1.20.1", LoaderType::Vanilla, None).unwrap();
    assert_eq!(wait_status(&tasks, &task.id), TaskStatus::Done, "{:?}", svc.task_error(&task.id));
    let natives = version_natives_dir(store.paths(), "1.20.1").unwrap();
    assert_eq!(std::fs::read(natives.join("glfw.dll")).unwrap(), b"dll-payload");
    assert_eq!(std::fs::read(natives.join("openal.dll")).unwrap(), b"openal-payload");
    assert_eq!(ManifestProvider::verify_version(&svc, "1.20.1").unwrap(), (true, Vec::new()));
}
