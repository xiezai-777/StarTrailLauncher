//! Headless 预览入口（仅注入到临时拷贝的 main.rs，不进入正式产物）。
//!
//! 完全复用生产 UI：egui::Context::run_ui(|ui| app.draw(ui)) -> textures_delta -> tessellate。
//! 不构造 HTML / 设计稿 / AI 图；仅把真实 painter 输出写为 JSON + RGBA 图集，由 raster.py 离屏栅格化。
use super::*;
use egui::{epaint::{ImageData, Primitive}, TextureId};
use serde_json::{json, Value};
use startrail_core::{config::{InstanceCreate, Store}, model::{AppearancePreset, AppearanceSettings, LoaderType, MotionPreference, SettingsPatch, ThemeMode}};
use std::{collections::BTreeMap, fs, path::{Path, PathBuf}, sync::atomic::Ordering, time::Duration};

fn tex_name(id: TextureId) -> String {
    match id {
        TextureId::Managed(i) => format!("m{i}"),
        TextureId::User(i) => format!("u{i}"),
    }
}

fn env_list(key: &str, default: &str) -> Vec<String> {
    let raw = std::env::var(key).unwrap_or_else(|_| default.to_string());
    raw.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

fn env_usize(key: &str, default: usize) -> usize {
    std::env::var(key).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

#[derive(Clone, Debug)]
struct Case {
    width: usize,
    height: usize,
    theme: ThemeMode,
    preset: AppearancePreset,
    instances: usize,
    long_names: bool,
    page: &'static str,
}

impl Case {
    fn id(&self) -> String {
        format!("{}x{}-{}-{}-{}{}-{}",
            self.width, self.height,
            match self.theme { ThemeMode::Dark => "dark", ThemeMode::Light => "light" },
            match self.preset { AppearancePreset::Starport => "starport", AppearancePreset::Aomori => "aomori", AppearancePreset::Amber => "amber", AppearancePreset::Twilight => "twilight" },
            self.instances,
            if self.long_names { "-long" } else { "" },
            self.page.to_ascii_lowercase())
    }
}

fn parse_cases() -> Result<Vec<Case>, String> {
    let mut cases = Vec::new();
    for size in env_list("STARTRAIL_PREVIEW_SIZE", "800x520,1160x760,1600x900") {
        let (w, h) = size.split_once('x').ok_or_else(|| format!("非法尺寸: {size}"))?;
        let width: usize = w.parse().map_err(|_| format!("非法宽度: {w}"))?;
        let height: usize = h.parse().map_err(|_| format!("非法高度: {h}"))?;
        if !(200..=4096).contains(&width) || !(200..=4096).contains(&height) {
            return Err(format!("尺寸越界: {size}"));
        }
        for theme in env_list("STARTRAIL_PREVIEW_THEME", "dark,light") {
            let theme = match theme.as_str() {
                "dark" => ThemeMode::Dark,
                "light" => ThemeMode::Light,
                other => return Err(format!("非法主题: {other}")),
            };
            for preset in env_list("STARTRAIL_PREVIEW_PRESETS", "starport") {
                let preset = match preset.as_str() {
                    "starport" => AppearancePreset::Starport, "aomori" => AppearancePreset::Aomori,
                    "amber" => AppearancePreset::Amber, "twilight" => AppearancePreset::Twilight,
                    other => return Err(format!("非法外观预设: {other}")),
                };
            for inst in env_list("STARTRAIL_PREVIEW_INSTANCES", "0,1,3,5,5-long") {
                let (count, long_names) = match inst.as_str() {
                    "long" | "5-long" => (5, true),
                    "0-long" => (0, true),
                    other => (other.parse::<usize>().map_err(|_| format!("非法实例数: {other}"))?, false),
                };
                if count > 12 { return Err(format!("实例数过多: {count}")); }
                for page in env_list("STARTRAIL_PREVIEW_PAGES", "Home,Settings") {
                    let page = if page.eq_ignore_ascii_case("all") { "all" } else { page.as_str() };
                    let pages: &[&'static str] = match page {
                        "Home" | "home" => &["Home"],
                        "HomePlayer" | "homeplayer" => &["HomePlayer"],
                        "SkinHome" | "skinhome" => &["SkinHome"],
                        "SkinEditor" | "skineditor" => &["SkinEditor"],
                        "Instances" | "instances" => &["Instances"],
                        "Account" | "account" => &["Account"],
                        "Download" | "download" => &["Download"],
                        "Versions" | "versions" => &["Versions"],
                        "Logs" | "logs" => &["Logs"],
                        "Settings" | "settings" => &["Settings"],
                        "SettingsJava" => &["SettingsJava"],
                        "SettingsLaunch" => &["SettingsLaunch"],
                        "SettingsAccounts" => &["SettingsAccounts"],
                        "SettingsAbout" => &["SettingsAbout"],
                        "SettingsAll" => &["Settings", "SettingsJava", "SettingsLaunch", "SettingsAccounts", "SettingsAbout"],
                        "all" => &["Home", "Instances", "Download", "Versions", "Logs", "Settings"],
                        other => return Err(format!("非法页面: {other}")),
                    };
                    for &p in pages {
                        cases.push(Case { width, height, theme, preset, instances: count, long_names, page: p });
                    }
                }
            }
            }
        }
    }
    Ok(cases)
}

fn instance_fixtures(long_names: bool) -> Vec<(&'static str, &'static str, LoaderType, u32, Option<&'static str>)> {
    if long_names {
        vec![
            ("超长实例名称压力测试-崇山峻岭星港联机生存整合包第一赛季完整版极限命名边界校验-对窄窗口卡片网格的高度与省略号进行压力测试-01", "1.21.1", LoaderType::Vanilla, 4096, Some("用于校验长名称在窄窗口与卡片网格中的截断、省略和换行行为")),
            ("Fabric 多线程光影优化与大型模组集合长期存档测试专用实例-第二赛季-含超长备注与中文说明用于检查卡片按钮和启动区不溢出边界", "1.20.1", LoaderType::Fabric, 8192, Some("/very/long/local/path/that/must/not/break/layout/or/leak/credentials")),
            ("铸星协议整合包 · 超长命名边界验证 · 不可仅靠宽度假设的复杂中文标题与多层修饰符用于核对设置页与主页同时渲染时的稳定性测试", "1.21.1", LoaderType::NeoForge, 6144, None),
            ("Atlas of Starlight Extended Modpack Dev Build 2026 International", "1.21.4", LoaderType::Forge, 8192, Some("Long ASCII title wrapping and baseline alignment check")),
            ("极简原版-短名对照", "1.21.1", LoaderType::Vanilla, 2048, None),
        ]
    } else {
        vec![
            ("Minecraft 1.21.1 · 原版", "1.21.1", LoaderType::Vanilla, 4096, None),
            ("Fabric · 轻量生存", "1.20.1", LoaderType::Fabric, 4096, None),
            ("铸星协议 · 测试实例", "1.21.1", LoaderType::NeoForge, 8192, None),
            ("OptiFine 光影整合", "1.21.4", LoaderType::Forge, 6144, None),
            ("模组开发沙盒 1.20.1", "1.20.1", LoaderType::Fabric, 4096, None),
        ]
    }
}

/// 预置合法本地清单缓存，使 bootstrap 的 Manifest 请求走本地缓存，预览全程离线。
fn seed_offline_manifest(store: &Store) {
    let cache = store.paths().cache_dir().join("version_manifest_v2.json");
    let _ = fs::create_dir_all(cache.parent().unwrap());
    // Optional read-only snapshot of Mojang's official manifest downloaded separately
    // for a truthful news screenshot. Tests still default to the deterministic fixture.
    if let Some(path) = std::env::var_os("STARTRAIL_PREVIEW_MANIFEST") {
        let bytes = fs::read(path).expect("read authorized preview manifest");
        assert!(bytes.len() <= 8 * 1024 * 1024, "manifest exceeds preview safety bound");
        let data: Value = serde_json::from_slice(&bytes).expect("valid official preview manifest JSON");
        let versions = data["versions"].as_array().expect("manifest versions array");
        for typ in ["release", "snapshot"] {
            let latest = data["latest"][typ].as_str().expect("valid latest id");
            assert!(versions.iter().any(|v| v["id"].as_str()==Some(latest)), "latest version not in manifest");
        }
        fs::write(&cache, bytes).expect("write authorized preview cache");
        println!("[manifest] supplied official snapshot, {} versions", versions.len());
        return;
    }
    let manifest = json!({
        "latest": {"release": "1.21.4", "snapshot": "24w45a"},
        "versions": (1..=4).map(|i| json!({
            "id": format!("1.21.{i}"),
            "type": "release",
            "url": "",
            "time": "2026-01-01T00:00:00+00:00",
            "releaseTime": "2026-01-01T00:00:00+00:00"
        })).collect::<Vec<_>>()
    });
    fs::write(cache, serde_json::to_vec(&manifest).unwrap()).unwrap();
}

fn apply_texture_delta(
    delta: &mut egui::epaint::textures::TexturesDelta,
    textures: &mut BTreeMap<String, ([usize; 2], Vec<u8>)>,
) -> Result<(), String> {
    for (id, deltas) in delta.set.drain() {
        let key = tex_name(id);
        for delta in deltas {
            let ImageData::Color(img) = delta.image;
            let size = img.resolution();
            match delta.pos {
                Some([x, y]) => {
                    let (res, bytes) = textures.get_mut(&key)
                        .ok_or_else(|| format!("partial texture delta for unknown {key}"))?;
                    if x + size[0] > res[0] || y + size[1] > res[1] {
                        return Err(format!("partial texture delta out of bounds for {key}"));
                    }
                    for row in 0..size[1] {
                        let dst = ((y + row) * res[0] + x) * 4;
                        let src = row * size[0] * 4;
                        bytes[dst..dst + size[0] * 4].copy_from_slice(&img.as_raw()[src..src + size[0] * 4]);
                    }
                }
                None => { textures.insert(key.clone(), (size, img.as_raw().to_vec())); }
            }
        }
    }
    for id in delta.free.drain() { textures.remove(&tex_name(id)); }
    Ok(())
}

fn capture_case(out: &Path, case: &Case) -> Result<(), String> {
    let data_dir = out.join("_data").join(case.id());
    let _ = fs::remove_dir_all(&data_dir);
    let store = Arc::new(Store::open(&data_dir).map_err(|e| format!("Store::open: {e}"))?);
    seed_offline_manifest(&store);
    let mut appearance = AppearanceSettings::with_preset(case.preset);
    appearance.motion = MotionPreference::Reduced;
    store.update_settings(SettingsPatch { theme: Some(case.theme), appearance: Some(appearance), ..Default::default() })
        .map_err(|e| format!("update_settings: {e}"))?;
    if matches!(case.page,"Account"|"HomePlayer"|"SkinHome"|"SkinEditor") {
        let profile=store.create_offline_profile("StarTrailDev").map_err(|e| e.to_string())?;
        if matches!(case.page,"SkinHome"|"SkinEditor") {
            let source=std::env::var_os("STARTRAIL_PREVIEW_SKIN_FILE").ok_or("skin preview requires STARTRAIL_PREVIEW_SKIN_FILE")?;
            let skin=ui::offline_skin::import(Path::new(&source),startrail_core::model::SkinModel::Slim).map_err(|e|e.to_string())?;
            store.set_offline_skin(&profile.id,Some(skin)).map_err(|e|e.to_string())?;
        }
        if case.page == "Account" {
            store.create_offline_profile("TestPlayer").map_err(|e| e.to_string())?;
            store.create_offline_profile("VoxelLab").map_err(|e| e.to_string())?;
        }
    }
    let fixtures = instance_fixtures(case.long_names);
    for (idx, &(name, version_id, loader, memory_mb, notes)) in fixtures.iter().take(case.instances).enumerate() {
        let inst = store.create_instance(InstanceCreate {
            name: name.to_string(),
            version_id: version_id.to_string(),
            loader,
            memory_mb,
            notes: notes.map(str::to_string),
            ..Default::default()
        }).map_err(|e| format!("create_instance({name}): {e}"))?;
        // 离屏预览夹具：示例离线玩家的历史只在临时测试目录中，绝不修改用户真实实例。
        if matches!(case.page,"HomePlayer"|"SkinHome"|"SkinEditor") && idx < 3 {
            store.record_instance_launch(&inst.id, startrail_core::tasks::now_millis().saturating_sub((idx as u64 + 1) * 86_400_000)).map_err(|e| e.to_string())?;
        }
    }

    let ctx = egui::Context::default();
    let service = build_service(store);
    let mut app = ui::StarTrailApp::from_ctx(&ctx, service);
    let font_report = ui::theme::fonts::system_font_report();
    println!("[font] preferred Latin={} CJK={} installed={} Latin weights={:?}/{:?}/{:?} CJK weights={:?}/{:?}/{:?}",
        font_report.has_preferred_latin(), font_report.has_preferred_cjk(), font_report.installed,
        font_report.latin_regular.as_ref().map(|v| v.weight_class),
        font_report.latin_medium.as_ref().map(|v| v.weight_class),
        font_report.latin_semibold.as_ref().map(|v| v.weight_class),
        font_report.cjk_regular.as_ref().map(|v| v.weight_class),
        font_report.cjk_medium.as_ref().map(|v| v.weight_class),
        font_report.cjk_semibold.as_ref().map(|v| v.weight_class));
    app.page = match case.page {
        "Home" | "Account" | "HomePlayer" | "SkinHome" | "SkinEditor" => ui::Page::Home,
        "Instances" => ui::Page::Instances,
        "Download" => ui::Page::Download,
        "Versions" => ui::Page::Versions,
        "Logs" => ui::Page::Logs,
        "Settings" | "SettingsJava" | "SettingsLaunch" | "SettingsAccounts" | "SettingsAbout" => ui::Page::Settings,
        other => return Err(format!("unknown page {other}")),
    };

    if case.page == "Account" { app.dialogs.account_center = true; }
    let mut textures: BTreeMap<String, ([usize; 2], Vec<u8>)> = BTreeMap::new();
    let delay = Duration::from_millis(env_usize("STARTRAIL_PREVIEW_FRAME_DELAY_MS", 20) as u64);
    use ui::settings::{set_settings_category, SettingsCategory};
    let category = match case.page {
        "SettingsJava" => SettingsCategory::GameJava,
        "SettingsLaunch" => SettingsCategory::DownloadLaunch,
        "SettingsAccounts" => SettingsCategory::IntegrationsAccounts,
        "SettingsAbout" => SettingsCategory::StorageAbout,
        _ => SettingsCategory::Appearance,
    };
    set_settings_category(&ctx, category);
    let max_frames = env_usize("STARTRAIL_PREVIEW_MAX_FRAMES", 80);
    let settle_frames = env_usize("STARTRAIL_PREVIEW_SETTLE_FRAMES", 3).max(1);
    let ppp = std::env::var("STARTRAIL_PREVIEW_PPP").ok()
        .and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite() && (1.0..=2.0).contains(v)).unwrap_or(1.0);
    let physical_w = (case.width as f32 * ppp).round() as usize;
    let physical_h = (case.height as f32 * ppp).round() as usize;
    let mut ready_frames = 0usize;
    let mut captured = false;
    let mut editor_opened=false;

    for frame in 0..max_frames {
        app.tick(&ctx);
        if case.page=="SkinEditor"&&!editor_opened{
            if let Some(id)=app.account.active_offline.as_ref().map(|p|p.id.clone()){
                app.handle_account_action(&ctx,ui::account_center::AccountAction::OpenOfflineSkin(id));
                editor_opened=true;
            }
        }
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(case.width as f32, case.height as f32))),
            max_texture_side: Some(4096),
            ..Default::default()
        };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
        let mut output = ctx.run_ui(raw, |ui| app.draw(ui));
        apply_texture_delta(&mut output.textures_delta, &mut textures)?;

        if app.instances.len() == case.instances && (!matches!(case.page, "Account" | "HomePlayer" | "SkinHome" | "SkinEditor") || app.account.mode == startrail_core::model::AccountMode::Offline) {
            ready_frames += 1;
        } else {
            ready_frames = 0;
        }
        if ready_frames >= settle_frames && frame >= 3 && (case.page!="SkinEditor"||editor_opened) {
            let scale = output.pixels_per_point;
            let primitives = ctx.tessellate(output.shapes, scale);
            let mut prim = Vec::<Value>::new();
            let mut primitive_counts = BTreeMap::new();
            let mut meshes = 0usize;
            for (layer, p) in primitives.iter().enumerate() {
                let clip = [p.clip_rect.min.x * scale, p.clip_rect.min.y * scale, p.clip_rect.max.x * scale, p.clip_rect.max.y * scale];
                match &p.primitive {
                    Primitive::Mesh(m) => {
                        *primitive_counts.entry("mesh").or_insert(0usize) += 1;
                        meshes += 1;
                        prim.push(json!({
                            "kind": "mesh",
                            "layer": layer,
                            "clip": clip,
                            "tex": tex_name(m.texture_id),
                            "indices": m.indices,
                            "vertices": m.vertices.iter().map(|v| {
                                let c = v.color.to_array();
                                json!([v.pos.x * scale, v.pos.y * scale, v.uv.x, v.uv.y, c[0], c[1], c[2], c[3]])
                            }).collect::<Vec<_>>()
                        }));
                    }
                    Primitive::Clear(rect) => {
                        *primitive_counts.entry("clear").or_insert(0usize) += 1;
                        prim.push(json!({
                            "kind": "clear",
                            "layer": layer,
                            "clip": clip,
                            "rect": [rect.min.x * scale, rect.min.y * scale, rect.max.x * scale, rect.max.y * scale]
                        }));
                    }
                    Primitive::Callback(_) => {
                        *primitive_counts.entry("callback").or_insert(0usize) += 1;
                        prim.push(json!({"kind": "callback", "layer": layer, "clip": clip}));
                    }
                }
            }
            let mut atlas = BTreeMap::new();
            for (key, (size, bytes)) in &textures {
                let file = format!("{}-{}.rgba", case.id(), key);
                fs::write(out.join(&file), bytes).map_err(|e| format!("write {file}: {e}"))?;
                atlas.insert(key.clone(), json!({"size": size, "file": file}));
            }
            let bg = ctx.style_of(ctx.theme()).visuals.panel_fill;
            let payload = json!({
                "size": [physical_w, physical_h],
                "background": [bg.r() as f32 / 255.0, bg.g() as f32 / 255.0, bg.b() as f32 / 255.0, bg.a() as f32 / 255.0],
                "viewport": {"min": [0, 0], "max": [physical_w, physical_h]},
                "meta": {
                    "case": case.id(),
                    "theme": match case.theme { ThemeMode::Dark => "dark", ThemeMode::Light => "light" },
                    "instances": case.instances,
                    "long_names": case.long_names,
                    "page": case.page,
                    "manifest_source": if std::env::var_os("STARTRAIL_PREVIEW_MANIFEST").is_some() { "provided_snapshot" } else { "test_fixture" },
                    "frame": frame,
                    "pixels_per_point": output.pixels_per_point,
                    "primitive_counts": primitive_counts,
                    "textures": textures.len(),
                },
                "primitives": prim,
                "atlas": atlas,
            });
            let json_path = out.join(format!("{}.json", case.id()));
            fs::write(&json_path, serde_json::to_vec(&payload).unwrap()).map_err(|e| format!("write {}: {e}", json_path.display()))?;
            println!("[preview] {} frame={} meshes={} textures={}", case.id(), frame, meshes, textures.len());
            captured = true;
            break;
        }
        std::thread::sleep(delay);
    }
    app.closing.store(true, Ordering::Relaxed);
    let _ = fs::remove_dir_all(&data_dir);
    if !captured {
        return Err(format!("{} 未在 {} 帧内加载 {} 个实例", case.id(), max_frames, case.instances));
    }
    Ok(())
}

pub fn run() {
    let out = PathBuf::from(std::env::var("STARTRAIL_PREVIEW_DIR").expect("STARTRAIL_PREVIEW_DIR is required"));
    fs::create_dir_all(&out).unwrap();
    if std::env::var_os("STARTRAIL_PREVIEW_ICON").is_some() {
        let icon=ui::window_icon::native_window_icon();
        fs::write(out.join("startrail-window-icon.rgba"),&icon.rgba).expect("write native window icon");
        println!("[brand] actual native window icon {}x{}",icon.width,icon.height);
    }
    let cases = parse_cases().unwrap();
    println!("[preview] {} cases -> {}", cases.len(), out.display());
    let mut failed = Vec::new();
    for case in &cases {
        if let Err(err) = capture_case(&out, case) {
            eprintln!("[preview] FAILED {}: {err}", case.id());
            failed.push(format!("{}: {err}", case.id()));
        }
    }
    if !failed.is_empty() {
        panic!("preview capture failed ({}): {}", failed.len(), failed.join("; "));
    }
    println!("[preview] all {} cases captured", cases.len());
}
