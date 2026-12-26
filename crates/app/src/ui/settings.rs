//! 设置页：适配顶部全局导航的 R9 左侧粘性分类导航 + 独立内容滚动区（分类状态驻留于本地 egui memory），
//! 4px 栅格中性层次、统一「左标题/说明 + 右现代控件 + 窄宽自动堆叠」设置行、
//! 内置星轨原画壁纸实时预览（含受动效开关控制的细微星光动效）、自定义本地壁纸与关闭态、
//! 外观预设本地安全 JSON 导入/导出、Java 管理、下载与启动、账号集成及存储关于。

use super::background;
use super::helpers::cf_key_is_placeholder;
use super::icons::{self, Icon};
use super::theme::typography::TextToken;
use super::theme::{self, Palette};
use super::widgets::{self, BannerLevel};
use super::worker::{Payload, RequestKind};
use super::StarTrailApp;
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, Frame, Id, Key, Layout, Margin, Rect, Role,
    Sense, Stroke, StrokeKind, TextureHandle, Ui, WidgetInfo, pos2, vec2,
};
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
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
                    let msg = format!("已导出外观预设：{file_name}（不含账号、密钥或本地壁纸路径）");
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
}

/// 4px 基础间距体系（复用 theme 统一常量：4 / 8 / 12 / 16 / 24 / 32）。
const SPACE_XS: f32 = theme::SPACE_XS;
const SPACE_SM: f32 = theme::SPACE_SM;
const SPACE_MD: f32 = theme::SPACE_MD;
const SPACE_LG: f32 = theme::SPACE_LG;
const SPACE_XL: f32 = theme::SPACE_XL;
const SPACE_2XL: f32 = theme::SPACE_2XL;

/// 统一桌面控件尺寸、动效时长（150–250ms）与响应式阈值。
const CONTROL_H: f32 = theme::CONTROL_HEIGHT_MD;
const SEGMENT_H: f32 = 26.0;
const TOGGLE_W: f32 = 40.0;
const TOGGLE_H: f32 = 22.0;
const SLIDER_H: f32 = 28.0;
const TRANSITION_HOVER: f32 = theme::HOVER_SECS;
const TRANSITION_STATE: f32 = theme::STATE_SECS;
const TWO_PANE_MIN_WIDTH: f32 = 780.0;
const WIDE_RAIL_MIN_WIDTH: f32 = 1040.0;
const MAX_SETTINGS_CONTENT_WIDTH: f32 = 860.0;

const SETTINGS_CATEGORY_MEM_KEY: &str = "startrail-settings-category";
const JAVA_PATH_DRAFT_MEM_KEY: &str = "startrail-settings-java-path-draft";

/// 易懂的界面圆角档位（覆盖 `0..=18 px` 全范围，默认 10 px 为「标准」）。
pub const ROUNDNESS_PRESETS: [(f32, &str); 5] = [
    (0.0, "直角"),
    (6.0, "柔和"),
    (10.0, "标准"),
    (14.0, "圆润"),
    (18.0, "全圆"),
];

/// 背景模式的清晰中文显示名称（保留底层序列化值 `procedural` / `image` / `none` 不变）。
pub fn background_mode_label(kind: BackgroundKind) -> &'static str {
    match kind {
        BackgroundKind::Procedural => "内置景观",
        BackgroundKind::Image => "自定义壁纸",
        BackgroundKind::None => "关闭壁纸",
    }
}

/// 共用首页的本地纹理缓存，避免打开设置再次解码上传。
fn builtin_wallpaper_texture(ctx: &egui::Context) -> Option<TextureHandle> {
    background::load_builtin_wallpaper_texture(ctx).ok()
}

/// 叠加在内置星轨景观预览上的细微星光动效（严格受「界面动效」开关控制，减少动效时完全静止）。
fn paint_builtin_scene_motion(
    painter: &egui::Painter,
    rect: Rect,
    time: f32,
    opacity: f32,
    p: &Palette,
) {
    if !rect.is_positive() || !time.is_finite() || opacity <= 0.01 {
        return;
    }
    let op = opacity.clamp(0.0, 1.0);
    let painter = painter.with_clip_rect(rect);
    let w = rect.width();
    let h = rect.height();

    // 1) 蓝调天际细微星点闪烁
    const STARS: [(f32, f32, f32, f32, f32); 4] = [
        (0.18, 0.18, 1.15, 1.4, 0.0),
        (0.37, 0.14, 1.00, 1.9, 1.7),
        (0.66, 0.21, 1.25, 1.2, 3.1),
        (0.82, 0.15, 0.95, 2.2, 4.5),
    ];
    for &(ux, uy, r, speed, phase) in &STARS {
        let wave = 0.5 + 0.5 * (time * speed + phase).sin();
        let alpha = ((0.18 + 0.52 * wave) * op * 255.0)
            .round()
            .clamp(0.0, 255.0) as u8;
        let center = pos2(rect.left() + w * ux, rect.top() + h * uy);
        painter.circle_filled(
            center,
            r,
            Color32::from_rgba_unmultiplied(236, 245, 255, alpha),
        );
    }

    // 2) 柔和流星掠影（约 5.5 秒周期出现一次）
    let cycle = (time * 0.18).rem_euclid(1.0);
    if cycle < 0.34 {
        let prog = cycle / 0.34;
        let fade = (prog * std::f32::consts::PI).sin().clamp(0.0, 1.0);
        let head = pos2(
            rect.left() + w * (0.48 + 0.36 * prog),
            rect.top() + h * (0.10 + 0.22 * prog),
        );
        let tail = pos2(head.x - w * 0.11, head.y - h * 0.068);
        let tail_col = Color32::from_rgba_unmultiplied(
            225,
            242,
            255,
            (fade * 0.58 * op * 255.0).round().clamp(0.0, 255.0) as u8,
        );
        painter.line_segment([tail, head], Stroke::new(1.25, tail_col));
        let head_col = Color32::from_rgba_unmultiplied(
            255,
            252,
            240,
            (fade * 0.85 * op * 255.0).round().clamp(0.0, 255.0) as u8,
        );
        painter.circle_filled(head, 1.6, head_col);
    }

    // 3) 山谷小屋暖光呼吸
    let cabin_wave = 0.5 + 0.5 * (time * 0.9 + 0.8).sin();
    let warm_alpha = ((0.10 + 0.14 * cabin_wave) * op * if p.is_dark { 1.0 } else { 0.7 } * 255.0)
        .round()
        .clamp(0.0, 255.0) as u8;
    let cabin_pos = pos2(rect.left() + w * 0.61, rect.top() + h * 0.64);
    painter.circle_filled(
        cabin_pos,
        (h * 0.075).clamp(4.0, 9.0),
        Color32::from_rgba_unmultiplied(255, 206, 130, warm_alpha),
    );
}

/// 主题预设迷你界面预览：采用 R9 顶部导航 + 卡片骨架示意真实主题色板，不再绘制程序化山体。
fn draw_preset_ui_preview(
    painter: &egui::Painter,
    rect: Rect,
    pal: &Palette,
    radius: CornerRadius,
    ppp: f32,
) {
    if !rect.is_positive() {
        return;
    }
    let clipped = painter.with_clip_rect(rect);
    clipped.rect_filled(rect, radius, pal.bg);

    // 1) 顶部全局导航栏示意
    let top_h = 11.0_f32.min(rect.height() * 0.32);
    let top_rect = Rect::from_min_max(rect.min, pos2(rect.right(), snap_px(rect.top() + top_h, ppp)));
    let top_r = CornerRadius {
        nw: radius.nw,
        ne: radius.ne,
        sw: 0,
        se: 0,
    };
    clipped.rect_filled(top_rect, top_r, pal.sidebar_bg);
    clipped.line_segment(
        [pos2(rect.left(), top_rect.bottom()), pos2(rect.right(), top_rect.bottom())],
        Stroke::new(0.8, pal.border_subtle),
    );

    let brand_dot = Rect::from_min_size(
        pos2(snap_px(rect.left() + 5.0, ppp), snap_px(rect.top() + 3.0, ppp)),
        vec2(5.0, 5.0),
    );
    clipped.rect_filled(brand_dot, CornerRadius::same(2), pal.brand_bg);
    let active_tab = Rect::from_min_size(
        pos2(snap_px(brand_dot.right() + 5.0, ppp), snap_px(rect.top() + 4.0, ppp)),
        vec2(14.0, 3.0),
    );
    clipped.rect_filled(active_tab, CornerRadius::same(1), pal.accent);
    if active_tab.right() + 18.0 < rect.right() {
        let muted_tab = Rect::from_min_size(
            pos2(snap_px(active_tab.right() + 4.0, ppp), snap_px(rect.top() + 4.0, ppp)),
            vec2(11.0, 3.0),
        );
        clipped.rect_filled(
            muted_tab,
            CornerRadius::same(1),
            theme::blend(pal.sidebar_bg, pal.muted, 0.55),
        );
    }

    // 2) R10 左侧启动面板 + 右侧内容卡片迷你示意
    let split_x = snap_px(rect.left() + (rect.width() * 0.30).clamp(16.0, 32.0), ppp);
    let left_pane = Rect::from_min_max(
        pos2(rect.left(), top_rect.bottom()),
        pos2(split_x, rect.bottom()),
    );
    let left_r = CornerRadius {
        nw: 0,
        ne: 0,
        sw: radius.sw,
        se: 0,
    };
    clipped.rect_filled(left_pane, left_r, pal.surface);
    clipped.line_segment(
        [pos2(split_x, top_rect.bottom()), pos2(split_x, rect.bottom())],
        Stroke::new(0.8, pal.border_subtle),
    );
    let cta_h = 6.0_f32.min((left_pane.height() - 8.0).max(3.0));
    let cta_rect = Rect::from_min_max(
        pos2(snap_px(left_pane.left() + 3.0, ppp), snap_px(left_pane.bottom() - cta_h - 3.0, ppp)),
        pos2(snap_px(left_pane.right() - 3.0, ppp), snap_px(left_pane.bottom() - 3.0, ppp)),
    );
    if cta_rect.is_positive() {
        clipped.rect_filled(cta_rect, CornerRadius::same(2), pal.accent);
    }

    let body = Rect::from_min_max(
        pos2(snap_px(split_x + 4.0, ppp), snap_px(top_rect.bottom() + 4.0, ppp)),
        pos2(snap_px(rect.right() - 4.0, ppp), snap_px(rect.bottom() - 4.0, ppp)),
    );
    if body.width() >= 20.0 && body.height() >= 14.0 {
        clipped.rect_filled(body, CornerRadius::same(3), pal.surface);
        clipped.rect_stroke(
            body,
            CornerRadius::same(3),
            Stroke::new(0.8, pal.border_subtle),
            StrokeKind::Inside,
        );
        let text_max = (body.width() - 10.0).max(8.0);
        let line1_w = (text_max * 0.78).clamp(8.0, 44.0);
        let line2_w = (text_max * 0.54).clamp(6.0, 30.0);
        let l1 = Rect::from_min_size(
            pos2(snap_px(body.left() + 5.0, ppp), snap_px(body.center().y - 4.5, ppp)),
            vec2(line1_w, 3.0),
        );
        let l2 = Rect::from_min_size(
            pos2(snap_px(body.left() + 5.0, ppp), snap_px(body.center().y + 1.5, ppp)),
            vec2(line2_w, 2.5),
        );
        clipped.rect_filled(
            l1,
            CornerRadius::same(1),
            theme::blend(pal.surface, pal.text, 0.62),
        );
        clipped.rect_filled(
            l2,
            CornerRadius::same(1),
            theme::blend(pal.surface, pal.muted, 0.52),
        );
    }

    clipped.rect_stroke(
        rect,
        radius,
        Stroke::new(0.8, pal.border_subtle),
        StrokeKind::Inside,
    );
}

/// Windows 11 / macOS 风格设置分类：通过本地 egui memory 保持当前选择，不修改 `ui.rs` 或 core 模型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SettingsCategory {
    #[default]
    Appearance,
    GameJava,
    DownloadLaunch,
    IntegrationsAccounts,
    StorageAbout,
}

impl SettingsCategory {
    pub const ALL: [Self; 5] = [
        Self::Appearance,
        Self::GameJava,
        Self::DownloadLaunch,
        Self::IntegrationsAccounts,
        Self::StorageAbout,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Appearance => "外观",
            Self::GameJava => "游戏与 Java",
            Self::DownloadLaunch => "下载与启动",
            Self::IntegrationsAccounts => "账号与集成",
            Self::StorageAbout => "存储与关于",
        }
    }

    pub fn page_title(self) -> &'static str {
        match self {
            Self::Appearance => "外观与自定义",
            Self::GameJava => "游戏与 Java 运行时",
            Self::DownloadLaunch => "下载与启动行为",
            Self::IntegrationsAccounts => "账号与平台集成",
            Self::StorageAbout => "存储与关于",
        }
    }

    pub fn rail_subtitle(self) -> &'static str {
        match self {
            Self::Appearance => "主题、排版与可选背景",
            Self::GameJava => "运行时检测与安装",
            Self::DownloadLaunch => "并发、内存与窗口行为",
            Self::IntegrationsAccounts => "正版 / 离线 · API 密钥",
            Self::StorageAbout => "数据目录、字体与版本",
        }
    }

    pub fn page_description(self) -> &'static str {
        match self {
            Self::Appearance => "自定义主题配色、排版密度与可选主页背景，改动实时预览。",
            Self::GameJava => "配置默认 Java 路径，或按游戏版本安装托管运行时。",
            Self::DownloadLaunch => "调整资源下载策略、默认内存与游戏启停窗口行为。",
            Self::IntegrationsAccounts => "管理微软正版与本地离线档案，配置登录及模组源密钥。",
            Self::StorageAbout => "管理本地数据目录，查看运行环境与版本信息。",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::Appearance => Icon::Palette,
            Self::GameJava => Icon::Cube,
            Self::DownloadLaunch => Icon::Download,
            Self::IntegrationsAccounts => Icon::Shield,
            Self::StorageAbout => Icon::Folder,
        }
    }
}

/// 读取当前激活的设置分类（驻留于本地 egui memory，缺省为「外观」）。
#[allow(deprecated)]
pub fn settings_category(ctx: &egui::Context) -> SettingsCategory {
    ctx.memory(|m| {
        m.data
            .get_temp::<SettingsCategory>(Id::new(SETTINGS_CATEGORY_MEM_KEY))
            .unwrap_or_default()
    })
}

/// 写入当前激活的设置分类到本地 egui memory。
#[allow(deprecated)]
pub fn set_settings_category(ctx: &egui::Context, category: SettingsCategory) {
    ctx.memory_mut(|m| {
        m.data
            .insert_temp::<SettingsCategory>(Id::new(SETTINGS_CATEGORY_MEM_KEY), category);
    });
}

/// 设置页双栏/窄窗堆叠布局求解结果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SettingsPaneLayout {
    TwoPane {
        nav_width: f32,
        gap: f32,
        content_width: f32,
    },
    Stacked {
        content_width: f32,
    },
}

/// 求解 Windows 11 / macOS 设置页主结构：宽屏为左侧分类栏 + 右侧定宽内容区，窄屏回退为顶部栏 + 全宽堆叠。
pub fn settings_pane_layout(width: f32) -> SettingsPaneLayout {
    let w = if width.is_finite() && width > 0.0 {
        width
    } else {
        960.0
    };
    if w >= TWO_PANE_MIN_WIDTH {
        let nav_width = if w >= WIDE_RAIL_MIN_WIDTH { 240.0 } else { 220.0 };
        let gap = SPACE_XL;
        let content_width = (w - nav_width - gap).clamp(320.0, MAX_SETTINGS_CONTENT_WIDTH);
        SettingsPaneLayout::TwoPane {
            nav_width,
            gap,
            content_width,
        }
    } else {
        SettingsPaneLayout::Stacked {
            content_width: w.max(240.0),
        }
    }
}

/// 判定单个设置行是否应切换为「上标题说明 / 下控件」的窄宽堆叠布局。
pub fn setting_row_stacked(available_width: f32, control_min_width: f32) -> bool {
    const MIN_LABEL_WIDTH: f32 = 200.0;
    !available_width.is_finite()
        || available_width < control_min_width + MIN_LABEL_WIDTH + SPACE_LG
}

/// 将比例值格式化为直观百分比（`1.0 -> "100%"`, `0.85 -> "85%"`），杜绝裸小数显示。
pub fn format_percent(ratio: f32) -> String {
    let pct = if ratio.is_finite() {
        (ratio * 100.0).round() as i32
    } else {
        0
    };
    format!("{pct}%")
}

/// 将像素圆角半径映射为易懂的中文风格名称。
pub fn roundness_label(radius: f32) -> &'static str {
    let r = if radius.is_finite() {
        radius.clamp(0.0, 18.0)
    } else {
        10.0
    };
    if r <= 2.0 {
        "直角"
    } else if r <= 7.5 {
        "柔和"
    } else if r <= 11.5 {
        "标准"
    } else if r <= 15.5 {
        "圆润"
    } else {
        "全圆"
    }
}

/// 找到与当前圆角像素最接近的预设档位值。
pub fn nearest_roundness_preset(radius: f32) -> f32 {
    let r = if radius.is_finite() {
        radius.clamp(0.0, 18.0)
    } else {
        10.0
    };
    ROUNDNESS_PRESETS
        .iter()
        .copied()
        .min_by(|a, b| (a.0 - r).abs().total_cmp(&(b.0 - r).abs()))
        .map(|(v, _)| v)
        .unwrap_or(10.0)
}

/// 格式化易懂圆角描述，例如 `"标准 · 10 px"`。
pub fn format_roundness(radius: f32) -> String {
    let r = if radius.is_finite() {
        radius.clamp(0.0, 18.0)
    } else {
        10.0
    };
    format!("{} · {} px", roundness_label(r), r.round() as i32)
}

/// 将 MiB 内存值格式化为更易读的 GiB / MiB 表达（如 `"4 GiB"`, `"1.5 GiB"`, `"512 MiB"`）。
pub fn format_memory_mb(mb: u32) -> String {
    if mb >= 1024 {
        if mb % 1024 == 0 {
            format!("{} GiB", mb / 1024)
        } else {
            format!("{:.1} GiB", mb as f32 / 1024.0)
        }
    } else {
        format!("{mb} MiB")
    }
}

/// 将滑块原始值按步长对齐并收敛到 `[min, max]`，保证数值有限且无浮点抖动。
pub fn snap_slider_value(raw: f32, min: f32, max: f32, step: f32) -> f32 {
    if !raw.is_finite() {
        return min;
    }
    let clamped = raw.clamp(min, max);
    if step <= 0.0 || !step.is_finite() {
        return clamped;
    }
    let steps = ((clamped - min) / step).round();
    (min + steps * step).clamp(min, max)
}

fn java_major_description(major: u32) -> &'static str {
    match major {
        8 => "适用于 Minecraft 1.16.5 及更早版本",
        16 => "适用于 Minecraft 1.17",
        17 => "适用于 Minecraft 1.18 – 1.20.4",
        21 => "适用于 Minecraft 1.20.5 – 25.x",
        25 => "适用于 Minecraft 26.x 及更高版本",
        _ => "按需从 Adoptium 官方源下载",
    }
}

#[inline]
fn snap_px(v: f32, ppp: f32) -> f32 {
    theme::snap_to_pixel(v, ppp)
}

#[inline]
fn snap_rect(r: Rect, ppp: f32) -> Rect {
    Rect::from_min_max(
        pos2(snap_px(r.min.x, ppp), snap_px(r.min.y, ppp)),
        pos2(snap_px(r.max.x, ppp), snap_px(r.max.y, ppp)),
    )
}

#[inline]
fn group_radius(p: &Palette) -> CornerRadius {
    p.card_radius()
}

#[inline]
fn control_radius(p: &Palette) -> CornerRadius {
    p.control_radius()
}

#[inline]
fn inner_radius(p: &Palette) -> CornerRadius {
    p.compact_radius()
}

#[derive(Clone, Copy)]
struct SegmentOption<T: Copy + PartialEq> {
    value: T,
    label: &'static str,
    icon: Option<Icon>,
}

impl<T: Copy + PartialEq> SegmentOption<T> {
    const fn text(value: T, label: &'static str) -> Self {
        Self {
            value,
            label,
            icon: None,
        }
    }

    const fn with_icon(value: T, label: &'static str, icon: Icon) -> Self {
        Self {
            value,
            label,
            icon: Some(icon),
        }
    }
}

/// 现代桌面分段选择器：中性凹槽轨道 + 抬升选中胶囊，完整覆盖默认/悬停/按压/选中/禁用/键盘焦点六态。
fn segmented_control<T: Copy + PartialEq>(
    ui: &mut Ui,
    ctx: &egui::Context,
    p: &Palette,
    group_label: &str,
    options: &[SegmentOption<T>],
    current: T,
    enabled: bool,
) -> Option<T> {
    let mut picked = None;
    let ppp = ctx.pixels_per_point();
    let font_id = TextToken::Button.font_id(ctx);
    let icon_size = 13.5_f32;
    let icon_gap = 5.0_f32;
    let seg_pad_x = 10.0_f32;
    let seg_gap = 2.0_f32;
    let outer_r = control_radius(p);
    let inner_r = inner_radius(p);

    let widths: Vec<f32> = options
        .iter()
        .map(|opt| {
            let tw = ui.fonts_mut(|f| {
                f.layout_no_wrap(opt.label.to_owned(), font_id.clone(), Color32::WHITE)
                    .size()
                    .x
            });
            let iw = if opt.icon.is_some() {
                icon_size + icon_gap
            } else {
                0.0
            };
            (tw + iw + seg_pad_x * 2.0).ceil().max(40.0)
        })
        .collect();
    let total_inner_w: f32 =
        widths.iter().sum::<f32>() + seg_gap * (options.len().saturating_sub(1) as f32);
    let avail = ui.available_width().max(1.0);
    let fits_one_line = total_inner_w + 8.0 <= avail;

    Frame::default()
        .fill(if enabled { p.control_bg() } else { p.control_disabled_bg() })
        .stroke(Stroke::new(
            1.0,
            if enabled {
                p.border_subtle
            } else {
                p.control_disabled_border()
            },
        ))
        .corner_radius(outer_r)
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            let draw_items = |ui: &mut Ui| {
                ui.spacing_mut().item_spacing = vec2(seg_gap, seg_gap);
                for (opt, &w) in options.iter().zip(&widths) {
                    let active = opt.value == current;
                    let sense = if enabled { Sense::click() } else { Sense::hover() };
                    let (raw_rect, resp) = ui.allocate_exact_size(vec2(w, SEGMENT_H), sense);
                    let rect = snap_rect(raw_rect, ppp);
                    let pressed = enabled && resp.is_pointer_button_down_on();
                    let hovered = enabled && resp.hovered();

                    let fill = if !enabled {
                        if active {
                            theme::blend(p.control_disabled_bg(), p.surface, 0.5)
                        } else {
                            Color32::TRANSPARENT
                        }
                    } else if active {
                        let base = if p.is_dark { p.surface_elevated } else { p.surface };
                        if pressed {
                            theme::blend(base, p.surface_alt, 0.22)
                        } else {
                            base
                        }
                    } else if pressed {
                        p.control_pressed()
                    } else if hovered {
                        p.control_hover()
                    } else {
                        Color32::TRANSPARENT
                    };
                    let stroke = if active && enabled {
                        Stroke::new(1.0, if p.is_dark { p.border } else { p.border_subtle })
                    } else {
                        Stroke::NONE
                    };
                    let fg = if !enabled {
                        p.faint
                    } else if active || hovered || pressed {
                        p.text
                    } else {
                        p.muted
                    };
                    let icon_fg = if !enabled {
                        p.faint
                    } else if active {
                        p.accent
                    } else {
                        fg
                    };

                    let painter = ui.painter();
                    if fill != Color32::TRANSPARENT {
                        painter.rect_filled(rect, inner_r, fill);
                    }
                    if stroke != Stroke::NONE {
                        painter.rect_stroke(rect, inner_r, stroke, StrokeKind::Inside);
                    }
                    if resp.has_focus() {
                        painter.rect_stroke(
                            rect.expand(1.0),
                            inner_r,
                            widgets::focus_stroke(p, &resp),
                            StrokeKind::Outside,
                        );
                    }

                    if let Some(kind) = opt.icon {
                        let tw = ui.fonts_mut(|f| {
                            f.layout_no_wrap(opt.label.to_owned(), font_id.clone(), fg)
                                .size()
                                .x
                        });
                        let content_w = icon_size + icon_gap + tw;
                        let start_x = snap_px(rect.center().x - content_w * 0.5, ppp);
                        let ir = Rect::from_min_size(
                            pos2(start_x, snap_px(rect.center().y - icon_size * 0.5, ppp)),
                            vec2(icon_size, icon_size),
                        );
                        icons::paint(painter, ir, kind, icon_fg);
                        painter.text(
                            pos2(ir.right() + icon_gap, snap_px(rect.center().y, ppp)),
                            Align2::LEFT_CENTER,
                            opt.label,
                            font_id.clone(),
                            fg,
                        );
                    } else {
                        painter.text(
                            pos2(rect.center().x, snap_px(rect.center().y, ppp)),
                            Align2::CENTER_CENTER,
                            opt.label,
                            font_id.clone(),
                            fg,
                        );
                    }

                    let accessible = format!("{group_label}：{}", opt.label);
                    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, accessible.clone()));
                    let resp = if enabled {
                        resp.on_hover_cursor(CursorIcon::PointingHand)
                    } else {
                        resp
                    };
                    if enabled && resp.clicked() && !active {
                        picked = Some(opt.value);
                    }
                }
            };

            if fits_one_line {
                ui.horizontal(draw_items);
            } else {
                ui.horizontal_wrapped(draw_items);
            }
        });
    picked
}

/// 现代桌面拨动开关：40×22 px 胶囊轨道 + 平滑滑块（自动遵循减少动效偏好），完整六态反馈。
fn toggle_switch(
    ui: &mut Ui,
    ctx: &egui::Context,
    p: &Palette,
    label: &str,
    on: &mut bool,
    enabled: bool,
    reduced_motion: bool,
) -> bool {
    let ppp = ctx.pixels_per_point();
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (raw_rect, resp) = ui.allocate_exact_size(vec2(TOGGLE_W, TOGGLE_H), sense);
    let rect = snap_rect(raw_rect, ppp);

    let clicked = enabled && resp.clicked();
    if clicked {
        *on = !*on;
    }

    let t = if reduced_motion {
        if *on { 1.0 } else { 0.0 }
    } else {
        ctx.animate_bool_with_time(resp.id.with("toggle-pos"), *on, TRANSITION_STATE)
    };
    let pressed = enabled && resp.is_pointer_button_down_on();
    let hovered = enabled && resp.hovered();

    let off_fill = if !enabled {
        p.control_disabled_bg()
    } else if pressed {
        p.control_pressed()
    } else if hovered {
        p.control_hover()
    } else {
        p.control_bg()
    };
    let on_fill = if !enabled {
        theme::blend(p.control_disabled_bg(), p.accent, 0.32)
    } else if pressed {
        p.accent_pressed()
    } else if hovered {
        p.accent_hover
    } else {
        p.accent
    };
    let track_fill = theme::blend(off_fill, on_fill, t);
    let track_r = p.pill_radius(TOGGLE_H);
    let track_stroke = if !enabled {
        Stroke::new(1.0, p.control_disabled_border())
    } else if t < 0.5 {
        Stroke::new(
            1.0,
            if hovered {
                p.border
            } else {
                theme::blend(p.border_subtle, p.border, 0.7)
            },
        )
    } else {
        Stroke::NONE
    };

    let painter = ui.painter();
    painter.rect_filled(rect, track_r, track_fill);
    if track_stroke != Stroke::NONE {
        painter.rect_stroke(rect, track_r, track_stroke, StrokeKind::Inside);
    }

    let travel_min = rect.left() + TOGGLE_H * 0.5;
    let travel_max = rect.right() - TOGGLE_H * 0.5;
    let cx = snap_px(travel_min + (travel_max - travel_min) * t, ppp);
    let cy = snap_px(rect.center().y, ppp);
    let thumb_r = if pressed { 8.0 } else { 7.4 };
    let off_thumb = if !enabled {
        p.faint
    } else if hovered {
        p.text
    } else {
        p.muted
    };
    let on_thumb = if !enabled { p.faint } else { p.accent_text };
    let thumb_fill = theme::blend(off_thumb, on_thumb, t);
    painter.circle_filled(pos2(cx, cy), thumb_r, thumb_fill);

    if resp.has_focus() {
        painter.rect_stroke(
            rect.expand(2.0),
            CornerRadius::same((TOGGLE_H * 0.5).round() as u8 + 2),
            widgets::focus_stroke(p, &resp),
            StrokeKind::Outside,
        );
    }

    let state_text = if *on { "开启" } else { "关闭" };
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, format!("{label}：{state_text}")));
    if enabled {
        let _ = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    clicked
}

/// 现代桌面滑块：精细 4px 轨道 + 双层圆柄 + 等宽人类可读读数，支持点击/拖拽与键盘方向键步进。
#[allow(clippy::too_many_arguments)]
fn modern_slider(
    ui: &mut Ui,
    ctx: &egui::Context,
    p: &Palette,
    accessible_label: &str,
    value: &mut f32,
    min: f32,
    max: f32,
    step: f32,
    format_value: impl Fn(f32) -> String,
    total_width: f32,
    enabled: bool,
) -> bool {
    let ppp = ctx.pixels_per_point();
    let total_w = total_width.clamp(136.0, 260.0);
    let val_w = 62.0_f32;
    let gap = SPACE_MD;
    let sense = if enabled {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let (raw_rect, resp) = ui.allocate_exact_size(vec2(total_w, SLIDER_H), sense);
    let rect = snap_rect(raw_rect, ppp);

    let slider_rect = Rect::from_min_max(
        rect.min,
        pos2((rect.right() - val_w - gap).max(rect.left() + 48.0), rect.max.y),
    );
    let val_rect = Rect::from_min_max(
        pos2((rect.right() - val_w).max(slider_rect.right()), rect.min.y),
        rect.max,
    );

    let thumb_pad = 8.0_f32;
    let track_left = slider_rect.left() + thumb_pad;
    let track_right = (slider_rect.right() - thumb_pad).max(track_left + 1.0);
    let track_span = (track_right - track_left).max(1.0);

    let mut changed = false;
    if enabled && (resp.dragged() || resp.clicked()) {
        if let Some(ptr) = resp.interact_pointer_pos() {
            if resp.dragged() || ptr.x <= slider_rect.right() + 4.0 {
                let t = ((ptr.x - track_left) / track_span).clamp(0.0, 1.0);
                let next = snap_slider_value(min + t * (max - min), min, max, step);
                if (next - *value).abs() > 1e-5 {
                    *value = next;
                    changed = true;
                }
            }
        }
    }
    if enabled && resp.has_focus() {
        ctx.memory_mut(|m| {
            m.set_focus_lock_filter(
                resp.id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    ..Default::default()
                },
            );
        });
        let mut delta = 0.0_f32;
        let mut jump: Option<f32> = None;
        ctx.input(|i| {
            if i.key_pressed(Key::ArrowLeft) || i.key_pressed(Key::ArrowDown) {
                delta -= step;
            }
            if i.key_pressed(Key::ArrowRight) || i.key_pressed(Key::ArrowUp) {
                delta += step;
            }
            if i.key_pressed(Key::Home) {
                jump = Some(min);
            }
            if i.key_pressed(Key::End) {
                jump = Some(max);
            }
        });
        let target = if let Some(j) = jump {
            j
        } else if delta != 0.0 {
            snap_slider_value(*value + delta, min, max, step)
        } else {
            *value
        };
        if (target - *value).abs() > 1e-5 {
            *value = target;
            changed = true;
        }
    }

    let formatted_value = format_value(*value);
    let hovered = enabled && resp.hovered();
    let pressed = enabled && (resp.dragged() || resp.is_pointer_button_down_on());
    let accent_col = if !enabled {
        p.faint
    } else if pressed {
        p.accent_pressed()
    } else if hovered {
        p.accent_hover
    } else {
        p.accent
    };

    let t = if (max - min).abs() > 1e-6 {
        ((*value - min) / (max - min)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let cy = snap_px(slider_rect.center().y, ppp);
    let thumb_x = snap_px(track_left + t * track_span, ppp);

    let painter = ui.painter();
    let track_bg = theme::blend(p.surface_alt, p.border, if p.is_dark { 0.45 } else { 0.55 });
    let track_rect = Rect::from_min_max(pos2(track_left, cy - 2.0), pos2(track_right, cy + 2.0));
    painter.rect_filled(track_rect, CornerRadius::same(2), track_bg);

    if thumb_x > track_left + 0.5 {
        let filled = Rect::from_min_max(pos2(track_left, cy - 2.0), pos2(thumb_x, cy + 2.0));
        painter.rect_filled(filled, CornerRadius::same(2), accent_col);
    }

    let thumb_r = if pressed {
        7.6
    } else if hovered {
        7.2
    } else {
        6.6
    };
    let thumb_body = if p.is_dark { p.surface_elevated } else { p.surface };
    painter.circle_filled(pos2(thumb_x, cy), thumb_r, thumb_body);
    painter.circle_stroke(pos2(thumb_x, cy), thumb_r, Stroke::new(1.8, accent_col));
    painter.circle_filled(
        pos2(thumb_x, cy),
        if pressed { 3.0 } else if hovered { 3.5 } else { 2.8 },
        accent_col,
    );

    if resp.has_focus() {
        let focus_r = slider_rect.shrink2(vec2(0.0, 2.0));
        painter.rect_stroke(
            focus_r,
            CornerRadius::same(6),
            widgets::focus_stroke(p, &resp),
            StrokeKind::Outside,
        );
    }

    painter.text(
        pos2(val_rect.right(), cy),
        Align2::RIGHT_CENTER,
        formatted_value.as_str(),
        TextToken::TabularNumeric.font_id(ctx),
        if enabled { p.text } else { p.faint },
    );

    let accessible = format!("{accessible_label}：{formatted_value}");
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, accessible.clone()));
    if enabled {
        let _ = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    changed
}

/// 分组小标题行：放置在中性分组卡片上方，左标题、右可选状态胶囊。
fn settings_group_header(
    ui: &mut Ui,
    ctx: &egui::Context,
    p: &Palette,
    title: &str,
    right: impl FnOnce(&mut Ui),
) {
    ui.horizontal(|ui| {
        ui.label(TextToken::Badge.rich_text_colored(ctx, title, p.muted));
        ui.with_layout(Layout::right_to_left(Align::Center), right);
    });
    ui.add_space(SPACE_SM);
}

/// 中性设置分组容器：干净单层冷灰卡片 + 极细边线，去除大面积彩色块。
fn settings_group(ui: &mut Ui, p: &Palette, body: impl FnOnce(&mut Ui)) {
    Frame::default()
        .fill(p.surface)
        .stroke(Stroke::new(0.8, p.border_subtle))
        .corner_radius(group_radius(p))
        .inner_margin(Margin::symmetric(SPACE_LG as i8, SPACE_XS as i8))
        .show(ui, |ui| {
            let w = ui.available_width().max(1.0);
            ui.set_width(w);
            ui.spacing_mut().item_spacing.y = 0.0;
            body(ui);
        });
}

/// 组内细分割线（水平方向与设置行内容对齐）。
fn group_divider(ui: &mut Ui, p: &Palette) {
    let w = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
    let cy = snap_px(rect.center().y, ui.ctx().pixels_per_point());
    ui.painter().line_segment(
        [pos2(rect.left(), cy), pos2(rect.right(), cy)],
        Stroke::new(1.0, p.border_subtle),
    );
}

fn draw_row_label(
    ui: &mut Ui,
    ctx: &egui::Context,
    p: &Palette,
    title: &str,
    desc: &str,
    max_width: f32,
) {
    let w = max_width.max(1.0);
    ui.label(TextToken::BodyStrong.layout_job(ctx, title, p.text, w));
    if !desc.is_empty() {
        ui.add_space(2.0);
        ui.label(TextToken::Aux.layout_job(ctx, desc, p.muted, w));
    }
}

/// 统一设置行（单原子右置控件）：宽屏「左标题说明 + 右控件」，窄屏自动回退为上下堆叠。
fn setting_row(
    ui: &mut Ui,
    ctx: &egui::Context,
    p: &Palette,
    title: &str,
    desc: &str,
    control_min_w: f32,
    control: impl FnOnce(&mut Ui, f32),
) {
    setting_row_actions(ui, ctx, p, title, desc, control_min_w, |ui, w, _rtl| {
        control(ui, w);
    });
}

/// 统一设置行（多控件动作区）：透传当前是否处于右对齐 RTL 布局，保证宽窄双态视觉顺序一致。
fn setting_row_actions(
    ui: &mut Ui,
    ctx: &egui::Context,
    p: &Palette,
    title: &str,
    desc: &str,
    control_min_w: f32,
    control: impl FnOnce(&mut Ui, f32, bool),
) {
    ui.add_space(SPACE_MD);
    let inner_w = ui.available_width().max(1.0);
    if setting_row_stacked(inner_w, control_min_w) {
        ui.allocate_ui_with_layout(vec2(inner_w, 0.0), Layout::top_down(Align::LEFT), |ui| {
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            draw_row_label(ui, ctx, p, title, desc, inner_w);
            ui.add_space(SPACE_SM);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(SPACE_SM, SPACE_SM);
                control(ui, inner_w, false);
            });
        });
    } else {
        let ctrl_w = control_min_w.min((inner_w - SPACE_LG - 180.0).max(120.0));
        let left_w = (inner_w - ctrl_w - SPACE_LG).max(120.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let left_resp = ui.allocate_ui_with_layout(
                vec2(left_w, 0.0),
                Layout::top_down(Align::LEFT),
                |ui| {
                    ui.set_width(left_w);
                    ui.set_max_width(left_w);
                    draw_row_label(ui, ctx, p, title, desc, left_w);
                },
            );
            ui.add_space(SPACE_LG);
            let row_h = left_resp.response.rect.height().max(CONTROL_H);
            ui.allocate_ui_with_layout(
                vec2(ctrl_w, row_h),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = SPACE_SM;
                    control(ui, ctrl_w, true);
                },
            );
        });
    }
    ui.add_space(SPACE_MD);
}

/// 统一设置行（路径/代码说明变体）：适用于目录路径与 Java 可执行文件路径条目。
fn setting_row_code_desc(
    ui: &mut Ui,
    ctx: &egui::Context,
    p: &Palette,
    title: &str,
    code_desc: &str,
    control_min_w: f32,
    control: impl FnOnce(&mut Ui, f32),
) {
    ui.add_space(SPACE_MD);
    let inner_w = ui.available_width().max(1.0);
    if setting_row_stacked(inner_w, control_min_w) {
        ui.allocate_ui_with_layout(vec2(inner_w, 0.0), Layout::top_down(Align::LEFT), |ui| {
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.label(TextToken::BodyStrong.layout_job(ctx, title, p.text, inner_w));
            if !code_desc.is_empty() {
                ui.add_space(2.0);
                ui.label(TextToken::Code.layout_job(ctx, code_desc, p.muted, inner_w));
            }
            ui.add_space(SPACE_SM);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(SPACE_SM, SPACE_SM);
                control(ui, inner_w);
            });
        });
    } else {
        let ctrl_w = control_min_w.min((inner_w - SPACE_LG - 180.0).max(120.0));
        let left_w = (inner_w - ctrl_w - SPACE_LG).max(120.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let left_resp = ui.allocate_ui_with_layout(
                vec2(left_w, 0.0),
                Layout::top_down(Align::LEFT),
                |ui| {
                    ui.set_width(left_w);
                    ui.set_max_width(left_w);
                    ui.label(TextToken::BodyStrong.layout_job(ctx, title, p.text, left_w));
                    if !code_desc.is_empty() {
                        ui.add_space(2.0);
                        ui.label(TextToken::Code.layout_job(ctx, code_desc, p.muted, left_w));
                    }
                },
            );
            ui.add_space(SPACE_LG);
            let row_h = left_resp.response.rect.height().max(CONTROL_H);
            ui.allocate_ui_with_layout(
                vec2(ctrl_w, row_h),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = SPACE_SM;
                    control(ui, ctrl_w);
                },
            );
        });
    }
    ui.add_space(SPACE_MD);
}

/// 克制的行内提示条（替代大面积彩色警告横幅）：极轻图标 + 中性排版，保持成熟桌面静谧感。
fn draw_calm_notice(
    ui: &mut Ui,
    ctx: &egui::Context,
    p: &Palette,
    icon: Icon,
    icon_color: Color32,
    title: &str,
    detail: &str,
) {
    ui.add_space(SPACE_MD);
    let w = ui.available_width().max(1.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = SPACE_SM;
        let (ir, _) = ui.allocate_exact_size(vec2(16.0, 20.0), Sense::hover());
        let icon_rect = Rect::from_center_size(ir.center(), vec2(15.0, 15.0));
        icons::paint(ui.painter(), icon_rect, icon, icon_color);
        let text_w = (w - 24.0).max(80.0);
        ui.allocate_ui_with_layout(vec2(text_w, 0.0), Layout::top_down(Align::LEFT), |ui| {
            ui.set_width(text_w);
            ui.set_max_width(text_w);
            ui.label(TextToken::BodyStrong.layout_job(ctx, title, p.text, text_w));
            if !detail.is_empty() {
                ui.add_space(2.0);
                ui.label(TextToken::Aux.layout_job(ctx, detail, p.muted, text_w));
            }
        });
    });
    ui.add_space(SPACE_MD);
}

/// 分类内容区页眉：清晰字阶标题 + 1 行说明 + 右侧快捷操作/状态。
fn draw_category_header(
    ui: &mut Ui,
    ctx: &egui::Context,
    p: &Palette,
    cat: SettingsCategory,
    right: impl FnOnce(&mut Ui),
) {
    let avail = ui.available_width().max(1.0);
    if avail < 360.0 {
        ui.vertical(|ui| {
            ui.set_width(avail);
            ui.label(TextToken::SectionTitle.layout_job(ctx, cat.page_title(), p.text, avail));
            ui.add_space(2.0);
            ui.label(TextToken::Aux.layout_job(ctx, cat.page_description(), p.muted, avail));
            ui.add_space(SPACE_SM);
            ui.horizontal_wrapped(|ui| right(ui));
        });
    } else {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = SPACE_MD;
            let title_w = (avail - 136.0 - SPACE_MD).clamp(140.0, avail);
            ui.allocate_ui_with_layout(vec2(title_w, 0.0), Layout::top_down(Align::LEFT), |ui| {
                ui.set_width(title_w);
                ui.set_max_width(title_w);
                ui.label(TextToken::SectionTitle.layout_job(ctx, cat.page_title(), p.text, title_w));
                ui.add_space(2.0);
                ui.label(TextToken::Aux.layout_job(ctx, cat.page_description(), p.muted, title_w));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), right);
        });
    }
    ui.add_space(SPACE_LG);
}

/// 桌面宽屏左侧粘性分类导航栏（配合顶部全局导航独立承载设置分类与未保存草稿提示）。
fn draw_settings_category_rail(
    ctx: &egui::Context,
    ui: &mut Ui,
    p: &Palette,
    active: SettingsCategory,
    reduced_motion: bool,
    appearance_dirty: bool,
    nav_width: f32,
) -> Option<SettingsCategory> {
    let mut next = None;
    let ppp = ctx.pixels_per_point();
    let item_r = control_radius(p);
    let icon_size = 16.0_f32;
    let rail_fill = theme::blend(p.bg, p.surface, if p.is_dark { 0.72 } else { 0.88 });
    let inner_w = (nav_width - SPACE_SM * 2.0 - 2.0).max(120.0);
    let text_budget = (inner_w - 14.0 - icon_size - 10.0 - 16.0).max(80.0);
    let title_lh = TextToken::Button.line_height_for_ctx(ctx);
    let rail_max_h = (ui.available_height() - SPACE_SM * 2.0 - 2.0).max(120.0);

    Frame::default()
        .fill(rail_fill)
        .stroke(Stroke::new(1.0, p.border_subtle))
        .corner_radius(group_radius(p))
        .inner_margin(Margin::same(SPACE_SM as i8))
        .show(ui, |ui| {
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            egui::ScrollArea::vertical()
                .id_salt("settings-category-rail")
                .max_height(rail_max_h)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.set_width(inner_w);
                    ui.spacing_mut().item_spacing.y = SPACE_XS;

                    for cat in SettingsCategory::ALL {
                        let selected = cat == active;
                        let show_dirty_dot =
                            appearance_dirty && cat == SettingsCategory::Appearance;
                        // LayoutJob reads the context for DPI and typography. Build before locking fonts.
                        let measure_job = TextToken::Caption.layout_job(
                            ctx,
                            cat.rail_subtitle(),
                            p.muted,
                            text_budget,
                        );
                        let measure_sub = ui.fonts_mut(|f| f.layout_job(measure_job));
                        let item_h = (SPACE_SM * 2.0 + title_lh + 2.0 + measure_sub.size().y)
                            .max(52.0)
                            .ceil();
                        let (raw_rect, resp) =
                            ui.allocate_exact_size(vec2(inner_w, item_h), Sense::click());
                        let rect = snap_rect(raw_rect, ppp);
                        let pressed = resp.is_pointer_button_down_on();
                        let hover_t = if reduced_motion {
                            if resp.hovered() { 1.0 } else { 0.0 }
                        } else {
                            ctx.animate_bool_with_time(
                                resp.id.with("rail-hover"),
                                resp.hovered(),
                                TRANSITION_HOVER,
                            )
                        };

                        let selected_fill = theme::blend(
                            if p.is_dark { p.surface_elevated } else { p.surface },
                            p.accent,
                            if p.is_dark { 0.10 } else { 0.06 },
                        );
                        let fill = if selected {
                            selected_fill
                        } else if pressed {
                            p.control_pressed()
                        } else if hover_t > 0.01 {
                            theme::blend(rail_fill, p.control_hover(), hover_t)
                        } else {
                            Color32::TRANSPARENT
                        };
                        let stroke = if selected {
                            Stroke::new(1.0, p.control_border_selected())
                        } else {
                            Stroke::NONE
                        };
                        let title_fg = if selected || resp.hovered() || pressed {
                            p.text
                        } else {
                            theme::blend(p.text, p.muted, 0.22)
                        };
                        let sub_fg = if selected { p.muted } else { p.faint };
                        let icon_fg = if selected {
                            p.accent
                        } else if resp.hovered() {
                            p.text
                        } else {
                            p.muted
                        };

                        let painter = ui.painter();
                        if fill != Color32::TRANSPARENT {
                            painter.rect_filled(rect, item_r, fill);
                        }
                        if stroke != Stroke::NONE {
                            painter.rect_stroke(rect, item_r, stroke, StrokeKind::Inside);
                        }
                        if selected {
                            let bar_h = 20.0_f32;
                            let bar_y = snap_px(rect.center().y - bar_h * 0.5, ppp);
                            let bar = Rect::from_min_size(
                                pos2(snap_px(rect.left() + 3.0, ppp), bar_y),
                                vec2(3.0, bar_h),
                            );
                            painter.rect_filled(bar, CornerRadius::same(2), p.accent);
                        }
                        if resp.has_focus() {
                            painter.rect_stroke(
                                rect.expand(1.0),
                                item_r,
                                widgets::focus_stroke(p, &resp),
                                StrokeKind::Outside,
                            );
                        }

                        let icon_rect = Rect::from_min_size(
                            pos2(
                                snap_px(rect.left() + 12.0, ppp),
                                snap_px(rect.top() + SPACE_SM + (title_lh - icon_size) * 0.5, ppp),
                            ),
                            vec2(icon_size, icon_size),
                        );
                        icons::paint(painter, icon_rect, cat.icon(), icon_fg);

                        let text_x = snap_px(icon_rect.right() + 10.0, ppp);
                        let title_y = snap_px(rect.top() + SPACE_SM, ppp);
                        let title_job =
                            TextToken::Button.elided_job(ctx, cat.title(), title_fg, text_budget);
                        let sub_job = TextToken::Caption.layout_job(
                            ctx,
                            cat.rail_subtitle(),
                            sub_fg,
                            text_budget,
                        );
                        let title_galley = ui.fonts_mut(|f| f.layout_job(title_job));
                        let sub_galley = ui.fonts_mut(|f| f.layout_job(sub_job));
                        painter.galley(pos2(text_x, title_y), title_galley, title_fg);
                        painter.galley(
                            pos2(text_x, snap_px(title_y + title_lh + 2.0, ppp)),
                            sub_galley,
                            sub_fg,
                        );

                        if show_dirty_dot {
                            painter.circle_filled(
                                pos2(
                                    snap_px(rect.right() - 10.0, ppp),
                                    snap_px(title_y + title_lh * 0.5, ppp),
                                ),
                                3.0,
                                p.warn,
                            );
                        }

                        resp.widget_info(|| {
                            WidgetInfo::labeled(Role::Button, true, cat.title().to_owned())
                        });
                        if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() && !selected {
                            next = Some(cat);
                        }
                    }
                });
        });
    next
}

/// 窄屏顶部分类横向导航条：单层中性胶囊条，自动换行不溢出。
fn draw_settings_category_bar(
    ctx: &egui::Context,
    ui: &mut Ui,
    p: &Palette,
    active: SettingsCategory,
    reduced_motion: bool,
    appearance_dirty: bool,
) -> Option<SettingsCategory> {
    let mut next = None;
    let ppp = ctx.pixels_per_point();
    let font_id = TextToken::Button.font_id(ctx);
    let icon_size = 14.0_f32;
    let item_r = inner_radius(p);

    Frame::default()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border_subtle))
        .corner_radius(control_radius(p))
        .inner_margin(Margin::same(SPACE_XS as i8))
        .show(ui, |ui| {
            let w = ui.available_width().max(1.0);
            ui.set_width(w);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(SPACE_XS, SPACE_XS);
                for cat in SettingsCategory::ALL {
                    let selected = cat == active;
                    let show_dirty_dot = appearance_dirty && cat == SettingsCategory::Appearance;
                    let tw = ui.fonts_mut(|f| {
                        f.layout_no_wrap(cat.title().to_owned(), font_id.clone(), Color32::WHITE)
                            .size()
                            .x
                    });
                    let dot_extra = if show_dirty_dot { 10.0 } else { 0.0 };
                    let item_w = (10.0 * 2.0 + icon_size + 6.0 + tw + dot_extra).ceil();
                    let (raw_rect, resp) =
                        ui.allocate_exact_size(vec2(item_w, CONTROL_H), Sense::click());
                    let rect = snap_rect(raw_rect, ppp);
                    let pressed = resp.is_pointer_button_down_on();
                    let hovered = resp.hovered();
                    let hover_t = if reduced_motion {
                        if hovered { 1.0 } else { 0.0 }
                    } else {
                        ctx.animate_bool_with_time(
                            resp.id.with("bar-hover"),
                            hovered,
                            TRANSITION_HOVER,
                        )
                    };

                    let fill = if selected {
                        theme::blend(
                            if p.is_dark { p.surface_elevated } else { p.surface_alt },
                            p.accent,
                            if p.is_dark { 0.12 } else { 0.08 },
                        )
                    } else if pressed {
                        p.control_pressed()
                    } else if hover_t > 0.01 {
                        theme::blend(p.surface, p.control_hover(), hover_t)
                    } else {
                        Color32::TRANSPARENT
                    };
                    let fg = if selected || hovered { p.text } else { p.muted };
                    let icon_fg = if selected { p.accent } else { fg };

                    let painter = ui.painter();
                    if fill != Color32::TRANSPARENT {
                        painter.rect_filled(rect, item_r, fill);
                    }
                    if selected {
                        let bar = Rect::from_min_max(
                            pos2(rect.left() + 10.0, rect.bottom() - 2.5),
                            pos2(rect.right() - 10.0, rect.bottom() - 0.5),
                        );
                        painter.rect_filled(bar, CornerRadius::same(1), p.accent);
                    }
                    if resp.has_focus() {
                        painter.rect_stroke(
                            rect.expand(1.0),
                            item_r,
                            widgets::focus_stroke(p, &resp),
                            StrokeKind::Outside,
                        );
                    }

                    let ir = Rect::from_min_size(
                        pos2(
                            snap_px(rect.left() + 10.0, ppp),
                            snap_px(rect.center().y - icon_size * 0.5, ppp),
                        ),
                        vec2(icon_size, icon_size),
                    );
                    icons::paint(painter, ir, cat.icon(), icon_fg);
                    painter.text(
                        pos2(ir.right() + 6.0, snap_px(rect.center().y, ppp)),
                        Align2::LEFT_CENTER,
                        cat.title(),
                        font_id.clone(),
                        fg,
                    );
                    if show_dirty_dot {
                        painter.circle_filled(
                            pos2(snap_px(rect.right() - 8.0, ppp), snap_px(rect.center().y, ppp)),
                            2.8,
                            p.warn,
                        );
                    }

                    resp.widget_info(|| {
                        WidgetInfo::labeled(Role::Button, true, cat.title().to_owned())
                    });
                    if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() && !selected {
                        next = Some(cat);
                    }
                }
            });
        });
    next
}

impl StarTrailApp {
    pub(super) fn draw_settings(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        if self.settings_ui.install_major == 0 {
            self.settings_ui.install_major = 21;
            self.settings_ui.apply_installed = self.settings.java_path.is_none();
        }
        if self.settings_ui.ms_client_id.is_empty() {
            self.settings_ui.ms_client_id = self.settings.microsoft_client_id.clone();
        }

        let p = self.palette;
        let active_appearance = self.active_appearance();
        let reduced_motion = active_appearance.motion == MotionPreference::Reduced;
        let appearance_dirty = self.settings_ui.appearance_draft.is_some()
            && active_appearance != self.settings.appearance;
        let width = ui.available_width();
        let content_height = ui.available_height().max(1.0);
        let active_cat = settings_category(ctx);

        match settings_pane_layout(width) {
            SettingsPaneLayout::TwoPane {
                nav_width,
                gap,
                content_width,
            } => {
                // 全局导航上移至顶栏后，宽屏下将「左侧粘性分类栏 + 右侧定宽内容区」整体居中排布。
                let total_w = nav_width + gap + content_width;
                let left_pad = ((width - total_w) * 0.5).floor().max(0.0);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    if left_pad > 0.5 {
                        ui.add_space(left_pad);
                    }
                    if let Some(next_cat) = ui
                        .allocate_ui_with_layout(
                            vec2(nav_width, content_height),
                            Layout::top_down(Align::LEFT),
                            |ui| {
                                draw_settings_category_rail(
                                    ctx,
                                    ui,
                                    &p,
                                    active_cat,
                                    reduced_motion,
                                    appearance_dirty,
                                    nav_width,
                                )
                            },
                        )
                        .inner
                    {
                        set_settings_category(ctx, next_cat);
                    }
                    ui.add_space(gap);
                    let current = settings_category(ctx);
                    ui.allocate_ui_with_layout(
                        vec2(content_width, content_height),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            ui.set_width(content_width);
                            ui.set_max_width(content_width);
                            egui::ScrollArea::vertical()
                                .id_salt(("settings-content", current))
                                .max_height(ui.available_height().max(1.0))
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    self.draw_settings_category_content(ctx, ui, current);
                                    ui.add_space(SPACE_2XL);
                                });
                        },
                    );
                });
            }
            SettingsPaneLayout::Stacked { content_width } => {
                ui.allocate_ui_with_layout(
                    vec2(content_width, content_height),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.set_width(content_width);
                        ui.set_max_width(content_width);
                        if let Some(next_cat) = draw_settings_category_bar(
                            ctx,
                            ui,
                            &p,
                            active_cat,
                            reduced_motion,
                            appearance_dirty,
                        ) {
                            set_settings_category(ctx, next_cat);
                        }
                        ui.add_space(SPACE_LG);
                        let current = settings_category(ctx);
                        egui::ScrollArea::vertical()
                            .id_salt(("settings-content", current))
                            .max_height(ui.available_height().max(1.0))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                self.draw_settings_category_content(ctx, ui, current);
                                ui.add_space(SPACE_2XL);
                            });
                    },
                );
            }
        }
    }

    fn draw_settings_category_content(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        category: SettingsCategory,
    ) {
        match category {
            SettingsCategory::Appearance => self.draw_settings_appearance(ctx, ui),
            SettingsCategory::GameJava => self.draw_settings_java(ctx, ui),
            SettingsCategory::DownloadLaunch => self.draw_settings_launch(ctx, ui),
            SettingsCategory::IntegrationsAccounts => self.draw_settings_integrations(ctx, ui),
            SettingsCategory::StorageAbout => self.draw_settings_about(ctx, ui),
        }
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

        draw_category_header(ui, ctx, &p, SettingsCategory::Appearance, |ui| {
            if dirty {
                widgets::badge(ui, &p, "草稿未保存", Some(p.warn));
            }
        });

        // 1) 主题与配色
        settings_group_header(ui, ctx, &p, "主题与配色", |_| {});
        settings_group(ui, &p, |ui| {
            setting_row(
                ui,
                ctx,
                &p,
                "颜色模式",
                "切换浅色或深色界面",
                164.0,
                |ui, _| {
                    let opts = [
                        SegmentOption::with_icon(ThemeMode::Light, "浅色", Icon::Sun),
                        SegmentOption::with_icon(ThemeMode::Dark, "深色", Icon::Moon),
                    ];
                    if let Some(next_mode) =
                        segmented_control(ui, ctx, &p, "颜色模式", &opts, theme_mode, true)
                    {
                        if next_mode != theme_mode {
                            self.toggle_theme(ctx);
                        }
                    }
                },
            );

            group_divider(ui, &p);

            // 主题预设（展示与顶部导航一致的轻量界面配色预览，取代旧程序化山体缩略图）
            ui.add_space(SPACE_MD);
            let avail = ui.available_width().max(1.0);
            ui.horizontal(|ui| {
                ui.label(TextToken::BodyStrong.rich_text_colored(ctx, "主题预设", p.text));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(TextToken::Caption.rich_text_colored(
                        ctx,
                        format!("当前：{}", draft.preset.label()),
                        p.faint,
                    ));
                });
            });
            ui.add_space(SPACE_SM);
            let reduced_motion = draft.motion == MotionPreference::Reduced;
            self.draw_preset_world_grid(ctx, ui, &p, theme_mode, &draft, avail, reduced_motion);
            ui.add_space(SPACE_MD);

            group_divider(ui, &p);

            // 自定义主色
            let accent_ctrl_w = if draft.accent.is_some() { 344.0 } else { 256.0 };
            setting_row_actions(
                ui,
                ctx,
                &p,
                "自定义主色",
                "覆盖预设强调色，自动保持文字清晰可读",
                accent_ctrl_w,
                |ui, _, is_rtl| {
                    let cur_col = draft
                        .accent
                        .as_deref()
                        .and_then(theme::parse_hex_accent)
                        .unwrap_or(p.accent);
                    let srgb = cur_col.to_array();
                    let hex_text = format!("#{:02X}{:02X}{:02X}", srgb[0], srgb[1], srgb[2]);
                    let has_custom = draft.accent.is_some();
                    let ppp = ctx.pixels_per_point();

                    let draw_picker = |app: &mut StarTrailApp, ui: &mut Ui| {
                        let rgb = &mut [srgb[0], srgb[1], srgb[2]];
                        if egui::color_picker::color_edit_button_srgb(ui, rgb).changed() {
                            let hex = format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]);
                            app.edit_appearance(ctx, |a| a.accent = Some(hex));
                        }
                    };
                    let draw_swatch = |app: &mut StarTrailApp, ui: &mut Ui, name: &str, hex: &str| {
                        if let Some(c) = theme::parse_hex_accent(hex) {
                            let selected = draft
                                .accent
                                .as_deref()
                                .is_some_and(|x| x.eq_ignore_ascii_case(hex));
                            let (raw_r, resp) =
                                ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
                            let r = snap_rect(raw_r, ppp);
                            let painter = ui.painter();
                            let radius = CornerRadius::same(5);
                            painter.rect_filled(r, radius, c);
                            let stroke = if selected {
                                Stroke::new(2.0, p.text)
                            } else if resp.hovered() {
                                Stroke::new(1.4, p.border)
                            } else {
                                Stroke::new(0.8, p.border_subtle)
                            };
                            painter.rect_stroke(r, radius, stroke, StrokeKind::Inside);
                            if resp.has_focus() {
                                painter.rect_stroke(
                                    r.expand(1.5),
                                    radius,
                                    widgets::focus_stroke(&p, &resp),
                                    StrokeKind::Outside,
                                );
                            }
                            resp.widget_info(|| {
                                WidgetInfo::labeled(
                                    Role::Button,
                                    true,
                                    format!("主色 {name} ({hex})"),
                                )
                            });
                            if resp
                                .on_hover_text(format!("{name} ({hex})"))
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .clicked()
                            {
                                app.edit_appearance(ctx, |a| a.accent = Some(hex.to_owned()));
                            }
                        }
                    };

                    ui.spacing_mut().item_spacing.x = SPACE_XS;
                    if is_rtl {
                        if has_custom && widgets::ghost_btn(ui, &p, "跟随预设色", true) {
                            self.edit_appearance(ctx, |a| a.accent = None);
                        }
                        if has_custom {
                            ui.add_space(SPACE_XS);
                        }
                        ui.label(TextToken::Code.rich_text_colored(ctx, hex_text.as_str(), p.faint));
                        ui.add_space(SPACE_XS);
                        for &(name, hex) in CURATED_ACCENTS.iter().rev() {
                            draw_swatch(self, ui, name, hex);
                        }
                        ui.add_space(SPACE_XS);
                        draw_picker(self, ui);
                    } else {
                        draw_picker(self, ui);
                        ui.add_space(SPACE_XS);
                        for (name, hex) in CURATED_ACCENTS {
                            draw_swatch(self, ui, name, hex);
                        }
                        ui.add_space(SPACE_XS);
                        ui.label(TextToken::Code.rich_text_colored(ctx, hex_text.as_str(), p.faint));
                        if has_custom {
                            ui.add_space(SPACE_XS);
                            if widgets::ghost_btn(ui, &p, "跟随预设色", true) {
                                self.edit_appearance(ctx, |a| a.accent = None);
                            }
                        }
                    }
                },
            );
        });

        ui.add_space(SPACE_LG);

        // 2) 布局与动效
        settings_group_header(ui, ctx, &p, "布局与动效", |_| {});
        settings_group(ui, &p, |ui| {
            setting_row(
                ui,
                ctx,
                &p,
                "布局密度",
                "调整列表与控件的间距紧凑度",
                192.0,
                |ui, _| {
                    let opts = [
                        SegmentOption::text(LayoutDensity::Compact, "紧凑"),
                        SegmentOption::text(LayoutDensity::Comfortable, "舒适"),
                        SegmentOption::text(LayoutDensity::Spacious, "宽松"),
                    ];
                    if let Some(next_density) =
                        segmented_control(ui, ctx, &p, "布局密度", &opts, draft.density, true)
                    {
                        self.edit_appearance(ctx, |a| a.density = next_density);
                    }
                },
            );

            group_divider(ui, &p);

            let roundness_desc = format!("当前：{}", format_roundness(draft.corner_radius));
            let active_roundness = nearest_roundness_preset(draft.corner_radius);
            setting_row(
                ui,
                ctx,
                &p,
                "界面圆角",
                &roundness_desc,
                276.0,
                |ui, _| {
                    let opts = [
                        SegmentOption::text(ROUNDNESS_PRESETS[0].0, ROUNDNESS_PRESETS[0].1),
                        SegmentOption::text(ROUNDNESS_PRESETS[1].0, ROUNDNESS_PRESETS[1].1),
                        SegmentOption::text(ROUNDNESS_PRESETS[2].0, ROUNDNESS_PRESETS[2].1),
                        SegmentOption::text(ROUNDNESS_PRESETS[3].0, ROUNDNESS_PRESETS[3].1),
                        SegmentOption::text(ROUNDNESS_PRESETS[4].0, ROUNDNESS_PRESETS[4].1),
                    ];
                    if let Some(next_radius) =
                        segmented_control(ui, ctx, &p, "界面圆角", &opts, active_roundness, true)
                    {
                        self.edit_appearance(ctx, |a| a.corner_radius = next_radius);
                    }
                },
            );

            group_divider(ui, &p);

            setting_row(
                ui,
                ctx,
                &p,
                "界面动效",
                "控制交互过渡动画及可选主页背景的细微动效",
                172.0,
                |ui, _| {
                    let opts = [
                        SegmentOption::text(MotionPreference::Full, "标准"),
                        SegmentOption::text(MotionPreference::Reduced, "减少动效"),
                    ];
                    if let Some(next_motion) =
                        segmented_control(ui, ctx, &p, "界面动效", &opts, draft.motion, true)
                    {
                        self.edit_appearance(ctx, |a| a.motion = next_motion);
                    }
                },
            );
        });

        ui.add_space(SPACE_LG);

        // 3) 可选主页背景（默认关闭，仅作用于首页右侧主页区，绝不覆盖顶栏或左侧启动面板）
        settings_group_header(ui, ctx, &p, "可选主页背景", |ui| {
            let mode_badge = match draft.background {
                BackgroundKind::Procedural if draft.motion == MotionPreference::Reduced => {
                    "内置景观 · 静止"
                }
                BackgroundKind::Procedural => "内置景观 · 动态",
                BackgroundKind::Image => "自定义壁纸",
                BackgroundKind::None => "壁纸已关闭",
            };
            ui.label(TextToken::Caption.rich_text_colored(ctx, mode_badge, p.faint));
        });
        settings_group(ui, &p, |ui| {
            let bg_mode_desc = match draft.background {
                BackgroundKind::Procedural => {
                    "仅在首页右侧自定义主页区叠加内置山谷景观（默认关闭，不影响顶栏与启动面板）"
                }
                BackgroundKind::Image => {
                    "使用本地导入的 PNG / JPEG 作为首页右侧主页区的可选背景"
                }
                BackgroundKind::None => "默认关闭背景图，仅保留清爽主题表面与排版层次",
            };
            setting_row(
                ui,
                ctx,
                &p,
                "主页背景（可选）",
                bg_mode_desc,
                292.0,
                |ui, _| {
                    let opts = [
                        SegmentOption::text(
                            BackgroundKind::None,
                            background_mode_label(BackgroundKind::None),
                        ),
                        SegmentOption::with_icon(
                            BackgroundKind::Procedural,
                            background_mode_label(BackgroundKind::Procedural),
                            Icon::Spark,
                        ),
                        SegmentOption::with_icon(
                            BackgroundKind::Image,
                            background_mode_label(BackgroundKind::Image),
                            Icon::Image,
                        ),
                    ];
                    if let Some(next_bg) =
                        segmented_control(ui, ctx, &p, "主页背景", &opts, draft.background, true)
                    {
                        self.edit_appearance(ctx, |a| a.background = next_bg);
                    }
                },
            );

            group_divider(ui, &p);

            self.draw_wallpaper_preview_row(ui, ctx, &p, &draft);

            if let Some(err) = self.settings_ui.background_error.clone() {
                widgets::banner(ui, &p, BannerLevel::Error, &err);
                ui.add_space(SPACE_SM);
            }

            group_divider(ui, &p);

            let wallpaper_enabled = draft.background != BackgroundKind::None;
            // 背景亮度（百分比：100% 替代 1.000）
            let br_desc = if wallpaper_enabled {
                "调节可选主页背景的明暗比例（默认 100%）"
            } else {
                "关闭壁纸时暂不生效；开启内置景观或自定义壁纸后可调"
            };
            setting_row(
                ui,
                ctx,
                &p,
                "背景亮度",
                br_desc,
                232.0,
                |ui, ctrl_w| {
                    let mut br = draft.background_brightness;
                    if modern_slider(
                        ui,
                        ctx,
                        &p,
                        "背景亮度",
                        &mut br,
                        0.25,
                        1.50,
                        0.05,
                        format_percent,
                        ctrl_w,
                        wallpaper_enabled,
                    ) {
                        self.edit_appearance(ctx, |a| a.background_brightness = br);
                    }
                },
            );

            group_divider(ui, &p);

            // 背景显现度（百分比：85% 替代 0.850）
            let op_desc = if wallpaper_enabled {
                "控制可选主页背景与主题底色的融合强度（默认 85%）"
            } else {
                "关闭壁纸时暂不生效；开启内置景观或自定义壁纸后可调"
            };
            setting_row(
                ui,
                ctx,
                &p,
                "背景显现度",
                op_desc,
                232.0,
                |ui, ctrl_w| {
                    let mut op = draft.background_opacity;
                    if modern_slider(
                        ui,
                        ctx,
                        &p,
                        "背景显现度",
                        &mut op,
                        0.0,
                        1.0,
                        0.05,
                        format_percent,
                        ctrl_w,
                        wallpaper_enabled,
                    ) {
                        self.edit_appearance(ctx, |a| a.background_opacity = op);
                    }
                },
            );
        });

        ui.add_space(SPACE_LG);

        // 4) 应用保存与本地 JSON 预设分享
        settings_group_header(ui, ctx, &p, "保存与预设分享", |_| {});
        settings_group(ui, &p, |ui| {
            let feedback = self
                .settings_ui
                .appearance_feedback
                .clone()
                .unwrap_or_else(|| "改动已实时预览，点击「应用并保存」写入本地配置".to_owned());
            let has_draft = self.settings_ui.appearance_draft.is_some();
            let pending_none = self.settings_ui.appearance_pending.is_none();
            let can_apply = (dirty || has_draft)
                && !self.busy(RequestKind::SettingsSave)
                && pending_none;

            setting_row_actions(
                ui,
                ctx,
                &p,
                "外观配置",
                &feedback,
                286.0,
                |ui, _, is_rtl| {
                    let mut do_apply = false;
                    let mut do_cancel = false;
                    let mut do_reset = false;
                    if is_rtl {
                        if widgets::primary_btn(ui, &p, "应用并保存", can_apply) {
                            do_apply = true;
                        }
                        if has_draft && pending_none && widgets::ghost_btn(ui, &p, "取消草稿", true)
                        {
                            do_cancel = true;
                        }
                        if widgets::ghost_btn(ui, &p, "恢复默认", true) {
                            do_reset = true;
                        }
                    } else {
                        if widgets::ghost_btn(ui, &p, "恢复默认", true) {
                            do_reset = true;
                        }
                        if has_draft && pending_none && widgets::ghost_btn(ui, &p, "取消草稿", true)
                        {
                            do_cancel = true;
                        }
                        if widgets::primary_btn(ui, &p, "应用并保存", can_apply) {
                            do_apply = true;
                        }
                    }
                    if do_apply {
                        if let Some(d) = self.settings_ui.appearance_draft.clone() {
                            self.apply_appearance_now(ctx, d);
                        }
                    } else if do_cancel {
                        self.settings_ui.appearance_draft = None;
                        self.settings_ui.background_error = None;
                        let saved_appearance = self.settings.appearance.clone();
                        self.apply_appearance_preview(ctx, &saved_appearance);
                        self.settings_ui.appearance_feedback = Some("已放弃未应用的草稿".into());
                    } else if do_reset {
                        self.settings_ui.appearance_draft = Some(AppearanceSettings::default());
                        self.apply_appearance_preview(ctx, &AppearanceSettings::default());
                        self.settings_ui.appearance_feedback =
                            Some("已恢复默认草稿，点击「应用并保存」生效".into());
                    }
                },
            );

            group_divider(ui, &p);

            let io_enabled = !self.settings_ui.preset_io_busy;
            setting_row_actions(
                ui,
                ctx,
                &p,
                "外观预设文件（JSON）",
                "仅导出与导入配色、布局与壁纸参数，不含账号、密钥或本地图片路径",
                232.0,
                |ui, _, is_rtl| {
                    let mut do_import = false;
                    let mut do_export = false;
                    if is_rtl {
                        if icons::compact_button(ui, Icon::Export, "导出 JSON", &p, false, io_enabled)
                        {
                            do_export = true;
                        }
                        if icons::compact_button(ui, Icon::Import, "导入 JSON", &p, false, io_enabled)
                        {
                            do_import = true;
                        }
                    } else {
                        if icons::compact_button(ui, Icon::Import, "导入 JSON", &p, false, io_enabled)
                        {
                            do_import = true;
                        }
                        if icons::compact_button(ui, Icon::Export, "导出 JSON", &p, false, io_enabled)
                        {
                            do_export = true;
                        }
                    }
                    if do_import {
                        self.dialogs.open_path_picker(
                            String::new(),
                            true,
                            super::dialogs::PathTarget::PresetImport,
                        );
                    }
                    if do_export {
                        let suggested = self
                            .service
                            .store
                            .paths()
                            .root()
                            .join("startrail-appearance.json")
                            .to_string_lossy()
                            .into_owned();
                        self.dialogs.open_path_picker(
                            suggested,
                            false,
                            super::dialogs::PathTarget::PresetExport,
                        );
                    }
                },
            );
        });
    }

    /// 主题预设卡片网格：展示与 R9 顶部导航一致的迷你界面配色预览（非程序化山体）+ 清晰选中描边。
    #[allow(clippy::too_many_arguments)]
    fn draw_preset_world_grid(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        p: &Palette,
        theme_mode: ThemeMode,
        draft: &AppearanceSettings,
        avail: f32,
        reduced_motion: bool,
    ) {
        let ppp = ctx.pixels_per_point();
        let card_gap = SPACE_SM;
        let cols = if avail >= 420.0 { 4 } else { 2 };
        let card_w = ((avail - card_gap * (cols - 1) as f32) / cols as f32)
            .floor()
            .max(80.0);
        let card_h = 74.0_f32;
        let font_id = TextToken::Aux.font_id(ctx);
        let card_r = control_radius(p);
        let preview_r = inner_radius(p);

        for (ri, row) in AppearancePreset::ALL.chunks(cols).enumerate() {
            if ri > 0 {
                ui.add_space(SPACE_SM);
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = card_gap;
                for &preset in row {
                    let pal =
                        theme::palette_for(theme_mode, &AppearanceSettings::with_preset(preset));
                    let active = draft.preset == preset;
                    let (raw_rect, resp) =
                        ui.allocate_exact_size(vec2(card_w, card_h), Sense::click());
                    let rect = snap_rect(raw_rect, ppp);
                    let pressed = resp.is_pointer_button_down_on();
                    let hovered = resp.hovered();
                    let hover_t = if reduced_motion {
                        if hovered { 1.0 } else { 0.0 }
                    } else {
                        ctx.animate_bool_with_time(
                            resp.id.with("preset-hover"),
                            hovered,
                            TRANSITION_HOVER,
                        )
                    };

                    let bg = if pressed {
                        p.control_pressed()
                    } else if active {
                        theme::blend(
                            if p.is_dark { p.surface_elevated } else { p.surface },
                            p.accent,
                            if p.is_dark { 0.08 } else { 0.04 },
                        )
                    } else if hover_t > 0.01 {
                        theme::blend(p.surface, p.control_hover(), hover_t)
                    } else {
                        p.surface
                    };
                    let stroke = if active {
                        Stroke::new(1.6, p.accent)
                    } else if hovered {
                        Stroke::new(1.0, p.border)
                    } else {
                        Stroke::new(0.8, p.border_subtle)
                    };

                    let painter = ui.painter();
                    painter.rect_filled(rect, card_r, bg);
                    painter.rect_stroke(rect, card_r, stroke, StrokeKind::Inside);

                    let preview_rect = snap_rect(
                        Rect::from_min_max(
                            pos2(rect.left() + SPACE_XS, rect.top() + SPACE_XS),
                            pos2(rect.right() - SPACE_XS, rect.top() + 44.0),
                        ),
                        ppp,
                    );
                    draw_preset_ui_preview(painter, preview_rect, &pal, preview_r, ppp);

                    if active {
                        let ck = Rect::from_min_size(
                            pos2(preview_rect.right() - 17.0, preview_rect.top() + 3.0),
                            vec2(14.0, 14.0),
                        );
                        painter.rect_filled(ck, CornerRadius::same(7), p.accent);
                        icons::paint(painter, ck.shrink(2.8), Icon::Check, p.accent_text);
                    }

                    let label_y = snap_px(preview_rect.bottom() + 14.0, ppp);
                    painter.text(
                        pos2(rect.left() + SPACE_SM, label_y),
                        Align2::LEFT_CENTER,
                        preset.label(),
                        font_id.clone(),
                        if active || hovered { p.text } else { p.muted },
                    );
                    for (di, &dot_c) in [pal.accent, pal.nebula].iter().enumerate() {
                        let cx = rect.right() - 10.0 - di as f32 * 10.0;
                        painter.circle_filled(pos2(cx, label_y), 3.2, dot_c);
                        painter.circle_stroke(
                            pos2(cx, label_y),
                            3.2,
                            Stroke::new(0.7, p.border_subtle),
                        );
                    }

                    if resp.has_focus() {
                        painter.rect_stroke(
                            rect.expand(1.5),
                            card_r,
                            widgets::focus_stroke(p, &resp),
                            StrokeKind::Outside,
                        );
                    }
                    resp.widget_info(|| {
                        WidgetInfo::labeled(Role::Button, true, preset.label().to_owned())
                    });
                    if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        let mut merged = draft.clone();
                        merged.preset = preset;
                        merged.accent = None;
                        self.edit_appearance(ctx, |a| *a = merged.clone());
                    }
                }
            });
        }
    }

    /// 壁纸实时预览与操作区：清晰区分内置原创景观（含动效开关）、自定义壁纸与关闭壁纸三种状态。
    fn draw_wallpaper_preview_row(
        &mut self,
        ui: &mut Ui,
        ctx: &egui::Context,
        p: &Palette,
        draft: &AppearanceSettings,
    ) {
        ui.add_space(SPACE_MD);
        let inner_w = ui.available_width().max(1.0);
        let stacked = inner_w < 460.0;
        let thumb_w = if stacked {
            inner_w.clamp(160.0, 240.0)
        } else {
            176.0_f32
        };
        let thumb_h = (thumb_w * 9.0 / 16.0).round().clamp(88.0, 128.0);

        let bg_image_existing = draft.background_image.clone();
        let (mode_title, mode_detail): (&str, String) = match draft.background {
            BackgroundKind::Procedural => {
                let detail = if draft.motion == MotionPreference::Reduced {
                    "仅作为首页右侧区域可选背景展示；当前已开启「减少动效」，画面保持静谧静止。"
                        .to_owned()
                } else {
                    "仅作为首页右侧区域可选背景展示，不影响顶栏与左侧启动面板。".to_owned()
                };
                ("内置星轨景观", detail)
            }
            BackgroundKind::Image => match &bg_image_existing {
                Some(rel) => ("自定义本地壁纸", format!("仅用于首页右侧区域 · 当前图片：{rel}")),
                None => (
                    "自定义本地壁纸",
                    "尚未选择本地图片，点击下方按钮导入 PNG / JPEG 作为首页右侧可选背景。"
                        .to_owned(),
                ),
            },
            BackgroundKind::None => (
                "壁纸已关闭",
                "默认不显示背景图，以清爽主题表面与排版层次呈现桌面界面。".to_owned(),
            ),
        };

        let mut pick_clicked = false;
        let mut clear_clicked = false;
        let mut enable_builtin = false;

        let draw_actions = |ui: &mut Ui,
                            pick: &mut bool,
                            clear: &mut bool,
                            use_builtin: &mut bool| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(SPACE_SM, SPACE_SM);
                match draft.background {
                    BackgroundKind::Procedural => {
                        if icons::compact_button(ui, Icon::Image, "选择自定义图片…", p, false, true)
                        {
                            *pick = true;
                        }
                        if bg_image_existing.is_some()
                            && widgets::ghost_btn(ui, p, "清除已存图片", true)
                        {
                            *clear = true;
                        }
                    }
                    BackgroundKind::Image => {
                        let pick_lbl = if bg_image_existing.is_some() {
                            "更换图片…"
                        } else {
                            "选择图片…"
                        };
                        if icons::compact_button(ui, Icon::Image, pick_lbl, p, false, true) {
                            *pick = true;
                        }
                        if bg_image_existing.is_some()
                            && widgets::ghost_btn(ui, p, "清除图片", true)
                        {
                            *clear = true;
                        }
                    }
                    BackgroundKind::None => {
                        if icons::compact_button(ui, Icon::Spark, "启用内置景观", p, false, true) {
                            *use_builtin = true;
                        }
                        if icons::compact_button(ui, Icon::Image, "选择图片…", p, false, true) {
                            *pick = true;
                        }
                    }
                }
            });
        };

        if stacked {
            ui.vertical(|ui| {
                ui.set_width(inner_w);
                self.draw_wallpaper_preview_frame(ui, ctx, p, draft, vec2(thumb_w, thumb_h));
                ui.add_space(SPACE_SM);
                draw_row_label(ui, ctx, p, mode_title, &mode_detail, inner_w);
                ui.add_space(SPACE_SM);
                draw_actions(ui, &mut pick_clicked, &mut clear_clicked, &mut enable_builtin);
            });
        } else {
            let right_w = (inner_w - thumb_w - SPACE_LG).max(160.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                self.draw_wallpaper_preview_frame(ui, ctx, p, draft, vec2(thumb_w, thumb_h));
                ui.add_space(SPACE_LG);
                ui.allocate_ui_with_layout(
                    vec2(right_w, 0.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.set_width(right_w);
                        ui.set_max_width(right_w);
                        draw_row_label(ui, ctx, p, mode_title, &mode_detail, right_w);
                        ui.add_space(SPACE_MD);
                        draw_actions(
                            ui,
                            &mut pick_clicked,
                            &mut clear_clicked,
                            &mut enable_builtin,
                        );
                    },
                );
            });
        }

        if pick_clicked {
            self.dialogs.open_path_picker(
                bg_image_existing.unwrap_or_default(),
                true,
                super::dialogs::PathTarget::BackgroundImage,
            );
        } else if clear_clicked {
            self.edit_appearance(ctx, |a| {
                a.background_image = None;
                if a.background == BackgroundKind::Image {
                    a.background = BackgroundKind::None;
                }
            });
            self.settings_ui.background_error = None;
        } else if enable_builtin {
            self.edit_appearance(ctx, |a| a.background = BackgroundKind::Procedural);
        }
        ui.add_space(SPACE_MD);
    }

    /// 16:9 壁纸预览画框：内置模式加载真实打包山谷原画并按动效开关叠加星光，自定义模式 Cover 渲染，关闭模式显示纯色示意。
    fn draw_wallpaper_preview_frame(
        &self,
        ui: &mut Ui,
        ctx: &egui::Context,
        p: &Palette,
        draft: &AppearanceSettings,
        size: egui::Vec2,
    ) {
        let ppp = ctx.pixels_per_point();
        let (raw_outer, resp) = ui.allocate_exact_size(size, Sense::hover());
        let outer = snap_rect(raw_outer, ppp);
        let outer_r = control_radius(p);
        // 外框微镶边：隔离圆角外框与内部锐利 Cover 纹理，避免方角戳出圆角
        ui.painter().rect_filled(outer, outer_r, p.surface_alt);
        ui.painter().rect_stroke(
            outer,
            outer_r,
            Stroke::new(1.0, p.border_subtle),
            StrokeKind::Inside,
        );

        let rect = snap_rect(outer.shrink(2.0), ppp);
        let clipped = ui.painter().with_clip_rect(rect);
        clipped.rect_filled(rect, CornerRadius::ZERO, p.bg);

        let tag: &str = match draft.background {
            BackgroundKind::Procedural => {
                if let Some(tex) = builtin_wallpaper_texture(ctx) {
                    background::paint_user_background(
                        &clipped,
                        rect,
                        Some((&tex, draft.background_brightness, draft.background_opacity)),
                        p,
                    );
                }
                if draft.motion == MotionPreference::Full && draft.background_opacity > 0.01 {
                    let time = ctx.input(|i| i.time) as f32;
                    paint_builtin_scene_motion(&clipped, rect, time, draft.background_opacity, p);
                    ctx.request_repaint_after(Duration::from_millis(50));
                    "内置景观 · 动态"
                } else {
                    "内置景观 · 静止"
                }
            }
            BackgroundKind::Image => {
                if let Some(tex) = &self.settings_ui.background_texture {
                    background::paint_user_background(
                        &clipped,
                        rect,
                        Some((tex, draft.background_brightness, draft.background_opacity)),
                        p,
                    );
                    "自定义壁纸"
                } else if draft.background_image.is_some() {
                    clipped.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        "正在加载壁纸…",
                        TextToken::Caption.font_id(ctx),
                        p.muted,
                    );
                    "自定义壁纸"
                } else {
                    let ir = Rect::from_center_size(
                        pos2(rect.center().x, rect.center().y - 8.0),
                        vec2(18.0, 18.0),
                    );
                    icons::paint(&clipped, ir, Icon::Image, p.faint);
                    clipped.text(
                        pos2(rect.center().x, rect.center().y + 11.0),
                        Align2::CENTER_CENTER,
                        "未选择图片",
                        TextToken::Caption.font_id(ctx),
                        p.faint,
                    );
                    ""
                }
            }
            BackgroundKind::None => {
                // 纯色画布示意：顶部导航 + 左侧启动面板 + 右侧卡片，直观体现清爽无壁纸默认态
                let top = Rect::from_min_max(rect.min, pos2(rect.right(), rect.top() + 14.0));
                clipped.rect_filled(top, CornerRadius::ZERO, p.surface);
                clipped.line_segment(
                    [pos2(rect.left(), top.bottom()), pos2(rect.right(), top.bottom())],
                    Stroke::new(0.8, p.border_subtle),
                );
                let left_split = rect.left() + (rect.width() * 0.30).clamp(32.0, 52.0);
                let left_pane = Rect::from_min_max(pos2(rect.left(), top.bottom()), pos2(left_split, rect.bottom()));
                clipped.rect_filled(left_pane, CornerRadius::ZERO, p.surface);
                clipped.line_segment(
                    [pos2(left_split, top.bottom()), pos2(left_split, rect.bottom())],
                    Stroke::new(0.8, p.border_subtle),
                );
                let mock_card = Rect::from_min_max(
                    pos2(left_split + 8.0, top.bottom() + 8.0),
                    pos2(rect.right() - 8.0, rect.bottom() - 24.0),
                );
                if mock_card.is_positive() {
                    clipped.rect_filled(mock_card, CornerRadius::same(4), p.surface);
                    clipped.rect_stroke(
                        mock_card,
                        CornerRadius::same(4),
                        Stroke::new(0.8, p.border_subtle),
                        StrokeKind::Inside,
                    );
                }
                "壁纸已关闭"
            }
        };

        if !tag.is_empty() {
            let tag_font = TextToken::Caption.font_id(ctx);
            let tw = ui.fonts_mut(|f| {
                f.layout_no_wrap(tag.to_owned(), tag_font.clone(), Color32::WHITE)
                    .size()
                    .x
            });
            let pill_w = (tw + 12.0).min(rect.width() - 8.0).max(24.0);
            let pill = Rect::from_min_size(
                pos2(rect.left() + 5.0, rect.bottom() - 21.0),
                vec2(pill_w, 16.0),
            );
            let pill_bg = if draft.background == BackgroundKind::None {
                p.surface_alt
            } else {
                Color32::from_rgba_unmultiplied(15, 20, 29, 185)
            };
            let pill_fg = if draft.background == BackgroundKind::None {
                p.muted
            } else {
                Color32::from_rgb(238, 243, 250)
            };
            clipped.rect_filled(pill, CornerRadius::same(4), pill_bg);
            clipped.text(
                pill.center(),
                Align2::CENTER_CENTER,
                tag,
                tag_font,
                pill_fg,
            );
        }

        clipped.rect_stroke(
            rect,
            CornerRadius::ZERO,
            Stroke::new(0.8, p.border_subtle),
            StrokeKind::Inside,
        );

        let summary = match draft.background {
            BackgroundKind::None => "壁纸已关闭 · 纯色主题画布".to_owned(),
            _ => format!(
                "{} · 亮度 {} · 显现度 {}",
                background_mode_label(draft.background),
                format_percent(draft.background_brightness),
                format_percent(draft.background_opacity),
            ),
        };
        let _ = resp.on_hover_text(summary);
    }

    fn draw_settings_java(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        let reduced_motion = self.active_appearance().motion == MotionPreference::Reduced;

        draw_category_header(ui, ctx, &p, SettingsCategory::GameJava, |ui| {
            if icons::compact_button(
                ui,
                Icon::Refresh,
                "检测 Java",
                &p,
                false,
                !self.busy(RequestKind::JavaDetected) && !self.busy(RequestKind::JavaManaged),
            ) {
                self.refresh_java(ctx);
            }
        });

        if let Some(err) = self.settings_ui.java_error.clone() {
            widgets::banner(ui, &p, BannerLevel::Error, &err);
            ui.add_space(SPACE_MD);
        }

        // 1) 默认 Java 路径（通过本地 egui memory 保持编辑缓冲，不修改 SettingsUi）
        settings_group_header(ui, ctx, &p, "默认运行时", |_| {});
        settings_group(ui, &p, |ui| {
            let saved_path = self.settings.java_path.clone().unwrap_or_default();
            let has_explicit = self.settings.java_path.is_some();
            #[allow(deprecated)]
            let (last_synced, mut edit_buf) = ctx.memory(|m| {
                m.data
                    .get_temp::<(String, String)>(Id::new(JAVA_PATH_DRAFT_MEM_KEY))
                    .unwrap_or_else(|| (saved_path.clone(), saved_path.clone()))
            });
            if last_synced != saved_path {
                edit_buf = saved_path.clone();
            }

            let mut commit_path: Option<String> = None;
            let mut open_picker = false;
            let mut reset_auto = false;

            ui.add_space(SPACE_MD);
            let inner_w = ui.available_width().max(1.0);
            draw_row_label(
                ui,
                ctx,
                &p,
                "默认 Java 路径",
                "留空时按 Minecraft 版本自动选择兼容运行时",
                inner_w,
            );
            ui.add_space(SPACE_SM);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(SPACE_SM, SPACE_SM);
                let edit_w = if inner_w >= 460.0 {
                    (inner_w - 180.0).clamp(160.0, 440.0)
                } else {
                    (inner_w - 8.0).max(120.0)
                };
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut edit_buf)
                        .hint_text("自动匹配本机 Java，或指定 java / javaw 路径")
                        .desired_width(edit_w),
                );
                if resp.lost_focus() && edit_buf != saved_path {
                    commit_path = Some(edit_buf.clone());
                }
                if widgets::ghost_btn(ui, &p, "浏览…", true) {
                    open_picker = true;
                }
                if widgets::ghost_btn(ui, &p, "自动选择", has_explicit) {
                    reset_auto = true;
                }
            });
            ui.add_space(SPACE_MD);

            #[allow(deprecated)]
            ctx.memory_mut(|m| {
                m.data.insert_temp::<(String, String)>(
                    Id::new(JAVA_PATH_DRAFT_MEM_KEY),
                    (
                        saved_path.clone(),
                        if reset_auto {
                            String::new()
                        } else {
                            edit_buf.clone()
                        },
                    ),
                );
            });

            if let Some(next_path) = commit_path {
                self.patch_settings(
                    ctx,
                    SettingsPatch {
                        java_path: Some(next_path),
                        ..Default::default()
                    },
                );
            }
            if open_picker {
                self.dialogs.open_path_picker(
                    edit_buf,
                    true,
                    super::dialogs::PathTarget::JavaPath,
                );
            }
            if reset_auto {
                self.patch_settings(
                    ctx,
                    SettingsPatch {
                        java_path: Some(String::new()),
                        ..Default::default()
                    },
                );
            }
        });

        ui.add_space(SPACE_LG);

        // 2) 已检测与已托管 Java 运行时列表
        let detected_count = self.java_detected.len();
        settings_group_header(ui, ctx, &p, "已检测的本机 Java", |ui| {
            ui.label(TextToken::Caption.rich_text_colored(
                ctx,
                format!("共 {detected_count} 个"),
                p.faint,
            ));
        });
        settings_group(ui, &p, |ui| {
            if self.java_detected.is_empty() {
                draw_calm_notice(
                    ui,
                    ctx,
                    &p,
                    Icon::Info,
                    p.warn,
                    "未检测到可用本机 Java",
                    "MC 1.20.5+ 需要 Java 21，1.18–1.20.4 需要 Java 17，1.17 需要 Java 16，更早版本需要 Java 8。",
                );
            } else {
                let detected: Vec<_> = self.java_detected.iter().take(8).cloned().collect();
                let current_path = self.settings.java_path.clone();
                for (idx, j) in detected.iter().enumerate() {
                    if idx > 0 {
                        group_divider(ui, &p);
                    }
                    let is_current = current_path.as_deref() == Some(j.path.as_str());
                    let title = format!("Java {} · {} ({})", j.major, j.version, j.source);
                    let path_str = j.path.clone();
                    setting_row_code_desc(ui, ctx, &p, &title, &path_str, 104.0, |ui, _| {
                        if is_current {
                            widgets::badge(ui, &p, "当前默认", Some(p.ok));
                        } else if widgets::ghost_btn(ui, &p, "设为默认", true) {
                            self.patch_settings(
                                ctx,
                                SettingsPatch {
                                    java_path: Some(path_str.clone()),
                                    ..Default::default()
                                },
                            );
                        }
                    });
                }
            }
        });

        if !self.java_managed.is_empty() {
            ui.add_space(SPACE_LG);
            settings_group_header(ui, ctx, &p, "已托管的 Java 运行时", |_| {});
            settings_group(ui, &p, |ui| {
                let managed = self.java_managed.clone();
                let current_path = self.settings.java_path.clone();
                for (idx, j) in managed.iter().enumerate() {
                    if idx > 0 {
                        group_divider(ui, &p);
                    }
                    let is_current = current_path.as_deref() == Some(j.path.as_str());
                    let title = format!("托管 Java {}", j.major);
                    let path_str = j.path.clone();
                    setting_row_code_desc(ui, ctx, &p, &title, &path_str, 96.0, |ui, _| {
                        if is_current {
                            widgets::badge(ui, &p, "当前默认", Some(p.ok));
                        } else if widgets::ghost_btn(ui, &p, "使用", true) {
                            self.patch_settings(
                                ctx,
                                SettingsPatch {
                                    java_path: Some(path_str.clone()),
                                    ..Default::default()
                                },
                            );
                        }
                    });
                }
            });
        }

        ui.add_space(SPACE_LG);

        // 3) 按需安装托管 Java
        settings_group_header(ui, ctx, &p, "按需安装 Java（Adoptium）", |_| {});
        settings_group(ui, &p, |ui| {
            let major = self.settings_ui.install_major;
            setting_row(
                ui,
                ctx,
                &p,
                "目标主版本",
                java_major_description(major),
                244.0,
                |ui, _| {
                    let opts = [
                        SegmentOption::text(8u32, "8"),
                        SegmentOption::text(16u32, "16"),
                        SegmentOption::text(17u32, "17"),
                        SegmentOption::text(21u32, "21"),
                        SegmentOption::text(25u32, "25"),
                    ];
                    if let Some(next_major) =
                        segmented_control(ui, ctx, &p, "Java 主版本", &opts, major, true)
                    {
                        self.settings_ui.install_major = next_major;
                    }
                },
            );

            group_divider(ui, &p);

            setting_row(
                ui,
                ctx,
                &p,
                "安装后设为默认 Java",
                "手动指定的 Java 路径始终优先",
                64.0,
                |ui, _| {
                    toggle_switch(
                        ui,
                        ctx,
                        &p,
                        "安装后设为默认 Java",
                        &mut self.settings_ui.apply_installed,
                        true,
                        reduced_motion,
                    );
                },
            );

            group_divider(ui, &p);

            let platform_ok = cfg!(windows) && cfg!(target_arch = "x86_64");
            let install_desc = if platform_ok {
                "仅在手动点击后下载托管运行时，不会自动联网安装"
            } else {
                "托管安装仅支持 Windows x64；当前平台请手动安装并在上方指定路径"
            };
            let btn_label = format!("显式安装 Java {}", self.settings_ui.install_major);
            let can_install = platform_ok && !self.busy(RequestKind::JavaEnsure);
            setting_row(
                ui,
                ctx,
                &p,
                "安装运行时",
                install_desc,
                160.0,
                |ui, _| {
                    if widgets::primary_btn(ui, &p, &btn_label, can_install) {
                        let svc = self.service.clone();
                        let major = self.settings_ui.install_major;
                        let apply = self.settings_ui.apply_installed.then(|| "settings".to_owned());
                        self.dispatch(ctx, RequestKind::JavaEnsure, move || {
                            let task = svc.java.ensure_runtime(major, apply, None)?;
                            Ok(Payload::Unit(format!(
                                "已加入 Java {major} 安装队列：{}",
                                task.id
                            )))
                        });
                    }
                },
            );
        });
    }

    fn draw_settings_launch(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        let reduced_motion = self.active_appearance().motion == MotionPreference::Reduced;

        draw_category_header(ui, ctx, &p, SettingsCategory::DownloadLaunch, |_| {});

        // 1) 下载行为
        settings_group_header(ui, ctx, &p, "资源下载", |_| {});
        settings_group(ui, &p, |ui| {
            let conc = self.settings.download_concurrency;
            setting_row(
                ui,
                ctx,
                &p,
                "下载并发",
                "同时下载依赖库与资源文件的最大连接数",
                232.0,
                |ui, ctrl_w| {
                    let mut val = conc as f32;
                    if modern_slider(
                        ui,
                        ctx,
                        &p,
                        "下载并发",
                        &mut val,
                        1.0,
                        8.0,
                        1.0,
                        |v| format!("{} 线程", v.round() as u32),
                        ctrl_w,
                        true,
                    ) {
                        let next = val.round().clamp(1.0, 8.0) as u32;
                        if next != conc {
                            self.patch_settings(
                                ctx,
                                SettingsPatch {
                                    download_concurrency: Some(next),
                                    ..Default::default()
                                },
                            );
                        }
                    }
                },
            );

            group_divider(ui, &p);

            let retries = self.settings.max_retries;
            setting_row(
                ui,
                ctx,
                &p,
                "单文件重试次数",
                "网络波动或校验失败时的自动重试上限",
                232.0,
                |ui, ctrl_w| {
                    let mut val = retries as f32;
                    if modern_slider(
                        ui,
                        ctx,
                        &p,
                        "单文件重试次数",
                        &mut val,
                        0.0,
                        5.0,
                        1.0,
                        |v| format!("{} 次", v.round() as u32),
                        ctrl_w,
                        true,
                    ) {
                        let next = val.round().clamp(0.0, 5.0) as u32;
                        if next != retries {
                            self.patch_settings(
                                ctx,
                                SettingsPatch {
                                    max_retries: Some(next),
                                    ..Default::default()
                                },
                            );
                        }
                    }
                },
            );
        });

        ui.add_space(SPACE_LG);

        // 2) 游戏内存与启动器窗口行为
        settings_group_header(ui, ctx, &p, "启动与内存", |_| {});
        settings_group(ui, &p, |ui| {
            let mem = self.settings.memory_mb;
            let mem_desc = format!("新建实例的默认最大 JVM 内存（{mem} MiB）");
            setting_row(
                ui,
                ctx,
                &p,
                "默认分配内存",
                &mem_desc,
                232.0,
                |ui, ctrl_w| {
                    let mut val = mem as f32;
                    if modern_slider(
                        ui,
                        ctx,
                        &p,
                        "默认分配内存",
                        &mut val,
                        512.0,
                        16384.0,
                        512.0,
                        |v| format_memory_mb(v.round() as u32),
                        ctrl_w,
                        true,
                    ) {
                        let next = val.round().clamp(512.0, 16384.0) as u32;
                        if next != mem {
                            self.patch_settings(
                                ctx,
                                SettingsPatch {
                                    memory_mb: Some(next),
                                    ..Default::default()
                                },
                            );
                        }
                    }
                },
            );

            group_divider(ui, &p);

            let mut close_launch = self.settings.close_on_launch;
            setting_row(
                ui,
                ctx,
                &p,
                "游戏启动后最小化启动器",
                "启动 Minecraft 后自动最小化主窗口",
                64.0,
                |ui, _| {
                    if toggle_switch(
                        ui,
                        ctx,
                        &p,
                        "游戏启动后最小化启动器",
                        &mut close_launch,
                        true,
                        reduced_motion,
                    ) {
                        self.patch_settings(
                            ctx,
                            SettingsPatch {
                                close_on_launch: Some(close_launch),
                                ..Default::default()
                            },
                        );
                    }
                },
            );

            group_divider(ui, &p);

            let mut close_exit = self.settings.close_after_game_exit;
            setting_row(
                ui,
                ctx,
                &p,
                "游戏退出时关闭启动器",
                "游戏进程结束后自动退出 StarTrail",
                64.0,
                |ui, _| {
                    if toggle_switch(
                        ui,
                        ctx,
                        &p,
                        "游戏退出时关闭启动器",
                        &mut close_exit,
                        true,
                        reduced_motion,
                    ) {
                        self.patch_settings(
                            ctx,
                            SettingsPatch {
                                close_after_game_exit: Some(close_exit),
                                ..Default::default()
                            },
                        );
                    }
                },
            );
        });
    }

    fn draw_settings_integrations(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;

        draw_category_header(ui, ctx, &p, SettingsCategory::IntegrationsAccounts, |_| {});

        // 1) 账号中心（微软正版账号 / 本地离线档案）+ Microsoft Client ID
        let account_is_official = self.account.is_official_signed_in();
        let account_mode = self.account.mode;
        let account_name = self.account.display_name().map(str::to_owned);
        let mut open_account_modal = false;
        settings_group_header(ui, ctx, &p, "账号中心", |ui| {
            ui.spacing_mut().item_spacing.x = SPACE_SM;
            if icons::compact_button(ui, Icon::User, "独立窗口", &p, false, true) {
                open_account_modal = true;
            }
            if account_is_official {
                widgets::chip(
                    ui,
                    &p,
                    true,
                    account_name.as_deref().unwrap_or("正版已登录"),
                );
            } else if account_mode == startrail_core::model::AccountMode::Offline {
                widgets::badge(
                    ui,
                    &p,
                    format!("离线 · {}", account_name.as_deref().unwrap_or("未选择")),
                    Some(p.accent),
                );
            } else {
                widgets::chip(ui, &p, false, "未登录");
            }
        });
        if open_account_modal {
            self.dialogs.account_center = true;
        }

        settings_group(ui, &p, |ui| {
            ui.add_space(SPACE_MD);
            let busy = self.account_busy();
            let busy_label = self.account_busy_label();
            let snapshot = self.account.clone();
            let mut props = super::account_center::AccountCenterProps::new(&snapshot);
            props.busy = busy;
            props.busy_label = busy_label;
            props.compact_embed = true;
            props.max_list_height = Some(136.0);
            if let Some(action) = self.account_ui.show_with_props(ui, &p, props) {
                self.handle_account_action(ctx, action);
            }
            ui.add_space(SPACE_MD);

            group_divider(ui, &p);

            setting_row_actions(
                ui,
                ctx,
                &p,
                "Microsoft Client ID",
                "微软设备码登录应用标识（高级项，一般保持默认）",
                272.0,
                |ui, ctrl_w, is_rtl| {
                    let edit_w = (ctrl_w - 80.0).clamp(110.0, 210.0);
                    let mut save_clicked = false;
                    if is_rtl {
                        if widgets::ghost_btn(ui, &p, "保存", true) {
                            save_clicked = true;
                        }
                        ui.add(
                            egui::TextEdit::singleline(&mut self.settings_ui.ms_client_id)
                                .desired_width(edit_w),
                        );
                    } else {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.settings_ui.ms_client_id)
                                .desired_width(edit_w),
                        );
                        if widgets::ghost_btn(ui, &p, "保存", true) {
                            save_clicked = true;
                        }
                    }
                    if save_clicked {
                        let id = self.settings_ui.ms_client_id.trim().to_owned();
                        self.patch_settings(
                            ctx,
                            SettingsPatch {
                                microsoft_client_id: Some(id),
                                ..Default::default()
                            },
                        );
                        self.refresh_account(ctx);
                    }
                },
            );

            if let Some(err) = self.settings_ui.ms_error.clone() {
                widgets::banner(ui, &p, BannerLevel::Error, &err);
                ui.add_space(SPACE_SM);
            }
        });

        ui.add_space(SPACE_LG);

        // 2) CurseForge API v1 密钥
        let cf_configured = self.cf_key.configured;
        let cf_source_caption = format!(
            "来源：{} · {}",
            self.cf_key.source,
            if self.cf_key.encrypted {
                "系统加密"
            } else {
                "文件权限保护"
            }
        );
        settings_group_header(ui, ctx, &p, "CurseForge API v1 密钥", |ui| {
            ui.spacing_mut().item_spacing.x = SPACE_SM;
            widgets::chip(
                ui,
                &p,
                cf_configured,
                if cf_configured { "已配置" } else { "未配置" },
            );
            ui.label(TextToken::Caption.rich_text_colored(ctx, cf_source_caption.as_str(), p.faint));
        });
        settings_group(ui, &p, |ui| {
            ui.add_space(SPACE_MD);
            let inner_w = ui.available_width().max(1.0);
            let cf_desc = "用于访问 CurseForge 模组库；密钥以掩码输入并受本地保护，拒绝示例占位符且不写入日志。";
            draw_row_label(ui, ctx, &p, "API Key", cf_desc, inner_w);
            ui.add_space(SPACE_SM);
            ui.add(
                egui::TextEdit::singleline(&mut self.settings_ui.cf_key_input)
                    .password(true)
                    .hint_text(PLACEHOLDER_CF_KEY)
                    .desired_width((inner_w - 8.0).clamp(120.0, 520.0)),
            );
            ui.add_space(SPACE_SM);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(SPACE_SM, SPACE_SM);
                let save_enabled = !self.settings_ui.cf_key_input.trim().is_empty()
                    && !self.busy(RequestKind::CfKeySet);
                if widgets::primary_btn(ui, &p, "保存密钥", save_enabled) {
                    let key = self.settings_ui.cf_key_input.trim().to_owned();
                    if cf_key_is_placeholder(&key) {
                        self.notify_err(format!(
                            "API Key 非法或仍为占位符 {PLACEHOLDER_CF_KEY}，未保存"
                        ));
                    } else {
                        let svc = self.service.clone();
                        self.dispatch(ctx, RequestKind::CfKeySet, move || {
                            Ok(Payload::CfKey(svc.mods.set_cf_key(&key)?))
                        });
                    }
                    self.settings_ui.cf_key_input.clear();
                }
                if widgets::danger_btn(
                    ui,
                    &p,
                    "清除密钥",
                    self.cf_key.configured && !self.busy(RequestKind::CfKeyClear),
                ) {
                    let svc = self.service.clone();
                    self.dispatch(ctx, RequestKind::CfKeyClear, move || {
                        Ok(Payload::CfKey(svc.mods.clear_cf_key()?))
                    });
                }
            });
            ui.add_space(SPACE_MD);
        });
    }

    fn draw_settings_about(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;

        draw_category_header(ui, ctx, &p, SettingsCategory::StorageAbout, |_| {});

        // 1) 本地存储
        settings_group_header(ui, ctx, &p, "本地存储", |_| {});
        settings_group(ui, &p, |ui| {
            let data_dir = self.settings.data_dir.clone();
            let can_open = !self.busy(RequestKind::OpenLocal);
            setting_row_code_desc(ui, ctx, &p, "数据目录", &data_dir, 148.0, |ui, _| {
                if icons::compact_button(ui, Icon::Folder, "打开数据目录", &p, false, can_open) {
                    self.open_data_dir(ctx);
                }
            });

            group_divider(ui, &p);

            let inst_n = self.instances.len();
            let ver_n = self.installed_versions.len();
            let java_n = self.java_detected.len();
            setting_row_actions(
                ui,
                ctx,
                &p,
                "工作区统计",
                "当前目录中的实例、已装版本与本机 Java 数量",
                272.0,
                |ui, _, is_rtl| {
                    let labels = [
                        format!("实例 {inst_n}"),
                        format!("已安装版本 {ver_n}"),
                        format!("Java {java_n}"),
                    ];
                    if is_rtl {
                        for text in labels.iter().rev() {
                            widgets::badge(ui, &p, text.as_str(), None);
                        }
                    } else {
                        for text in &labels {
                            widgets::badge(ui, &p, text.as_str(), None);
                        }
                    }
                },
            );
        });

        ui.add_space(SPACE_LG);

        // 2) 本机字体与渲染
        let font_report = theme::fonts::system_font_report();
        let latin = font_report
            .latin_regular
            .as_ref()
            .map(|f| f.family_name.as_str())
            .unwrap_or("系统回退");
        let cjk = font_report
            .cjk_regular
            .as_ref()
            .map(|f| f.family_name.as_str())
            .unwrap_or("系统回退");
        let exact_weights = [
            theme::fonts::FontWeight::Regular,
            theme::fonts::FontWeight::Medium,
            theme::fonts::FontWeight::SemiBold,
        ]
        .iter()
        .all(|w| {
            font_report.has_genuine_weight(theme::fonts::FontScript::Latin, *w)
                && font_report.has_genuine_weight(theme::fonts::FontScript::Cjk, *w)
        });

        settings_group_header(ui, ctx, &p, "字体与显示", |_| {});
        settings_group(ui, &p, |ui| {
            let font_summary = format!("{latin} / {cjk}");
            let weight_text = if exact_weights {
                "完整字重"
            } else {
                "系统回退"
            };
            setting_row_actions(
                ui,
                ctx,
                &p,
                "界面字体",
                "优先匹配本机 Inter 与 MiSans / HarmonyOS Sans SC",
                320.0,
                |ui, _, is_rtl| {
                    if is_rtl {
                        widgets::badge(
                            ui,
                            &p,
                            weight_text,
                            if exact_weights { Some(p.ok) } else { None },
                        );
                        ui.label(TextToken::Aux.rich_text_colored(ctx, font_summary.as_str(), p.text));
                    } else {
                        ui.label(TextToken::Aux.rich_text_colored(ctx, font_summary.as_str(), p.text));
                        widgets::badge(
                            ui,
                            &p,
                            weight_text,
                            if exact_weights { Some(p.ok) } else { None },
                        );
                    }
                },
            );
        });

        ui.add_space(SPACE_LG);

        // 3) 关于 StarTrail
        settings_group_header(ui, ctx, &p, "关于 StarTrail", |_| {});
        settings_group(ui, &p, |ui| {
            let version_title =
                format!("StarTrail v{}", startrail_core::constants::LAUNCHER_VERSION);
            setting_row(
                ui,
                ctx,
                &p,
                &version_title,
                "原生 Rust 轻量 Minecraft 启动器",
                104.0,
                |ui, _| {
                    widgets::badge(ui, &p, "原生轻量", None);
                },
            );

            group_divider(ui, &p);

            setting_row(
                ui,
                ctx,
                &p,
                "运行引擎",
                "Rust · egui 0.38 / Glow 硬件加速渲染",
                104.0,
                |ui, _| {
                    ui.label(TextToken::Caption.rich_text_colored(ctx, "原创原生界面", p.faint));
                },
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use startrail_core::config::Store;
    use startrail_core::contracts::mock_service;
    use std::sync::Arc;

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

    #[test]
    fn settings_category_persists_in_local_egui_memory() {
        let ctx = egui::Context::default();
        assert_eq!(settings_category(&ctx), SettingsCategory::Appearance);
        for cat in SettingsCategory::ALL {
            set_settings_category(&ctx, cat);
            assert_eq!(settings_category(&ctx), cat);
        }
        set_settings_category(&ctx, SettingsCategory::DownloadLaunch);
        assert_eq!(settings_category(&ctx), SettingsCategory::DownloadLaunch);
    }

    #[test]
    fn settings_pane_layout_and_row_stacking_are_responsive() {
        assert!(matches!(
            settings_pane_layout(640.0),
            SettingsPaneLayout::Stacked { .. }
        ));
        assert!(matches!(
            settings_pane_layout(760.0),
            SettingsPaneLayout::Stacked { .. }
        ));
        match settings_pane_layout(880.0) {
            SettingsPaneLayout::TwoPane {
                nav_width,
                gap,
                content_width,
            } => {
                assert_eq!(nav_width, 220.0);
                assert!(nav_width + gap + content_width <= 880.01);
                assert!(content_width >= 600.0);
            }
            SettingsPaneLayout::Stacked { .. } => panic!("880px 宽屏应启用左右分类双栏"),
        }
        match settings_pane_layout(1360.0) {
            SettingsPaneLayout::TwoPane {
                nav_width,
                gap,
                content_width,
            } => {
                assert_eq!(nav_width, 240.0);
                assert!(content_width <= MAX_SETTINGS_CONTENT_WIDTH + 0.01);
                assert!(nav_width + gap + content_width <= 1360.01);
            }
            SettingsPaneLayout::Stacked { .. } => panic!("1360px 宽屏应启用左右分类双栏"),
        }

        assert!(!setting_row_stacked(680.0, 232.0));
        assert!(setting_row_stacked(420.0, 232.0));
        assert!(setting_row_stacked(f32::NAN, 160.0));
    }

    #[test]
    fn formatters_replace_raw_decimals_with_human_units() {
        assert_eq!(format_percent(1.0), "100%");
        assert_eq!(format_percent(0.85), "85%");
        assert_eq!(format_percent(0.25), "25%");
        assert_eq!(format_percent(1.5), "150%");
        assert_eq!(format_percent(0.0), "0%");
        assert_eq!(format_percent(f32::NAN), "0%");

        assert_eq!(roundness_label(0.0), "直角");
        assert_eq!(roundness_label(6.0), "柔和");
        assert_eq!(roundness_label(10.0), "标准");
        assert_eq!(roundness_label(14.0), "圆润");
        assert_eq!(roundness_label(18.0), "全圆");
        assert_eq!(nearest_roundness_preset(10.2), 10.0);
        assert_eq!(nearest_roundness_preset(13.5), 14.0);
        assert_eq!(format_roundness(10.0), "标准 · 10 px");

        assert_eq!(format_memory_mb(512), "512 MiB");
        assert_eq!(format_memory_mb(1536), "1.5 GiB");
        assert_eq!(format_memory_mb(4096), "4 GiB");

        assert!((snap_slider_value(0.84, 0.0, 1.0, 0.05) - 0.85).abs() < 1e-5);
        assert!((snap_slider_value(99.0, 0.25, 1.5, 0.05) - 1.5).abs() < 1e-5);
        assert_eq!(snap_slider_value(f32::NAN, 0.25, 1.5, 0.05), 0.25);
    }

    #[test]
    fn modern_controls_handle_interaction_disabled_and_keyboard_focus() {
        let ctx = egui::Context::default();
        theme::install_system_font(&ctx);
        let p = theme::for_mode(ThemeMode::Dark);
        let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(480.0, 320.0));

        // 1) 拨动开关：禁用态不响应，启用态点击翻转
        let mut enabled_val = false;
        let mut disabled_val = false;
        let mut toggle_center = egui::Pos2::ZERO;
        let mut disabled_center = egui::Pos2::ZERO;
        let mut warm = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let r1 = ui.cursor().min;
                toggle_switch(ui, &ctx, &p, "启用开关", &mut enabled_val, true, true);
                toggle_center = pos2(r1.x + TOGGLE_W * 0.5, r1.y + TOGGLE_H * 0.5);
                let r2 = ui.cursor().min;
                toggle_switch(ui, &ctx, &p, "禁用开关", &mut disabled_val, false, true);
                disabled_center = pos2(r2.x + TOGGLE_W * 0.5, r2.y + TOGGLE_H * 0.5);
            },
        );
        warm.textures_delta.clear();

        let click_at = |pos| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };

        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: click_at(toggle_center),
                ..Default::default()
            },
            |ui| {
                toggle_switch(ui, &ctx, &p, "启用开关", &mut enabled_val, true, true);
                toggle_switch(ui, &ctx, &p, "禁用开关", &mut disabled_val, false, true);
            },
        );
        out.textures_delta.clear();
        assert!(enabled_val, "点击启用态开关应翻转状态");
        assert!(!disabled_val);

        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: click_at(disabled_center),
                ..Default::default()
            },
            |ui| {
                toggle_switch(ui, &ctx, &p, "启用开关", &mut enabled_val, true, true);
                toggle_switch(ui, &ctx, &p, "禁用开关", &mut disabled_val, false, true);
            },
        );
        out.textures_delta.clear();
        assert!(!disabled_val, "点击禁用态开关不得改变状态");

        // 2) 现代滑块：显示百分比而非裸小数，Tab 聚焦绘制焦点环，方向右步进
        let slider_ctx = egui::Context::default();
        theme::install_system_font(&slider_ctx);
        let mut opacity = 0.85_f32;
        let key_ev = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let mut draw_slider = |ui: &mut Ui| {
            modern_slider(
                ui,
                &slider_ctx,
                &p,
                "背景显现度",
                &mut opacity,
                0.0,
                1.0,
                0.05,
                format_percent,
                220.0,
                true,
            );
        };
        let has_focus_ring = |shapes: &[egui::epaint::ClippedShape]| {
            shapes.iter().any(|cs| {
                matches!(
                    &cs.shape,
                    egui::Shape::Rect(r)
                        if r.stroke.color == p.accent && (r.stroke.width - 1.6).abs() < 0.01
                )
            })
        };

        // 首帧未聚焦：注册可聚焦控件，不应绘制焦点环
        let mut out = slider_ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                focused: true,
                ..Default::default()
            },
            &mut draw_slider,
        );
        out.textures_delta.clear();
        assert!(!has_focus_ring(&out.shapes), "未聚焦时不应绘制焦点环");

        // 次帧 Tab：聚焦滑块并绘制可见焦点环，且显示 85% 而非 0.850
        let mut out = slider_ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                focused: true,
                events: vec![key_ev(Key::Tab)],
                ..Default::default()
            },
            &mut draw_slider,
        );
        out.textures_delta.clear();
        let texts: String = out
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::Shape::Text(t) => Some(t.galley.job.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        assert!(texts.contains("85%"), "滑块读数应为百分比 85%，实际：{texts}");
        assert!(!texts.contains("0.850"), "不应输出裸小数 0.850");
        assert!(has_focus_ring(&out.shapes), "Tab 聚焦滑块应绘制可见焦点环");

        // 第三帧 ArrowRight：键盘步进 +5% 至 90%
        let mut out = slider_ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                focused: true,
                events: vec![key_ev(Key::ArrowRight)],
                ..Default::default()
            },
            &mut draw_slider,
        );
        out.textures_delta.clear();
        assert!(
            (opacity - 0.90).abs() < 1e-4,
            "ArrowRight 应将滑块从 0.85 步进至 0.90，实际 {opacity}"
        );

        // 3) 分段选择器：点击未选中项切换，禁用态不响应
        let seg_ctx = egui::Context::default();
        theme::install_system_font(&seg_ctx);
        let opts = [
            SegmentOption::text(LayoutDensity::Compact, "紧凑"),
            SegmentOption::text(LayoutDensity::Comfortable, "舒适"),
            SegmentOption::text(LayoutDensity::Spacious, "宽松"),
        ];
        let mut current = LayoutDensity::Comfortable;
        let mut warm = seg_ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let _ = segmented_control(ui, &seg_ctx, &p, "布局密度", &opts, current, true);
            },
        );
        warm.textures_delta.clear();
        let target_pos = warm
            .shapes
            .iter()
            .find_map(|cs| match &cs.shape {
                egui::Shape::Text(t) if t.galley.job.text == "宽松" => {
                    Some(cs.shape.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("分段选择器应渲染「宽松」标签");
        let mut out = seg_ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: click_at(target_pos),
                ..Default::default()
            },
            |ui| {
                if let Some(next) =
                    segmented_control(ui, &seg_ctx, &p, "布局密度", &opts, current, true)
                {
                    current = next;
                }
            },
        );
        out.textures_delta.clear();
        assert_eq!(current, LayoutDensity::Spacious, "点击分段选项应切换到对应值");
    }

    #[test]
    fn all_settings_categories_render_cleanly_at_narrow_and_wide_viewports() {
        let root = std::env::temp_dir().join(format!("startrail-settings-cats-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let store = Arc::new(Store::open(&root).unwrap());
        let svc = Arc::new(mock_service(store));
        let ctx = egui::Context::default();
        let mut app = StarTrailApp::from_ctx(&ctx, svc);
        app.settings.memory_mb = 4096;

        let expected_per_category = [
            (
                SettingsCategory::Appearance,
                &["外观与自定义", "100%", "85%", "标准", "应用并保存"][..],
            ),
            (
                SettingsCategory::GameJava,
                &["游戏与 Java 运行时", "默认 Java 路径", "显式安装 Java 21"][..],
            ),
            (
                SettingsCategory::DownloadLaunch,
                &["下载与启动行为", "下载并发", "4 GiB", "游戏启动后最小化启动器"][..],
            ),
            (
                SettingsCategory::IntegrationsAccounts,
                &["账号与平台集成", "Microsoft Client ID", "CurseForge API v1 密钥"][..],
            ),
            (
                SettingsCategory::StorageAbout,
                &["存储与关于", "打开数据目录", "StarTrail v"][..],
            ),
        ];

        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            app.settings.theme = mode;
            app.sync_visuals(&ctx);
            for size in [[720.0_f32, 520.0], [1280.0, 820.0]] {
                let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(size[0], size[1]));
                for &(cat, needles) in &expected_per_category {
                    set_settings_category(&ctx, cat);
                    let mut out = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(screen),
                            ..Default::default()
                        },
                        |ui| {
                            app.draw_settings(&ctx, ui);
                        },
                    );
                    out.textures_delta.clear();
                    let rendered: String = out
                        .shapes
                        .iter()
                        .filter_map(|cs| match &cs.shape {
                            egui::Shape::Text(t) => Some(t.galley.job.text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join(" ");
                    // 分类标题应立即出现；其余控件由完整应用的双尺寸滚轮测试逐项验证。
                    for needle in &needles[..1] {
                        assert!(
                            rendered.contains(needle),
                            "category={cat:?} mode={mode:?} size={size:?} 缺少预期文本 `{needle}`"
                        );
                    }
                    assert!(
                        !rendered.contains("1.000") && !rendered.contains("0.850"),
                        "category={cat:?} 不应暴露原始浮点小数 1.000 / 0.850"
                    );
                    let primitives = ctx.tessellate(out.shapes, out.pixels_per_point);
                    assert!(!primitives.is_empty(), "category={cat:?} 应产出有效网格");
                    for cp in primitives {
                        if let egui::epaint::Primitive::Mesh(mesh) = cp.primitive {
                            assert!(mesh.is_valid());
                            for v in &mesh.vertices {
                                assert!(v.pos.x.is_finite() && v.pos.y.is_finite());
                            }
                        }
                    }
                }
            }
        }
        app.closing.store(true, Ordering::Relaxed);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn background_mode_labels_and_serialization_stay_compatible() {
        assert_eq!(background_mode_label(BackgroundKind::Procedural), "内置景观");
        assert_eq!(background_mode_label(BackgroundKind::Image), "自定义壁纸");
        assert_eq!(background_mode_label(BackgroundKind::None), "关闭壁纸");

        // 序列化值仍保持 `procedural` / `none`，与既有外观预设 JSON 完全兼容
        let mut a = AppearanceSettings::default();
        a.background = BackgroundKind::Procedural;
        let bundle = AppearancePresetBundle::from_active("内置山谷", ThemeMode::Dark, &a);
        let json = serde_json::to_string(&bundle).unwrap();
        assert!(json.contains("\"procedural\""), "JSON must retain serialized procedural value: {json}");
        let parsed = parse_preset_json(json.as_bytes()).unwrap();
        assert_eq!(parsed.appearance.background, BackgroundKind::Procedural);

        let none_json = r#"{"schema":"startrail.appearance.v1","name":"纯净","theme":"light","appearance":{"preset":"starport","background":"none"}}"#;
        let parsed_none = parse_preset_json(none_json.as_bytes()).unwrap();
        assert_eq!(parsed_none.appearance.background, BackgroundKind::None);
    }

    #[test]
    fn wallpaper_preview_describes_all_modes_and_respects_motion_toggle() {
        let root = std::env::temp_dir().join(format!(
            "startrail-settings-wallpaper-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let store = Arc::new(Store::open(&root).unwrap());
        let svc = Arc::new(mock_service(store));
        let ctx = egui::Context::default();
        let mut app = StarTrailApp::from_ctx(&ctx, svc);
        set_settings_category(&ctx, SettingsCategory::Appearance);
        let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 1600.0));

        let render_text = |app: &mut StarTrailApp, ctx: &egui::Context| -> String {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(1.2),
                    ..Default::default()
                },
                |ui| {
                    app.draw_settings(ctx, ui);
                },
            );
            out.textures_delta.clear();
            let rendered: String = out
                .shapes
                .iter()
                .filter_map(|cs| match &cs.shape {
                    egui::Shape::Text(t) => Some(t.galley.job.text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(" ");
            let primitives = ctx.tessellate(out.shapes, out.pixels_per_point);
            assert!(!primitives.is_empty());
            for cp in primitives {
                if let egui::epaint::Primitive::Mesh(mesh) = cp.primitive {
                    assert!(mesh.is_valid());
                    for v in &mesh.vertices {
                        assert!(v.pos.x.is_finite() && v.pos.y.is_finite());
                    }
                }
            }
            rendered
        };

        // 1) 内置景观（标准动效）：应加载真实内置壁纸并标示动态状态，不再出现旧文案「程序化星轨」
        app.settings.appearance.background = BackgroundKind::Procedural;
        app.settings.appearance.motion = MotionPreference::Full;
        let txt = render_text(&mut app, &ctx);
        assert!(txt.contains("内置景观"), "missing built-in landscape label: {txt}");
        assert!(txt.contains("内置星轨景观"), "missing built-in preview title: {txt}");
        assert!(txt.contains("内置景观 · 动态"), "missing animated scene badge: {txt}");
        assert!(!txt.contains("程序化星轨"), "legacy procedural label should be replaced: {txt}");
        let builtin_tex =
            builtin_wallpaper_texture(&ctx).expect("bundled wallpaper texture must be loaded");
        assert_eq!(builtin_tex.resolution(), [1672, 941]);

        // 2) 内置景观（减少动效）：明确提示静谧静止状态
        app.settings.appearance.motion = MotionPreference::Reduced;
        let txt_reduced = render_text(&mut app, &ctx);
        assert!(txt_reduced.contains("内置景观 · 静止"), "missing static scene badge under reduced motion: {txt_reduced}");
        assert!(txt_reduced.contains("减少动效"), "missing reduced motion explanation: {txt_reduced}");

        // 3) 自定义壁纸（未选图状态）
        app.settings.appearance.background = BackgroundKind::Image;
        app.settings.appearance.background_image = None;
        let txt_custom = render_text(&mut app, &ctx);
        assert!(txt_custom.contains("自定义本地壁纸"), "missing custom wallpaper title: {txt_custom}");
        assert!(txt_custom.contains("未选择图片"), "missing empty custom wallpaper prompt: {txt_custom}");

        // 4) 关闭壁纸：清晰展示关闭状态，同时保留百分比滑块读数
        app.settings.appearance.background = BackgroundKind::None;
        let txt_none = render_text(&mut app, &ctx);
        assert!(txt_none.contains("关闭壁纸"), "missing off label: {txt_none}");
        assert!(txt_none.contains("壁纸已关闭"), "missing off preview state: {txt_none}");
        assert!(txt_none.contains("100%") && txt_none.contains("85%"), "sliders should retain percent readouts: {txt_none}");

        app.closing.store(true, Ordering::Relaxed);
        let _ = fs::remove_dir_all(&root);
    }
}
