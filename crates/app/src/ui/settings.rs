//! 设置页：双栏独立有界布局、带真实迷你场景预览的个性化工作室、
//! 外观预设本地安全 JSON 导入/导出（纯数据、无路径/凭据、有界读取、先预览再应用）、
//! Java 管理、CurseForge 密钥、微软 Client ID、下载与启动行为及存储信息。

use super::theme::typography::TextToken;
use super::art;
use super::background;
use super::helpers::cf_key_is_placeholder;
use super::icons::{self, Icon};
use super::theme::{self, Palette};
use super::widgets::{self, BannerLevel};
use super::worker::{Payload, RequestKind};
use super::StarTrailApp;
use egui::{Align, Color32, CornerRadius, CursorIcon, Layout, Sense, Stroke, StrokeKind, TextureHandle, Ui, Vec2, pos2, vec2};
use serde::{Deserialize, Serialize};
use startrail_core::constants::PLACEHOLDER_CF_KEY;
use startrail_core::model::{
    AppearancePreset, AppearanceSettings, BackgroundKind, LayoutDensity, MotionPreference,
    SettingsPatch, ThemeMode,
};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{SystemTime, UNIX_EPOCH};

/// 本地外观预设分享 JSON 的严格大小上限（16 KiB）与模式标识。
pub const MAX_PRESET_JSON_BYTES: u64 = 16 * 1024;
pub const PRESET_JSON_SCHEMA: &str = "startrail.appearance.v1";

/// 精选快捷主色色卡，提供高辨识度的一键配色体验。
const CURATED_ACCENTS: [(&str, &str); 6] = [
    ("星港蓝", "#5b9bff"),
    ("青森青", "#2ed4bc"),
    ("琥珀金", "#f5a242"),
    ("暮紫霓", "#ac80ff"),
    ("珊瑚绯", "#f26b8a"),
    ("松翠绿", "#4ade80"),
];

/// 纯数据外观预设分享结构：严禁包含任何账号、密钥、本地图片路径或系统目录。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AppearanceShareFields {
    #[serde(default)]
    pub preset: AppearancePreset,
    #[serde(default)]
    pub accent: Option<String>,
    #[serde(default = "default_radius")]
    pub corner_radius: f32,
    #[serde(default)]
    pub density: LayoutDensity,
    #[serde(default)]
    pub background: BackgroundKind,
    #[serde(default = "default_brightness")]
    pub background_brightness: f32,
    #[serde(default = "default_opacity")]
    pub background_opacity: f32,
    #[serde(default)]
    pub motion: MotionPreference,
}

fn default_radius() -> f32 { 10.0 }
fn default_brightness() -> f32 { 1.0 }
fn default_opacity() -> f32 { 0.85 }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AppearancePresetBundle {
    pub schema: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub theme: ThemeMode,
    pub appearance: AppearanceShareFields,
}

impl AppearancePresetBundle {
    /// 从当前外观构造纯数据分享包；强制剥离本地背景路径，不泄露任何本地信息。
    pub fn from_active(name: impl Into<String>, theme: ThemeMode, appearance: &AppearanceSettings) -> Self {
        let a = appearance.sanitized();
        let bg = match a.background {
            BackgroundKind::Image => BackgroundKind::Procedural,
            other => other,
        };
        let clean_name: String = name.into().trim().chars().take(48).collect();
        Self {
            schema: PRESET_JSON_SCHEMA.to_owned(),
            name: if clean_name.is_empty() {
                format!("星轨 · {}", a.preset.label())
            } else {
                clean_name
            },
            theme,
            appearance: AppearanceShareFields {
                preset: a.preset,
                accent: a.accent,
                corner_radius: a.corner_radius,
                density: a.density,
                background: bg,
                background_brightness: a.background_brightness,
                background_opacity: a.background_opacity,
                motion: a.motion,
            },
        }
    }

    /// 转换为经 sanitized 校验的 AppearanceSettings（永不注入本地图片路径）。
    pub fn to_appearance(&self) -> AppearanceSettings {
        let bg = match self.appearance.background {
            BackgroundKind::Image => BackgroundKind::Procedural,
            other => other,
        };
        AppearanceSettings {
            preset: self.appearance.preset,
            accent: self.appearance.accent.clone(),
            corner_radius: self.appearance.corner_radius,
            density: self.appearance.density,
            background: bg,
            background_image: None,
            background_brightness: self.appearance.background_brightness,
            background_opacity: self.appearance.background_opacity,
            motion: self.appearance.motion,
        }
        .sanitized()
    }
}

fn looks_like_remote_or_uri(path: &Path) -> bool {
    let s = path.to_string_lossy();
    let lower = s.to_ascii_lowercase();
    s.starts_with("//")
        || s.starts_with("\\\\")
        || lower.starts_with("data:")
        || s.find("://").is_some_and(|pos| pos > 0 && pos <= 12)
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 解析并严格校验纯数据外观预设 JSON（<=16 KiB、模式匹配、拒绝未知字段与非法数值）。
pub fn parse_preset_json(bytes: &[u8]) -> Result<AppearancePresetBundle, String> {
    if bytes.len() as u64 > MAX_PRESET_JSON_BYTES {
        return Err("预设 JSON 超过 16 KiB 安全上限".into());
    }
    let mut bundle: AppearancePresetBundle =
        serde_json::from_slice(bytes).map_err(|_| "预设 JSON 格式非法或包含不被允许的字段".to_string())?;
    if bundle.schema != PRESET_JSON_SCHEMA {
        return Err(format!("不支持的预设版本：仅接受 {PRESET_JSON_SCHEMA}"));
    }
    let sanitized = bundle.to_appearance();
    bundle.name = bundle.name.trim().chars().take(48).collect();
    if bundle.name.is_empty() {
        bundle.name = format!("导入预设 · {}", sanitized.preset.label());
    }
    bundle.appearance = AppearanceShareFields {
        preset: sanitized.preset,
        accent: sanitized.accent,
        corner_radius: sanitized.corner_radius,
        density: sanitized.density,
        background: sanitized.background,
        background_brightness: sanitized.background_brightness,
        background_opacity: sanitized.background_opacity,
        motion: sanitized.motion,
    };
    Ok(bundle)
}

/// 读取用户显式选择的本地 `.json` 外观预设文件（拒绝符号链接、URL、超大文件）。
pub fn load_preset_file(path: &Path) -> Result<AppearancePresetBundle, String> {
    if path.as_os_str().is_empty() || looks_like_remote_or_uri(path) {
        return Err("仅允许本地 JSON 文件路径".into());
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    if !ext.eq_ignore_ascii_case("json") {
        return Err("仅支持导入 .json 外观预设文件".into());
    }
    let meta = fs::symlink_metadata(path).map_err(|_| "无法访问所选预设文件".to_string())?;
    if !meta.is_file() || is_symlink_or_reparse(&meta) {
        return Err("所选路径不是普通文件".into());
    }
    if meta.len() > MAX_PRESET_JSON_BYTES {
        return Err("预设文件超过 16 KiB 上限".into());
    }
    let file = File::open(path).map_err(|_| "无法打开预设文件".to_string())?;
    let mut buf = Vec::new();
    file.take(MAX_PRESET_JSON_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|_| "读取预设文件失败".to_string())?;
    parse_preset_json(&buf)
}

static PRESET_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 将纯数据外观预设导出到用户显式选择的本地 `.json` 路径（拒绝符号链接与 URL）。
/// 内容寻址落盘：相同内容直接复用，内容冲突安全失败，绝不截断/覆盖既有文件。
pub fn save_preset_file(path: &Path, bundle: &AppearancePresetBundle) -> Result<String, String> {
    if path.as_os_str().is_empty() || looks_like_remote_or_uri(path) {
        return Err("仅允许导出到本地文件路径".into());
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    if !ext.eq_ignore_ascii_case("json") {
        return Err("导出文件扩展名必须为 .json".into());
    }
    let parent = path.parent().ok_or_else(|| "导出路径缺少父目录".to_string())?;
    let parent_meta = fs::symlink_metadata(parent).map_err(|_| "导出目标目录不存在或不可访问".to_string())?;
    if !parent_meta.is_dir() || is_symlink_or_reparse(&parent_meta) {
        return Err("导出目标目录非法或为符号链接".into());
    }
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .ok_or_else(|| "导出路径缺少文件名".to_string())?;
    let json = serde_json::to_vec_pretty(bundle).map_err(|_| "预设序列化失败".to_string())?;
    if json.len() as u64 > MAX_PRESET_JSON_BYTES {
        return Err("序列化后的预设超过安全大小限制".into());
    }
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.is_file() || is_symlink_or_reparse(&meta) {
                return Err("导出目标已存在且不是普通文件".into());
            }
            let mut existing = Vec::new();
            File::open(path)
                .map_err(|_| "无法读取既有预设文件".to_string())?
                .take(MAX_PRESET_JSON_BYTES + 1)
                .read_to_end(&mut existing)
                .map_err(|_| "无法读取既有预设文件".to_string())?;
            if existing == json {
                return Ok(file_name);
            }
            return Err("导出目标已存在且内容不同，请另选文件或先删除原文件".into());
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err("无法读取导出目标".into()),
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = PRESET_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(
        ".{}.{}.{}.{:x}.tmp",
        file_name,
        std::process::id(),
        nanos,
        seq
    ));
    {
        use std::io::Write;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|_| "无法创建临时预设文件".to_string())?;
        let res = f
            .write_all(&json)
            .and_then(|_| f.flush())
            .and_then(|_| f.sync_all());
        drop(f);
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
            return Err("写入临时预设文件失败".into());
        }
    }
    #[cfg(unix)]
    let placed = fs::hard_link(&tmp, path);
    #[cfg(windows)]
    let placed = fs::rename(&tmp, path);
    if placed.is_err() {
        let _ = fs::remove_file(&tmp);
        return Err("写入预设 JSON 失败".into());
    }
    #[cfg(unix)]
    let _ = fs::remove_file(&tmp);
    Ok(file_name)
}

pub enum PresetIoEvent {
    Imported(Result<AppearancePresetBundle, String>),
    Exported(Result<String, String>),
}

pub struct SettingsUi {
    pub ms_client_id: String,
    pub cf_key_input: String,
    pub install_major: u32,
    pub apply_installed: bool,
    pub java_error: Option<String>,
    pub ms_error: Option<String>,
    /// 外观草稿：编辑时即时预览，仅在「应用并保存」成功写盘后才清除。
    pub appearance_draft: Option<AppearanceSettings>,
    /// 已提交但尚未收到成功 Payload::Settings 的外观。
    pub appearance_pending: Option<AppearanceSettings>,
    /// appearance_pending 对应的 SettingsSave 请求序号，用于核对成功/失败回调。
    pub appearance_pending_seq: Option<u64>,
    /// SettingsSave 单飞忙时排队等待提交的最新外观，避免丢操作。
    pub appearance_queued: Option<AppearanceSettings>,
    pub appearance_feedback: Option<String>,
    pub background_error: Option<String>,
    pub background_texture: Option<TextureHandle>,
    pub background_texture_for: Option<String>,
    /// 当前生效外观期望的背景规范相对路径；None 表示无目标（清空/切换）。
    pub background_target: Option<String>,
    /// 背景目标每次变化自增，过期加载/导入回调一律丢弃。
    pub background_generation: u64,
    /// 在途 BackgroundLoad 的 (seq, generation, canonical rel)。
    pub background_inflight: Option<(u64, u64, String)>,
    /// 单飞忙时排队的最新待加载 (generation, canonical rel)。
    pub background_queued: Option<(u64, String)>,
    /// 在途 BackgroundImport 的 (seq, generation)。
    pub background_import_inflight: Option<(u64, u64)>,
    /// 本地纯数据外观预设导入/导出的轻量后台通道（避免 UI 线程直接磁盘 I/O）。
    pub preset_io_rx: Option<Receiver<PresetIoEvent>>,
    pub preset_io_busy: bool,
}

impl Default for SettingsUi {
    fn default() -> Self {
        Self {
            ms_client_id: String::new(),
            cf_key_input: String::new(),
            install_major: 21,
            apply_installed: true,
            java_error: None,
            ms_error: None,
            appearance_draft: None,
            appearance_pending: None,
            appearance_pending_seq: None,
            appearance_queued: None,
            appearance_feedback: None,
            background_error: None,
            background_texture: None,
            background_texture_for: None,
            background_target: None,
            background_generation: 0,
            background_inflight: None,
            background_queued: None,
            background_import_inflight: None,
            preset_io_rx: None,
            preset_io_busy: false,
        }
    }
}

/// 双栏求解：宽度足够时返回两栏等宽（已扣除中间间距），窄窗口返回 None 走单列。
pub fn settings_columns(width: f32, gap: f32) -> Option<(f32, f32)> {
    const MIN_COLUMN: f32 = 366.0;
    if width < MIN_COLUMN * 2.0 + gap {
        return None;
    }
    let col = (width - gap) * 0.5;
    Some((col, col))
}

impl StarTrailApp {
    /// 轮询外观预设导入/导出后台线程结果。
    pub(super) fn poll_preset_io(&mut self) {
        let result = match &self.settings_ui.preset_io_rx {
            Some(rx) => rx.try_recv().ok(),
            None => None,
        };
        if let Some(ev) = result {
            self.settings_ui.preset_io_rx = None;
            self.settings_ui.preset_io_busy = false;
            match ev {
                PresetIoEvent::Imported(Ok(bundle)) => {
                    self.dialogs.preset_preview = Some(bundle);
                    self.settings_ui.appearance_feedback = Some("已读取外观预设，请先在预览窗确认再应用".into());
                }
                PresetIoEvent::Imported(Err(err)) => {
                    self.settings_ui.appearance_feedback = Some(format!("导入预设失败：{err}"));
                    self.notify_err(err);
                }
                PresetIoEvent::Exported(Ok(file_name)) => {
                    let msg = format!("已导出纯数据外观预设：{file_name}（不含账号、密钥或本地路径）");
                    self.settings_ui.appearance_feedback = Some(msg.clone());
                    self.notify(BannerLevel::Ok, msg);
                }
                PresetIoEvent::Exported(Err(err)) => {
                    self.settings_ui.appearance_feedback = Some(format!("导出预设失败：{err}"));
                    self.notify_err(err);
                }
            }
        }
    }

    /// 发起后台纯数据外观预设导入。
    pub(super) fn start_preset_import(&mut self, ctx: &egui::Context, path: std::path::PathBuf) {
        if self.settings_ui.preset_io_busy {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.settings_ui.preset_io_rx = Some(rx);
        self.settings_ui.preset_io_busy = true;
        let ctx_bg = ctx.clone();
        std::thread::spawn(move || {
            let res = load_preset_file(&path);
            let _ = tx.send(PresetIoEvent::Imported(res));
            ctx_bg.request_repaint();
        });
    }

    /// 发起后台纯数据外观预设导出。
    pub(super) fn start_preset_export(&mut self, ctx: &egui::Context, path: std::path::PathBuf) {
        if self.settings_ui.preset_io_busy {
            return;
        }
        let active = self.active_appearance();
        let bundle = AppearancePresetBundle::from_active(
            format!("星轨 · {}", active.preset.label()),
            self.settings.theme,
            &active,
        );
        let (tx, rx) = mpsc::channel();
        self.settings_ui.preset_io_rx = Some(rx);
        self.settings_ui.preset_io_busy = true;
        let ctx_bg = ctx.clone();
        std::thread::spawn(move || {
            let res = save_preset_file(&path, &bundle);
            let _ = tx.send(PresetIoEvent::Exported(res));
            ctx_bg.request_repaint();
        });
    }

    /// 应用来自本地 JSON 预设预览窗的配置（仅草稿预览或立即保存）。
    pub(super) fn apply_imported_preset_bundle(
        &mut self,
        ctx: &egui::Context,
        bundle: &AppearancePresetBundle,
        save_now: bool,
    ) {
        let appearance = bundle.to_appearance();
        let save_busy = self.busy(RequestKind::SettingsSave)
            || self.settings_ui.appearance_pending.is_some();
        if save_now && save_busy {
            self.settings_ui.appearance_draft = Some(appearance.clone());
            self.apply_appearance_preview(ctx, &appearance);
            self.settings_ui.appearance_feedback = Some(format!(
                "外观保存进行中，已载入预设「{}」为草稿，稍后点击「应用并保存」生效",
                bundle.name
            ));
            return;
        }
        if self.settings.theme != bundle.theme {
            self.settings.theme = bundle.theme;
            if save_now {
                let next_theme = bundle.theme;
                let svc = self.service.clone();
                let saved_appearance = appearance.clone();
                let seq = self.dispatch(ctx, RequestKind::SettingsSave, move || {
                    Ok(Payload::Settings(svc.store.update_settings(SettingsPatch {
                        theme: Some(next_theme),
                        appearance: Some(saved_appearance),
                        ..Default::default()
                    })?))
                });
                self.apply_appearance_preview(ctx, &appearance);
                self.settings_ui.appearance_draft = Some(appearance.clone());
                self.settings_ui.appearance_pending = seq.map(|_| appearance);
                self.settings_ui.appearance_pending_seq = seq;
                self.settings_ui.appearance_feedback = Some(format!("正在保存导入预设「{}」…", bundle.name));
                return;
            }
            let next_theme = bundle.theme;
            let svc = self.service.clone();
            self.dispatch(ctx, RequestKind::SettingsSave, move || {
                Ok(Payload::Settings(svc.store.update_settings(SettingsPatch {
                    theme: Some(next_theme),
                    ..Default::default()
                })?))
            });
        }
        if save_now {
            self.apply_appearance_now(ctx, appearance);
            self.settings_ui.appearance_feedback = Some(format!("已应用导入预设「{}」并正在保存", bundle.name));
        } else {
            self.settings_ui.appearance_draft = Some(appearance.clone());
            self.apply_appearance_preview(ctx, &appearance);
            self.settings_ui.appearance_feedback = Some(format!(
                "已载入预设「{}」为草稿预览，点击「应用并保存」写入配置",
                bundle.name
            ));
        }
    }

    /// 当前生效外观：设置页草稿存在时返回草稿（即时预览），否则返回已持久化外观。
    pub(super) fn active_appearance(&self) -> AppearanceSettings {
        self.settings_ui.appearance_draft.clone().unwrap_or_else(|| self.settings.appearance.clone())
    }

    /// 将外观应用到全局 egui 视觉与色板；不产生任何磁盘写入。
    /// 背景目标变化（含快速切换/清空/取消草稿）自增世代，旧世代的异步结果不得覆盖当前外观。
    pub(super) fn apply_appearance_preview(&mut self, ctx: &egui::Context, appearance: &AppearanceSettings) {
        self.palette = theme::palette_for(self.settings.theme, appearance);
        theme::apply_visuals(ctx, self.settings.theme, appearance);
        let want = if appearance.background == BackgroundKind::Image {
            appearance.background_image.clone()
        } else {
            None
        };
        if self.settings_ui.background_target != want {
            self.settings_ui.background_target = want.clone();
            self.settings_ui.background_generation = self.settings_ui.background_generation.wrapping_add(1);
            self.settings_ui.background_error = None;
            self.settings_ui.background_inflight = None;
            self.settings_ui.background_queued = None;
            if self.settings_ui.background_texture_for != want {
                self.settings_ui.background_texture = None;
                self.settings_ui.background_texture_for = None;
            }
            if let Some(rel) = want {
                self.start_background_load(ctx, rel);
            }
        }
    }

    /// 发起受控相对路径的背景解码加载；单飞忙时排队最新目标，绝不因切换而丢加载。
    pub(super) fn start_background_load(&mut self, ctx: &egui::Context, rel: String) {
        let gen = self.settings_ui.background_generation;
        if self.settings_ui.background_inflight.is_some() || self.busy(RequestKind::BackgroundLoad) {
            self.settings_ui.background_queued = Some((gen, rel));
            return;
        }
        let root = self.service.store.paths().root().to_path_buf();
        let load_rel = rel.clone();
        let seq = self.dispatch(ctx, RequestKind::BackgroundLoad, move || {
            let image = background::load_stored_image(&root, &load_rel)
                .map_err(startrail_core::error::CoreError::Http)?;
            Ok(Payload::BackgroundLoaded(gen, load_rel, image))
        });
        match seq {
            Some(seq) => self.settings_ui.background_inflight = Some((seq, gen, rel)),
            None => self.settings_ui.background_queued = Some((gen, rel)),
        }
    }

    /// 当前加载结束后继续发起仍有效的新目标；过期队列直接丢弃。
    pub(super) fn flush_background_load_queue(&mut self, ctx: &egui::Context) {
        let queued = self.settings_ui.background_queued.take();
        if let Some((gen, rel)) = queued {
            if gen == self.settings_ui.background_generation
                && self.settings_ui.background_target.as_deref() == Some(rel.as_str())
            {
                self.start_background_load(ctx, rel);
            }
        }
    }

    fn dispatch_appearance_save(&mut self, ctx: &egui::Context, appearance: AppearanceSettings) {
        self.settings_ui.appearance_pending = Some(appearance.clone());
        self.settings_ui.appearance_feedback = Some("正在保存外观…".into());
        let before = self.worker.seq;
        self.patch_settings(ctx, SettingsPatch { appearance: Some(appearance), ..Default::default() });
        self.settings_ui.appearance_pending_seq = (self.worker.seq > before).then_some(self.worker.seq);
    }

    /// 一次性保存完整外观（用户明确应用或明确选中本地背景图时调用）。
    pub(super) fn apply_appearance_now(&mut self, ctx: &egui::Context, appearance: AppearanceSettings) {
        let a = appearance.sanitized();
        self.apply_appearance_preview(ctx, &a);
        self.settings_ui.appearance_draft = Some(a.clone());
        if self.busy(RequestKind::SettingsSave) || self.settings_ui.appearance_pending.is_some() {
            self.settings_ui.appearance_queued = Some(a);
            self.settings_ui.appearance_feedback = Some("外观保存进行中，最新外观已排队".into());
            return;
        }
        self.settings_ui.appearance_queued = None;
        self.dispatch_appearance_save(ctx, a);
    }

    pub(super) fn on_settings_saved(&mut self, ctx: &egui::Context) {
        let mut feedback = None;
        if let Some(pending) = self.settings_ui.appearance_pending.take() {
            self.settings_ui.appearance_pending_seq = None;
            if self.settings_ui.appearance_draft.as_ref() == Some(&pending) {
                self.settings_ui.appearance_draft = None;
            }
            feedback = Some("外观已应用并写入本地配置".into());
        }
        if let Some(next) = self.settings_ui.appearance_queued.take() {
            self.settings_ui.appearance_draft = Some(next.clone());
            if feedback.is_some() {
                feedback = Some("先前外观已写入，正在保存最新外观…".into());
            }
            self.dispatch_appearance_save(ctx, next);
        }
        if let Some(msg) = feedback {
            self.settings_ui.appearance_feedback = Some(msg);
        }
    }

    pub(super) fn on_settings_save_failed(&mut self, ctx: &egui::Context, seq: u64) {
        if self.settings_ui.appearance_pending_seq == Some(seq) {
            self.settings_ui.appearance_pending = None;
            self.settings_ui.appearance_pending_seq = None;
            if let Some(next) = self.settings_ui.appearance_queued.take() {
                self.settings_ui.appearance_draft = Some(next.clone());
                self.dispatch_appearance_save(ctx, next);
                self.settings_ui.appearance_feedback = Some("外观保存失败，正在重试最新排队外观".into());
            } else {
                self.settings_ui.appearance_feedback = Some("外观保存失败，草稿已保留，可重试「应用并保存」".into());
            }
        } else if let Some(next) = self.settings_ui.appearance_queued.take() {
            self.settings_ui.appearance_draft = Some(next.clone());
            self.dispatch_appearance_save(ctx, next);
        }
    }

    pub(super) fn draw_settings(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        if self.settings_ui.install_major == 0 {
            self.settings_ui.install_major = 21;
            self.settings_ui.apply_installed = self.settings.java_path.is_none();
        }
        if self.settings_ui.ms_client_id.is_empty() {
            self.settings_ui.ms_client_id = self.settings.microsoft_client_id.clone();
        }

        let width = ui.available_width();
        const TWO_COLUMN_MIN_CONTENT: f32 = 900.0;
        let gap = 16.0;
        let group_gap = 12.0;

        let render_left = |app: &mut StarTrailApp, ui: &mut Ui| {
            app.draw_settings_appearance(ctx, ui);
            ui.add_space(group_gap);
            app.draw_settings_java(ctx, ui);
            ui.add_space(group_gap);
            app.draw_settings_behavior(ctx, ui);
        };
        let render_right = |app: &mut StarTrailApp, ui: &mut Ui| {
            app.draw_settings_cf(ctx, ui);
            ui.add_space(group_gap);
            app.draw_settings_auth(ctx, ui);
            ui.add_space(group_gap);
            app.draw_settings_about(ctx, ui);
        };

        if width >= TWO_COLUMN_MIN_CONTENT {
            if let Some((left, right)) = settings_columns(width, gap) {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.allocate_ui_with_layout(Vec2::new(left, 0.0), Layout::top_down(Align::LEFT), |ui| {
                        ui.set_width(left);
                        render_left(self, ui);
                    });
                    ui.add_space(gap);
                    ui.allocate_ui_with_layout(Vec2::new(right, 0.0), Layout::top_down(Align::LEFT), |ui| {
                        ui.set_width(right);
                        render_right(self, ui);
                    });
                });
                return;
            }
        }
        ui.allocate_ui_with_layout(Vec2::new(width, 0.0), Layout::top_down(Align::LEFT), |ui| {
            ui.set_width(width);
            render_left(self, ui);
            ui.add_space(group_gap);
            render_right(self, ui);
        });
    }

    pub(super) fn patch_settings(&mut self, ctx: &egui::Context, patch: SettingsPatch) {
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::SettingsSave, move || {
            Ok(Payload::Settings(svc.store.update_settings(patch)?))
        });
    }

    fn edit_appearance(&mut self, ctx: &egui::Context, change: impl FnOnce(&mut AppearanceSettings)) {
        let mut draft = self.active_appearance();
        change(&mut draft);
        self.settings_ui.appearance_draft = Some(draft.clone());
        self.apply_appearance_preview(ctx, &draft);
    }

    fn draw_settings_appearance(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        let saved = self.settings.appearance.clone();
        let draft = self.active_appearance();
        let dirty = self.settings_ui.appearance_draft.is_some() && draft != saved;
        let theme_mode = self.settings.theme;

        widgets::section_card(
            ui,
            &p,
            Icon::Palette,
            "外观与自定义",
            self,
            |app, ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for (mode, label, icon) in [
                    (ThemeMode::Light, "浅色", Icon::Sun),
                    (ThemeMode::Dark, "深色", Icon::Moon),
                ] {
                    if icons::compact_button(ui, icon, label, &p, theme_mode == mode, theme_mode != mode) {
                        app.toggle_theme(ctx);
                    }
                }
                if dirty {
                    widgets::badge(ui, &p, "草稿未保存", Some(p.warn));
                }
            },
            |app, ui| {
                // 1) 四套主题预设卡：真实迷你星轨程序化场景预览 + 色点 + 选中高亮
                widgets::section_label(ui, &p, "主题世界预设（点击即时预览）");
                ui.add_space(4.0);
                let avail = ui.available_width();
                let card_gap = 8.0_f32;
                let cols = if avail >= 360.0 { 4 } else { 2 };
                let card_w = ((avail - card_gap * (cols - 1) as f32) / cols as f32).floor().max(80.0);
                let card_h = 74.0_f32;
                let font_id = TextToken::Aux.font_id_static();

                for row in AppearancePreset::ALL.chunks(cols) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = card_gap;
                        for &preset in row {
                            let pal = theme::palette_for(theme_mode, &AppearanceSettings::with_preset(preset));
                            let active = draft.preset == preset;
                            let (rect, resp) = ui.allocate_exact_size(vec2(card_w, card_h), Sense::click());
                            let radius = CornerRadius::same(p.radius.clamp(5.0, 12.0) as u8);
                            let painter = ui.painter();
                            let bg = if active { p.accent_soft } else if resp.hovered() { p.surface_elevated } else { p.surface_alt };
                            let stroke = if active {
                                Stroke::new(1.8, p.accent)
                            } else if resp.hovered() {
                                Stroke::new(1.2, p.accent)
                            } else {
                                Stroke::new(1.0, p.border)
                            };
                            painter.rect_filled(rect, radius, bg);
                            painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);

                            // 真实迷你星轨场景预览画布
                            let preview_rect = egui::Rect::from_min_max(
                                pos2(rect.left() + 5.0, rect.top() + 5.0),
                                pos2(rect.right() - 5.0, rect.top() + 45.0),
                            );
                            art::draw_preset_preview(painter, preview_rect, &pal);

                            // 选中角标
                            if active {
                                let ck = egui::Rect::from_min_size(
                                    pos2(preview_rect.right() - 16.0, preview_rect.top() + 3.0),
                                    vec2(13.0, 13.0),
                                );
                                painter.rect_filled(ck, CornerRadius::same(7), p.accent);
                                icons::paint(painter, ck.shrink(2.5), Icon::Check, p.accent_text);
                            }

                            // 底部名称 + 三色圆点
                            let label_y = preview_rect.bottom() + 14.0;
                            painter.text(
                                pos2(rect.left() + 8.0, label_y),
                                egui::Align2::LEFT_CENTER,
                                preset.label(),
                                font_id.clone(),
                                if active { p.accent_soft_text } else { p.text },
                            );
                            for (di, &dot_c) in [pal.accent, pal.nebula, pal.surface].iter().enumerate() {
                                let cx = rect.right() - 9.0 - di as f32 * 9.0;
                                painter.circle_filled(pos2(cx, label_y), 3.2, dot_c);
                                painter.circle_stroke(pos2(cx, label_y), 3.2, Stroke::new(0.7, pal.border));
                            }

                            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, preset.label().to_owned()));
                            if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                                let mut merged = draft.clone();
                                merged.preset = preset;
                                merged.accent = None;
                                app.edit_appearance(ctx, |a| *a = merged.clone());
                            }
                        }
                    });
                    if cols < 4 {
                        ui.add_space(6.0);
                    }
                }

                ui.add_space(8.0);
                // 2) 自定义主色工作室（固定标签宽，零重叠）
                widgets::form_row(ui, &p, "自定义主色", 74.0, |ui| {
                    let cur_col = draft
                        .accent
                        .as_deref()
                        .and_then(theme::parse_hex_accent)
                        .unwrap_or(p.accent);
                    let srgb = cur_col.to_array();
                    let rgb = &mut [srgb[0], srgb[1], srgb[2]];
                    if egui::color_picker::color_edit_button_srgb(ui, rgb).changed() {
                        let hex = format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]);
                        app.edit_appearance(ctx, |a| a.accent = Some(hex));
                    }
                    // 精选快捷主色圆点
                    for (name, hex) in CURATED_ACCENTS {
                        if let Some(c) = theme::parse_hex_accent(hex) {
                            let selected = draft.accent.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(hex));
                            let (r, resp) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
                            ui.painter().rect_filled(r, CornerRadius::same(5), c);
                            ui.painter().rect_stroke(
                                r,
                                CornerRadius::same(5),
                                Stroke::new(if selected { 2.0 } else { 1.0 }, if selected { p.text } else { p.border }),
                                StrokeKind::Inside,
                            );
                            if resp.on_hover_text(format!("{name} ({hex})")).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                                app.edit_appearance(ctx, |a| a.accent = Some(hex.to_owned()));
                            }
                        }
                    }
                    let hex_text = format!("#{:02X}{:02X}{:02X}", srgb[0], srgb[1], srgb[2]);
                    widgets::faint(ui, &p, hex_text);
                    if draft.accent.is_some() && widgets::ghost_btn(ui, &p, "跟随预设色", true) {
                        app.edit_appearance(ctx, |a| a.accent = None);
                    }
                });

                ui.add_space(6.0);
                // 3) 布局密度、动效、圆角
                widgets::form_row(ui, &p, "布局密度", 74.0, |ui| {
                    for (density, label) in [
                        (LayoutDensity::Compact, "紧凑"),
                        (LayoutDensity::Comfortable, "舒适"),
                        (LayoutDensity::Spacious, "宽松"),
                    ] {
                        if widgets::choice_btn(ui, &p, label, draft.density == density, true) {
                            app.edit_appearance(ctx, |a| a.density = density);
                        }
                    }
                });

                ui.add_space(4.0);
                widgets::form_row(ui, &p, "动效", 74.0, |ui| {
                    for (motion, label) in [
                        (MotionPreference::Full, "标准"),
                        (MotionPreference::Reduced, "减少动效"),
                    ] {
                        if widgets::choice_btn(ui, &p, label, draft.motion == motion, true) {
                            app.edit_appearance(ctx, |a| a.motion = motion);
                        }
                    }
                });

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let mut radius = draft.corner_radius;
                    if ui.add(egui::Slider::new(&mut radius, 0.0..=18.0).text("圆角").suffix(" px")).changed() {
                        app.edit_appearance(ctx, |a| a.corner_radius = radius);
                    }
                });

                ui.add_space(8.0);
                widgets::hairline(ui, &p);
                ui.add_space(6.0);

                // 4) 背景工作室：来源切换 + 实时背景缩略预览 + 亮度/显现度滑块
                widgets::section_label(ui, &p, "背景（启动器原生自绘，非系统玻璃合成）");
                ui.add_space(4.0);
                app.draw_live_background_preview(ui, &p, &draft);
                ui.add_space(6.0);

                ui.horizontal_wrapped(|ui| {
                    for (kind, label) in [
                        (BackgroundKind::None, "无"),
                        (BackgroundKind::Procedural, "程序化星轨"),
                        (BackgroundKind::Image, "本地图片"),
                    ] {
                        if widgets::choice_btn(ui, &p, label, draft.background == kind, true) {
                            app.edit_appearance(ctx, |a| a.background = kind);
                        }
                    }
                    if icons::compact_button(ui, Icon::Image, "选择图片…", &p, false, true) {
                        app.dialogs.open_path_picker(
                            draft.background_image.clone().unwrap_or_default(),
                            true,
                            super::dialogs::PathTarget::BackgroundImage,
                        );
                    }
                    if draft.background_image.is_some()
                        && widgets::ghost_btn(ui, &p, "清除图片", true)
                    {
                        app.edit_appearance(ctx, |a| {
                            a.background_image = None;
                            if a.background == BackgroundKind::Image {
                                a.background = BackgroundKind::Procedural;
                            }
                        });
                        app.settings_ui.background_error = None;
                    }
                });

                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let mut br = draft.background_brightness;
                    if ui.add(egui::Slider::new(&mut br, 0.25..=1.5).text("背景亮度")).changed() {
                        app.edit_appearance(ctx, |a| a.background_brightness = br);
                    }
                    let mut op = draft.background_opacity;
                    if ui.add(egui::Slider::new(&mut op, 0.0..=1.0).text("背景显现度")).changed() {
                        app.edit_appearance(ctx, |a| a.background_opacity = op);
                    }
                });

                if let Some(rel) = &draft.background_image {
                    widgets::faint(ui, &p, format!("受控目录相对路径：{rel}"));
                }
                if let Some(err) = &app.settings_ui.background_error {
                    widgets::banner(ui, &p, BannerLevel::Error, err);
                }

                ui.add_space(8.0);
                widgets::hairline(ui, &p);
                ui.add_space(6.0);

                // 5) 底部保存、取消草稿、恢复默认与本地 JSON 预设分享
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    let can_apply = (dirty || app.settings_ui.appearance_draft.is_some())
                        && !app.busy(RequestKind::SettingsSave)
                        && app.settings_ui.appearance_pending.is_none();
                    if widgets::primary_btn(ui, &p, "应用并保存", can_apply) {
                        if let Some(d) = app.settings_ui.appearance_draft.clone() {
                            app.apply_appearance_now(ctx, d);
                        }
                    }
                    if app.settings_ui.appearance_draft.is_some()
                        && app.settings_ui.appearance_pending.is_none()
                        && widgets::ghost_btn(ui, &p, "取消草稿", true)
                    {
                        app.settings_ui.appearance_draft = None;
                        app.settings_ui.background_error = None;
                        let saved_appearance = app.settings.appearance.clone();
                        app.apply_appearance_preview(ctx, &saved_appearance);
                        app.settings_ui.appearance_feedback = Some("已放弃未应用的草稿".into());
                    }
                    if widgets::ghost_btn(ui, &p, "恢复默认", true) {
                        app.settings_ui.appearance_draft = Some(AppearanceSettings::default());
                        app.apply_appearance_preview(ctx, &AppearanceSettings::default());
                        app.settings_ui.appearance_feedback = Some("已恢复默认草稿，点击「应用并保存」生效".into());
                    }
                    if icons::compact_button(ui, Icon::Import, "导入 JSON", &p, false, !app.settings_ui.preset_io_busy) {
                        app.dialogs.open_path_picker(
                            String::new(),
                            true,
                            super::dialogs::PathTarget::PresetImport,
                        );
                    }
                    if icons::compact_button(ui, Icon::Export, "导出 JSON", &p, false, !app.settings_ui.preset_io_busy) {
                        let suggested = app
                            .service
                            .store
                            .paths()
                            .root()
                            .join("startrail-appearance.json")
                            .to_string_lossy()
                            .into_owned();
                        app.dialogs.open_path_picker(
                            suggested,
                            false,
                            super::dialogs::PathTarget::PresetExport,
                        );
                    }
                });
                if let Some(msg) = &app.settings_ui.appearance_feedback {
                    ui.add_space(2.0);
                    widgets::faint(ui, &p, msg);
                }
            },
        );
    }

    /// 实时背景预览窗：直接反馈背景模式、亮度、显现度与圆角效果。
    fn draw_live_background_preview(&self, ui: &mut Ui, p: &Palette, draft: &AppearanceSettings) {
        let w = ui.available_width().max(120.0);
        let h = 58.0_f32;
        let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
        let r = CornerRadius::same(draft.corner_radius.clamp(2.0, 14.0) as u8);
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(rect, r, p.bg);
        match draft.background {
            BackgroundKind::Procedural => {
                painter.extend(art::background_shapes(rect, p, draft, 0.0));
            }
            BackgroundKind::Image => {
                if let Some(tex) = &self.settings_ui.background_texture {
                    background::paint_user_background(
                        &painter,
                        rect,
                        Some((tex, draft.background_brightness, draft.background_opacity)),
                        p,
                    );
                } else {
                    painter.extend(art::background_shapes(rect, p, draft, 0.0));
                }
            }
            BackgroundKind::None => {}
        }
        // 叠加一枚迷你拟真卡片，直观检查前景可读性
        let card = egui::Rect::from_min_size(pos2(rect.left() + 10.0, rect.top() + 10.0), vec2((w * 0.42).clamp(110.0, 180.0), h - 20.0));
        let cr = CornerRadius::same((draft.corner_radius * 0.65).clamp(2.0, 10.0) as u8);
        painter.rect_filled(card, cr, p.surface);
        painter.rect_stroke(card, cr, Stroke::new(1.0, p.border), StrokeKind::Inside);
        let accent_pill = egui::Rect::from_min_size(pos2(card.left() + 8.0, card.center().y - 7.0), vec2(36.0, 14.0));
        painter.rect_filled(accent_pill, CornerRadius::same(4), p.accent);
        painter.text(
            pos2(accent_pill.right() + 7.0, card.center().y),
            egui::Align2::LEFT_CENTER,
            "实时预览",
            TextToken::Caption.font_id_static(),
            p.text,
        );
        painter.rect_stroke(rect, r, Stroke::new(1.0, p.border), StrokeKind::Inside);
    }

    fn draw_settings_behavior(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        widgets::section_card(
            ui,
            &p,
            Icon::Sliders,
            "下载与启动行为",
            self,
            |_app, _ui| {},
            |app, ui| {
                ui.horizontal(|ui| {
                    let mut conc = app.settings.download_concurrency;
                    if ui.add(egui::Slider::new(&mut conc, 1..=8).text("下载并发")).changed() {
                        app.patch_settings(ctx, SettingsPatch { download_concurrency: Some(conc), ..Default::default() });
                    }
                });
                ui.horizontal(|ui| {
                    let mut retries = app.settings.max_retries;
                    if ui.add(egui::Slider::new(&mut retries, 0..=5).text("单文件重试次数")).changed() {
                        app.patch_settings(ctx, SettingsPatch { max_retries: Some(retries), ..Default::default() });
                    }
                });
                ui.horizontal(|ui| {
                    let mut mem = app.settings.memory_mb;
                    if ui.add(egui::Slider::new(&mut mem, 512..=16384).step_by(512.0).text("默认内存 MiB")).changed() {
                        app.patch_settings(ctx, SettingsPatch { memory_mb: Some(mem), ..Default::default() });
                    }
                });
                let mut close_launch = app.settings.close_on_launch;
                if ui.checkbox(&mut close_launch, "游戏启动后最小化启动器").changed() {
                    app.patch_settings(ctx, SettingsPatch { close_on_launch: Some(close_launch), ..Default::default() });
                }
                let mut close_exit = app.settings.close_after_game_exit;
                if ui.checkbox(&mut close_exit, "游戏退出时关闭启动器").changed() {
                    app.patch_settings(ctx, SettingsPatch { close_after_game_exit: Some(close_exit), ..Default::default() });
                }
            },
        );
    }

    fn draw_settings_java(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        widgets::section_card(
            ui,
            &p,
            Icon::Sliders,
            "Java 检测与显式安装",
            self,
            |app, ui| {
                if icons::compact_button(
                    ui,
                    Icon::Refresh,
                    "检测 Java",
                    &p,
                    false,
                    !app.busy(RequestKind::JavaDetected) && !app.busy(RequestKind::JavaManaged),
                ) {
                    app.refresh_java(ctx);
                }
            },
            |app, ui| {
                if let Some(err) = &app.settings_ui.java_error {
                    widgets::banner(ui, &p, BannerLevel::Error, err);
                    ui.add_space(6.0);
                }
                ui.horizontal_wrapped(|ui| {
                    widgets::muted(ui, &p, "默认 Java（留空自动）");
                    let mut path = app.settings.java_path.clone().unwrap_or_default();
                    if ui.text_edit_singleline(&mut path).lost_focus()
                        && path != app.settings.java_path.clone().unwrap_or_default()
                    {
                        app.patch_settings(ctx, SettingsPatch { java_path: Some(path.clone()), ..Default::default() });
                    }
                    if widgets::ghost_btn(ui, &p, "浏览…", true) {
                        app.dialogs.open_path_picker(path.clone(), true, super::dialogs::PathTarget::JavaPath);
                    }
                    if widgets::ghost_btn(ui, &p, "自动选择", app.settings.java_path.is_some()) {
                        app.patch_settings(ctx, SettingsPatch { java_path: Some(String::new()), ..Default::default() });
                    }
                });
                ui.add_space(4.0);
                if app.java_detected.is_empty() {
                    widgets::banner(
                        ui,
                        &p,
                        BannerLevel::Warn,
                        "未检测到可用 Java。MC 1.20.5+ 需要 Java 21，1.18–1.20.4 需要 Java 17，1.17 需要 Java 16，更早版本需要 Java 8。",
                    );
                } else {
                    let detected: Vec<_> = app.java_detected.iter().take(8).cloned().collect();
                    for j in detected {
                        ui.horizontal_wrapped(|ui| {
                            widgets::badge(ui, &p, format!("Java {} · {}", j.major, j.version), Some(p.accent));
                            widgets::faint(ui, &p, format!("{} · {}", j.source, j.path));
                            if widgets::ghost_btn(ui, &p, "设为默认", true) {
                                app.patch_settings(ctx, SettingsPatch { java_path: Some(j.path.clone()), ..Default::default() });
                            }
                        });
                    }
                }
                if !app.java_managed.is_empty() {
                    ui.add_space(6.0);
                    widgets::section_label(ui, &p, "已托管的 Java 运行时");
                    let managed = app.java_managed.clone();
                    for j in &managed {
                        ui.horizontal_wrapped(|ui| {
                            widgets::faint(ui, &p, format!("Java {} · {}", j.major, j.path));
                            if widgets::ghost_btn(ui, &p, "使用", true) {
                                app.patch_settings(ctx, SettingsPatch { java_path: Some(j.path.clone()), ..Default::default() });
                            }
                        });
                    }
                }
                ui.add_space(6.0);
                widgets::hairline(ui, &p);
                ui.add_space(6.0);
                widgets::section_label(ui, &p, "显式安装托管 Java（仅在点击时向 Adoptium 官方源发起请求）");
                let majors = [
                    (8, "Java 8 · MC 1.16.5 及更早"),
                    (16, "Java 16 · MC 1.17"),
                    (17, "Java 17 · MC 1.18–1.20.4"),
                    (21, "Java 21 · MC 1.20.5–25.x"),
                    (25, "Java 25 · MC 26.x+"),
                ];
                egui::ComboBox::from_label("主版本")
                    .selected_text(format!("Java {}", app.settings_ui.install_major))
                    .show_ui(ui, |ui| {
                        for (major, label) in majors {
                            ui.selectable_value(&mut app.settings_ui.install_major, major, label);
                        }
                    });
                ui.checkbox(&mut app.settings_ui.apply_installed, "安装成功后设为默认 Java（手工路径始终优先）");
                let platform_ok = cfg!(windows) && cfg!(target_arch = "x86_64");
                if !platform_ok {
                    widgets::banner(
                        ui,
                        &p,
                        BannerLevel::Warn,
                        "托管 Java 显式安装仅面向 Windows x64；当前平台不会发起下载。请手动安装所需 Java 并在上方选择路径。",
                    );
                }
                ui.add_space(4.0);
                if widgets::primary_btn(
                    ui,
                    &p,
                    &format!("显式安装 Java {}", app.settings_ui.install_major),
                    platform_ok && !app.busy(RequestKind::JavaEnsure),
                ) {
                    let svc = app.service.clone();
                    let major = app.settings_ui.install_major;
                    let apply = app.settings_ui.apply_installed.then(|| "settings".to_owned());
                    app.dispatch(ctx, RequestKind::JavaEnsure, move || {
                        let task = svc.java.ensure_runtime(major, apply, None)?;
                        Ok(Payload::Unit(format!("已加入 Java {major} 安装队列：{}", task.id)))
                    });
                }
            },
        );
    }

    fn draw_settings_cf(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        widgets::section_card(
            ui,
            &p,
            Icon::Key,
            "CurseForge API v1 密钥",
            self,
            |app, ui| {
                widgets::chip(ui, &p, app.cf_key.configured, if app.cf_key.configured { "已配置" } else { "未配置" });
            },
            |app, ui| {
                widgets::muted(
                    ui,
                    &p,
                    format!(
                        "占位符 {PLACEHOLDER_CF_KEY} 会被显式拒绝，不会向 api.curseforge.com 发任何请求。密钥仅运行时输入、密码显示、不入日志。"
                    ),
                );
                ui.add_space(4.0);
                ui.add(
                    egui::TextEdit::singleline(&mut app.settings_ui.cf_key_input)
                        .password(true)
                        .hint_text(PLACEHOLDER_CF_KEY)
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let disabled = app.settings_ui.cf_key_input.trim().is_empty() || app.busy(RequestKind::CfKeySet);
                    if widgets::primary_btn(ui, &p, "保存密钥", !disabled) {
                        let key = app.settings_ui.cf_key_input.trim().to_owned();
                        if cf_key_is_placeholder(&key) {
                            app.notify_err(format!("API Key 非法或仍为占位符 {PLACEHOLDER_CF_KEY}，未保存"));
                        } else {
                            let svc = app.service.clone();
                            app.dispatch(ctx, RequestKind::CfKeySet, move || {
                                Ok(Payload::CfKey(svc.mods.set_cf_key(&key)?))
                            });
                        }
                        app.settings_ui.cf_key_input.clear();
                    }
                    if widgets::danger_btn(ui, &p, "清除密钥", app.cf_key.configured && !app.busy(RequestKind::CfKeyClear)) {
                        let svc = app.service.clone();
                        app.dispatch(ctx, RequestKind::CfKeyClear, move || {
                            Ok(Payload::CfKey(svc.mods.clear_cf_key()?))
                        });
                    }
                    widgets::faint(
                        ui,
                        &p,
                        format!(
                            "来源：{} · {}",
                            app.cf_key.source,
                            if app.cf_key.encrypted { "系统加密" } else { "文件权限保护" }
                        ),
                    );
                });
            },
        );
    }

    fn draw_settings_auth(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        widgets::section_card(
            ui,
            &p,
            Icon::Shield,
            "账号中心（微软正版账号 / 本地离线）",
            self,
            |app, ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if icons::compact_button(ui, Icon::User, "独立窗口", &p, false, true) {
                    app.dialogs.account_center = true;
                }
                if app.account.is_official_signed_in() {
                    widgets::chip(
                        ui,
                        &p,
                        true,
                        app.account.display_name().unwrap_or("正版已登录"),
                    );
                } else if app.account.mode == startrail_core::model::AccountMode::Offline {
                    widgets::badge(
                        ui,
                        &p,
                        format!("离线 · {}", app.account.display_name().unwrap_or("未选择")),
                        Some(p.accent),
                    );
                } else {
                    widgets::chip(ui, &p, false, "未登录");
                }
            },
            |app, ui| {
                let busy = app.account_busy();
                let busy_label = app.account_busy_label();
                let snapshot = app.account.clone();
                let mut props = super::account_center::AccountCenterProps::new(&snapshot);
                props.busy = busy;
                props.busy_label = busy_label;
                props.compact_embed = true;
                props.max_list_height = Some(136.0);
                if let Some(action) = app.account_ui.show_with_props(ui, &p, props) {
                    app.handle_account_action(ctx, action);
                }
                ui.add_space(6.0);
                widgets::hairline(ui, &p);
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    widgets::muted(ui, &p, "Microsoft Client ID");
                    ui.add(egui::TextEdit::singleline(&mut app.settings_ui.ms_client_id).desired_width(190.0));
                    if widgets::ghost_btn(ui, &p, "保存", true) {
                        let id = app.settings_ui.ms_client_id.trim().to_owned();
                        app.patch_settings(ctx, SettingsPatch { microsoft_client_id: Some(id), ..Default::default() });
                        app.refresh_account(ctx);
                    }
                });
                if let Some(err) = &app.settings_ui.ms_error {
                    ui.add_space(4.0);
                    widgets::banner(ui, &p, BannerLevel::Error, err);
                }
            },
        );
    }

    fn draw_settings_about(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        widgets::section_card(
            ui,
            &p,
            Icon::Folder,
            "存储与关于",
            self,
            |app, ui| {
                if icons::compact_button(ui, Icon::Folder, "打开数据目录", &p, false, !app.busy(RequestKind::OpenLocal)) {
                    app.open_data_dir(ctx);
                }
            },
            |app, ui| {
                widgets::muted(ui, &p, format!("数据目录：{}", app.settings.data_dir));
                widgets::faint(
                    ui,
                    &p,
                    format!(
                        "StarTrail v{} · eframe/egui 0.38 · glow/OpenGL · 实例 {} · 已安装版本 {} · Java {}",
                        startrail_core::constants::LAUNCHER_VERSION,
                        app.instances.len(),
                        app.installed_versions.len(),
                        app.java_detected.len()
                    ),
                );
                widgets::faint(
                    ui,
                    &p,
                    "原创原生 Rust 界面；不嵌入 WebView/Chromium/Node/.NET，不下载字库，不复制任何专有资产。",
                );
                let font_report = theme::fonts::system_font_report();
                let latin = font_report.latin_regular.as_ref().map(|f| f.family_name.as_str()).unwrap_or("系统回退");
                let cjk = font_report.cjk_regular.as_ref().map(|f| f.family_name.as_str()).unwrap_or("系统回退");
                let exact = [theme::fonts::FontWeight::Regular, theme::fonts::FontWeight::Medium, theme::fonts::FontWeight::SemiBold]
                    .iter().all(|w| font_report.has_genuine_weight(theme::fonts::FontScript::Latin, *w)
                        && font_report.has_genuine_weight(theme::fonts::FontScript::Cjk, *w));
                widgets::faint(ui, &p, format!("当前字体：{latin} / {cjk} · {}", if exact { "真实字重 400/500/600" } else { "缺失字重自动回退" }));
                widgets::faint(ui, &p, "优先使用本机 Inter 与 MiSans / HarmonyOS Sans SC，不随启动器分发字库。");
            },
        );
    }
}

#[allow(dead_code)]
fn surface_scrim(p: &Palette) -> Color32 {
    Color32::from_rgba_unmultiplied(p.surface.r(), p.surface.g(), p.surface.b(), 210)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_bundle_strips_local_paths_and_roundtrips_safely() {
        let mut a = AppearanceSettings::with_preset(AppearancePreset::Aomori);
        a.accent = Some("#2ed4bc".into());
        a.corner_radius = 14.0;
        a.density = LayoutDensity::Compact;
        a.background = BackgroundKind::Image;
        a.background_image = Some("backgrounds/secret_local.png".into());
        a.background_brightness = 1.2;
        a.background_opacity = 0.75;
        a.motion = MotionPreference::Reduced;

        let bundle = AppearancePresetBundle::from_active("青森极光", ThemeMode::Dark, &a);
        let json = serde_json::to_string(&bundle).unwrap();
        assert!(!json.contains("secret_local"), "exported JSON must never contain local image path");
        assert!(!json.contains("backgroundImage"), "exported JSON must not include backgroundImage field");
        assert_eq!(bundle.appearance.background, BackgroundKind::Procedural);

        let parsed = parse_preset_json(json.as_bytes()).unwrap();
        assert_eq!(parsed.schema, PRESET_JSON_SCHEMA);
        assert_eq!(parsed.name, "青森极光");
        let restored = parsed.to_appearance();
        assert_eq!(restored.preset, AppearancePreset::Aomori);
        assert_eq!(restored.accent.as_deref(), Some("#2ed4bc"));
        assert_eq!(restored.corner_radius, 14.0);
        assert_eq!(restored.background_image, None);
    }

    #[test]
    fn preset_json_rejects_unknown_fields_wrong_schema_and_oversize() {
        // 拒绝包含未知字段（如密钥、路径、凭据）的 JSON
        let with_extra = br#"{"schema":"startrail.appearance.v1","name":"x","theme":"dark","appearance":{"preset":"starport","backgroundImage":"backgrounds/a.png"}}"#;
        assert!(parse_preset_json(with_extra).is_err());

        let wrong_schema = br#"{"schema":"other.v2","name":"x","theme":"dark","appearance":{"preset":"starport"}}"#;
        assert!(parse_preset_json(wrong_schema).is_err());

        let huge = vec![b' '; (MAX_PRESET_JSON_BYTES + 10) as usize];
        assert!(parse_preset_json(&huge).is_err());

        assert!(load_preset_file(Path::new("https://example.com/a.json")).is_err());
        assert!(load_preset_file(Path::new("/tmp/not-json.txt")).is_err());
    }

    #[test]
    fn preset_file_save_and_load_roundtrip() {
        let root = std::env::temp_dir().join(format!("startrail-preset-io-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let file = root.join("my-theme.json");
        let bundle = AppearancePresetBundle::from_active(
            "暮紫测试",
            ThemeMode::Light,
            &AppearanceSettings::with_preset(AppearancePreset::Twilight),
        );
        save_preset_file(&file, &bundle).unwrap();
        let loaded = load_preset_file(&file).unwrap();
        assert_eq!(loaded.theme, ThemeMode::Light);
        assert_eq!(loaded.appearance.preset, AppearancePreset::Twilight);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn preset_json_sanitizes_out_of_range_values_and_rejects_credentials() {
        let json = r#"{
            "schema": "startrail.appearance.v1",
            "name": "越界测试",
            "theme": "light",
            "appearance": {
                "preset": "amber",
                "accent": "not-a-color",
                "cornerRadius": 99999.0,
                "density": "spacious",
                "background": "image",
                "backgroundBrightness": 99.0,
                "backgroundOpacity": -5.0,
                "motion": "reduced"
            }
        }"#;
        let bundle = parse_preset_json(json.as_bytes()).unwrap();
        let a = bundle.to_appearance();
        assert_eq!(a.preset, AppearancePreset::Amber);
        assert_eq!(a.accent, None);
        assert_eq!(a.corner_radius, 18.0);
        assert_eq!(a.background, BackgroundKind::Procedural);
        assert_eq!(a.background_brightness, 1.5);
        assert_eq!(a.background_opacity, 0.0);
        assert_eq!(a.motion, MotionPreference::Reduced);
        let secret = br#"{"schema":"startrail.appearance.v1","appearance":{"preset":"starport"},"cfKey":"secret"}"#;
        assert!(parse_preset_json(secret).is_err());
    }

    #[test]
    fn preset_export_never_truncates_existing_file_on_conflict() {
        let root = std::env::temp_dir().join(format!("startrail-preset-atomic-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let file = root.join("theme.json");
        let first = AppearancePresetBundle::from_active(
            "初次导出",
            ThemeMode::Dark,
            &AppearanceSettings::with_preset(AppearancePreset::Starport),
        );
        save_preset_file(&file, &first).unwrap();
        let original = fs::read(&file).unwrap();
        assert!(save_preset_file(&file, &first).is_ok(), "相同内容应直接复用");
        assert_eq!(fs::read(&file).unwrap(), original);

        let second = AppearancePresetBundle::from_active(
            "不同内容",
            ThemeMode::Light,
            &AppearanceSettings::with_preset(AppearancePreset::Aomori),
        );
        assert!(save_preset_file(&file, &second).is_err(), "不同内容不得截断覆盖既有文件");
        assert_eq!(fs::read(&file).unwrap(), original, "冲突后原文件必须完好");
        let leftovers: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "不得残留临时文件");
        let _ = fs::remove_dir_all(&root);
    }
}
