//! 原生 UI headless 几何/语义回归测试。
//! 全部通过真实 egui::Context::run_ui → StarTrailApp::draw → Context::tessellate；
//! 真实 PNG 采集由独立 QA 工具 tools/visual-preview 完成，这里不重复实现光栅器。

use super::home::{card_min_height, grid_layout, GRID_GAP, GRID_MAX_COLS, GRID_MIN_CARD};
use super::settings::{settings_columns, set_settings_category, SettingsCategory};
use super::theme;
use super::visual::{capture, capture_with_events, capture_with_scale, capture_with_scale_at_time, FrameCapture};
use super::widgets::BannerLevel;
use super::{Page, StarTrailApp};
use egui::{Context, Event, Key, Modifiers, PointerButton, Pos2};
use startrail_core::config::{InstanceCreate, Store};
use startrail_core::contracts::mock_service;
use startrail_core::model::{
    AppearancePreset, AppearanceSettings, BackgroundKind, LayoutDensity, MotionPreference,
    SettingsPatch, ThemeMode,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

const VIEWPORTS: [[f32; 2]; 3] = [[800.0, 520.0], [1160.0, 760.0], [1600.0, 900.0]];
const SETTINGS_CONTROLS: [&str; 13] = [
    "星港", "青森", "琥珀", "暮紫", "圆角", "布局密度", "背景亮度",
    "自定义主色", "应用并保存", "恢复默认", "100%", "85%", "标准",
];
/// 所有视口下设置页顶部必然可见的外观控件（窄/矮窗口会裁掉更靠下的控件）。
const SETTINGS_TOP_CONTROLS: [&str; 4] = ["星港", "青森", "琥珀", "暮紫"];

fn ctx() -> Context {
    let c = Context::default();
    theme::apply_visuals(&c, ThemeMode::Dark, &AppearanceSettings::default());
    c
}

/// 预置离线清单缓存，保证 bootstrap 不触发真实网络请求。
fn seed_offline_manifest(store: &Store) {
    let path = store.paths().cache_dir().join("version_manifest_v2.json");
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    let manifest = serde_json::json!({
        "latest": {"release": "1.21.4", "snapshot": "24w45a"},
        "versions": (1..=4).map(|i| serde_json::json!({
            "id": format!("1.21.{i}"),
            "type": "release",
            "url": "",
            "time": "2026-01-01T00:00:00+00:00",
            "releaseTime": "2026-01-01T00:00:00+00:00"
        })).collect::<Vec<_>>()
    });
    let _ = std::fs::write(path, serde_json::to_vec(&manifest).unwrap());
}

fn drain(ctx: &Context, app: &mut StarTrailApp) {
    for _ in 0..200 {
        app.tick(ctx);
        if !app.worker.busy.values().any(|_| true) {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn fixture(
    name: &str,
    count: usize,
    long_names: bool,
    mode: ThemeMode,
    c: &Context,
) -> (std::path::PathBuf, Arc<Store>, StarTrailApp) {
    let root = std::env::temp_dir().join(format!("startrail-visual-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let store = Arc::new(Store::open(&root).unwrap());
    seed_offline_manifest(&store);
    store.update_settings(SettingsPatch { theme: Some(mode), ..Default::default() }).unwrap();
    for i in 0..count {
        let title = if long_names {
            format!("超长实例名称测试-{i:02}-Minecraft 1.21.4 Fabric 整合包与自定义模组集合路径验证-窄窗口卡片省略号校验")
        } else {
            format!("实例 {i:02}")
        };
        store.create_instance(InstanceCreate {
            name: title,
            version_id: if i % 2 == 0 { "1.21.4" } else { "1.20.1" }.into(),
            ..Default::default()
        }).unwrap();
    }
    let svc = Arc::new(mock_service(store.clone()));
    let mut app = StarTrailApp::from_ctx(c, svc);
    drain(c, &mut app);
    assert_eq!(app.instances.len(), count, "{name}: 离线夹具实例未就绪");
    app.settings.appearance.motion = MotionPreference::Reduced;
    app.sync_visuals(c);
    (root, store, app)
}

/// 页面品牌、导航与核心内容的语义断言（全部来自真实 Shape::Text）。
fn assert_page_labels(frame: &FrameCapture, page: Page) {
    let label = &frame.label;
    let text = &frame.text;
    assert!(
        text.contains("星轨 StarTrail") || text.contains("星轨启动器") || frame.text_entries.iter().any(|(t, _)| t == "星轨"),
        "{label}: 缺少品牌标题"
    );
    assert!(text.contains(page.label()), "{label}: 缺少页面标题 {}", page.label());
    for nav in Page::ALL {
        assert!(text.contains(nav.nav_label()), "{label}: 缺少导航项 {}", nav.nav_label());
    }
    // 仅断言可见顶部内容：egui 会裁掉滚动区外文本 shape，靠下分区在 800x520 下不应误判。
    match page {
        Page::Home => {
            assert!(
                ["安装游戏与加载器", "选择离线档案", "登录微软账号", "前往配置", "启动游戏", "停止游戏", "创建第一个实例", "新建实例"].iter().any(|s| text.contains(s)),
                "{label}: 缺少左侧启动面板的实际主操作"
            );
            assert!(!text.contains("我的实例 ("), "{label}: 首页不应再绘制实例卡片网格");
        }
        Page::Instances => {
            assert!(
                text.contains("我的实例") || text.contains("还没有游戏实例") || text.contains("新建实例"),
                "{label}: 实例管理页缺少实例列表或创建入口"
            );
        }
        Page::Download => {
            for s in ["资源检索", "搜索 CurseForge", "Modrinth"] {
                assert!(text.contains(s), "{label}: 缺少下载中心内容 {s}");
            }
        }
        Page::Versions => {
            assert!(text.contains("官方版本清单"), "{label}: 缺少版本管理内容");
        }
        Page::Logs => {
            assert!(text.contains("运行中进程"), "{label}: 缺少运行日志内容");
        }
        Page::Settings => {
            assert!(text.contains("外观与自定义"), "{label}: 缺少外观分区");
            for s in SETTINGS_TOP_CONTROLS {
                assert!(text.contains(s), "{label}: 缺少设置控件 {s}");
            }
        }
    }
}


fn assert_frame(frame: &FrameCapture, page: Page) -> usize {
    frame.assert_geometry();
    let offscreen_scroll = frame.assert_layout();
    assert_page_labels(frame, page);
    offscreen_scroll
}

#[test]
fn grid_columns_are_equal_and_last_row_never_stretches() {
    for net in [260.0, 500.0, 754.0, 900.0, 1160.0, 1600.0] {
        let (cols, col_w) = grid_layout(net, GRID_GAP, GRID_MIN_CARD, GRID_MAX_COLS);
        assert!((1..=GRID_MAX_COLS).contains(&cols));
        let spanned = col_w * cols as f32 + GRID_GAP * (cols - 1) as f32;
        assert!(spanned <= net + 0.01, "列宽总和不得超过净宽: {spanned} > {net}");
        for n in 0..=5 {
            let rows = ((n + cols - 1) / cols).max(1);
            let last = n - (rows - 1) * cols;
            let last_w = last as f32 * col_w + (last.saturating_sub(1)) as f32 * GRID_GAP;
            assert!(last_w <= spanned + 0.01, "最后一行不得拉满整行: {last_w} vs {spanned}");
        }
    }
    let (c1, w1) = grid_layout(760.0, GRID_GAP, GRID_MIN_CARD, GRID_MAX_COLS);
    let (c2, w2) = grid_layout(1160.0, GRID_GAP, GRID_MIN_CARD, GRID_MAX_COLS);
    assert!(c2 > c1 && w2 > 0.0 && w1 > 0.0);
    assert!(card_min_height(LayoutDensity::Compact) < card_min_height(LayoutDensity::Spacious));
}

#[test]
fn settings_two_columns_are_bounded_and_collapse_when_narrow() {
    let (l, r) = settings_columns(1160.0 - 206.0, 14.0).expect("1160 宽应双栏");
    assert!((l - r).abs() < 0.01 && l > 366.0);
    assert!(l + 14.0 + r <= 1160.0 - 206.0 + 0.01);
    assert!(settings_columns(700.0, 14.0).is_none(), "700 窄宽应折叠为单列");
    assert!(settings_columns(800.0, 14.0).is_some(), "800 宽应容纳双栏");
    let (l2, r2) = settings_columns(1600.0 - 206.0, 14.0).unwrap();
    assert!(l2 > l && r2 > r);
    let desktop_content = |w: f32| w - 222.0 - 40.0;
    assert!(800.0 - 28.0 < 900.0 && desktop_content(1160.0) < 900.0, "800/1160 应折叠为单列");
    assert!(desktop_content(1600.0) >= 900.0 && settings_columns(desktop_content(1600.0), 16.0).is_some());
}

#[test]
fn viewport_matrix_real_meshes_are_finite_clipped_and_labeled() {
    let started = Instant::now();
    let mut scroll_shapes = 0usize;
    // 深浅两套 Context 各只应用一次视觉；避免反复 set_visuals 触发 egui galley 缓存失效。
    let c_dark = ctx();
    let c_light = ctx();
    theme::apply_visuals(&c_light, ThemeMode::Light, &AppearanceSettings::default());
    for (count, long_names) in [(0, false), (1, false), (3, false), (5, false), (5, true)] {
        let name = format!("matrix-n{count}-{}", if long_names { "long" } else { "short" });
        for (mode, c) in [(ThemeMode::Dark, &c_dark), (ThemeMode::Light, &c_light)] {
            let (root, _store, mut app) = fixture(&name, count, long_names, mode, c);
            for (vi, &size) in VIEWPORTS.iter().enumerate() {
                for page in Page::ALL {
                    app.page = page;
                    let label = format!("{name}-v{vi}-{mode:?}-{page:?}");
                    let frame = capture(c, size, &mut app, &label);
                    scroll_shapes += assert_frame(&frame, page);
                    assert!(frame.stats.meshes > 0 && frame.stats.visible_triangles > 0);
                    if long_names && page == Page::Instances {
                        assert!(frame.text.contains("超长实例名称"), "{label}: 长名称未渲染");
                    }
                }
            }
            std::fs::remove_dir_all(&root).unwrap();
        }
    }
    // Per-page budget stays at 6 s; the sixth independent Instances page increases the matrix by 20%.
    let budget = Duration::from_secs(6 * Page::ALL.len() as u64);
    assert!(
        started.elapsed() < budget,
        "矩阵耗时超过每页预算 {:?}: {:?}",
        budget, started.elapsed()
    );
    assert!(scroll_shapes > 0, "矩阵中应存在被有效滚动裁剪的离屏形状");
}

/// 在真正的分类内容滚动区域取样，验证下方控件可达，而非要求所有设置首帧同时显示。
fn collect_settings_text(c: &Context, app: &mut StarTrailApp, size: [f32; 2], label: &str, needles: &[&str]) -> String {
    let frame = capture(c, size, app, label);
    frame.assert_geometry();
    frame.assert_layout();
    let mut seen = frame.text.clone();
    let start_time = c.input(|i| i.time).max(0.0);
    for step in 0..32 {
        if needles.iter().all(|s| seen.contains(s)) { break; }
        let events = vec![
            Event::PointerMoved(Pos2::new(size[0].min(1200.0) - 80.0, 360.0)),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -180.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: Modifiers::NONE,
            },
        ];
        let f = capture_with_scale_at_time(c, size, 1.0, app, &format!("{label}-scroll-{step}"), events, start_time + f64::from(step + 1) / 30.0);
        f.assert_geometry();
        f.assert_layout();
        seen.push_str(&f.text);
    }
    // Restore the real scroll position before subsequent top-of-page assertions.
    let finish_time = c.input(|i| i.time).max(0.0);
    for step in 0..8 {
        let events = vec![
            Event::PointerMoved(Pos2::new(size[0].min(1200.0) - 80.0, 360.0)),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, 720.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: Modifiers::NONE,
            },
        ];
        let f = capture_with_scale_at_time(c, size, 1.0, app, &format!("{label}-restore-{step}"), events,
            finish_time + f64::from(step + 1) / 30.0);
        f.assert_geometry();
        f.assert_layout();
    }
    seen
}

#[test]
fn settings_sections_and_appearance_controls_are_visible() {
    let expected: &[(SettingsCategory, &[&str])] = &[
        (SettingsCategory::Appearance, &SETTINGS_CONTROLS),
        (SettingsCategory::GameJava, &["游戏与 Java 运行时", "默认 Java 路径", "显式安装 Java 21"]),
        (SettingsCategory::DownloadLaunch, &["下载与启动行为", "下载并发", "游戏启动后最小化启动器"]),
        (SettingsCategory::IntegrationsAccounts, &["账号与平台集成", "Microsoft Client ID", "CurseForge API v1 密钥"]),
        (SettingsCategory::StorageAbout, &["存储与关于", "打开数据目录", "StarTrail v"]),
    ];
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        for size in [VIEWPORTS[0], VIEWPORTS[2]] {
            let c = ctx();
            let name = format!("settings-full-{mode:?}-{size:?}");
            let (root, _store, mut app) = fixture(&name, 1, false, mode, &c);
            app.page = Page::Settings;
            for &(category, needles) in expected {
                set_settings_category(&c, category);
                let label = format!("{name}-{category:?}");
                let seen = collect_settings_text(&c, &mut app, size, &label, needles);
                for needle in needles { assert!(seen.contains(needle), "{label}: 缺少设置控件 {needle}"); }
                assert!(!seen.contains("1.000") && !seen.contains("0.850"), "{label}: 不应显示裸比例");
            }
            std::fs::remove_dir_all(&root).unwrap();
        }
    }
}

#[test]
fn interaction_and_geometry_smoke() {
    let c = ctx();
    let (root, _store, mut app) = fixture("smoke", 3, false, ThemeMode::Dark, &c);
    let size = VIEWPORTS[1];
    let screen = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(size[0], size[1]));

    // 真实快捷键输入驱动页面切换，并逐页检查实际 mesh 与布局。
    for (key, page) in [
        (Key::Num2, Page::Instances),
        (Key::Num3, Page::Download),
        (Key::Num4, Page::Versions),
        (Key::Num5, Page::Logs),
        (Key::Num6, Page::Settings),
        (Key::Num1, Page::Home),
    ] {
        let events = vec![
            Event::ModifiersChanged(Modifiers::CTRL),
            Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::CTRL,
            },
        ];
        let frame = capture_with_events(&c, size, &mut app, &format!("smoke-{key:?}"), events);
        assert_eq!(app.page, page, "Ctrl+{key:?} 未切换页面");
        assert_frame(&frame, page);
    }

    // 同一状态连续两帧的真实 mesh 几何/颜色指纹必须一致（无随机/时间漂移）。
    let a = capture(&c, size, &mut app, "smoke-det-a");
    let b = capture(&c, size, &mut app, "smoke-det-b");
    assert_eq!(a.mesh_signature(), b.mesh_signature(), "同状态帧几何必须确定性一致");

    // 用实际 theme 按钮文本包围盒中心点击，验证浅色主题切换与真实绘制。
    let toggle = c.memory(|m| m.data.get_temp::<egui::Rect>(egui::Id::new("startrail-test-top-theme-rect")))
        .expect("缺少顶部主题按钮的真实命中矩形")
        .center();
    let events = vec![
        Event::ModifiersChanged(Modifiers::NONE),
        Event::PointerMoved(toggle),
        Event::PointerButton { pos: toggle, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
        Event::PointerButton { pos: toggle, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE },
    ];
    let input = egui::RawInput {
        screen_rect: Some(screen),
        time: Some(0.0),
        events,
        ..Default::default()
    };
    let mut out = c.run_ui(input, |ui| app.draw(ui));
    out.textures_delta.clear();
    assert_eq!(app.settings.theme, ThemeMode::Light, "点击浅色主题按钮未生效");
    let after = capture(&c, size, &mut app, "smoke-light");
    assert_frame(&after, Page::Home);
    assert_ne!(a.mesh_signature(), after.mesh_signature(), "深浅主题应改变真实 mesh 输出");
    assert_eq!(c.theme(), egui::Theme::Light, "egui 全局主题未同步");

    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn appearance_draft_persistence_and_custom_palette_in_real_meshes() {
    let root = std::env::temp_dir().join(format!("startrail-visual-appearance-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    // 旧版配置（无 appearance 字段），验证旧配置平滑迁移到新外观字段。
    let legacy = serde_json::json!({"theme": "dark", "downloadConcurrency": 4});
    std::fs::write(root.join("config.json"), serde_json::to_vec(&legacy).unwrap()).unwrap();
    let store = Arc::new(Store::open(&root).unwrap());
    seed_offline_manifest(&store);
    assert_eq!(store.settings().appearance, AppearanceSettings::default());
    let c = ctx();
    let mut app = StarTrailApp::from_ctx(&c, Arc::new(mock_service(store.clone())));
    drain(&c, &mut app);
    let old_palette = app.palette;

    // 草稿即时预览不落盘；设置页显示取消草稿控件。
    app.page = Page::Settings;
    let mut draft = app.active_appearance();
    draft.preset = AppearancePreset::Twilight;
    draft.corner_radius = 16.0;
    draft.background = BackgroundKind::None;
    app.settings_ui.appearance_draft = Some(draft.clone());
    app.sync_visuals(&c);
    assert_eq!(app.palette.accent, theme::palette_for(ThemeMode::Dark, &draft).accent);
    assert_eq!(store.settings().appearance, AppearanceSettings::default(), "草稿不得提前写盘");
    let draft_frame = capture(&c, VIEWPORTS[2], &mut app, "appearance-draft");
    assert_frame(&draft_frame, Page::Settings);
    let mut draft_needles: Vec<_> = SETTINGS_CONTROLS.iter().copied().filter(|s| *s != "标准").collect();
    draft_needles.push("取消草稿");
    let draft_text = collect_settings_text(&c, &mut app, VIEWPORTS[2], "appearance-draft-controls", &draft_needles);
    for needle in &draft_needles { assert!(draft_text.contains(needle), "appearance-draft: 缺少 {needle}"); }
    assert!(draft_text.contains("取消草稿"), "草稿态应显示取消草稿");

    // 取消草稿恢复旧外观。
    app.settings_ui.appearance_draft = None;
    app.sync_visuals(&c);
    assert_eq!(app.palette.accent, old_palette.accent);

    // 应用自定义主色 + Aomori 预设，通过 worker 原子落盘并在重开 Store 后保留。
    let mut custom = AppearanceSettings::with_preset(AppearancePreset::Aomori);
    custom.accent = Some("#ef476f".into());
    custom.corner_radius = 14.0;
    custom.density = LayoutDensity::Compact;
    custom.motion = MotionPreference::Reduced;
    custom.background = BackgroundKind::Procedural;
    app.apply_appearance_now(&c, custom.clone());
    drain(&c, &mut app);
    let reopened = Store::open(&root).unwrap();
    assert_eq!(reopened.settings().appearance, custom);
    assert_eq!(reopened.settings().download_concurrency, 4, "旧配置字段不得丢失");
    assert_eq!(app.settings.appearance, custom);
    let expected_accent = theme::palette_for(ThemeMode::Dark, &custom).accent;
    assert_eq!(app.palette.accent, expected_accent, "自定义主色未生效");
    assert_ne!(app.palette.accent, theme::palette_for(ThemeMode::Dark, &AppearanceSettings::default()).accent);
    assert!(theme::contrast_ratio(app.palette.accent, app.palette.surface) >= 4.5, "自定义主色对比度不足");
    assert_eq!(c.style_of(c.theme()).visuals.hyperlink_color, app.palette.accent);

    let mut custom_sig = None;
    for page in [Page::Home, Page::Settings] {
        app.page = page;
        let frame = capture(&c, VIEWPORTS[1], &mut app, &format!("custom-{page:?}"));
        assert_frame(&frame, page);
        assert!(frame.has_vertex_color(app.palette.accent), "{}: 真实 mesh 未出现自定义主色", frame.label);
        if page == Page::Home {
            custom_sig = Some(frame.mesh_signature());
        }
    }

    // 切换预设后，实际 mesh 颜色与几何指纹变化。
    let amber = AppearanceSettings::with_preset(AppearancePreset::Amber);
    app.apply_appearance_now(&c, amber.clone());
    drain(&c, &mut app);
    app.page = Page::Home;
    let _ = capture(&c, VIEWPORTS[1], &mut app, "appearance-amber-transition-start");
    let settled = c.input(|i| i.time) + f64::from(theme::PAGE_SECS) + 0.016;
    let amber_frame = capture_with_scale_at_time(&c, VIEWPORTS[1], 1.0, &mut app, "appearance-amber", vec![], settled);
    assert_frame(&amber_frame, Page::Home);
    assert_ne!(amber_frame.mesh_signature(), custom_sig.unwrap(), "预设切换未改变真实 mesh");
    assert!(amber_frame.has_vertex_color(theme::palette_for(ThemeMode::Dark, &amber).accent));

    // 恢复默认同样持久化，且不破坏其他旧字段。
    app.apply_appearance_now(&c, AppearanceSettings::default());
    drain(&c, &mut app);
    let final_store = Store::open(&root).unwrap();
    assert_eq!(final_store.settings().appearance, AppearanceSettings::default());
    assert_eq!(final_store.settings().download_concurrency, 4);
    let default_frame = capture(&c, VIEWPORTS[1], &mut app, "appearance-default");
    assert_frame(&default_frame, Page::Home);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn account_modal_and_offline_home_geometry_across_themes_and_sizes() {
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let c = ctx();
        theme::apply_visuals(&c, mode, &AppearanceSettings::default());
        let (root, store, mut app) = fixture(&format!("account-modal-{mode:?}"), 3, false, mode, &c);
        store.create_offline_profile("StarTrailDev").unwrap();
        store.create_offline_profile("TestPlayer").unwrap();
        store.create_offline_profile("VoxelLab").unwrap();
        app.refresh_account(&c);
        drain(&c, &mut app);
        assert_eq!(app.account.mode, startrail_core::model::AccountMode::Offline);

        for &size in &[VIEWPORTS[0], VIEWPORTS[1]] {
            // 1) 离线模式下首页横幅与网格几何完整、不误报未登录
            app.page = Page::Home;
            app.dialogs.account_center = false;
            let home_frame = capture(&c, size, &mut app, &format!("offline-home-{mode:?}-{size:?}"));
            assert_frame(&home_frame, Page::Home);
            assert!(home_frame.text.contains("仅单人/离线服"));
            assert!(!home_frame.text.contains("正版已登录"));

            // 2) 独立账号中心弹窗（与 tools/visual-preview Account 场景同构；egui::Modal 首帧为 sizing pass，次帧稳定居中绘制）
            app.dialogs.account_center = true;
            let _ = capture(&c, size, &mut app, &format!("account-modal-warmup-{mode:?}-{size:?}"));
            let modal_frame = capture(&c, size, &mut app, &format!("account-modal-{mode:?}-{size:?}"));
            modal_frame.assert_geometry();
            let _ = modal_frame.assert_layout();
            assert!(modal_frame.text.contains("账号中心"), "{}: 缺少账号中心标题", modal_frame.label);
            assert!(modal_frame.text.contains("关闭"), "{}: 缺少关闭按钮", modal_frame.label);
            assert!(modal_frame.text.contains("本地离线档案"), "{}: 缺少本地离线档案标签", modal_frame.label);
            assert!(modal_frame.text.contains("VoxelLab"), "{}: 缺少当前启用离线档案昵称", modal_frame.label);
            assert!(!modal_frame.text.contains("微软正版 · 已登录"));
            app.dialogs.account_center = false;
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[test]
fn responsive_dialogs_keep_actions_visible_and_clipped_across_matrix() {
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let c = ctx();
        let (root, _store, mut app) = fixture(&format!("modal-matrix-{mode:?}"), 5, true, mode, &c);
        let inst = app.instances[0].clone();
        app.page = Page::Home;
        for &size in VIEWPORTS.iter() {
            for kind in ["editor", "clone", "delete"] {
                match kind {
                    "editor" => app.dialogs.open_instance_editor(Some(&inst)),
                    "clone" => app.dialogs.open_clone(inst.id.clone(), inst.name.clone()),
                    _ => app.dialogs.open_delete_instance(inst.id.clone(), inst.name.clone()),
                }
                let label = format!("modal-{kind}-{mode:?}-{:?}", size);
                let _ = capture(&c, size, &mut app, &format!("{label}-warmup"));
                let frame = capture(&c, size, &mut app, &label);
                assert_frame(&frame, Page::Home);
                assert!(frame.text.contains("关闭"), "{label}: 弹窗缺少关闭按钮");
                let expected = match kind {
                    "editor" => ["编辑实例", "保存修改", "取消"],
                    "clone" => ["克隆实例", "确认克隆", "取消"],
                    _ => ["确认删除实例", "永久删除", "取消"],
                };
                for s in expected {
                    assert!(frame.text.contains(s), "{label}: 弹窗缺少 {s}");
                }
                if kind == "editor" {
                    assert!(frame.text.contains(&inst.name), "{label}: 编辑器未显示长实例名");
                }
                app.dialogs.instance_editor = None;
                app.dialogs.clone = None;
                app.dialogs.delete_instance = None;
            }
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[test]
fn hero_primary_cta_is_visible_and_unoccluded_at_target_viewports() {
    let cta_labels = [
        "安装游戏与加载器", "选择离线档案", "登录微软账号", "前往配置",
        "启动游戏", "停止游戏", "创建第一个实例",
    ];
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let c = ctx();
        let (root, _store, mut app) = fixture(&format!("cta-{mode:?}"), 5, true, mode, &c);
        app.page = Page::Home;
        for &size in VIEWPORTS.iter() {
            let label = format!("cta-{mode:?}-{:?}", size);
            let frame = capture(&c, size, &mut app, &label);
            assert_frame(&frame, Page::Home);
            let cta = cta_labels.iter().find_map(|l| {
                frame.text_entries.iter()
                    .find(|(t, r)| t == l && r.is_positive())
                    .map(|(_, r)| (*l, *r))
            }).unwrap_or_else(|| panic!("{label}: 主按钮标题缺失"));
            assert!(
                cta.1.min.x >= 0.0 && cta.1.min.y >= 0.0
                    && cta.1.max.x <= frame.screen.max.x - 2.0
                    && cta.1.max.y <= frame.screen.max.y - 2.0,
                "{label}: 主按钮 `{}` 越出视口 {:?}", cta.0, cta.1
            );
            assert!(cta.1.center().x <= frame.screen.width() * 0.46 && cta.1.center().y >= 48.0,
                "{label}: 主启动按钮必须位于左侧启动面板，而非顶部导航或底部悬浮栏");
            let area = cta.1.area();
            for (text, r) in &frame.text_entries {
                if text == &cta.0 || !r.is_positive() || !r.intersects(cta.1) {
                    continue;
                }
                let overlap = r.intersect(cta.1).area();
                assert!(overlap < area * 0.25, "{label}: 文本 `{text}` 遮挡主按钮 `{}`", cta.0);
            }
            assert!(frame.has_vertex_color(app.palette.accent), "{label}: 主按钮强调色缺失");

            app.toasts.push((BannerLevel::Error, "超长错误横幅用于验证通知浮层不得覆盖首页主启动按钮与关键操作区".into()));
            let toast_frame = capture(&c, size, &mut app, &format!("{label}-toast"));
            assert_frame(&toast_frame, Page::Home);
            for (text, r) in &toast_frame.text_entries {
                if text.contains("超长错误横幅") && r.is_positive() && r.intersects(cta.1) {
                    assert!(r.intersect(cta.1).area() < area * 0.25, "{label}: 通知浮层遮挡主按钮");
                }
            }
            app.toasts.clear();
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[test]
fn hidpi_scaling_preserves_finite_clipped_geometry() {
    let c = ctx();
    let (root, _store, mut app) = fixture("hidpi", 5, true, ThemeMode::Dark, &c);
    for &size in &[VIEWPORTS[0], VIEWPORTS[2]] {
        for ppp in [1.0, 1.25, 1.5, 2.0] {
            for page in [Page::Home, Page::Settings, Page::Download] {
                app.page = page;
                let label = format!("hidpi-{:?}-ppp{ppp}-{page:?}", size);
                let frame = capture_with_scale(&c, size, ppp, &mut app, &label, Vec::new());
                assert_frame(&frame, page);
                assert!(frame.stats.meshes > 0 && frame.stats.visible_triangles > 0);
                assert!((frame.screen.max.x - size[0] * ppp).abs() < 0.01);
                assert!((frame.screen.max.y - size[1] * ppp).abs() < 0.01);
            }
        }
    }
    std::fs::remove_dir_all(&root).unwrap();
}

/// Exercise the real scroll area, not just its initially offscreen shapes. A narrow
/// Windows Download page can create painter rectangles below the viewport; when
/// scrolling reveals the import section, geometry must still pass the visible checks.
#[test]
fn download_wheel_scroll_reveals_import_without_visible_overflow() {
    let size = VIEWPORTS[0];
    // Place the pointer inside the scroll body, away from its edge/scrollbar.
    let pointer = Pos2::new(size[0] - 80.0, 300.0);
    for long_names in [false, true] {
        let c = ctx();
        let label = format!("download-scroll-{}", if long_names { "long" } else { "short" });
        let (root, _store, mut app) = fixture(&label, if long_names { 5 } else { 0 }, long_names, ThemeMode::Dark, &c);
        app.page = Page::Download;
        let first = capture(&c, size, &mut app, &format!("{label}-top"));
        assert_frame(&first, Page::Download);
        let initial_signature = first.mesh_signature();
        let import_is_visible = |frame: &FrameCapture| {
            frame.has_unclipped_text("整合包导入（ZIP 预览 / Modrinth .mrpack）")
        };
        assert!(!import_is_visible(&first), "{label}: 导入区应最初位于下方，保证滚动测试真实有意义");
        let mut revealed = false;
        let mut changed = false;
        for n in 0..30 {
            let events = vec![
                Event::PointerMoved(pointer),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -140.0),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: Modifiers::NONE,
                },
            ];
            let frame = capture_with_scale_at_time(
                &c, size, 1.0, &mut app, &format!("{label}-wheel-{n}"), events,
                f64::from(n + 1) / 30.0,
            );
            frame.assert_geometry();
            frame.assert_layout();
            changed |= frame.mesh_signature() != initial_signature;
            revealed |= import_is_visible(&frame);
            if revealed { break; }
        }
        assert!(changed, "{label}: 鼠标滚轮事件未改变真实页面几何");
        assert!(revealed, "{label}: 鼠标滚轮未把整合包导入标题滚入可视区");
        std::fs::remove_dir_all(&root).unwrap();
    }
}

/// R10：默认无全窗壁纸；可选背景仅能出现在右侧主页，实例库仍为独立页面。
#[test]
fn classic_home_omits_full_window_wallpaper_and_keeps_independent_instance_grid() {
    let c = ctx();
    let (root, _store, mut app) = fixture("r10-classic-home", 3, false, ThemeMode::Light, &c);
    app.page = Page::Home;
    let size = VIEWPORTS[1];
    let first = capture(&c, size, &mut app, "r10-home-warmup");
    first.assert_geometry();
    let frame = capture(&c, size, &mut app, "r10-default-home");
    assert_frame(&frame, Page::Home);
    assert_eq!(app.settings.appearance.background, BackgroundKind::None);
    assert!(!frame.text.contains("我的实例 (3)"), "首页不能重新出现完整实例网格");
    let custom_tex = c.load_texture("r10-optional-bg", egui::ColorImage::filled([8, 8], egui::Color32::from_rgb(72, 110, 145)), egui::TextureOptions::LINEAR);
    let custom_id = custom_tex.id();
    app.settings_ui.background_texture = Some(custom_tex);
    app.settings.appearance.background = BackgroundKind::Image;
    app.settings.appearance.background_opacity = 0.75;
    let _ = capture(&c, size, &mut app, "r10-optional-background-warmup");
    let frame = capture(&c, size, &mut app, "r10-optional-background");
    assert_frame(&frame, Page::Home);
    let image_bounds: Vec<_> = frame.primitives.iter().filter_map(|primitive| {
        if let egui::epaint::Primitive::Mesh(mesh) = &primitive.primitive {
            if mesh.texture_id != custom_id || mesh.vertices.is_empty() { return None; }
            let mut bounds = egui::Rect::NOTHING;
            for vertex in &mesh.vertices { bounds.extend_with(vertex.pos); }
            Some(bounds.intersect(primitive.clip_rect).intersect(frame.screen))
        } else { None }
    }).collect();
    assert!(!image_bounds.is_empty(), "可选自定义背景必须实际绘制纹理");
    assert!(image_bounds.iter().all(|b| b.left() >= frame.screen.width() * 0.20 && b.top() >= 42.0 && b.area() < frame.screen.area()*0.80), "背景不得覆盖左侧启动区或顶栏: {image_bounds:?}");
    app.page = Page::Instances;
    let instances = capture(&c, size, &mut app, "r10-instance-grid");
    assert_frame(&instances, Page::Instances);
    for name in ["实例 00", "实例 01", "实例 02"] {
        assert!(instances.text.contains(name), "独立实例页缺少 {name}");
    }
    std::fs::remove_dir_all(&root).unwrap();
}

/// 点击真实顶栏导航与窗口控制图标；验证导航切换稳定、原生 viewport 命令正确发出。
#[test]
fn r9_top_navigation_clicks_and_window_controls_emit_native_commands() {
    let c = ctx();
    let size = VIEWPORTS[1];
    let screen = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(size[0], size[1]));
    let (root, _store, mut app) = fixture("r9-titlebar", 1, false, ThemeMode::Dark, &c);
    let mut time = 1.0;
    for (label, expected) in [("实例", Page::Instances), ("首页", Page::Home), ("设置", Page::Settings)] {
        let f = capture_with_scale_at_time(&c, size, 1.0, &mut app, "nav-click-warmup", vec![], time);
        let r = f.text_entries.iter().find(|(t, rect)| t == label && rect.center().y < 50.0)
            .map(|(_, r)| *r).expect("顶栏真实标签");
        let pos = r.center();
        time += 0.1;
        let mut input = egui::RawInput { screen_rect: Some(screen), time: Some(time), ..Default::default() };
        input.events = vec![Event::PointerMoved(pos), Event::PointerButton {pos,button:PointerButton::Primary,pressed:true,modifiers:Modifiers::NONE},
            Event::PointerButton {pos,button:PointerButton::Primary,pressed:false,modifiers:Modifiers::NONE}];
        let mut out = c.run_ui(input, |ui| app.draw(ui));
        out.textures_delta.clear();
        assert_eq!(app.page, expected, "点击 {label} 应切换页面");
        time += 0.1;
    }
    // Commands are tested through real egui input/output; actual OS chrome is verified by Windows build + manual smoke.
    for (idx, maximized) in [(0usize,false),(1,false),(1,true),(2,false)] {
        let mut input = egui::RawInput { screen_rect: Some(screen), time: Some(time), ..Default::default() };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().maximized = Some(maximized);
        let mut out = c.run_ui(input, |ui| app.draw(ui));
        out.textures_delta.clear();
        let r = c.memory(|m| m.data.get_temp::<egui::Rect>(egui::Id::new(("startrail-test-window-control", idx)))).expect("实际窗口按钮命中区域");
        let pos = r.center();
        time += 0.1;
        let mut input = egui::RawInput { screen_rect: Some(screen), time: Some(time), ..Default::default() };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().maximized = Some(maximized);
        input.events = vec![Event::PointerMoved(pos),Event::PointerButton{pos,button:PointerButton::Primary,pressed:true,modifiers:Modifiers::NONE},
            Event::PointerButton{pos,button:PointerButton::Primary,pressed:false,modifiers:Modifiers::NONE}];
        let mut out = c.run_ui(input, |ui| app.draw(ui));
        out.textures_delta.clear();
        let commands = &out.viewport_output.get(&egui::ViewportId::ROOT).expect("根视口输出").commands;
        assert!(commands.iter().any(|cmd| match (idx,maximized,cmd) {
            (0,_,egui::ViewportCommand::Minimized(true)) => true,
            (1,false,egui::ViewportCommand::Maximized(true)) => true,
            (1,true,egui::ViewportCommand::Maximized(false)) => true,
            (2,_,egui::ViewportCommand::Close) => true,
            _ => false,
        }), "窗口控制命令缺失: idx={idx}, maximized={maximized}, {commands:?}");
        time += 0.1;
    }
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn r11_home_customization_real_clicks_persist_and_restore_sections() {
    let c = ctx();
    let size = VIEWPORTS[1];
    let (root, store, mut app) = fixture("r11-custom-click", 2, false, ThemeMode::Light, &c);
    app.page = Page::Home;
    let mut t = 1.0;
    let mut render = |app: &mut StarTrailApp, events: Vec<Event>| {
        t += 0.1;
        capture_with_scale_at_time(&c, size, 1.0, app, "r11-custom-click", events, t)
    };
    let click = |pos: Pos2| vec![Event::PointerMoved(pos), Event::PointerButton{pos,button:PointerButton::Primary,pressed:true,modifiers:Modifiers::NONE}, Event::PointerButton{pos,button:PointerButton::Primary,pressed:false,modifiers:Modifiers::NONE}];
    let first = render(&mut app, vec![]);
    let btn = first.text_entries.iter().find(|(s,_)| s == "自定义主页").unwrap().1.center();
    let _ = render(&mut app, click(btn));
    let _ = render(&mut app, vec![]);
    let opened = render(&mut app, vec![]);
    assert!(opened.text.contains("已与本地配置同步"), "点击应打开真实自定义弹出层: {}", opened.text);
    let toggle = opened.text_entries.iter().filter(|(s,_)| s == "游戏资讯").max_by(|a,b| a.1.center().x.total_cmp(&b.1.center().x)).unwrap().1.center();
    let _ = render(&mut app, click(toggle));
    let draft = render(&mut app, vec![]);
    assert!(draft.text.contains("有未应用的更改"));
    let apply = draft.text_entries.iter().find(|(s,_)| s == "应用").unwrap().1.center();
    let _ = render(&mut app, click(apply));
    drain(&c, &mut app);
    let _ = render(&mut app, vec![]); // 等上一轮弹层结束布局。
    let applied = render(&mut app, vec![]);
    assert!(!app.settings.home_sections.game_news);
    assert!(!store.settings().home_sections.game_news);
    assert!(!applied.text_entries.iter().any(|(s,_)| s == "游戏资讯"));
    assert!(applied.text.contains("最近游玩"));
    let btn = applied.text_entries.iter().find(|(s,_)| s == "自定义主页").unwrap().1.center();
    let _ = render(&mut app, vec![Event::PointerMoved(btn)]);
    let _ = render(&mut app, click(btn));
    let _ = render(&mut app, vec![]);
    let opened = render(&mut app, vec![]);
    let reset = opened.text_entries.iter().find(|(s,_)| s == "恢复默认").unwrap_or_else(|| panic!("重新打开自定义弹层失败: {}",opened.text)).1.center();
    let _ = render(&mut app, click(reset));
    drain(&c, &mut app);
    let restored = render(&mut app, vec![]);
    assert_eq!(store.settings().home_sections, startrail_core::model::HomeSections::default());
    assert!(restored.text_entries.iter().any(|(s,_)| s == "游戏资讯"));
    restored.assert_geometry();
    restored.assert_layout();
    std::fs::remove_dir_all(&root).unwrap();
}

/// 首屏布局锁定，空闲不画任务、无重复快捷入口和技术表格；真实官方版本信息与公告入口存在。
#[test]
fn r11_home_idle_is_game_focused_without_dashboard() {
    let c = ctx();
    let (root, _store, mut app) = fixture("r11-game-home", 2, false, ThemeMode::Light, &c);
    app.page = Page::Home;
    for size in [VIEWPORTS[0], VIEWPORTS[1]] {
        let _ = capture(&c, size, &mut app, "r11-game-home-warmup");
        let frame = capture(&c, size, &mut app, "r11-game-home");
        assert_frame(&frame, Page::Home);
        assert!(!frame.text_entries.iter().any(|(s,_)| s == "快捷入口"), "首页不得重复快捷导航");
        assert!(!frame.text_entries.iter().any(|(s,_)| s == "任务动态"), "空闲首页必须隐藏任务动态");
        assert!(!frame.text_entries.iter().any(|(s,r)| (s == "分配内存" || s == "游戏目录") && r.center().x < frame.screen.width()*0.4), "左侧不得常驻技术规格表格");
        assert!(frame.text.contains("游戏资讯") || frame.text.contains("Minecraft 资讯"), "游戏资讯模块缺失");
        assert!(frame.text.contains("启动器公告") || frame.text.contains("星轨公告"), "实际公告模块缺失");
    }
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn r11_home_custom_text_real_edit_and_save() {
    let c = ctx();
    let size = VIEWPORTS[1];
    let (root, store, mut app) = fixture("r11-custom-text-click", 0, false, ThemeMode::Light, &c);
    app.page = Page::Home;
    let sections = startrail_core::model::HomeSections { shortcuts: false, recent_instances: false, tasks: false, game_news: false, announcements: false, custom_content: true };
    app.settings = store.update_settings(SettingsPatch { home_sections: Some(sections), ..Default::default() }).unwrap();
    app.toasts.clear();
    let mut t = 1.0;
    let mut render = |app: &mut StarTrailApp, events: Vec<Event>| {
        t += 0.1;
        capture_with_scale_at_time(&c, size, 1.0, app, "r11-custom-text-click", events, t)
    };
    let click = |pos: Pos2| vec![Event::PointerMoved(pos), Event::PointerButton{pos,button:PointerButton::Primary,pressed:true,modifiers:Modifiers::NONE}, Event::PointerButton{pos,button:PointerButton::Primary,pressed:false,modifiers:Modifiers::NONE}];
    let _ = render(&mut app, vec![]);
    let first = render(&mut app, vec![]);
    let edit = first.text_entries.iter().find(|(s,r)| s == "编辑" && r.center().x > 300.0).expect("右侧实际编辑按钮").1.center();
    let _ = render(&mut app, click(edit));
    let editor = render(&mut app, vec![]);
    let input = editor.text_entries.iter().find(|(s,_)| s.contains("记录服务器地址")).expect("实际文本编辑器").1.center();
    let _ = render(&mut app, click(input));
    let note = "星轨冒险：探索新的世界";
    let _ = render(&mut app, vec![Event::Text(note.into())]);
    let edited = render(&mut app, vec![]);
    assert!(edited.text.contains(note), "实际输入未显示: {}", edited.text);
    let save = edited.text_entries.iter().find(|(s,_)| s == "保存").expect("真实保存按钮").1.center();
    let _ = render(&mut app, click(save));
    drain(&c, &mut app);
    let final_frame = render(&mut app, vec![]);
    assert_eq!(Store::open(&root).unwrap().settings().home_custom_text, note);
    assert!(final_frame.text.contains(note));
    final_frame.assert_geometry();
    final_frame.assert_layout();
    std::fs::remove_dir_all(&root).unwrap();
}
