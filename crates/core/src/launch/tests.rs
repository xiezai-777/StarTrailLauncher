//! 启动链路单测：全部使用虚拟数据、fake provider 与 fake spawner，
//! 不访问真实凭据、不发起网络请求、不启动真实 Minecraft。

use super::*;
use crate::model::SettingsPatch;
use crate::contracts::{JavaProvider, LaunchProvider, ManifestProvider};
use crate::model::{JavaRuntimeResolution, TaskInfo, VersionManifest};
use crate::paths::LauncherPaths;
use crate::version::{normalize_arch, normalize_os, rules_allow, OsRule, RuleSpec, VersionContext};
use std::io::{Cursor, Read};
use std::ffi::OsString;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const FAKE_TOKEN: &str = "FAKE_MS_TOKEN_1234567890abcdef";
const FAKE_UUID: &str = "12345678-1234-1234-1234-123456789abc";
const FAKE_XUID: &str = "2535420123456789";
const FAKE_CLIENT_ID: &str = "fake-client-id-0001";

fn temp_root(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "startrail-launch-{tag}-{}-{}",
        std::process::id(),
        ATOMIC_TAG.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&p);
    p
}

static ATOMIC_TAG: AtomicUsize = AtomicUsize::new(0);

struct Fixture {
    root: PathBuf,
    store: Store,
    java_path: PathBuf,
    client_jar: PathBuf,
    lib_jar: PathBuf,
    logging_file: PathBuf,
    auth: StoredAuth,
    refresh_calls: Arc<AtomicUsize>,
}

impl Fixture {
    fn new(tag: &str, version_id: &str, legacy: bool) -> Self {
        let root = temp_root(tag);
        let store = Store::open(&root).unwrap();
        store
            .update_settings(SettingsPatch {
                microsoft_client_id: Some(FAKE_CLIENT_ID.into()),
                ..Default::default()
            })
            .unwrap();
        let paths = store.paths();
        let java_name = if cfg!(windows) { "java.exe" } else { "java" };
        let java_path = paths.java_dir().join("bin").join(java_name);
        std::fs::create_dir_all(java_path.parent().unwrap()).unwrap();
        std::fs::write(&java_path, b"fake-java-file").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&java_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let auth = StoredAuth {
            access_token: FAKE_TOKEN.into(),
            refresh_token: Some("FAKE_REFRESH_TOKEN_987654321".into()),
            username: "TestPlayer".into(),
            uuid: FAKE_UUID.into(),
            xuid: Some(FAKE_XUID.into()),
            expires_at: now_millis() + 3_600_000,
        };
        store.set_auth(auth.clone()).unwrap();
        let mut fx = Self {
            root: root.clone(),
            store,
            java_path,
            client_jar: PathBuf::new(),
            lib_jar: PathBuf::new(),
            logging_file: PathBuf::new(),
            auth,
            refresh_calls: Arc::new(AtomicUsize::new(0)),
        };
        fx.prepare_version(version_id, legacy);
        fx
    }

    fn prepare_version(&mut self, version_id: &str, legacy: bool) {
        let paths = self.store.paths();
        let jar_dir = paths.versions_dir().join(version_id);
        self.client_jar = jar_dir.join(format!("{version_id}.jar"));
        self.lib_jar = paths
            .libraries_dir()
            .join("com")
            .join("example")
            .join("helper")
            .join("1.0")
            .join("helper-1.0.jar");
        self.logging_file = paths
            .assets_dir()
            .join("log_configs")
            .join("client-1.12.xml");
        for f in [&self.client_jar, &self.lib_jar, &self.logging_file] {
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, b"fake").unwrap();
        }
        let natives = jar_dir.join("natives");
        std::fs::create_dir_all(&natives).unwrap();
        let index_name = if legacy { "legacy" } else { "1.20.1" };
        let index = paths.assets_dir().join("indexes").join(format!("{index_name}.json"));
        std::fs::create_dir_all(index.parent().unwrap()).unwrap();
        std::fs::write(index, b"{}").unwrap();
        std::fs::create_dir_all(paths.assets_dir().join("objects")).unwrap();
        if legacy {
            std::fs::create_dir_all(paths.assets_dir().join("virtual").join("legacy")).unwrap();
        }
        let _ = &self.root;
    }

    fn fresh_auth_closure(&self) -> Arc<dyn Fn(&Store) -> Result<StoredAuth> + Send + Sync> {
        let calls = Arc::clone(&self.refresh_calls);
        let auth = self.auth.clone();
        Arc::new(move |store: &Store| {
            calls.fetch_add(1, Ordering::Relaxed);
            store.set_auth(auth.clone())?;
            Ok(auth.clone())
        })
    }

    fn java_info(&self) -> JavaInfo {
        JavaInfo {
            path: self.java_path.to_string_lossy().into_owned(),
            version: "21.0.1".into(),
            major: 21,
            architecture: "x86_64".into(),
            source: "fake".into(),
            valid: true,
        }
    }

    fn fake_java(&self) -> Arc<FakeJavaProvider> {
        Arc::new(FakeJavaProvider {
            info: self.java_info(),
            major: 21,
        })
    }

    fn fake_manifest(&self, version_id: &str, loader: LoaderType, loader_version: Option<&str>, inherits_from: Option<&str>) -> Arc<FakeManifestProvider> {
        Arc::new(FakeManifestProvider {
            installed: vec![InstalledVersion {
                id: version_id.into(),
                loader,
                loader_version: loader_version.map(str::to_owned),
                inherits_from: inherits_from.map(str::to_owned),
                ..Default::default()
            }],
            ..Default::default()
        })
    }

    fn resolver(&self, legacy: bool) -> Arc<dyn VersionResolver> {
        let client_jar = self.client_jar.clone();
        let lib_jar = self.lib_jar.clone();
        let logging_file = self.logging_file.clone();
        let modern_game = vec![
            "--username", "${auth_player_name}",
            "--version", "${version_name}",
            "--gameDirectory", "${game_directory}",
            "--assetsDirectory", "${assets_root}",
            "--assetIndex", "${assets_index_name}",
            "--uuid", "${auth_uuid}",
            "--accessToken", "${auth_access_token}",
            "--userType", "${user_type}",
            "--clientId", "${clientid}",
            "--xuid", "${auth_xuid}",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
        let legacy_game = "--username ${auth_player_name} --version ${version_name} \
            --gameDir ${game_directory} --assetsDir ${assets_root} \
            --assetIndex ${assets_index_name} --uuid ${auth_uuid} \
            --accessToken ${auth_access_token} --userType ${user_type} \
            --userProperties ${auth_user_properties} --gameAssets ${game_assets}"
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        delegate_resolver(move |paths: &LauncherPaths, version_id: &str, _ctx: &LaunchContext| {
            std::fs::create_dir_all(paths.versions_dir().join(version_id).join("natives")).ok();
            // 派生版本继承原版 client jar，与真实 version resolver 的 jar 字段一致。
            let jar_id = if version_id == "1.20.1" || version_id == "1.7.10" {
                version_id.to_owned()
            } else {
                "1.20.1".to_owned()
            };
            Ok(ResolvedLaunchData {
                id: version_id.to_owned(),
                jar_id,
                main_class: "net.minecraft.client.main.Main".into(),
                release_type: "release".into(),
                java_major: Some(17),
                asset_index_name: if legacy { "legacy".into() } else { "1.20.1".into() },
                legacy_assets: legacy,
                assets_id: Some(if legacy { "legacy".into() } else { "1.20.1".into() }),
                logging_argument: Some("-Dlog4j.configurationFile=${path}".into()),
                logging_file: Some(logging_file.clone()),
                game_arguments: if legacy { legacy_game.clone() } else { modern_game.clone() },
                jvm_arguments: vec![
                    "-Djava.library.path=${natives_directory}".into(),
                    "-cp".into(),
                    "${classpath}".into(),
                ],
                classpath: vec![client_jar.clone(), lib_jar.clone()],
                natives_dir: paths.versions_dir().join(version_id).join("natives"),
                chain: vec![version_id.to_owned()],
                metadata_path: None,
            })
        })
    }

    fn service(
        &self,
        resolver: Arc<dyn VersionResolver>,
        java: Arc<dyn JavaProvider>,
        manifest: Arc<dyn ManifestProvider>,
        spawner: Arc<dyn ProcessSpawner>,
    ) -> LauncherService {
        LauncherService::with_spawner(
            java,
            manifest,
            self.fresh_auth_closure(),
            resolver,
            spawner,
        )
    }

    fn instance(&self, version_id: &str) -> Instance {
        Instance {
            id: "TestInst_1".into(),
            name: "虚拟实例".into(),
            version_id: version_id.into(),
            loader: LoaderType::Vanilla,
            memory_mb: 2048,
            window_width: 1280,
            window_height: 720,
            ..Default::default()
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

struct FakeJavaProvider {
    info: JavaInfo,
    major: u32,
}
impl JavaProvider for FakeJavaProvider {
    fn detect(&self) -> Result<Vec<JavaInfo>> { Ok(vec![self.info.clone()]) }
    fn managed_list(&self) -> Result<Vec<JavaInfo>> { Ok(Vec::new()) }
    fn ensure_runtime(&self, _major: u32, _apply: Option<String>, _id: Option<String>) -> Result<TaskInfo> {
        Err(CoreError::Unsupported("fake".into()))
    }
    fn runtime_result(&self, _task_id: &str) -> Option<JavaRuntimeResolution> { None }
    fn select_for_version(&self, _v: &str, _inst: &Instance) -> Result<JavaRuntimeResolution> {
        Ok(JavaRuntimeResolution {
            java: Some(self.info.clone()),
            java_path: Some(self.info.path.clone()),
            major: self.major,
            version: Some(self.info.version.clone()),
            image_type: None,
            reused: true,
        })
    }
}

struct FakeManifestProvider {
    installed: Vec<InstalledVersion>,
    verify_ok: bool,
    verify_issues: Vec<String>,
    verify_calls: Arc<AtomicUsize>,
}

impl Default for FakeManifestProvider {
    fn default() -> Self {
        Self {
            installed: Vec::new(),
            verify_ok: true,
            verify_issues: Vec::new(),
            verify_calls: Arc::new(AtomicUsize::new(0)),
        }
    }
}
impl ManifestProvider for FakeManifestProvider {
    fn fetch_manifest(&self, _force: bool) -> Result<VersionManifest> { Ok(VersionManifest::default()) }
    fn list_installed(&self) -> Result<Vec<InstalledVersion>> { Ok(self.installed.clone()) }
    fn install_version(&self, _v: &str, _l: LoaderType, _lv: Option<String>) -> Result<TaskInfo> {
        Err(CoreError::Unsupported("fake".into()))
    }
    fn verify_version(&self, _v: &str) -> Result<(bool, Vec<String>)> {
        self.verify_calls.fetch_add(1, Ordering::Relaxed);
        Ok((self.verify_ok, self.verify_issues.clone()))
    }
    fn delete_version(&self, _v: &str) -> Result<()> { Ok(()) }
}

struct FakeSpawner {
    commands: Mutex<Vec<Vec<OsString>>>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    exit_code: Option<i32>,
    pid: u32,
    killed: Arc<AtomicBool>,
    spawn_calls: Arc<AtomicUsize>,
}

impl FakeSpawner {
    fn immediate(code: i32, stdout: &[u8], stderr: &[u8]) -> Self {
        Self {
            commands: Mutex::new(Vec::new()),
            stdout: stdout.to_vec(),
            stderr: stderr.to_vec(),
            exit_code: Some(code),
            pid: 4242,
            killed: Arc::new(AtomicBool::new(false)),
            spawn_calls: Arc::new(AtomicUsize::new(0)),
        }
    }
    fn long_running() -> Self {
        Self {
            commands: Mutex::new(Vec::new()),
            stdout: Vec::new(),
            stderr: Vec::new(),
            exit_code: None,
            pid: 5150,
            killed: Arc::new(AtomicBool::new(false)),
            spawn_calls: Arc::new(AtomicUsize::new(0)),
        }
    }
    fn args(&self) -> Vec<Vec<String>> {
        self.commands
            .lock()
            .unwrap()
            .iter()
            .map(|c| c.iter().map(|s| s.to_string_lossy().into_owned()).collect())
            .collect()
    }
}

impl ProcessSpawner for FakeSpawner {
    fn spawn(&self, command: &mut Command, _cwd: &Path) -> std::io::Result<Box<dyn ProcessHandle>> {
        self.spawn_calls.fetch_add(1, Ordering::Relaxed);
        let args: Vec<OsString> = command.get_args().map(|s| s.to_os_string()).collect();
        self.commands.lock().unwrap().push(args);
        Ok(Box::new(FakeHandle {
            pid: self.pid,
            stdout: Some(Box::new(Cursor::new(self.stdout.clone()))),
            stderr: Some(Box::new(Cursor::new(self.stderr.clone()))),
            exited: self.exit_code.is_some(),
            exit_code: self.exit_code.unwrap_or(-1),
            killed: Arc::clone(&self.killed),
        }))
    }
}

struct FakeHandle {
    pid: u32,
    stdout: Option<Box<dyn Read + Send>>,
    stderr: Option<Box<dyn Read + Send>>,
    exited: bool,
    exit_code: i32,
    killed: Arc<AtomicBool>,
}

impl ProcessHandle for FakeHandle {
    fn id(&self) -> u32 { self.pid }
    fn try_wait(&mut self) -> std::io::Result<Option<i32>> {
        if self.exited || self.killed.load(Ordering::Acquire) {
            Ok(Some(if self.killed.load(Ordering::Acquire) { -1 } else { self.exit_code }))
        } else {
            Ok(None)
        }
    }
    fn kill(&mut self) -> std::io::Result<()> {
        self.killed.store(true, Ordering::Release);
        Ok(())
    }
    fn wait(&mut self) -> std::io::Result<i32> {
        Ok(if self.killed.load(Ordering::Acquire) { -1 } else { self.exit_code })
    }
    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> { self.stdout.take() }
    fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>> { self.stderr.take() }
}

fn wait_until(pred: impl Fn() -> bool) {
    let start = Instant::now();
    while !pred() {
        assert!(start.elapsed() < Duration::from_secs(4), "等待fake进程结束超时");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn arg_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

/// 按完整 canonical 路径组件比较实际启动参数中的路径与期望路径：
/// 两侧都必须真实存在且类型一致，Windows 下仅忽略路径组件大小写差异，
/// 不允许只检查文件名/后缀，也不掩盖真实路径错误。
fn assert_exact_existing_path(actual: &str, expected: &Path, expect_dir: bool) {
    let actual_path = Path::new(actual);
    assert!(actual_path.is_absolute(), "路径必须是绝对路径: {actual}");
    let actual_real = actual_path.canonicalize().unwrap_or_else(|e| {
        panic!("实际路径不存在或无法 canonicalize: {actual}: {e}")
    });
    let expected_real = expected.canonicalize().unwrap_or_else(|e| {
        panic!("期望路径不存在或无法 canonicalize: {}: {e}", expected.display())
    });
    if cfg!(windows) {
        let a: Vec<String> = actual_real
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect();
        let e: Vec<String> = expected_real
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect();
        assert_eq!(a, e, "实际路径未指向期望文件: actual={actual}, expected={}", expected.display());
    } else {
        assert_eq!(
            actual_real, expected_real,
            "实际路径未指向期望文件: actual={actual}, expected={}",
            expected.display()
        );
    }
    assert_eq!(
        actual_real.is_dir(),
        expect_dir,
        "路径类型不符: {actual}"
    );
    assert_eq!(
        actual_real.is_file(),
        !expect_dir,
        "路径类型不符: {actual}"
    );
}

#[test]
fn legacy_placeholders_and_single_cp() {
    let fx = Fixture::new("legacy", "1.7.10", true);
    let manifest = fx.fake_manifest("1.7.10", LoaderType::Vanilla, None, None);
    let spawner = Arc::new(FakeSpawner::immediate(0, b"legacy ok\n", b""));
    let svc = fx.service(fx.resolver(true), fx.fake_java(), manifest, spawner.clone());
    let inst = fx.instance("1.7.10");
    let res = svc.launch(&fx.store, &inst, None).unwrap();
    assert!(res.ok);
    let args = spawner.args()[0].clone();
    assert_eq!(args.iter().filter(|a| a.as_str() == "-cp").count(), 1);
    assert_eq!(args.iter().filter(|a| a.starts_with("-Djava.library.path=")).count(), 1);
    let cp = arg_value(&args, "-cp").unwrap();
    assert!(cp.contains(&fx.client_jar.to_string_lossy().to_string()));
    assert!(cp.contains(&fx.lib_jar.to_string_lossy().to_string()));
    assert_eq!(arg_value(&args, "--username"), Some("TestPlayer"));
    let expected_uuid = FAKE_UUID.replace('-', "");
    assert_eq!(arg_value(&args, "--uuid"), Some(expected_uuid.as_str()));
    assert_eq!(arg_value(&args, "--accessToken"), Some(FAKE_TOKEN));
    assert_eq!(arg_value(&args, "--userProperties"), Some("{}"));
    assert_eq!(args.iter().filter(|a| a.as_str() == "--gameAssets").count(), 1);
    let paths = fx.store.paths();
    let expected_assets = paths.assets_dir();
    let expected_legacy = expected_assets.join("virtual").join("legacy");
    assert_eq!(expected_legacy, crate::version::legacy_virtual_dir(&paths).unwrap());
    assert_exact_existing_path(arg_value(&args, "--assetsDir").unwrap(), &expected_assets, true);
    assert_exact_existing_path(arg_value(&args, "--gameAssets").unwrap(), &expected_legacy, true);
    assert!(args.iter().any(|a| a == &format!("-Dlog4j.configurationFile={}", fx.logging_file.display())));
    assert!(args.contains(&"-Xmx2048M".to_string()));
    assert!(args.contains(&"-Xms512M".to_string()));
    assert!(!res.command_preview.unwrap().contains(FAKE_TOKEN));
}

#[test]
fn modern_placeholders_fullscreen_and_no_duplicate_flags() {
    let fx = Fixture::new("modern", "1.20.1", false);
    let manifest = fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None);
    let spawner = Arc::new(FakeSpawner::immediate(0, b"", b""));
    let mut inst = fx.instance("1.20.1");
    inst.fullscreen = true;
    let svc = fx.service(fx.resolver(false), fx.fake_java(), manifest, spawner.clone());
    let res = svc.launch(&fx.store, &inst, None).unwrap();
    assert!(res.ok);
    let args = spawner.args()[0].clone();
    assert_eq!(args.iter().filter(|a| a.as_str() == "-cp").count(), 1);
    assert_eq!(args.iter().filter(|a| a.starts_with("-Djava.library.path=")).count(), 1);
    assert_eq!(args.iter().filter(|a| a.as_str() == "--fullscreen").count(), 1);
    assert_eq!(arg_value(&args, "--clientId"), Some(FAKE_CLIENT_ID));
    assert_eq!(arg_value(&args, "--xuid"), Some(FAKE_XUID));
    assert_eq!(arg_value(&args, "--accessToken"), Some(FAKE_TOKEN));
    assert!(args.iter().all(|a| !a.contains("${")));
    assert!(!res.command_preview.unwrap().contains(FAKE_TOKEN));
}

#[test]
fn native_and_classpath_layout() {
    let fx = Fixture::new("layout", "1.20.1", false);
    let manifest = fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None);
    let spawner = Arc::new(FakeSpawner::immediate(0, b"", b""));
    let svc = fx.service(fx.resolver(false), fx.fake_java(), manifest, spawner.clone());
    svc.launch(&fx.store, &fx.instance("1.20.1"), None).unwrap();
    let args = spawner.args()[0].clone();
    let expected_natives = fx.store.paths().versions_dir().join("1.20.1").join("natives");
    assert!(args.contains(&format!("-Djava.library.path={}", expected_natives.display())));
    let cp = arg_value(&args, "-cp").unwrap();
    let sep = if cfg!(windows) { ';' } else { ':' };
    let entries: Vec<&str> = cp.split(sep).collect();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0], fx.client_jar.to_string_lossy());
    assert_eq!(entries[1], fx.lib_jar.to_string_lossy());
}

#[test]
fn loader_matching_strict_missing_ambiguous_and_derived() {
    let fx = Fixture::new("loader", "1.20.1", false);
    let spawner = Arc::new(FakeSpawner::immediate(0, b"", b""));
    let mut inst = fx.instance("1.20.1");
    inst.loader = LoaderType::Fabric;
    inst.loader_version = Some("0.15.0".into());

    // 仅安装原版：拒绝 loader 实例，不得假装原版。
    let vanilla_only = fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None);
    let svc = fx.service(fx.resolver(false), fx.fake_java(), vanilla_only, spawner.clone());
    assert!(svc.launch(&fx.store, &inst, None).is_err());

    // 两个继承同一原版的 Fabric 派生版本且未指定 loader_version：歧义拒绝。
    let ambiguous = Arc::new(FakeManifestProvider {
        installed: vec![
            InstalledVersion {
                id: "1.20.1-fabric-0.15.0".into(),
                loader: LoaderType::Fabric,
                loader_version: Some("0.15.0".into()),
                inherits_from: Some("1.20.1".into()),
                ..Default::default()
            },
            InstalledVersion {
                id: "1.20.1-fabric-0.16.0".into(),
                loader: LoaderType::Fabric,
                loader_version: Some("0.16.0".into()),
                inherits_from: Some("1.20.1".into()),
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    let mut ambiguous_inst = inst.clone();
    ambiguous_inst.loader_version = None;
    let svc = fx.service(fx.resolver(false), fx.fake_java(), ambiguous, spawner.clone());
    assert!(svc.launch(&fx.store, &ambiguous_inst, None).is_err());

    // 精确指定已安装 derived ID：支持。
    let derived = "1.20.1-fabric-0.15.0";
    let mut derived_inst = inst.clone();
    derived_inst.version_id = derived.into();
    let manifest = fx.fake_manifest(derived, LoaderType::Fabric, Some("0.15.0"), Some("1.20.1"));
    let seen = Arc::new(Mutex::new(String::new()));
    let seen_clone = Arc::clone(&seen);
    let base_resolver = fx.resolver(false);
    let adapter = delegate_resolver(move |p, id, ctx| {
        *seen_clone.lock().unwrap() = id.to_owned();
        base_resolver.resolve(p, id, ctx)
    });
    let svc = fx.service(adapter, fx.fake_java(), manifest, spawner.clone());
    assert!(svc.launch(&fx.store, &derived_inst, None).is_ok());
    assert_eq!(seen.lock().unwrap().as_str(), derived);

    // 基础版本 + 唯一继承派生版本：严格解析为 derived ID。
    let single = fx.fake_manifest(derived, LoaderType::Fabric, Some("0.15.0"), Some("1.20.1"));
    let svc = fx.service(fx.resolver(false), fx.fake_java(), single, spawner);
    assert!(svc.launch(&fx.store, &inst, None).is_ok());
}

#[test]
fn windows_preview_quoting_and_secrets() {
    assert_eq!(command::preview_quote("C:\\Program Files\\Java\\bin\\java.exe", true),
        "\"C:\\Program Files\\Java\\bin\\java.exe\"");
    assert_eq!(command::preview_quote("C:\\dir\\", true), "C:\\dir\\");
    assert_eq!(command::preview_quote("C:\\Program Files\\dir\\", true),
        "\"C:\\Program Files\\dir\\\\\"");
    assert_eq!(command::preview_quote("a\"b", true), "\"a\\\"b\"");
    assert_eq!(command::preview_quote("plain", true), "plain");
    assert_eq!(command::preview_quote("", true), "\"\"");
    assert_eq!(command::preview_quote("a'b", false), "'a'\\''b'");

    let fx = Fixture::new("preview", "1.20.1", false);
    let paths = fx.store.paths().clone();
    let java = fx.java_path.clone();
    let client = fx.client_jar.clone();
    let lib = fx.lib_jar.clone();
    let built = command::build_launch_command(command::BuildInput {
        java_exe: &java,
        resolved: &ResolvedLaunchData {
            id: "1.20.1".into(),
            jar_id: "1.20.1".into(),
            main_class: "net.minecraft.client.main.Main".into(),
            release_type: "release".into(),
            java_major: Some(17),
            asset_index_name: "1.20.1".into(),
            classpath: vec![client.clone(), lib.clone()],
            natives_dir: paths.versions_dir().join("1.20.1").join("natives"),
            game_arguments: vec!["--accessToken".into(), FAKE_TOKEN.into(), "--path".into(), "C:\\Program Files\\My Game".into()],
            jvm_arguments: vec![],
            ..Default::default()
        },
        paths: &paths,
        game_dir: &fx.root,
        instance: &fx.instance("1.20.1"),
        identity: &LaunchIdentity::Microsoft(fx.auth.clone()),
        client_id: FAKE_CLIENT_ID,
        is_windows: true,
    })
    .unwrap();
    assert!(!built.preview.contains(FAKE_TOKEN));
    assert!(built.preview.contains("\"C:\\Program Files\\My Game\""));
    assert!(built.preview.contains("<REDACTED>"));
    let cp = built.args.iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>();
    let cp_value = arg_value(&cp, "-cp").unwrap();
    assert!(cp_value.contains(';'));
}

#[test]
fn missing_placeholder_rejected() {
    let fx = Fixture::new("placeholder", "1.20.1", false);
    let base = fx.resolver(false);
    let bad = delegate_resolver(move |p, id, ctx| {
        let mut r = base.resolve(p, id, ctx)?;
        r.game_arguments.push("--unknown ${not_a_real_placeholder}".into());
        Ok(r)
    });
    let svc = fx.service(bad, fx.fake_java(), fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None),
        Arc::new(FakeSpawner::immediate(0, b"", b"")));
    let err = svc.launch(&fx.store, &fx.instance("1.20.1"), None).unwrap_err();
    assert!(err.to_string().contains("未解析的启动占位符"), "{err}");
}

#[test]
fn missing_files_and_path_traversal_rejected() {
    let fx = Fixture::new("files", "1.20.1", false);
    let manifest = fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None);
    let spawner = Arc::new(FakeSpawner::immediate(0, b"", b""));

    // classpath 文件缺失。
    let missing = fx.store.paths().libraries_dir().join("com/example/missing-1.0.jar");
    let base = fx.resolver(false);
    let r1 = delegate_resolver(move |p, id, ctx| {
        let mut r = base.resolve(p, id, ctx)?;
        r.classpath[1] = missing.clone();
        Ok(r)
    });
    let svc = fx.service(r1, fx.fake_java(), manifest.clone(), spawner.clone());
    let err = svc.launch(&fx.store, &fx.instance("1.20.1"), None).unwrap_err();
    assert!(err.to_string().contains("缺失"), "{err}");

    // classpath 逃逸出 libraries/versions。
    let outside = fx.root.join("outside.jar");
    std::fs::write(&outside, b"evil").unwrap();
    let base = fx.resolver(false);
    let r2 = delegate_resolver(move |p, id, ctx| {
        let mut r = base.resolve(p, id, ctx)?;
        r.classpath.push(outside.clone());
        Ok(r)
    });
    let svc = fx.service(r2, fx.fake_java(), manifest.clone(), spawner.clone());
    let err = svc.launch(&fx.store, &fx.instance("1.20.1"), None).unwrap_err();
    assert!(err.to_string().contains("逃逸"), "{err}");

    // natives 目录不匹配 resolved id。
    let base = fx.resolver(false);
    let r3 = delegate_resolver(move |p, id, ctx| {
        let mut r = base.resolve(p, id, ctx)?;
        r.natives_dir = p.versions_dir().join("other-version").join("natives");
        Ok(r)
    });
    let svc = fx.service(r3, fx.fake_java(), manifest.clone(), spawner.clone());
    assert!(svc.launch(&fx.store, &fx.instance("1.20.1"), None).is_err());

    // logging 文件逃逸出 assets。
    let base = fx.resolver(false);
    let r4 = delegate_resolver(move |p, id, ctx| {
        let mut r = base.resolve(p, id, ctx)?;
        r.logging_file = Some(p.root().join("config.json"));
        Ok(r)
    });
    let svc = fx.service(r4, fx.fake_java(), manifest, spawner);
    assert!(svc.launch(&fx.store, &fx.instance("1.20.1"), None).is_err());
}

#[test]
fn custom_jvm_args_safe_and_dangerous_filtered() {
    let fx = Fixture::new("jvmargs", "1.20.1", false);
    let base = fx.resolver(false);
    // trusted 版本参数保留加载器需要的 --add-opens / --module-path。
    let trusted = delegate_resolver(move |p, id, ctx| {
        let mut r = base.resolve(p, id, ctx)?;
        r.jvm_arguments.extend([
            "--add-opens=java.base/java.lang=ALL-UNNAMED".into(),
            "--add-exports=java.base/sun.security.action=ALL-UNNAMED".into(),
        ]);
        Ok(r)
    });
    let mut inst = fx.instance("1.20.1");
    inst.jvm_args = concat!(
        r#"-Dfoo="bar baz" -XX:+UseG1GC -jar evil.jar -cp /tmp/x "#,
        r#"--module-path /tmp -javaagent:a.jar -Djava.library.path=/tmp @argfile "#,
        r#"com.evil.Main -Djava.class.path=/x -XX:OnError="calc.exe" -XX:+UnlockExperimentalVMOptions"#,
    )
    .into();
    let spawner = Arc::new(FakeSpawner::immediate(0, b"", b""));
    let svc = fx.service(trusted, fx.fake_java(),
        fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None), spawner.clone());
    let res = svc.launch(&fx.store, &inst, None).unwrap();
    let warning = res.warning.unwrap_or_default();
    assert!(warning.contains("已忽略不安全的 JVM 参数"), "{warning}");
    let args = spawner.args()[0].clone();
    assert!(args.contains(&"-Dfoo=bar baz".to_string()));
    assert!(args.contains(&"-XX:+UseG1GC".to_string()));
    assert!(args.contains(&"--add-opens=java.base/java.lang=ALL-UNNAMED".to_string()));
    assert!(args.contains(&"--add-exports=java.base/sun.security.action=ALL-UNNAMED".to_string()));
    assert!(!args.iter().any(|a| a.starts_with("-jar")
        || a.starts_with("@") || a == "com.evil.Main"
        || a.starts_with("-javaagent:") || a.starts_with("--module-path")
        || a == "-Djava.library.path=/tmp"
        || a.starts_with("-Djava.class.path=")
        || a.starts_with("-XX:OnError=")), "dangerous arg leaked: {args:?}");
}

#[test]
fn jvm_tokenizer_quote_backslash_rules() {
    let tokens = command::tokenize_jvm_args(
        r#"-Dfoo="bar baz" -Dquote="a\"b" -Dpath=C:\\dir\\ -Xmx2G"#,
    )
    .unwrap();
    assert_eq!(tokens, vec![
        "-Dfoo=bar baz",
        "-Dquote=a\"b",
        "-Dpath=C:\\dir\\",
        "-Xmx2G",
    ]);
    assert!(command::tokenize_jvm_args("-Dfoo=\"unclosed").is_err());
    assert!(command::tokenize_jvm_args("-Dfoo=bar\ncalc").is_err());
}

#[test]
fn no_auth_and_expired_auth_rejected() {
    let fx = Fixture::new("auth-missing", "1.20.1", false);
    fx.store.clear_auth().unwrap();
    let empty_closure = Arc::new(|_store: &Store| Err(CoreError::Auth("未登录".into())));
    let svc = LauncherService::with_spawner(
        fx.fake_java(),
        fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None),
        empty_closure,
        fx.resolver(false),
        Arc::new(FakeSpawner::immediate(0, b"", b"")),
    );
    assert!(svc.launch(&fx.store, &fx.instance("1.20.1"), None).unwrap_err().to_string().contains("登录"));

    let mut expired = fx.auth.clone();
    expired.expires_at = now_millis().saturating_sub(1000);
    fx.store.set_auth(expired.clone()).unwrap();
    let expired_closure: Arc<dyn Fn(&Store) -> Result<StoredAuth> + Send + Sync> =
        Arc::new(move |s| { let a = expired.clone(); s.set_auth(a.clone())?; Ok(a) });
    let svc = LauncherService::with_spawner(
        fx.fake_java(),
        fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None),
        expired_closure,
        fx.resolver(false),
        Arc::new(FakeSpawner::immediate(0, b"", b"")),
    );
    assert!(svc.launch(&fx.store, &fx.instance("1.20.1"), None).unwrap_err().to_string().contains("过期"));
}

#[test]
fn caller_token_cannot_override_formal_auth() {
    let fx = Fixture::new("auth-token", "1.20.1", false);
    let spawner = Arc::new(FakeSpawner::immediate(0, b"", b""));
    let svc = fx.service(fx.resolver(false), fx.fake_java(),
        fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None), spawner.clone());
    let inst = fx.instance("1.20.1");
    assert!(svc.launch(&fx.store, &inst, Some("ATTACKER_TOKEN_ABCDEF")).is_err());
    assert!(svc.launch(&fx.store, &inst, Some(FAKE_TOKEN)).is_ok());
    wait_until(|| !svc.is_running(&inst.id));
    // 启动时始终调用正式 refresh closure。
    assert_eq!(fx.refresh_calls.load(Ordering::Relaxed), 2);
    let args = spawner.args()[0].clone();
    assert_eq!(arg_value(&args, "--accessToken"), Some(FAKE_TOKEN));
}

#[test]
fn demo_mode_rejected() {
    let fx = Fixture::new("demo", "1.20.1", false);
    fx.store.update_settings(SettingsPatch { demo_mode: Some(true), ..Default::default() }).unwrap();
    let svc = fx.service(fx.resolver(false), fx.fake_java(),
        fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None),
        Arc::new(FakeSpawner::immediate(0, b"", b"")));
    assert!(svc.launch(&fx.store, &fx.instance("1.20.1"), None).unwrap_err().to_string().contains("演示模式"));
}

#[test]
fn logs_secret_redaction_and_bounds() {
    let fx = Fixture::new("logs", "1.20.1", false);
    let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJmYWtlIn0.signaturepart123456";
    let long_line = format!("prefix {} {}", "A".repeat(60_000), FAKE_TOKEN);
    let stdout = format!(
        "normal line\nusing token {FAKE_TOKEN} here\n--accessToken=SECRETVALUE123\nBearer BEARERSECRET999 {jwt}\n{long_line}\n"
    );
    let stderr = "java.lang.Error: failed with XBL3.0 x=2535420123456789;v=1\n";
    let spawner = Arc::new(FakeSpawner::immediate(0, stdout.as_bytes(), stderr.as_bytes()));
    let svc = fx.service(fx.resolver(false), fx.fake_java(),
        fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None), spawner);
    svc.launch(&fx.store, &fx.instance("1.20.1"), None).unwrap();
    wait_until(|| !svc.is_running("TestInst_1"));
    let logs = svc.logs(None, 2000);
    assert!(logs.len() >= 4);
    assert!(logs.len() <= crate::constants::MAX_LOGS);
    let joined = logs.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n");
    assert!(!joined.contains(FAKE_TOKEN), "access token leaked");
    assert!(!joined.contains("SECRETVALUE123"));
    assert!(!joined.contains("BEARERSECRET999"));
    assert!(!joined.contains(jwt));
    assert!(!joined.contains("XBL3.0 x="));
    assert!(logs.iter().all(|l| l.text.chars().count() <= 4000));
    assert!(logs.iter().any(|l| l.source == "stderr" && l.level == "error"));
}

#[test]
fn process_lifecycle_duplicate_stop_exit_and_clear_logs() {
    let fx = Fixture::new("lifecycle", "1.20.1", false);
    let spawner = Arc::new(FakeSpawner::long_running());
    let svc = fx.service(fx.resolver(false), fx.fake_java(),
        fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None), spawner.clone());
    let inst = fx.instance("1.20.1");

    let first = svc.launch(&fx.store, &inst, None).unwrap();
    assert_eq!(first.pid, Some(5150));
    assert!(svc.is_running(&inst.id));
    assert!(svc.status().iter().any(|p| p.running && p.instance_id == inst.id));

    // 禁止重复启动，不产生第二个进程。
    assert!(svc.launch(&fx.store, &inst, None).is_err());
    assert_eq!(spawner.spawn_calls.load(Ordering::Relaxed), 1);

    // stop 不误杀其他实例。
    assert!(!svc.stop("OtherInst"));
    assert!(svc.stop(&inst.id));
    wait_until(|| !svc.is_running(&inst.id));
    assert!(svc.status().iter().any(|p| !p.running && p.exit_code == Some(-1)));

    svc.clear_logs();
    assert!(svc.logs(None, 100).is_empty());
    // clear_logs 不影响最近退出状态。
    assert!(svc.status().iter().any(|p| !p.running));
}

#[test]
fn java_compatibility_and_context_from_jvm() {
    let fx = Fixture::new("java", "1.20.1", false);
    let manifest = fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None);
    let spawner = Arc::new(FakeSpawner::immediate(0, b"", b""));

    let mut invalid = fx.java_info();
    invalid.valid = false;
    let svc = fx.service(fx.resolver(false), Arc::new(FakeJavaProvider { info: invalid, major: 21 }),
        manifest.clone(), spawner.clone());
    assert!(svc.launch(&fx.store, &fx.instance("1.20.1"), None).is_err());

    let mut old = fx.java_info();
    old.major = 8;
    let svc = fx.service(fx.resolver(false), Arc::new(FakeJavaProvider { info: old, major: 8 }),
        manifest.clone(), spawner.clone());
    assert!(svc.launch(&fx.store, &fx.instance("1.20.1"), None).unwrap_err().to_string().contains("Java"));

    let mut weird_arch = fx.java_info();
    weird_arch.architecture = "mips".into();
    let svc = fx.service(fx.resolver(false), Arc::new(FakeJavaProvider { info: weird_arch, major: 21 }),
        manifest.clone(), spawner.clone());
    assert!(svc.launch(&fx.store, &fx.instance("1.20.1"), None).is_err());

    let mut arm = fx.java_info();
    arm.architecture = "aarch64".into();
    let captured = Arc::new(Mutex::new(LaunchContext::for_java("x64").unwrap()));
    let cap_clone = Arc::clone(&captured);
    let base = fx.resolver(false);
    let adapter = delegate_resolver(move |p, id, ctx| {
        *cap_clone.lock().unwrap() = ctx.clone();
        base.resolve(p, id, ctx)
    });
    let svc = fx.service(adapter, Arc::new(FakeJavaProvider { info: arm, major: 21 }), manifest, spawner);
    assert!(svc.launch(&fx.store, &fx.instance("1.20.1"), None).is_ok());
    assert_eq!(captured.lock().unwrap().arch, "arm64");
    assert_eq!(captured.lock().unwrap().os, java_os_token().unwrap());
}

#[test]
fn verify_version_failure_blocks_launch() {
    let fx = Fixture::new("verify", "1.20.1", false);
    let manifest = Arc::new(FakeManifestProvider {
        installed: vec![InstalledVersion { id: "1.20.1".into(), ..Default::default() }],
        verify_ok: false,
        verify_issues: vec!["missing client.jar".into()],
        ..Default::default()
    });
    let calls = Arc::clone(&manifest.verify_calls);
    let svc = fx.service(fx.resolver(false), fx.fake_java(), manifest,
        Arc::new(FakeSpawner::immediate(0, b"", b"")));
    let err = svc.launch(&fx.store, &fx.instance("1.20.1"), None).unwrap_err();
    assert!(err.to_string().contains("完整性校验失败"));
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn game_dir_isolated_shared_and_ambiguous() {
    let fx = Fixture::new("gamedir", "1.20.1", false);
    let manifest = fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None);
    let spawner = Arc::new(FakeSpawner::immediate(0, b"", b""));
    let svc = fx.service(fx.resolver(false), fx.fake_java(), manifest, spawner.clone());
    let mut inst = fx.instance("1.20.1");

    inst.game_dir_mode = "isolated".into();
    assert!(svc.launch(&fx.store, &inst, None).is_ok());
    wait_until(|| !svc.is_running(&inst.id));
    assert_eq!(spawner.args().len(), 1);

    let mut shared = inst.clone();
    shared.game_dir_mode = "shared".into();
    assert!(svc.launch(&fx.store, &shared, None).is_ok());
    wait_until(|| !svc.is_running(&inst.id));

    // 不明确模式：按已存在的共享 mods 目录推断并给出说明。
    std::fs::create_dir_all(fx.store.paths().root().join("mods")).unwrap();
    let mut ambiguous = inst.clone();
    ambiguous.game_dir_mode = "unknown".into();
    let res = svc.launch(&fx.store, &ambiguous, None).unwrap();
    assert!(res.warning.unwrap().contains("不明确"));
    assert_eq!(spawner.args().len(), 3);
}

#[test]
fn logging_config_optional_and_safe() {
    let fx = Fixture::new("logging", "1.20.1", false);
    let base = fx.resolver(false);
    let none = delegate_resolver(move |p, id, ctx| {
        let mut r = base.resolve(p, id, ctx)?;
        r.logging_argument = None;
        r.logging_file = None;
        Ok(r)
    });
    let spawner = Arc::new(FakeSpawner::immediate(0, b"", b""));
    let svc = fx.service(none, fx.fake_java(),
        fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None), spawner.clone());
    svc.launch(&fx.store, &fx.instance("1.20.1"), None).unwrap();
    let args = spawner.args()[0].clone();
    assert!(!args.iter().any(|a| a.starts_with("-Dlog4j.configurationFile=")));

    let base = fx.resolver(false);
    let unsafe_arg = delegate_resolver(move |p, id, ctx| {
        let mut r = base.resolve(p, id, ctx)?;
        r.logging_argument = Some("-Dunsafe=${path}".into());
        Ok(r)
    });
    let svc = fx.service(unsafe_arg, fx.fake_java(),
        fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None), spawner);
    assert!(svc.launch(&fx.store, &fx.instance("1.20.1"), None).is_err());
}

#[test]
fn redaction_before_truncation_and_preview_fail_closed() {
    let long = format!("{}---accessToken={}", "X".repeat(9000), FAKE_TOKEN);
    let safe = process::sanitize_log(&long, &[FAKE_TOKEN.to_owned()]).unwrap();
    assert_eq!(safe, "[日志行过长，已省略]");
    assert!(!safe.contains(FAKE_TOKEN));
    let xbl = redact_launch_text("java.lang.Error: failed with XBL3.0 x=2535420123456789;v=1\n", &[]);
    assert!(xbl.contains("<REDACTED>") && !xbl.contains("XBL3.0 x="), "{xbl}");
    assert!(redact_launch_text("Authorization: Bearer BearerSecret12345", &[])
        .contains("<REDACTED>"));
    assert!(!redact_launch_text("Authorization: Bearer BearerSecret12345", &[])
        .contains("BearerSecret12345"));
}

#[test]
fn legacy_without_classpath_argument_still_sets_cp() {
    let fx = Fixture::new("legacy-cp", "1.7.10", true);
    let base = fx.resolver(true);
    let no_jvm = delegate_resolver(move |p, id, ctx| {
        let mut r = base.resolve(p, id, ctx)?;
        r.jvm_arguments.clear();
        Ok(r)
    });
    let spawner = Arc::new(FakeSpawner::immediate(0, b"", b""));
    let svc = fx.service(no_jvm, fx.fake_java(),
        fx.fake_manifest("1.7.10", LoaderType::Vanilla, None, None), spawner.clone());
    assert!(svc.launch(&fx.store, &fx.instance("1.7.10"), None).is_ok());
    let args = spawner.args()[0].clone();
    assert_eq!(args.iter().filter(|a| a.as_str() == "-cp").count(), 1);
    let cp = arg_value(&args, "-cp").unwrap();
    assert!(cp.contains(&fx.client_jar.to_string_lossy().to_string()));
    assert!(cp.contains(&fx.lib_jar.to_string_lossy().to_string()));
}

#[test]
fn duplicate_classpath_entry_rejected() {
    let fx = Fixture::new("dup-cp", "1.20.1", false);
    let base = fx.resolver(false);
    let dup = delegate_resolver(move |p, id, ctx| {
        let mut r = base.resolve(p, id, ctx)?;
        r.classpath.push(r.classpath[1].clone());
        Ok(r)
    });
    let svc = fx.service(dup, fx.fake_java(),
        fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None),
        Arc::new(FakeSpawner::immediate(0, b"", b"")));
    let err = svc.launch(&fx.store, &fx.instance("1.20.1"), None).unwrap_err();
    assert!(err.to_string().contains("重复条目"), "{err}");
}

#[test]
fn auth_refresh_store_mismatch_rejected() {
    let fx = Fixture::new("auth-mismatch", "1.20.1", false);
    let mut other = fx.auth.clone();
    other.access_token = "OTHER_VALID_TOKEN_1234567890".into();
    let mismatched_closure: Arc<dyn Fn(&Store) -> Result<StoredAuth> + Send + Sync> =
        Arc::new(move |_s| Ok(other.clone()));
    let svc = LauncherService::with_spawner(
        fx.fake_java(),
        fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None),
        mismatched_closure,
        fx.resolver(false),
        Arc::new(FakeSpawner::immediate(0, b"", b"")),
    );
    let err = svc.launch(&fx.store, &fx.instance("1.20.1"), None).unwrap_err();
    assert!(err.to_string().contains("不一致"), "{err}");
}

/// 使用真实 `crate::version` JSON 格式的本地 minimal fixture（无网络、无真实凭据）。
fn write_real_version_fixtures(paths: &LauncherPaths) {
    let vanilla = r#"{
        "id": "1.20.1",
        "type": "release",
        "mainClass": "net.minecraft.client.main.Main",
        "assets": "1.20",
        "assetIndex": {"id": "1.20", "sha1": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "size": 10, "url": "https://example.invalid/idx.json"},
        "downloads": {"client": {"sha1": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "size": 20, "url": "https://example.invalid/1.20.1.jar"}},
        "javaVersion": {"component": "jre-17", "majorVersion": 17},
        "libraries": [
            {"name": "com.example:helper:1.0", "downloads": {"artifact": {"path": "com/example/helper/1.0/helper-1.0.jar", "sha1": "cccccccccccccccccccccccccccccccccccccccc", "size": 4, "url": "https://example.invalid/helper.jar"}}},
            {"name": "org.lwjgl:lwjgl:3.3.3",
             "natives": {"windows": "natives-windows"},
             "downloads": {
               "artifact": {"path": "org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3.jar", "sha1": "dddddddddddddddddddddddddddddddddddddddd", "size": 4, "url": "https://example.invalid/lwjgl.jar"},
               "classifiers": {"natives-windows": {"path": "org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-windows.jar", "sha1": "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee", "size": 4, "url": "https://example.invalid/lwjgl-natives.jar"}}
             }}
        ],
        "arguments": {
            "game": ["--username", "${auth_player_name}", "--version", "${version_name}", "--accessToken", "${auth_access_token}", "--xuid", "${auth_xuid}"],
            "jvm": ["-Djava.library.path=${natives_directory}", "-cp", "${classpath}", "--add-opens=java.base/java.lang=ALL-UNNAMED"]
        },
        "logging": {"client": {"argument": "-Dlog4j.configurationFile=${path}", "file": {"id": "client-1.20.1.xml", "sha1": "ffffffffffffffffffffffffffffffffffffffff", "size": 4, "url": "https://example.invalid/client-1.20.1.xml"}}}
    }"#;
    let derived = r#"{
        "id": "1.20.1-forge-47.2.0",
        "inheritsFrom": "1.20.1",
        "jar": "1.20.1",
        "type": "release",
        "mainClass": "cpw.mods.modlauncher.Launcher",
        "libraries": [
            {"name": "net.minecraftforge:forge:47.2.0", "downloads": {"artifact": {"path": "net/minecraftforge/forge/47.2.0/forge-47.2.0.jar", "sha1": "1111111111111111111111111111111111111111", "size": 4, "url": "https://example.invalid/forge.jar"}}}
        ],
        "arguments": {
            "game": ["--forge", "1"],
            "jvm": ["--add-opens", "java.base/java.lang=ALL-UNNAMED", "--add-exports", "java.base/sun.security.action=ALL-UNNAMED", "-Dforge.logging.console.level=debug"]
        }
    }"#;
    let legacy = r#"{
        "id": "1.7.10",
        "type": "old_release",
        "mainClass": "net.minecraft.client.main.Main",
        "assets": "legacy",
        "assetIndex": {"id": "legacy", "sha1": "2222222222222222222222222222222222222222", "size": 10, "url": "https://example.invalid/legacy.json"},
        "javaVersion": 8,
        "minecraftArguments": "--username ${auth_player_name} --version ${version_name} --gameDir ${game_directory} --assetsDir ${assets_root} --assetIndex ${assets_index_name} --uuid ${auth_uuid} --accessToken ${auth_access_token} --userType ${user_type} --gameAssets ${game_assets}",
        "libraries": [
            {"name": "org.lwjgl:lwjgl:2.9.3", "url": "https://libraries.minecraft.net/", "natives": {"windows": "natives-windows-${arch}"},
             "downloads": {"artifact": {"path": "org/lwjgl/lwjgl/2.9.3/lwjgl-2.9.3.jar", "sha1": "3333333333333333333333333333333333333333", "size": 4, "url": "https://example.invalid/lwjgl2.jar"}}}
        ],
        "logging": {"client": {"argument": "-Dlog4j.configurationFile=${path}", "file": {"id": "client-1.7.10.xml"}}}
    }"#;
    for (id, body) in [
        ("1.20.1", vanilla),
        ("1.20.1-forge-47.2.0", derived),
        ("1.7.10", legacy),
    ] {
        let dir = paths.versions_dir().join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{id}.json")), body).unwrap();
    }
    for id in ["1.20.1", "1.7.10"] {
        let dir = paths.versions_dir().join(id);
        std::fs::write(dir.join(format!("{id}.jar")), b"fake-client").unwrap();
        std::fs::create_dir_all(dir.join("natives")).unwrap();
    }
    std::fs::create_dir_all(paths.versions_dir().join("1.20.1-forge-47.2.0").join("natives")).unwrap();
    for rel in [
        "com/example/helper/1.0/helper-1.0.jar",
        "org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3.jar",
        "net/minecraftforge/forge/47.2.0/forge-47.2.0.jar",
        "org/lwjgl/lwjgl/2.9.3/lwjgl-2.9.3.jar",
    ] {
        let dest = paths.libraries_dir().join(rel);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(dest, b"fake-lib").unwrap();
    }
    let cache = paths.temp_dir().join("native-jars");
    std::fs::create_dir_all(&cache).unwrap();
    for name in ["lwjgl-3.3.3-natives-windows.jar", "lwjgl-2.9.3-natives-windows-64.jar"] {
        std::fs::write(cache.join(name), b"fake-native").unwrap();
    }
    for idx in ["1.20", "legacy"] {
        let dest = paths.assets_dir().join("indexes").join(format!("{idx}.json"));
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(dest, b"{}").unwrap();
    }
    std::fs::create_dir_all(paths.assets_dir().join("objects")).unwrap();
    std::fs::create_dir_all(paths.assets_dir().join("virtual").join("legacy")).unwrap();
    let log_dir = paths.assets_dir().join("log_configs");
    std::fs::create_dir_all(&log_dir).unwrap();
    std::fs::write(log_dir.join("client-1.20.1.xml"), b"<Configuration/>").unwrap();
    std::fs::write(log_dir.join("client-1.7.10.xml"), b"<Configuration/>").unwrap();
}

#[test]
fn real_resolver_adapter_vanilla_and_derived_local_fixture() {
    let root = temp_root("real-adapter");
    let paths = LauncherPaths::new(&root);
    write_real_version_fixtures(&paths);
    let ctx = LaunchContext::for_java("x86_64").unwrap();

    // 真实 minimal vanilla（现代 arguments + log4j + native classifier）。
    let vanilla = resolve_launch_data(&paths, "1.20.1", &ctx).unwrap();
    assert_eq!(vanilla.id, "1.20.1");
    assert_eq!(vanilla.jar_id, "1.20.1");
    assert_eq!(vanilla.main_class, "net.minecraft.client.main.Main");
    assert_eq!(vanilla.release_type, "release");
    assert_eq!(vanilla.java_major, Some(17));
    assert_eq!(vanilla.asset_index_name, "1.20");
    assert_eq!(vanilla.assets_id.as_deref(), Some("1.20"));
    assert!(!vanilla.legacy_assets);
    assert_eq!(vanilla.chain, vec!["1.20.1"]);
    assert_eq!(vanilla.metadata_path, Some(crate::version::version_json_path(&paths, "1.20.1").unwrap()));
    assert_eq!(vanilla.logging_argument.as_deref(), Some("-Dlog4j.configurationFile=${path}"));
    assert_eq!(vanilla.logging_file, Some(paths.assets_dir().join("log_configs/client-1.20.1.xml")));
    assert_eq!(vanilla.natives_dir, crate::version::version_natives_dir(&paths, "1.20.1").unwrap());
    assert_eq!(vanilla.classpath.len(), 3);
    assert_eq!(vanilla.classpath[0], paths.versions_dir().join("1.20.1/1.20.1.jar"));
    assert_eq!(vanilla.classpath[1], paths.libraries_dir().join("com/example/helper/1.0/helper-1.0.jar"));
    assert_eq!(vanilla.classpath[2], paths.libraries_dir().join("org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3.jar"));
    assert!(vanilla.game_arguments.contains(&"--accessToken".to_string()));
    assert!(vanilla.jvm_arguments.contains(&"--add-opens=java.base/java.lang=ALL-UNNAMED".to_string()));

    // 本地派生 Forge 版本：继承原版 JAR/资产/logging，并带有加载器主类与成对 module args。
    let derived = resolve_launch_data(&paths, "1.20.1-forge-47.2.0", &ctx).unwrap();
    assert_eq!(derived.id, "1.20.1-forge-47.2.0");
    assert_eq!(derived.jar_id, "1.20.1");
    assert_eq!(derived.main_class, "cpw.mods.modlauncher.Launcher");
    assert_eq!(derived.chain, vec!["1.20.1", "1.20.1-forge-47.2.0"]);
    assert_eq!(derived.metadata_path, Some(crate::version::version_json_path(&paths, "1.20.1-forge-47.2.0").unwrap()));
    assert_eq!(derived.logging_file, Some(paths.assets_dir().join("log_configs/client-1.20.1.xml")));
    assert_eq!(derived.natives_dir, crate::version::version_natives_dir(&paths, "1.20.1-forge-47.2.0").unwrap());
    assert_eq!(derived.classpath[0], paths.versions_dir().join("1.20.1/1.20.1.jar"));
    assert!(derived.classpath.contains(&paths.libraries_dir().join("net/minecraftforge/forge/47.2.0/forge-47.2.0.jar")));
    assert_eq!(derived.classpath.len(), 4);
    assert!(!derived.classpath.iter().any(|p| p.to_string_lossy().contains("native-jars")));
    assert!(derived.jvm_arguments.contains(&"--add-opens".to_string()));
    assert!(derived.jvm_arguments.contains(&"java.base/java.lang=ALL-UNNAMED".to_string()));
    assert!(derived.game_arguments.contains(&"--forge".to_string()));

    // 旧版 legacy assets + virtual/legacy 与 logging metadata。
    let legacy = resolve_launch_data(&paths, "1.7.10", &ctx).unwrap();
    assert!(legacy.legacy_assets);
    assert_eq!(legacy.asset_index_name, "legacy");
    assert_eq!(legacy.assets_id.as_deref(), Some("legacy"));
    assert_eq!(legacy.java_major, Some(8));
    assert_eq!(legacy.logging_file, Some(paths.assets_dir().join("log_configs/client-1.7.10.xml")));
    assert_eq!(legacy.natives_dir, crate::version::version_natives_dir(&paths, "1.7.10").unwrap());
    assert_eq!(legacy.classpath[0], paths.versions_dir().join("1.7.10/1.7.10.jar"));
    assert_eq!(
        legacy.classpath[1],
        paths.libraries_dir().join("org/lwjgl/lwjgl/2.9.3/lwjgl-2.9.3.jar")
    );
    assert!(legacy.game_arguments.contains(&"--gameAssets".to_string()));
    assert_eq!(
        crate::version::legacy_virtual_dir(&paths).unwrap(),
        paths.assets_dir().join("virtual/legacy")
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn with_resolver_fn_uses_real_adapter_end_to_end() {
    let fx = Fixture::new("e2e-real", "1.20.1", false);
    let paths = fx.store.paths().clone();
    write_real_version_fixtures(&paths);
    let manifest = Arc::new(FakeManifestProvider {
        installed: vec![InstalledVersion {
            id: "1.20.1-forge-47.2.0".into(),
            loader: LoaderType::Forge,
            loader_version: Some("47.2.0".into()),
            inherits_from: Some("1.20.1".into()),
            ..Default::default()
        }],
        ..Default::default()
    });
    let spawner = Arc::new(FakeSpawner::immediate(0, b"forge ok\n", b""));
    let mut inst = fx.instance("1.20.1");
    inst.loader = LoaderType::Forge;
    inst.loader_version = Some("47.2.0".into());
    // 使用 fake spawner 捕获命令，不启动真实 Java/Minecraft；真实 resolver 通过 with_resolver_fn 注入。
    let svc = LauncherService::with_spawner(
        fx.fake_java(),
        manifest.clone(),
        fx.fresh_auth_closure(),
        delegate_resolver(resolve_launch_data),
        spawner.clone(),
    );
    // with_resolver_fn 直接接受真实 resolve_launch_data（不 spawn 进程，仅验证装配）。
    let _real_default = LauncherService::with_resolver_fn(
        fx.fake_java(),
        manifest,
        fx.fresh_auth_closure(),
        resolve_launch_data,
    );
    let res = svc.launch(&fx.store, &inst, None).unwrap();
    let args = spawner.args()[0].clone();
    let main_pos = args.iter().position(|a| a == "cpw.mods.modlauncher.Launcher").unwrap();
    assert!(main_pos > 0 && args[main_pos - 1].contains("1.20.1.jar"));
    assert_eq!(arg_value(&args, "--forge"), Some("1"));
    let opens_pos = args.iter().position(|a| a == "--add-opens").unwrap();
    assert_eq!(args.get(opens_pos + 1).map(String::as_str), Some("java.base/java.lang=ALL-UNNAMED"));
    assert_eq!(args.iter().filter(|a| a.as_str() == "-cp").count(), 1);
    assert_eq!(arg_value(&args, "--forge"), Some("1"));
    let log4j_args: Vec<&str> = args
        .iter()
        .filter(|a| a.starts_with("-Dlog4j.configurationFile="))
        .map(String::as_str)
        .collect();
    assert_eq!(log4j_args.len(), 1, "应只有唯一 -Dlog4j.configurationFile 参数: {args:?}");
    assert_eq!(
        args.iter().filter(|a| a.as_str() == "-Dlog4j.configurationFile").count(),
        0,
        "不应存在无值 log4j 参数: {args:?}"
    );
    let actual_log = log4j_args[0].strip_prefix("-Dlog4j.configurationFile=").unwrap();
    let expected_log = paths.assets_dir().join("log_configs").join("client-1.20.1.xml");
    assert_exact_existing_path(actual_log, &expected_log, false);
    let preview = res.command_preview.unwrap();
    assert!(!preview.contains(FAKE_TOKEN));
    assert!(!preview.contains(FAKE_XUID));
    assert!(!preview.contains(&FAKE_UUID.replace('-', "")));
}

#[test]
fn trusted_paired_jvm_args_and_game_order_preserved() {
    let fx = Fixture::new("paired", "1.20.1", false);
    let base = fx.resolver(false);
    let trusted = delegate_resolver(move |p, id, ctx| {
        let mut r = base.resolve(p, id, ctx)?;
        r.jvm_arguments = vec![
            "--module-path".into(),
            "${library_directory}".into(),
            "-p".into(),
            "mods".into(),
            "--add-opens".into(),
            "java.base/java.lang=ALL-UNNAMED".into(),
            "--add-exports=java.base/sun.security.action=ALL-UNNAMED".into(),
            "--add-opens".into(),
            "java.base/java.lang=ALL-UNNAMED".into(),
            "--add-modules".into(),
            "ALL-MODULE-PATH".into(),
            "--add-reads".into(),
            "ALL-UNNAMED".into(),
            "-cp".into(),
            "${classpath}".into(),
        ];
        r.game_arguments = vec![
            "--repeat".into(),
            "v".into(),
            "--repeat".into(),
            "v".into(),
            "--flag".into(),
            "--flag".into(),
        ];
        Ok(r)
    });
    let spawner = Arc::new(FakeSpawner::immediate(0, b"", b""));
    let svc = fx.service(trusted, fx.fake_java(),
        fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None), spawner.clone());
    svc.launch(&fx.store, &fx.instance("1.20.1"), None).unwrap();
    let args = spawner.args()[0].clone();
    assert_eq!(args.iter().filter(|a| a.as_str() == "-cp").count(), 1);
    let module_pos = args.iter().position(|a| a == "--module-path").unwrap();
    assert_eq!(args[module_pos + 1], fx.store.paths().libraries_dir().to_string_lossy());
    let p_pos = args.iter().position(|a| a == "-p").unwrap();
    assert_eq!(args[p_pos + 1], "mods");
    assert_eq!(args.iter().filter(|a| a.as_str() == "java.base/java.lang=ALL-UNNAMED").count(), 2);
    let game_start = args.iter().position(|a| a == "--repeat").unwrap();
    assert_eq!(
        &args[game_start..],
        &["--repeat", "v", "--repeat", "v", "--flag", "--flag"]
    );
}

#[test]
fn forbidden_trusted_entry_and_invalid_main_class_rejected() {
    let fx = Fixture::new("trusted-bad", "1.20.1", false);
    let base = fx.resolver(false);
    let bad_entry = delegate_resolver(move |p, id, ctx| {
        let mut r = base.resolve(p, id, ctx)?;
        r.jvm_arguments.push("-javaagent:/tmp/evil.jar".into());
        Ok(r)
    });
    let svc = fx.service(bad_entry, fx.fake_java(),
        fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None),
        Arc::new(FakeSpawner::immediate(0, b"", b"")));
    assert!(svc.launch(&fx.store, &fx.instance("1.20.1"), None).is_err());

    let base = fx.resolver(false);
    let bad_main = delegate_resolver(move |p, id, ctx| {
        let mut r = base.resolve(p, id, ctx)?;
        r.main_class = "com.evil.Main;calc.exe".into();
        Ok(r)
    });
    let svc = fx.service(bad_main, fx.fake_java(),
        fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None),
        Arc::new(FakeSpawner::immediate(0, b"", b"")));
    assert!(svc.launch(&fx.store, &fx.instance("1.20.1"), None).is_err());
}

#[test]
fn custom_jvm_allowlist_is_strict_and_warnings_redact_secrets() {
    assert_eq!(
        command::filter_user_jvm_args(r#"-Dfoo="bar baz" -XX:+UseG1GC -XX:MaxGCPauseMillis=50"#).unwrap().0,
        vec!["-Dfoo=bar baz", "-XX:+UseG1GC", "-XX:MaxGCPauseMillis=50"]
    );
    let (_, blocked) = command::filter_user_jvm_args(concat!(
        "-Xlog:gc*=debug:file=evil.log -XX:+UnlockDiagnosticVMOptions ",
        "-Djava.security.properties=/tmp/evil -Djdk.module.path=/tmp ",
        "-Dlog4j.configurationFile=/tmp/evil.xml -Djava.library.path=/tmp ",
        "-jar evil.jar -javaagent:a.jar --module-path /tmp @argfile -cp /tmp/x"
    )).unwrap();
    assert_eq!(blocked.len(), 14, "blocked: {blocked:?}");

    let fx = Fixture::new("strict-jvm", "1.20.1", false);
    let mut inst = fx.instance("1.20.1");
    inst.jvm_args = format!(
        r#"-Dfoo="bar baz" -XX:+UseZGC -Xlog:file={FAKE_TOKEN} -Djdk.attach.allowAttachSelf=true -Djava.security.properties=/tmp/x"#
    );
    let spawner = Arc::new(FakeSpawner::immediate(0, b"", b""));
    let svc = fx.service(fx.resolver(false), fx.fake_java(),
        fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None), spawner.clone());
    let res = svc.launch(&fx.store, &inst, None).unwrap();
    let warning = res.warning.unwrap_or_default();
    assert!(!warning.contains(FAKE_TOKEN), "warning leaked token: {warning}");
    assert!(!warning.contains(FAKE_UUID), "warning leaked uuid: {warning}");
    assert!(!warning.contains(FAKE_XUID), "warning leaked xuid: {warning}");
    assert!(warning.contains("<REDACTED>"), "{warning}");
    let args = spawner.args()[0].clone();
    assert!(args.contains(&"-Dfoo=bar baz".to_string()));
    assert!(args.contains(&"-XX:+UseZGC".to_string()));
    assert!(!args.iter().any(|a| a.starts_with("-Xlog") || a.starts_with("-Djdk") || a.starts_with("-Djava.security")));
    let logs = svc.logs(None, 2000).iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n");
    assert!(!logs.contains(FAKE_TOKEN));
}

#[test]
fn long_line_split_across_chunks_never_leaks_token() {
    struct ChunkedReader {
        data: Vec<u8>,
        pos: usize,
        chunk: usize,
    }
    impl Read for ChunkedReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let end = (self.pos + self.chunk.min(buf.len())).min(self.data.len());
            let n = end - self.pos;
            buf[..n].copy_from_slice(&self.data[self.pos..end]);
            self.pos = end;
            Ok(n)
        }
    }
    struct ChunkSpawner {
        bytes: Vec<u8>,
    }
    impl ProcessSpawner for ChunkSpawner {
        fn spawn(&self, _command: &mut Command, _cwd: &Path) -> std::io::Result<Box<dyn ProcessHandle>> {
            Ok(Box::new(FakeHandle {
                pid: 9001,
                stdout: Some(Box::new(ChunkedReader { data: self.bytes.clone(), pos: 0, chunk: 7 })),
                stderr: None,
                exited: true,
                exit_code: 0,
                killed: Arc::new(AtomicBool::new(false)),
            }))
        }
    }
    let mut bytes = b"ok line\n".to_vec();
    bytes.extend(format!("{} {FAKE_TOKEN}\n", "A".repeat(70_000)).as_bytes());
    bytes.extend(format!("prefix {FAKE_TOKEN} suffix\n").as_bytes());
    bytes.extend(b"[normal token line] \"accessToken\":\"SECRETVALUE987\"\n");
    bytes.extend(b"final line\n");

    let fx = Fixture::new("chunks", "1.20.1", false);
    let svc = fx.service(
        fx.resolver(false),
        fx.fake_java(),
        fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None),
        Arc::new(ChunkSpawner { bytes }),
    );
    svc.launch(&fx.store, &fx.instance("1.20.1"), None).unwrap();
    wait_until(|| !svc.is_running("TestInst_1"));
    let texts = svc.logs(None, 2000).iter().map(|l| l.text.clone()).collect::<Vec<_>>();
    let joined = texts.join("\n");
    assert!(!joined.contains(FAKE_TOKEN), "token leaked across chunks");
    assert!(!joined.contains("FAKE_MS_TO"), "token prefix leaked in overlong line");
    assert!(!joined.contains("SECRETVALUE987"));
    assert!(joined.contains("ok line") && joined.contains("final line"));
    assert!(texts.iter().any(|t| t.contains("[日志行过长，已省略]")));
    assert!(texts.iter().any(|t| t.contains("<REDACTED>") && t.contains("prefix")));
}

#[cfg(unix)]
#[test]
fn real_spawner_sanitizes_env_and_takes_pipes() {
    let mut cmd = Command::new("env");
    cmd.env("JAVA_TOOL_OPTIONS", "-Dinjected=true")
        .env("_JAVA_OPTIONS", "-Xlog:file=/tmp/x")
        .env("JDK_JAVA_OPTIONS", "--add-exports=java.base/x=ALL-UNNAMED")
        .env("CLASSPATH", "/tmp/evil.jar")
        .env("LOG4J_CONFIGURATION_FILE", "/tmp/evil.xml");
    let mut handle = RealSpawner.spawn(&mut cmd, &std::env::temp_dir()).unwrap();
    assert!(handle.id() > 0);
    let mut stdout = String::new();
    handle.take_stdout().unwrap().read_to_string(&mut stdout).unwrap();
    assert!(handle.take_stderr().is_some());
    assert_eq!(handle.wait().unwrap(), 0);
    for var in [
        "JAVA_TOOL_OPTIONS", "_JAVA_OPTIONS", "JDK_JAVA_OPTIONS",
        "CLASSPATH", "LOG4J_CONFIGURATION_FILE",
    ] {
        assert!(!stdout.lines().any(|l| l.starts_with(&format!("{var}="))), "leaked {var}");
    }
}

#[test]
fn fake_handle_captures_streams_exit_and_stop() {
    let fx = Fixture::new("fake-io", "1.20.1", false);
    let spawner = Arc::new(FakeSpawner::immediate(42, b"stdout text\n", b"stderr text\n"));
    let svc = fx.service(fx.resolver(false), fx.fake_java(),
        fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None), spawner.clone());
    svc.launch(&fx.store, &fx.instance("1.20.1"), None).unwrap();
    wait_until(|| !svc.is_running("TestInst_1"));
    let logs = svc.logs(None, 100);
    assert!(logs.iter().any(|l| l.source == "stdout" && l.text.contains("stdout text")));
    assert!(logs.iter().any(|l| l.source == "stderr" && l.text.contains("stderr text")));
    assert!(svc.status().iter().any(|p| !p.running && p.exit_code == Some(42)));

    let spawner = Arc::new(FakeSpawner::long_running());
    let svc = fx.service(fx.resolver(false), fx.fake_java(),
        fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None), spawner.clone());
    svc.launch(&fx.store, &fx.instance("1.20.1"), None).unwrap();
    assert!(svc.stop("TestInst_1"));
    assert!(spawner.killed.load(Ordering::Acquire));
    wait_until(|| !svc.is_running("TestInst_1"));
    assert!(svc.status().iter().any(|p| !p.running && p.exit_code == Some(-1)));
}

#[test]
fn context_tokens_match_version_rules() {
    for (raw, expected) in [
        ("x86_64", "x64"), ("amd64", "x64"), ("64", "x64"),
        ("x86", "x86"), ("ia32", "x86"), ("i686", "x86"), ("32", "x86"),
        ("aarch64", "arm64"), ("arm64", "arm64"),
    ] {
        let ctx = LaunchContext::for_java(raw).unwrap();
        assert_eq!(ctx.arch, expected, "raw={raw}");
        assert_eq!(normalize_arch(&ctx.arch), expected);
        assert_eq!(to_version_context(&ctx).arch, expected);
    }
    assert!(java_arch_token("mips").is_err());
    let ctx = LaunchContext::for_java("x86_64").unwrap();
    assert_eq!(ctx.os, normalize_os(std::env::consts::OS));
    assert_eq!(to_version_context(&ctx).os, ctx.os);
    // x86/x64/arm64 与 version.rs 的规则保持一致（Windows ARM64 可匹配 x64 原生库）。
    let x64_rule = [RuleSpec {
        action: "allow".into(),
        os: Some(OsRule { name: Some("windows".into()), arch: Some("x64".into()), ..Default::default() }),
        ..Default::default()
    }];
    let mut win = ctx.clone();
    win.os = "windows".into();
    win.arch = "x64".into();
    assert!(rules_allow(&x64_rule, &to_version_context(&win)));
    win.arch = "x86".into();
    assert!(!rules_allow(&x64_rule, &to_version_context(&win)));
    win.arch = "arm64".into();
    assert!(rules_allow(&x64_rule, &to_version_context(&win)));
    // Windows 版本上下文不得为空导致 os.version 正则规则恒 false。
    #[cfg(windows)]
    {
        assert!(!ctx.os_version.is_empty(), "RtlGetVersion 应返回真实 Windows 版本");
        let regex_rule = [RuleSpec {
            action: "allow".into(),
            os: Some(OsRule {
                name: Some("windows".into()),
                version: Some(r"^\d+\.\d+\.\d+".into()),
                ..Default::default()
            }),
            ..Default::default()
        }];
        assert!(rules_allow(&regex_rule, &to_version_context(&win)));
    }
    #[cfg(not(windows))]
    {
        assert!(ctx.os_version.is_empty() || crate::version::regex_is_match(r"^[0-9]+", &ctx.os_version));
    }
    let _ = VersionContext::default();
}

#[test]
fn offline_launch_captures_real_build_args_without_microsoft_auth() {
    let fx = Fixture::new("offline-args", "1.20.1", false);
    let secrets_path = fx.store.paths().root().join("secrets.json");
    let secrets_before = std::fs::read(&secrets_path).unwrap();
    let profile = fx.store.create_offline_profile("Steve").unwrap();
    assert_eq!(profile.uuid, "5627dd98-e6be-3c21-b8a8-e92344183641");
    assert_eq!(
        LaunchIdentity::from_store(&fx.store).unwrap(),
        LaunchIdentity::Offline(profile.clone())
    );

    let auth_calls = Arc::new(AtomicUsize::new(0));
    let guard = Arc::clone(&auth_calls);
    let forbid_ms_auth: Arc<dyn Fn(&Store) -> Result<StoredAuth> + Send + Sync> =
        Arc::new(move |_| {
            guard.fetch_add(1, Ordering::Relaxed);
            Err(CoreError::Auth("离线分支不得调用微软认证".into()))
        });
    let spawner = Arc::new(FakeSpawner::immediate(0, b"offline ok\n", b""));
    let manifest = fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None);
    let verify_calls = Arc::clone(&manifest.verify_calls);
    let svc = LauncherService::with_spawner(
        fx.fake_java(),
        manifest,
        forbid_ms_auth,
        fx.resolver(false),
        spawner.clone(),
    );

    let res = svc.launch(&fx.store, &fx.instance("1.20.1"), None).unwrap();
    assert!(res.ok);
    assert_eq!(res.pid, Some(4242));
    assert_eq!(auth_calls.load(Ordering::Relaxed), 0, "离线分支绝不能触发 auth_refresh");
    assert_eq!(spawner.spawn_calls.load(Ordering::Relaxed), 1);
    assert_eq!(verify_calls.load(Ordering::Relaxed), 1, "真实版本完整性校验仍须执行");
    assert_eq!(std::fs::read(&secrets_path).unwrap(), secrets_before, "不得写入假认证数据");
    assert_eq!(fx.store.get_auth(), Some(fx.auth.clone()), "正版凭据保持不变");

    let args = spawner.args()[0].clone();
    assert_eq!(arg_value(&args, "--username"), Some("Steve"));
    assert_eq!(arg_value(&args, "--uuid"), Some("5627dd98e6be3c21b8a8e92344183641"));
    assert_eq!(arg_value(&args, "--accessToken"), Some(""), "离线不得构造伪造访问令牌");
    assert_eq!(arg_value(&args, "--userType"), Some("legacy"));
    assert_eq!(arg_value(&args, "--clientId"), Some(""));
    assert_eq!(arg_value(&args, "--xuid"), Some(""));
    assert!(!args.iter().any(|a| a == FAKE_TOKEN || a == FAKE_CLIENT_ID || a == FAKE_XUID || a == FAKE_UUID));
    let preview = res.command_preview.unwrap();
    assert!(!preview.contains(FAKE_TOKEN));
    assert!(!preview.contains(FAKE_CLIENT_ID));

    wait_until(|| !svc.is_running("TestInst_1"));
    // 离线分支拒绝调用方传入令牌，防止第三方 auth 注入。
    let err = svc.launch(&fx.store, &fx.instance("1.20.1"), Some(FAKE_TOKEN)).unwrap_err();
    assert!(matches!(err, CoreError::Auth(_)));
    assert_eq!(spawner.spawn_calls.load(Ordering::Relaxed), 1);
    assert_eq!(auth_calls.load(Ordering::Relaxed), 0);
}

#[test]
fn offline_launch_reports_missing_game_and_java_errors() {
    let fx = Fixture::new("offline-errors", "1.20.1", false);
    fx.store.create_offline_profile("Steve").unwrap();
    let spawner = Arc::new(FakeSpawner::immediate(0, b"", b""));
    let svc = LauncherService::with_spawner(
        fx.fake_java(),
        fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None),
        Arc::new(|_| Err(CoreError::Auth("离线分支不得调用微软认证".into()))),
        fx.resolver(false),
        spawner.clone(),
    );

    // 缺 client jar：真实文件完整性检查拒绝启动，不假装进入游戏。
    std::fs::remove_file(&fx.client_jar).unwrap();
    let err = svc.launch(&fx.store, &fx.instance("1.20.1"), None).unwrap_err();
    assert!(matches!(err, CoreError::Path(_)), "expected Path error, got {err:?}");
    assert!(err.to_string().contains("缺失"), "{err}");
    assert_eq!(spawner.spawn_calls.load(Ordering::Relaxed), 0);

    // 恢复游戏文件但 Java 无效：真实 Java 校验拒绝启动。
    std::fs::write(&fx.client_jar, b"fake").unwrap();
    let bad_java = Arc::new(FakeJavaProvider {
        info: JavaInfo { valid: false, ..fx.java_info() },
        major: 21,
    });
    let svc_bad_java = LauncherService::with_spawner(
        bad_java,
        fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None),
        Arc::new(|_| Err(CoreError::Auth("离线分支不得调用微软认证".into()))),
        fx.resolver(false),
        spawner.clone(),
    );
    let err = svc_bad_java.launch(&fx.store, &fx.instance("1.20.1"), None).unwrap_err();
    assert!(err.to_string().contains("Java"), "{err}");
    assert_eq!(spawner.spawn_calls.load(Ordering::Relaxed), 0);
}

#[test]
fn switching_back_to_microsoft_restores_original_online_auth_path() {
    let fx = Fixture::new("offline-to-online", "1.20.1", false);
    let secrets_path = fx.store.paths().root().join("secrets.json");
    let secrets_before = std::fs::read(&secrets_path).unwrap();
    let original_auth = fx.store.get_auth().expect("fixture has online auth");
    fx.store.create_offline_profile("Steve").unwrap();
    fx.store.select_microsoft_account().unwrap();
    // Switching identity alone must not touch the credential file.
    assert_eq!(std::fs::read(&secrets_path).unwrap(), secrets_before);
    assert!(LaunchIdentity::from_store(&fx.store).unwrap().is_offline() == false);

    let spawner = Arc::new(FakeSpawner::immediate(0, b"online ok\n", b""));
    let svc = fx.service(fx.resolver(false), fx.fake_java(),
        fx.fake_manifest("1.20.1", LoaderType::Vanilla, None, None), spawner.clone());
    let res = svc.launch(&fx.store, &fx.instance("1.20.1"), Some(FAKE_TOKEN)).unwrap();
    assert!(res.ok);
    assert_eq!(fx.refresh_calls.load(Ordering::Relaxed), 1, "切回微软必须走原 auth 路径");
    assert_eq!(fx.store.get_auth(), Some(fx.auth.clone()), "原 access token 未被抹除");
    // The mock refresh deliberately rewrites the same auth; DPAPI produces new
    // randomized ciphertext. Verify persisted semantic equality on reopen.
    let reopened = Store::open(fx.store.paths().root()).unwrap();
    assert_eq!(reopened.get_auth(), Some(original_auth));
    let args = spawner.args()[0].clone();
    assert_eq!(arg_value(&args, "--username"), Some("TestPlayer"));
    assert_eq!(arg_value(&args, "--accessToken"), Some(FAKE_TOKEN));
    assert_eq!(arg_value(&args, "--userType"), Some("msa"));
    assert_eq!(arg_value(&args, "--clientId"), Some(FAKE_CLIENT_ID));
    assert_eq!(arg_value(&args, "--xuid"), Some(FAKE_XUID));
}

#[test]
fn launch_identity_debug_redacts_auth_secrets() {
    let fx = Fixture::new("identity-debug", "1.20.1", false);
    let online = LaunchIdentity::from_store(&fx.store).unwrap();
    let dbg = format!("{online:?}");
    assert!(dbg.contains("LaunchIdentity::Microsoft"));
    assert!(dbg.contains("TestPlayer"));
    assert!(dbg.contains("<REDACTED>"));
    for secret in [FAKE_TOKEN, "FAKE_REFRESH_TOKEN_987654321", FAKE_XUID] {
        assert!(!dbg.contains(secret), "LaunchIdentity Debug 泄露了凭据片段");
    }
    let profile = fx.store.create_offline_profile("Steve").unwrap();
    let offline = LaunchIdentity::from_store(&fx.store).unwrap();
    assert_eq!(offline, LaunchIdentity::Offline(profile));
    let dbg = format!("{offline:?}");
    assert!(dbg.contains("LaunchIdentity::Offline"));
    assert!(dbg.contains("Steve"));
    assert!(dbg.contains("5627dd98-e6be-3c21-b8a8-e92344183641"));
    assert!(!dbg.contains(FAKE_TOKEN));
    assert!(!dbg.contains("FAKE_REFRESH_TOKEN_987654321"));
}
