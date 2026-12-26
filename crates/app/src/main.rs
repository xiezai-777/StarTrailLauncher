#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]
//! StarTrail 原生入口：仅组装真实 provider，不含任何 mock 或浏览器/WebView 依赖。

mod ui;

use startrail_core::auth::AccountService;
use startrail_core::config::{default_data_dir, Store};
use startrail_core::constants::LAUNCHER_NAME;
use startrail_core::contracts::{AppService, LoaderProvider, ManifestProvider, ModProvider};
use startrail_core::http::HttpClient;
use startrail_core::install::MinecraftService;
use startrail_core::java::JavaProviderImpl;
use startrail_core::launch::LauncherService;
use startrail_core::mods::NativeModProvider;
use startrail_core::tasks::TaskManager;
use std::sync::Arc;

fn native_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1160.0, 760.0])
            .with_min_inner_size([800.0, 520.0])
            .with_decorations(false)
            .with_resizable(true)
            .with_icon(ui::window_icon::native_window_icon()),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    }
}

/// 数据目录错误窗口保留系统原生标题栏与边框，确保无需主壳层也能正常移动和关闭。
fn error_native_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([560.0, 260.0])
            .with_min_inner_size([420.0, 220.0])
            .with_decorations(true)
            .with_resizable(true)
            .with_icon(ui::window_icon::native_window_icon()),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    }
}

/// 数据目录不可用时以原生窗口给出明确提示，不 panic / panic=abort，也不静默启动空壳。
struct StoreErrorApp(String);

impl eframe::App for StoreErrorApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        ui.heading("无法初始化 StarTrail 数据目录");
        ui.add_space(8.0);
        ui.label(&self.0);
        ui.add_space(8.0);
        ui.label("请检查磁盘空间、目录权限或是否有其他进程占用后重新启动。");
    }
}

fn build_service(store: Arc<Store>) -> Arc<AppService> {
    let settings = store.settings();
    let tasks = TaskManager::new(settings.download_concurrency);
    let http = Arc::new(HttpClient::new());
    let account = AccountService::new(store.clone(), (*http).clone());
    let java = JavaProviderImpl::new(store.clone(), tasks.clone(), http.clone());
    let minecraft = Arc::new(MinecraftService::new(
        store.clone(),
        tasks.clone(),
        http.clone(),
        java.clone(),
    ));
    let manifests: Arc<dyn ManifestProvider> = minecraft.clone();
    let loaders: Arc<dyn LoaderProvider> = minecraft;
    let mods: Arc<dyn ModProvider> = Arc::new(NativeModProvider::new(
        store.clone(),
        tasks.clone(),
        http.clone(),
    ));
    let auth_for_launch = account.clone();
    let launcher = Arc::new(LauncherService::with_real_resolver(
        java.clone(),
        manifests.clone(),
        Arc::new(move |_| auth_for_launch.ensure_valid_auth()),
    ));
    Arc::new(AppService::new(
        store,
        tasks,
        http,
        manifests,
        Arc::new(account),
        java,
        loaders,
        launcher,
        mods,
    ))
}

fn main() -> eframe::Result {
    match Store::open(default_data_dir()) {
        Ok(store) => {
            let service = build_service(Arc::new(store));
            eframe::run_native(
                LAUNCHER_NAME,
                native_options(),
                Box::new(move |cc| Ok(Box::new(ui::StarTrailApp::new(cc, service.clone())))),
            )
        }
        Err(err) => {
            eprintln!("无法初始化数据目录: {err}");
            let message = err.to_string();
            eframe::run_native(
                LAUNCHER_NAME,
                error_native_options(),
                Box::new(move |_| Ok(Box::new(StoreErrorApp(message)))),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use startrail_core::config::InstanceCreate;
    use startrail_core::error::CoreError;

    /// 生产 composition 接线自检：仅调用本地/拒绝路径，绝不发起真实登录或下载。
    #[test]
    fn production_composition_wires_real_providers_and_rejects_fake_auth() {
        let root = std::env::temp_dir().join(format!("startrail-prod-wiring-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Arc::new(Store::open(&root).unwrap());
        let instance = store.create_instance(InstanceCreate {
            name: "接线自检".into(),
            version_id: "1.20.1".into(),
            ..Default::default()
        }).unwrap();
        let svc = build_service(store.clone());

        assert!(svc.manifests.list_installed().unwrap().is_empty());
        assert!(svc.java.detect().is_ok());
        assert!(!svc.auth.status().signed_in);
        assert!(!svc.auth.cancel_device());
        assert!(matches!(svc.mods.cf_get_file(1, 1), Err(CoreError::Auth(_))));
        assert!(matches!(
            svc.launcher.launch(&store, &instance, Some("arbitrary-token")),
            Err(CoreError::Auth(_))
        ));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn main_window_is_undecorated_while_error_window_keeps_native_decorations() {
        let main_opts = native_options();
        assert_eq!(main_opts.viewport.decorations, Some(false));
        assert_eq!(main_opts.viewport.resizable, Some(true));
        assert_eq!(main_opts.viewport.inner_size, Some(egui::vec2(1160.0, 760.0)));
        assert_eq!(main_opts.viewport.min_inner_size, Some(egui::vec2(800.0, 520.0)));

        let err_opts = error_native_options();
        assert_eq!(err_opts.viewport.decorations, Some(true));
    }
}
