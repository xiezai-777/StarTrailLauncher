//! UI 层独立单测：仅使用 mock/core 契约，不访问真实第三方账号或网络。

use super::platform::{safe_local_dir, valid_https_url};
use super::theme::{load_system_font, system_font_candidates};
use super::widgets::BannerLevel;
use super::worker::{Payload, RequestKind, UiEvent, Worker};
use super::{Page, StarTrailApp};
use egui::Context;
use startrail_core::config::{default_data_dir, InstanceCreate, Store};
use startrail_core::contracts::mock_service;
use startrail_core::error::{CoreError, Result};
use startrail_core::model::{TaskKind, ThemeMode};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn render(ctx: &Context, app: &mut StarTrailApp) {
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| app.draw(ui));
    out.textures_delta.clear();
}

fn temp_store(name: &str) -> (std::path::PathBuf, Arc<Store>) {
    let root = std::env::temp_dir().join(format!("startrail-ui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let store = Arc::new(Store::open(&root).unwrap());
    (root, store)
}

#[test]
fn theme_and_system_font_candidates() {
    assert_eq!(super::theme::for_mode(ThemeMode::Dark).bg, super::theme::for_mode(ThemeMode::Dark).bg);
    assert_ne!(super::theme::for_mode(ThemeMode::Dark).bg, super::theme::for_mode(ThemeMode::Light).bg);
    assert!(!system_font_candidates().is_empty());
    // 允许本机无候选系统字体（优雅降级），但不得崩溃或返回假数据。
    if let Some((name, bytes)) = load_system_font() {
        assert!(bytes.len() > 1024);
        assert!(!name.is_empty());
    }
}

#[test]
fn platform_url_and_local_dir_guards() {
    assert!(valid_https_url("https://login.microsoftonline.com/device"));
    assert!(!valid_https_url("http://login.microsoftonline.com/device"));
    assert!(!valid_https_url("https://example.com/a b"));
    assert!(!valid_https_url("javascript:alert(1)"));

    let (root, store) = temp_store("platform");
    let p = store.paths();
    assert!(safe_local_dir(p.root(), p.root()).is_ok());
    assert!(safe_local_dir(p.root(), std::path::Path::new("/")).is_err());
    let _ = std::fs::remove_dir_all(&root);
    let _ = default_data_dir();
}

#[test]
fn worker_single_flight_and_stale_results() {
    let ctx = Context::default();
    let closing = Arc::new(AtomicBool::new(false));
    let mut worker = Worker::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let first = worker.start(RequestKind::CfSearch, &ctx, &closing, move || {
        c.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(40));
        Ok(Payload::CfSearch(Vec::new()))
    });
    assert!(first.is_some());
    assert!(worker.start(RequestKind::CfSearch, &ctx, &closing, || {
        Ok(Payload::CfSearch(Vec::new()))
    }).is_none());
    let first = first.unwrap();
    for _ in 0..100 {
        if !worker.drain().is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // 模拟过期结果：把 busy 的 seq 换成新请求，旧事件必须被丢弃。
    worker.busy.insert(RequestKind::CfSearch, first + 99);
    worker.tx.send(super::worker::UiEvent {
        seq: first,
        kind: Some(RequestKind::CfSearch),
        payload: Ok(Payload::CfSearch(Vec::new())),
    }).unwrap();
    assert!(worker.drain().is_empty());

    closing.store(true, Ordering::SeqCst);
    assert!(worker.start(RequestKind::CfSearch, &ctx, &closing, || Ok(Payload::Unit("x".into()))).is_none());
}

#[test]
fn app_boots_draws_and_uses_real_store_contract() {
    let (root, store) = temp_store("boot");
    let inst = store.create_instance(InstanceCreate {
        name: "真实实例".into(),
        version_id: "1.21.4".into(),
        ..Default::default()
    }).unwrap();
    let svc = Arc::new(mock_service(store.clone()));
    let ctx = Context::default();
    let mut app = StarTrailApp::from_ctx(&ctx, svc.clone());

    for _ in 0..200 {
        app.tick(&ctx);
        if app.instances.len() == 1 && !app.worker.busy.values().any(|_| true) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(app.instances.len(), 1);
    assert_eq!(app.selected_instance.as_deref(), Some(inst.id.as_str()));

    for page in Page::ALL {
        app.page = page;
        render(&ctx, &mut app);
    }
    // 打开所有对话框也不应 panic，且明确显示 provider 的真实不支持错误。
    app.dialogs.open_instance_editor(Some(&inst));
    render(&ctx, &mut app);
    app.dialogs.instance_editor = None;
    app.dialogs.ms_login = true;
    render(&ctx, &mut app);

    // CF 占位符拒绝由 Store/ModProvider 契约真实返回错误，不伪造请求。
    assert!(svc.mods.set_cf_key(startrail_core::constants::PLACEHOLDER_CF_KEY).is_err());
    assert!(!svc.auth.status().signed_in);

    app.tick(&ctx);
    assert!(!app.toasts.is_empty() || app.auth.message.is_empty());
    let _ = BannerLevel::Info;
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn task_manager_listener_updates_ui_and_honors_cancel() {
    let (root, store) = temp_store("tasks");
    let svc = Arc::new(mock_service(store.clone()));
    let ctx = Context::default();
    let mut app = StarTrailApp::from_ctx(&ctx, svc.clone());

    let flag = Arc::new(AtomicBool::new(false));
    let f = flag.clone();
    let task = svc.tasks.create(TaskKind::Mod, "测试任务", None, Arc::new(move |_ctx| {
        while !f.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    }));
    for _ in 0..100 {
        app.tick(&ctx);
        if app.tasks.iter().any(|t| t.id == task.id) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(app.tasks.iter().any(|t| t.id == task.id));
    assert!(svc.tasks.cancel(&task.id));
    flag.store(true, Ordering::Relaxed);
    for _ in 0..100 {
        app.tick(&ctx);
        if app.tasks.iter().any(|t| t.id == task.id && t.status == startrail_core::model::TaskStatus::Cancelled) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(app.tasks.iter().any(|t| t.id == task.id && t.status == startrail_core::model::TaskStatus::Cancelled));
    assert_eq!(svc.tasks.cancel(&task.id), false); // core 拒绝重复取消
    assert!(matches!(svc.mods.cf_search(&Default::default()), Err(CoreError::Unsupported(_))));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn stale_tasks_snapshot_does_not_overwrite_newer_task_update() {
    let (root, store) = temp_store("task-snapshot");
    let svc = Arc::new(mock_service(store.clone()));
    let ctx = Context::default();
    let mut app = StarTrailApp::from_ctx(&ctx, svc.clone());

    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let closing = app.closing.clone();
    for _ in 0..1500 {
        app.tick(&ctx);
        if !app.worker.busy.contains_key(&RequestKind::Tasks) {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!app.worker.busy.contains_key(&RequestKind::Tasks));
    assert!(app.worker.start(RequestKind::Tasks, &ctx, &closing, move || {
        let _ = entered_tx.send(());
        release_rx.recv().map_err(|_| CoreError::Cancelled)?;
        Ok(Payload::Tasks(vec![TaskInfo {
            id: "snap-1".into(),
            status: TaskStatus::Running,
            updated_at: 100,
            ..Default::default()
        }]))
    }).is_some());
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

    app.worker.tx.send(UiEvent {
        seq: 0,
        kind: None,
        payload: Ok(Payload::TaskUpdate(TaskInfo {
            id: "snap-1".into(),
            status: TaskStatus::Done,
            updated_at: 200,
            ..Default::default()
        })),
    }).unwrap();
    release_tx.send(()).unwrap();
    for _ in 0..1500 {
        app.tick(&ctx);
        if !app.worker.busy.contains_key(&RequestKind::Tasks) {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!app.worker.busy.contains_key(&RequestKind::Tasks));
    let info = app.tasks.iter().find(|t| t.id == "snap-1").unwrap();
    assert_eq!(info.status, TaskStatus::Done);
    std::fs::remove_dir_all(&root).unwrap();
}

// ---- 本轮新接口的 mock provider + 临时 fixture（不访问真实账号/API key/网络） ----

use super::helpers::{json_str, json_u64, modrinth_version_compatible};
use serde_json::{json, Value};
use startrail_core::contracts::{AppService, MockModProvider, ModProvider};
use startrail_core::model::{
    CFFile, CFKeyStatus, CFMod, LocalMod, ModpackMeta, ModrinthVersion, MrpackPickSummary,
    RequiredFile, SearchQuery, TaskInfo, TaskStatus,
};
use startrail_core::model::Page as CorePage;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Clone)]
struct FixtureCfg {
    key_configured: bool,
    mr_search: std::result::Result<CorePage<Value>, String>,
    mr_versions: Vec<ModrinthVersion>,
    cf_file: std::result::Result<CFFile, String>,
    cf_url: std::result::Result<String, String>,
    zip_meta: ModpackMeta,
    import_result: std::result::Result<TaskInfo, String>,
}

impl Default for FixtureCfg {
    fn default() -> Self {
        Self {
            key_configured: true,
            mr_search: Ok(CorePage::default()),
            mr_versions: Vec::new(),
            cf_file: Ok(CFFile::default()),
            cf_url: Ok(String::new()),
            zip_meta: ModpackMeta::default(),
            import_result: Ok(TaskInfo::default()),
        }
    }
}

#[derive(Default)]
struct FixtureCalls {
    mr_queries: Vec<SearchQuery>,
    mr_projects: Vec<String>,
    cf_get_file: Vec<(u64, u64)>,
    cf_download_url: Vec<(u64, u64)>,
    downloads: Vec<(String, String, Option<String>, Option<u64>, Option<String>)>,
    zip_previews: Vec<PathBuf>,
    zip_imports: Vec<(PathBuf, Option<String>)>,
}

struct FixtureModProvider {
    cfg: Arc<Mutex<FixtureCfg>>,
    calls: Arc<Mutex<FixtureCalls>>,
}

impl ModProvider for FixtureModProvider {
    fn cf_key_status(&self) -> CFKeyStatus {
        CFKeyStatus { configured: self.cfg.lock().unwrap().key_configured, ..Default::default() }
    }
    fn set_cf_key(&self, _key: &str) -> Result<CFKeyStatus> {
        Err(AppService::unsupported("fixture set_cf_key"))
    }
    fn clear_cf_key(&self) -> Result<CFKeyStatus> { Ok(CFKeyStatus::default()) }
    fn cf_search(&self, _query: &SearchQuery) -> Result<Vec<CFMod>> { Ok(Vec::new()) }
    fn cf_get_files(&self, _mod_id: u64, _game_version: Option<&str>) -> Result<Vec<CFFile>> {
        Ok(Vec::new())
    }
    fn modrinth_versions(&self, project_id: &str) -> Result<Vec<ModrinthVersion>> {
        self.calls.lock().unwrap().mr_projects.push(project_id.to_owned());
        Ok(self.cfg.lock().unwrap().mr_versions.clone())
    }
    fn list_mods(&self, _store: &Store, _instance_id: &str) -> Result<Vec<LocalMod>> {
        Ok(Vec::new())
    }
    fn toggle_mod(&self, _s: &Store, _id: &str, _f: &str, _e: bool) -> Result<()> {
        Err(AppService::unsupported("fixture toggle_mod"))
    }
    fn delete_mod(&self, _s: &Store, _id: &str, _f: &str) -> Result<()> {
        Err(AppService::unsupported("fixture delete_mod"))
    }
    fn download_file(
        &self,
        _store: &Store,
        url: &str,
        file_name: &str,
        sha1: Option<&str>,
        size: Option<u64>,
        instance_id: Option<&str>,
    ) -> Result<TaskInfo> {
        self.calls.lock().unwrap().downloads.push((
            url.to_owned(), file_name.to_owned(), sha1.map(str::to_owned), size,
            instance_id.map(str::to_owned),
        ));
        Ok(TaskInfo {
            id: "fixture-download-task".into(),
            kind: TaskKind::Mod,
            title: format!("下载 {file_name}"),
            status: TaskStatus::Queued,
            ..Default::default()
        })
    }
    fn pick_modpack_zip(&self, path: PathBuf) -> Result<ModpackMeta> {
        self.calls.lock().unwrap().zip_previews.push(path);
        Ok(self.cfg.lock().unwrap().zip_meta.clone())
    }
    fn pick_mrpack(&self, _path: PathBuf) -> Result<MrpackPickSummary> {
        Err(AppService::unsupported("fixture pick_mrpack"))
    }
    fn import_mrpack(&self, _token: &str, _selected: Vec<String>) -> Result<TaskInfo> {
        Err(AppService::unsupported("fixture import_mrpack"))
    }
    fn modrinth_search(&self, query: &SearchQuery) -> Result<CorePage<Value>> {
        self.calls.lock().unwrap().mr_queries.push(query.clone());
        self.cfg.lock().unwrap().mr_search.clone().map_err(CoreError::Http)
    }
    fn cf_get_file(&self, mod_id: u64, file_id: u64) -> Result<CFFile> {
        self.calls.lock().unwrap().cf_get_file.push((mod_id, file_id));
        self.cfg.lock().unwrap().cf_file.clone().map_err(CoreError::Http)
    }
    fn cf_download_url(&self, mod_id: u64, file_id: u64) -> Result<String> {
        self.calls.lock().unwrap().cf_download_url.push((mod_id, file_id));
        self.cfg.lock().unwrap().cf_url.clone().map_err(CoreError::Http)
    }
    fn import_cf_zip(&self, path: PathBuf, instance_name: Option<String>) -> Result<TaskInfo> {
        self.calls.lock().unwrap().zip_imports.push((path, instance_name));
        self.cfg.lock().unwrap().import_result.clone().map_err(CoreError::Http)
    }
}

fn fixture_app(
    store: Arc<Store>,
    cfg: FixtureCfg,
) -> (Context, StarTrailApp, Arc<Mutex<FixtureCfg>>, Arc<Mutex<FixtureCalls>>) {
    let cfg = Arc::new(Mutex::new(cfg));
    let calls = Arc::new(Mutex::new(FixtureCalls::default()));
    let provider = FixtureModProvider { cfg: cfg.clone(), calls: calls.clone() };
    let base = mock_service(store.clone());
    let svc = Arc::new(AppService::new(
        base.store.clone(), base.tasks.clone(), base.http.clone(),
        base.manifests.clone(), base.auth.clone(), base.java.clone(),
        base.loaders.clone(), base.launcher.clone(), Arc::new(provider),
    ));
    let ctx = Context::default();
    let mut app = StarTrailApp::from_ctx(&ctx, svc);
    wait_until(&ctx, &mut app, |a| !a.worker.busy.values().any(|_| true));
    (ctx, app, cfg, calls)
}

fn wait_until(ctx: &Context, app: &mut StarTrailApp, cond: impl Fn(&StarTrailApp) -> bool) {
    for _ in 0..300 {
        app.tick(ctx);
        if cond(app) {
            return;
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    assert!(cond(app), "后台结果等待超时");
}

#[test]
fn new_contract_defaults_report_unsupported_for_old_mocks() {
    let (_root, store) = temp_store("contract-defaults");
    let svc = mock_service(store);
    assert!(matches!(svc.mods.modrinth_search(&Default::default()), Err(CoreError::Unsupported(_))));
    assert!(matches!(svc.mods.cf_get_file(1, 2), Err(CoreError::Unsupported(_))));
    assert!(matches!(svc.mods.cf_download_url(1, 2), Err(CoreError::Unsupported(_))));
    assert!(matches!(svc.mods.import_cf_zip(PathBuf::from("x.zip"), None), Err(CoreError::Unsupported(_))));
    // MockModProvider 本身也仍可直接构造与编译。
    let _ = MockModProvider;
    std::fs::remove_dir_all(&_root).unwrap();
}

#[test]
fn modrinth_search_query_hits_selection_and_compat_versions() {
    let (root, store) = temp_store("mr-search");
    let cfg = FixtureCfg {
        mr_search: Ok(CorePage {
            items: vec![
                json!({"project_id": "jei", "title": "Just Enough Items",
                       "description": "Item viewer", "author": "mezz", "downloads": 98765u64}),
                json!({"slug": "sparse", "downloads": "12"}),
            ],
            total_items: 2,
            page: 0,
            page_size: 20,
            total_pages: 1,
        }),
        mr_versions: vec![
            ModrinthVersion {
                id: "v1".into(), name: "Fabric 1.20.1".into(),
                game_versions: vec!["1.20.1".into()], loaders: vec!["fabric".into()],
                ..Default::default()
            },
            ModrinthVersion {
                id: "v2".into(), name: "Forge 1.21.4".into(),
                game_versions: vec!["1.21.4".into()], loaders: vec!["forge".into()],
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let (ctx, mut app, _cfg, calls) = fixture_app(store, cfg);
    app.page = Page::Download;
    app.download.mr_query = "jei".into();
    app.download.mr_class = "mods".into();
    app.download.mr_game_version = "1.20.1".into();
    app.download.mr_loader = "fabric".into();
    app.start_mr_search(&ctx);
    wait_until(&ctx, &mut app, |a| a.download.mr_searched);
    {
        let calls = calls.lock().unwrap();
        let q = calls.mr_queries.last().unwrap();
        assert_eq!(q.source, "modrinth");
        assert_eq!(q.text, "jei");
        assert_eq!(q.class_id, Some(6));
        assert_eq!(q.game_version.as_deref(), Some("1.20.1"));
        assert_eq!(q.loader.as_deref(), Some("fabric"));
        assert_eq!(q.sort.as_deref(), Some("downloads"));
        assert_eq!((q.page, q.page_size), (0, 20));
    }
    assert_eq!(app.download.mr_search.items.len(), 2);
    assert_eq!(super::helpers::modrinth_hit_title(&app.download.mr_search.items[0]), "Just Enough Items");
    assert_eq!(json_str(&app.download.mr_search.items[0], "author"), "mezz");
    assert_eq!(json_u64(&app.download.mr_search.items[0], "downloads"), 98765);
    assert_eq!(json_str(&app.download.mr_search.items[1], "description"), "");
    render(&ctx, &mut app);

    app.select_mr_project(&ctx, "jei".into());
    wait_until(&ctx, &mut app, |a| a.download.mr_versions.len() == 2);
    assert_eq!(app.download.mr_project_id, "jei");
    assert_eq!(calls.lock().unwrap().mr_projects.last().map(|s| s.as_str()), Some("jei"));
    assert!(app.download.mr_compat_only);
    let compatible: Vec<_> = app.download.mr_versions.iter()
        .filter(|v| modrinth_version_compatible(v, "1.20.1", "fabric"))
        .collect();
    assert_eq!(compatible.len(), 1);
    assert_eq!(compatible[0].id, "v1");
    render(&ctx, &mut app);
    app.download.mr_compat_only = false;
    render(&ctx, &mut app);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn modrinth_search_error_and_stale_result_are_handled() {
    let (root, store) = temp_store("mr-stale");
    let (ctx, mut app, cfg, _calls) = fixture_app(store, FixtureCfg::default());
    app.page = Page::Download;
    app.start_mr_search(&ctx);
    wait_until(&ctx, &mut app, |a| a.download.mr_searched);

    // 过期结果即使被投递也不得覆盖当前状态。
    app.download.mr_search_seq = Some(999);
    app.worker.tx.send(UiEvent {
        seq: 1,
        kind: Some(RequestKind::ModrinthSearch),
        payload: Ok(Payload::ModrinthSearch(CorePage {
            items: vec![json!({"project_id": "stale"})],
            ..Default::default()
        })),
    }).unwrap();
    app.tick(&ctx);
    assert_eq!(app.download.mr_search_seq, Some(999));
    assert!(app.download.mr_search.items.is_empty());
    app.download.mr_search_seq = None;

    cfg.lock().unwrap().mr_search = Err("modrinth 503".into());
    app.start_mr_search(&ctx);
    wait_until(&ctx, &mut app, |a| a.download.mr_search_error.is_some());
    assert!(app.download.mr_search_error.as_deref().unwrap().contains("503"));
    render(&ctx, &mut app);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn cf_download_resolves_metadata_and_url_and_rejects_invalid() {
    let (root, store) = temp_store("cf-download");
    let inst = store.create_instance(InstanceCreate {
        name: "下载目标".into(), version_id: "1.20.1".into(), ..Default::default()
    }).unwrap();
    let sha1 = "0123456789abcdef0123456789abcdef01234567";
    let valid_file = CFFile {
        id: 777, mod_id: 42, file_name: "jei.jar".into(),
        display_name: "JEI".into(), file_length: 4096, sha1: Some(sha1.into()),
        ..Default::default()
    };
    let cfg = FixtureCfg {
        cf_file: Ok(valid_file.clone()),
        cf_url: Ok("https://media.forgecdn.net/files/1/2/jei.jar".into()),
        ..Default::default()
    };
    let (ctx, mut app, cfg_lock, calls) = fixture_app(store, cfg);
    app.page = Page::Download;
    app.download.cf_target_instance = Some(inst.id.clone());
    let mut detail = BTreeMap::new();
    detail.insert("id".into(), json!(42u64));
    detail.insert("name".into(), json!("JEI"));
    app.download.cf_detail = Some(detail);
    app.download.cf_files = vec![CFFile { id: 777, mod_id: 42, file_name: "jei.jar".into(), ..Default::default() }];

    app.start_cf_download(&ctx, 42, 777);
    wait_until(&ctx, &mut app, |a| a.download.cf_resolving.is_none() && !a.toasts.is_empty());
    {
        let c = calls.lock().unwrap();
        assert_eq!(c.cf_get_file, vec![(42, 777)]);
        assert_eq!(c.cf_download_url, vec![(42, 777)]);
        assert_eq!(c.downloads, vec![(
            "https://media.forgecdn.net/files/1/2/jei.jar".into(),
            "jei.jar".into(), Some(sha1.into()), Some(4096), Some(inst.id.clone()),
        )]);
    }
    assert_eq!(app.download.cf_files[0].sha1.as_deref(), Some(sha1));
    assert!(app.toasts.iter().any(|(_, t)| t.contains("fixture-download-task")));

    // 403 授权拒绝：必须展示真实错误，禁止假成功或再次投递下载。
    cfg_lock.lock().unwrap().cf_url = Err("HTTP 403 author denied".into());
    app.start_cf_download(&ctx, 42, 777);
    wait_until(&ctx, &mut app, |a| a.download.cf_file_error.is_some());
    assert!(app.download.cf_file_error.as_deref().unwrap().contains("403"));
    assert_eq!(calls.lock().unwrap().downloads.len(), 1);

    // 非 HTTPS / 非官方 CDN：拒绝，不调用 download_file。
    cfg_lock.lock().unwrap().cf_url = Ok("http://media.forgecdn.net/files/1/2/jei.jar".into());
    app.start_cf_download(&ctx, 42, 777);
    wait_until(&ctx, &mut app, |a| a.download.cf_file_error.as_deref().map(|s| s.contains("HTTPS")).unwrap_or(false));
    assert_eq!(calls.lock().unwrap().downloads.len(), 1);

    // 无 key：不调用任何 CF 接口。
    cfg_lock.lock().unwrap().key_configured = false;
    app.start_cf_download(&ctx, 42, 777);
    wait_until(&ctx, &mut app, |a| a.download.cf_file_error.as_deref().map(|s| s.contains("key")).unwrap_or(false));
    assert_eq!(calls.lock().unwrap().cf_get_file.len(), 3);

    // 元数据与原选择不一致：拒绝请求下载地址。
    cfg_lock.lock().unwrap().key_configured = true;
    cfg_lock.lock().unwrap().cf_file = Ok(CFFile { id: 999, mod_id: 42, ..Default::default() });
    app.start_cf_download(&ctx, 42, 777);
    wait_until(&ctx, &mut app, |a| a.download.cf_file_error.as_deref().map(|s| s.contains("不一致")).unwrap_or(false));
    assert_eq!(calls.lock().unwrap().cf_download_url.len(), 3);
    assert_eq!(calls.lock().unwrap().downloads.len(), 1);
    render(&ctx, &mut app);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn zip_preview_confirm_path_consistency_and_real_task_errors() {
    let (root, store) = temp_store("zip-import");
    let zip_path = root.join("fixture-pack.zip");
    std::fs::write(&zip_path, b"temp-fixture").unwrap();
    let meta = ModpackMeta {
        source: Some("curseforge".into()),
        name: "Fixture Pack".into(),
        version: "1.0".into(),
        required_files: vec![RequiredFile { project_id: 1, file_id: 2, required: Some(true) }],
        ..Default::default()
    };
    let queued = TaskInfo {
        id: "zip-task-1".into(),
        kind: TaskKind::Modpack,
        title: "导入 CurseForge 整合包 Fixture Pack".into(),
        status: TaskStatus::Queued,
        ..Default::default()
    };
    let cfg = FixtureCfg {
        zip_meta: meta,
        import_result: Ok(queued.clone()),
        ..Default::default()
    };
    let (ctx, mut app, _cfg, calls) = fixture_app(store, cfg);
    app.page = Page::Download;
    app.download.zip_path = zip_path.to_string_lossy().into_owned();
    app.start_zip_preview(&ctx);
    wait_until(&ctx, &mut app, |a| a.dialogs.zip_preview.is_some());
    assert_eq!(app.dialogs.zip_preview_path.as_deref(), Some(zip_path.as_path()));
    assert!(app.dialogs.zip_import_allowed(&app.download.zip_path));
    render(&ctx, &mut app);

    // 切换路径后预览过期，禁止导入旧 manifest。
    app.download.zip_path = root.join("other.zip").to_string_lossy().into_owned();
    assert!(!app.dialogs.zip_import_allowed(&app.download.zip_path));
    app.confirm_zip_import(&ctx);
    assert!(app.dialogs.zip_import_error.is_some());
    assert!(calls.lock().unwrap().zip_imports.is_empty());

    app.download.zip_path = zip_path.to_string_lossy().into_owned();
    app.dialogs.zip_import_name = "我的整合包".into();
    app.confirm_zip_import(&ctx);
    wait_until(&ctx, &mut app, |a| a.dialogs.zip_import_task.is_some());
    assert_eq!(calls.lock().unwrap().zip_imports, vec![(zip_path.clone(), Some("我的整合包".into()))]);
    assert_eq!(app.dialogs.zip_import_status.as_ref().unwrap().id, "zip-task-1");
    assert!(app.toasts.iter().any(|(_, t)| t.contains("已加入") && t.contains("zip-task-1")));

    // 真实任务失败原因必须保留。
    app.worker.tx.send(UiEvent {
        seq: 0,
        kind: None,
        payload: Ok(Payload::TaskUpdate(TaskInfo {
            id: "zip-task-1".into(),
            status: TaskStatus::Error,
            error: Some("核心导入失败: 403".into()),
            ..Default::default()
        })),
    }).unwrap();
    app.tick(&ctx);
    assert_eq!(app.dialogs.zip_import_error.as_deref(), Some("核心导入失败: 403"));
    render(&ctx, &mut app);

    // 完成后清空旧错误并通过 refresh_after_done 刷新总实例列表。
    app.worker.tx.send(UiEvent {
        seq: 0,
        kind: None,
        payload: Ok(Payload::TaskUpdate(TaskInfo {
            id: "zip-task-1".into(),
            status: TaskStatus::Done,
            ..Default::default()
        })),
    }).unwrap();
    app.tick(&ctx);
    assert!(app.dialogs.zip_import_error.is_none());
    wait_until(&ctx, &mut app, |a| !a.worker.busy.values().any(|_| true));
    assert_eq!(calls.lock().unwrap().zip_previews, vec![zip_path.clone()]);
    std::fs::remove_dir_all(&root).unwrap();
}

// ---- 账号中心 Worker 队列、正版凭据保留与离线启动令牌隔离端到端测试 ----

use super::account_center::{AccountAction, FeedbackKind};
use startrail_core::contracts::{AuthProvider, LaunchProvider};
use startrail_core::model::{
    AccountMode, AuthStatus, DeviceCodeSession, Instance, LaunchResult, LogEntry,
    RunningProcess, StoredAuth, offline_uuid_for_name,
};

struct LocalStoreAuthProvider {
    store: Arc<Store>,
}

impl AuthProvider for LocalStoreAuthProvider {
    fn status(&self) -> AuthStatus {
        match self.store.get_auth() {
            Some(a) => AuthStatus {
                signed_in: true,
                username: Some(a.username),
                uuid: Some(a.uuid),
                expires_at: Some(a.expires_at),
                client_id_configured: true,
                message: "本地测试正版凭据".into(),
            },
            None => AuthStatus {
                signed_in: false,
                client_id_configured: true,
                message: "未登录".into(),
                ..Default::default()
            },
        }
    }
    fn start_device(&self) -> Result<DeviceCodeSession> {
        Err(AppService::unsupported("测试不发起真实设备码请求"))
    }
    fn poll_device(&self) -> Result<AuthStatus> {
        Err(AppService::unsupported("测试不发起真实设备码轮询"))
    }
    fn logout(&self) -> Result<AuthStatus> {
        self.store.clear_auth()?;
        Ok(self.status())
    }
    fn validate_verification_url(&self, _url: &str) -> bool {
        false
    }
}

struct RecordingLaunchProvider {
    recorded: Arc<Mutex<Vec<(AccountMode, Option<String>)>>>,
}

impl LaunchProvider for RecordingLaunchProvider {
    fn launch(
        &self,
        store: &Store,
        _instance: &Instance,
        auth_token: Option<&str>,
    ) -> Result<LaunchResult> {
        let mode = store.settings().account_mode;
        if mode == AccountMode::Offline && auth_token.is_some() {
            return Err(CoreError::Auth("离线档案启动绝不可传 auth_token".into()));
        }
        self.recorded
            .lock()
            .unwrap()
            .push((mode, auth_token.map(str::to_owned)));
        Ok(LaunchResult {
            ok: true,
            pid: Some(4242),
            ..Default::default()
        })
    }
    fn stop(&self, _instance_id: &str) -> bool { false }
    fn status(&self) -> Vec<RunningProcess> { Vec::new() }
    fn is_running(&self, _instance_id: &str) -> bool { false }
    fn logs(&self, _instance_id: Option<&str>, _limit: usize) -> Vec<LogEntry> { Vec::new() }
    fn clear_logs(&self) {}
}

fn account_test_app(
    store: Arc<Store>,
) -> (
    Context,
    StarTrailApp,
    Arc<Mutex<Vec<(AccountMode, Option<String>)>>>,
) {
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let base = mock_service(store.clone());
    let svc = Arc::new(AppService::new(
        base.store.clone(),
        base.tasks.clone(),
        base.http.clone(),
        base.manifests.clone(),
        Arc::new(LocalStoreAuthProvider { store: store.clone() }),
        base.java.clone(),
        base.loaders.clone(),
        Arc::new(RecordingLaunchProvider { recorded: recorded.clone() }),
        base.mods.clone(),
    ));
    let ctx = Context::default();
    let mut app = StarTrailApp::from_ctx(&ctx, svc);
    wait_until(&ctx, &mut app, |a| !a.worker.busy.values().any(|_| true));
    (ctx, app, recorded)
}

fn render_collect_text(ctx: &Context, app: &mut StarTrailApp, size: [f32; 2]) -> String {
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size[0], size[1]));
    let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ui| {
        app.draw(ui);
    });
    out.textures_delta.clear();
    out.shapes
        .iter()
        .filter_map(|cs| match &cs.shape {
            egui::Shape::Text(t) => Some(t.galley.job.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn offline_skin_worker_import_export_reset_and_account_switch_are_real() {
    use startrail_core::model::{OfflineSkin,SkinModel};
    let (root,store)=temp_store("offline-skin-worker");
    let steve=store.create_offline_profile("Steve").unwrap();
    let alex=store.create_offline_profile("Alex").unwrap();
    store.select_offline_profile(&steve.id).unwrap();
    let raw=OfflineSkin::from_rgba(SkinModel::Classic,&vec![180;OfflineSkin::PIXELS]).unwrap();
    let file=root.join("fixture.png");
    std::fs::write(&file,super::offline_skin::encode(&raw).unwrap()).unwrap();
    let (ctx,mut app,_)=account_test_app(store.clone());
    app.handle_account_action(&ctx,AccountAction::OpenOfflineSkin(steve.id.clone()));
    assert!(app.dialogs.skin_editor.is_some());
    let _=render_collect_text(&ctx,&mut app,[800.0,520.0]);
    let txt=render_collect_text(&ctx,&mut app,[800.0,520.0]);
    assert!(txt.contains("离线自定义玩家皮肤"));
    app.handle_account_action(&ctx,AccountAction::ImportOfflineSkin{id:steve.id.clone(),path:file.to_string_lossy().into_owned(),model:SkinModel::Classic});
    wait_until(&ctx,&mut app,|a|!a.account_busy()&&a.account.active_offline.as_ref().is_some_and(|p|p.skin.is_some()));
    let before=app.account.active_offline.as_ref().unwrap().skin.clone();
    let invalid=root.join("bad.png");std::fs::write(&invalid,b"invalid").unwrap();
    app.handle_account_action(&ctx,AccountAction::ImportOfflineSkin{id:steve.id.clone(),path:invalid.to_string_lossy().into_owned(),model:SkinModel::Classic});
    wait_until(&ctx,&mut app,|a|!a.account_busy());
    assert_eq!(app.account.active_offline.as_ref().unwrap().skin,before);
    app.handle_account_action(&ctx,AccountAction::SelectOffline(alex.id.clone()));
    wait_until(&ctx,&mut app,|a|!a.account_busy()&&a.account.active_offline.as_ref().is_some_and(|p|p.id==alex.id));
    assert!(app.account.active_offline.as_ref().unwrap().skin.is_none());
    let exported=root.join("exported.png");
    app.handle_account_action(&ctx,AccountAction::ExportOfflineSkin{id:steve.id.clone(),path:exported.to_string_lossy().into_owned()});
    wait_until(&ctx,&mut app,|a|!a.account_busy()&&exported.exists());
    assert_eq!(super::offline_skin::import(&exported,SkinModel::Classic).unwrap(),before.unwrap());
    app.handle_account_action(&ctx,AccountAction::ResetOfflineSkin(steve.id.clone()));
    wait_until(&ctx,&mut app,|a|!a.account_busy()&&a.account.offline_profiles.iter().all(|p|p.skin.is_none()));
    let reopened=Store::open(&root).unwrap();
    assert_eq!(reopened.active_offline_profile().unwrap().id,alex.id);
    assert!(reopened.list_offline_profiles().iter().all(|p|p.skin.is_none()));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn account_worker_queue_preserves_ms_secrets_and_never_marks_offline_official() {
    let (root, store) = temp_store("account-worker-queue");
    let official_auth = StoredAuth {
        access_token: "fake-unit-ms-token-0001".into(),
        refresh_token: Some("fake-unit-ms-refresh-0002".into()),
        username: "OfficialTester".into(),
        uuid: "12345678-1234-1234-1234-123456789abc".into(),
        expires_at: u64::MAX,
        ..Default::default()
    };
    store.set_auth(official_auth.clone()).unwrap();
    let secrets_before = std::fs::read(root.join("secrets.json")).unwrap();

    let (ctx, mut app, _recorded) = account_test_app(store.clone());
    assert_eq!(app.account.mode, AccountMode::Microsoft);
    assert!(app.account.is_official_signed_in());
    assert_eq!(app.account.display_name(), Some("OfficialTester"));

    // 1. 通过 Worker 创建离线档案 Steve_01
    app.handle_account_action(&ctx, AccountAction::CreateOffline("Steve_01".into()));
    wait_until(&ctx, &mut app, |a| !a.account_busy() && a.account.mode == AccountMode::Offline);
    assert!(!app.account.is_official_signed_in());
    assert_eq!(app.account.display_name(), Some("Steve_01"));
    let steve_id = offline_uuid_for_name("Steve_01").unwrap();
    assert_eq!(app.account.active_offline.as_ref().unwrap().id, steve_id);
    assert_eq!(std::fs::read(root.join("secrets.json")).unwrap(), secrets_before);

    // 渲染全页面与账号中心弹窗（宽屏 + 窄屏）：离线绝不显示正版已登录，且首页不误报必须登录正版
    for size in [[1160.0, 760.0], [800.0, 520.0]] {
        app.page = Page::Home;
        let text = render_collect_text(&ctx, &mut app, size);
        assert!(text.contains("Steve_01"), "主页应显示离线昵称: {size:?}");
        assert!(text.contains("仅单人/离线服"), "离线模式主页应清晰提示仅单人/离线服: {size:?}");
        assert!(!text.contains("正版已登录"), "离线模式主页绝不得显示正版已登录");
        assert!(!text.contains("微软正版 · 已登录"), "离线模式侧栏绝不得显示微软正版已登录");
        assert!(!text.contains("尚未登录微软正版账号"), "离线模式主页绝不得误报尚未登录");

        app.dialogs.account_center = true;
        // egui Modal 的首帧可能用于尺寸测量；如视觉矩阵测试一样验证稳定的第二帧。
        let _ = render_collect_text(&ctx, &mut app, size);
        let modal_text = render_collect_text(&ctx, &mut app, size);
        assert!(modal_text.contains("本地离线档案"), "账号中心应显示离线档案: {size:?}");
        assert!(!modal_text.contains("微软正版 · 已登录"));
        app.dialogs.account_center = false;
    }

    // 2. 忙时连续提交多条操作（FIFO 队列不丢操作）
    let alex_id = offline_uuid_for_name("Alex_02").unwrap();
    app.handle_account_action(&ctx, AccountAction::CreateOffline("Alex_02".into()));
    app.handle_account_action(&ctx, AccountAction::CreateOffline("Builder_03".into()));
    app.handle_account_action(&ctx, AccountAction::SelectOffline(steve_id.clone()));
    app.handle_account_action(&ctx, AccountAction::DeleteOffline(alex_id));
    wait_until(&ctx, &mut app, |a| !a.account_busy());
    let names: Vec<&str> = app.account.offline_profiles.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["Builder_03", "Steve_01"]);
    assert_eq!(app.account.mode, AccountMode::Offline);
    assert_eq!(app.account.display_name(), Some("Steve_01"));
    assert_eq!(std::fs::read(root.join("secrets.json")).unwrap(), secrets_before);

    // 3. 重复昵称（忽略大小写）经 Worker 如实反馈错误，不丢后续操作
    app.handle_account_action(&ctx, AccountAction::CreateOffline("steve_01".into()));
    wait_until(&ctx, &mut app, |a| {
        !a.account_busy()
            && a.account_ui
                .feedback
                .as_ref()
                .map(|f| f.kind == FeedbackKind::Error)
                .unwrap_or(false)
    });
    assert!(app.account_ui.feedback.as_ref().unwrap().message.contains("已存在"));

    // 4. 删除当前生效离线档案自动回退微软模式且保留加密正版凭据
    app.handle_account_action(&ctx, AccountAction::DeleteOffline(steve_id));
    wait_until(&ctx, &mut app, |a| !a.account_busy() && a.account.mode == AccountMode::Microsoft);
    assert!(app.account.is_official_signed_in());
    assert_eq!(app.account.display_name(), Some("OfficialTester"));
    assert_eq!(store.get_auth(), Some(official_auth.clone()));
    assert_eq!(std::fs::read(root.join("secrets.json")).unwrap(), secrets_before);

    // 5. 切换离线后再切回微软正版，凭据与离线档案双方均完整保留
    let builder_id = offline_uuid_for_name("Builder_03").unwrap();
    app.handle_account_action(&ctx, AccountAction::SelectOffline(builder_id));
    app.handle_account_action(&ctx, AccountAction::SwitchMicrosoft);
    wait_until(&ctx, &mut app, |a| !a.account_busy());
    assert_eq!(app.account.mode, AccountMode::Microsoft);
    assert!(app.account.is_official_signed_in());
    assert_eq!(app.account.offline_profiles.len(), 1);
    assert_eq!(store.get_auth(), Some(official_auth));
    assert_eq!(std::fs::read(root.join("secrets.json")).unwrap(), secrets_before);

    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn stale_account_snapshot_cannot_override_newer_offline_mutation() {
    let (root, store) = temp_store("account-stale-snapshot");
    let official_auth = StoredAuth {
        access_token: "fake-stale-ms-token-0001".into(),
        refresh_token: Some("fake-stale-ms-refresh-0002".into()),
        username: "OfficialTester".into(),
        uuid: "12345678-1234-1234-1234-123456789abc".into(),
        expires_at: u64::MAX,
        ..Default::default()
    };
    store.set_auth(official_auth.clone()).unwrap();
    let secrets_before = std::fs::read(root.join("secrets.json")).unwrap();

    let (ctx, mut app, _) = account_test_app(store.clone());
    let stale = app.account.clone();
    assert!(stale.is_official_signed_in());

    app.handle_account_action(&ctx, AccountAction::CreateOffline("Steve_01".into()));
    wait_until(&ctx, &mut app, |a| !a.account_busy() && a.account.mode == AccountMode::Offline);
    assert_eq!(app.account.display_name(), Some("Steve_01"));
    assert!(!app.account.is_official_signed_in());

    let stale_seq = app.worker.seq + 1;
    app.worker.busy.insert(RequestKind::AccountSnapshot, stale_seq);
    app.worker.tx.send(UiEvent {
        seq: stale_seq,
        kind: Some(RequestKind::AccountSnapshot),
        payload: Ok(Payload::AccountSnapshot(stale, 0)),
    }).unwrap();
    app.tick(&ctx);
    assert!(!app.worker.is_busy(RequestKind::AccountSnapshot));
    assert_eq!(app.account.mode, AccountMode::Offline);
    assert_eq!(app.account.display_name(), Some("Steve_01"));
    assert!(!app.account.is_official_signed_in());
    assert_eq!(store.get_auth(), Some(official_auth));
    assert_eq!(std::fs::read(root.join("secrets.json")).unwrap(), secrets_before);

    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn home_launch_wiring_omits_token_in_offline_mode_and_restores_on_microsoft_switch() {
    let (root, store) = temp_store("account-launch-wiring");
    let inst = store.create_instance(InstanceCreate {
        name: "单人测试实例".into(),
        version_id: "1.21.4".into(),
        ..Default::default()
    }).unwrap();
    let official_auth = StoredAuth {
        access_token: "fake-launch-ms-token-9999".into(),
        username: "LaunchMsUser".into(),
        uuid: "12345678-1234-1234-1234-123456789abc".into(),
        expires_at: u64::MAX,
        ..Default::default()
    };
    store.set_auth(official_auth).unwrap();

    let (ctx, mut app, recorded) = account_test_app(store.clone());

    // 1. 微软正版模式启动：传递已验证正版 token
    app.launch_instance(&ctx, &inst);
    wait_until(&ctx, &mut app, |a| !a.busy(RequestKind::Launch));
    assert_eq!(
        recorded.lock().unwrap().as_slice(),
        &[(AccountMode::Microsoft, Some("fake-launch-ms-token-9999".into()))]
    );

    // 2. 切换至离线档案后启动：绝不传 token（必须为 None）
    app.handle_account_action(&ctx, AccountAction::CreateOffline("LocalHero".into()));
    wait_until(&ctx, &mut app, |a| !a.account_busy() && a.account.mode == AccountMode::Offline);
    app.launch_instance(&ctx, &inst);
    wait_until(&ctx, &mut app, |a| !a.busy(RequestKind::Launch));
    assert_eq!(
        recorded.lock().unwrap().last().cloned(),
        Some((AccountMode::Offline, None))
    );

    // 3. 切回微软正版后再次启动：恢复使用原有正版凭据
    app.handle_account_action(&ctx, AccountAction::SwitchMicrosoft);
    wait_until(&ctx, &mut app, |a| !a.account_busy() && a.account.mode == AccountMode::Microsoft);
    app.launch_instance(&ctx, &inst);
    wait_until(&ctx, &mut app, |a| !a.busy(RequestKind::Launch));
    assert_eq!(
        recorded.lock().unwrap().last().cloned(),
        Some((AccountMode::Microsoft, Some("fake-launch-ms-token-9999".into())))
    );

    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn exited_process_does_not_count_as_running_in_logs_view() {
    let (root, store) = temp_store("logs-running-state");
    let (ctx, mut app, _) = account_test_app(store);
    app.page = Page::Logs;
    app.running = vec![RunningProcess {
        instance_id: "inst-1".into(),
        pid: 4242,
        started_at: 1_700_000_000_000,
        exit_code: Some(0),
        running: false,
    }];
    let text = render_collect_text(&ctx, &mut app, [1100.0, 760.0]);
    assert!(text.contains("运行中进程 (0)"), "recent exit must not be counted as running: {text}");
    assert!(text.contains("退出码 0") && text.contains("已退出"), "return log must keep exit status: {text}");
    assert!(!text.contains("当前没有运行中的游戏进程"), "empty state contradicts recent exit record");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn install_for_instance_without_loader_version_opens_editor_without_doomed_task() {
    let (root, store) = temp_store("install-missing-lv");
    let (ctx, mut app, _) = account_test_app(store);
    let inst = Instance {
        id: "inst-fabric".into(),
        name: "Fabric 实例".into(),
        version_id: "1.21.1".into(),
        loader: startrail_core::model::LoaderType::Fabric,
        loader_version: None,
        ..Default::default()
    };
    app.install_for_instance(&ctx, &inst);
    assert!(!app.busy(RequestKind::VersionInstall), "安装任务必然失败，不应入队");
    assert!(app.dialogs.instance_editor.is_some(), "应打开实例编辑器填写加载器版本");
    assert!(app.toasts.iter().any(|(lvl, msg)| *lvl == BannerLevel::Error && msg.contains("加载器版本")));
    std::fs::remove_dir_all(&root).unwrap();
}
