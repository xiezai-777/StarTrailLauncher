//! StarTrail 原生 JavaProvider 的独立测试：解析器、平台扫描、元数据/重定向安全、
//! 加固 ZIP、SHA-256、取消/回滚、复用/并发与任务报告。全程无真实网络、无真实 JRE 下载、
//! 无凭据访问；所有下载与 `java -version` 均由注入的 mock 适配器驱动。

use startrail_core::config::{InstanceCreate, InstancePatch, Store};
use startrail_core::constants::OFFICIAL_DISTRIBUTION_HOSTS;
use startrail_core::contracts::JavaProvider;
use startrail_core::error::CoreError;
use startrail_core::hash::digest_bytes;
use startrail_core::http::{resolve_safe_redirect, UrlParts};
use startrail_core::java::{
    adoptium_assets_url, candidate_java_exe, discover_managed_runtimes, extract_runtime_zip,
    find_staged_java_binary, is_no_asset, minecraft_version_from_id, normalize_path_entries,
    official_download_policy, parse_java_architecture, parse_java_version, required_java_major,
    run_bounded_process, runtime_zip_limits, validate_adoptium_asset, validate_full_java_path,
    validate_runtime_zip_entry_name, version_compatible, JavaHost, JavaProviderImpl, RuntimeAdapter,
    RuntimeRelease, DEFAULT_RUNTIME_MAX_DOWNLOAD_BYTES, NO_ASSET_SENTINEL, RUNTIME_MARKER,
};
use startrail_core::model::{Instance, JavaInfo, SettingsPatch, TaskInfo, TaskKind, TaskStatus};
use startrail_core::tasks::TaskManager;
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use zip::write::{FileOptions, ZipWriter};
use zip::CompressionMethod;

// ---------------------------------------------------------------------------
// 测试夹具
// ---------------------------------------------------------------------------

fn temp_root(tag: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let p = std::env::temp_dir().join(format!(
        "startrail-java-test-{tag}-{}-{n:x}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

#[derive(Debug, Clone)]
struct FakeJava {
    version: String,
    major: u32,
    architecture: String,
}

struct Gate {
    state: Mutex<(bool, bool)>, // (release, cancelled)
    condvar: Condvar,
    waiters: AtomicUsize,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new((false, false)),
            condvar: Condvar::new(),
            waiters: AtomicUsize::new(0),
        })
    }
    fn wait_or_cancel(&self, cancel: &AtomicBool) -> bool {
        self.waiters.fetch_add(1, Ordering::SeqCst);
        let mut st = self.state.lock().unwrap();
        while !st.0 && !cancel.load(Ordering::Relaxed) {
            let (next, _) = self.condvar.wait_timeout(st, Duration::from_millis(20)).unwrap();
            st = next;
        }
        self.waiters.fetch_sub(1, Ordering::SeqCst);
        st.0 && !cancel.load(Ordering::Relaxed)
    }
    fn release(&self) {
        let mut st = self.state.lock().unwrap();
        st.0 = true;
        self.condvar.notify_all();
    }
}

#[allow(dead_code)]
#[derive(Default)]
struct AdapterStats {
    metadata: Vec<String>,
    downloads: Vec<String>,
    inspects: Vec<String>,
}

struct FixtureAdapter {
    /// URL 键：Some(Ok(json)) / Some(Err(NO_ASSET_SENTINEL...)) / None = 404 无资产
    metadata: Mutex<HashMap<String, Option<serde_json::Value>>>,
    zip_bytes: Mutex<Vec<u8>>,
    /// 按官方 SHA-256 映射不同版本的 ZIP 内容（多主版本测试夹具）。
    zip_by_sha: Mutex<HashMap<String, Vec<u8>>>,
    /// 若 Some，写出此内容而不是 zip_bytes（用于校验和不匹配测试）。
    tampered_bytes: Mutex<Option<Vec<u8>>>,
    /// 按 java 可执行文件名（java.exe）或完整路径映射伪 `java -version` 结果。
    fake_java: Mutex<HashMap<String, Option<FakeJava>>>,
    gate: Mutex<Option<Arc<Gate>>>,
    fail_download: Option<String>,
    stats: Mutex<AdapterStats>,
}

impl FixtureAdapter {
    fn new(zip_bytes: Vec<u8>) -> Arc<Self> {
        Arc::new(Self {
            metadata: Mutex::new(HashMap::new()),
            zip_bytes: Mutex::new(zip_bytes),
            zip_by_sha: Mutex::new(HashMap::new()),
            tampered_bytes: Mutex::new(None),
            fake_java: Mutex::new(HashMap::new()),
            gate: Mutex::new(None),
            fail_download: None,
            stats: Mutex::new(AdapterStats::default()),
        })
    }

    fn with_java(self: &Arc<Self>, key: impl Into<String>, fake: FakeJava) {
        self.fake_java.lock().unwrap().insert(key.into(), Some(fake));
    }

    fn with_zip_for_sha(self: &Arc<Self>, sha256: &str, bytes: Vec<u8>) {
        self.zip_by_sha.lock().unwrap().insert(sha256.to_owned(), bytes);
    }

    fn with_asset(self: &Arc<Self>, major: u32, image_type: &str, asset: serde_json::Value) {
        let url = adoptium_assets_url(major, image_type).unwrap();
        self.metadata.lock().unwrap().insert(url, Some(serde_json::json!([asset])));
    }

    fn with_no_asset(self: &Arc<Self>, major: u32, image_type: &str) {
        let url = adoptium_assets_url(major, image_type).unwrap();
        self.metadata
            .lock()
            .unwrap()
            .insert(url, None);
    }

    fn set_gate(&self, gate: Arc<Gate>) {
        *self.gate.lock().unwrap() = Some(gate);
    }

    fn metadata_calls(&self) -> usize {
        self.stats.lock().unwrap().metadata.len()
    }

    fn download_calls(&self) -> usize {
        self.stats.lock().unwrap().downloads.len()
    }
}

impl RuntimeAdapter for FixtureAdapter {
    fn get_json(&self, url: &str, cancel: &AtomicBool) -> startrail_core::Result<serde_json::Value> {
        self.stats.lock().unwrap().metadata.push(url.to_owned());
        if cancel.load(Ordering::Relaxed) {
            return Err(CoreError::Cancelled);
        }
        let gate = self.gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            if !gate.wait_or_cancel(cancel) {
                return Err(CoreError::Cancelled);
            }
        }
        let guard = self.metadata.lock().unwrap();
        match guard.get(url) {
            Some(Some(v)) => Ok(v.clone()),
            Some(None) | None => Err(CoreError::Http(format!("{NO_ASSET_SENTINEL}HTTP 404"))),
        }
    }

    fn download_zip(
        &self,
        release: &RuntimeRelease,
        dest: &Path,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(u64, u64),
    ) -> startrail_core::Result<()> {
        self.stats.lock().unwrap().downloads.push(release.url.clone());
        if cancel.load(Ordering::Relaxed) {
            return Err(CoreError::Cancelled);
        }
        let gate = self.gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            if !gate.wait_or_cancel(cancel) {
                return Err(CoreError::Cancelled);
            }
        }
        if let Some(msg) = &self.fail_download {
            return Err(CoreError::Http(msg.clone()));
        }
        let bytes = self
            .tampered_bytes
            .lock()
            .unwrap()
            .clone()
            .or_else(|| self.zip_by_sha.lock().unwrap().get(&release.sha256).cloned())
            .unwrap_or_else(|| self.zip_bytes.lock().unwrap().clone());
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(dest, &bytes)?;
        on_progress(bytes.len() as u64, release.size);
        Ok(())
    }

    fn inspect_java(&self, bin_path: &Path, source: &str) -> startrail_core::Result<Option<JavaInfo>> {
        let key = bin_path.to_string_lossy().into_owned();
        self.stats.lock().unwrap().inspects.push(key.clone());
        let fake_map = self.fake_java.lock().unwrap();
        let exact = fake_map.get(&key).cloned();
        let by_name = fake_map.get("java.exe").cloned();
        let fake = match (exact, by_name) {
            (Some(v), _) => v,
            (None, Some(v)) => v,
            (None, None) => None,
        };
        Ok(fake.map(|f| JavaInfo {
            path: key,
            version: f.version,
            major: f.major,
            architecture: f.architecture,
            source: source.to_owned(),
            valid: f.major >= 8,
        }))
    }
}

fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut w = ZipWriter::new(&mut buf);
        for (name, data) in entries {
            let opt = FileOptions::<()>::default().compression_method(CompressionMethod::Deflated);
            w.start_file(*name, opt).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap();
    }
    buf.into_inner()
}

/// 构造真实 Unix 符号链接 ZIP 条目（zip 2 的 unix_permissions 会丢弃高 16 位文件类型，
/// 因此直接修正 Central Directory 的 host OS 与 external_attributes）。
fn make_symlink_zip() -> Vec<u8> {
    let mut bytes = make_zip(&[("jdk-21/bin/java.exe", b"/etc/passwd")]);
    let cd = bytes
        .windows(4)
        .position(|w| w == b"PK\x01\x02")
        .expect("central directory signature");
    bytes[cd + 5] = 3; // version made by: host OS = Unix
    let attrs: u32 = (0o120_777 << 16) | 0o777;
    bytes[cd + 38..cd + 42].copy_from_slice(&attrs.to_le_bytes());
    bytes
}

fn runtime_zip(major: u32, version: &str, image_type: &str) -> Vec<u8> {
    let root = format!("jdk-{version}-{image_type}/");
    make_zip(&[
        (&root, b""),
        (&format!("{root}bin/java.exe"), b"MZ-fake-windows-java-binary"),
        (&format!("{root}lib/modules"), b"fake-modules"),
        (&format!("{root}release"), format!("JAVA_VERSION=\"{major}.0\"\n").as_bytes()),
    ])
}

fn official_asset(major: u32, semver: &str, image_type: &str, sha256: &str, size: u64) -> serde_json::Value {
    let (core, build_part) = semver.split_once('+').unwrap_or((semver, "0"));
    let build = build_part.split('.').next().unwrap_or("0");
    let security = core.split('.').nth(2).unwrap_or("0");
    let (openjdk_version, release_name, file_name) = if major == 8 {
        let b = format!("{:0>2}", build.parse::<u32>().unwrap_or(0));
        (
            format!("1.8.0_{security}-b{b}"),
            format!("jdk8u{security}-b{b}"),
            format!("OpenJDK8U-{image_type}_x64_windows_hotspot_8u{security}b{b}.zip"),
        )
    } else {
        (
            format!("{core}+{build}-LTS"),
            format!("jdk-{core}+{build}"),
            format!("OpenJDK{major}U-{image_type}_x64_windows_hotspot_{core}_{build}.zip"),
        )
    };
    let link = format!(
        "https://github.com/adoptium/temurin{major}-binaries/releases/download/{}/{file_name}",
        percent_encode_tag(&release_name)
    );
    serde_json::json!({
        "binary": {
            "architecture": "x64",
            "heap_size": "normal",
            "image_type": image_type,
            "jvm_impl": "hotspot",
            "os": "windows",
            "project": "jdk",
            "package": {
                "checksum": sha256,
                "checksum_link": format!("{link}.sha256.txt"),
                "link": link,
                "name": file_name,
                "size": size,
            }
        },
        "release_link": format!("https://github.com/adoptium/temurin{major}-binaries/releases/tag/{}", percent_encode_tag(&release_name)),
        "release_name": release_name,
        "vendor": "eclipse",
        "version": {
            "major": major,
            "semver": if major == 8 { semver.to_owned() } else { format!("{semver}.0.LTS") },
            "openjdk_version": openjdk_version,
        }
    })
}

fn percent_encode_tag(tag: &str) -> String {
    tag.replace('+', "%2B")
}

fn java_info(major: u32, version: &str, arch: &str) -> FakeJava {
    FakeJava {
        version: version.to_owned(),
        major,
        architecture: arch.to_owned(),
    }
}

fn wait_task(tasks: &TaskManager, id: &str) -> TaskInfo {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(t) = tasks.get(id) {
            if matches!(t.status, TaskStatus::Done | TaskStatus::Error | TaskStatus::Cancelled) {
                return t;
            }
        }
        assert!(Instant::now() < deadline, "任务 {id} 超时未完成");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn fixture_provider(root: &Path, adapter: Arc<dyn RuntimeAdapter>, host: JavaHost) -> (Arc<Store>, Arc<TaskManager>, Arc<JavaProviderImpl>) {
    let store = Arc::new(Store::open(root).unwrap());
    let tasks = TaskManager::new(4);
    let http = Arc::new(startrail_core::http::HttpClient::new());
    let provider = JavaProviderImpl::with_adapter(store.clone(), tasks.clone(), http, adapter, host);
    (store, tasks, provider)
}

fn write_fake_java(dir: &Path, fake: &FakeJava, source_text: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let exe = dir.join("java.exe");
    std::fs::write(&exe, b"MZ-fake").unwrap();
    std::fs::write(dir.join("fake-version.txt"), source_text).unwrap();
    std::fs::write(
        dir.join("fake-major.txt"),
        format!("{}|{}|{}", fake.version, fake.major, fake.architecture),
    )
    .unwrap();
    exe
}

fn adapt_fake_files(adapter: &Arc<FixtureAdapter>, root: &Path) {
    // 通过 fake-major.txt 记录的版本填充 mock 映射（仅测试辅助）。
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if entry.file_name() == "fake-major.txt" {
                let text = std::fs::read_to_string(&p).unwrap();
                let parts: Vec<&str> = text.trim().split('|').collect();
                let exe = p.parent().unwrap().join("java.exe");
                adapter.with_java(
                    exe.to_string_lossy().into_owned(),
                    java_info(parts[1].parse().unwrap(), parts[0], parts[2]),
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 1. 解析器与版本需求
// ---------------------------------------------------------------------------

#[test]
fn java_parser_and_requirements() {
    assert_eq!(
        parse_java_version("java version \"1.8.0_392\"\nJava(TM) SE Runtime Environment"),
        Some(("1.8.0_392".into(), 8))
    );
    assert_eq!(
        parse_java_version("openjdk version \"21.0.5\" 2024-10-15\nOpenJDK Runtime Environment Temurin-21.0.5+11"),
        Some(("21.0.5".into(), 21))
    );
    assert_eq!(parse_java_version("openjdk version \"25-ea\" 2025-03-18"), Some(("25-ea".into(), 25)));
    assert_eq!(parse_java_version("openjdk 17.0.10 2024-01-16"), Some(("17.0.10".into(), 17)));
    assert_eq!(parse_java_version("version 8.0.432+6"), Some(("8.0.432+6".into(), 8)));
    assert_eq!(parse_java_version("not a java banner"), None);

    assert_eq!(parse_java_architecture("64-Bit Server VM", "x86_64"), "x64");
    assert_eq!(parse_java_architecture("32-Bit Server VM", "x86_64"), "x86");
    assert_eq!(parse_java_architecture("OpenJDK 64-Bit Server VM\naarch64", "aarch64"), "x64");
    assert_eq!(parse_java_architecture("aarch64", "aarch64"), "arm64");
    assert_eq!(parse_java_architecture("", "x86"), "x86");

    assert_eq!(minecraft_version_from_id("fabric-1.20.1-0.16.0"), "1.20.1");
    assert_eq!(minecraft_version_from_id("1.16.5-forge-36.2.34"), "1.16.5");
    assert_eq!(minecraft_version_from_id("1.20.1-neoforge-47.2.0"), "1.20.1");
    assert_eq!(minecraft_version_from_id("neoforge-21.0.123"), "1.21");
    assert_eq!(minecraft_version_from_id("neoforge-20.4.201"), "1.20.4");
    assert_eq!(minecraft_version_from_id(" 1.21.4 "), "1.21.4");

    assert_eq!(required_java_major("1.16.5"), 8);
    assert_eq!(required_java_major("fabric-1.16.5-0.16.0"), 8);
    assert_eq!(required_java_major("1.17.1"), 16);
    assert_eq!(required_java_major("1.18.2"), 17);
    assert_eq!(required_java_major("1.20.4"), 17);
    assert_eq!(required_java_major("1.20.5"), 21);
    assert_eq!(required_java_major("1.21.4"), 21);
    assert_eq!(required_java_major("neoforge-21.0.123"), 21);
    assert_eq!(required_java_major("26.4.1"), 25);
    assert!(version_compatible("1.8.0_452", "8.0.452+8"));
    assert!(!version_compatible("21.0.5", "8.0.432+6"));
    assert!(validate_full_java_path("relative/java.exe").unwrap().is_absolute());
    assert!(validate_full_java_path("bad\0path").is_err());
}

#[test]
fn java_windows_quoted_path_and_root_candidates() {
    use std::ffi::OsStr;
    let sep = if cfg!(windows) { ';' } else { ':' };
    // A rooted Windows path without a drive ("/") is not absolute on
    // Windows. Use host-native absolute fixtures instead of assuming POSIX
    // root semantics on both platforms.
    let (bin21, bin8, middle, exe, root, expected_root_exe) = if cfg!(windows) {
        (
            r"C:\Program Files\Java\jdk-21\bin",
            r"C:\中文 目录\jdk-8\bin",
            r"C:\Windows\System32",
            r"C:\Program Files\Java 中文\jdk-21\bin\java.exe",
            r"C:\",
            r"C:\bin\java.exe",
        )
    } else {
        (
            "/C/Program Files/Java/jdk-21/bin",
            "/C/中文 目录/jdk-8/bin",
            "/usr/bin",
            "/C/Program Files/Java 中文/jdk-21/bin/java.exe",
            "/",
            "/bin/java",
        )
    };
    let raw = format!("\"{bin21}\"{sep}{middle}{sep}\"{bin8}\"");
    let entries = normalize_path_entries(OsStr::new(&raw));
    assert_eq!(entries.len(), 3);
    assert!(entries.iter().all(|entry| entry.is_absolute()));
    assert_eq!(entries[0], Path::new(bin21));
    assert_eq!(entries[1], Path::new(middle));
    assert_eq!(entries[2], Path::new(bin8));

    assert!(Path::new(root).is_absolute());
    let root_exe = candidate_java_exe(Path::new(root), cfg!(windows));
    assert!(root_exe.is_absolute());
    assert_eq!(root_exe, Path::new(expected_root_exe));

    // Detecting a JAVA_HOME already ending in bin must not append bin twice.
    let expected_bin_exe =
        Path::new(bin21).join(if cfg!(windows) { "java.exe" } else { "java" });
    assert_eq!(
        candidate_java_exe(Path::new(bin21), cfg!(windows)),
        expected_bin_exe
    );
    assert!(expected_bin_exe.is_absolute());

    let spaced = validate_full_java_path(&format!("  \"{exe}\"  ")).unwrap();
    assert!(spaced.is_absolute());
    assert_eq!(spaced, Path::new(exe));
    assert!(spaced.to_string_lossy().contains("Java 中文"));
}

#[cfg(unix)]
#[test]
fn java_real_bounded_process_and_timeout() {
    use std::os::unix::fs::PermissionsExt;
    let root = temp_root("bounded");
    std::fs::create_dir_all(&root).unwrap();
    let ok = root.join("java");
    std::fs::write(
        &ok,
        "#!/bin/sh\nprintf 'openjdk version \"21.0.5\" 2024-10-15\\n64-Bit Server VM\\n' >&2\n",
    )
    .unwrap();
    std::fs::set_permissions(&ok, std::fs::Permissions::from_mode(0o700)).unwrap();
    let http = Arc::new(startrail_core::http::HttpClient::new());
    let adapter = startrail_core::java::DefaultRuntimeAdapter::new(http, JavaHost::default());
    let info = adapter.inspect_java(&ok, "env").unwrap().unwrap();
    assert_eq!(info.major, 21);
    assert_eq!(info.version, "21.0.5");
    assert_eq!(info.architecture, "x64");
    assert_eq!(info.source, "env");
    assert!(info.valid);

    let hang = root.join("hang");
    std::fs::write(&hang, "#!/bin/sh\nexec sleep 30\n").unwrap();
    std::fs::set_permissions(&hang, std::fs::Permissions::from_mode(0o700)).unwrap();
    let start = Instant::now();
    assert!(run_bounded_process(&hang, &[], Duration::from_millis(300), 4096).is_none());
    assert!(start.elapsed() < Duration::from_secs(3));

    // stdout/stderr 双向大输出并发排空，不得因管道写满死锁；超上限返回 None。
    let noisy = root.join("noisy");
    std::fs::write(
        &noisy,
        "#!/bin/sh\ndd if=/dev/zero bs=1024 count=256 2>/dev/null | tr '\\0' 'E' >&2\n \
         dd if=/dev/zero bs=1024 count=256 2>/dev/null | tr '\\0' 'O'\n",
    )
    .unwrap();
    std::fs::set_permissions(&noisy, std::fs::Permissions::from_mode(0o700)).unwrap();
    let start = Instant::now();
    assert!(run_bounded_process(&noisy, &[], Duration::from_secs(3), 64 * 1024).is_none());
    assert!(start.elapsed() < Duration::from_secs(3));

    let small = root.join("small");
    std::fs::write(
        &small,
        "#!/bin/sh\nprintf 'openjdk version \"17.0.10\"\\n' >&2\nprintf '64-Bit Server VM\\n'\n",
    )
    .unwrap();
    std::fs::set_permissions(&small, std::fs::Permissions::from_mode(0o700)).unwrap();
    let out = run_bounded_process(&small, &[], Duration::from_secs(2), 4096).unwrap();
    assert!(out.contains("17.0.10") && out.contains("64-Bit Server VM"));

    // 子进程非零退出即使输出了合法版本横幅也必须拒绝。
    let nonzero = root.join("nonzero");
    std::fs::write(
        &nonzero,
        "#!/bin/sh\nprintf 'openjdk version \"21.0.5\"\\n64-Bit Server VM\\n' >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&nonzero, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(run_bounded_process(&nonzero, &[], Duration::from_secs(2), 4096).is_none());
    assert!(adapter.inspect_java(&nonzero, "env").unwrap().is_none());

    // 禁止相对程序路径（避免 PATH 搜索）与不存在路径。
    assert!(run_bounded_process(Path::new("sh"), &["-c", "exit 0"], Duration::from_secs(2), 4096).is_none());
    assert!(run_bounded_process(&root.join("missing"), &[], Duration::from_secs(2), 4096).is_none());
    assert!(adapter.inspect_java(&root.join("missing"), "env").unwrap().is_none());
    std::fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[test]
fn java_unknown_invalid_and_unsafe_paths() {
    use std::os::unix::fs::PermissionsExt;
    let root = temp_root("paths");
    assert!(validate_full_java_path("").is_err());
    assert!(validate_full_java_path("bad\0path").is_err());
    assert!(validate_full_java_path("bad\npath").is_err());
    assert!(validate_full_java_path(&"x".repeat(1025)).is_err());
    assert!(validate_full_java_path("  \"relative/java.exe\"  ").unwrap().is_absolute());

    let adapter = FixtureAdapter::new(runtime_zip(21, "21.0.5", "jre"));
    let mut host = JavaHost::fixture_windows_x64();
    host.java_home = Some(root.join("no-such-jdk"));
    host.path_entries = Some(vec![root.join("no-such-path")]);
    let (store, _tasks, provider) = fixture_provider(&root, adapter.clone(), host);
    store
        .update_settings(SettingsPatch {
            java_path: Some(root.join("does-not-exist").to_string_lossy().into_owned()),
            ..Default::default()
        })
        .unwrap();
    assert!(provider.detect().unwrap().is_empty());
    let inst = Instance { version_id: "1.20.1".into(), ..Instance::default() };
    let err = provider.select_for_version("1.20.1", &inst).unwrap_err();
    assert!(err.to_string().contains("手工指定的 Java 路径无效"));

    // 指向非法字符的手工路径明确报错，不尝试执行。
    store
        .update_settings(SettingsPatch {
            java_path: Some("bad\0java".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(provider.detect().is_err());

    // 解压暂存目录中的符号链接 java.exe 必须被拒绝。
    let stage = root.join("staging");
    std::fs::create_dir_all(stage.join("jdk-21/bin")).unwrap();
    let real = root.join("real-java");
    std::fs::write(&real, b"#!/bin/sh\nprintf 'openjdk version \"21.0.5\"\\n' >&2\n").unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::os::unix::fs::symlink(&real, stage.join("jdk-21/bin/java.exe")).unwrap();
    assert!(find_staged_java_binary(&stage, true).is_err());
    std::fs::remove_dir_all(&root).unwrap();
}

// ---------------------------------------------------------------------------
// 2. 平台路径扫描、去重与选择优先级
// ---------------------------------------------------------------------------

#[test]
fn java_detect_platform_paths_scan_and_dedup() {
    let root = temp_root("detect");
    let java_home = root.join("JAVA_HOME");
    let path_dir = root.join("PATH");
    let program_files = root.join("Program Files");
    let j21 = write_fake_java(
        &java_home.join("bin"),
        &java_info(21, "21.0.5", "x64"),
        "openjdk version \"21.0.5\"\n64-Bit Server VM",
    );
    // PATH 中为 32 位 Java 8。
    let j8 = write_fake_java(
        &path_dir,
        &java_info(8, "1.8.0_392", "x86"),
        "java version \"1.8.0_392\"\n32-Bit VM",
    );
    //常见供应商目录：Eclipse Adoptium / JDK 17。
    let j17 = write_fake_java(
        &program_files.join("Eclipse Adoptium").join("jdk-17.0.9+9").join("bin"),
        &java_info(17, "17.0.9", "x64"),
        "openjdk version \"17.0.9\"\n64-Bit Server VM",
    );
    // 全局手工路径指向 Java 25（最高优先级）。
    let manual = write_fake_java(
        &root.join("ManualJDK").join("bin"),
        &java_info(25, "25-ea", "x64"),
        "openjdk version \"25-ea\"\n64-Bit Server VM",
    );
    let adapter = FixtureAdapter::new(runtime_zip(21, "21.0.5", "jre"));
    adapt_fake_files(&adapter, &root);
    let mut host = JavaHost::fixture_windows_x64();
    host.java_home = Some(java_home.clone());
    host.path_entries = Some(vec![path_dir.clone()]);
    host.extra_scan_roots = vec![program_files.clone()];
    let (store, _tasks, provider) = fixture_provider(&root, adapter.clone(), host);
    store
        .update_settings(SettingsPatch {
            java_path: Some(root.join("ManualJDK").to_string_lossy().into_owned()),
            ..Default::default()
        })
        .unwrap();

    let detected = provider.detect().unwrap();
    let paths: HashSet<String> = detected.iter().map(|i| i.path.to_ascii_lowercase()).collect();
    assert_eq!(detected.len(), 4, "应检测到 4 个不同路径的 Java");
    assert!(paths.contains(&manual.to_string_lossy().to_ascii_lowercase()));
    assert!(paths.contains(&j21.to_string_lossy().to_ascii_lowercase()));
    assert!(paths.contains(&j8.to_string_lossy().to_ascii_lowercase()));
    assert!(paths.contains(&j17.to_string_lossy().to_ascii_lowercase()));
    assert!(detected.iter().any(|i| i.source == "manual" && i.major == 25));
    assert!(detected.iter().any(|i| i.source == "env" && i.major == 21));
    assert!(detected.iter().any(|i| i.source == "env" && i.major == 8 && i.architecture == "x86"));
    assert!(detected.iter().any(|i| i.source == "common" && i.major == 17));
    // 按主版本降序。
    assert_eq!(detected[0].major, 25);
    assert_eq!(detected[1].major, 21);
    assert_eq!(detected[2].major, 17);
    assert_eq!(detected[3].major, 8);
    // 重复候选去重：JAVA_HOME 与 PATH 指向同一 java 时只报一次。
    assert_eq!(
        candidate_java_exe(&java_home, true),
        java_home.join("bin").join("java.exe")
    );
    assert_eq!(
        candidate_java_exe(&java_home.join("bin"), true),
        java_home.join("bin").join("java.exe")
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn java_selection_manual_priority_and_no_silent_fallback() {
    let root = temp_root("select");
    let adapter = FixtureAdapter::new(runtime_zip(21, "21.0.5", "jre"));
    let j21 = write_fake_java(
        &root.join("jdk21").join("bin"),
        &java_info(21, "21.0.5", "x64"),
        "openjdk version \"21.0.5\"\n64-Bit Server VM",
    );
    let j8 = write_fake_java(
        &root.join("jdk8").join("bin"),
        &java_info(8, "1.8.0_392", "x64"),
        "java version \"1.8.0_392\"\n64-Bit Server VM",
    );
    adapt_fake_files(&adapter, &root);
    let mut host = JavaHost::fixture_windows_x64();
    host.path_entries = Some(vec![root.join("jdk21").join("bin"), root.join("jdk8").join("bin")]);
    let (store, _tasks, provider) = fixture_provider(&root, adapter, host);
    let inst = Instance {
        version_id: "1.20.1".into(),
        ..Instance::default()
    };

    // 无手工路径：1.20.1 需要 Java 17，但只有 21/8 -> 明确拒绝，不以更高主版本替代。
    let err = provider.select_for_version("1.20.1", &inst).unwrap_err();
    assert!(err.to_string().contains("Java 17"));
    assert!(err.to_string().contains("不以更高主版本替代"));

    // 旧版 MC 1.16.5 精确匹配 Java 8，不选 Java 21。
    let old = provider.select_for_version("1.16.5", &inst).unwrap();
    assert_eq!(old.java.unwrap().major, 8);
    assert_eq!(old.java_path.unwrap(), j8.to_string_lossy());

    // 全局手工路径优先于自动检测（哪怕版本更高）。
    store
        .update_settings(SettingsPatch {
            java_path: Some(j21.to_string_lossy().into_owned()),
            ..Default::default()
        })
        .unwrap();
    let chosen = provider.select_for_version("1.16.5", &inst).unwrap();
    assert_eq!(chosen.java_path.unwrap(), j21.to_string_lossy());

    // 实例手工路径优先于全局设置；但太旧的手工 Java 不得静默接受。
    let mut inst_with_manual = inst.clone();
    inst_with_manual.java_path = Some(j8.to_string_lossy().into_owned());
    let err = provider.select_for_version("1.20.1", &inst_with_manual).unwrap_err();
    assert!(err.to_string().contains("需要 Java 17+"));
    assert!(err.to_string().contains("手工指定的 Java 8"));

    // 满足需求的实例手工路径优先于全局设置。
    let mut inst_with_j21 = inst.clone();
    inst_with_j21.java_path = Some(j21.to_string_lossy().into_owned());
    let chosen = provider.select_for_version("1.20.1", &inst_with_j21).unwrap();
    assert_eq!(chosen.java_path.unwrap(), j21.to_string_lossy());

    // 太旧的手工路径：1.20.5 需要 Java 21，手工 Java 8 给出明确原因，绝不静默回退。
    let err = provider.select_for_version("1.20.5", &inst_with_manual).unwrap_err();
    assert!(err.to_string().contains("需要 Java 21+"));
    assert!(err.to_string().contains("手工指定的 Java 8"));

    // 无效/不可执行手工路径：明确报错。
    store
        .update_settings(SettingsPatch {
            java_path: Some(root.join("missing").join("java.exe").to_string_lossy().into_owned()),
            ..Default::default()
        })
        .unwrap();
    let err = provider.select_for_version("1.20.1", &inst).unwrap_err();
    assert!(err.to_string().contains("手工指定的 Java 路径无效"));
    std::fs::remove_dir_all(&root).unwrap();
}

// ---------------------------------------------------------------------------
// 3. 官方元数据校验与 unsafe redirect
// ---------------------------------------------------------------------------

#[test]
fn java_adoptium_metadata_and_redirect_security() {
    let url = adoptium_assets_url(21, "jre").unwrap();
    assert_eq!(
        url,
        "https://api.adoptium.net/v3/assets/latest/21/hotspot?vendor=eclipse&os=windows&architecture=x64&image_type=jre"
    );
    assert!(adoptium_assets_url(7, "jre").is_err());
    assert!(adoptium_assets_url(21, "msi").is_err());

    let sha = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let asset = official_asset(21, "21.0.5+11", "jre", sha, 123_456);
    let release = validate_adoptium_asset(&asset, 21, "jre", DEFAULT_RUNTIME_MAX_DOWNLOAD_BYTES).unwrap();
    assert_eq!(release.version, "21.0.5+11.0.LTS");
    assert_eq!(release.image_type, "jre");
    assert_eq!(release.sha256, sha);
    assert_eq!(release.size, 123_456);

    let asset8 = official_asset(8, "8.0.432+6", "jre", sha, 65_536);
    assert_eq!(validate_adoptium_asset(&asset8, 8, "jre", DEFAULT_RUNTIME_MAX_DOWNLOAD_BYTES).unwrap().version, "8.0.432+6");

    // 篡改任一关键字段必须拒绝。
    let cases: Vec<(String, serde_json::Value)> = vec![
        ("os".into(), serde_json::json!("linux")),
        ("arch".into(), serde_json::json!("aarch64")),
        ("image_type".into(), serde_json::json!("jdk")),
        ("vendor".into(), serde_json::json!("untrusted")),
        ("checksum".into(), serde_json::json!("z".repeat(64))),
        ("size".into(), serde_json::json!(0)),
        ("major".into(), serde_json::json!(17)),
        ("link_host".into(), serde_json::json!("https://evil.example/adoptium/temurin21-binaries/releases/download/jdk-21.0.5%2B11/OpenJDK21U-jre_x64_windows_hotspot_21.0.5_11.zip")),
        ("link_downgrade".into(), serde_json::json!("http://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.5%2B11/OpenJDK21U-jre_x64_windows_hotspot_21.0.5_11.zip")),
        ("link_credentials".into(), serde_json::json!("https://user:pass@github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.5%2B11/OpenJDK21U-jre_x64_windows_hotspot_21.0.5_11.zip")),
        ("link_query".into(), serde_json::json!("https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.5%2B11/OpenJDK21U-jre_x64_windows_hotspot_21.0.5_11.zip?sig=x")),
        ("link_wrong_major".into(), serde_json::json!("https://github.com/adoptium/temurin8-binaries/releases/download/jdk-21.0.5%2B11/OpenJDK21U-jre_x64_windows_hotspot_21.0.5_11.zip")),
        ("name".into(), serde_json::json!("OpenJDK21U-jre_x64_windows_hotspot_evil.zip")),
    ];
    for (label, bad) in cases {
        let mut m = asset.clone();
        match label.as_str() {
            "os" => m["binary"]["os"] = bad,
            "arch" => m["binary"]["architecture"] = bad,
            "image_type" => m["binary"]["image_type"] = bad,
            "vendor" => m["vendor"] = bad,
            "checksum" => m["binary"]["package"]["checksum"] = bad,
            "size" => m["binary"]["package"]["size"] = bad,
            "major" => m["version"]["major"] = bad,
            "link_host" | "link_downgrade" | "link_credentials" | "link_query" | "link_wrong_major" => {
                m["binary"]["package"]["link"] = bad
            }
            "name" => m["binary"]["package"]["name"] = bad,
            _ => unreachable!(),
        }
        assert!(
            validate_adoptium_asset(&m, 21, "jre", DEFAULT_RUNTIME_MAX_DOWNLOAD_BYTES).is_err(),
            "应拒绝篡改的 {label}"
        );
    }

    // 304/404 与下载白名单策略模拟：仅官方主机 + HTTPS，拒绝降级与未知 CDN。
    let policy = official_download_policy();
    assert_eq!(policy.allowed_hosts.as_ref().unwrap().len(), OFFICIAL_DISTRIBUTION_HOSTS.len());
    let github = UrlParts::parse("https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.5%2B11/file.zip").unwrap();
    let (cdn, _) = resolve_safe_redirect(
        &github,
        "https://objects.githubusercontent.com/asset.zip",
        &policy,
    )
    .unwrap();
    assert_eq!(cdn.host, "objects.githubusercontent.com");
    assert!(resolve_safe_redirect(&github, "https://evil.example/asset.zip", &policy).is_err());
    assert!(resolve_safe_redirect(&github, "http://github.com/asset.zip", &policy).is_err());
    assert!(resolve_safe_redirect(&github, "https://u:p@objects.githubusercontent.com/a", &policy).is_err());
    assert!(is_no_asset(&CoreError::Http(format!("{NO_ASSET_SENTINEL}HTTP 404"))));
    assert!(!is_no_asset(&CoreError::Http("HTTP 500".into())));
}

// ---------------------------------------------------------------------------
// 4. 安全 ZIP 解压
// ---------------------------------------------------------------------------

#[test]
fn java_zip_valid_and_hostile_entries() {
    let root = temp_root("zip");
    let cancel = AtomicBool::new(false);
    let valid = runtime_zip(21, "21.0.5", "jre");
    let zip_path = root.join("valid.zip");
    std::fs::write(&zip_path, &valid).unwrap();
    let dest = root.join("extract");
    extract_runtime_zip(&zip_path, &dest, &cancel).unwrap();
    let java = find_staged_java_binary(&dest, true).unwrap();
    assert!(java.ends_with("bin/java.exe"));
    assert_eq!(std::fs::read(&java).unwrap(), b"MZ-fake-windows-java-binary");

    let hostile: Vec<(&str, Vec<u8>)> = vec![
        ("traversal", make_zip(&[("../evil.txt", b"x")])),
        ("absolute", make_zip(&[("/etc/passwd", b"x")])),
        ("drive", make_zip(&[("C:/evil.txt", b"x")])),
        ("backslash", make_zip(&[("jdk-21\\bin\\java.exe", b"x")])),
        ("device", make_zip(&[("CON.txt", b"x")])),
        ("ads", make_zip(&[("jdk-21/bin/java.exe:stream", b"x")])),
        ("dup_case", make_zip(&[("a.txt", b"1"), ("A.TXT", b"2")])),
        ("symlink", make_symlink_zip()),
    ];
    for (label, bytes) in hostile {
        let p = root.join(format!("{label}.zip"));
        std::fs::write(&p, &bytes).unwrap();
        let out = root.join(format!("out-{label}"));
        assert!(
            extract_runtime_zip(&p, &out, &cancel).is_err(),
            "应拒绝恶意 ZIP: {label}"
        );
    }
    for bad in ["../evil", "/abs", "C:/evil", "a\\b", "a:stream", "CON", "a/.."] {
        assert!(validate_runtime_zip_entry_name(bad).is_err(), "应拒绝 {bad}");
    }
    let limits = runtime_zip_limits();
    assert!(limits.max_entries <= 20_000);
    assert!(limits.max_total_bytes <= 2 * 1024 * 1024 * 1024);
    // 解压炸弹防护由共享 ziputil 执行（此处用收紧上限验证行为）。
    let bomb = make_zip(&[("big.bin", &vec![0u8; 128 * 1024])]);
    let tight = startrail_core::ziputil::ZipLimits {
        max_total_bytes: 4096,
        ..runtime_zip_limits()
    };
    assert!(
        startrail_core::ziputil::extract_zip_reader(
            Cursor::new(&bomb),
            &root.join("bomb"),
            None,
            &tight,
            Some(&cancel),
        )
        .is_err()
    );
    std::fs::remove_dir_all(&root).unwrap();
}

// ---------------------------------------------------------------------------
// 5. 显式队列、JDK 回退、安装、复用、managed_list
// ---------------------------------------------------------------------------

#[test]
fn java_ensure_runtime_explicit_queue_jdk_fallback_install_and_reuse() {
    let root = temp_root("install");
    let zip_bytes = runtime_zip(21, "21.0.5", "jdk");
    let sha = digest_bytes(startrail_core::hash::HashAlgorithm::Sha256, &zip_bytes);
    let adapter = FixtureAdapter::new(zip_bytes.clone());
    // JRE 官方 404 -> 仅 JDK 回退。
    adapter.with_no_asset(21, "jre");
    adapter.with_asset(21, "jdk", official_asset(21, "21.0.5+11", "jdk", &sha, zip_bytes.len() as u64));
    adapter.with_java("java.exe", java_info(21, "21.0.5", "x64"));
    let gate = Gate::new();
    // 先用一个门控适配器确认 ensure_runtime 只入队、不预取元数据。
    let gated = FixtureAdapter::new(zip_bytes.clone());
    gated.set_gate(gate.clone());
    gated.with_no_asset(21, "jre");
    gated.with_asset(21, "jdk", official_asset(21, "21.0.5+11", "jdk", &sha, zip_bytes.len() as u64));
    gated.with_java("java.exe", java_info(21, "21.0.5", "x64"));
    let (_gated_store, gated_tasks, gated_provider) = fixture_provider(
        &temp_root("queued"),
        gated,
        JavaHost::fixture_windows_x64(),
    );
    let queued = gated_provider.ensure_runtime(21, None, None).unwrap();
    assert_eq!(queued.kind, TaskKind::Java);
    assert_eq!(queued.target.as_deref(), Some("java-21-win-x64"));
    gate.release();
    let _ = wait_task(&gated_tasks, &queued.id);

    // 正式安装流程（含 apply_to=settings）。
    let (store, tasks, provider) = fixture_provider(&root, adapter.clone(), JavaHost::fixture_windows_x64());
    let task = provider.ensure_runtime(21, Some("settings".to_string()), None).unwrap();
    assert_eq!(task.kind, TaskKind::Java);
    let done = wait_task(&tasks, &task.id);
    assert_eq!(done.status, TaskStatus::Done, "任务标题: {} 错误: {:?}", done.title, done.error);

    let resolution = provider.runtime_result(&task.id).unwrap_or_else(|| panic!("缺少运行时结果，任务标题: {}", done.title));
    assert_eq!(resolution.major, 21);
    assert_eq!(resolution.image_type.as_deref(), Some("jdk"));
    assert!(!resolution.reused);
    let java_path = resolution.java_path.unwrap();
    let java_file = Path::new(&java_path);
    let runtime_root = root.join("runtimes").join("java-21-win-x64");
    assert!(java_file.starts_with(&runtime_root));
    assert!(java_file.ends_with(Path::new("bin").join("java.exe")));
    assert!(java_file.is_file());
    assert_eq!(store.settings().java_path.as_deref(), Some(java_path.as_str()));
    assert_eq!(adapter.metadata_calls(), 2, "JRE 404 + JDK 回退各一次");
    assert_eq!(adapter.download_calls(), 1);

    // managed_list 只列出通过标记与二进制校验的精确版本运行时。
    let managed = provider.managed_list().unwrap();
    assert_eq!(managed.len(), 1);
    assert_eq!(managed[0].major, 21);
    assert_eq!(managed[0].source, "common");
    assert!(java_file.starts_with(Path::new(&managed[0].path)));

    // 再次 ensure_runtime 复用现有安装，不再查询元数据或下载。
    let before_meta = adapter.metadata_calls();
    let before_dl = adapter.download_calls();
    let t2 = provider.ensure_runtime(21, None, None).unwrap();
    let d2 = wait_task(&tasks, &t2.id);
    assert_eq!(d2.status, TaskStatus::Done);
    assert!(provider.runtime_result(&t2.id).unwrap().reused);
    assert_eq!(adapter.metadata_calls(), before_meta);
    assert_eq!(adapter.download_calls(), before_dl);

    // 选择时精确复用托管 Java 21。
    let inst = Instance {
        version_id: "1.21.4".into(),
        ..Instance::default()
    };
    let mut clean_store = store.clone();
    let _ = &mut clean_store;
    // 清除全局手工路径以验证自动复用托管运行时。
    store.update_settings(SettingsPatch { java_path: Some(String::new()), ..Default::default() }).unwrap();
    let selected = provider.select_for_version("1.21.4", &inst).unwrap();
    assert!(selected.reused);
    assert_eq!(selected.java_path.unwrap(), java_path);
    assert_eq!(selected.image_type.as_deref(), Some("jdk"));

    // 无标记或错误标记时 managed_list 拒绝该目录。
    let marker = root.join("runtimes/java-21-win-x64").join(RUNTIME_MARKER);
    std::fs::write(&marker, b"{\"major\":8}").unwrap();
    assert!(provider.managed_list().unwrap().is_empty());
    assert!(discover_managed_runtimes(&store, &JavaHost::fixture_windows_x64(), adapter.as_ref())
        .unwrap()
        .is_empty());
    std::fs::remove_dir_all(&root).unwrap();
}

// ---------------------------------------------------------------------------
// 6. SHA-256 不匹配与失败报告
// ---------------------------------------------------------------------------

#[test]
fn java_checksum_mismatch_reports_failure_and_no_install() {
    let root = temp_root("checksum");
    let good_zip = runtime_zip(21, "21.0.5", "jre");
    let sha = digest_bytes(startrail_core::hash::HashAlgorithm::Sha256, &good_zip);
    let adapter = FixtureAdapter::new(good_zip.clone());
    *adapter.tampered_bytes.lock().unwrap() = Some(b"tampered-zip-content".to_vec());
    adapter.with_asset(21, "jre", official_asset(21, "21.0.5+11", "jre", &sha, good_zip.len() as u64));
    adapter.with_java("java.exe", java_info(21, "21.0.5", "x64"));
    let (_store, tasks, provider) = fixture_provider(&root, adapter, JavaHost::fixture_windows_x64());

    let task = provider.ensure_runtime(21, Some("settings".to_string()), None).unwrap();
    let finished = wait_task(&tasks, &task.id);
    // TaskRunner 返回 Result<()>：失败必须如实进入 TaskInfo.error / Error 状态，
    // 不得显示完成或保留 runtime_result。
    assert_eq!(finished.status, TaskStatus::Error);
    assert!(
        finished.error.as_deref().unwrap_or("").contains("文件校验失败"),
        "错误信息: {:?}",
        finished.error
    );
    assert_eq!(finished.message, "失败");
    assert!(finished.progress < 100.0);
    assert!(provider.runtime_result(&task.id).is_none());
    assert!(!root.join("runtimes/java-21-win-x64").exists());
    if root.join("runtimes").exists() {
        let stage_leftovers: Vec<_> = std::fs::read_dir(root.join("runtimes"))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".stage-"))
            .collect();
        assert!(stage_leftovers.is_empty());
    }
    assert!(root.join("config.json").is_file());
    assert_eq!(
        Store::open(&root).unwrap().settings().java_path,
        None
    );
    std::fs::remove_dir_all(&root).unwrap();
}

// ---------------------------------------------------------------------------
// 7. 取消与保留已有有效运行时
// ---------------------------------------------------------------------------

#[test]
fn java_cancellation_preserves_existing_runtime_and_cleans_staging() {
    let root = temp_root("cancel");
    let zip17 = runtime_zip(17, "17.0.10", "jre");
    let sha17 = digest_bytes(startrail_core::hash::HashAlgorithm::Sha256, &zip17);
    let zip21 = runtime_zip(21, "21.0.5", "jre");
    let sha21 = digest_bytes(startrail_core::hash::HashAlgorithm::Sha256, &zip21);
    let adapter = FixtureAdapter::new(zip17.clone());
    adapter.with_asset(17, "jre", official_asset(17, "17.0.10+7", "jre", &sha17, zip17.len() as u64));
    adapter.with_asset(21, "jre", official_asset(21, "21.0.5+11", "jre", &sha21, zip21.len() as u64));
    adapter.with_zip_for_sha(&sha17, zip17.clone());
    adapter.with_zip_for_sha(&sha21, zip21.clone());
    adapter.with_java("java.exe", java_info(21, "21.0.5", "x64"));
    let (_store, tasks, provider) = fixture_provider(&root, adapter.clone(), JavaHost::fixture_windows_x64());

    // 先安装 Java 17（注入的伪 java 对任意路径均返回 21，因此这里先让 17 返回 17）。
    adapter.with_java("java.exe", java_info(17, "17.0.10", "x64"));
    let t17 = provider.ensure_runtime(17, None, None).unwrap();
    let d17 = wait_task(&tasks, &t17.id);
    assert_eq!(d17.status, TaskStatus::Done, "标题: {}", d17.title);
    let existing_json = std::fs::read_to_string(
        root.join("runtimes/java-17-win-x64").join(RUNTIME_MARKER),
    )
    .unwrap();

    // 让后续 Java 21 下载阻塞，然后取消任务。
    let gate = Gate::new();
    adapter.set_gate(gate.clone());
    adapter.with_java("java.exe", java_info(21, "21.0.5", "x64"));
    let t21 = provider.ensure_runtime(21, None, None).unwrap();
    let gate_deadline = Instant::now() + Duration::from_secs(8);
    while gate.waiters.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < gate_deadline, "等待 Java 21 下载门控超时");
        std::thread::sleep(Duration::from_millis(5));
    }
    let cancel_start = Instant::now();
    assert!(tasks.cancel(&t21.id));
    gate.release();
    let finished = wait_task(&tasks, &t21.id);
    assert_eq!(finished.status, TaskStatus::Cancelled);
    assert!(cancel_start.elapsed() < Duration::from_secs(3), "下载期间取消未及时生效");
    assert!(provider.runtime_result(&t21.id).is_none());
    assert!(!root.join("runtimes/java-21-win-x64").exists());
    assert_eq!(
        std::fs::read_to_string(root.join("runtimes/java-17-win-x64").join(RUNTIME_MARKER)).unwrap(),
        existing_json,
        "已有有效运行时不得受影响"
    );
    let leftovers: Vec<_> = std::fs::read_dir(root.join("runtimes"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".stage-"))
        .collect();
    assert!(leftovers.is_empty());
    std::fs::remove_dir_all(&root).unwrap();
}

// ---------------------------------------------------------------------------
// 8. 每主版本并发共享与任务结果报告
// ---------------------------------------------------------------------------

#[test]
fn java_per_major_concurrency_reuse_and_task_reporting() {
    let root = temp_root("concurrent");
    let zip_bytes = runtime_zip(21, "21.0.5", "jre");
    let sha = digest_bytes(startrail_core::hash::HashAlgorithm::Sha256, &zip_bytes);
    let adapter = FixtureAdapter::new(zip_bytes.clone());
    adapter.with_asset(21, "jre", official_asset(21, "21.0.5+11", "jre", &sha, zip_bytes.len() as u64));
    adapter.with_java("java.exe", java_info(21, "21.0.5", "x64"));
    let gate = Gate::new();
    adapter.set_gate(gate.clone());
    let (_store, tasks, provider) = fixture_provider(&root, adapter.clone(), JavaHost::fixture_windows_x64());

    let t1 = provider.ensure_runtime(21, None, None).unwrap();
    let t2 = provider.ensure_runtime(21, None, None).unwrap();
    let t3 = provider.ensure_runtime(17, None, None).unwrap(); // 不同主版本独立
    let gate_deadline = Instant::now() + Duration::from_secs(8);
    while gate.waiters.load(Ordering::SeqCst) < 2 {
        assert!(Instant::now() < gate_deadline, "等待两个并发门控等待者超时");
        std::thread::sleep(Duration::from_millis(5));
    }
    gate.release();
    let d1 = wait_task(&tasks, &t1.id);
    assert_eq!(d1.status, TaskStatus::Done, "t1 err={:?} title={}", d1.error, d1.title);
    let d2 = wait_task(&tasks, &t2.id);
    assert_eq!(d2.status, TaskStatus::Done, "t2 err={:?} title={}", d2.error, d2.title);
    let d3 = wait_task(&tasks, &t3.id);
    assert_eq!(d3.status, TaskStatus::Error, "17 无官方资产应明确失败");
    assert!(d3.error.as_deref().unwrap_or("").contains("官方 API 未提供 Java 17"));
    assert_eq!(adapter.metadata_calls(), 3, "21 共享一次 JRE 查询；17 无资产触发 JRE+JDK 两次");
    assert_eq!(adapter.download_calls(), 1, "相同主版本共享单次下载");
    let r1 = provider.runtime_result(&t1.id).unwrap();
    let r2 = provider.runtime_result(&t2.id).unwrap();
    assert_eq!(r1.java_path, r2.java_path);
    assert!(!r1.reused && !r2.reused);
    assert_eq!(provider.managed_list().unwrap().len(), 1);
    std::fs::remove_dir_all(&root).unwrap();
}

// ---------------------------------------------------------------------------
// 9. apply_to 身份/所需主版本与变更保护
// ---------------------------------------------------------------------------

#[test]
fn java_apply_to_identity_and_changed_selection_guard() {
    let root = temp_root("apply");
    let zip17 = runtime_zip(17, "17.0.10", "jre");
    let sha17 = digest_bytes(startrail_core::hash::HashAlgorithm::Sha256, &zip17);
    let zip21 = runtime_zip(21, "21.0.5", "jre");
    let sha21 = digest_bytes(startrail_core::hash::HashAlgorithm::Sha256, &zip21);
    let adapter = FixtureAdapter::new(zip17.clone());
    adapter.with_asset(17, "jre", official_asset(17, "17.0.10+7", "jre", &sha17, zip17.len() as u64));
    adapter.with_asset(21, "jre", official_asset(21, "21.0.5+11", "jre", &sha21, zip21.len() as u64));
    adapter.with_zip_for_sha(&sha17, zip17.clone());
    adapter.with_zip_for_sha(&sha21, zip21.clone());
    adapter.with_java("java.exe", java_info(17, "17.0.10", "x64"));
    let (store, tasks, provider) = fixture_provider(&root, adapter.clone(), JavaHost::fixture_windows_x64());

    let inst17 = store
        .create_instance(InstanceCreate {
            name: "MC17".into(),
            version_id: "1.20.1".into(),
            ..Default::default()
        })
        .unwrap();
    let inst21 = store
        .create_instance(InstanceCreate {
            name: "MC21".into(),
            version_id: "1.21.4".into(),
            ..Default::default()
        })
        .unwrap();
    let inst8 = store
        .create_instance(InstanceCreate {
            name: "MC8".into(),
            version_id: "1.16.5".into(),
            ..Default::default()
        })
        .unwrap();

    // 请求主版本与实例所需主版本不符 -> 入队前拒绝。
    assert!(provider.ensure_runtime(21, Some("instance".to_string()), Some(inst8.id.clone())).is_err());
    assert!(provider.ensure_runtime(21, Some("instance".to_string()), None).is_err());

    // 正常应用到实例。
    let t17 = provider.ensure_runtime(17, Some("instance".to_string()), Some(inst17.id.clone())).unwrap();
    let d17 = wait_task(&tasks, &t17.id);
    assert_eq!(d17.status, TaskStatus::Done, "标题: {}", d17.title);
    assert_eq!(store.instance(&inst17.id).unwrap().java_path, provider.runtime_result(&t17.id).unwrap().java_path);

    // 安装期间用户修改了实例 Java 路径 -> 不覆盖新选择。
    let gate = Gate::new();
    adapter.set_gate(gate.clone());
    adapter.with_java("java.exe", java_info(21, "21.0.5", "x64"));
    let t21 = provider.ensure_runtime(21, Some("instance".to_string()), Some(inst21.id.clone())).unwrap();
    let gate_deadline = Instant::now() + Duration::from_secs(8);
    while gate.waiters.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < gate_deadline, "等待实例安装门控超时");
        std::thread::sleep(Duration::from_millis(5));
    }
    store
        .update_instance(InstancePatch {
            id: inst21.id.clone(),
            java_path: Some("D:/custom/jdk21/bin/java.exe".into()),
            ..Default::default()
        })
        .unwrap();
    gate.release();
    let done = wait_task(&tasks, &t21.id);
    assert_eq!(done.status, TaskStatus::Done, "t21 err={:?} title={}", done.error, done.title);
    assert!(done.title.contains("已跳过应用实例"), "标题: {}", done.title);
    assert_eq!(
        store.instance(&inst21.id).unwrap().java_path.as_deref(),
        Some("D:/custom/jdk21/bin/java.exe")
    );
    assert!(provider.runtime_result(&t21.id).is_some());

    // 全局设置同样保护安装期间变更：使用尚未安装的 Java 8 触发真实新下载，
    // 避免复用已安装的 Java 21 而绕过适配器门控。
    store.update_settings(SettingsPatch { java_path: Some(String::new()), ..Default::default() }).unwrap();
    let zip8 = runtime_zip(8, "8.0.432+6", "jre");
    let sha8 = digest_bytes(startrail_core::hash::HashAlgorithm::Sha256, &zip8);
    adapter.with_asset(8, "jre", official_asset(8, "8.0.432+6", "jre", &sha8, zip8.len() as u64));
    adapter.with_zip_for_sha(&sha8, zip8);
    adapter.with_java("java.exe", java_info(8, "1.8.0_432", "x64"));
    let gate2 = Gate::new();
    adapter.set_gate(gate2.clone());
    let t_settings = provider.ensure_runtime(8, Some("settings".to_string()), None).unwrap();
    let gate2_deadline = Instant::now() + Duration::from_secs(8);
    while gate2.waiters.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < gate2_deadline, "等待全局设置安装门控超时");
        std::thread::sleep(Duration::from_millis(5));
    }
    store
        .update_settings(SettingsPatch {
            java_path: Some("D:/user-chosen/java.exe".into()),
            ..Default::default()
        })
        .unwrap();
    gate2.release();
    let done2 = wait_task(&tasks, &t_settings.id);
    assert_eq!(done2.status, TaskStatus::Done, "t8 err={:?} title={}", done2.error, done2.title);
    assert!(done2.title.contains("已跳过应用全局设置"), "标题: {}", done2.title);
    assert_eq!(store.settings().java_path.as_deref(), Some("D:/user-chosen/java.exe"));
    std::fs::remove_dir_all(&root).unwrap();
}

// ---------------------------------------------------------------------------
// 10. 非 Windows x64 宿主拒绝自动安装
// ---------------------------------------------------------------------------

#[test]
fn java_auto_install_rejects_unsupported_host() {
    let root = temp_root("host");
    let adapter = FixtureAdapter::new(runtime_zip(21, "21.0.5", "jre"));
    let mut host = JavaHost::default();
    host.path_entries = Some(Vec::new());
    host.extra_scan_roots = Vec::new();
    if host.is_windows_x64() {
        // 在 Windows x64 上模拟非 Windows 宿主。
        host.os = "linux";
    }
    let (_store, tasks, provider) = fixture_provider(&root, adapter, host);
    let err = provider.ensure_runtime(21, None, None).unwrap_err();
    assert!(matches!(err, CoreError::Unsupported(_)));
    assert!(tasks.list().is_empty());
    std::fs::remove_dir_all(&root).unwrap();
}
