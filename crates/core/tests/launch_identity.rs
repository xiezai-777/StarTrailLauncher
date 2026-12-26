//! 公开核心 API 的离线身份集成自检：不使用内部测试夹具、不访问网络或个人账号。

use startrail_core::config::{InstanceCreate, Store};
use startrail_core::contracts::{JavaProvider, LaunchProvider, ManifestProvider};
use startrail_core::error::{CoreError, Result};
use startrail_core::launch::{
    delegate_resolver, LaunchContext, LaunchIdentity, LauncherService, ProcessHandle,
    ProcessSpawner, ResolvedLaunchData,
};
use startrail_core::model::{
    AccountMode, InstalledVersion, Instance, JavaInfo, JavaRuntimeResolution, LoaderType,
    StoredAuth, TaskInfo, VersionManifest,
};
use startrail_core::paths::LauncherPaths;
use std::ffi::OsString;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

struct FixedJava(PathBuf);
impl JavaProvider for FixedJava {
    fn detect(&self) -> Result<Vec<JavaInfo>> { Ok(Vec::new()) }
    fn managed_list(&self) -> Result<Vec<JavaInfo>> { Ok(Vec::new()) }
    fn ensure_runtime(&self, _major: u32, _apply: Option<String>, _id: Option<String>) -> Result<TaskInfo> {
        Err(CoreError::Unsupported("test".into()))
    }
    fn runtime_result(&self, _task_id: &str) -> Option<JavaRuntimeResolution> { None }
    fn select_for_version(&self, _v: &str, _inst: &Instance) -> Result<JavaRuntimeResolution> {
        Ok(JavaRuntimeResolution {
            java: Some(JavaInfo {
                path: self.0.to_string_lossy().into_owned(),
                version: "21.0.1".into(),
                major: 21,
                architecture: "x86_64".into(),
                source: "test".into(),
                valid: true,
            }),
            major: 21,
            ..Default::default()
        })
    }
}

struct FixedManifest;
impl ManifestProvider for FixedManifest {
    fn fetch_manifest(&self, _force: bool) -> Result<VersionManifest> { Ok(VersionManifest::default()) }
    fn list_installed(&self) -> Result<Vec<InstalledVersion>> {
        Ok(vec![InstalledVersion { id: "1.20.1".into(), ..Default::default() }])
    }
    fn install_version(&self, _v: &str, _l: LoaderType, _lv: Option<String>) -> Result<TaskInfo> {
        Err(CoreError::Unsupported("test".into()))
    }
    fn verify_version(&self, _v: &str) -> Result<(bool, Vec<String>)> { Ok((true, Vec::new())) }
    fn delete_version(&self, _v: &str) -> Result<()> { Ok(()) }
}

struct CapturingSpawner {
    args: Mutex<Vec<Vec<OsString>>>,
    calls: AtomicUsize,
}
impl ProcessSpawner for CapturingSpawner {
    fn spawn(&self, command: &mut Command, _cwd: &Path) -> std::io::Result<Box<dyn ProcessHandle>> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.args.lock().unwrap().push(command.get_args().map(|a| a.to_os_string()).collect());
        Ok(Box::new(NoopHandle))
    }
}
struct NoopHandle;
impl ProcessHandle for NoopHandle {
    fn id(&self) -> u32 { 7777 }
    fn try_wait(&mut self) -> std::io::Result<Option<i32>> { Ok(Some(0)) }
    fn kill(&mut self) -> std::io::Result<()> { Ok(()) }
    fn wait(&mut self) -> std::io::Result<i32> { Ok(0) }
    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> { Some(Box::new(Cursor::new(Vec::new()))) }
    fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>> { Some(Box::new(Cursor::new(Vec::new()))) }
}

fn test_resolver(paths: &LauncherPaths, version_id: &str, _ctx: &LaunchContext) -> Result<ResolvedLaunchData> {
    Ok(ResolvedLaunchData {
        id: version_id.to_owned(),
        jar_id: "1.20.1".into(),
        main_class: "net.minecraft.client.main.Main".into(),
        release_type: "release".into(),
        java_major: Some(17),
        asset_index_name: "1.20.1".into(),
        game_arguments: vec![
            "--username".into(), "${auth_player_name}".into(),
            "--uuid".into(), "${auth_uuid}".into(),
            "--accessToken".into(), "${auth_access_token}".into(),
            "--userType".into(), "${user_type}".into(),
        ],
        classpath: vec![paths.versions_dir().join("1.20.1").join("1.20.1.jar")],
        natives_dir: paths.versions_dir().join(version_id).join("natives"),
        ..Default::default()
    })
}

#[test]
fn public_offline_identity_and_launch_contract() {
    let root = std::env::temp_dir().join(format!("startrail-public-offline-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let store = Store::open(&root).unwrap();

    // 准备真实本地文件占位，确保走完整文件完整性检查。
    let java = store.paths().java_dir().join("bin").join(if cfg!(windows) { "java.exe" } else { "java" });
    let client = store.paths().versions_dir().join("1.20.1").join("1.20.1.jar");
    let natives = store.paths().versions_dir().join("1.20.1").join("natives");
    for f in [&java, &client] {
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, b"fake").unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&java, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::create_dir_all(&natives).unwrap();
    std::fs::create_dir_all(store.paths().assets_dir().join("objects")).unwrap();
    let index = store.paths().assets_dir().join("indexes").join("1.20.1.json");
    std::fs::create_dir_all(index.parent().unwrap()).unwrap();
    std::fs::write(index, b"{}").unwrap();

    // 预置正版凭据，验证切换离线与切回均不抹 token。
    let auth = StoredAuth {
        access_token: "fake-public-ms-access-0001".into(),
        refresh_token: Some("fake-public-ms-refresh-0002".into()),
        username: "GenuineUser".into(),
        uuid: "12345678-1234-1234-1234-123456789abc".into(),
        expires_at: u64::MAX,
        ..Default::default()
    };
    store.set_auth(auth.clone()).unwrap();
    let secrets_before = std::fs::read(root.join("secrets.json")).unwrap();

    assert_eq!(store.settings().account_mode, AccountMode::Microsoft);
    assert_eq!(LaunchIdentity::from_store(&store).unwrap(), LaunchIdentity::Microsoft(auth.clone()));
    let profile = store.create_offline_profile("Steve").unwrap();
    assert_eq!(LaunchIdentity::from_store(&store).unwrap(), LaunchIdentity::Offline(profile.clone()));

    let auth_calls = Arc::new(AtomicUsize::new(0));
    let guard = Arc::clone(&auth_calls);
    let spawner = Arc::new(CapturingSpawner { args: Mutex::new(Vec::new()), calls: AtomicUsize::new(0) });
    let svc = LauncherService::with_spawner(
        Arc::new(FixedJava(java)),
        Arc::new(FixedManifest),
        Arc::new(move |_| {
            guard.fetch_add(1, Ordering::Relaxed);
            Err(CoreError::Auth("离线模式绝不应触发微软认证".into()))
        }),
        delegate_resolver(test_resolver),
        spawner.clone(),
    );

    let inst = store.create_instance(InstanceCreate { name: "Public Test".into(), version_id: "1.20.1".into(), ..Default::default() }).unwrap();
    assert_eq!(inst.last_played, None);
    let res = svc.launch(&store, &inst, None).unwrap();
    assert!(res.ok);
    assert!(store.instance(&inst.id).unwrap().last_played.is_some(), "真实进程启动成功后记录最近游玩");
    assert_eq!(spawner.calls.load(Ordering::Relaxed), 1);
    assert_eq!(auth_calls.load(Ordering::Relaxed), 0);
    let args: Vec<String> = spawner.args.lock().unwrap()[0]
        .iter().map(|a| a.to_string_lossy().into_owned()).collect();
    let val = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).map(String::as_str);
    assert_eq!(val("--username"), Some("Steve"));
    assert_eq!(val("--uuid"), Some("5627dd98e6be3c21b8a8e92344183641"));
    assert_eq!(val("--accessToken"), Some(""));
    assert_eq!(val("--userType"), Some("legacy"));
    assert_eq!(store.get_auth(), Some(auth.clone()));
    assert_eq!(std::fs::read(root.join("secrets.json")).unwrap(), secrets_before);

    // 切回微软模式后 LaunchIdentity 回到已验证的 StoredAuth。
    store.select_microsoft_account().unwrap();
    assert_eq!(LaunchIdentity::from_store(&store).unwrap(), LaunchIdentity::Microsoft(auth));
    assert_eq!(std::fs::read(root.join("secrets.json")).unwrap(), secrets_before);
    std::fs::remove_dir_all(&root).unwrap();
}
