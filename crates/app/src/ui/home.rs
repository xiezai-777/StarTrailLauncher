//! 启动主页与独立实例库：
//! - `draw_home`：R13 精致游戏启动器双栏主页（左侧固定 256–292px 启动面板：顶部精简账号身份、
//!   居中 Minecraft 3D 像素皮肤预览、底部集中实例选择器/实例设置/上下文操作与简洁主启动 CTA；
//!   右侧独立滚动自定义主页：极简问候页眉、本地模块自定义菜单、空闲自动隐藏的任务动态、
//!   最近游玩、精选横版封面官方版本资讯、简洁真实本地状态公告与本地纯文本自定义内容）
//! - `draw_instances`：独立 `Page::Instances` 实例管理页（完整磁贴网格、实时筛选、
//!   新建/编辑/打开目录/克隆/删除/右键与溢出上下文菜单及完整任务面板）

use super::background;
use super::helpers::{format_bytes, format_time_ms, loader_label, task_kind_label, task_status_label};
use super::icons::{self, Icon};
use super::skin_preview::SkinPreview;
use super::theme::{self, Palette};
use super::theme::typography::TextToken;
use super::widgets::{self, BannerLevel, MenuAction};
use super::worker::{Payload, RequestKind};
use super::StarTrailApp;
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, Frame, Id, Key, Layout, Margin, Painter,
    Pos2, Rect, Role, Sense, Shadow, Stroke, StrokeKind, TextureHandle, Ui, Vec2, WidgetInfo,
    pos2, vec2,
};
use startrail_core::constants::{LAUNCHER_VERSION, PLACEHOLDER_MS_CLIENT_ID};
use startrail_core::model::{
    AccountMode, BackgroundKind, HomeSections, InstalledVersion, Instance, InstanceDirSummary,
    LayoutDensity, LoaderType, MotionPreference, SettingsPatch, TaskInfo, TaskStatus,
    VersionManifest,
};
use startrail_core::tasks::now_millis;

/// 网格常量：由净宽推导等宽列，最后一行不放宽补齐（800 宽 2 列、1160 宽 3 列、1600 宽 4 列）。
pub const GRID_GAP: f32 = 12.0;
pub const GRID_MIN_CARD: f32 = 256.0;
pub const GRID_MAX_COLS: usize = 4;

const HOME_INSTANCE_POPUP_KEY: &str = "startrail-home-panel-instance-open";
const MAX_HOME_RIGHT_CONTENT_W: f32 = 740.0;
const HOME_CUSTOM_TEXT_MAX_CHARS: usize = 2000;
const MINECRAFT_OFFICIAL_URL: &str = "https://www.minecraft.net/";
const ANIM_HOVER_S: f32 = theme::HOVER_SECS;
const ANIM_PRESS_S: f32 = theme::HOVER_SECS;
const ANIM_CTA_S: f32 = theme::HOVER_SECS;
const ANIM_SELECT_S: f32 = theme::STATE_SECS;
const ANIM_TOGGLE_S: f32 = theme::STATE_SECS;

/// 纯函数布局求解：输入为已扣除 frame padding 的净宽，输出 (列数, 每列等宽)。
/// 列宽严格由净宽均分，永不因最小宽度钳制而超出净宽。
pub fn grid_layout(net_width: f32, gap: f32, min_card: f32, max_cols: usize) -> (usize, f32) {
    let net = if net_width.is_finite() { net_width.max(0.0) } else { 0.0 };
    let gap = if gap.is_finite() { gap.max(0.0) } else { 0.0 };
    if net <= 1.0 || min_card <= 1.0 {
        return (1, net);
    }
    let cols = (((net + gap) / (min_card + gap)).floor() as usize)
        .clamp(1, max_cols.max(1));
    let width = (net - gap * (cols - 1) as f32) / cols as f32;
    (cols, width.max(0.0))
}

/// 精简桌面实例磁贴高度：去除重复封面条，聚焦加载器图标、实例名称、版本规格与状态行。
pub fn card_min_height(density: LayoutDensity) -> f32 {
    match density {
        LayoutDensity::Compact => 88.0,
        LayoutDensity::Comfortable => 96.0,
        LayoutDensity::Spacious => 108.0,
    }
}

fn card_vertical_padding(density: LayoutDensity) -> f32 {
    match density {
        LayoutDensity::Compact => 12.0,
        LayoutDensity::Comfortable | LayoutDensity::Spacious => 16.0,
    }
}

fn instance_card_menu_rect(tile_rect: Rect, pad_y: f32) -> Rect {
    let size = 28.0_f32;
    Rect::from_min_size(
        pos2(
            tile_rect.right() - 8.0 - size,
            tile_rect.top() + (pad_y - 4.0).max(8.0),
        ),
        vec2(size, size),
    )
}

fn format_memory_short(memory_mb: u32) -> String {
    if memory_mb >= 1024 && memory_mb % 1024 == 0 {
        format!("{} GiB", memory_mb / 1024)
    } else {
        format!("{memory_mb} MiB")
    }
}

/// Hero 左右两列的显式宽度分配；窄窗口自动堆叠，避免左右互相挤压。
/// 返回 (左侧信息列宽, 右侧 CTA 列宽, 是否堆叠)。
#[cfg(test)]
pub fn hero_columns(available: f32) -> (f32, f32, bool) {
    let cta = 248.0_f32;
    let gap = 16.0_f32;
    let min_info = 240.0_f32;
    let avail = if available.is_finite() { available.max(1.0) } else { 1.0 };
    if avail < cta + gap + min_info {
        (avail, avail, true)
    } else {
        (avail - cta - gap, cta, false)
    }
}

/// Hero 左侧内容列宽度（保留兼容导出与单测）。
#[allow(dead_code)]
pub fn hero_content_width(available: f32) -> f32 {
    let avail = if available.is_finite() { available.max(1.0) } else { 1.0 };
    if avail < 620.0 {
        avail
    } else {
        (avail * 0.52).clamp(340.0, 480.0)
    }
}

/// 首页双栏布局求解：左侧固定 256–292px 启动面板 + 1px 细分割线 + 右侧自适应自定义主页。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HomeSplitLayout {
    pub left_width: f32,
    pub divider_width: f32,
    pub right_width: f32,
    pub left_pad_x: f32,
    pub left_pad_y: f32,
    pub right_pad_x: f32,
    pub right_pad_y: f32,
    pub compact_height: bool,
}

pub fn home_split_layout(avail_width: f32, avail_height: f32) -> HomeSplitLayout {
    let w = if avail_width.is_finite() { avail_width.max(320.0) } else { 1160.0 };
    let h = if avail_height.is_finite() { avail_height.max(240.0) } else { 712.0 };
    let divider_width = 1.0_f32;
    let left_width = if w >= 1240.0 {
        292.0
    } else if w >= 960.0 {
        276.0
    } else if w >= 720.0 {
        256.0
    } else {
        (w * 0.36).clamp(216.0, 256.0).round()
    };
    let right_width = (w - left_width - divider_width).max(120.0);
    let compact_height = h < 540.0;
    let left_pad_x = if left_width >= 272.0 { 16.0 } else { 12.0 };
    let left_pad_y = if compact_height { 12.0 } else { 16.0 };
    let right_pad_x = if right_width >= 760.0 {
        28.0
    } else if right_width >= 580.0 {
        24.0
    } else {
        16.0
    };
    let right_pad_y = if compact_height { 16.0 } else { 24.0 };
    HomeSplitLayout {
        left_width,
        divider_width,
        right_width,
        left_pad_x,
        left_pad_y,
        right_pad_x,
        right_pad_y,
        compact_height,
    }
}

/// 选取右侧主页「最近游玩」展示项：仅包含真实有 `last_played` 的实例，按最近游玩时间降序，最多 `limit` 条。
/// 未游玩过的实例绝不被伪造为已游玩。
pub fn recent_home_instances(
    instances: &[Instance],
    selected_id: Option<&str>,
    limit: usize,
) -> Vec<Instance> {
    if instances.is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut played: Vec<&Instance> = instances
        .iter()
        .filter(|i| i.last_played.is_some_and(|t| t > 0))
        .collect();
    played.sort_by(|a, b| {
        let la = a.last_played.unwrap_or(0);
        let lb = b.last_played.unwrap_or(0);
        let sa = selected_id.is_some_and(|s| s == a.id);
        let sb = selected_id.is_some_and(|s| s == b.id);
        lb.cmp(&la)
            .then_with(|| sb.cmp(&sa))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.name.cmp(&b.name))
    });
    played.into_iter().take(limit).cloned().collect()
}

/// 选取右侧主页「任务动态」展示项：仅返回真实进行中、排队中或需处理的失败任务；空闲时返回空（自动隐藏模块）。
fn visible_home_tasks(tasks: &[TaskInfo], limit: usize) -> Vec<TaskInfo> {
    if tasks.is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut active: Vec<(usize, &TaskInfo)> = tasks
        .iter()
        .enumerate()
        .filter(|(_, t)| matches!(t.status, TaskStatus::Running | TaskStatus::Queued | TaskStatus::Error))
        .collect();
    active.sort_by(|(ia, a), (ib, b)| {
        let rank = |s: TaskStatus| -> u8 {
            match s {
                TaskStatus::Running => 0,
                TaskStatus::Queued => 1,
                TaskStatus::Error => 2,
                TaskStatus::Done | TaskStatus::Cancelled => 3,
            }
        };
        rank(a.status)
            .cmp(&rank(b.status))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| ib.cmp(ia))
    });
    active.into_iter().take(limit).map(|(_, t)| t.clone()).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ManifestHighlight {
    id: String,
    release_type: String,
    release_date: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ManifestNewsSummary {
    latest_release: Option<ManifestHighlight>,
    latest_snapshot: Option<ManifestHighlight>,
    recent: Vec<ManifestHighlight>,
}

impl ManifestNewsSummary {
    fn is_empty(&self) -> bool {
        self.latest_release.is_none() && self.latest_snapshot.is_none() && self.recent.is_empty()
    }
}

fn short_iso_date(raw: &str) -> Option<String> {
    let prefix=raw.trim().get(..10)?;
    if prefix.bytes().enumerate().all(|(i,b)| if i==4||i==7 { b==b'-' } else { b.is_ascii_digit() }) {
        Some(prefix.to_owned())
    } else { None }
}

fn manifest_news_highlights(manifest: &VersionManifest, max_recent: usize) -> ManifestNewsSummary {
    let find_date = |id: &str| -> Option<String> {
        manifest
            .versions
            .iter()
            .find(|v| v.id.trim() == id)
            .and_then(|v| short_iso_date(&v.release_time).or_else(|| short_iso_date(&v.time)))
    };

    let rel_id = manifest.latest.release.trim();
    let latest_release = (!rel_id.is_empty()).then(|| ManifestHighlight {
        id: rel_id.to_owned(),
        release_type: "release".to_owned(),
        release_date: find_date(rel_id),
    });

    let snap_id = manifest.latest.snapshot.trim();
    let latest_snapshot = (!snap_id.is_empty()).then(|| ManifestHighlight {
        id: snap_id.to_owned(),
        release_type: "snapshot".to_owned(),
        release_date: find_date(snap_id),
    });

    let mut recent: Vec<ManifestHighlight> = Vec::with_capacity(max_recent);
    for v in &manifest.versions {
        if recent.len() >= max_recent {
            break;
        }
        let id = v.id.trim();
        if id.is_empty() {
            continue;
        }
        if latest_release.as_ref().is_some_and(|r| r.id == id)
            || latest_snapshot.as_ref().is_some_and(|s| s.id == id)
            || recent.iter().any(|r| r.id == id)
        {
            continue;
        }
        recent.push(ManifestHighlight {
            id: id.to_owned(),
            release_type: v.release_type.clone(),
            release_date: short_iso_date(&v.release_time).or_else(|| short_iso_date(&v.time)),
        });
    }

    ManifestNewsSummary {
        latest_release,
        latest_snapshot,
        recent,
    }
}

fn release_type_label(raw: &str) -> &'static str {
    match raw {
        "release" => "正式版",
        "snapshot" => "快照",
        "old_beta" => "旧 Beta",
        "old_alpha" => "旧 Alpha",
        _ => "版本",
    }
}

fn versions_kind_for_type(raw: &str) -> &'static str {
    match raw {
        "release" => "release",
        "snapshot" => "snapshot",
        _ => "all",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CuratedNewsEntry {
    id: String,
    release_type: String,
    release_date: Option<String>,
    label: &'static str,
    versions_kind: &'static str,
    accent_snapshot: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CuratedNewsView {
    featured: CuratedNewsEntry,
    items: Vec<CuratedNewsEntry>,
}

/// 从真实官方版本清单构建策划视图：1 张精选横版封面 + 最多 `max_items` 条去重纯文本版本列表。
fn curated_news_view(summary: &ManifestNewsSummary, max_items: usize) -> Option<CuratedNewsView> {
    if summary.is_empty() {
        return None;
    }
    let featured = if let Some(rel) = &summary.latest_release {
        CuratedNewsEntry {
            id: rel.id.clone(),
            release_type: rel.release_type.clone(),
            release_date: rel.release_date.clone(),
            label: "最新正式版",
            versions_kind: "release",
            accent_snapshot: false,
        }
    } else if let Some(snap) = &summary.latest_snapshot {
        CuratedNewsEntry {
            id: snap.id.clone(),
            release_type: snap.release_type.clone(),
            release_date: snap.release_date.clone(),
            label: "最新快照",
            versions_kind: "snapshot",
            accent_snapshot: true,
        }
    } else if let Some(first) = summary.recent.first() {
        CuratedNewsEntry {
            id: first.id.clone(),
            release_type: first.release_type.clone(),
            release_date: first.release_date.clone(),
            label: release_type_label(&first.release_type),
            versions_kind: versions_kind_for_type(&first.release_type),
            accent_snapshot: first.release_type == "snapshot",
        }
    } else {
        return None;
    };

    let mut items: Vec<CuratedNewsEntry> = Vec::with_capacity(max_items);
    if let Some(snap) = &summary.latest_snapshot {
        if items.len() < max_items && featured.id != snap.id {
            items.push(CuratedNewsEntry {
                id: snap.id.clone(),
                release_type: snap.release_type.clone(),
                release_date: snap.release_date.clone(),
                label: "最新快照",
                versions_kind: "snapshot",
                accent_snapshot: true,
            });
        }
    }

    for rec in &summary.recent {
        if items.len() >= max_items {
            break;
        }
        if featured.id == rec.id || items.iter().any(|it| it.id == rec.id) {
            continue;
        }
        items.push(CuratedNewsEntry {
            id: rec.id.clone(),
            release_type: rec.release_type.clone(),
            release_date: rec.release_date.clone(),
            label: release_type_label(&rec.release_type),
            versions_kind: versions_kind_for_type(&rec.release_type),
            accent_snapshot: rec.release_type == "snapshot",
        });
    }

    Some(CuratedNewsView { featured, items })
}

fn sanitize_home_custom_text(raw: &str) -> String {
    raw.chars()
        .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
        .take(HOME_CUSTOM_TEXT_MAX_CHARS)
        .collect()
}

fn home_sections_visible_diff(a: HomeSections, b: HomeSections) -> bool {
    a.game_news != b.game_news
        || a.announcements != b.announcements
        || a.recent_instances != b.recent_instances
        || a.custom_content != b.custom_content
        || a.tasks != b.tasks
}

fn short_date_ms(ms: u64) -> Option<String> {
    if ms == 0 {
        return None;
    }
    let formatted = format_time_ms(ms);
    formatted.split(' ').next().map(str::to_owned)
}

fn valid_version_component(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 96
        && raw.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
        && !matches!(raw, "." | "..")
        && !raw.ends_with(' ')
        && !raw.ends_with('.')
}

/// 与 core::launch::select_installed_version 同源的匹配规则：
/// 校验 loader、inherits_from、loader_version；原版安装不等于加载器安装，歧义一律不可运行。
pub fn installed_version_for(
    installed: &[InstalledVersion],
    inst: &Instance,
) -> Result<String, &'static str> {
    let base = inst.version_id.trim();
    if !valid_version_component(base) {
        return Err("实例版本 ID 非法");
    }
    if inst.loader == LoaderType::Vanilla {
        let mut matched = std::collections::BTreeSet::new();
        for v in installed {
            if v.loader == LoaderType::Vanilla && v.id == base {
                matched.insert((v.id.clone(), v.loader_version.clone()));
            }
        }
        return match matched.len() {
            0 => Err("原版版本未安装"),
            1 => Ok(base.to_owned()),
            _ => Err("原版版本存在多个歧义安装记录"),
        };
    }

    let mut matched = std::collections::BTreeSet::new();
    for v in installed {
        if v.loader != inst.loader {
            continue;
        }
        if let Some(lv) = inst.loader_version.as_deref() {
            if !lv.is_empty() && v.loader_version.as_deref() != Some(lv) {
                continue;
            }
        }
        if v.id == base || v.inherits_from.as_deref() == Some(base) {
            matched.insert((v.id.clone(), v.loader_version.clone()));
        }
    }
    let exact: std::collections::BTreeSet<_> =
        matched.iter().filter(|(id, _)| id == base).cloned().collect();
    let candidates = if exact.is_empty() { matched } else { exact };
    match candidates.len() {
        0 => Err("未找到匹配的已安装派生版本"),
        1 => Ok(candidates.into_iter().next().unwrap().0),
        _ => Err("匹配到多个派生版本，请明确 loader 版本"),
    }
}

pub fn instance_installed(installed: &[InstalledVersion], inst: &Instance) -> bool {
    installed_version_for(installed, inst).is_ok()
}

fn needs_loader_version_for_install(inst: &Instance) -> bool {
    inst.loader != LoaderType::Vanilla
        && inst.loader_version.as_deref().map(str::trim).unwrap_or("").is_empty()
}

pub fn ms_client_id_configured(raw: &str) -> bool {
    let id = raw.trim();
    !id.is_empty() && id != PLACEHOLDER_MS_CLIENT_ID && !id.starts_with("YOUR_")
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeroStep {
    Stop,
    Install,
    Account,
    Launch,
}

#[cfg(test)]
impl HeroStep {
    pub fn label(self) -> &'static str {
        match self {
            Self::Stop => "停止游戏",
            Self::Install => "安装游戏与加载器",
            Self::Account => "前往账号中心",
            Self::Launch => "启动游戏",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeroAction {
    Stop,
    Install,
    ConfigClientId,
    SelectOffline,
    Login,
    Launch,
}

impl HeroAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Stop => "停止游戏",
            Self::Install => "安装游戏与加载器",
            Self::ConfigClientId => "前往配置",
            Self::SelectOffline => "选择离线档案",
            Self::Login => "登录微软账号",
            Self::Launch => "启动游戏",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::Stop => Icon::Stop,
            Self::Install => Icon::Download,
            Self::ConfigClientId | Self::SelectOffline | Self::Login => Icon::User,
            Self::Launch => Icon::Play,
        }
    }

    #[cfg(test)]
    pub fn to_step(self) -> HeroStep {
        match self {
            Self::Stop => HeroStep::Stop,
            Self::Install => HeroStep::Install,
            Self::ConfigClientId | Self::SelectOffline | Self::Login => HeroStep::Account,
            Self::Launch => HeroStep::Launch,
        }
    }

    /// 主按钮旁唯一的状态说明：缺账号且未装时只提示一次后续登录。
    pub fn hint(
        self,
        mode: AccountMode,
        account_ready: bool,
        client_id_configured: bool,
        offline_name: Option<&str>,
    ) -> String {
        match self {
            Self::Stop => "游戏正在运行 · 点击停止".into(),
            Self::Install if !account_ready && mode == AccountMode::Offline => {
                "首次启动前需要下载所需文件；安装后需选择本地离线档案".into()
            }
            Self::Install if !account_ready && !client_id_configured => {
                "首次启动前需要下载所需文件；安装后需配置 Client ID 并登录".into()
            }
            Self::Install if !account_ready => {
                "首次启动前需要下载所需文件；安装后需登录微软账号".into()
            }
            Self::Install => "首次启动前需要下载所需文件".into(),
            Self::ConfigClientId => "配置 Client ID 后即可登录".into(),
            Self::SelectOffline => "在账号中心选择离线档案".into(),
            Self::Login => "登录后即可启动".into(),
            Self::Launch if mode == AccountMode::Offline => {
                format!("离线档案「{}」· 仅单人/离线服", offline_name.unwrap_or("未选择"))
            }
            Self::Launch => "使用微软账号启动".into(),
        }
    }

    pub fn needs_attention(self) -> bool {
        matches!(self, Self::ConfigClientId | Self::SelectOffline | Self::Login)
    }
}

/// 单一真实下一步：运行中停止 > 缺游戏/加载器安装 > 账号与配置就绪 > 启动。
pub fn hero_action(
    running: bool,
    installed: bool,
    mode: AccountMode,
    account_ready: bool,
    client_id_configured: bool,
) -> HeroAction {
    if running {
        HeroAction::Stop
    } else if !installed {
        HeroAction::Install
    } else if !account_ready {
        match mode {
            AccountMode::Offline => HeroAction::SelectOffline,
            AccountMode::Microsoft if !client_id_configured => HeroAction::ConfigClientId,
            AccountMode::Microsoft => HeroAction::Login,
        }
    } else {
        HeroAction::Launch
    }
}

#[cfg(test)]
pub fn hero_next_step(running: bool, installed: bool, account_ready: bool) -> HeroStep {
    hero_action(running, installed, AccountMode::Microsoft, account_ready, true).to_step()
}

/// 仅依据真实账号模式与快照判断能否进入启动，绝不猜测加载器或正版验证状态。
pub fn account_ready(mode: AccountMode, active_offline: bool, official_signed_in: bool) -> bool {
    match mode {
        AccountMode::Offline => active_offline,
        AccountMode::Microsoft => official_signed_in,
    }
}

#[derive(Default)]
pub struct HomeUi {
    pub dir_summary: Option<InstanceDirSummary>,
    pub dir_summary_for: Option<String>,
    pub instance_filter: String,
    pub customize_open: bool,
    pub sections_draft: Option<HomeSections>,
    pub sections_pending: Option<HomeSections>,
    pub sections_pending_seq: Option<u64>,
    pub custom_text_editing: bool,
    pub custom_text_draft: Option<String>,
    pub custom_text_pending: Option<String>,
    pub custom_text_pending_seq: Option<u64>,
    pub custom_text_feedback: Option<(BannerLevel, String)>,
    pub skin_preview: SkinPreview,
    builtin_wallpaper: Option<TextureHandle>,
    builtin_wallpaper_failed: bool,
}

impl HomeUi {
    /// 懒加载并缓存内置原创山谷壁纸纹理；仅在用户显式启用内置景观背景时解码本地内嵌字节。
    fn ensure_builtin_wallpaper(&mut self, ctx: &egui::Context) -> Option<&TextureHandle> {
        if self.builtin_wallpaper.is_none() && !self.builtin_wallpaper_failed {
            match background::load_builtin_wallpaper_texture(ctx) {
                Ok(handle) => {
                    self.builtin_wallpaper = Some(handle);
                }
                Err(_) => {
                    self.builtin_wallpaper_failed = true;
                }
            }
        }
        self.builtin_wallpaper.as_ref()
    }
}

fn premul_scale(c: Color32, factor: f32) -> Color32 {
    let [r, g, b, a] = c.to_array();
    let k = factor.clamp(0.0, 1.0);
    Color32::from_rgba_premultiplied(
        (r as f32 * k).round() as u8,
        (g as f32 * k).round() as u8,
        (b as f32 * k).round() as u8,
        (a as f32 * k).round() as u8,
    )
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let [ar, ag, ab, aa] = a.to_array();
    let [br, bg, bb, ba] = b.to_array();
    let mix = |x: u8, y: u8| (x as f32 * (1.0 - t) + y as f32 * t).round() as u8;
    Color32::from_rgba_premultiplied(mix(ar, br), mix(ag, bg), mix(ab, bb), mix(aa, ba))
}

fn home_anim(
    ctx: &egui::Context,
    id: Id,
    active: bool,
    reduced_motion: bool,
    duration_s: f32,
) -> f32 {
    let secs = theme::motion_secs(
        if reduced_motion {
            MotionPreference::Reduced
        } else {
            MotionPreference::Full
        },
        duration_s,
    );
    if secs <= 0.0 {
        if active { 1.0 } else { 0.0 }
    } else {
        ctx.animate_bool_with_time(id, active, secs)
    }
}

fn light_home_card(p: &Palette) -> Frame {
    let border = if p.is_dark {
        theme::blend(p.surface, p.border_subtle, 0.76)
    } else {
        theme::blend(p.bg, p.border_subtle, 0.56)
    };
    Frame::default()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(p.card_radius())
        .inner_margin(Margin::ZERO)
        .shadow(Shadow {
            offset: [0, 1],
            blur: if p.is_dark { 6 } else { 8 },
            spread: 0,
            color: Color32::from_black_alpha(if p.is_dark { 16 } else { 5 }),
        })
}

fn paint_panel_chevron(painter: &Painter, center: Pos2, open: bool, color: Color32, ppp: f32) {
    let half_w = 4.0_f32;
    let half_h = 2.2_f32;
    let cx = theme::snap_to_pixel(center.x, ppp);
    let cy = theme::snap_to_pixel(center.y, ppp);
    let (y_edge, y_tip) = if open {
        (cy + half_h, cy - half_h)
    } else {
        (cy - half_h, cy + half_h)
    };
    let stroke = Stroke::new(1.5, color);
    painter.line_segment([pos2(cx - half_w, y_edge), pos2(cx, y_tip)], stroke);
    painter.line_segment([pos2(cx, y_tip), pos2(cx + half_w, y_edge)], stroke);
}

fn paint_inset_hairline(ui: &mut Ui, p: &Palette, inset_x: f32) {
    let w = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
    let y = theme::snap_stroke_center(rect.center().y, ui.ctx().pixels_per_point());
    let x0 = (rect.left() + inset_x).min(rect.center().x);
    let x1 = (rect.right() - inset_x).max(rect.center().x);
    ui.painter()
        .line_segment([pos2(x0, y), pos2(x1, y)], Stroke::new(1.0, p.border_subtle));
}

/// 紧凑 8×8 像素风格游戏图标（无灰框底板、严格对齐物理像素栅格，呼应 Minecraft 游戏气质）。
fn paint_pixel_game_icon(
    painter: &Painter,
    rect: Rect,
    loader: LoaderType,
    custom_accent: Option<Color32>,
    p: &Palette,
    ppp: f32,
) {
    if !rect.is_positive() || !rect.width().is_finite() || !rect.height().is_finite() {
        return;
    }
    let side = rect.width().min(rect.height()).max(8.0);
    let x0 = theme::snap_to_pixel(rect.center().x - side * 0.5, ppp);
    let y0 = theme::snap_to_pixel(rect.center().y - side * 0.5, ppp);

    let cell_rect = |col: usize, row: usize| -> Rect {
        let px0 = theme::snap_to_pixel(x0 + col as f32 * side / 8.0, ppp);
        let py0 = theme::snap_to_pixel(y0 + row as f32 * side / 8.0, ppp);
        let px1 = theme::snap_to_pixel(x0 + (col + 1) as f32 * side / 8.0, ppp);
        let py1 = theme::snap_to_pixel(y0 + (row + 1) as f32 * side / 8.0, ppp);
        Rect::from_min_max(pos2(px0, py0), pos2(px1.max(px0 + 0.5), py1.max(py0 + 0.5)))
    };

    match loader {
        LoaderType::Vanilla => {
            // 经典像素草方块：翠绿草皮垂边 + 暖棕泥土与碎石高光
            let grass_hi = theme::rgb(0x74, 0xd8, 0x67);
            let grass = theme::rgb(0x4f, 0xb8, 0x4b);
            let grass_lo = theme::rgb(0x36, 0x8f, 0x3b);
            let dirt_hi = theme::rgb(0xa4, 0x73, 0x4c);
            let dirt = theme::rgb(0x87, 0x59, 0x37);
            let dirt_lo = theme::rgb(0x69, 0x42, 0x26);
            let gem = custom_accent.unwrap_or(grass_hi);
            const MAP: [[u8; 8]; 8] = [
                [0, 1, 1, 2, 1, 1, 2, 0],
                [1, 2, 1, 2, 2, 1, 2, 3],
                [2, 3, 2, 3, 5, 2, 3, 2],
                [5, 4, 3, 5, 6, 5, 3, 5],
                [5, 6, 5, 4, 5, 5, 6, 5],
                [6, 5, 5, 6, 5, 4, 5, 6],
                [5, 5, 6, 5, 6, 5, 5, 5],
                [0, 6, 5, 6, 5, 6, 5, 0],
            ];
            for (r, row) in MAP.iter().enumerate() {
                for (c, &v) in row.iter().enumerate() {
                    if v == 0 {
                        continue;
                    }
                    let col = match v {
                        1 => grass_hi,
                        2 => grass,
                        3 => grass_lo,
                        4 => dirt_hi,
                        5 => dirt,
                        _ => dirt_lo,
                    };
                    painter.rect_filled(cell_rect(c, r), CornerRadius::ZERO, col);
                }
            }
            if custom_accent.is_some() {
                painter.rect_filled(cell_rect(6, 0), CornerRadius::ZERO, gem);
            }
        }
        LoaderType::Fabric => {
            // 像素羊皮编织卷轴
            let hi = theme::rgb(0xf2, 0xe3, 0xc0);
            let mid = theme::rgb(0xdc, 0xc2, 0x8e);
            let edge = theme::rgb(0xa8, 0x8a, 0x55);
            let ink = custom_accent.unwrap_or_else(|| {
                if p.is_dark { theme::rgb(0x7c, 0x5e, 0x35) } else { theme::rgb(0x6b, 0x4f, 0x29) }
            });
            const MAP: [[u8; 8]; 8] = [
                [0, 0, 3, 1, 1, 1, 3, 0],
                [0, 3, 1, 2, 4, 1, 2, 3],
                [0, 3, 1, 4, 2, 4, 1, 0],
                [0, 2, 1, 2, 2, 1, 2, 0],
                [0, 2, 4, 1, 4, 2, 2, 0],
                [3, 1, 2, 2, 1, 2, 3, 0],
                [3, 2, 3, 3, 3, 3, 2, 0],
                [0, 3, 3, 3, 3, 3, 0, 0],
            ];
            for (r, row) in MAP.iter().enumerate() {
                for (c, &v) in row.iter().enumerate() {
                    if v == 0 {
                        continue;
                    }
                    let col = match v {
                        1 => hi,
                        2 => mid,
                        3 => edge,
                        _ => ink,
                    };
                    painter.rect_filled(cell_rect(c, r), CornerRadius::ZERO, col);
                }
            }
        }
        LoaderType::Forge => {
            // 像素精钢锻砧
            let base = custom_accent.unwrap_or_else(|| icons::loader_color(LoaderType::Forge, p));
            let hi = theme::blend(base, Color32::WHITE, 0.35);
            let mid = base;
            let lo = theme::blend(base, Color32::BLACK, 0.28);
            const MAP: [[u8; 8]; 8] = [
                [0, 0, 0, 0, 0, 0, 0, 0],
                [1, 1, 1, 1, 1, 1, 1, 1],
                [2, 2, 2, 2, 2, 2, 2, 3],
                [0, 3, 2, 2, 2, 2, 3, 0],
                [0, 0, 3, 2, 2, 3, 0, 0],
                [0, 0, 2, 2, 2, 3, 0, 0],
                [0, 2, 2, 2, 2, 2, 3, 0],
                [3, 3, 3, 3, 3, 3, 3, 3],
            ];
            for (r, row) in MAP.iter().enumerate() {
                for (c, &v) in row.iter().enumerate() {
                    if v == 0 {
                        continue;
                    }
                    let col = match v {
                        1 => hi,
                        2 => mid,
                        _ => lo,
                    };
                    painter.rect_filled(cell_rect(c, r), CornerRadius::ZERO, col);
                }
            }
        }
        LoaderType::NeoForge => {
            // 像素星火炽晶
            let base = custom_accent.unwrap_or_else(|| icons::loader_color(LoaderType::NeoForge, p));
            let core = theme::rgb(0xff, 0xf1, 0xc8);
            let hi = theme::blend(base, theme::rgb(0xff, 0xd1, 0x73), 0.45);
            let lo = theme::blend(base, theme::rgb(0x9a, 0x2c, 0x10), 0.36);
            const MAP: [[u8; 8]; 8] = [
                [0, 0, 0, 2, 0, 0, 0, 0],
                [0, 0, 2, 1, 2, 0, 2, 0],
                [0, 2, 1, 4, 1, 2, 0, 0],
                [2, 1, 4, 4, 4, 1, 2, 0],
                [0, 2, 1, 4, 1, 2, 3, 0],
                [0, 0, 3, 1, 3, 0, 0, 0],
                [0, 0, 0, 3, 0, 0, 3, 0],
                [0, 0, 0, 0, 0, 0, 0, 0],
            ];
            for (r, row) in MAP.iter().enumerate() {
                for (c, &v) in row.iter().enumerate() {
                    if v == 0 {
                        continue;
                    }
                    let col = match v {
                        1 => hi,
                        2 => base,
                        3 => lo,
                        _ => core,
                    };
                    painter.rect_filled(cell_rect(c, r), CornerRadius::ZERO, col);
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum PanelEmptyAction {
    Import,
    Versions,
}

enum RecentInstanceAction {
    Select(String),
    Edit(Instance),
    OpenNew,
    OpenDownload,
}

enum HomeTaskAction {
    Cancel(String),
    Retry(String),
}

enum CustomizeAction {
    Apply(HomeSections),
    Reset,
}

enum NewsAction {
    OpenVersions { kind: &'static str, filter: String },
    RefreshManifest,
    OpenOfficialUrl,
}



impl StarTrailApp {
    /// 页面逻辑帧时间（来自 egui 输入时钟；减少动效或 headless 时固定为 0，保证确定性）。
    #[allow(dead_code)]
    pub(super) fn anim_time(&self, ctx: &egui::Context) -> f32 {
        if self.active_appearance().motion == MotionPreference::Reduced {
            0.0
        } else {
            ctx.input(|i| (i.time % 3600.0) as f32)
        }
    }

    pub(super) fn on_home_sections_saved(&mut self, seq: u64) {
        if self.home.sections_pending_seq == Some(seq) {
            self.home.sections_pending_seq = None;
            self.home.sections_pending = None;
            self.home.sections_draft = Some(self.settings.home_sections);
            self.home.customize_open = false;
        }
        if self.home.custom_text_pending_seq == Some(seq) {
            self.home.custom_text_pending_seq = None;
            let was_cleared = self
                .home
                .custom_text_pending
                .take()
                .is_some_and(|s| s.trim().is_empty());
            self.home.custom_text_draft = Some(self.settings.home_custom_text.clone());
            self.home.custom_text_editing = false;
            self.home.custom_text_feedback = Some((
                BannerLevel::Ok,
                if was_cleared {
                    "已清空本地自定义内容".into()
                } else {
                    "自定义内容已保存到本地配置".into()
                },
            ));
        }
    }

    pub(super) fn on_home_sections_save_failed(&mut self, seq: u64) {
        if self.home.sections_pending_seq == Some(seq) {
            self.home.sections_pending_seq = None;
            self.home.sections_pending = None;
        }
        if self.home.custom_text_pending_seq == Some(seq) {
            self.home.custom_text_pending_seq = None;
            self.home.custom_text_pending = None;
            self.home.custom_text_feedback = Some((
                BannerLevel::Error,
                "保存失败，已保留当前草稿，请稍后重试".into(),
            ));
        }
    }

    fn save_home_sections(&mut self, ctx: &egui::Context, sections: HomeSections) {
        if self.busy(RequestKind::SettingsSave) {
            self.notify(BannerLevel::Info, "设置正在保存中，请稍候再试");
            return;
        }
        let next = HomeSections {
            shortcuts: false,
            ..sections
        };
        let before = self.worker.seq;
        self.patch_settings(
            ctx,
            SettingsPatch {
                home_sections: Some(next),
                ..Default::default()
            },
        );
        if self.worker.seq > before {
            self.home.sections_pending_seq = Some(self.worker.seq);
            self.home.sections_pending = Some(next);
        }
    }

    fn save_home_custom_text(&mut self, ctx: &egui::Context, raw_text: String) {
        if self.busy(RequestKind::SettingsSave) {
            self.home.custom_text_feedback = Some((
                BannerLevel::Warn,
                "设置正在保存中，请稍候再试".into(),
            ));
            self.notify(BannerLevel::Info, "设置正在保存中，请稍候再试");
            return;
        }
        let cleaned = sanitize_home_custom_text(&raw_text);
        let before = self.worker.seq;
        self.patch_settings(
            ctx,
            SettingsPatch {
                home_custom_text: Some(cleaned.clone()),
                ..Default::default()
            },
        );
        if self.worker.seq > before {
            self.home.custom_text_pending_seq = Some(self.worker.seq);
            self.home.custom_text_pending = Some(cleaned);
            self.home.custom_text_feedback = Some((
                BannerLevel::Info,
                "正在保存到本地配置…".into(),
            ));
        }
    }

    /// 仅在首页右侧区域内绘制可选背景（默认 `BackgroundKind::None` 纯色底、绝不覆盖顶栏或左侧启动面板）。
    /// 返回是否实际绘制了背景图像，用于告知右侧页眉启用不透明可读底板。
    pub(super) fn paint_right_panel_backdrop(
        &mut self,
        ctx: &egui::Context,
        painter: &Painter,
        rect: Rect,
    ) -> bool {
        if !rect.is_positive()
            || !rect.min.x.is_finite()
            || !rect.min.y.is_finite()
            || !rect.max.x.is_finite()
            || !rect.max.y.is_finite()
        {
            return false;
        }
        let p = self.palette;
        let appearance = self.active_appearance();
        let painter = painter.with_clip_rect(rect);
        painter.rect_filled(rect, CornerRadius::ZERO, p.bg);

        let tex_handle: Option<TextureHandle> = match appearance.background {
            BackgroundKind::None => return false,
            BackgroundKind::Procedural => self.home.ensure_builtin_wallpaper(ctx).cloned(),
            BackgroundKind::Image => self.settings_ui.background_texture.clone(),
        };

        let opacity = appearance.background_opacity.clamp(0.0, 1.0);
        let brightness = appearance.background_brightness.clamp(0.0, 2.0);
        if opacity <= 0.001 {
            return false;
        }
        let Some(handle) = tex_handle else {
            return false;
        };
        let [tw, th] = handle.resolution();
        if tw == 0 || th == 0 {
            return false;
        }

        let scale = (rect.width() / tw as f32).max(rect.height() / th as f32);
        let dw = (tw as f32 * scale).max(1.0);
        let dh = (th as f32 * scale).max(1.0);
        let left = rect.center().x - dw * 0.5;
        let top = rect.center().y - dh * 0.5;
        let u0 = ((rect.left() - left) / dw).clamp(0.0, 1.0);
        let u1 = ((rect.right() - left) / dw).clamp(0.0, 1.0);
        let v0 = ((rect.top() - top) / dh).clamp(0.0, 1.0);
        let v1 = ((rect.bottom() - top) / dh).clamp(0.0, 1.0);
        if u1 <= u0 || v1 <= v0 {
            return false;
        }

        let uv = Rect::from_min_max(pos2(u0, v0), pos2(u1, v1));
        let mul = (brightness.min(1.0) * 255.0).round() as u8;
        let rgb = (mul as f32 * opacity).round() as u8;
        let alpha = (opacity * 255.0).round() as u8;
        painter.image(
            handle.id(),
            rect,
            uv,
            Color32::from_rgba_premultiplied(rgb, rgb, rgb, alpha),
        );
        if brightness > 1.0 {
            let add = ((brightness - 1.0) * 110.0 * opacity).round() as u8;
            painter.rect_filled(
                rect,
                CornerRadius::ZERO,
                Color32::from_additive_luminance(add),
            );
        }
        // 克制的柔和主题面纱，保障右侧文字与不透明卡片在任意亮度背景上保持静谧可读。
        let veil_alpha = (if p.is_dark { 0.44 } else { 0.48 }) * opacity;
        painter.rect_filled(rect, CornerRadius::ZERO, premul_scale(p.bg, veil_alpha));
        true
    }

    /// 首页主入口：左侧固定 256–292px 启动面板 + 1px 细分割线 + 右侧独立滚动自定义主页。
    pub(super) fn draw_home(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        let reduced_motion = self.active_appearance().motion == MotionPreference::Reduced;
        let avail = ui.available_rect_before_wrap();
        if !avail.is_positive() {
            return;
        }
        let split = home_split_layout(avail.width(), avail.height());
        let ppp = ctx.pixels_per_point();

        let left_right = theme::snap_to_pixel(avail.left() + split.left_width, ppp)
            .min(avail.right() - 120.0)
            .max(avail.left() + 180.0);
        let left_rect = Rect::from_min_max(avail.min, pos2(left_right, avail.bottom()));
        let right_left = (left_right + split.divider_width).min(avail.right());
        let right_rect = Rect::from_min_max(pos2(right_left, avail.top()), avail.max);

        // 1) 右侧区域：可选局部背景 + 独立垂直滚动自定义主页
        self.draw_home_right_panel(ctx, ui, right_rect, split, reduced_motion);

        // 2) 左侧固定启动面板：轻盈原生表面 + 1px 右侧细分割线
        self.draw_home_left_panel(ctx, ui, left_rect, split, reduced_motion);

        let div_x = theme::snap_stroke_center(left_right + 0.5, ppp);
        ui.painter().with_clip_rect(avail).line_segment(
            [pos2(div_x, avail.top()), pos2(div_x, avail.bottom())],
            Stroke::new(1.0, p.border_subtle),
        );
    }

    // ------------------------------------------------------------------------
    // 左侧固定启动面板（顶部身份 + 居中 3D 像素皮肤预览 + 底部集中实例选择/设置/主启动 CTA）
    // ------------------------------------------------------------------------

    fn draw_home_left_panel(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        left_rect: Rect,
        split: HomeSplitLayout,
        reduced_motion: bool,
    ) {
        let p = self.palette;
        let ppp = ctx.pixels_per_point();
        ui.painter()
            .with_clip_rect(left_rect)
            .rect_filled(left_rect, CornerRadius::ZERO, p.surface);

        let pad_x = split.left_pad_x;
        let pad_y = split.left_pad_y;
        let act_h = widgets::control_size_for_ui(ui).height();
        let sel_h = if split.compact_height { 46.0 } else { 50.0 };
        let cta_h = if split.compact_height { 44.0 } else { 46.0 };
        let dock_top_pad = if split.compact_height { 10.0 } else { 14.0 };
        let dock_gap_a = if split.compact_height { 8.0 } else { 10.0 };
        let dock_gap_b = if split.compact_height { 10.0 } else { 12.0 };

        let wanted_footer_h = if self.instances.is_empty() {
            let empty_copy_h = if split.compact_height { 40.0 } else { 44.0 };
            dock_top_pad + empty_copy_h + 8.0 + 30.0 + dock_gap_b + cta_h + pad_y + 4.0
        } else {
            dock_top_pad + sel_h + dock_gap_a + act_h + dock_gap_b + cta_h + pad_y + 2.0
        };
        let footer_h = wanted_footer_h.min((left_rect.height() * 0.54).max(148.0));
        let split_y = theme::snap_to_pixel(
            (left_rect.bottom() - footer_h).max(left_rect.top() + 80.0),
            ppp,
        );
        let upper_rect = Rect::from_min_max(left_rect.min, pos2(left_rect.right(), split_y));
        let footer_rect = Rect::from_min_max(pos2(left_rect.left(), split_y), left_rect.max);

        let acct_h = if split.compact_height { 46.0 } else { 52.0 };
        let upper_gap = if split.compact_height { 6.0 } else { 10.0 };
        let caption_h = 0.0_f32;
        let upper_bot_pad = if split.compact_height { 6.0 } else { 10.0 };
        let skin_budget = (upper_rect.height() - pad_y - acct_h - upper_gap - caption_h - upper_bot_pad)
            .max(96.0);
        let max_skin_h = if split.compact_height { 196.0 } else { 256.0 };
        let skin_h = (skin_budget - 6.0).clamp(96.0, max_skin_h).floor();
        // Center the compact character stage in the *available upper panel*, not at a fixed y.
        // Its actual size stays capped, so maximizing the window does not stretch the model.
        let stage_top_space = ((skin_budget - skin_h - 4.0) * 0.46).clamp(0.0, 170.0).floor();

        let player_seed: String = match (self.account.mode, self.account.display_name()) {
            (AccountMode::Offline, Some(name)) if !name.trim().is_empty() => name.to_owned(),
            (AccountMode::Microsoft, Some(name))
                if self.account.is_official_signed_in() && !name.trim().is_empty() =>
            {
                name.to_owned()
            }
            _ => "StarTrail".to_owned(),
        };

        // 上半区：精简账号身份 + 居中 3D 像素皮肤舞台（800×520 零滚动完整可见，极矮窗自动安全滚动）
        let mut upper_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(upper_rect)
                .layout(Layout::top_down(Align::LEFT)),
        );
        egui::ScrollArea::vertical()
            .id_salt("home-left-scroll")
            .max_height(upper_rect.height().max(40.0))
            .auto_shrink([false, false])
            .show(&mut upper_ui, |ui| {
                Frame::default()
                    .inner_margin(Margin {
                        left: pad_x as i8,
                        right: pad_x as i8,
                        top: pad_y as i8,
                        bottom: upper_bot_pad as i8,
                    })
                    .show(ui, |ui| {
                        let inner_w = ui.available_width().max(140.0);
                        ui.set_width(inner_w);
                        ui.set_max_width(inner_w);
                        ui.spacing_mut().item_spacing.y = 0.0;

                        // A. 顶部精简账号身份（无灰色外框、无方形头像底板）
                        self.draw_panel_account_identity(ctx, ui, inner_w, acct_h, reduced_motion);

                        ui.add_space(upper_gap + stage_top_space);

                        // B. 居中 Minecraft 3D 默认像素皮肤预览（支持慢转与鼠标交互）
                        let skin=if self.account.mode==AccountMode::Offline {
                            self.account.active_offline.as_ref().and_then(|profile|profile.skin.as_ref())
                        }else{None};
                        self.home.skin_preview.draw_with_skin(
                            ui,&p,skin_h,reduced_motion,player_seed.as_str(),skin,
                        );


                    });
            });

        // 底部固定启动控制坞分割线（轻盈内收细线）
        let line_y = theme::snap_stroke_center(footer_rect.top() + 0.5, ppp);
        ui.painter().with_clip_rect(left_rect).line_segment(
            [
                pos2(left_rect.left() + pad_x, line_y),
                pos2(left_rect.right() - pad_x, line_y),
            ],
            Stroke::new(1.0, p.border_subtle),
        );

        // 下半区：实例选择器 + 实例设置/目录/更多 + 简洁主启动 CTA
        let mut footer_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(footer_rect)
                .layout(Layout::top_down(Align::LEFT)),
        );
        Frame::default()
            .inner_margin(Margin {
                left: pad_x as i8,
                right: pad_x as i8,
                top: dock_top_pad as i8,
                bottom: pad_y as i8,
            })
            .show(&mut footer_ui, |ui| {
                let inner_w = ui.available_width().max(140.0);
                ui.set_width(inner_w);
                ui.set_max_width(inner_w);
                ui.spacing_mut().item_spacing.y = 0.0;

                if self.instances.is_empty() {
                    if let Some(act) = self.draw_panel_empty_instance_dock(
                        ctx,
                        ui,
                        inner_w,
                        split.compact_height,
                        reduced_motion,
                    ) {
                        match act {
                            PanelEmptyAction::Import => {
                                self.page = super::Page::Download;
                            }
                            PanelEmptyAction::Versions => {
                                self.page = super::Page::Versions;
                            }
                        }
                    }
                    ui.add_space(dock_gap_b);
                    if self.draw_panel_cta(
                        ctx,
                        ui,
                        &p,
                        Id::new("home-left-cta-empty"),
                        Icon::Plus,
                        "创建第一个实例",
                        "创建第一个游戏实例并配置 Minecraft 版本与加载器",
                        false,
                        false,
                        true,
                        reduced_motion,
                        inner_w,
                        cta_h,
                    ) {
                        self.dialogs.open_instance_editor(None);
                    }
                } else if let Some(inst) = self
                    .selected()
                    .cloned()
                    .or_else(|| self.instances.first().cloned())
                {
                    self.draw_panel_instance_selector(
                        ctx,
                        ui,
                        &inst,
                        inner_w,
                        sel_h,
                        reduced_motion,
                    );
                    ui.add_space(dock_gap_a);
                    self.draw_panel_instance_actions(
                        ctx,
                        ui,
                        &inst,
                        inner_w,
                        act_h,
                        reduced_motion,
                    );
                    ui.add_space(dock_gap_b);
                    self.draw_panel_hero_cta(
                        ctx,
                        ui,
                        &inst,
                        inner_w,
                        cta_h,
                        reduced_motion,
                    );
                }
            });
    }

    /// 顶部精简账号身份：无灰框与方形头像底板，聚焦玩家昵称、真实账号模式与一键切换入口。
    fn draw_panel_account_identity(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        width: f32,
        height: f32,
        reduced_motion: bool,
    ) {
        let p = self.palette;
        let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
        let hovered = resp.hovered();
        let pressed = resp.is_pointer_button_down_on();
        let hover_t = home_anim(
            ctx,
            Id::new("home-left-acct-hover"),
            hovered,
            reduced_motion,
            ANIM_HOVER_S,
        );
        let press_t = home_anim(
            ctx,
            Id::new("home-left-acct-press"),
            pressed,
            reduced_motion,
            ANIM_PRESS_S,
        );

        let is_official = self.account.is_official_signed_in();
        let is_offline = self.account.mode == AccountMode::Offline;
        let display = match (self.account.mode, self.account.display_name()) {
            (AccountMode::Offline, Some(name)) => name.to_owned(),
            (AccountMode::Offline, None) => "未选择离线档案".into(),
            (AccountMode::Microsoft, Some(name)) if is_official => name.to_owned(),
            _ => "未登录账号".into(),
        };
        let subtitle = if is_offline && self.account.active_offline.is_some() {
            "离线 · 仅单人/离线服"
        } else if self.account_busy() {
            "正在同步账号…"
        } else if is_official {
            "微软正版 · 已登录"
        } else if is_offline {
            "离线 · 请选择档案"
        } else {
            "点击管理账号"
        };
        let dot_color = if self.account_busy() {
            p.accent
        } else if is_official {
            p.ok
        } else if is_offline && self.account.active_offline.is_some() {
            p.accent
        } else {
            p.warn
        };

        let hover_bg = theme::blend(p.surface, p.accent, if p.is_dark { 0.11 } else { 0.06 });
        let press_bg = theme::blend(p.surface, p.accent, if p.is_dark { 0.17 } else { 0.10 });
        let fill = if press_t > 0.01 {
            lerp_color(lerp_color(Color32::TRANSPARENT, hover_bg, hover_t), press_bg, press_t)
        } else if hover_t > 0.01 {
            lerp_color(Color32::TRANSPARENT, hover_bg, hover_t)
        } else {
            Color32::TRANSPARENT
        };
        let radius = p.control_radius();
        let ppp = ctx.pixels_per_point();

        let text_budget = (rect.width() - 28.0).max(48.0);
        let name_font = TextToken::CardTitle.font_id(ctx);
        let sub_font = TextToken::Caption.font_id(ctx);
        let shown_name = widgets::elide_string(ui, &display, name_font.clone(), text_budget);
        let shown_sub = widgets::elide_string(
            ui,
            subtitle,
            sub_font.clone(),
            (text_budget - 14.0).max(36.0),
        );
        let sub_w = ui.fonts_mut(|f| {
            f.layout_no_wrap(shown_sub.clone(), sub_font.clone(), p.muted)
                .size()
                .x
        });

        let painter = ui.painter();
        if fill != Color32::TRANSPARENT {
            painter.rect_filled(rect, radius, fill);
        }
        if resp.has_focus() {
            painter.rect_stroke(
                rect.expand(1.0),
                radius,
                widgets::focus_stroke(&p, &resp),
                StrokeKind::Outside,
            );
        }

        let cx = theme::snap_to_pixel(rect.center().x, ppp);
        let name_y = theme::snap_to_pixel(rect.center().y - 9.0, ppp);
        let sub_y = theme::snap_to_pixel(rect.center().y + 9.5, ppp);
        let name_col = if hovered || pressed {
            theme::readable_on(p.surface, p.accent)
        } else {
            p.text
        };
        painter.text(pos2(cx, name_y), Align2::CENTER_CENTER, &shown_name, name_font, name_col);

        let dot_r = 3.0_f32;
        let sub_total_w = dot_r * 2.0 + 6.0 + sub_w;
        let sub_start_x = theme::snap_to_pixel(cx - sub_total_w * 0.5, ppp);
        painter.circle_filled(pos2(sub_start_x + dot_r, sub_y), dot_r, dot_color);
        painter.text(
            pos2(sub_start_x + dot_r * 2.0 + 6.0, sub_y),
            Align2::LEFT_CENTER,
            &shown_sub,
            sub_font,
            p.muted,
        );

        // 仅悬停或聚焦时轻柔浮现切换箭头，保持静息零噪声
        if hover_t > 0.05 || resp.has_focus() {
            let chev_x = theme::snap_to_pixel(rect.right() - 10.0, ppp);
            let chev_y = theme::snap_to_pixel(rect.center().y, ppp);
            let chev_col = premul_scale(p.accent, hover_t.max(if resp.has_focus() { 1.0 } else { 0.0 }));
            painter.line_segment(
                [pos2(chev_x - 2.2, chev_y - 3.6), pos2(chev_x + 1.8, chev_y)],
                Stroke::new(1.4, chev_col),
            );
            painter.line_segment(
                [pos2(chev_x + 1.8, chev_y), pos2(chev_x - 2.2, chev_y + 3.6)],
                Stroke::new(1.4, chev_col),
            );
        }

        let accessible = format!("账号中心：{display}（{subtitle}）");
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, accessible.clone()));
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        if resp.clicked() {
            self.dialogs.account_center = true;
        }
        let tip = if shown_name != display || shown_sub != subtitle {
            format!("{display}\n{subtitle}\n点击打开账号中心")
        } else {
            "点击打开账号中心（切换正版 / 离线档案）".into()
        };
        let _ = resp.on_hover_text(tip);
    }

    fn draw_panel_empty_instance_dock(
        &self,
        ctx: &egui::Context,
        ui: &mut Ui,
        width: f32,
        compact: bool,
        reduced_motion: bool,
    ) -> Option<PanelEmptyAction> {
        let p = self.palette;
        let mut action = None;
        let ppp = ctx.pixels_per_point();

        ui.horizontal(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.x = 10.0;
            let (ir, _) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
            paint_pixel_game_icon(ui.painter(), ir, LoaderType::Vanilla, None, &p, ppp);
            let tw = (width - 36.0).max(80.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(TextToken::BodyStrong.layout_job(ctx, "还没有游戏实例", p.text, tw));
                ui.label(
                    TextToken::Caption.layout_job(
                        ctx,
                        if compact {
                            "新建实例或导入整合包"
                        } else {
                            "创建实例或导入整合包即可开始"
                        },
                        p.muted,
                        tw,
                    ),
                );
            });
        });

        ui.add_space(8.0);
        let gap = 6.0_f32;
        let btn_w = ((width - gap) * 0.5).floor().max(64.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            if draw_panel_quiet_action_btn(
                ctx,
                ui,
                &p,
                Id::new("home-left-empty-import"),
                Icon::Import,
                "导入整合包",
                "前往下载中心导入整合包",
                true,
                reduced_motion,
                btn_w,
                30.0,
            ) {
                action = Some(PanelEmptyAction::Import);
            }
            if draw_panel_quiet_action_btn(
                ctx,
                ui,
                &p,
                Id::new("home-left-empty-versions"),
                Icon::Versions,
                "官方版本",
                "浏览与安装官方版本",
                true,
                reduced_motion,
                btn_w,
                30.0,
            ) {
                action = Some(PanelEmptyAction::Versions);
            }
        });
        action
    }

    #[allow(deprecated)]
    fn draw_panel_instance_selector(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        inst: &Instance,
        width: f32,
        height: f32,
        reduced_motion: bool,
    ) {
        let p = self.palette;
        let state_id = Id::new(HOME_INSTANCE_POPUP_KEY);
        let this_id = Id::new("startrail-home-instance-dropdown");
        let is_open =
            ctx.memory(|m| m.data.get_temp::<Option<Id>>(state_id).flatten() == Some(this_id));

        let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
        let hovered = resp.hovered();
        let pressed = resp.is_pointer_button_down_on();
        let hover_t = home_anim(
            ctx,
            this_id.with("sel-hover"),
            hovered || is_open,
            reduced_motion,
            ANIM_HOVER_S,
        );
        let press_t = home_anim(
            ctx,
            this_id.with("sel-press"),
            pressed,
            reduced_motion,
            ANIM_PRESS_S,
        );

        let running = self.is_running(&inst.id);
        let exit_err = self.instance_recent_exit_error(&inst.id);
        let installed = instance_installed(&self.installed_versions, inst);
        let custom_accent = theme::parse_hex_accent(&inst.accent);

        let rest_fill = if p.is_dark {
            theme::blend(p.surface, p.surface_alt, 0.55)
        } else {
            theme::blend(p.surface, p.bg, 0.72)
        };
        let hover_fill = theme::blend(rest_fill, p.accent, if p.is_dark { 0.10 } else { 0.06 });
        let press_fill = theme::blend(rest_fill, p.accent, if p.is_dark { 0.16 } else { 0.10 });
        let fill = lerp_color(lerp_color(rest_fill, hover_fill, hover_t), press_fill, press_t);
        let border = if is_open {
            Stroke::new(1.2, p.accent)
        } else if hover_t > 0.05 || press_t > 0.05 {
            Stroke::new(1.0, lerp_color(Color32::TRANSPARENT, p.control_border_selected(), hover_t.max(press_t)))
        } else {
            Stroke::NONE
        };
        let radius = p.control_radius();
        let ppp = ctx.pixels_per_point();

        let emb_side = 26.0_f32;
        let emb_rect = Rect::from_min_size(
            pos2(
                theme::snap_to_pixel(rect.left() + 10.0, ppp),
                theme::snap_to_pixel(rect.center().y - emb_side * 0.5, ppp),
            ),
            vec2(emb_side, emb_side),
        );
        let text_left = emb_rect.right() + 10.0;
        let chev_reserve = 24.0_f32;
        let text_budget = (rect.right() - text_left - chev_reserve).max(40.0);

        let title_font = TextToken::BodyStrong.font_id(ctx);
        let spec_font = TextToken::Caption.font_id(ctx);
        let shown_name = widgets::elide_string(ui, &inst.name, title_font.clone(), text_budget);
        let status_dot = if running {
            p.ok
        } else if exit_err.is_some() {
            p.danger
        } else if !installed {
            p.warn
        } else {
            theme::blend(p.faint, p.ok, 0.70)
        };
        let sub_line = format!("MC {} · {}", inst.version_id, loader_label(inst.loader));
        let shown_sub = widgets::elide_string(
            ui,
            &sub_line,
            spec_font.clone(),
            (text_budget - 10.0).max(28.0),
        );

        let painter = ui.painter();
        painter.rect_filled(rect, radius, fill);
        if border != Stroke::NONE {
            painter.rect_stroke(rect, radius, border, StrokeKind::Inside);
        }
        if resp.has_focus() {
            painter.rect_stroke(
                rect.expand(1.5),
                radius,
                widgets::focus_stroke(&p, &resp),
                StrokeKind::Outside,
            );
        }

        paint_pixel_game_icon(painter, emb_rect, inst.loader, custom_accent, &p, ppp);

        let name_y = theme::snap_to_pixel(rect.center().y - 8.0, ppp);
        let sub_y = theme::snap_to_pixel(rect.center().y + 8.5, ppp);
        painter.text(pos2(text_left, name_y), Align2::LEFT_CENTER, &shown_name, title_font, p.text);
        painter.circle_filled(pos2(text_left + 3.0, sub_y), 2.6, status_dot);
        painter.text(
            pos2(text_left + 10.0, sub_y),
            Align2::LEFT_CENTER,
            &shown_sub,
            spec_font,
            p.muted,
        );

        let chev_col = if is_open {
            p.accent
        } else if hovered {
            p.text
        } else {
            p.muted
        };
        paint_panel_chevron(painter, pos2(rect.right() - 13.0, rect.center().y), is_open, chev_col, ppp);

        let accessible = format!("切换游戏实例：{}（{}）", inst.name, sub_line);
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, accessible.clone()));
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

        let key_open = resp.has_focus()
            && !is_open
            && ctx.input(|i| i.key_pressed(Key::ArrowUp) || i.key_pressed(Key::ArrowDown));
        if resp.clicked() || key_open {
            ctx.memory_mut(|m| {
                if is_open {
                    m.data.insert_temp::<Option<Id>>(state_id, None);
                } else {
                    m.data.insert_temp::<Option<Id>>(state_id, Some(this_id));
                }
            });
            ctx.request_repaint();
            return;
        }
        if !is_open {
            if shown_name != inst.name || shown_sub != sub_line {
                let _ = resp.on_hover_text(format!("{}\n{}", inst.name, sub_line));
            }
            return;
        }

        // 弹出全部实例选择菜单（位于面板下方时优先向上/右侧展开，贴合视口边界）
        let screen = ctx.content_rect();
        let menu_w = rect
            .width()
            .clamp(244.0, 320.0)
            .min((screen.width() - 16.0).max(180.0));
        let header_h = 30.0_f32;
        let row_h = 44.0_f32;
        let raw_list_h = self.instances.len() as f32 * row_h
            + self.instances.len().saturating_sub(1) as f32 * 4.0;
        let space_above = (rect.top() - screen.top() - 14.0).max(0.0);
        let space_below = (screen.bottom() - rect.bottom() - 14.0).max(0.0);
        let (x, y, max_list_h) = if space_above >= 140.0 {
            let max_lh = (space_above - header_h - 32.0).clamp(80.0, 280.0);
            let est_h = 16.0 + header_h + 10.0 + raw_list_h.min(max_lh);
            let px = rect.left().clamp(
                screen.left() + 8.0,
                (screen.right() - menu_w - 8.0).max(screen.left() + 8.0),
            );
            let py = (rect.top() - est_h - 6.0).max(screen.top() + 8.0);
            (px, py, max_lh)
        } else if space_below >= 132.0 {
            let max_lh = (space_below - header_h - 32.0).clamp(80.0, 280.0);
            let px = rect.left().clamp(
                screen.left() + 8.0,
                (screen.right() - menu_w - 8.0).max(screen.left() + 8.0),
            );
            (px, rect.bottom() + 6.0, max_lh)
        } else {
            let max_lh = (screen.height() - header_h - 56.0).clamp(80.0, 260.0);
            let est_h = 16.0 + header_h + 16.0 + raw_list_h.min(max_lh);
            let px = (rect.right() + 10.0).min((screen.right() - menu_w - 8.0).max(screen.left() + 8.0));
            let py = rect.top().clamp(
                screen.top() + 8.0,
                (screen.bottom() - est_h - 8.0).max(screen.top() + 8.0),
            );
            (px, py, max_lh)
        };

        let mut chosen_id: Option<String> = None;
        let mut create_new = false;
        let mut target_focus: Option<Id> = None;
        let mut any_item_focused = false;
        let current_id = self.selected_instance.as_deref().unwrap_or(inst.id.as_str());
        let inner_r = p.compact_radius();

        let area_resp = egui::Area::new(this_id.with("popup"))
            .fixed_pos(pos2(x, y))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                Frame::default()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0, if p.is_dark { p.border } else { p.border_subtle }))
                    .corner_radius(p.card_radius())
                    .inner_margin(Margin::same(8))
                    .shadow(Shadow {
                        offset: [0, 8],
                        blur: 22,
                        spread: 0,
                        color: Color32::from_black_alpha(if p.is_dark { 108 } else { 36 }),
                    })
                    .show(ui, |ui| {
                        let content_w = (menu_w - 16.0).max(160.0);
                        ui.set_width(content_w);

                        ui.allocate_ui_with_layout(
                            vec2(content_w, header_h),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.label(
                                    TextToken::Badge
                                        .rich_text(ctx, format!("选择实例 ({})", self.instances.len()))
                                        .color(p.muted),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if icons::quiet_button(ui, Icon::Plus, "新建实例", &p, true) {
                                        create_new = true;
                                    }
                                });
                            },
                        );
                        ui.add_space(4.0);
                        widgets::hairline(ui, &p);
                        ui.add_space(4.0);

                        egui::ScrollArea::vertical()
                            .id_salt(this_id.with("scroll"))
                            .max_height(max_list_h)
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 4.0;
                                for item in &self.instances {
                                    let is_selected = item.id == current_id;
                                    let item_running = self.is_running(&item.id);
                                    let item_installed =
                                        instance_installed(&self.installed_versions, item);
                                    let item_accent = theme::parse_hex_accent(&item.accent);

                                    let (r, b) = ui.allocate_exact_size(
                                        vec2(ui.available_width(), row_h),
                                        Sense::click(),
                                    );
                                    if b.has_focus() {
                                        any_item_focused = true;
                                    }
                                    if is_selected || target_focus.is_none() {
                                        target_focus = Some(b.id);
                                    }
                                    let item_pressed = b.is_pointer_button_down_on();
                                    let item_hover_t = home_anim(
                                        ctx,
                                        this_id.with(("item-hover", &item.id)),
                                        b.hovered(),
                                        reduced_motion,
                                        ANIM_HOVER_S,
                                    );
                                    let item_press_t = home_anim(
                                        ctx,
                                        this_id.with(("item-press", &item.id)),
                                        item_pressed,
                                        reduced_motion,
                                        ANIM_PRESS_S,
                                    );
                                    let item_select_t = home_anim(
                                        ctx,
                                        this_id.with(("item-select", &item.id)),
                                        is_selected,
                                        reduced_motion,
                                        ANIM_SELECT_S,
                                    );
                                    let unselected_fill = lerp_color(
                                        lerp_color(Color32::TRANSPARENT, p.control_hover(), item_hover_t),
                                        p.control_pressed(),
                                        item_press_t,
                                    );
                                    let selected_fill = lerp_color(
                                        lerp_color(p.accent_soft, p.accent_soft_hover(), item_hover_t),
                                        p.accent_soft_pressed(),
                                        item_press_t,
                                    );
                                    let row_fill = lerp_color(unselected_fill, selected_fill, item_select_t);
                                    let effective_bg = if item_select_t > 0.01 || item_hover_t > 0.01 || item_press_t > 0.01 {
                                        let a = row_fill.a() as f32 / 255.0;
                                        let ch = |fg: u8, bg: u8| {
                                            (fg as f32 + (1.0 - a) * bg as f32).round().clamp(0.0, 255.0) as u8
                                        };
                                        Color32::from_rgb(
                                            ch(row_fill.r(), p.surface.r()),
                                            ch(row_fill.g(), p.surface.g()),
                                            ch(row_fill.b(), p.surface.b()),
                                        )
                                    } else {
                                        p.surface
                                    };
                                    let name_col = if is_selected {
                                        if b.hovered() || item_pressed {
                                            theme::readable_text_on(effective_bg)
                                        } else {
                                            theme::readable_on(effective_bg, p.accent_soft_text)
                                        }
                                    } else {
                                        theme::readable_on(effective_bg, p.text)
                                    };
                                    let sub_col = if is_selected {
                                        theme::readable_on(effective_bg, p.muted)
                                    } else {
                                        p.muted
                                    };

                                    let er = Rect::from_min_size(
                                        pos2(
                                            theme::snap_to_pixel(r.left() + 8.0, ppp),
                                            theme::snap_to_pixel(r.center().y - 11.0, ppp),
                                        ),
                                        vec2(22.0, 22.0),
                                    );
                                    let tx = er.right() + 9.0;
                                    let right_reserve = if is_selected { 26.0 } else { 10.0 };
                                    let budget = (r.right() - tx - right_reserve).max(40.0);
                                    let nf = TextToken::BodyStrong.font_id(ctx);
                                    let sf = TextToken::Caption.font_id(ctx);
                                    let shown_n = widgets::elide_string(ui, &item.name, nf.clone(), budget);
                                    let st_lbl = if item_running {
                                        "运行中"
                                    } else if !item_installed {
                                        "未安装"
                                    } else {
                                        "已就绪"
                                    };
                                    let st_dot = if item_running {
                                        p.ok
                                    } else if !item_installed {
                                        p.warn
                                    } else {
                                        theme::blend(p.faint, p.ok, 0.60)
                                    };
                                    let sub_str = format!(
                                        "{} · {} · {}",
                                        item.version_id,
                                        loader_label(item.loader),
                                        st_lbl
                                    );
                                    let shown_s = widgets::elide_string(
                                        ui,
                                        &sub_str,
                                        sf.clone(),
                                        (budget - 10.0).max(24.0),
                                    );

                                    let pnt = ui.painter();
                                    if row_fill != Color32::TRANSPARENT {
                                        pnt.rect_filled(r, inner_r, row_fill);
                                    }
                                    if b.has_focus() {
                                        pnt.rect_stroke(
                                            r,
                                            inner_r,
                                            widgets::focus_stroke(&p, &b),
                                            StrokeKind::Inside,
                                        );
                                    }
                                    paint_pixel_game_icon(pnt, er, item.loader, item_accent, &p, ppp);
                                    pnt.text(
                                        pos2(tx, theme::snap_to_pixel(r.center().y - 7.5, ppp)),
                                        Align2::LEFT_CENTER,
                                        shown_n,
                                        nf,
                                        name_col,
                                    );
                                    let sy = theme::snap_to_pixel(r.center().y + 8.0, ppp);
                                    pnt.circle_filled(pos2(tx + 3.0, sy), 2.5, st_dot);
                                    pnt.text(pos2(tx + 9.0, sy), Align2::LEFT_CENTER, shown_s, sf, sub_col);
                                    if is_selected {
                                        let cr = Rect::from_min_size(
                                            pos2(
                                                r.right() - 20.0,
                                                theme::snap_to_pixel(r.center().y - 6.0, ppp),
                                            ),
                                            vec2(12.0, 12.0),
                                        );
                                        icons::paint(pnt, cr, Icon::Check, name_col);
                                    }

                                    b.widget_info(|| {
                                        WidgetInfo::labeled(
                                            Role::Button,
                                            true,
                                            format!("选择实例 {}（{}）", item.name, sub_str),
                                        )
                                    });
                                    if b.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                                        chosen_id = Some(item.id.clone());
                                    }
                                }
                            });
                    });
            });

        if resp.has_focus() && !any_item_focused {
            if let Some(id) = target_focus {
                ctx.memory_mut(|m| m.request_focus(id));
            }
        }

        let esc = ctx.input(|i| i.key_pressed(Key::Escape));
        let clicked_outside = ctx.input(|i| {
            i.pointer.any_pressed()
                && i.pointer.interact_pos().is_some_and(|pos| {
                    !area_resp.response.rect.contains(pos) && !rect.contains(pos)
                })
        });

        if chosen_id.is_some() || create_new || esc || clicked_outside {
            ctx.memory_mut(|m| m.data.insert_temp::<Option<Id>>(state_id, None));
        }
        if esc && chosen_id.is_none() && !create_new {
            resp.request_focus();
        }
        if let Some(id) = chosen_id {
            self.select_instance(ctx, &id);
        } else if create_new {
            self.dialogs.open_instance_editor(None);
        }
    }

    /// 底部轻量化实例设置与上下文操作行：收拢技术参数至「实例设置」，保留目录与更多上下文操作。
    fn draw_panel_instance_actions(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        inst: &Instance,
        width: f32,
        btn_h: f32,
        reduced_motion: bool,
    ) {
        let p = self.palette;
        let installed = instance_installed(&self.installed_versions, inst);
        let gap = 6.0_f32;
        let dir_w = 66.0_f32;
        let settings_w = (width - dir_w - btn_h - gap * 2.0).floor().max(84.0);

        ui.horizontal(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.x = gap;

            if draw_panel_quiet_action_btn(
                ctx,
                ui,
                &p,
                Id::new("home-left-edit-inst"),
                Icon::Sliders,
                "实例设置",
                "编辑当前实例的版本、加载器、内存、Java 与目录设置",
                true,
                reduced_motion,
                settings_w,
                btn_h,
            ) {
                self.dialogs.open_instance_editor(Some(inst));
            }
            if draw_panel_quiet_action_btn(
                ctx,
                ui,
                &p,
                Id::new("home-left-open-dir"),
                Icon::Folder,
                "目录",
                "打开实例游戏目录",
                !self.busy(RequestKind::OpenLocal),
                reduced_motion,
                dir_w,
                btn_h,
            ) {
                self.open_instance_dir(ctx, &inst.id);
            }

            let mut menu_items = vec![
                MenuAction {
                    id: "new",
                    icon: Icon::Plus,
                    label: "新建实例",
                    danger: false,
                    enabled: true,
                },
                MenuAction {
                    id: "clone",
                    icon: Icon::CloneIcon,
                    label: "克隆实例",
                    danger: false,
                    enabled: true,
                },
            ];
            if !installed {
                menu_items.push(MenuAction {
                    id: "install",
                    icon: Icon::Download,
                    label: "安装游戏与加载器",
                    danger: false,
                    enabled: !self.busy(RequestKind::VersionInstall),
                });
            }
            menu_items.push(MenuAction {
                id: "instances",
                icon: Icon::Cube,
                label: "管理全部实例",
                danger: false,
                enabled: true,
            });
            menu_items.push(MenuAction {
                id: "versions",
                icon: Icon::Versions,
                label: "浏览官方版本",
                danger: false,
                enabled: true,
            });
            menu_items.push(MenuAction {
                id: "delete",
                icon: Icon::Trash,
                label: "删除实例",
                danger: true,
                enabled: true,
            });

            if let Some(action) = widgets::overflow_menu_accessible(
                ui,
                &p,
                "home-panel-more-menu",
                "",
                "更多实例操作",
                &menu_items,
            ) {
                match action {
                    "new" => self.dialogs.open_instance_editor(None),
                    "clone" => self.dialogs.open_clone(inst.id.clone(), inst.name.clone()),
                    "install" => self.install_for_instance(ctx, inst),
                    "instances" => self.page = super::Page::Instances,
                    "versions" => self.page = super::Page::Versions,
                    "delete" => {
                        self.dialogs.open_delete_instance(inst.id.clone(), inst.name.clone())
                    }
                    _ => {}
                }
            }
        });
    }

    fn draw_panel_hero_cta(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        inst: &Instance,
        width: f32,
        cta_h: f32,
        reduced_motion: bool,
    ) {
        let p = self.palette;
        let step = self.hero_action(inst);
        let busy = self.hero_busy();
        let enabled = !busy;
        let ready = account_ready(
            self.account.mode,
            self.account.active_offline.is_some(),
            self.account.is_official_signed_in(),
        );
        let client_id_ok = ms_client_id_configured(&self.settings.microsoft_client_id);
        let full_hint = if busy {
            "正在执行操作，请稍候…".to_owned()
        } else {
            step.hint(
                self.account.mode,
                ready,
                client_id_ok,
                self.account.display_name(),
            )
        };

        if self.draw_panel_cta(
            ctx,
            ui,
            &p,
            Id::new("home-left-cta-primary"),
            step.icon(),
            step.label(),
            &full_hint,
            step == HeroAction::Stop,
            step.needs_attention(),
            enabled,
            reduced_motion,
            width,
            cta_h,
        ) {
            match step {
                HeroAction::Stop => self.stop_instance(ctx, &inst.id),
                HeroAction::Install => self.install_for_instance(ctx, inst),
                HeroAction::ConfigClientId => {
                    self.page = super::Page::Settings;
                }
                HeroAction::SelectOffline | HeroAction::Login => {
                    self.dialogs.account_center = true;
                }
                HeroAction::Launch => self.launch_instance(ctx, inst),
            }
        }
    }

    /// 简洁利落的单一主启动 CTA：纯色主题锚点 + 轻盈高光 + 200ms 顺滑悬停，详尽说明收敛至悬停提示。
    #[allow(clippy::too_many_arguments)]
    fn draw_panel_cta(
        &self,
        ctx: &egui::Context,
        ui: &mut Ui,
        p: &Palette,
        anim_id: Id,
        kind: Icon,
        heading: &str,
        tooltip: &str,
        danger_mode: bool,
        attention_mode: bool,
        enabled: bool,
        reduced_motion: bool,
        width: f32,
        height: f32,
    ) -> bool {
        let effective = enabled && ui.is_enabled();
        let sense = if effective { Sense::click() } else { Sense::hover() };
        let (rect, resp) = ui.allocate_exact_size(vec2(width, height), sense);
        let hovered = effective && resp.hovered();
        let pressed = effective && resp.is_pointer_button_down_on();
        let hover_t = home_anim(ctx, anim_id.with("hover"), hovered, reduced_motion, ANIM_CTA_S);
        let press_t = home_anim(ctx, anim_id.with("press"), pressed, reduced_motion, ANIM_PRESS_S);

        let (base_fill, hover_fill, press_fill) = if danger_mode {
            (p.danger, p.danger_hover(), p.danger_pressed())
        } else {
            (p.accent, p.accent_hover, p.accent_pressed())
        };
        let fill = if !effective {
            p.control_disabled_bg()
        } else {
            lerp_color(lerp_color(base_fill, hover_fill, hover_t), press_fill, press_t)
        };
        let fg = if !effective {
            p.faint
        } else {
            theme::readable_text_on(fill)
        };

        let radius = if p.radius <= 0.5 {
            CornerRadius::same(0)
        } else {
            CornerRadius::same(p.radius.clamp(6.0, 12.0).round() as u8)
        };
        let icon_s = 16.0_f32;
        let gap = 8.0_f32;
        let pad_x = 14.0_f32;
        let text_budget = (rect.width() - pad_x * 2.0 - icon_s - gap).max(24.0);
        let head_font = TextToken::CardTitle.font_id(ctx);
        let head_shown = widgets::elide_string(ui, heading, head_font.clone(), text_budget);
        let head_w = ui.fonts_mut(|f| {
            f.layout_no_wrap(head_shown.clone(), head_font.clone(), fg)
                .size()
                .x
        });
        let content_w = icon_s + gap + head_w;
        let ppp = ctx.pixels_per_point();
        let start_x = theme::snap_to_pixel(
            (rect.center().x - content_w * 0.5).max(rect.left() + pad_x),
            ppp,
        );
        let cy = theme::snap_to_pixel(rect.center().y, ppp);
        let icon_r = Rect::from_min_size(
            pos2(start_x, theme::snap_to_pixel(cy - icon_s * 0.5, ppp)),
            vec2(icon_s, icon_s),
        );
        let text_x = icon_r.right() + gap;

        let painter = ui.painter();
        painter.rect_filled(rect, radius, fill);
        if !effective {
            painter.rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, p.control_disabled_border()),
                StrokeKind::Inside,
            );
        } else {
            let inset = (radius.nw as f32).max(4.0).min(rect.width() * 0.25);
            let hy = theme::snap_stroke_center(rect.top() + 1.0, ppp);
            painter.line_segment(
                [pos2(rect.left() + inset, hy), pos2(rect.right() - inset, hy)],
                Stroke::new(
                    1.0,
                    Color32::from_rgba_unmultiplied(255, 255, 255, if p.is_dark { 42 } else { 58 }),
                ),
            );
            if attention_mode {
                let dot_c = pos2(rect.right() - 10.0, rect.top() + 10.0);
                painter.circle_filled(dot_c, 3.0, theme::readable_on(fill, p.warn));
            }
        }
        if resp.has_focus() {
            painter.rect_stroke(
                rect.expand(1.5),
                radius,
                widgets::focus_stroke(p, &resp),
                StrokeKind::Outside,
            );
        }

        icons::paint_styled(painter, icon_r, kind, fg, icons::IconStyle::Filled);
        painter.text(pos2(text_x, cy), Align2::LEFT_CENTER, &head_shown, head_font, fg);

        resp.widget_info(|| WidgetInfo::labeled(Role::Button, effective, heading.to_owned()));
        let resp = if effective {
            resp.on_hover_cursor(CursorIcon::PointingHand)
        } else {
            resp
        };
        let clicked = effective && resp.clicked();
        if !tooltip.is_empty() {
            let _ = resp.on_hover_text(tooltip);
        } else if head_shown != heading {
            let _ = resp.on_hover_text(heading);
        }
        clicked
    }

    // ------------------------------------------------------------------------
    // 右侧独立滚动自定义主页（问候页眉 + 自定义菜单 + 空闲隐藏任务 + 最近游玩 + 游戏资讯 + 公告 + 自定义内容）
    // ------------------------------------------------------------------------

    fn draw_home_right_panel(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        right_rect: Rect,
        split: HomeSplitLayout,
        reduced_motion: bool,
    ) {
        let has_wallpaper = self.paint_right_panel_backdrop(ctx, ui.painter(), right_rect);

        let mut right_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(right_rect)
                .layout(Layout::top_down(Align::LEFT)),
        );

        let mut customize_btn_rect = Rect::NOTHING;
        let mut toggled_customize_this_frame = false;

        egui::ScrollArea::vertical()
            .id_salt("home-right-scroll")
            .max_height(right_rect.height().max(40.0))
            .auto_shrink([false, false])
            .show(&mut right_ui, |ui| {
                Frame::default()
                    .inner_margin(Margin::symmetric(
                        split.right_pad_x as i8,
                        split.right_pad_y as i8,
                    ))
                    .show(ui, |ui| {
                        let net_w = ui.available_width().max(180.0);
                        let content_w = net_w.min(MAX_HOME_RIGHT_CONTENT_W);
                        // Center in normal windows, cap the inset when maximized to avoid a
                        // detached column floating hundreds of pixels away from the launch panel.
                        let extra_left = ((net_w - content_w) * 0.5).clamp(0.0, 160.0).floor();

                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            if extra_left > 0.5 {
                                ui.add_space(extra_left);
                            }
                            ui.allocate_ui_with_layout(
                                vec2(content_w, 0.0),
                                Layout::top_down(Align::LEFT),
                                |ui| {
                                    ui.set_width(content_w);
                                    ui.set_max_width(content_w);
                                    ui.spacing_mut().item_spacing.y = 0.0;

                                    let (btn_rect, clicked) = self.draw_right_header(
                                        ctx,
                                        ui,
                                        content_w,
                                        has_wallpaper,
                                        reduced_motion,
                                    );
                                    customize_btn_rect = btn_rect;
                                    toggled_customize_this_frame = clicked;

                                    let section_gap = if split.compact_height { 14.0 } else { 20.0 };
                                    ui.add_space(section_gap);

                                    let sections = self.settings.home_sections;
                                    let active_tasks = if sections.tasks {
                                        visible_home_tasks(&self.tasks, 3)
                                    } else {
                                        Vec::new()
                                    };
                                    let mut shown_any = false;

                                    // 1) 任务动态：仅在有进行中/排队中/异常任务时展示，空闲完全隐藏
                                    if !active_tasks.is_empty() {
                                        self.draw_right_tasks_section(
                                            ctx,
                                            ui,
                                            content_w,
                                            &active_tasks,
                                            reduced_motion,
                                        );
                                        shown_any = true;
                                    }

                                    // 2) 最近游玩：仅展示真实有游玩记录的实例，未游玩时呈简洁有用空态
                                    if sections.recent_instances {
                                        if shown_any {
                                            ui.add_space(section_gap);
                                        }
                                        self.draw_right_recent_playing_section(
                                            ctx,
                                            ui,
                                            content_w,
                                            reduced_motion,
                                        );
                                        shown_any = true;
                                    }

                                    // 3) 游戏资讯 + 启动器公告：宽屏并排成轻盈双栏杂志感，窄屏自动堆叠
                                    if sections.game_news && sections.announcements && content_w >= 660.0 {
                                        if shown_any {
                                            ui.add_space(section_gap);
                                        }
                                        let col_gap = 16.0_f32;
                                        let news_w = ((content_w - col_gap) * 0.58).floor().max(260.0);
                                        let ann_w = (content_w - col_gap - news_w).max(220.0);
                                        ui.horizontal_top(|ui| {
                                            ui.spacing_mut().item_spacing.x = 0.0;
                                            ui.allocate_ui_with_layout(
                                                vec2(news_w, 0.0),
                                                Layout::top_down(Align::LEFT),
                                                |ui| {
                                                    ui.set_width(news_w);
                                                    ui.set_max_width(news_w);
                                                    self.draw_right_game_news_section(
                                                        ctx,
                                                        ui,
                                                        news_w,
                                                        reduced_motion,
                                                    );
                                                },
                                            );
                                            ui.add_space(col_gap);
                                            ui.allocate_ui_with_layout(
                                                vec2(ann_w, 0.0),
                                                Layout::top_down(Align::LEFT),
                                                |ui| {
                                                    ui.set_width(ann_w);
                                                    ui.set_max_width(ann_w);
                                                    self.draw_right_announcements_section(
                                                        ctx,
                                                        ui,
                                                        ann_w,
                                                        reduced_motion,
                                                    );
                                                },
                                            );
                                        });
                                        shown_any = true;
                                    } else {
                                        if sections.game_news {
                                            if shown_any {
                                                ui.add_space(section_gap);
                                            }
                                            self.draw_right_game_news_section(
                                                ctx,
                                                ui,
                                                content_w,
                                                reduced_motion,
                                            );
                                            shown_any = true;
                                        }
                                        if sections.announcements {
                                            if shown_any {
                                                ui.add_space(section_gap);
                                            }
                                            self.draw_right_announcements_section(
                                                ctx,
                                                ui,
                                                content_w,
                                                reduced_motion,
                                            );
                                            shown_any = true;
                                        }
                                    }

                                    // 4) 本地纯文本自定义内容（默认关闭，用户可按需开启并显式保存）
                                    if sections.custom_content {
                                        if shown_any {
                                            ui.add_space(section_gap);
                                        }
                                        self.draw_right_custom_content_section(
                                            ctx,
                                            ui,
                                            content_w,
                                            reduced_motion,
                                        );
                                        shown_any = true;
                                    }

                                    // 5) 所有可见模块均已隐藏（或仅开启任务动态且当前空闲）
                                    if !shown_any {
                                        let open_pop = self.draw_right_all_hidden_empty(
                                            ctx,
                                            ui,
                                            content_w,
                                            sections.tasks,
                                            reduced_motion,
                                        );
                                        if open_pop {
                                            self.home.customize_open = true;
                                            self.home.sections_draft =
                                                Some(self.settings.home_sections);
                                            toggled_customize_this_frame = true;
                                            ctx.request_repaint();
                                        }
                                    }
                                },
                            );
                        });
                    });
            });

        if self.home.customize_open && !toggled_customize_this_frame {
            self.draw_home_customize_popover(ctx, customize_btn_rect, reduced_motion);
        }
    }

    fn draw_right_header(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        width: f32,
        has_wallpaper: bool,
        reduced_motion: bool,
    ) -> (Rect, bool) {
        let p = self.palette;
        let active_name = match (self.account.mode, self.account.display_name()) {
            (AccountMode::Offline, Some(name)) if !name.trim().is_empty() => Some(name.to_owned()),
            (AccountMode::Microsoft, Some(name))
                if self.account.is_official_signed_in() && !name.trim().is_empty() =>
            {
                Some(name.to_owned())
            }
            _ => None,
        };
        let greeting_title = match active_name {
            Some(name) => format!("欢迎回来，{name}"),
            None => "星轨主页".to_owned(),
        };
        let saving_any = (self.home.sections_pending.is_some()
            || self.home.custom_text_pending.is_some())
            && self.busy(RequestKind::SettingsSave);
        let is_open = self.home.customize_open;

        let mut btn_rect = Rect::NOTHING;
        let mut clicked = false;

        let draw_inner = |ui: &mut Ui, inner_w: f32, btn_rect: &mut Rect, clicked: &mut bool| {
            let btn_reserve = if saving_any { 164.0 } else { 114.0 };
            let title_w = (inner_w - btn_reserve - 12.0)
                .max(60.0)
                .min((inner_w - 110.0).max(48.0));
            ui.allocate_ui_with_layout(
                vec2(inner_w, 30.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_width(inner_w);
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.allocate_ui_with_layout(
                        vec2(title_w, 30.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.set_width(title_w);
                            ui.set_max_width(title_w);
                            let title_font = TextToken::PageTitle.font_id(ctx);
                            let shown_title =
                                widgets::elide_string(ui, &greeting_title, title_font, title_w);
                            let t_lbl = ui.label(
                                TextToken::PageTitle
                                    .rich_text(ctx, &shown_title)
                                    .color(p.text),
                            );
                            if shown_title != greeting_title {
                                let _ = t_lbl.on_hover_text(&greeting_title);
                            }
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let (r, c) = draw_customize_trigger_btn(
                            ctx,
                            ui,
                            &p,
                            is_open,
                            reduced_motion,
                        );
                        *btn_rect = r;
                        *clicked = c;
                        if saving_any {
                            ui.label(
                                TextToken::Caption
                                    .rich_text(ctx, "保存中…")
                                    .color(theme::readable_on(p.bg, p.accent)),
                            );
                        }
                    });
                },
            );
        };

        if has_wallpaper {
            light_home_card(&p)
                .inner_margin(Margin::symmetric(16, 10))
                .show(ui, |ui| {
                    let inner_w = (width - 32.0).max(140.0);
                    ui.set_width(inner_w);
                    draw_inner(ui, inner_w, &mut btn_rect, &mut clicked);
                });
        } else {
            draw_inner(ui, width, &mut btn_rect, &mut clicked);
        }

        if clicked {
            self.home.customize_open = !self.home.customize_open;
            if self.home.customize_open {
                self.home.sections_draft = Some(self.settings.home_sections);
            }
            ctx.request_repaint();
        }
        (btn_rect, clicked)
    }

    fn draw_home_customize_popover(
        &mut self,
        ctx: &egui::Context,
        anchor_rect: Rect,
        reduced_motion: bool,
    ) {
        let p = self.palette;
        let saved = self.settings.home_sections;
        let mut draft = self.home.sections_draft.unwrap_or(saved);
        let save_busy = self.busy(RequestKind::SettingsSave);
        let defaults = HomeSections::default();

        let screen = ctx.content_rect();
        let pop_w = 304.0_f32.min((screen.width() - 16.0).max(210.0));
        let max_list_h = (screen.height() - 210.0).clamp(112.0, 240.0);
        let est_h = (max_list_h + 156.0).min(screen.height() - 16.0);
        let anchor_right = if anchor_rect.is_positive() && anchor_rect.max.x.is_finite() {
            anchor_rect.right()
        } else {
            screen.right() - 16.0
        };
        let anchor_bottom = if anchor_rect.is_positive() && anchor_rect.max.y.is_finite() {
            anchor_rect.bottom()
        } else {
            screen.top() + 56.0
        };
        let x = (anchor_right - pop_w).clamp(
            screen.left() + 8.0,
            (screen.right() - pop_w - 8.0).max(screen.left() + 8.0),
        );
        let y = (anchor_bottom + 6.0).clamp(
            screen.top() + 8.0,
            (screen.bottom() - est_h - 8.0).max(screen.top() + 8.0),
        );

        let mut action: Option<CustomizeAction> = None;

        let area_resp = egui::Area::new(Id::new("startrail-home-customize-popup"))
            .fixed_pos(pos2(x, y))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                Frame::default()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0, if p.is_dark { p.border } else { p.border_subtle }))
                    .corner_radius(p.card_radius())
                    .inner_margin(Margin::same(14))
                    .shadow(Shadow {
                        offset: [0, 8],
                        blur: 24,
                        spread: 0,
                        color: Color32::from_black_alpha(if p.is_dark { 112 } else { 36 }),
                    })
                    .show(ui, |ui| {
                        let inner_w = (pop_w - 28.0).max(160.0);
                        ui.set_width(inner_w);
                        ui.set_max_width(inner_w);
                        ui.spacing_mut().item_spacing.y = 0.0;

                        ui.label(TextToken::CardTitle.rich_text(ctx, "自定义主页").color(p.text));
                        ui.add_space(2.0);
                        ui.label(
                            TextToken::Caption.layout_job(
                                ctx,
                                "选择右侧主页要展示的模块，点击「应用」后写入本地配置。",
                                p.muted,
                                inner_w,
                            ),
                        );
                        ui.add_space(10.0);
                        widgets::hairline(ui, &p);
                        ui.add_space(6.0);

                        egui::ScrollArea::vertical()
                            .id_salt("home-customize-toggles-scroll")
                            .max_height(max_list_h)
                            .show(ui, |ui| {
                                ui.set_width(inner_w);
                                ui.spacing_mut().item_spacing.y = 0.0;

                                draw_customize_toggle_row(
                                    ctx,
                                    ui,
                                    &p,
                                    Id::new("home-sec-recent"),
                                    "最近游玩",
                                    "近期游玩过的本地实例记录",
                                    &mut draft.recent_instances,
                                    !save_busy,
                                    reduced_motion,
                                    inner_w,
                                );
                                ui.add_space(4.0);
                                draw_customize_toggle_row(
                                    ctx,
                                    ui,
                                    &p,
                                    Id::new("home-sec-news"),
                                    "游戏资讯",
                                    "官方版本清单的最新正式版与快照",
                                    &mut draft.game_news,
                                    !save_busy,
                                    reduced_motion,
                                    inner_w,
                                );
                                ui.add_space(4.0);
                                draw_customize_toggle_row(
                                    ctx,
                                    ui,
                                    &p,
                                    Id::new("home-sec-announcements"),
                                    "启动器公告",
                                    "本地版本状态与常用快捷入口",
                                    &mut draft.announcements,
                                    !save_busy,
                                    reduced_motion,
                                    inner_w,
                                );
                                ui.add_space(4.0);
                                draw_customize_toggle_row(
                                    ctx,
                                    ui,
                                    &p,
                                    Id::new("home-sec-custom-content"),
                                    "自定义内容",
                                    "本地纯文本公告板与个人备忘",
                                    &mut draft.custom_content,
                                    !save_busy,
                                    reduced_motion,
                                    inner_w,
                                );
                                ui.add_space(4.0);
                                draw_customize_toggle_row(
                                    ctx,
                                    ui,
                                    &p,
                                    Id::new("home-sec-tasks"),
                                    "任务动态",
                                    "仅在有进行中或异常任务时显示",
                                    &mut draft.tasks,
                                    !save_busy,
                                    reduced_motion,
                                    inner_w,
                                );
                            });

                        ui.add_space(8.0);
                        widgets::hairline(ui, &p);
                        ui.add_space(8.0);

                        let dirty = home_sections_visible_diff(draft, saved);
                        let can_reset = home_sections_visible_diff(draft, defaults)
                            || home_sections_visible_diff(saved, defaults);

                        let status_text = if save_busy {
                            "正在保存主页配置…"
                        } else if dirty {
                            "有未应用的更改"
                        } else {
                            "已与本地配置同步"
                        };
                        let status_col = if save_busy {
                            theme::readable_on(p.surface, p.accent)
                        } else if dirty {
                            p.muted
                        } else {
                            p.faint
                        };
                        ui.label(TextToken::Caption.rich_text(ctx, status_text).color(status_col));
                        ui.add_space(8.0);

                        ui.horizontal(|ui| {
                            ui.set_width(inner_w);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                if widgets::primary_btn(
                                    ui,
                                    &p,
                                    "应用",
                                    !save_busy && dirty,
                                ) {
                                    action = Some(CustomizeAction::Apply(draft));
                                }
                                if widgets::ghost_btn(
                                    ui,
                                    &p,
                                    "恢复默认",
                                    !save_busy && can_reset,
                                ) {
                                    action = Some(CustomizeAction::Reset);
                                }
                            });
                        });
                    });
            });

        self.home.sections_draft = Some(draft);

        match action {
            Some(CustomizeAction::Apply(next)) => {
                self.save_home_sections(ctx, next);
            }
            Some(CustomizeAction::Reset) => {
                self.home.sections_draft = Some(defaults);
                if home_sections_visible_diff(saved, defaults) || saved.shortcuts {
                    self.save_home_sections(ctx, defaults);
                }
            }
            None => {}
        }

        let esc = ctx.input(|i| i.key_pressed(Key::Escape));
        let clicked_outside = ctx.input(|i| {
            i.pointer.any_pressed()
                && i.pointer.interact_pos().is_some_and(|pos| {
                    !area_resp.response.rect.contains(pos) && !anchor_rect.contains(pos)
                })
        });
        if esc || clicked_outside {
            self.home.customize_open = false;
        }
    }

    fn instance_recent_exit_error(&self, id: &str) -> Option<i32> {
        if self.is_running(id) {
            return None;
        }
        self.running
            .iter()
            .filter(|r| r.instance_id == id && !r.running)
            .max_by_key(|r| r.started_at)
            .and_then(|r| r.exit_code.filter(|&code| code != 0))
    }

    fn draw_right_recent_playing_section(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        width: f32,
        reduced_motion: bool,
    ) {
        let p = self.palette;
        let total = self.instances.len();
        let mut open_all = false;
        ui.horizontal(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(TextToken::CardTitle.rich_text(ctx, "最近游玩").color(p.text));
            if total > 0 {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if draw_quiet_inline_link(
                        ctx,
                        ui,
                        &p,
                        Id::new("home-recent-view-all"),
                        Some(Icon::ChevronRight),
                        "全部实例",
                        "前往实例管理查看全部实例",
                        true,
                        reduced_motion,
                    ) {
                        open_all = true;
                    }
                });
            }
        });
        if open_all {
            self.page = super::Page::Instances;
        }
        ui.add_space(8.0);

        let recent = recent_home_instances(&self.instances, self.selected_instance.as_deref(), 3);
        let selected_id = self.selected_instance.clone();
        let selected_fallback = if recent.is_empty() {
            self.selected()
                .cloned()
                .or_else(|| self.instances.first().cloned())
        } else {
            None
        };
        let mut action: Option<RecentInstanceAction> = None;

        light_home_card(&p).show(ui, |ui| {
            ui.set_width(width);
            ui.set_max_width(width);
            ui.spacing_mut().item_spacing.y = 0.0;

            if recent.is_empty() {
                if let Some(sel) = selected_fallback.as_ref() {
                    Frame::default()
                        .inner_margin(Margin {
                            left: 12,
                            right: 12,
                            top: 12,
                            bottom: 10,
                        })
                        .show(ui, |ui| {
                            let inner_w = (width - 24.0).max(140.0);
                            ui.set_width(inner_w);
                            ui.set_max_width(inner_w);
                            ui.spacing_mut().item_spacing.y = 0.0;

                            // 有实例但尚无游玩记录：如实说明尚未游玩，无多余横线，保留当前实例便捷入口
                            Frame::default()
                                .inner_margin(Margin::symmetric(4, 0))
                                .show(ui, |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        ui.label(
                                            TextToken::Aux
                                                .rich_text(ctx, "尚未游玩任何实例")
                                                .color(p.text),
                                        );
                                        ui.label(
                                            TextToken::Caption
                                                .rich_text(ctx, "· 从左侧启动后自动记录")
                                                .color(p.faint),
                                        );
                                    });
                                });
                            ui.add_space(8.0);

                            let running = self.is_running(&sel.id);
                            let exit_err = self.instance_recent_exit_error(&sel.id);
                            let installed = instance_installed(&self.installed_versions, sel);
                            if let Some(row_act) = draw_recent_instance_row(
                                ctx,
                                ui,
                                &p,
                                sel,
                                true,
                                running,
                                exit_err,
                                installed,
                                true,
                                inner_w,
                                reduced_motion,
                            ) {
                                action = Some(row_act);
                            }
                        });
                } else {
                    Frame::default()
                        .inner_margin(Margin::symmetric(16, 14))
                        .show(ui, |ui| {
                            let inner_w = (width - 32.0).max(140.0);
                            ui.set_width(inner_w);
                            let ppp = ctx.pixels_per_point();
                            let stacked = inner_w < 420.0;
                            let draw_copy = |ui: &mut Ui, copy_w: f32| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 12.0;
                                    let (ir, _) =
                                        ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
                                    paint_pixel_game_icon(
                                        ui.painter(),
                                        ir,
                                        LoaderType::Vanilla,
                                        None,
                                        &p,
                                        ppp,
                                    );
                                    let tw = (copy_w - 40.0).max(80.0);
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 2.0;
                                        ui.label(
                                            TextToken::BodyStrong
                                                .layout_job(ctx, "还没有游玩记录", p.text, tw),
                                        );
                                        ui.label(
                                            TextToken::Caption.layout_job(
                                                ctx,
                                                "新建游戏实例或导入整合包后，近期游玩的世界会出现在这里。",
                                                p.muted,
                                                tw,
                                            ),
                                        );
                                    });
                                });
                            };
                            let draw_btns = |ui: &mut Ui, act: &mut Option<RecentInstanceAction>| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                                    if icons::quiet_button(ui, Icon::Plus, "新建实例", &p, true) {
                                        *act = Some(RecentInstanceAction::OpenNew);
                                    }
                                    if icons::quiet_button(ui, Icon::Download, "下载中心", &p, true) {
                                        *act = Some(RecentInstanceAction::OpenDownload);
                                    }
                                });
                            };
                            if stacked {
                                draw_copy(ui, inner_w);
                                ui.add_space(10.0);
                                draw_btns(ui, &mut action);
                            } else {
                                let btn_reserve = 196.0_f32;
                                let copy_w = (inner_w - btn_reserve - 12.0).max(140.0);
                                ui.horizontal(|ui| {
                                    ui.set_width(inner_w);
                                    ui.allocate_ui_with_layout(
                                        vec2(copy_w, 0.0),
                                        Layout::top_down(Align::LEFT),
                                        |ui| {
                                            ui.set_width(copy_w);
                                            draw_copy(ui, copy_w);
                                        },
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        draw_btns(ui, &mut action);
                                    });
                                });
                            }
                        });
                }
                return;
            }

            Frame::default()
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    let inner_w = (width - 16.0).max(140.0);
                    ui.set_width(inner_w);
                    ui.set_max_width(inner_w);
                    ui.spacing_mut().item_spacing.y = 4.0;

                    for item in &recent {
                        let is_selected = selected_id.as_deref() == Some(item.id.as_str());
                        let running = self.is_running(&item.id);
                        let exit_err = self.instance_recent_exit_error(&item.id);
                        let installed = instance_installed(&self.installed_versions, item);
                        if let Some(row_act) = draw_recent_instance_row(
                            ctx,
                            ui,
                            &p,
                            item,
                            is_selected,
                            running,
                            exit_err,
                            installed,
                            false,
                            inner_w,
                            reduced_motion,
                        ) {
                            action = Some(row_act);
                        }
                    }
                });
        });

        match action {
            Some(RecentInstanceAction::Select(id)) => self.select_instance(ctx, &id),
            Some(RecentInstanceAction::Edit(inst)) => {
                self.select_instance(ctx, &inst.id);
                self.dialogs.open_instance_editor(Some(&inst));
            }
            Some(RecentInstanceAction::OpenNew) => self.dialogs.open_instance_editor(None),
            Some(RecentInstanceAction::OpenDownload) => self.page = super::Page::Download,
            None => {}
        }
    }

    /// 游戏资讯：完全基于真实的 `self.manifest`（1 张精选横版封面 + 去重纯文本版本列表），绝不编造文章。
    fn draw_right_game_news_section(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        width: f32,
        reduced_motion: bool,
    ) {
        let p = self.palette;
        let summary = manifest_news_highlights(&self.manifest, 4);
        let curated = curated_news_view(&summary, 3);
        let manifest_busy = self.busy(RequestKind::Manifest);
        let mut action: Option<NewsAction> = None;

        ui.horizontal(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(TextToken::CardTitle.rich_text(ctx, "游戏资讯").color(p.text));
            if width >= 320.0 {
                ui.label(TextToken::Caption.rich_text(ctx, "Mojang 官方").color(p.faint));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if draw_quiet_inline_link(
                    ctx,
                    ui,
                    &p,
                    Id::new("home-news-versions"),
                    Some(Icon::ChevronRight),
                    "版本管理",
                    "打开版本管理查看完整官方清单",
                    true,
                    reduced_motion,
                ) {
                    action = Some(NewsAction::OpenVersions {
                        kind: "release",
                        filter: String::new(),
                    });
                }
                if draw_quiet_inline_link(
                    ctx,
                    ui,
                    &p,
                    Id::new("home-news-official-site"),
                    None,
                    "官网",
                    "在浏览器中打开 Minecraft 官方网站 (https://www.minecraft.net/)",
                    true,
                    reduced_motion,
                ) {
                    action = Some(NewsAction::OpenOfficialUrl);
                }
            });
        });
        ui.add_space(8.0);

        light_home_card(&p).show(ui, |ui| {
            ui.set_width(width);
            ui.set_max_width(width);
            ui.spacing_mut().item_spacing.y = 0.0;

            Frame::default()
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    let inner_w = (width - 24.0).max(140.0);
                    ui.set_width(inner_w);
                    ui.set_max_width(inner_w);
                    ui.spacing_mut().item_spacing.y = 0.0;

                    let Some(view) = curated.as_ref() else {
                        Frame::default()
                            .inner_margin(Margin::symmetric(4, 2))
                            .show(ui, |ui| {
                                let copy_w = (inner_w - 8.0).max(120.0);
                                ui.set_width(copy_w);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    if manifest_busy {
                                        widgets::startrail_loading(ui, &p);
                                    }
                                    ui.label(TextToken::BodyStrong.layout_job(
                                        ctx,
                                        if manifest_busy {
                                            "正在同步官方版本清单…"
                                        } else {
                                            "暂无官方版本数据"
                                        },
                                        p.text,
                                        (copy_w - if manifest_busy { 28.0 } else { 0.0 }).max(80.0),
                                    ));
                                });
                                ui.add_space(4.0);
                                ui.label(TextToken::Caption.layout_job(
                                    ctx,
                                    if manifest_busy {
                                        "获取 Mojang 官方版本清单后，最新正式版、快照与近期版本将显示在此处。"
                                    } else {
                                        "尚未加载或缓存 Mojang 官方版本清单，可刷新清单或前往版本管理查看。"
                                    },
                                    p.muted,
                                    copy_w,
                                ));
                                ui.add_space(10.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                                    if icons::quiet_button(
                                        ui,
                                        Icon::Refresh,
                                        "刷新清单",
                                        &p,
                                        !manifest_busy,
                                    ) {
                                        action = Some(NewsAction::RefreshManifest);
                                    }
                                    if icons::quiet_button(
                                        ui,
                                        Icon::Versions,
                                        "前往版本管理",
                                        &p,
                                        true,
                                    ) {
                                        action = Some(NewsAction::OpenVersions {
                                            kind: "release",
                                            filter: String::new(),
                                        });
                                    }
                                });
                            });
                        return;
                    };

                    let filter_for = |id: &str| -> String {
                        if self.manifest.versions.iter().any(|v| v.id.trim() == id) {
                            id.to_owned()
                        } else {
                            String::new()
                        }
                    };

                    // A. 精选单一横版官方版本封面（仅绘制 1 张原创体素风景缩略图）
                    let feat_installed = self.version_installed(&view.featured.id);
                    if draw_manifest_featured_cover(
                        ctx,
                        ui,
                        &p,
                        Id::new("home-news-featured").with(&view.featured.id),
                        &view.featured,
                        feat_installed,
                        inner_w,
                        reduced_motion,
                    ) {
                        action = Some(NewsAction::OpenVersions {
                            kind: view.featured.versions_kind,
                            filter: filter_for(&view.featured.id),
                        });
                    }

                    // B. 去重后的精简纯文本版本列表（其余最新快照与近期官方版本）
                    if !view.items.is_empty() {
                        ui.add_space(6.0);
                        paint_inset_hairline(ui, &p, 4.0);
                        ui.add_space(6.0);
                        for (idx, item) in view.items.iter().enumerate() {
                            if idx > 0 {
                                ui.add_space(2.0);
                            }
                            let installed = self.version_installed(&item.id);
                            if draw_manifest_text_row(
                                ctx,
                                ui,
                                &p,
                                Id::new("home-news-ver-row").with(&item.id),
                                item,
                                installed,
                                inner_w,
                                reduced_motion,
                            ) {
                                action = Some(NewsAction::OpenVersions {
                                    kind: item.versions_kind,
                                    filter: filter_for(&item.id),
                                });
                            }
                        }
                    }
                });
        });

        match action {
            Some(NewsAction::OpenVersions { kind, filter }) => {
                self.versions.kind = kind.to_owned();
                self.versions.filter = filter;
                self.page = super::Page::Versions;
            }
            Some(NewsAction::RefreshManifest) => {
                if !self.busy(RequestKind::Manifest) {
                    let svc = self.service.clone();
                    self.dispatch(ctx, RequestKind::Manifest, move || {
                        Ok(Payload::Manifest(svc.manifests.fetch_manifest(true)?))
                    });
                }
            }
            Some(NewsAction::OpenOfficialUrl) => {
                ctx.open_url(egui::OpenUrl::new_tab(MINECRAFT_OFFICIAL_URL));
            }
            None => {}
        }
    }

    /// 启动器公告：紧凑真实的本地启动器版本与运行环境状态，明确标注「本地内置」，不含虚构公告文案。
    fn draw_right_announcements_section(
        &mut self, ctx: &egui::Context, ui: &mut Ui, width: f32, _reduced_motion: bool,
    ) {
        let p = self.palette;
        ui.horizontal(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(TextToken::CardTitle.rich_text(ctx, "启动器公告").color(p.text));
            ui.label(TextToken::Caption.rich_text(ctx, "本地内置").color(p.faint));
        });
        ui.add_space(8.0);
        // This is a local release note, not another account/Java/task dashboard.
        light_home_card(&p).inner_margin(Margin::same(14)).show(ui, |ui| {
            let inner_w=(width-28.0).max(100.0);
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.label(TextToken::BodyStrong.layout_job(ctx, "R13 视觉更新",p.text,inner_w));
            ui.add_space(4.0);
            ui.label(TextToken::Body.layout_job(ctx,"星轨品牌、角色预览与游戏资讯已升级。",p.muted,inner_w));
            ui.add_space(10.0);
            ui.label(TextToken::Caption.rich_text(ctx,format!("StarTrail v{LAUNCHER_VERSION}")).color(p.faint));
        });
    }

    /// 本地纯文本自定义内容模块：支持显式编辑、保存、清空与收起隐藏，不解析 HTML 或脚本。
    fn draw_right_custom_content_section(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        width: f32,
        reduced_motion: bool,
    ) {
        let p = self.palette;
        let save_busy = self.busy(RequestKind::SettingsSave);
        let saved_text = self.settings.home_custom_text.clone();
        let editing = self.home.custom_text_editing;

        let mut start_edit = false;
        let mut clear_saved = false;
        let mut archive_module = false;

        ui.horizontal(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(TextToken::CardTitle.rich_text(ctx, "自定义内容").color(p.text));


            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if editing {
                    let count = self
                        .home
                        .custom_text_draft
                        .as_deref()
                        .unwrap_or(&saved_text)
                        .chars()
                        .count();
                    let count_col = if count >= 1900 {
                        theme::readable_on(p.bg, p.warn)
                    } else {
                        p.faint
                    };
                    ui.label(
                        TextToken::TabularNumeric
                            .rich_text(ctx, format!("{count} / {HOME_CUSTOM_TEXT_MAX_CHARS}"))
                            .color(count_col),
                    );
                } else {
                    if draw_quiet_inline_link(
                        ctx,
                        ui,
                        &p,
                        Id::new("home-custom-archive"),
                        None,
                        "隐藏模块",
                        "收起自定义内容模块（可在自定义主页中重新开启）",
                        !save_busy,
                        reduced_motion,
                    ) {
                        archive_module = true;
                    }
                    if !saved_text.is_empty()
                        && draw_quiet_inline_link(
                            ctx,
                            ui,
                            &p,
                            Id::new("home-custom-clear"),
                            None,
                            "清空",
                            "清空并保存本地自定义文本",
                            !save_busy,
                            reduced_motion,
                        )
                    {
                        clear_saved = true;
                    }
                    if draw_quiet_inline_link(
                        ctx,
                        ui,
                        &p,
                        Id::new("home-custom-edit"),
                        Some(Icon::Edit),
                        "编辑",
                        "编辑本地纯文本自定义内容",
                        !save_busy,
                        reduced_motion,
                    ) {
                        start_edit = true;
                    }
                }
            });
        });

        if start_edit {
            self.home.custom_text_editing = true;
            self.home.custom_text_draft = Some(saved_text.clone());
            self.home.custom_text_feedback = None;
        } else if clear_saved {
            self.home.custom_text_draft = Some(String::new());
            self.save_home_custom_text(ctx, String::new());
        } else if archive_module {
            let mut next = self.settings.home_sections;
            next.custom_content = false;
            self.home.sections_draft = Some(next);
            self.save_home_sections(ctx, next);
        }

        ui.add_space(8.0);

        let mut save_draft_text: Option<String> = None;
        let mut cancel_edit = false;
        let mut clear_draft = false;
        let mut dismiss_feedback = false;
        let mut enter_edit_from_empty = false;

        let feedback = self.home.custom_text_feedback.clone();
        let is_editing = self.home.custom_text_editing;

        light_home_card(&p).show(ui, |ui| {
            ui.set_width(width);
            ui.set_max_width(width);
            Frame::default()
                .inner_margin(Margin::symmetric(16, 14))
                .show(ui, |ui| {
                    let inner_w = (width - 32.0).max(140.0);
                    ui.set_width(inner_w);
                    ui.set_max_width(inner_w);
                    ui.spacing_mut().item_spacing.y = 0.0;

                    if let Some((lvl, msg)) = &feedback {
                        let tone = match lvl {
                            BannerLevel::Ok => theme::readable_on(p.surface, p.ok),
                            BannerLevel::Warn => theme::readable_on(p.surface, p.warn),
                            BannerLevel::Error => theme::readable_on(p.surface, p.danger),
                            BannerLevel::Info => theme::readable_on(p.surface, p.accent),
                        };
                        ui.horizontal(|ui| {
                            ui.set_width(inner_w);
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let (dr, _) = ui.allocate_exact_size(vec2(6.0, 16.0), Sense::hover());
                            ui.painter().circle_filled(dr.center(), 2.6, tone);
                            let msg_w = (inner_w - 42.0).max(80.0);
                            ui.label(TextToken::Caption.layout_job(ctx, msg.as_str(), tone, msg_w));
                            if !save_busy {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if draw_quiet_inline_link(
                                        ctx,
                                        ui,
                                        &p,
                                        Id::new("home-custom-dismiss-fb"),
                                        None,
                                        "关闭",
                                        "关闭提示",
                                        true,
                                        reduced_motion,
                                    ) {
                                        dismiss_feedback = true;
                                    }
                                });
                            }
                        });
                        ui.add_space(8.0);
                    }

                    if is_editing {
                        let mut draft = self
                            .home
                            .custom_text_draft
                            .clone()
                            .unwrap_or_else(|| saved_text.clone());

                        let edit_resp = ui.add_enabled(
                            !save_busy,
                            egui::TextEdit::multiline(&mut draft)
                                .desired_width(inner_w)
                                .desired_rows(4)
                                .char_limit(HOME_CUSTOM_TEXT_MAX_CHARS)
                                .hint_text(
                                    "记录服务器地址、游玩备忘或自定义说明（纯文本，最多 2000 字符，不解析 HTML 或脚本）…",
                                ),
                        );
                        if edit_resp.changed() {
                            draft = sanitize_home_custom_text(&draft);
                            if self
                                .home
                                .custom_text_feedback
                                .as_ref()
                                .is_some_and(|(lvl, _)| *lvl == BannerLevel::Ok)
                            {
                                self.home.custom_text_feedback = None;
                            }
                        }
                        self.home.custom_text_draft = Some(draft.clone());

                        let dirty = draft != saved_text;
                        ui.add_space(10.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.set_width(inner_w);
                            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                            let hint = if save_busy {
                                "正在保存本地内容…"
                            } else if dirty {
                                "修改尚未保存 · 纯文本本地保存"
                            } else {
                                "已与本地配置一致"
                            };
                            ui.label(
                                TextToken::Caption
                                    .rich_text(ctx, hint)
                                    .color(if save_busy {
                                        theme::readable_on(p.surface, p.accent)
                                    } else {
                                        p.faint
                                    }),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                if widgets::primary_btn(ui, &p, "保存", !save_busy && dirty) {
                                    save_draft_text = Some(draft.clone());
                                }
                                if widgets::ghost_btn(
                                    ui,
                                    &p,
                                    "清空草稿",
                                    !save_busy && !draft.is_empty(),
                                ) {
                                    clear_draft = true;
                                }
                                if widgets::ghost_btn(ui, &p, "取消", !save_busy) {
                                    cancel_edit = true;
                                }
                            });
                        });
                    } else if saved_text.trim().is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.set_width(inner_w);
                            ui.spacing_mut().item_spacing = vec2(10.0, 6.0);
                            let copy_w = (inner_w - 110.0).max(140.0);
                            ui.allocate_ui_with_layout(
                                vec2(copy_w, 0.0),
                                Layout::top_down(Align::LEFT),
                                |ui| {
                                    ui.label(
                                        TextToken::BodyStrong
                                            .layout_job(ctx, "还没有自定义内容", p.text, copy_w),
                                    );
                                    ui.add_space(2.0);
                                    ui.label(
                                        TextToken::Caption.layout_job(
                                            ctx,
                                            "可用于记录常用服务器地址、游玩计划或模组清单；仅以本地纯文本保存，不解析 HTML 或代码。",
                                            p.muted,
                                            copy_w,
                                        ),
                                    );
                                },
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if icons::quiet_button(
                                    ui,
                                    Icon::Edit,
                                    "编写内容",
                                    &p,
                                    !save_busy,
                                ) {
                                    enter_edit_from_empty = true;
                                }
                            });
                        });
                    } else {
                        // 纯文本展示：严格不解析 HTML、Markdown 或可执行代码
                        ui.label(
                            TextToken::Body.layout_job(ctx, saved_text.as_str(), p.text, inner_w),
                        );
                    }
                });
        });

        if dismiss_feedback {
            self.home.custom_text_feedback = None;
        }
        if enter_edit_from_empty {
            self.home.custom_text_editing = true;
            self.home.custom_text_draft = Some(saved_text);
            self.home.custom_text_feedback = None;
        } else if clear_draft {
            self.home.custom_text_draft = Some(String::new());
        } else if cancel_edit {
            self.home.custom_text_editing = false;
            self.home.custom_text_draft = None;
            self.home.custom_text_feedback = None;
        } else if let Some(text) = save_draft_text {
            self.save_home_custom_text(ctx, text);
        }
    }

    fn draw_right_tasks_section(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        width: f32,
        top_tasks: &[TaskInfo],
        reduced_motion: bool,
    ) {
        let p = self.palette;
        let active_n = self.active_task_count();
        let has_error = top_tasks.iter().any(|t| t.status == TaskStatus::Error);
        let remaining = self
            .tasks
            .iter()
            .filter(|t| {
                matches!(
                    t.status,
                    TaskStatus::Running | TaskStatus::Queued | TaskStatus::Error
                )
            })
            .count()
            .saturating_sub(top_tasks.len());

        let mut clear_finished = false;
        let mut open_download = false;
        ui.horizontal(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(TextToken::CardTitle.rich_text(ctx, "任务动态").color(p.text));
            if active_n > 0 {
                widgets::badge(ui, &p, format!("{active_n} 进行中"), Some(p.accent));
            } else if has_error {
                widgets::badge(ui, &p, "存在异常", Some(p.danger));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if draw_quiet_inline_link(
                    ctx,
                    ui,
                    &p,
                    Id::new("home-tasks-view-all"),
                    Some(Icon::ChevronRight),
                    "下载中心",
                    "在下载中心查看全部任务",
                    true,
                    reduced_motion,
                ) {
                    open_download = true;
                }
                if has_error
                    && draw_quiet_inline_link(
                        ctx,
                        ui,
                        &p,
                        Id::new("home-tasks-clear-finished"),
                        None,
                        "清除已完成/异常",
                        "清除已完成或失败的任务记录",
                        true,
                        reduced_motion,
                    )
                {
                    clear_finished = true;
                }
            });
        });
        if open_download {
            self.page = super::Page::Download;
        }
        if clear_finished {
            self.service.tasks.clear_finished();
            self.tasks = self.service.tasks.list();
        }
        ui.add_space(8.0);

        let mut task_action: Option<HomeTaskAction> = None;

        light_home_card(&p).show(ui, |ui| {
            ui.set_width(width);
            ui.set_max_width(width);
            ui.spacing_mut().item_spacing.y = 0.0;

            for (idx, task) in top_tasks.iter().enumerate() {
                if idx > 0 {
                    paint_inset_hairline(ui, &p, 14.0);
                }
                if let Some(act) = draw_home_task_row(ctx, ui, &p, task, width) {
                    task_action = Some(act);
                }
            }

            if remaining > 0 {
                paint_inset_hairline(ui, &p, 14.0);
                Frame::default()
                    .inner_margin(Margin::symmetric(14, 8))
                    .show(ui, |ui| {
                        ui.label(
                            TextToken::Caption
                                .rich_text(
                                    ctx,
                                    format!("另有 {remaining} 项活动或异常任务，可在下载中心查看完整列表"),
                                )
                                .color(p.faint),
                        );
                    });
            }
        });

        match task_action {
            Some(HomeTaskAction::Cancel(id)) => {
                if !self.service.tasks.cancel(&id) {
                    self.notify_err("该任务当前无法取消（core 拒绝）");
                }
            }
            Some(HomeTaskAction::Retry(id)) => {
                if self.service.tasks.retry(&id).is_none() {
                    self.notify_err("该任务当前无法重试（core 拒绝）");
                }
            }
            None => {}
        }
    }

    fn draw_right_all_hidden_empty(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        width: f32,
        tasks_enabled_idle: bool,
        _reduced_motion: bool,
    ) -> bool {
        let p = self.palette;
        let save_busy = self.busy(RequestKind::SettingsSave);
        let mut open_customize = false;
        let mut restore_defaults = false;

        light_home_card(&p)
            .inner_margin(Margin::symmetric(20, 26))
            .show(ui, |ui| {
                let inner_w = (width - 40.0).max(160.0);
                ui.set_width(inner_w);
                ui.vertical_centered(|ui| {
                    let (ir, _) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
                    icons::paint(ui.painter(), ir, Icon::Sliders, p.accent);
                    ui.add_space(10.0);
                    let heading = if tasks_enabled_idle {
                        "当前无活动任务，其余模块已隐藏"
                    } else {
                        "主页内容区块已全部隐藏"
                    };
                    let detail = if tasks_enabled_idle {
                        "有下载或安装任务时会自动出现；点击「自定义主页」可重新启用其他模块。"
                    } else {
                        "点击右上角「自定义主页」可按需重新显示本地模块。"
                    };
                    ui.label(
                        TextToken::CardTitle
                            .rich_text(ctx, heading)
                            .color(p.text),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        TextToken::Aux
                            .rich_text(ctx, detail)
                            .color(p.muted),
                    );
                    ui.add_space(14.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                        if icons::compact_button(ui, Icon::Sliders, "打开自定义", &p, false, true) {
                            open_customize = true;
                        }
                        if widgets::primary_btn(ui, &p, "恢复默认", !save_busy) {
                            restore_defaults = true;
                        }
                    });
                });
            });

        if restore_defaults {
            let defaults = HomeSections::default();
            self.home.sections_draft = Some(defaults);
            self.save_home_sections(ctx, defaults);
        }
        open_customize
    }
}

// ----------------------------------------------------------------------------
// 首页精炼本地基础绘图辅助（统一 4px 栅格、主题轻盈表面、150–200ms 过渡、完整焦点与无障碍）
// ----------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum NewsBiome {
    AlpineMeadow,
    HighlandDawn,
    TwilightSpire,
    AuroraFrost,
    ClassicHorizon,
}

fn cover_round_x_bounds(y: f32, rect: Rect, r: f32) -> (f32, f32) {
    if r <= 0.5 {
        return (rect.left(), rect.right());
    }
    let dy = if y < rect.top() + r {
        (rect.top() + r) - y
    } else if y > rect.bottom() - r {
        y - (rect.bottom() - r)
    } else {
        0.0
    };
    if dy <= 0.0 {
        (rect.left(), rect.right())
    } else {
        let dx = (r * r - dy * dy).max(0.0).sqrt();
        let inset = (r - dx).max(0.0);
        let lo = (rect.left() + inset).min(rect.center().x);
        let hi = (rect.right() - inset).max(rect.center().x);
        (lo, hi)
    }
}

#[allow(clippy::too_many_arguments)]
fn push_cover_vgrad_box(
    mesh: &mut egui::Mesh,
    rect: Rect,
    r: f32,
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
    top_c: Color32,
    bot_c: Color32,
) {
    let yt = y0.clamp(rect.top(), rect.bottom());
    let yb = y1.clamp(rect.top(), rect.bottom());
    let xl = x0.clamp(rect.left(), rect.right());
    let xr = x1.clamp(rect.left(), rect.right());
    if yb <= yt + 0.05 || xr <= xl + 0.05 {
        return;
    }
    let touches_corner_x = r > 0.5 && (xl < rect.left() + r + 0.25 || xr > rect.right() - r - 0.25);
    let mut ys = [0.0_f32; 12];
    let mut ny = 0usize;
    let mut push_y = |v: f32| {
        if ny < ys.len() && (ny == 0 || v > ys[ny - 1] + 0.05) {
            ys[ny] = v;
            ny += 1;
        }
    };
    push_y(yt);
    if touches_corner_x {
        let top_end = (rect.top() + r).min(rect.bottom());
        let bot_start = (rect.bottom() - r).max(rect.top());
        if yt < top_end {
            let seg_end = yb.min(top_end);
            for k in 1..=4 {
                push_y(yt + (seg_end - yt) * (k as f32 / 4.0));
            }
        }
        if yb > bot_start {
            let seg_start = yt.max(bot_start);
            push_y(seg_start);
            for k in 1..=4 {
                push_y(seg_start + (yb - seg_start) * (k as f32 / 4.0));
            }
        }
    }
    push_y(yb);
    if ny < 2 {
        return;
    }

    let span = (yb - yt).max(0.001);
    for pair in ys[..ny].windows(2) {
        let (ya, yb_s) = (pair[0], pair[1]);
        let ta = ((ya - yt) / span).clamp(0.0, 1.0);
        let tb = ((yb_s - yt) / span).clamp(0.0, 1.0);
        let ca = lerp_color(top_c, bot_c, ta);
        let cb = lerp_color(top_c, bot_c, tb);
        let (lo_a, hi_a) = cover_round_x_bounds(ya, rect, r);
        let (lo_b, hi_b) = cover_round_x_bounds(yb_s, rect, r);
        let xa0 = xl.clamp(lo_a, hi_a);
        let xa1 = xr.clamp(lo_a, hi_a);
        let xb0 = xl.clamp(lo_b, hi_b);
        let xb1 = xr.clamp(lo_b, hi_b);
        if xa1 <= xa0 + 0.02 && xb1 <= xb0 + 0.02 {
            continue;
        }
        let i = mesh.vertices.len() as u32;
        mesh.colored_vertex(pos2(xa0, ya), ca);
        mesh.colored_vertex(pos2(xa1, ya), ca);
        mesh.colored_vertex(pos2(xb1, yb_s), cb);
        mesh.colored_vertex(pos2(xb0, yb_s), cb);
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i, i + 2, i + 3);
    }
}

#[allow(clippy::too_many_arguments)]
fn push_cover_box(
    mesh: &mut egui::Mesh,
    rect: Rect,
    r: f32,
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
    color: Color32,
) {
    push_cover_vgrad_box(mesh, rect, r, x0, x1, y0, y1, color, color);
}

/// Original compact voxel landscape cover art: deterministic layered biome silhouettes
/// built purely with egui Mesh/Painter (no remote images or fabricated news).
fn paint_news_cover(
    painter: &Painter,
    rect: Rect,
    release_type: &str,
    id: &str,
    p: &Palette,
    ppp: f32,
) {
    if !rect.is_positive()
        || !rect.min.x.is_finite()
        || !rect.min.y.is_finite()
        || !rect.max.x.is_finite()
        || !rect.max.y.is_finite()
    {
        return;
    }
    let clip = painter.clip_rect().intersect(rect);
    if !clip.is_positive() {
        return;
    }
    let painter = painter.with_clip_rect(clip);

    let max_r = if rect.height() >= 48.0 { 6.0 } else { 4.0 };
    let corner_r = if p.radius <= 0.5 {
        0.0
    } else {
        (p.compact_radius().nw as f32).min(max_r).min(rect.height() * 0.25)
    };

    let hash = id.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ b as u32).wrapping_mul(0x0100_0193)
    });
    let biome = match release_type {
        "snapshot" => {
            if hash & 1 == 0 {
                NewsBiome::TwilightSpire
            } else {
                NewsBiome::AuroraFrost
            }
        }
        "old_beta" | "old_alpha" => NewsBiome::ClassicHorizon,
        _ => {
            if hash & 1 == 0 {
                NewsBiome::AlpineMeadow
            } else {
                NewsBiome::HighlandDawn
            }
        }
    };
    let flip = (hash >> 2) & 1 == 1;
    let shift = ((hash >> 4) % 5) as f32 * 0.032 - 0.064;

    struct BiomeLook {
        sky_top: Color32,
        sky_mid: Color32,
        sky_horizon: Color32,
        celestial: Color32,
        celestial_glow: Color32,
        cloud_hi: Color32,
        cloud_lo: Color32,
        far_top: Color32,
        far_mist: Color32,
        far_cap: Option<Color32>,
        water_top: Color32,
        water_bot: Color32,
        shimmer: Color32,
        mid_top: Color32,
        mid_bot: Color32,
        mid_rim: Color32,
        fg_cap: Color32,
        fg_cap_hi: Color32,
        fg_body: Color32,
        fg_deep: Color32,
        fg_speck: Color32,
        is_night: bool,
    }

    let look = match biome {
        NewsBiome::AlpineMeadow => BiomeLook {
            sky_top: theme::rgb(0x46, 0x99, 0xe4),
            sky_mid: theme::rgb(0x88, 0xcc, 0xf2),
            sky_horizon: theme::rgb(0xdc, 0xf2, 0xee),
            celestial: theme::rgb(0xff, 0xf9, 0xdf),
            celestial_glow: theme::rgb(0xf7, 0xe7, 0xa8),
            cloud_hi: theme::rgb(0xf9, 0xfd, 0xff),
            cloud_lo: theme::rgb(0xc7, 0xe0, 0xee),
            far_top: theme::rgb(0x5c, 0x89, 0xb8),
            far_mist: theme::rgb(0xa3, 0xc7, 0xde),
            far_cap: Some(theme::rgb(0xeb, 0xf5, 0xfc)),
            water_top: theme::rgb(0x58, 0xa6, 0xcf),
            water_bot: theme::rgb(0x88, 0xc9, 0xdd),
            shimmer: theme::rgb(0xec, 0xf9, 0xff),
            mid_top: theme::rgb(0x3b, 0x7d, 0x67),
            mid_bot: theme::rgb(0x2a, 0x5d, 0x4f),
            mid_rim: theme::rgb(0x69, 0xb2, 0x77),
            fg_cap: theme::rgb(0x6d, 0xc2, 0x67),
            fg_cap_hi: theme::rgb(0x94, 0xdc, 0x80),
            fg_body: theme::rgb(0x57, 0x42, 0x31),
            fg_deep: theme::rgb(0x39, 0x2a, 0x1f),
            fg_speck: theme::rgb(0x74, 0x59, 0x43),
            is_night: false,
        },
        NewsBiome::HighlandDawn => BiomeLook {
            sky_top: theme::rgb(0x4a, 0x87, 0xd4),
            sky_mid: theme::rgb(0x98, 0xbe, 0xde),
            sky_horizon: theme::rgb(0xf8, 0xd9, 0xb6),
            celestial: theme::rgb(0xff, 0xf3, 0xd0),
            celestial_glow: theme::rgb(0xf7, 0xc9, 0x8b),
            cloud_hi: theme::rgb(0xff, 0xf7, 0xed),
            cloud_lo: theme::rgb(0xd9, 0xc5, 0xbe),
            far_top: theme::rgb(0x74, 0x82, 0xaa),
            far_mist: theme::rgb(0xc8, 0xb7, 0xbf),
            far_cap: Some(theme::rgb(0xf5, 0xe1, 0xc8)),
            water_top: theme::rgb(0x6e, 0x97, 0xb8),
            water_bot: theme::rgb(0xb8, 0xb5, 0xc0),
            shimmer: theme::rgb(0xff, 0xeb, 0xd1),
            mid_top: theme::rgb(0x6a, 0x7b, 0x57),
            mid_bot: theme::rgb(0x4b, 0x5a, 0x43),
            mid_rim: theme::rgb(0x9d, 0xb2, 0x6d),
            fg_cap: theme::rgb(0x88, 0xb5, 0x5c),
            fg_cap_hi: theme::rgb(0xb0, 0xd3, 0x79),
            fg_body: theme::rgb(0x7a, 0x53, 0x3c),
            fg_deep: theme::rgb(0x50, 0x35, 0x26),
            fg_speck: theme::rgb(0x9c, 0x6d, 0x4f),
            is_night: false,
        },
        NewsBiome::TwilightSpire => BiomeLook {
            sky_top: theme::rgb(0x18, 0x24, 0x49),
            sky_mid: theme::rgb(0x36, 0x44, 0x7a),
            sky_horizon: theme::rgb(0x7e, 0x6b, 0x9f),
            celestial: theme::rgb(0xee, 0xf5, 0xff),
            celestial_glow: theme::rgb(0x95, 0xb0, 0xe8),
            cloud_hi: theme::rgb(0x9a, 0x8e, 0xba),
            cloud_lo: theme::rgb(0x5c, 0x58, 0x85),
            far_top: theme::rgb(0x3d, 0x45, 0x74),
            far_mist: theme::rgb(0x6a, 0x60, 0x8e),
            far_cap: Some(theme::rgb(0x94, 0x9c, 0xca)),
            water_top: theme::rgb(0x28, 0x36, 0x60),
            water_bot: theme::rgb(0x4b, 0x4c, 0x7f),
            shimmer: theme::rgb(0xbc, 0xcc, 0xf5),
            mid_top: theme::rgb(0x2d, 0x33, 0x59),
            mid_bot: theme::rgb(0x1e, 0x23, 0x40),
            mid_rim: theme::rgb(0x61, 0x6a, 0x9e),
            fg_cap: theme::rgb(0x60, 0x73, 0xa8),
            fg_cap_hi: theme::rgb(0x8b, 0xa3, 0xd9),
            fg_body: theme::rgb(0x24, 0x28, 0x43),
            fg_deep: theme::rgb(0x16, 0x18, 0x2d),
            fg_speck: theme::rgb(0x3b, 0x43, 0x6b),
            is_night: true,
        },
        NewsBiome::AuroraFrost => BiomeLook {
            sky_top: theme::rgb(0x10, 0x21, 0x3a),
            sky_mid: theme::rgb(0x1e, 0x41, 0x5e),
            sky_horizon: theme::rgb(0x46, 0x7b, 0x84),
            celestial: theme::rgb(0xe8, 0xf8, 0xff),
            celestial_glow: theme::rgb(0x73, 0xd9, 0xcd),
            cloud_hi: theme::rgb(0x74, 0xdc, 0xc7),
            cloud_lo: theme::rgb(0x3c, 0x8c, 0x94),
            far_top: theme::rgb(0x2c, 0x4f, 0x68),
            far_mist: theme::rgb(0x4d, 0x77, 0x84),
            far_cap: Some(theme::rgb(0xd8, 0xf0, 0xf8)),
            water_top: theme::rgb(0x1b, 0x3e, 0x55),
            water_bot: theme::rgb(0x31, 0x64, 0x72),
            shimmer: theme::rgb(0x98, 0xe6, 0xda),
            mid_top: theme::rgb(0x23, 0x42, 0x54),
            mid_bot: theme::rgb(0x16, 0x2e, 0x3e),
            mid_rim: theme::rgb(0xb4, 0xde, 0xea),
            fg_cap: theme::rgb(0xcc, 0xe7, 0xf3),
            fg_cap_hi: theme::rgb(0xef, 0xfa, 0xff),
            fg_body: theme::rgb(0x27, 0x3a, 0x4b),
            fg_deep: theme::rgb(0x18, 0x24, 0x31),
            fg_speck: theme::rgb(0x3f, 0x57, 0x6c),
            is_night: true,
        },
        NewsBiome::ClassicHorizon => BiomeLook {
            sky_top: theme::rgb(0x58, 0xa8, 0xe8),
            sky_mid: theme::rgb(0x99, 0xd3, 0xf5),
            sky_horizon: theme::rgb(0xdb, 0xf2, 0xe8),
            celestial: theme::rgb(0xff, 0xf9, 0xd6),
            celestial_glow: theme::rgb(0xf2, 0xe4, 0x9c),
            cloud_hi: theme::rgb(0xff, 0xff, 0xff),
            cloud_lo: theme::rgb(0xd0, 0xe5, 0xf3),
            far_top: theme::rgb(0x6c, 0xa3, 0x78),
            far_mist: theme::rgb(0xa1, 0xce, 0xa7),
            far_cap: None,
            water_top: theme::rgb(0x56, 0xa3, 0xd4),
            water_bot: theme::rgb(0x88, 0xc9, 0xe7),
            shimmer: theme::rgb(0xeb, 0xf8, 0xff),
            mid_top: theme::rgb(0x49, 0x90, 0x52),
            mid_bot: theme::rgb(0x36, 0x6f, 0x40),
            mid_rim: theme::rgb(0x78, 0xc2, 0x66),
            fg_cap: theme::rgb(0x64, 0xbf, 0x52),
            fg_cap_hi: theme::rgb(0x8d, 0xe1, 0x6d),
            fg_body: theme::rgb(0x75, 0x52, 0x33),
            fg_deep: theme::rgb(0x52, 0x37, 0x21),
            fg_speck: theme::rgb(0x8f, 0x67, 0x43),
            is_night: false,
        },
    };

    let mut mesh = egui::Mesh::default();
    let w = rect.width();
    let h = rect.height();
    let ux = |u: f32| -> f32 {
        let uu = if flip { 1.0 - u } else { u };
        theme::snap_to_pixel(rect.left() + w * uu.clamp(0.0, 1.0), ppp)
    };
    let uy = |v: f32| -> f32 {
        theme::snap_to_pixel(rect.top() + h * v.clamp(0.0, 1.0), ppp)
    };
    let box_uv = |m: &mut egui::Mesh, u0: f32, u1: f32, v0: f32, v1: f32, c: Color32| {
        let a = ux(u0);
        let b = ux(u1);
        push_cover_box(m, rect, corner_r, a.min(b), a.max(b), uy(v0), uy(v1), c);
    };

    // 1) Smooth multi-stop atmospheric sky gradient
    let y_mid = uy(0.45);
    let y_hor = uy(0.75);
    push_cover_vgrad_box(&mut mesh, rect, corner_r, rect.left(), rect.right(), rect.top(), y_mid, look.sky_top, look.sky_mid);
    push_cover_vgrad_box(&mut mesh, rect, corner_r, rect.left(), rect.right(), y_mid, y_hor, look.sky_mid, look.sky_horizon);
    push_cover_box(&mut mesh, rect, corner_r, rect.left(), rect.right(), y_hor, rect.bottom(), look.water_bot);

    // 2) Celestial anchor, clouds, or aurora & starlight
    let cel_u = (0.24 + shift * 0.5).clamp(0.16, 0.34);
    let cel_v = 0.23_f32;
    let cel_s = (h * 0.11).clamp(3.0, 7.0);
    let cel_x = ux(cel_u);
    let cel_y = uy(cel_v);

    if matches!(biome, NewsBiome::AuroraFrost) {
        for k in 0..7usize {
            let t = k as f32 / 6.0;
            let u0 = 0.14 + t * 0.62;
            let u1 = u0 + 0.085;
            let wave = (t * 4.2 + shift * 8.0).sin() * 0.055;
            let top_v = 0.11 + wave.abs() * 0.6;
            let bot_v = 0.42 + wave;
            let mid_v = (top_v + bot_v) * 0.52;
            let a = ux(u0);
            let b = ux(u1);
            let aurora_col = if k % 2 == 0 {
                premul_scale(look.cloud_hi, 0.34)
            } else {
                premul_scale(look.celestial_glow, 0.28)
            };
            push_cover_vgrad_box(&mut mesh, rect, corner_r, a.min(b), a.max(b), uy(top_v), uy(mid_v), Color32::TRANSPARENT, aurora_col);
            push_cover_vgrad_box(&mut mesh, rect, corner_r, a.min(b), a.max(b), uy(mid_v), uy(bot_v), aurora_col, Color32::TRANSPARENT);
        }
    }

    if look.is_night {
        // Subtle crisp starlight dots + faint StarTrail glint
        for &(su, sv, bright) in &[
            (0.12, 0.14, 0.85_f32),
            (0.46, 0.12, 0.72),
            (0.62, 0.20, 0.90),
            (0.79, 0.14, 0.78),
            (0.88, 0.26, 0.64),
            (0.36, 0.29, 0.55),
        ] {
            let star_s = if h >= 48.0 { 1.6 } else { 1.2 };
            let sx = ux((su + shift * 0.4).clamp(0.06, 0.94));
            let sy = uy(sv);
            push_cover_box(
                &mut mesh,
                rect,
                corner_r,
                sx,
                sx + star_s,
                sy,
                sy + star_s,
                premul_scale(look.celestial, bright),
            );
        }
        if matches!(biome, NewsBiome::TwilightSpire) {
            // Subtle stepped shooting-star trail accent
            for step in 0..4usize {
                let f = step as f32 / 3.0;
                let tx = ux(0.54 + f * 0.12);
                let ty = uy(0.24 - f * 0.05);
                let ts = if h >= 48.0 { 1.4 } else { 1.0 };
                push_cover_box(
                    &mut mesh,
                    rect,
                    corner_r,
                    tx,
                    tx + ts * 1.4,
                    ty,
                    ty + ts,
                    premul_scale(look.celestial, 0.22 + 0.58 * f),
                );
            }
        }
        // Crisp square voxel moon with subtle phase shadow
        let glow_pad = cel_s * 0.45;
        push_cover_box(
            &mut mesh,
            rect,
            corner_r,
            cel_x - cel_s * 0.5 - glow_pad,
            cel_x + cel_s * 0.5 + glow_pad,
            cel_y - cel_s * 0.5 - glow_pad,
            cel_y + cel_s * 0.5 + glow_pad,
            premul_scale(look.celestial_glow, 0.20),
        );
        push_cover_box(
            &mut mesh,
            rect,
            corner_r,
            cel_x - cel_s * 0.5,
            cel_x + cel_s * 0.5,
            cel_y - cel_s * 0.5,
            cel_y + cel_s * 0.5,
            look.celestial,
        );
        push_cover_box(
            &mut mesh,
            rect,
            corner_r,
            cel_x,
            cel_x + cel_s * 0.5,
            cel_y - cel_s * 0.5,
            cel_y + cel_s * 0.05,
            theme::blend(look.sky_top, look.sky_mid, 0.55),
        );
    } else {
        // Square voxel sun with single soft warm bloom (no concentric rings)
        let glow_pad = cel_s * 0.52;
        push_cover_box(
            &mut mesh,
            rect,
            corner_r,
            cel_x - cel_s * 0.5 - glow_pad,
            cel_x + cel_s * 0.5 + glow_pad,
            cel_y - cel_s * 0.5 - glow_pad,
            cel_y + cel_s * 0.5 + glow_pad,
            premul_scale(look.celestial_glow, 0.28),
        );
        push_cover_box(
            &mut mesh,
            rect,
            corner_r,
            cel_x - cel_s * 0.5,
            cel_x + cel_s * 0.5,
            cel_y - cel_s * 0.5,
            cel_y + cel_s * 0.5,
            look.celestial,
        );
        // Two crisp 2-tier voxel clouds
        box_uv(&mut mesh, 0.44, 0.66, 0.17, 0.23, look.cloud_hi);
        box_uv(&mut mesh, 0.48, 0.62, 0.13, 0.18, look.cloud_hi);
        box_uv(&mut mesh, 0.44, 0.66, 0.22, 0.25, look.cloud_lo);

        box_uv(&mut mesh, 0.74, 0.91, 0.29, 0.34, look.cloud_hi);
        box_uv(&mut mesh, 0.74, 0.91, 0.33, 0.36, look.cloud_lo);
    }

    // 3) Far stepped voxel mountain silhouette (smooth harmonic peaks quantized cleanly)
    let cols = if w >= 64.0 { 18usize } else { 14usize };
    let v_steps = if h >= 48.0 { 18.0_f32 } else { 14.0_f32 };
    let q_v = |v: f32| -> f32 { (v * v_steps).round() / v_steps };
    let far_base_y = uy(0.73);

    for c in 0..cols {
        let u0 = c as f32 / cols as f32;
        let u1 = (c + 1) as f32 / cols as f32;
        let t = (u0 + u1) * 0.5;
        let p1 = (-((t - (0.28 + shift * 0.6)) / 0.20).powi(2)).exp();
        let p2 = (-((t - (0.76 - shift * 0.5)) / 0.25).powi(2)).exp();
        let ridge = (0.31 * p1 + 0.22 * p2).clamp(0.04, 0.35);
        let top_v = q_v(0.71 - ridge);
        let x0 = ux(u0);
        let x1 = ux(u1);
        let y_top = uy(top_v);
        push_cover_vgrad_box(&mut mesh, rect, corner_r, x0.min(x1), x0.max(x1), y_top, far_base_y, look.far_top, look.far_mist);
        if let Some(cap_col) = look.far_cap {
            if top_v <= 0.49 {
                let cap_bot = uy((top_v + 1.0 / v_steps).min(0.72));
                push_cover_box(&mut mesh, rect, corner_r, x0.min(x1), x0.max(x1), y_top, cap_bot, cap_col);
            }
        }
    }

    // 4) Calm reflective valley water basin with subtle celestial shimmer
    let water_top_y = uy(0.71);
    let water_bot_y = uy(0.87);
    push_cover_vgrad_box(&mut mesh, rect, corner_r, rect.left(), rect.right(), water_top_y, water_bot_y, look.water_top, look.water_bot);
    for &(du, dv, span, alpha) in &[
        (-0.07, 0.745, 0.14, 0.58_f32),
        (-0.04, 0.785, 0.10, 0.42),
        (-0.02, 0.822, 0.06, 0.30),
    ] {
        let s0 = (cel_u + du).clamp(0.05, 0.90);
        let s1 = (s0 + span).clamp(0.08, 0.95);
        box_uv(&mut mesh, s0, s1, dv, dv + 0.022, premul_scale(look.shimmer, alpha));
    }

    // 5) Mid-ground asymmetric voxel slope descending toward the water
    for c in 0..cols {
        let u0 = c as f32 / cols as f32;
        let u1 = (c + 1) as f32 / cols as f32;
        let t = (u0 + u1) * 0.5;
        if t > 0.58 {
            continue;
        }
        let slope = ((0.58 - t) / 0.58).powf(1.25);
        let top_v = q_v(0.74 - 0.19 * slope);
        let x0 = ux(u0);
        let x1 = ux(u1);
        let y_top = uy(top_v);
        let y_bot = uy(0.84);
        push_cover_vgrad_box(&mut mesh, rect, corner_r, x0.min(x1), x0.max(x1), y_top, y_bot, look.mid_top, look.mid_bot);
        let rim_bot = uy((top_v + 0.75 / v_steps).min(0.84));
        push_cover_box(&mut mesh, rect, corner_r, x0.min(x1), x0.max(x1), y_top, rim_bot, look.mid_rim);
    }

    // 6) Foreground terraced voxel headland with lit grass/snow/basalt bevel
    let step_h = 1.0 / v_steps;
    for c in 0..cols {
        let u0 = c as f32 / cols as f32;
        let u1 = (c + 1) as f32 / cols as f32;
        let t = (u0 + u1) * 0.5;
        let bluff = if t >= 0.48 {
            let k = ((t - 0.48) / 0.52).clamp(0.0, 1.0);
            0.86 - 0.16 * (k.powf(0.75))
        } else {
            0.88 - 0.05 * ((0.48 - t) / 0.48).powi(2)
        };
        let top_v = q_v(bluff);
        let x0 = ux(u0);
        let x1 = ux(u1);
        let xa = x0.min(x1);
        let xb = x0.max(x1);
        let y_top = uy(top_v);
        let y_cap = uy((top_v + step_h * 1.15).min(1.0));
        push_cover_vgrad_box(&mut mesh, rect, corner_r, xa, xb, y_cap, rect.bottom(), look.fg_body, look.fg_deep);
        let cap_col = if t >= 0.62 && c % 2 == 0 { look.fg_cap_hi } else { look.fg_cap };
        push_cover_box(&mut mesh, rect, corner_r, xa, xb, y_top, y_cap, cap_col);
        // Subtle deterministic cliff block facet
        if (c * 5 + (hash as usize % 7)) % 4 == 0 && top_v + step_h * 2.5 < 0.98 {
            let sy0 = uy(top_v + step_h * 1.7);
            let sy1 = uy((top_v + step_h * 2.6).min(0.99));
            push_cover_box(&mut mesh, rect, corner_r, xa, xb, sy0, sy1, look.fg_speck);
        }
    }

    // 7) Iconic crisp foreground voxel silhouette anchored on the headland
    let anchor_base = q_v(0.73);
    match biome {
        NewsBiome::AlpineMeadow => {
            // Tall sunlit voxel spruce + companion sapling
            box_uv(&mut mesh, 0.72, 0.76, anchor_base - 0.11, anchor_base + 0.02, theme::rgb(0x4b, 0x35, 0x24));
            box_uv(&mut mesh, 0.65, 0.83, anchor_base - 0.18, anchor_base - 0.09, theme::rgb(0x27, 0x59, 0x3d));
            box_uv(&mut mesh, 0.65, 0.75, anchor_base - 0.18, anchor_base - 0.10, theme::rgb(0x3f, 0x82, 0x50));
            box_uv(&mut mesh, 0.68, 0.80, anchor_base - 0.27, anchor_base - 0.17, theme::rgb(0x2d, 0x67, 0x44));
            box_uv(&mut mesh, 0.68, 0.74, anchor_base - 0.27, anchor_base - 0.18, theme::rgb(0x5f, 0xa8, 0x5e));
            box_uv(&mut mesh, 0.71, 0.77, anchor_base - 0.34, anchor_base - 0.26, theme::rgb(0x6d, 0xb8, 0x67));

            // Smaller pine on the inner ridge
            box_uv(&mut mesh, 0.56, 0.59, anchor_base - 0.02, anchor_base + 0.06, theme::rgb(0x4a, 0x35, 0x25));
            box_uv(&mut mesh, 0.52, 0.63, anchor_base - 0.11, anchor_base - 0.01, theme::rgb(0x2e, 0x68, 0x46));
            box_uv(&mut mesh, 0.54, 0.61, anchor_base - 0.18, anchor_base - 0.10, theme::rgb(0x52, 0x99, 0x58));
        }
        NewsBiome::HighlandDawn => {
            // Stepped stone beacon lookout with warm glowing window + highland oak
            box_uv(&mut mesh, 0.72, 0.83, anchor_base - 0.27, anchor_base + 0.02, theme::rgb(0x58, 0x61, 0x73));
            box_uv(&mut mesh, 0.72, 0.77, anchor_base - 0.27, anchor_base + 0.02, theme::rgb(0x88, 0x93, 0xa6));
            box_uv(&mut mesh, 0.70, 0.85, anchor_base - 0.32, anchor_base - 0.26, theme::rgb(0x6c, 0x76, 0x8a));
            box_uv(&mut mesh, 0.70, 0.75, anchor_base - 0.36, anchor_base - 0.31, theme::rgb(0x9a, 0xa5, 0xb8));
            box_uv(&mut mesh, 0.80, 0.85, anchor_base - 0.36, anchor_base - 0.31, theme::rgb(0x63, 0x6c, 0x80));
            box_uv(&mut mesh, 0.76, 0.80, anchor_base - 0.21, anchor_base - 0.15, theme::rgb(0xff, 0xdf, 0x86));

            box_uv(&mut mesh, 0.59, 0.62, anchor_base - 0.07, anchor_base + 0.05, theme::rgb(0x59, 0x3e, 0x29));
            box_uv(&mut mesh, 0.53, 0.67, anchor_base - 0.16, anchor_base - 0.06, theme::rgb(0x46, 0x7d, 0x47));
            box_uv(&mut mesh, 0.55, 0.65, anchor_base - 0.21, anchor_base - 0.14, theme::rgb(0x73, 0xab, 0x5b));
        }
        NewsBiome::TwilightSpire => {
            // Luminous twin amethyst-prismarine crystal spires
            box_uv(&mut mesh, 0.71, 0.81, anchor_base - 0.30, anchor_base + 0.02, theme::rgb(0x66, 0x55, 0xa3));
            box_uv(&mut mesh, 0.71, 0.76, anchor_base - 0.30, anchor_base + 0.02, theme::rgb(0x9f, 0x8c, 0xdc));
            box_uv(&mut mesh, 0.73, 0.78, anchor_base - 0.38, anchor_base - 0.29, theme::rgb(0xc8, 0xe9, 0xff));
            box_uv(&mut mesh, 0.71, 0.735, anchor_base - 0.28, anchor_base - 0.08, theme::rgb(0xd4, 0xf0, 0xff));

            box_uv(&mut mesh, 0.61, 0.68, anchor_base - 0.14, anchor_base + 0.05, theme::rgb(0x55, 0x4b, 0x8f));
            box_uv(&mut mesh, 0.61, 0.645, anchor_base - 0.19, anchor_base - 0.03, theme::rgb(0x9a, 0xc7, 0xeb));
            box_uv(&mut mesh, 0.84, 0.88, anchor_base - 0.20, anchor_base - 0.14, theme::rgb(0xe3, 0xf4, 0xff));
        }
        NewsBiome::AuroraFrost => {
            // Snow-laden frost spruce + cozy warm-lit cabin silhouette
            box_uv(&mut mesh, 0.60, 0.64, anchor_base - 0.04, anchor_base + 0.05, theme::rgb(0x3a, 0x2f, 0x2b));
            box_uv(&mut mesh, 0.54, 0.70, anchor_base - 0.14, anchor_base - 0.03, theme::rgb(0x21, 0x4d, 0x4c));
            box_uv(&mut mesh, 0.56, 0.68, anchor_base - 0.23, anchor_base - 0.13, theme::rgb(0x34, 0x6f, 0x67));
            box_uv(&mut mesh, 0.59, 0.65, anchor_base - 0.30, anchor_base - 0.22, theme::rgb(0xd9, 0xf2, 0xfa));
            box_uv(&mut mesh, 0.56, 0.61, anchor_base - 0.22, anchor_base - 0.19, theme::rgb(0xc8, 0xe8, 0xf5));

            box_uv(&mut mesh, 0.74, 0.89, anchor_base - 0.14, anchor_base + 0.01, theme::rgb(0x2c, 0x26, 0x2b));
            box_uv(&mut mesh, 0.72, 0.91, anchor_base - 0.20, anchor_base - 0.13, theme::rgb(0x49, 0x5d, 0x70));
            box_uv(&mut mesh, 0.75, 0.88, anchor_base - 0.23, anchor_base - 0.19, theme::rgb(0xd9, 0xf0, 0xf8));
            box_uv(&mut mesh, 0.79, 0.84, anchor_base - 0.09, anchor_base - 0.03, theme::rgb(0xff, 0xd4, 0x78));
        }
        NewsBiome::ClassicHorizon => {
            // Classic blocky Minecraft oak tree silhouette
            box_uv(&mut mesh, 0.72, 0.77, anchor_base - 0.13, anchor_base + 0.02, theme::rgb(0x66, 0x47, 0x2c));
            box_uv(&mut mesh, 0.63, 0.86, anchor_base - 0.26, anchor_base - 0.12, theme::rgb(0x37, 0x7e, 0x3b));
            box_uv(&mut mesh, 0.63, 0.77, anchor_base - 0.26, anchor_base - 0.14, theme::rgb(0x57, 0xa9, 0x4c));
            box_uv(&mut mesh, 0.67, 0.82, anchor_base - 0.34, anchor_base - 0.24, theme::rgb(0x7c, 0xc9, 0x62));
        }
    }

    if !mesh.indices.is_empty() {
        painter.add(egui::Shape::Mesh(std::sync::Arc::new(mesh)));
    }
    let frame_col = if p.is_dark {
        Color32::from_rgba_unmultiplied(255, 255, 255, 24)
    } else {
        Color32::from_rgba_unmultiplied(18, 36, 68, 22)
    };
    painter.rect_stroke(
        rect,
        CornerRadius::same(corner_r.round() as u8),
        Stroke::new(1.0, frame_col),
        StrokeKind::Inside,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_manifest_featured_cover(
    ctx: &egui::Context,
    ui: &mut Ui,
    p: &Palette,
    anim_id: Id,
    item: &CuratedNewsEntry,
    installed: bool,
    width: f32,
    reduced_motion: bool,
) -> bool {
    let height = 86.0_f32;
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let hover = home_anim(ctx, anim_id.with("hover"), resp.hovered(), reduced_motion, ANIM_HOVER_S);
    let press = home_anim(
        ctx,
        anim_id.with("press"),
        resp.is_pointer_button_down_on(),
        reduced_motion,
        ANIM_PRESS_S,
    );

    let tone = if item.accent_snapshot { p.warn } else { p.accent };
    let rest_fill = theme::blend(p.surface, p.surface_alt, if p.is_dark { 0.36 } else { 0.40 });
    let hover_fill = theme::blend(rest_fill, tone, if p.is_dark { 0.11 } else { 0.055 });
    let press_fill = theme::blend(rest_fill, tone, if p.is_dark { 0.18 } else { 0.10 });
    let fill = theme::blend(theme::blend(rest_fill, hover_fill, hover), press_fill, press);

    let rest_border = theme::blend(p.surface, p.border_subtle, if p.is_dark { 0.62 } else { 0.54 });
    let hover_border = theme::blend(rest_border, tone, if p.is_dark { 0.44 } else { 0.32 });
    let press_border = theme::blend(rest_border, tone, if p.is_dark { 0.60 } else { 0.46 });
    let border = theme::blend(theme::blend(rest_border, hover_border, hover), press_border, press);
    let radius = p.control_radius();
    let ppp = ctx.pixels_per_point();

    let clip = ui.clip_rect().intersect(rect);
    if clip.is_positive() {
        let pad = 8.0_f32;
        let cover_h = (height - pad * 2.0).max(48.0);
        let cover_w = (rect.width() * 0.36)
            .clamp(92.0, 136.0)
            .min((rect.width() * 0.44).floor())
            .max(76.0);
        let cover = Rect::from_min_size(
            pos2(
                theme::snap_to_pixel(rect.left() + pad, ppp),
                theme::snap_to_pixel(rect.top() + pad, ppp),
            ),
            vec2(cover_w, cover_h),
        );
        let x = cover.right() + 12.0;
        let chev_reserve = 22.0_f32;
        let budget = (rect.right() - x - chev_reserve).max(24.0);

        let cap_font = TextToken::Caption.font_id(ctx);
        let title_font = TextToken::CardTitle.font_id(ctx);
        let eyebrow_shown = widgets::elide_string(
            ui,
            item.label,
            cap_font.clone(),
            (budget - 10.0).max(16.0),
        );
        let eyebrow_w = ui.fonts_mut(|f| {
            f.layout_no_wrap(eyebrow_shown.clone(), cap_font.clone(), p.text)
                .size()
                .x
        });
        let installed_tag = "已安装";
        let installed_w = if installed {
            ui.fonts_mut(|f| {
                f.layout_no_wrap(installed_tag.to_owned(), cap_font.clone(), p.ok)
                    .size()
                    .x
            })
        } else {
            0.0
        };
        let show_installed_inline = installed && (21.0 + eyebrow_w + installed_w <= budget);

        let title_full = format!("Minecraft {}", item.id);
        let title_shown = widgets::elide_string(ui, &title_full, title_font.clone(), budget);

        let meta_full = match item.release_date.as_deref() {
            Some(date) => format!("{date} · Mojang 官方清单"),
            None => "Mojang 官方清单".to_owned(),
        };
        let meta_shown = widgets::elide_string(ui, &meta_full, cap_font.clone(), budget);

        let tone_fg = theme::readable_on(fill, tone);
        let ok_fg = theme::readable_on(fill, p.ok);
        let chev_col = theme::blend(p.faint, tone_fg, hover.max(press));

        let painter = ui.painter().with_clip_rect(clip);
        painter.rect_filled(rect, radius, fill);
        painter.rect_stroke(rect, radius, Stroke::new(1.0, border), StrokeKind::Inside);
        if resp.has_focus() {
            painter.rect_stroke(rect, radius, widgets::focus_stroke(p, &resp), StrokeKind::Inside);
        }

        paint_news_cover(&painter, cover, &item.release_type, &item.id, p, ppp);

        let y1 = theme::snap_to_pixel(rect.top() + 21.0, ppp);
        let y2 = theme::snap_to_pixel(rect.top() + 43.0, ppp);
        let y3 = theme::snap_to_pixel(rect.top() + 65.0, ppp);

        painter.circle_filled(pos2(theme::snap_to_pixel(x + 2.5, ppp), y1), 2.5, tone_fg);
        painter.text(pos2(x + 9.0, y1), Align2::LEFT_CENTER, &eyebrow_shown, cap_font.clone(), tone_fg);
        if show_installed_inline {
            let sep_x = x + 9.0 + eyebrow_w + 5.0;
            painter.text(pos2(sep_x, y1), Align2::LEFT_CENTER, "·", cap_font.clone(), p.faint);
            painter.text(pos2(sep_x + 7.0, y1), Align2::LEFT_CENTER, installed_tag, cap_font.clone(), ok_fg);
        }
        painter.text(pos2(x, y2), Align2::LEFT_CENTER, &title_shown, title_font, p.text);
        painter.text(pos2(x, y3), Align2::LEFT_CENTER, &meta_shown, cap_font, p.muted);

        icons::paint(
            &painter,
            Rect::from_center_size(pos2(rect.right() - 12.0, rect.center().y), vec2(12.0, 12.0)),
            Icon::ChevronRight,
            chev_col,
        );
    }

    let tip = format!(
        "Mojang 官方版本清单 · {}：Minecraft {}{}{}\n点击前往版本管理查看",
        item.label,
        item.id,
        item.release_date
            .as_deref()
            .map(|d| format!("（{d}）"))
            .unwrap_or_default(),
        if installed { " · 已安装" } else { "" },
    );
    resp.widget_info(|| {
        WidgetInfo::labeled(Role::Button, true, format!("{} Minecraft {}", item.label, item.id))
    });
    resp.on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tip)
        .clicked()
}

#[allow(clippy::too_many_arguments)]
fn draw_manifest_text_row(
    ctx: &egui::Context,
    ui: &mut Ui,
    p: &Palette,
    anim_id: Id,
    item: &CuratedNewsEntry,
    installed: bool,
    width: f32,
    reduced_motion: bool,
) -> bool {
    let height = 32.0_f32;
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let hover = home_anim(ctx, anim_id.with("hover"), resp.hovered(), reduced_motion, ANIM_HOVER_S);
    let press = home_anim(
        ctx,
        anim_id.with("press"),
        resp.is_pointer_button_down_on(),
        reduced_motion,
        ANIM_PRESS_S,
    );
    let tone = if item.accent_snapshot {
        p.warn
    } else if item.release_type == "release" {
        p.accent
    } else {
        p.muted
    };
    let hover_bg = theme::blend(p.surface, p.accent, if p.is_dark { 0.10 } else { 0.05 });
    let press_bg = theme::blend(p.surface, p.accent, if p.is_dark { 0.17 } else { 0.095 });
    let fill = theme::blend(theme::blend(p.surface, hover_bg, hover), press_bg, press);
    let ppp = ctx.pixels_per_point();

    let clip = ui.clip_rect().intersect(rect);
    if clip.is_positive() {
        let id_font = TextToken::BodyStrong.font_id(ctx);
        let cap_font = TextToken::Caption.font_id(ctx);

        let (right_text, right_col) = if installed {
            let txt = match item.release_date.as_deref() {
                Some(date) if rect.width() >= 300.0 => format!("已安装 · {date}"),
                _ => "已安装".to_owned(),
            };
            (txt, theme::readable_on(fill, p.ok))
        } else if let Some(date) = item.release_date.as_deref() {
            (date.to_owned(), p.faint)
        } else {
            (String::new(), p.faint)
        };

        let right_w = if right_text.is_empty() {
            0.0
        } else {
            ui.fonts_mut(|f| {
                f.layout_no_wrap(right_text.clone(), cap_font.clone(), right_col)
                    .size()
                    .x
            })
        };
        let show_right = !right_text.is_empty() && rect.width() >= right_w + 130.0;
        let chev_x = rect.right() - 10.0;
        let right_text_x = rect.right() - 22.0;
        let left_limit = if show_right {
            right_text_x - right_w - 10.0
        } else {
            right_text_x - 4.0
        };

        let x = rect.left() + 8.0;
        let id_x = x + 11.0;
        let left_budget = (left_limit - id_x).max(24.0);
        let label_w = ui.fonts_mut(|f| {
            f.layout_no_wrap(item.label.to_owned(), cap_font.clone(), p.muted)
                .size()
                .x
        });
        let show_label_sep = left_budget >= label_w + 52.0;
        let shown_id = if show_label_sep {
            widgets::elide_string(
                ui,
                &item.id,
                id_font.clone(),
                (left_budget - label_w - 8.0).max(20.0),
            )
        } else {
            widgets::elide_string(ui, &item.id, id_font.clone(), left_budget)
        };
        let shown_id_w = if show_label_sep {
            ui.fonts_mut(|f| {
                f.layout_no_wrap(shown_id.clone(), id_font.clone(), p.text)
                    .size()
                    .x
            })
        } else {
            0.0
        };

        let tone_fg = theme::readable_on(fill, tone);
        let label_col = if item.accent_snapshot { tone_fg } else { p.muted };
        let chev_col = theme::blend(p.faint, p.muted, hover.max(press));
        let cy = theme::snap_to_pixel(rect.center().y, ppp);

        let painter = ui.painter().with_clip_rect(clip);
        if hover > 0.01 || press > 0.01 {
            painter.rect_filled(rect, p.compact_radius(), fill);
        }
        if resp.has_focus() {
            painter.rect_stroke(
                rect,
                p.compact_radius(),
                widgets::focus_stroke(p, &resp),
                StrokeKind::Inside,
            );
        }

        painter.circle_filled(pos2(theme::snap_to_pixel(x + 2.5, ppp), cy), 2.4, tone_fg);
        painter.text(pos2(id_x, cy), Align2::LEFT_CENTER, &shown_id, id_font, p.text);
        if show_label_sep {
            painter.text(
                pos2(id_x + shown_id_w + 8.0, cy),
                Align2::LEFT_CENTER,
                item.label,
                cap_font.clone(),
                label_col,
            );
        }
        if show_right {
            painter.text(
                pos2(right_text_x, cy),
                Align2::RIGHT_CENTER,
                &right_text,
                cap_font,
                right_col,
            );
        }
        icons::paint(
            &painter,
            Rect::from_center_size(pos2(chev_x, cy), vec2(11.0, 11.0)),
            Icon::ChevronRight,
            chev_col,
        );
    }

    let tip = format!(
        "Mojang 官方版本清单 · {}：{}{}{}",
        item.label,
        item.id,
        item.release_date
            .as_deref()
            .map(|d| format!("（{d}）"))
            .unwrap_or_default(),
        if installed { " · 已安装" } else { "" },
    );
    resp.widget_info(|| {
        WidgetInfo::labeled(Role::Button, true, format!("查看版本 {}（{}）", item.id, item.label))
    });
    resp.on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tip)
        .clicked()
}

/// 左侧启动面板无框轻量化次级按钮（静息极轻柔、悬停显露主题微tint，告别灰色矩形感）。
#[allow(clippy::too_many_arguments)]
fn draw_panel_quiet_action_btn(
    ctx: &egui::Context,
    ui: &mut Ui,
    p: &Palette,
    anim_id: Id,
    icon: Icon,
    label: &str,
    tooltip: &str,
    enabled: bool,
    reduced_motion: bool,
    width: f32,
    height: f32,
) -> bool {
    let effective = enabled && ui.is_enabled();
    let sense = if effective { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), sense);
    let hovered = effective && resp.hovered();
    let pressed = effective && resp.is_pointer_button_down_on();
    let hover_t = home_anim(ctx, anim_id.with("hover"), hovered, reduced_motion, ANIM_HOVER_S);
    let press_t = home_anim(ctx, anim_id.with("press"), pressed, reduced_motion, ANIM_PRESS_S);

    let rest_fill = Color32::TRANSPARENT;
    let hover_fill = theme::blend(p.surface, p.accent, if p.is_dark { 0.12 } else { 0.07 });
    let press_fill = theme::blend(p.surface, p.accent, if p.is_dark { 0.18 } else { 0.12 });
    let fill = if !effective {
        Color32::TRANSPARENT
    } else {
        lerp_color(lerp_color(rest_fill, hover_fill, hover_t), press_fill, press_t)
    };
    let fg = if !effective {
        p.faint
    } else if hovered || pressed {
        theme::readable_on(p.surface, p.accent)
    } else {
        p.muted
    };

    let radius = p.control_radius();
    let icon_s = 13.5_f32;
    let gap = 5.0_f32;
    let pad_x = 6.0_f32;
    let font_id = TextToken::Aux.font_id(ctx);
    let text_budget = (rect.width() - pad_x * 2.0 - icon_s - gap).max(16.0);
    let shown = widgets::elide_string(ui, label, font_id.clone(), text_budget);
    let text_w = ui.fonts_mut(|f| f.layout_no_wrap(shown.clone(), font_id.clone(), fg).size().x);
    let content_w = icon_s + gap + text_w;
    let ppp = ctx.pixels_per_point();
    let start_x = theme::snap_to_pixel(
        (rect.center().x - content_w * 0.5).max(rect.left() + pad_x),
        ppp,
    );
    let cy = theme::snap_to_pixel(rect.center().y, ppp);

    let painter = ui.painter();
    if fill != Color32::TRANSPARENT {
        painter.rect_filled(rect, radius, fill);
    }
    if resp.has_focus() {
        painter.rect_stroke(
            rect.expand(1.0),
            radius,
            widgets::focus_stroke(p, &resp),
            StrokeKind::Outside,
        );
    }
    let ir = Rect::from_min_size(
        pos2(start_x, theme::snap_to_pixel(cy - icon_s * 0.5, ppp)),
        vec2(icon_s, icon_s),
    );
    icons::paint(painter, ir, icon, fg);
    painter.text(pos2(ir.right() + gap, cy), Align2::LEFT_CENTER, &shown, font_id, fg);

    resp.widget_info(|| WidgetInfo::labeled(Role::Button, effective, label.to_owned()));
    let resp = if effective {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };
    let clicked = effective && resp.clicked();
    if !tooltip.is_empty() {
        let _ = resp.on_hover_text(tooltip);
    }
    clicked
}

#[allow(clippy::too_many_arguments)]
fn draw_quiet_inline_link(
    ctx: &egui::Context,
    ui: &mut Ui,
    p: &Palette,
    anim_id: Id,
    icon: Option<Icon>,
    label: &str,
    tooltip: &str,
    enabled: bool,
    reduced_motion: bool,
) -> bool {
    let effective = enabled && ui.is_enabled();
    let font_id = TextToken::Caption.font_id(ctx);
    let text_w = ui.fonts_mut(|f| {
        f.layout_no_wrap(label.to_owned(), font_id.clone(), Color32::WHITE)
            .size()
            .x
    });
    let icon_s = 12.0_f32;
    let gap = if icon.is_some() { 4.0 } else { 0.0 };
    let pad_x = 6.0_f32;
    let h = 22.0_f32;
    let w = (pad_x * 2.0 + if icon.is_some() { icon_s } else { 0.0 } + gap + text_w).ceil();
    let sense = if effective { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), sense);
    let hovered = effective && resp.hovered();
    let pressed = effective && resp.is_pointer_button_down_on();
    let hover_t = home_anim(ctx, anim_id.with("hover"), hovered, reduced_motion, ANIM_HOVER_S);
    let press_t = home_anim(ctx, anim_id.with("press"), pressed, reduced_motion, ANIM_PRESS_S);

    let fill = if !effective {
        Color32::TRANSPARENT
    } else if hover_t > 0.01 || press_t > 0.01 {
        lerp_color(
            lerp_color(Color32::TRANSPARENT, p.control_hover(), hover_t),
            p.control_pressed(),
            press_t,
        )
    } else {
        Color32::TRANSPARENT
    };
    let fg = if !effective {
        p.faint
    } else {
        theme::blend(p.muted, theme::readable_on(p.surface, p.accent), hover_t.max(press_t))
    };

    let radius = p.compact_radius();
    let ppp = ctx.pixels_per_point();
    let cy = theme::snap_to_pixel(rect.center().y, ppp);
    let painter = ui.painter();
    if fill != Color32::TRANSPARENT {
        painter.rect_filled(rect, radius, fill);
    }
    if resp.has_focus() {
        painter.rect_stroke(
            rect.expand(1.0),
            radius,
            widgets::focus_stroke(p, &resp),
            StrokeKind::Outside,
        );
    }

    let trailing_chevron = icon == Some(Icon::ChevronRight);
    if let Some(kind) = icon {
        if trailing_chevron {
            painter.text(pos2(rect.left() + pad_x, cy), Align2::LEFT_CENTER, label, font_id, fg);
            let ir = Rect::from_min_size(
                pos2(
                    theme::snap_to_pixel(rect.right() - pad_x - icon_s, ppp),
                    theme::snap_to_pixel(cy - icon_s * 0.5, ppp),
                ),
                vec2(icon_s, icon_s),
            );
            icons::paint(painter, ir, kind, fg);
        } else {
            let ir = Rect::from_min_size(
                pos2(
                    theme::snap_to_pixel(rect.left() + pad_x, ppp),
                    theme::snap_to_pixel(cy - icon_s * 0.5, ppp),
                ),
                vec2(icon_s, icon_s),
            );
            icons::paint(painter, ir, kind, fg);
            painter.text(pos2(ir.right() + gap, cy), Align2::LEFT_CENTER, label, font_id, fg);
        }
    } else {
        painter.text(pos2(rect.center().x, cy), Align2::CENTER_CENTER, label, font_id, fg);
    }

    resp.widget_info(|| WidgetInfo::labeled(Role::Button, effective, label.to_owned()));
    let resp = if effective {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };
    let clicked = effective && resp.clicked();
    if !tooltip.is_empty() {
        let _ = resp.on_hover_text(tooltip);
    }
    clicked
}

fn draw_customize_trigger_btn(
    ctx: &egui::Context,
    ui: &mut Ui,
    p: &Palette,
    is_open: bool,
    reduced_motion: bool,
) -> (Rect, bool) {
    let label = "自定义主页";
    let font_id = TextToken::Aux.font_id(ctx);
    let text_w = ui.fonts_mut(|f| {
        f.layout_no_wrap(label.to_owned(), font_id.clone(), Color32::WHITE)
            .size()
            .x
    });
    let icon_s = 13.5_f32;
    let gap = 6.0_f32;
    let pad_x = 10.0_f32;
    let h = 30.0_f32;
    let w = (pad_x * 2.0 + icon_s + gap + text_w).ceil();
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    let hover_t = home_anim(
        ctx,
        Id::new("home-customize-btn-hover"),
        hovered || is_open,
        reduced_motion,
        ANIM_HOVER_S,
    );
    let press_t = home_anim(
        ctx,
        Id::new("home-customize-btn-press"),
        pressed,
        reduced_motion,
        ANIM_PRESS_S,
    );

    let fill = if is_open {
        lerp_color(p.accent_soft, p.accent_soft_pressed(), press_t)
    } else {
        lerp_color(
            lerp_color(p.surface, p.control_hover(), hover_t),
            p.control_pressed(),
            press_t,
        )
    };
    let border = if is_open {
        p.control_border_selected()
    } else {
        lerp_color(
            theme::blend(p.bg, p.border_subtle, 0.56),
            p.border,
            hover_t.max(press_t),
        )
    };
    let fg = if is_open {
        p.accent_soft_text
    } else if hovered || pressed {
        p.text
    } else {
        p.muted
    };
    let icon_col = if is_open {
        theme::readable_on(fill, p.accent)
    } else {
        fg
    };

    let radius = p.control_radius();
    let ppp = ctx.pixels_per_point();
    let cy = theme::snap_to_pixel(rect.center().y, ppp);
    let painter = ui.painter();
    painter.rect_filled(rect, radius, fill);
    painter.rect_stroke(rect, radius, Stroke::new(1.0, border), StrokeKind::Inside);
    if resp.has_focus() {
        painter.rect_stroke(
            rect.expand(1.5),
            radius,
            widgets::focus_stroke(p, &resp),
            StrokeKind::Outside,
        );
    }
    let ir = Rect::from_min_size(
        pos2(
            theme::snap_to_pixel(rect.left() + pad_x, ppp),
            theme::snap_to_pixel(cy - icon_s * 0.5, ppp),
        ),
        vec2(icon_s, icon_s),
    );
    icons::paint(painter, ir, Icon::Sliders, icon_col);
    painter.text(pos2(ir.right() + gap, cy), Align2::LEFT_CENTER, label, font_id, fg);

    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, label.to_owned()));
    let resp = resp
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text("显示或隐藏右侧主页内容模块");
    (rect, resp.clicked())
}

#[allow(clippy::too_many_arguments)]
fn draw_customize_toggle_row(
    ctx: &egui::Context,
    ui: &mut Ui,
    p: &Palette,
    id: Id,
    title: &str,
    desc: &str,
    on: &mut bool,
    enabled: bool,
    reduced_motion: bool,
    width: f32,
) {
    let row_h = 42.0_f32;
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(width, row_h), sense);
    if enabled && resp.clicked() {
        *on = !*on;
    }

    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let hover_t = home_anim(ctx, id.with("row-hover"), hovered, reduced_motion, ANIM_HOVER_S);
    let toggle_t = home_anim(ctx, id.with("toggle-on"), *on, reduced_motion, ANIM_TOGGLE_S);

    let row_fill = if !enabled {
        Color32::TRANSPARENT
    } else if pressed {
        p.control_pressed()
    } else if hover_t > 0.01 {
        lerp_color(Color32::TRANSPARENT, p.control_hover(), hover_t)
    } else {
        Color32::TRANSPARENT
    };
    let radius = p.compact_radius();
    let ppp = ctx.pixels_per_point();

    let track_w = 38.0_f32;
    let track_h = 20.0_f32;
    let track_rect = Rect::from_min_size(
        pos2(
            theme::snap_to_pixel(rect.right() - 6.0 - track_w, ppp),
            theme::snap_to_pixel(rect.center().y - track_h * 0.5, ppp),
        ),
        vec2(track_w, track_h),
    );
    let text_x = rect.left() + 6.0;
    let text_budget = (track_rect.left() - text_x - 10.0).max(40.0);
    let title_font = TextToken::BodyStrong.font_id(ctx);
    let desc_font = TextToken::Caption.font_id(ctx);
    let shown_title = widgets::elide_string(ui, title, title_font.clone(), text_budget);
    let shown_desc = widgets::elide_string(ui, desc, desc_font.clone(), text_budget);

    let painter = ui.painter();
    if row_fill != Color32::TRANSPARENT {
        painter.rect_filled(rect, radius, row_fill);
    }
    if resp.has_focus() {
        painter.rect_stroke(
            rect,
            radius,
            widgets::focus_stroke(p, &resp),
            StrokeKind::Inside,
        );
    }

    let title_col = if enabled { p.text } else { p.faint };
    let desc_col = if enabled { p.muted } else { p.faint };
    painter.text(
        pos2(text_x, theme::snap_to_pixel(rect.center().y - 7.5, ppp)),
        Align2::LEFT_CENTER,
        &shown_title,
        title_font,
        title_col,
    );
    painter.text(
        pos2(text_x, theme::snap_to_pixel(rect.center().y + 8.5, ppp)),
        Align2::LEFT_CENTER,
        &shown_desc,
        desc_font,
        desc_col,
    );

    let track_r = p.pill_radius(track_h);
    let off_fill = if enabled {
        p.control_bg()
    } else {
        p.control_disabled_bg()
    };
    let on_fill = if enabled {
        p.accent
    } else {
        theme::blend(p.control_disabled_bg(), p.accent, 0.35)
    };
    let track_fill = theme::blend(off_fill, on_fill, toggle_t);
    painter.rect_filled(track_rect, track_r, track_fill);
    if toggle_t < 0.5 {
        painter.rect_stroke(
            track_rect,
            track_r,
            Stroke::new(
                1.0,
                if enabled {
                    p.border
                } else {
                    p.control_disabled_border()
                },
            ),
            StrokeKind::Inside,
        );
    }

    let travel_min = track_rect.left() + track_h * 0.5;
    let travel_max = track_rect.right() - track_h * 0.5;
    let thumb_x = theme::snap_to_pixel(travel_min + (travel_max - travel_min) * toggle_t, ppp);
    let thumb_y = theme::snap_to_pixel(track_rect.center().y, ppp);
    let thumb_col = if !enabled {
        p.faint
    } else if toggle_t >= 0.5 {
        p.accent_text
    } else if p.is_dark {
        p.muted
    } else {
        p.surface
    };
    painter.circle_filled(pos2(thumb_x, thumb_y), 6.8, thumb_col);

    let state_word = if *on { "开启" } else { "关闭" };
    resp.widget_info(|| {
        WidgetInfo::labeled(Role::Button, enabled, format!("{title}：{state_word}"))
    });
    if enabled {
        let _ = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_recent_instance_row(
    ctx: &egui::Context,
    ui: &mut Ui,
    p: &Palette,
    inst: &Instance,
    is_selected: bool,
    running: bool,
    exit_error: Option<i32>,
    installed: bool,
    unplayed_selected_hint: bool,
    width: f32,
    reduced_motion: bool,
) -> Option<RecentInstanceAction> {
    let row_h = 52.0_f32;
    let action_btn_w = 28.0_f32;
    let action_right_pad = 8.0_f32;
    let main_w = (width - action_btn_w - action_right_pad - 6.0).max(120.0);
    let ppp = ctx.pixels_per_point();

    let mut out = None;
    let row_id = Id::new("home-recent-inst-row").with(&inst.id);
    let (row_rect, _) = ui.allocate_exact_size(vec2(width, row_h), Sense::hover());

    let main_rect = Rect::from_min_size(row_rect.min, vec2(main_w, row_h));
    let edit_rect = Rect::from_min_size(
        pos2(
            theme::snap_to_pixel(row_rect.right() - action_right_pad - action_btn_w, ppp),
            theme::snap_to_pixel(row_rect.center().y - action_btn_w * 0.5, ppp),
        ),
        vec2(action_btn_w, action_btn_w),
    );

    let main_resp = ui.interact(main_rect, row_id.with("select"), Sense::click());
    let edit_resp = ui.interact(edit_rect, row_id.with("edit"), Sense::click());

    let row_hovered = main_resp.hovered() || edit_resp.hovered();
    let row_pressed = main_resp.is_pointer_button_down_on();
    let hover_t = home_anim(ctx, row_id.with("hover"), row_hovered, reduced_motion, ANIM_HOVER_S);
    let press_t = home_anim(ctx, row_id.with("press"), row_pressed, reduced_motion, ANIM_PRESS_S);

    let active_tint = is_selected && !unplayed_selected_hint;
    let select_t = home_anim(ctx, row_id.with("select-anim"), active_tint, reduced_motion, ANIM_SELECT_S);

    let unselected_rest = if unplayed_selected_hint {
        theme::blend(p.surface, p.surface_alt, if p.is_dark { 0.45 } else { 0.52 })
    } else {
        p.surface
    };
    let selected_rest = theme::blend(p.surface, p.accent, if p.is_dark { 0.14 } else { 0.07 });
    let unselected_hover = theme::blend(unselected_rest, p.accent, if p.is_dark { 0.09 } else { 0.045 });
    let selected_hover = theme::blend(selected_rest, p.accent, if p.is_dark { 0.10 } else { 0.055 });
    let unselected_press = theme::blend(p.control_pressed(), p.accent, if p.is_dark { 0.12 } else { 0.06 });
    let selected_press = theme::blend(selected_rest, p.accent, if p.is_dark { 0.24 } else { 0.15 });

    let rest_opaque = theme::blend(unselected_rest, selected_rest, select_t);
    let hover_opaque = theme::blend(unselected_hover, selected_hover, select_t);
    let press_opaque = theme::blend(unselected_press, selected_press, select_t);
    let row_opaque = theme::blend(theme::blend(rest_opaque, hover_opaque, hover_t), press_opaque, press_t);
    let draw_fill = unplayed_selected_hint || select_t > 0.01 || hover_t > 0.01 || press_t > 0.01;

    let border_col = if select_t > 0.01 || hover_t > 0.01 || press_t > 0.01 {
        let unsel_b = theme::blend(
            theme::blend(p.surface, p.border_subtle, if p.is_dark { 0.80 } else { 0.68 }),
            theme::blend(p.border_subtle, p.accent, 0.28),
            press_t,
        );
        let unsel_shown = theme::blend(row_opaque, unsel_b, hover_t.max(press_t));
        let sel_strength = if p.is_dark {
            0.36 + 0.16 * hover_t + 0.16 * press_t
        } else {
            0.26 + 0.14 * hover_t + 0.16 * press_t
        };
        let sel_b = theme::blend(p.surface, p.accent, sel_strength);
        Some(theme::blend(unsel_shown, sel_b, select_t))
    } else {
        None
    };

    let emb_side = 28.0_f32;
    let left_pad = 12.0_f32;
    let emb_rect = Rect::from_min_size(
        pos2(
            theme::snap_to_pixel(row_rect.left() + left_pad, ppp),
            theme::snap_to_pixel(row_rect.center().y - emb_side * 0.5, ppp),
        ),
        vec2(emb_side, emb_side),
    );

    let (status_word, status_dot, status_fg) = if running {
        ("运行中", p.ok, theme::readable_on(row_opaque, p.ok))
    } else if exit_error.is_some() {
        ("异常退出", p.danger, theme::readable_on(row_opaque, p.danger))
    } else if !installed {
        ("未安装", p.warn, theme::readable_on(row_opaque, p.warn))
    } else {
        ("", Color32::TRANSPARENT, p.muted)
    };
    let status_font = TextToken::Caption.font_id(ctx);
    let status_w = if status_word.is_empty() {
        0.0
    } else {
        ui.fonts_mut(|f| {
            f.layout_no_wrap(status_word.to_owned(), status_font.clone(), status_fg)
                .size()
                .x
        })
    };
    let status_block_w = if status_word.is_empty() { 0.0 } else { status_w + 14.0 };
    let status_right = edit_rect.left() - 10.0;

    let text_left = emb_rect.right() + 12.0;
    let text_budget = (status_right - status_block_w - text_left - 8.0).max(48.0);

    let name_font = TextToken::BodyStrong.font_id(ctx);
    let sub_font = TextToken::Caption.font_id(ctx);
    let shown_name = widgets::elide_string(ui, &inst.name, name_font.clone(), text_budget);
    let meta = if let Some(date) = inst.last_played.and_then(short_date_ms) {
        format!("MC {} · {} · {date}", inst.version_id, loader_label(inst.loader))
    } else {
        format!("MC {} · {}", inst.version_id, loader_label(inst.loader))
    };
    let shown_meta = widgets::elide_string(ui, &meta, sub_font.clone(), text_budget);

    let row_r = p.control_radius();
    let painter = ui.painter();
    if draw_fill {
        painter.rect_filled(row_rect, row_r, row_opaque);
    }
    if let Some(bc) = border_col {
        painter.rect_stroke(row_rect, row_r, Stroke::new(1.0, bc), StrokeKind::Inside);
    }
    if main_resp.has_focus() {
        painter.rect_stroke(
            main_rect.shrink(1.0),
            row_r,
            widgets::focus_stroke(p, &main_resp),
            StrokeKind::Inside,
        );
    }

    let custom_accent = theme::parse_hex_accent(&inst.accent);
    paint_pixel_game_icon(painter, emb_rect, inst.loader, custom_accent, p, ppp);

    let name_y = theme::snap_to_pixel(row_rect.center().y - 8.5, ppp);
    let meta_y = theme::snap_to_pixel(row_rect.center().y + 8.5, ppp);
    let name_col = theme::readable_on(row_opaque, p.text);
    painter.text(pos2(text_left, name_y), Align2::LEFT_CENTER, &shown_name, name_font, name_col);
    painter.text(pos2(text_left, meta_y), Align2::LEFT_CENTER, &shown_meta, sub_font, p.muted);

    // 仅在运行中 / 异常退出 / 未安装时呈现克制状态点与文案，零冗余徽章
    let cy = theme::snap_to_pixel(row_rect.center().y, ppp);
    if !status_word.is_empty() {
        painter.text(pos2(status_right, cy), Align2::RIGHT_CENTER, status_word, status_font, status_fg);
        painter.circle_filled(
            pos2(theme::snap_to_pixel(status_right - status_w - 6.0, ppp), cy),
            2.6,
            status_dot,
        );
    }

    // 右侧实例设置快捷图标：静息柔和低存在感，悬停/聚焦平滑显露，始终键盘可达
    let edit_hov = edit_resp.hovered();
    let edit_prs = edit_resp.is_pointer_button_down_on();
    let edit_hover_t = home_anim(ctx, row_id.with("edit-hover"), edit_hov, reduced_motion, ANIM_HOVER_S);
    let edit_press_t = home_anim(ctx, row_id.with("edit-press"), edit_prs, reduced_motion, ANIM_PRESS_S);
    let edit_emphasis = edit_hover_t
        .max(edit_press_t)
        .max(if edit_resp.has_focus() { 1.0 } else { 0.0 });
    let edit_reveal = (0.48 + 0.52 * hover_t).max(edit_emphasis);
    let edit_fill = if edit_hover_t > 0.01 || edit_press_t > 0.01 {
        lerp_color(
            lerp_color(Color32::TRANSPARENT, p.control_hover(), edit_hover_t),
            p.control_pressed(),
            edit_press_t,
        )
    } else {
        Color32::TRANSPARENT
    };
    let edit_base_fg = theme::blend(p.muted, p.text, edit_emphasis);
    let edit_fg = theme::blend(row_opaque, edit_base_fg, edit_reveal);
    let btn_r = p.compact_radius();
    if edit_fill != Color32::TRANSPARENT {
        painter.rect_filled(edit_rect, btn_r, edit_fill);
    }
    if edit_resp.has_focus() {
        painter.rect_stroke(
            edit_rect.expand(1.0),
            btn_r,
            widgets::focus_stroke(p, &edit_resp),
            StrokeKind::Outside,
        );
    }
    icons::paint(painter, edit_rect.shrink(7.0), Icon::Edit, edit_fg);

    let main_accessible = if let Some(code) = exit_error {
        format!("选择实例 {}（异常退出，退出码 {code}）", inst.name)
    } else if !status_word.is_empty() {
        format!("选择实例 {}（{status_word}）", inst.name)
    } else {
        format!("选择实例 {}", inst.name)
    };
    main_resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, main_accessible.clone()));
    let main_resp = main_resp.on_hover_cursor(CursorIcon::PointingHand);
    if let Some(code) = exit_error {
        let _ = main_resp.clone().on_hover_text(format!(
            "{}\n{}\n最近一次进程异常退出（退出码 {code}）",
            inst.name, meta
        ));
    } else if shown_name != inst.name || shown_meta != meta {
        let _ = main_resp.clone().on_hover_text(format!("{}\n{}", inst.name, meta));
    }
    if main_resp.clicked() {
        out = Some(RecentInstanceAction::Select(inst.id.clone()));
    }

    let edit_label = format!("编辑 {}", inst.name);
    edit_resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, edit_label.clone()));
    if edit_resp
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text("打开实例设置")
        .clicked()
    {
        out = Some(RecentInstanceAction::Edit(inst.clone()));
    }

    out
}

fn draw_home_task_row(
    ctx: &egui::Context,
    ui: &mut Ui,
    p: &Palette,
    task: &TaskInfo,
    width: f32,
) -> Option<HomeTaskAction> {
    let mut out = None;
    let tone = match task.status {
        TaskStatus::Running | TaskStatus::Queued => p.accent,
        TaskStatus::Done => p.ok,
        TaskStatus::Error => p.danger,
        TaskStatus::Cancelled => p.muted,
    };
    let icon_kind = match task.status {
        TaskStatus::Done => Icon::Check,
        TaskStatus::Error => Icon::Error,
        TaskStatus::Cancelled => Icon::Info,
        TaskStatus::Running | TaskStatus::Queued => Icon::Download,
    };
    let cancelable =
        matches!(task.status, TaskStatus::Queued | TaskStatus::Running) && task.cancellable;
    let retryable =
        matches!(task.status, TaskStatus::Error | TaskStatus::Cancelled) && task.retryable;

    Frame::default()
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            let inner_w = (width - 28.0).max(140.0);
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.spacing_mut().item_spacing.y = 6.0;

            ui.horizontal(|ui| {
                ui.set_width(inner_w);
                ui.spacing_mut().item_spacing.x = 8.0;

                icons::icon(ui, icon_kind, 14.0, theme::readable_on(p.surface, tone));
                let kind_text = task_kind_label(task.kind);
                widgets::badge(ui, p, kind_text, Some(tone));

                let right_reserve = 74.0 + if cancelable || retryable { 66.0 } else { 0.0 };
                let title_budget = (inner_w - right_reserve - 84.0).max(60.0);
                let title_font = TextToken::BodyStrong.font_id(ctx);
                let shown_title = widgets::elide_string(ui, &task.title, title_font, title_budget);
                let lbl = ui.label(TextToken::BodyStrong.rich_text(ctx, &shown_title).color(p.text));
                if shown_title != task.title {
                    let _ = lbl.on_hover_text(&task.title);
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if cancelable
                        && widgets::action_btn(
                            ui,
                            p,
                            widgets::ButtonVariant::Secondary,
                            widgets::ControlSize::Sm,
                            None,
                            "取消",
                            false,
                            true,
                        )
                    {
                        out = Some(HomeTaskAction::Cancel(task.id.clone()));
                    } else if retryable
                        && widgets::action_btn(
                            ui,
                            p,
                            widgets::ButtonVariant::Secondary,
                            widgets::ControlSize::Sm,
                            None,
                            "重试",
                            false,
                            true,
                        )
                    {
                        out = Some(HomeTaskAction::Retry(task.id.clone()));
                    }
                    widgets::badge(ui, p, task_status_label(task.status), Some(tone));
                });
            });

            if matches!(task.status, TaskStatus::Running | TaskStatus::Queued) {
                widgets::startrail_progress(ui, p, task.progress / 100.0, true, tone);
            }

            let detail = if task.total_bytes > 0 {
                if task.message.is_empty() {
                    format!(
                        "{} / {}",
                        format_bytes(task.done_bytes),
                        format_bytes(task.total_bytes)
                    )
                } else {
                    format!(
                        "{} · {} / {}",
                        task.message,
                        format_bytes(task.done_bytes),
                        format_bytes(task.total_bytes)
                    )
                }
            } else {
                task.message.clone()
            };
            if !detail.is_empty() {
                let cap_font = TextToken::Caption.font_id(ctx);
                let shown = widgets::elide_string(ui, &detail, cap_font, inner_w);
                let lbl = ui.label(TextToken::Caption.rich_text(ctx, &shown).color(p.muted));
                if shown != detail {
                    let _ = lbl.on_hover_text(detail);
                }
            }
            if let Some(err) = task.error.as_deref() {
                ui.label(
                    TextToken::Caption.layout_job(
                        ctx,
                        err,
                        theme::readable_on(p.surface, p.danger),
                        inner_w,
                    ),
                );
            }
        });
    out
}

impl StarTrailApp {

    /// 独立 `Page::Instances` 实例管理页：完整迁移 R8 实例卡片网格、筛选、
    /// 新建/编辑/打开目录/克隆/删除/上下文菜单、当前实例快捷动作与任务面板。
    #[allow(dead_code)]
    pub(super) fn draw_instances(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        let appearance = self.active_appearance();

        if self.instances.is_empty() {
            widgets::panel_frame(&p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.add_space(16.0);
                    let (badge_rect, _) = ui.allocate_exact_size(vec2(52.0, 52.0), Sense::hover());
                    ui.painter().rect_filled(badge_rect, p.card_radius(), p.surface_alt);
                    ui.painter().rect_stroke(
                        badge_rect,
                        p.card_radius(),
                        Stroke::new(1.0, p.border_subtle),
                        StrokeKind::Inside,
                    );
                    icons::paint(ui.painter(), badge_rect.shrink(12.0), Icon::Cube, p.accent);
                    ui.add_space(12.0);
                    ui.label(widgets::hero_title_text("还没有游戏实例").color(p.text));
                    ui.add_space(6.0);
                    ui.label(
                        widgets::aux_text("创建实例并选择 Minecraft 版本与加载器，安装后即可启动。")
                            .color(p.muted),
                    );
                    ui.add_space(16.0);
                    if widgets::launch_cta(
                        ui,
                        &p,
                        Icon::Plus,
                        "创建第一个实例",
                        "",
                        false,
                        true,
                        ui.available_width().min(224.0),
                    ) {
                        self.dialogs.open_instance_editor(None);
                    }
                    ui.add_space(12.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if icons::quiet_button(ui, Icon::Versions, "浏览官方版本", &p, true) {
                            self.page = super::Page::Versions;
                        }
                        if icons::quiet_button(ui, Icon::Download, "前往下载中心", &p, true) {
                            self.page = super::Page::Download;
                        }
                    });
                    if self.account.mode == AccountMode::Offline && self.account.active_offline.is_some()
                    {
                        ui.add_space(8.0);
                        widgets::faint(
                            ui,
                            &p,
                            format!(
                                "离线档案「{}」· 仅单人/离线服",
                                self.account.display_name().unwrap_or("未选择")
                            ),
                        );
                    }
                    ui.add_space(16.0);
                });
            });
            if !self.tasks.is_empty() {
                ui.add_space(16.0);
                self.draw_task_panel(ctx, ui, false);
            }
            return;
        }

        // 顶部当前选中实例操作摘要条（零冗余大横幅，保留完整快捷操作与主动作）
        if let Some(inst) = self.selected().cloned().or_else(|| self.instances.first().cloned()) {
            self.draw_selected_instance_bar(ctx, ui, &inst);
            ui.add_space(if ui.available_width() < 780.0 { 16.0 } else { 20.0 });
        }

        let total_count = self.instances.len();
        widgets::section_plain(
            ui,
            &p,
            Icon::Cube,
            &format!("我的实例 ({total_count})"),
            self,
            |app, ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if icons::quiet_button(ui, Icon::Plus, "新建实例", &p, true) {
                    app.dialogs.open_instance_editor(None);
                }
                if icons::quiet_button(ui, Icon::Download, "下载中心", &p, true) {
                    app.page = super::Page::Download;
                }
            },
            |app, ui| {
                // 独立实例页始终提供轻量即时筛选，支持按名称、版本或加载器检索
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    icons::icon(ui, Icon::Search, 16.0, p.faint);
                    let input_w = (ui.available_width() - 64.0).clamp(140.0, 260.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut app.home.instance_filter)
                            .hint_text("按名称、版本或加载器筛选实例…")
                            .desired_width(input_w),
                    );
                    if !app.home.instance_filter.is_empty()
                        && widgets::ghost_btn(ui, &p, "清空", true)
                    {
                        app.home.instance_filter.clear();
                    }
                });
                ui.add_space(12.0);

                let q = app.home.instance_filter.trim().to_ascii_lowercase();
                let ids: Vec<String> = app
                    .instances
                    .iter()
                    .filter(|i| {
                        q.is_empty()
                            || i.name.to_ascii_lowercase().contains(&q)
                            || i.version_id.to_ascii_lowercase().contains(&q)
                            || loader_label(i.loader).to_ascii_lowercase().contains(&q)
                    })
                    .map(|i| i.id.clone())
                    .collect();

                if ids.is_empty() {
                    widgets::empty_state(
                        ui,
                        &p,
                        Icon::Search,
                        "没有匹配的实例",
                        "请尝试修改筛选关键词或清空筛选条件。",
                    );
                    return;
                }

                let net = ui.available_width();
                let (cols, col_w) = grid_layout(net, GRID_GAP, GRID_MIN_CARD, GRID_MAX_COLS);
                let card_h = card_min_height(appearance.density);
                for chunk in ids.chunks(cols) {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = GRID_GAP;
                        for id in chunk {
                            let (rect, _) =
                                ui.allocate_exact_size(Vec2::new(col_w, card_h), Sense::hover());
                            let mut child = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(rect)
                                    .layout(Layout::top_down(Align::LEFT)),
                            );
                            if let Some(inst) = app.instances.iter().find(|i| &i.id == id).cloned() {
                                app.draw_instance_card(ctx, &mut child, &inst, col_w, card_h);
                            }
                        }
                    });
                    ui.add_space(GRID_GAP);
                }
            },
        );

        if !self.tasks.is_empty() {
            ui.add_space(16.0);
            self.draw_task_panel(ctx, ui, true);
        }
    }

    fn draw_selected_instance_bar(&mut self, ctx: &egui::Context, ui: &mut Ui, inst: &Instance) {
        let p = self.palette;
        let running = self.is_running(&inst.id);
        let installed = instance_installed(&self.installed_versions, inst);
        let custom_accent = theme::parse_hex_accent(&inst.accent);
        let step = self.hero_action(inst);
        let enabled = !self.hero_busy();

        widgets::panel_frame(&p).show(ui, |ui| {
            let avail = ui.available_width().max(200.0);
            ui.set_width(avail);
            let stacked = avail < 640.0;

            let draw_info = |ui: &mut Ui, info_w: f32| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    let (er, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
                    icons::loader_emblem(ui.painter(), er, inst.loader, custom_accent, &p);
                    let text_w = (info_w - 48.0).max(80.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        let name_font = TextToken::SectionTitle.font_id(ctx);
                        let shown_name =
                            widgets::elide_string(ui, &inst.name, name_font, text_w);
                        ui.label(
                            TextToken::SectionTitle
                                .rich_text(ctx, shown_name)
                                .color(p.text),
                        );
                        let spec = format!(
                            "Minecraft {} · {} · {}",
                            inst.version_id,
                            loader_label(inst.loader),
                            format_memory_short(inst.memory_mb),
                        );
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let spec_font = TextToken::Aux.font_id(ctx);
                            let shown_spec = widgets::elide_string(
                                ui,
                                &spec,
                                spec_font,
                                (text_w - 72.0).max(60.0),
                            );
                            widgets::muted(ui, &p, shown_spec);
                            if running {
                                widgets::badge(ui, &p, "运行中", Some(p.ok));
                            } else if !installed {
                                widgets::badge(ui, &p, "未安装", Some(p.warn));
                            } else {
                                widgets::badge(ui, &p, "已就绪", Some(p.ok));
                            }
                        });
                    });
                });
            };

            let draw_actions = |app: &mut Self, ui: &mut Ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                    let cta_clicked = widgets::action_btn(
                        ui,
                        &p,
                        if step == HeroAction::Stop {
                            widgets::ButtonVariant::Danger
                        } else {
                            widgets::ButtonVariant::Primary
                        },
                        widgets::ControlSize::Lg,
                        Some(step.icon()),
                        step.label(),
                        false,
                        enabled,
                    );
                    if cta_clicked {
                        match step {
                            HeroAction::Stop => app.stop_instance(ctx, &inst.id),
                            HeroAction::Install => app.install_for_instance(ctx, inst),
                            HeroAction::ConfigClientId => {
                                app.page = super::Page::Settings;
                            }
                            HeroAction::SelectOffline | HeroAction::Login => {
                                app.dialogs.account_center = true;
                            }
                            HeroAction::Launch => app.launch_instance(ctx, inst),
                        }
                    }
                    if icons::quiet_button(ui, Icon::Edit, "编辑实例", &p, true) {
                        app.dialogs.open_instance_editor(Some(inst));
                    }
                    if icons::quiet_button(
                        ui,
                        Icon::Folder,
                        "打开目录",
                        &p,
                        !app.busy(RequestKind::OpenLocal),
                    ) {
                        app.open_instance_dir(ctx, &inst.id);
                    }
                    let menu_items = [
                        MenuAction {
                            id: "clone",
                            icon: Icon::CloneIcon,
                            label: "克隆实例",
                            danger: false,
                            enabled: true,
                        },
                        MenuAction {
                            id: "delete",
                            icon: Icon::Trash,
                            label: "删除实例",
                            danger: true,
                            enabled: true,
                        },
                    ];
                    if let Some(action) = widgets::overflow_menu(
                        ui,
                        &p,
                        "instances-selected-more-menu",
                        "更多",
                        &menu_items,
                    ) {
                        match action {
                            "clone" => app.dialogs.open_clone(inst.id.clone(), inst.name.clone()),
                            "delete" => {
                                app.dialogs.open_delete_instance(inst.id.clone(), inst.name.clone())
                            }
                            _ => {}
                        }
                    }
                });
            };

            if stacked {
                draw_info(ui, avail);
                ui.add_space(10.0);
                draw_actions(self, ui);
            } else {
                ui.horizontal(|ui| {
                    let action_reserve = 360.0_f32.min(avail * 0.52);
                    let info_w = (avail - action_reserve - 12.0).max(160.0);
                    ui.allocate_ui_with_layout(
                        vec2(info_w, 0.0),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            ui.set_width(info_w);
                            draw_info(ui, info_w);
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        draw_actions(self, ui);
                    });
                });
            }

            let hint = step.hint(
                self.account.mode,
                account_ready(
                    self.account.mode,
                    self.account.active_offline.is_some(),
                    self.account.is_official_signed_in(),
                ),
                ms_client_id_configured(&self.settings.microsoft_client_id),
                self.account.display_name(),
            );
            ui.add_space(6.0);
            if step.needs_attention() {
                ui.label(TextToken::Aux.rich_text(ctx, hint).color(p.warn));
            } else {
                widgets::faint(ui, &p, hint);
            }
        });
    }

    fn hero_action(&self, inst: &Instance) -> HeroAction {
        let ready = account_ready(
            self.account.mode,
            self.account.active_offline.is_some(),
            self.account.is_official_signed_in(),
        );
        hero_action(
            self.is_running(&inst.id),
            instance_installed(&self.installed_versions, inst),
            self.account.mode,
            ready,
            ms_client_id_configured(&self.settings.microsoft_client_id),
        )
    }

    fn hero_busy(&self) -> bool {
        [
            RequestKind::Launch,
            RequestKind::Stop,
            RequestKind::VersionInstall,
            RequestKind::DeviceStart,
            RequestKind::AccountMutation,
            RequestKind::AuthLogout,
            RequestKind::SettingsSave,
        ]
        .iter()
        .any(|kind| self.busy(*kind))
    }

    /// 精简桌面实例磁贴：移除重复顶部封面条，突出加载器图标、实例名称、版本规格与运行状态；
    /// 整卡可点/键盘可选、右键与右上角渐进「⋯」触发同一上下文菜单，底部零重复按钮行。
    #[allow(deprecated)]
    fn draw_instance_card(&mut self, ctx: &egui::Context, ui: &mut Ui, inst: &Instance, width: f32, card_h: f32) {
        let p = self.palette;
        let density = self.active_appearance().density;
        let reduced_motion =
            self.active_appearance().motion == MotionPreference::Reduced;
        let selected = self.selected_instance.as_deref() == Some(inst.id.as_str());
        let running = self.is_running(&inst.id);
        let installed = instance_installed(&self.installed_versions, inst);
        let custom_accent = theme::parse_hex_accent(&inst.accent);
        let menu_salt = format!("inst-card-menu-{}", inst.id);
        let menu_open = widgets::is_overflow_menu_open(ctx, &menu_salt);

        let tile_rect = Rect::from_min_size(ui.cursor().min, vec2(width, card_h));
        let tile_id = Id::new("startrail-inst-tile").with(&inst.id);
        let tile_resp = ui.interact(tile_rect, tile_id, Sense::click());
        let tile_hovered = tile_resp.hovered() || ui.rect_contains_pointer(tile_rect) || menu_open;
        let tile_pressed = tile_resp.is_pointer_button_down_on();
        let tile_focused = tile_resp.has_focus();

        // 4px 栅格布局：左侧 32px 纹章 + 中部名称/版本规格 + 右上角渐进菜单 + 底部状态行
        let pad_x = 12.0_f32;
        let pad_y = card_vertical_padding(density);
        let icon_size = 32.0_f32;
        let icon_gap = if width >= 240.0 { 12.0 } else { 8.0 };
        let emblem_r = Rect::from_min_size(
            pos2(tile_rect.left() + pad_x, tile_rect.top() + pad_y),
            vec2(icon_size, icon_size),
        );
        let menu_rect = instance_card_menu_rect(tile_rect, pad_y);
        let text_x = emblem_r.right() + icon_gap;
        let title_w = (menu_rect.left() - text_x).max(40.0);
        let spec_right = if width >= 240.0 {
            menu_rect.left() - 4.0
        } else {
            menu_rect.left()
        };
        let spec_w = (spec_right - text_x).max(40.0);

        // 预先测量并截断文本，避免与 painter 借用冲突
        let title_font = TextToken::CardTitle.font_id(ctx);
        let shown_name = widgets::elide_string(ui, &inst.name, title_font.clone(), title_w);
        let name_elided = shown_name != inst.name;
        let spec = format!(
            "{} · {} · {}",
            inst.version_id,
            loader_label(inst.loader),
            format_memory_short(inst.memory_mb),
        );
        let spec_font = TextToken::Aux.font_id(ctx);
        let shown_spec = widgets::elide_string(ui, &spec, spec_font.clone(), spec_w);
        let spec_elided = shown_spec != spec;

        // 1) 稳定交互区域（default / hover / pressed / selected / keyboard focus），不移动几何坐标
        let radius = CornerRadius::same(p.radius.clamp(6.0, 12.0) as u8);
        let hover = home_anim(ctx, tile_id.with("hover-tone"), tile_hovered, reduced_motion, ANIM_HOVER_S);
        let press = home_anim(ctx, tile_id.with("press-tone"), tile_pressed, reduced_motion, ANIM_PRESS_S);
        let select_t = home_anim(ctx, tile_id.with("select-tone"), selected, reduced_motion, ANIM_SELECT_S);
        let selected_fill = theme::blend(p.surface, p.accent, if p.is_dark { 0.08 } else { 0.045 });
        let resting_fill = theme::blend(p.surface, selected_fill, select_t);
        let hover_fill = theme::blend(resting_fill, p.surface_elevated, hover * 0.72);
        let press_fill = theme::blend(hover_fill, p.bg, if p.is_dark { 0.18 } else { 0.08 });
        let base_fill = theme::blend(hover_fill, press_fill, press);
        let rest_alpha = if p.is_dark { 0.55 } else { 0.78 };
        let unsel_hover_b = theme::blend(p.surface, p.border_subtle, rest_alpha + hover * (1.0 - rest_alpha));
        let unsel_press_b = theme::blend(p.border_subtle, p.accent, 0.24);
        let unsel_b = theme::blend(unsel_hover_b, unsel_press_b, press);
        let sel_b = theme::blend(
            p.border_subtle,
            p.accent,
            (0.42 + 0.10 * hover + 0.10 * press).min(0.62),
        );
        let border_col = theme::blend(unsel_b, sel_b, select_t);
        let border_stroke = Stroke::new(1.0, border_col);

        let painter = ui.painter();
        painter.rect_filled(tile_rect, radius, base_fill);
        painter.rect_stroke(tile_rect, radius, border_stroke, StrokeKind::Inside);
        painter.rect_stroke(
            tile_rect.expand(1.0),
            radius,
            widgets::focus_stroke(&p, &tile_resp),
            StrokeKind::Outside,
        );

        // 2) 加载器纹章 + 清晰名称与版本规格
        icons::loader_emblem(painter, emblem_r, inst.loader, custom_accent, &p);

        let title_y = emblem_r.top() + 8.0;
        painter.text(
            pos2(text_x, title_y),
            Align2::LEFT_CENTER,
            &shown_name,
            title_font,
            p.text,
        );

        let spec_y = emblem_r.bottom() - 6.0;
        painter.text(
            pos2(text_x, spec_y),
            Align2::LEFT_CENTER,
            &shown_spec,
            spec_font,
            p.muted,
        );

        // 3) 底部状态行：左侧真实运行/安装状态，右侧克制当前标记
        let (status_label, status_dot, status_fg) = if running {
            ("运行中", p.ok, p.ok)
        } else if !installed {
            ("未安装", p.warn, p.muted)
        } else {
            ("已就绪", theme::blend(p.faint, p.ok, 0.35), p.faint)
        };
        let status_y = (tile_rect.bottom() - pad_y - 6.0).max(emblem_r.bottom() + 18.0);
        let dot_c = pos2(tile_rect.left() + pad_x + 3.0, status_y);
        painter.circle_filled(dot_c, 2.8, status_dot);
        painter.text(
            pos2(dot_c.x + 8.0, status_y),
            Align2::LEFT_CENTER,
            status_label,
            TextToken::Caption.font_id(ctx),
            status_fg,
        );
        if selected {
            let mark_right = tile_rect.right() - pad_x;
            let mark_col = theme::readable_on(base_fill, p.accent);
            let mark_font = TextToken::Badge.font_id(ctx);
            painter.text(
                pos2(mark_right, status_y),
                Align2::RIGHT_CENTER,
                "当前",
                mark_font,
                mark_col,
            );
            let dot_x = mark_right - 28.0;
            if dot_x > dot_c.x + 52.0 {
                painter.circle_filled(pos2(dot_x, status_y), 2.5, mark_col);
            }
        }

        // 4) 整卡点击选中与右键上下文菜单；无障碍标签始终包含完整实例名
        tile_resp.widget_info(|| {
            WidgetInfo::labeled(Role::Button, true, format!("选择实例 {}", inst.name))
        });
        let tile_resp = tile_resp.on_hover_cursor(CursorIcon::PointingHand);
        if tile_resp.clicked() {
            self.select_instance(ctx, &inst.id);
        }
        if tile_resp.secondary_clicked() {
            self.select_instance(ctx, &inst.id);
            widgets::open_overflow_menu(ctx, &menu_salt);
        }
        if name_elided || spec_elided {
            let tip = if name_elided && spec_elided {
                format!("{}\n{}", inst.name, spec)
            } else if name_elided {
                inst.name.clone()
            } else {
                spec
            };
            let _ = tile_resp.on_hover_text(tip);
        }

        // 5) 渐进显露且始终键盘可达的溢出菜单触发器（静息态低噪声，悬停/选中/焦点/展开时清晰呈现）
        let mut items = vec![
            MenuAction { id: "edit", icon: Icon::Edit, label: "编辑实例", danger: false, enabled: true },
            MenuAction { id: "dir", icon: Icon::Folder, label: "打开游戏目录", danger: false, enabled: !self.busy(RequestKind::OpenLocal) },
            MenuAction { id: "clone", icon: Icon::CloneIcon, label: "克隆实例", danger: false, enabled: true },
        ];
        if !installed {
            items.push(MenuAction {
                id: "install",
                icon: Icon::Download,
                label: "安装 MC / 加载器",
                danger: false,
                enabled: !self.busy(RequestKind::VersionInstall),
            });
        }
        items.push(MenuAction { id: "delete", icon: Icon::Trash, label: "删除实例", danger: true, enabled: true });

        let menu_reveal = if selected || menu_open || tile_focused {
            1.0
        } else {
            hover
        };
        let mut menu_p = p;
        if menu_reveal < 0.99 {
            let quiet = theme::blend(base_fill, p.faint, 0.42 + menu_reveal * 0.58);
            menu_p.muted = theme::blend(quiet, p.muted, menu_reveal);
            menu_p.faint = theme::blend(quiet, p.faint, menu_reveal);
            menu_p.text = theme::blend(quiet, p.text, menu_reveal);
        }

        let mut menu_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(menu_rect)
                .layout(Layout::right_to_left(Align::Center)),
        );
        if let Some(action) = widgets::overflow_menu_accessible(
            &mut menu_ui,
            &menu_p,
            &menu_salt,
            "",
            &format!("{} 更多操作", inst.name),
            &items,
        ) {
            match action {
                "edit" => {
                    self.select_instance(ctx, &inst.id);
                    self.dialogs.open_instance_editor(Some(inst));
                }
                "clone" => self.dialogs.open_clone(inst.id.clone(), inst.name.clone()),
                "dir" => {
                    self.select_instance(ctx, &inst.id);
                    self.open_instance_dir(ctx, &inst.id);
                }
                "install" => {
                    self.select_instance(ctx, &inst.id);
                    self.install_for_instance(ctx, inst);
                }
                "delete" => self.dialogs.open_delete_instance(inst.id.clone(), inst.name.clone()),
                _ => {}
            }
        }
    }

    pub(super) fn select_instance(&mut self, ctx: &egui::Context, id: &str) {
        self.selected_instance = Some(id.to_owned());
        self.home.dir_summary = None;
        self.home.dir_summary_for = Some(id.to_owned());
        let svc = self.service.clone();
        let id = id.to_owned();
        self.dispatch(ctx, RequestKind::DirSummary, move || {
            Ok(Payload::DirSummary(svc.instance_dir_summary(&id)?))
        });
    }

    pub(super) fn launch_instance(&mut self, ctx: &egui::Context, inst: &Instance) {
        let svc = self.service.clone();
        let inst = inst.clone();
        self.dispatch(ctx, RequestKind::Launch, move || {
            // 离线模式绝不读取正版凭据或传 token（必须传 None）；
            // 微软正版模式沿用现有已验证凭据。
            let token = match svc.store.settings().account_mode {
                AccountMode::Offline => None,
                AccountMode::Microsoft => svc.store.get_auth().and_then(|a| {
                    (a.expires_at > now_millis() + 30_000).then_some(a.access_token)
                }),
            };
            let res = svc.launcher.launch(&svc.store, &inst, token.as_deref())?;
            Ok(Payload::Launch(res))
        });
    }

    pub(super) fn stop_instance(&mut self, ctx: &egui::Context, id: &str) {
        let svc = self.service.clone();
        let id = id.to_owned();
        self.dispatch(ctx, RequestKind::Stop, move || Ok(Payload::Stop(svc.launcher.stop(&id))));
    }

    pub(super) fn install_for_instance(&mut self, ctx: &egui::Context, inst: &Instance) {
        if needs_loader_version_for_install(inst) {
            self.notify_err("请先编辑实例并填写加载器版本，再安装游戏与加载器");
            self.dialogs.open_instance_editor(Some(inst));
            return;
        }
        let svc = self.service.clone();
        let v = inst.version_id.clone();
        let loader = inst.loader;
        let lv = inst.loader_version.clone();
        self.dispatch(ctx, RequestKind::VersionInstall, move || {
            let task = svc.manifests.install_version(&v, loader, lv)?;
            Ok(Payload::Unit(format!("已加入安装队列：{} ({})", task.title, task.id)))
        });
    }

    pub(super) fn open_instance_dir(&mut self, ctx: &egui::Context, id: &str) {
        let root = self.service.store.paths().root().to_path_buf();
        let Ok(target) = self.service.store.paths().instance_dir(id) else {
            self.notify_err("实例目录路径不安全");
            return;
        };
        self.dispatch(ctx, RequestKind::OpenLocal, move || {
            super::platform::open_local_dir(&root, &target).map_err(startrail_core::error::CoreError::Http)?;
            Ok(Payload::Unit("已请求系统打开实例目录".into()))
        });
    }

    pub(super) fn open_data_dir(&mut self, ctx: &egui::Context) {
        let root = self.service.store.paths().root().to_path_buf();
        self.dispatch(ctx, RequestKind::OpenLocal, move || {
            super::platform::open_local_dir(&root, &root).map_err(startrail_core::error::CoreError::Http)?;
            Ok(Payload::Unit("已请求系统打开数据目录".into()))
        });
    }

    /// 任务列表：进度、错误、取消、重试、清除；严格反映 core 契约状态。
    pub(super) fn draw_task_panel(&mut self, _ctx: &egui::Context, ui: &mut Ui, compact: bool) {
        let p = self.palette;
        widgets::section_card(
            ui,
            &p,
            Icon::Download,
            &format!("任务列表 ({})", self.tasks.len()),
            self,
            |app, ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if widgets::ghost_btn(ui, &p, "全部取消", app.active_task_count() > 0) {
                    app.service.tasks.cancel_all();
                    app.notify(BannerLevel::Warn, "已向所有可取消任务发送取消请求");
                }
                if widgets::ghost_btn(ui, &p, "清除已完成", !app.tasks.is_empty()) {
                    app.service.tasks.clear_finished();
                    app.tasks = app.service.tasks.list();
                }
            },
            |app, ui| {
                if app.tasks.is_empty() {
                    widgets::empty_state(
                        ui,
                        &p,
                        Icon::Empty,
                        "暂无后台任务",
                        "安装版本、下载模组或导入整合包时，进度与真实错误会实时显示在这里。",
                    );
                    return;
                }
                egui::ScrollArea::vertical()
                    .max_height(if compact { 240.0 } else { 420.0 })
                    .show(ui, |ui| {
                        let tasks: Vec<_> = app.tasks.iter().rev().take(80).cloned().collect();
                        for task in tasks {
                            widgets::card_frame(&p, false).show(ui, |ui| {
                                let color = match task.status {
                                    TaskStatus::Done => p.ok,
                                    TaskStatus::Error => p.danger,
                                    TaskStatus::Cancelled => p.faint,
                                    TaskStatus::Running | TaskStatus::Queued => p.accent,
                                };
                                ui.horizontal_wrapped(|ui| {
                                    widgets::badge(ui, &p, super::helpers::task_kind_label(task.kind), Some(color));
                                    ui.label(TextToken::BodyStrong.rich_text(ui.ctx(), &task.title).color(p.text));
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        widgets::badge(ui, &p, super::helpers::task_status_label(task.status), Some(color));
                                    });
                                });
                                if task.status == TaskStatus::Running || task.status == TaskStatus::Done {
                                    ui.add_space(4.0);
                                    let pct = task.progress.clamp(0.0, 100.0) / 100.0;
                                    widgets::startrail_progress(ui, &p, pct, task.status == TaskStatus::Running, color);
                                }
                                let detail = if task.total_bytes > 0 {
                                    format!(
                                        "{} · {} / {}",
                                        task.message,
                                        format_bytes(task.done_bytes),
                                        format_bytes(task.total_bytes)
                                    )
                                } else {
                                    task.message.clone()
                                };
                                if !detail.is_empty() {
                                    widgets::faint(ui, &p, detail);
                                }
                                if let Some(err) = &task.error {
                                    ui.add_space(4.0);
                                    widgets::banner(ui, &p, BannerLevel::Error, err);
                                }
                                ui.horizontal(|ui| {
                                    let cancelable = matches!(task.status, TaskStatus::Queued | TaskStatus::Running) && task.cancellable;
                                    if cancelable && widgets::ghost_btn(ui, &p, "取消", true) {
                                        if !app.service.tasks.cancel(&task.id) {
                                            app.notify_err("该任务当前无法取消（core 拒绝）");
                                        }
                                    }
                                    let retryable = matches!(task.status, TaskStatus::Error | TaskStatus::Cancelled) && task.retryable;
                                    if retryable && widgets::ghost_btn(ui, &p, "重试", true) {
                                        if app.service.tasks.retry(&task.id).is_none() {
                                            app.notify_err("该任务当前无法重试（core 拒绝）");
                                        }
                                    }
                                });
                            });
                            ui.add_space(8.0);
                        }
                    });
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use egui::{Pos2, RawInput, Rect, Shape, pos2, vec2};
    use startrail_core::config::{InstanceCreate, Store};
    use startrail_core::contracts::mock_service;
    use startrail_core::model::{
        AppearanceSettings, OfflineProfile, TaskKind, ThemeMode, VersionManifestEntry,
        VersionManifestLatest,
    };
    use std::sync::Arc;

    #[test]
    fn hero_next_step_has_single_priority() {
        assert_eq!(hero_next_step(true, false, false), HeroStep::Stop);
        assert_eq!(hero_next_step(true, true, true), HeroStep::Stop);
        assert_eq!(hero_next_step(false, false, false), HeroStep::Install);
        assert_eq!(hero_next_step(false, false, true), HeroStep::Install);
        assert_eq!(hero_next_step(false, true, false), HeroStep::Account);
        assert_eq!(hero_next_step(false, true, true), HeroStep::Launch);
    }

    #[test]
    fn account_ready_respects_mode_and_snapshot() {
        assert!(account_ready(AccountMode::Offline, true, false));
        assert!(!account_ready(AccountMode::Offline, false, true));
        assert!(account_ready(AccountMode::Microsoft, false, true));
        assert!(!account_ready(AccountMode::Microsoft, true, false));
        assert_eq!(HeroStep::Install.label(), "安装游戏与加载器");
        assert_eq!(HeroStep::Account.label(), "前往账号中心");
        assert_eq!(HeroStep::Launch.label(), "启动游戏");
        assert_eq!(HeroStep::Stop.label(), "停止游戏");
    }

    #[test]
    fn grid_layout_never_overflows_net_width() {
        for net in [0.0, 40.0, 100.0, 180.0, 244.0, 260.0, 500.0, 754.0, 1160.0, 1600.0] {
            let (cols, col_w) = grid_layout(net, GRID_GAP, GRID_MIN_CARD, GRID_MAX_COLS);
            let spanned = col_w * cols as f32 + GRID_GAP * (cols - 1) as f32;
            assert!(spanned <= net + 0.01, "grid overflow at net {net}: {spanned}");
            assert!(col_w >= 0.0 && col_w.is_finite());
        }
        assert!(card_min_height(LayoutDensity::Compact) < card_min_height(LayoutDensity::Spacious));
    }

    #[test]
    fn home_split_layout_keeps_left_panel_bounded_and_right_spacious() {
        for (w, h, expect_compact) in [
            (800.0_f32, 472.0_f32, true),
            (1160.0_f32, 712.0_f32, false),
            (1600.0_f32, 852.0_f32, false),
        ] {
            let split = home_split_layout(w, h);
            assert_eq!(split.compact_height, expect_compact);
            assert!(
                (250.0..=300.0).contains(&split.left_width),
                "left panel width out of 250..=300 at {w}x{h}: {}",
                split.left_width
            );
            assert!(
                split.left_width + split.divider_width + split.right_width <= w + 0.01,
                "split overflow at {w}x{h}: {split:?}"
            );
            assert!(split.right_width >= 480.0);
        }

        let narrow = home_split_layout(640.0, 420.0);
        assert!(narrow.left_width + narrow.divider_width + narrow.right_width <= 640.01);

        let mut list = Vec::new();
        for i in 0..5u64 {
            list.push(Instance {
                id: format!("inst-{i}"),
                name: format!("实例 {i}"),
                version_id: "1.21.4".into(),
                last_played: if i == 3 { Some(9000) } else if i == 1 { Some(5000) } else { None },
                updated_at: i * 100,
                ..Default::default()
            });
        }
        let recent = recent_home_instances(&list, Some("inst-0"), 3);
        assert_eq!(recent.len(), 2, "最近游玩仅应包含真实游玩过的实例，不得将未游玩实例伪造为已游玩");
        assert_eq!(recent[0].id, "inst-3", "按最近游玩时间降序");
        assert_eq!(recent[1].id, "inst-1");

        let unplayed: Vec<Instance> = list
            .into_iter()
            .map(|mut i| {
                i.last_played = None;
                i
            })
            .collect();
        assert!(recent_home_instances(&unplayed, Some("inst-0"), 3).is_empty());
    }

    #[test]
    fn r13_curated_news_never_repeats_identical_latest_ids_or_fabricates_dates() {
        let release=ManifestHighlight{id:"26.4.1".into(),release_type:"release".into(),release_date:Some("2026-12-17".into())};
        let snapshot=ManifestHighlight{id:release.id.clone(),release_type:"snapshot".into(),release_date:release.release_date.clone()};
        let older=ManifestHighlight{id:"26.4.1-rc-4".into(),release_type:"snapshot".into(),release_date:None};
        let summary=ManifestNewsSummary{latest_release:Some(release.clone()),latest_snapshot:Some(snapshot),recent:vec![release,older.clone(),older]};
        let view=curated_news_view(&summary,3).expect("actual news");
        assert_eq!(view.featured.id,"26.4.1");
        assert_eq!(view.items.len(),1);
        assert_eq!(view.items[0].id,"26.4.1-rc-4");
        assert_eq!(view.items[0].release_date,None);
        assert_eq!(short_iso_date("2026-12-17T14:36:40Z").as_deref(),Some("2026-12-17"));
        assert!(short_iso_date("星轨预览测试日期字符串").is_none());
        assert!(short_iso_date("2026-xx-01").is_none());
    }

    #[test]
    fn manifest_news_visible_tasks_and_custom_text_helpers_are_truthful() {
        // 1) 空版本清单必须诚实为空
        let empty_news = manifest_news_highlights(&VersionManifest::default(), 3);
        assert!(empty_news.is_empty());

        // 2) 真实清单提取最新正式版、快照与近期版本，且绝不伪造日期
        let manifest = VersionManifest {
            latest: VersionManifestLatest {
                release: "1.21.4".into(),
                snapshot: "25w02a".into(),
            },
            versions: vec![
                VersionManifestEntry {
                    id: "1.21.4".into(),
                    release_type: "release".into(),
                    release_time: "2024-12-03T10:00:00+00:00".into(),
                    ..Default::default()
                },
                VersionManifestEntry {
                    id: "1.21.3".into(),
                    release_type: "release".into(),
                    release_time: "2024-10-23T12:00:00+00:00".into(),
                    ..Default::default()
                },
                VersionManifestEntry {
                    id: "24w45a".into(),
                    release_type: "snapshot".into(),
                    release_time: "2024-11-06T12:00:00+00:00".into(),
                    ..Default::default()
                },
            ],
        };
        let news = manifest_news_highlights(&manifest, 3);
        assert!(!news.is_empty());
        assert_eq!(news.latest_release.as_ref().unwrap().id, "1.21.4");
        assert_eq!(
            news.latest_release.as_ref().unwrap().release_date.as_deref(),
            Some("2024-12-03")
        );
        assert_eq!(news.latest_snapshot.as_ref().unwrap().id, "25w02a");
        assert_eq!(news.latest_snapshot.as_ref().unwrap().release_date, None);
        assert_eq!(news.recent.len(), 2);
        assert_eq!(news.recent[0].id, "1.21.3");
        assert_eq!(news.recent[1].id, "24w45a");

        // 3) 任务动态空闲（仅已完成/已取消）时返回空以自动隐藏；活动或异常任务按优先级展示
        let idle_tasks = vec![
            TaskInfo { id: "d".into(), status: TaskStatus::Done, updated_at: 10, ..Default::default() },
            TaskInfo { id: "c".into(), status: TaskStatus::Cancelled, updated_at: 20, ..Default::default() },
        ];
        assert!(visible_home_tasks(&idle_tasks, 3).is_empty());
        let active_tasks = vec![
            TaskInfo { id: "e".into(), status: TaskStatus::Error, updated_at: 30, ..Default::default() },
            TaskInfo { id: "q".into(), status: TaskStatus::Queued, updated_at: 20, ..Default::default() },
            TaskInfo { id: "r".into(), status: TaskStatus::Running, updated_at: 10, ..Default::default() },
            TaskInfo { id: "d".into(), status: TaskStatus::Done, updated_at: 99, ..Default::default() },
        ];
        let shown = visible_home_tasks(&active_tasks, 3);
        assert_eq!(shown.len(), 3);
        assert_eq!(shown[0].id, "r");
        assert_eq!(shown[1].id, "q");
        assert_eq!(shown[2].id, "e");

        // 4) 纯文本自定义内容：过滤控制字符（保留换行与制表）并截断至 2000 字符
        let raw = format!("hello\x07\nworld\t{}", "星".repeat(2100));
        let cleaned = sanitize_home_custom_text(&raw);
        assert!(!cleaned.contains('\x07'));
        assert!(cleaned.starts_with("hello\nworld\t"));
        assert_eq!(cleaned.chars().count(), HOME_CUSTOM_TEXT_MAX_CHARS);
    }

    #[test]
    fn hero_columns_are_explicit_and_stack_when_narrow() {
        for avail in [180.0_f32, 240.0, 380.0, 490.0, 520.0, 560.0, 800.0, 1200.0] {
            let (left, right, stacked) = hero_columns(avail);
            if stacked {
                assert_eq!(left, avail);
                assert_eq!(right, avail);
            } else {
                assert_eq!(right, 248.0, "CTA column must have explicit width");
                assert!(left >= 240.0, "info column squeezed: {left}");
                assert!(left + 16.0 + right <= avail + 0.01);
            }
        }
    }

    #[test]
    fn installed_version_requires_matching_loader_and_rejects_ambiguity() {
        let mut inst = Instance::default();
        inst.version_id = "1.21.1".into();
        let vanilla = InstalledVersion { id: "1.21.1".into(), loader: LoaderType::Vanilla, ..Default::default() };
        let fabric = InstalledVersion {
            id: "1.21.1-fabric-0.16.0".into(),
            loader: LoaderType::Fabric,
            loader_version: Some("0.16.0".into()),
            inherits_from: Some("1.21.1".into()),
            ..Default::default()
        };

        assert_eq!(installed_version_for(&[vanilla.clone()], &inst), Ok("1.21.1".into()));
        inst.loader = LoaderType::Fabric;
        assert!(installed_version_for(&[vanilla.clone()], &inst).is_err(), "原版安装不能视为 Fabric 已安装");
        assert_eq!(
            installed_version_for(&[vanilla.clone(), fabric.clone()], &inst),
            Ok("1.21.1-fabric-0.16.0".into())
        );
        inst.loader_version = Some("0.15.0".into());
        assert!(installed_version_for(&[vanilla.clone(), fabric.clone()], &inst).is_err(), "loader_version 不匹配");
        inst.loader_version = None;
        let fabric_other = InstalledVersion {
            id: "1.21.1-fabric-0.16.1".into(),
            loader: LoaderType::Fabric,
            loader_version: Some("0.16.1".into()),
            inherits_from: Some("1.21.1".into()),
            ..Default::default()
        };
        assert!(installed_version_for(&[vanilla.clone(), fabric.clone(), fabric_other.clone()], &inst).is_err(),
            "多条歧义安装记录不可显示可启动");
        assert!(installed_version_for(&[vanilla.clone(), fabric, fabric_other], &inst).is_err());
        inst.loader = LoaderType::Vanilla;
        assert_eq!(installed_version_for(&[vanilla.clone(), vanilla.clone()], &inst), Ok("1.21.1".into()),
            "完全相同的原版重复记录不构成歧义");
    }

    #[test]
    fn installed_version_parity_for_derived_loader_ids_and_exact_precedence() {
        let mut inst = Instance::default();
        inst.version_id = "1.21.1".into();
        let vanilla = InstalledVersion { id: "1.21.1".into(), loader: LoaderType::Vanilla, ..Default::default() };
        let neoforge = InstalledVersion {
            id: "neoforge-21.1.77".into(),
            loader: LoaderType::NeoForge,
            loader_version: Some("21.1.77".into()),
            inherits_from: Some("1.21.1".into()),
            ..Default::default()
        };
        let forge = InstalledVersion {
            id: "1.21.1-forge-52.0.1".into(),
            loader: LoaderType::Forge,
            loader_version: Some("52.0.1".into()),
            inherits_from: Some("1.21.1".into()),
            ..Default::default()
        };

        inst.loader = LoaderType::NeoForge;
        assert!(installed_version_for(&[vanilla.clone()], &inst).is_err(), "原版不能视为 NeoForge 已安装");
        assert_eq!(installed_version_for(&[vanilla.clone(), neoforge.clone()], &inst), Ok("neoforge-21.1.77".into()));
        assert!(installed_version_for(&[vanilla.clone(), neoforge.clone()], &inst).is_ok());
        assert!(needs_loader_version_for_install(&inst), "NeoForge 实例缺少加载器版本时安装任务会失败");

        inst.loader = LoaderType::Forge;
        assert_eq!(installed_version_for(&[vanilla.clone(), forge.clone()], &inst), Ok("1.21.1-forge-52.0.1".into()));
        inst.loader_version = Some("52.0.2".into());
        assert!(installed_version_for(&[vanilla.clone(), forge.clone()], &inst).is_err());
        inst.loader_version = None;
        assert!(needs_loader_version_for_install(&inst));
        inst.loader_version = Some("52.0.1".into());
        assert!(!needs_loader_version_for_install(&inst));

        let fabric_exact = InstalledVersion {
            id: "1.21.1-fabric-0.16.0".into(),
            loader: LoaderType::Fabric,
            loader_version: Some("0.16.0".into()),
            inherits_from: Some("1.21.1".into()),
            ..Default::default()
        };
        let fabric_other = InstalledVersion {
            id: "fabric-1.21.1-0.15.0".into(),
            loader: LoaderType::Fabric,
            loader_version: Some("0.15.0".into()),
            inherits_from: Some("1.21.1".into()),
            ..Default::default()
        };
        inst.loader = LoaderType::Fabric;
        inst.loader_version = None;
        inst.version_id = "1.21.1-fabric-0.16.0".into();
        assert_eq!(
            installed_version_for(&[vanilla, fabric_exact, fabric_other], &inst),
            Ok("1.21.1-fabric-0.16.0".into()),
            "精确 derived ID 优先于按 inherits_from 匹配到的其他派生版本"
        );
    }

    #[test]
    fn hero_action_explains_missing_client_id_offline_profile_and_login_once() {
        assert_eq!(hero_action(true, false, AccountMode::Offline, false, false), HeroAction::Stop);
        assert_eq!(
            hero_action(false, false, AccountMode::Microsoft, false, false),
            HeroAction::Install
        );
        let install_hint = HeroAction::Install.hint(AccountMode::Microsoft, false, false, None);
        assert!(install_hint.contains("Client ID"));
        assert_eq!(install_hint.matches("登录").count(), 1, "安装阶段只提示一次后续登录");
        assert_eq!(
            hero_action(false, true, AccountMode::Microsoft, false, false),
            HeroAction::ConfigClientId
        );
        assert_eq!(HeroAction::ConfigClientId.label(), "前往配置");
        assert_eq!(
            hero_action(false, true, AccountMode::Offline, false, true),
            HeroAction::SelectOffline
        );
        assert_eq!(
            hero_action(false, true, AccountMode::Microsoft, false, true),
            HeroAction::Login
        );
        assert_eq!(
            hero_action(false, true, AccountMode::Offline, true, true),
            HeroAction::Launch
        );
        let offline_hint = HeroAction::Launch.hint(AccountMode::Offline, true, true, Some("Steve_01"));
        assert!(offline_hint.contains("仅单人/离线服"));
        assert!(offline_hint.contains("Steve_01"));
        assert!(ms_client_id_configured("real-client-id"));
        assert!(!ms_client_id_configured(PLACEHOLDER_MS_CLIENT_ID));
        assert!(!ms_client_id_configured("YOUR_APP_ID"));
        assert!(hero_content_width(800.0) < hero_content_width(1200.0));
    }

    fn tessellated_fingerprint(
        ctx: &egui::Context,
        shapes: Vec<egui::epaint::ClippedShape>,
    ) -> Vec<(egui::TextureId, Vec<u32>)> {
        ctx.tessellate(shapes, 1.0)
            .into_iter()
            .filter_map(|cp| match cp.primitive {
                egui::epaint::Primitive::Mesh(mesh) => {
                    assert!(mesh.is_valid());
                    let mut sig = Vec::with_capacity(mesh.vertices.len() * 5);
                    for v in &mesh.vertices {
                        assert!(v.pos.x.is_finite() && v.pos.y.is_finite());
                        assert!(v.uv.x.is_finite() && v.uv.y.is_finite());
                        sig.push(v.pos.x.to_bits());
                        sig.push(v.pos.y.to_bits());
                        sig.push(v.uv.x.to_bits());
                        sig.push(v.uv.y.to_bits());
                        sig.push(u32::from_le_bytes(v.color.to_array()));
                    }
                    Some((mesh.texture_id, sig))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn right_panel_optional_backdrop_defaults_off_and_honors_modes() {
        let root = std::env::temp_dir().join(format!("startrail-home-backdrop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Arc::new(Store::open(&root).unwrap());
        let ctx = egui::Context::default();
        theme::install_system_font(&ctx);
        theme::apply_visuals(&ctx, ThemeMode::Light, &AppearanceSettings::default());
        let mut app = StarTrailApp::from_ctx(&ctx, Arc::new(mock_service(store)));
        assert_eq!(app.settings.theme, ThemeMode::Light);
        assert_eq!(app.settings.appearance.background, BackgroundKind::None);
        assert!(app.home.builtin_wallpaper.is_none(), "默认无背景不得提前解码内置壁纸");

        let right_rect = Rect::from_min_max(pos2(277.0, 48.0), pos2(1160.0, 760.0));
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1160.0, 760.0));

        // 1) 默认 BackgroundKind::None：仅绘制平坦底色，不解码也不绘制壁纸纹理
        let mut drew_none = true;
        let mut out_none = ctx.run_ui(
            RawInput { screen_rect: Some(screen), time: Some(1.0), ..Default::default() },
            |ui| {
                drew_none = app.paint_right_panel_backdrop(&ctx, ui.painter(), right_rect);
            },
        );
        out_none.textures_delta.clear();
        assert!(!drew_none);
        assert!(app.home.builtin_wallpaper.is_none());
        assert!(out_none.shapes.iter().all(|cs| matches!(cs.shape, Shape::Rect(_))));

        // 2) 显式启用 BackgroundKind::Procedural：仅在 right_rect 内绘制并懒缓存内置壁纸
        app.settings.appearance.background = BackgroundKind::Procedural;
        app.sync_visuals(&ctx);
        let mut drew_proc = false;
        let mut out_proc = ctx.run_ui(
            RawInput { screen_rect: Some(screen), time: Some(2.0), ..Default::default() },
            |ui| {
                drew_proc = app.paint_right_panel_backdrop(&ctx, ui.painter(), right_rect);
            },
        );
        out_proc.textures_delta.clear();
        assert!(drew_proc);
        let tex_id = app
            .home
            .builtin_wallpaper
            .as_ref()
            .expect("Procedural 应懒缓存内置壁纸")
            .id();
        let fp_proc = tessellated_fingerprint(&ctx, out_proc.shapes);
        assert!(fp_proc.iter().any(|(id, _)| *id == tex_id));

        // 3) 显式启用 BackgroundKind::Image 且未选图时：保持纯色底，返回 false
        app.settings.appearance.background = BackgroundKind::Image;
        app.settings_ui.background_texture = None;
        let mut drew_empty_img = true;
        let mut out_empty_img = ctx.run_ui(
            RawInput { screen_rect: Some(screen), time: Some(3.0), ..Default::default() },
            |ui| {
                drew_empty_img = app.paint_right_panel_backdrop(&ctx, ui.painter(), right_rect);
            },
        );
        out_empty_img.textures_delta.clear();
        assert!(!drew_empty_img);

        // 4) 显式启用 BackgroundKind::Image 并提供自选纹理：严格按亮度和显现度绘制在 right_rect 内
        let custom_img = egui::ImageData::Color(Arc::new(egui::ColorImage::from_rgba_unmultiplied(
            [4, 2],
            &[
                30, 80, 140, 255, 60, 110, 170, 255, 90, 140, 200, 255, 120, 170, 230, 255,
                20, 60, 110, 255, 50, 90, 140, 255, 80, 120, 170, 255, 110, 150, 200, 255,
            ],
        )));
        let custom_tex = ctx.load_texture("custom-test-bg", custom_img, egui::TextureOptions::LINEAR);
        let custom_id = custom_tex.id();
        app.settings_ui.background_texture = Some(custom_tex);
        app.settings.appearance.background_brightness = 1.25;
        app.settings.appearance.background_opacity = 0.75;

        let mut drew_custom = false;
        let mut out_custom = ctx.run_ui(
            RawInput { screen_rect: Some(screen), time: Some(4.0), ..Default::default() },
            |ui| {
                drew_custom = app.paint_right_panel_backdrop(&ctx, ui.painter(), right_rect);
            },
        );
        out_custom.textures_delta.clear();
        assert!(drew_custom);
        let fp_custom = tessellated_fingerprint(&ctx, out_custom.shapes);
        assert!(fp_custom.iter().any(|(id, _)| *id == custom_id));

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn home_two_pane_empty_populated_and_interactions_fit_without_clipping() {
        let root = std::env::temp_dir().join(format!("startrail-home-two-pane-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Arc::new(Store::open(&root).unwrap());
        let ctx = egui::Context::default();
        theme::install_system_font(&ctx);
        theme::apply_visuals(&ctx, ThemeMode::Light, &AppearanceSettings::default());
        let mut app = StarTrailApp::from_ctx(&ctx, Arc::new(mock_service(store.clone())));
        app.settings.appearance.motion = MotionPreference::Reduced;

        // 1) 空态：左侧 3D 像素预览/创建/导入/官方版本 + 右侧问候页眉、最近游玩、游戏资讯、本地公告；空闲隐藏任务动态，无重复快捷入口
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            app.settings.theme = mode;
            app.sync_visuals(&ctx);
            for size in [[800.0_f32, 472.0], [1160.0, 712.0]] {
                let screen = Rect::from_min_size(Pos2::ZERO, vec2(size[0], size[1]));
                let mut out = ctx.run_ui(
                    RawInput { screen_rect: Some(screen), ..Default::default() },
                    |ui| {
                        let mut stage = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(screen)
                                .layout(Layout::top_down(Align::LEFT)),
                        );
                        app.draw_home(&ctx, &mut stage);
                    },
                );
                out.textures_delta.clear();
                let texts: Vec<String> = out
                    .shapes
                    .iter()
                    .filter_map(|cs| match &cs.shape {
                        Shape::Text(t) => Some(t.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect();
                assert!(texts.iter().any(|t| t == "创建第一个实例"), "空态缺少主 CTA: {texts:?}");
                assert!(texts.iter().any(|t| t == "导入整合包"), "空态缺少导入入口: {texts:?}");
                assert!(texts.iter().any(|t| t == "官方版本"), "空态缺少官方版本入口: {texts:?}");
                assert!(!texts.iter().any(|t| t == "默认像素预览"), "R12 不显示常驻预览提示: {texts:?}");
                assert!(texts.iter().any(|t| t == "自定义主页"), "右侧缺少自定义入口: {texts:?}");
                assert!(texts.iter().any(|t| t == "最近游玩"), "右侧缺少最近游玩模块: {texts:?}");
                assert!(texts.iter().any(|t| t == "游戏资讯"), "右侧缺少游戏资讯模块: {texts:?}");
                assert!(texts.iter().any(|t| t == "暂无官方版本数据" || t == "正在同步官方版本清单…"), "无清单时应诚实显示空态或同步中: {texts:?}");
                assert!(!texts.iter().any(|t| t == "最新正式版"), "无真实数据时不能杜撰版本资讯");
                if size[0] >= 1000.0 {
                    assert!(texts.iter().any(|t| t == "启动器公告"), "宽窗缺少启动器公告模块: {texts:?}");
                    assert!(texts.iter().any(|t| t == "本地内置"), "公告应标注本地内置: {texts:?}");
                }
                assert!(!texts.iter().any(|t| t == "快捷入口"), "R11 不得展示重复快捷入口: {texts:?}");
                assert!(!texts.iter().any(|t| t == "任务动态"), "空闲时必须隐藏任务动态: {texts:?}");
                assert!(!texts.iter().any(|t| t.contains("个本地实例")), "页眉不得保留后台统计计数: {texts:?}");
                assert!(!texts.iter().any(|t| t.starts_with("我的实例")), "首页不得渲染完整实例卡片网格");
            }
        }

        // 2) 有实例（1 游玩过 + 1 未游玩）+ 离线档案 + 官方清单 + 后台活动任务：检验左/右视觉重塑与零横向溢出
        let mut alpha = store
            .create_instance(InstanceCreate {
                name: "星谷生存 1.21.4".into(),
                version_id: "1.21.4".into(),
                loader: LoaderType::Fabric,
                ..Default::default()
            })
            .unwrap();
        alpha.last_played = Some(1_735_000_000_000);
        let beta = store
            .create_instance(InstanceCreate {
                name: "红石工坊 1.20.1".into(),
                version_id: "1.20.1".into(),
                loader: LoaderType::Forge,
                ..Default::default()
            })
            .unwrap();
        app.instances = vec![alpha.clone(), beta];
        app.selected_instance = Some(alpha.id.clone());
        app.manifest = VersionManifest {
            latest: VersionManifestLatest {
                release: "1.21.4".into(),
                snapshot: "24w45a".into(),
            },
            versions: vec![
                VersionManifestEntry {
                    id: "1.21.4".into(),
                    release_type: "release".into(),
                    release_time: "2024-12-03T10:00:00+00:00".into(),
                    ..Default::default()
                },
                VersionManifestEntry {
                    id: "1.21.3".into(),
                    release_type: "release".into(),
                    release_time: "2024-10-23T12:00:00+00:00".into(),
                    ..Default::default()
                },
            ],
        };
        app.account.mode = AccountMode::Offline;
        app.account.active_offline = Some(OfflineProfile {
            id: "off-1".into(),
            name: "StarPlayer".into(),
            uuid: "00000000-0000-3000-8000-000000000001".into(),
            created_at: 1,
            skin: None,
        });
        app.tasks.push(TaskInfo {
            id: "t-1".into(),
            kind: TaskKind::Version,
            title: "安装 Fabric 1.21.4".into(),
            status: TaskStatus::Running,
            progress: 42.0,
            message: "下载依赖库".into(),
            done_bytes: 2 * 1024 * 1024,
            total_bytes: 5 * 1024 * 1024,
            error: None,
            cancellable: true,
            retryable: false,
            created_at: 1,
            updated_at: 2,
            ..Default::default()
        });

        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            app.settings.theme = mode;
            app.sync_visuals(&ctx);
            for size in [[800.0_f32, 472.0], [1160.0, 712.0]] {
                let screen = Rect::from_min_size(Pos2::ZERO, vec2(size[0], size[1]));
                let mut out = ctx.run_ui(
                    RawInput { screen_rect: Some(screen), ..Default::default() },
                    |ui| {
                        let mut stage = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(screen)
                                .layout(Layout::top_down(Align::LEFT)),
                        );
                        app.draw_home(&ctx, &mut stage);
                    },
                );
                out.textures_delta.clear();
                let texts: Vec<String> = out
                    .shapes
                    .iter()
                    .filter_map(|cs| match &cs.shape {
                        Shape::Text(t) => Some(t.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect();
                assert!(texts.iter().any(|t| t.contains("StarPlayer")), "左侧缺少离线昵称: {texts:?}");
                assert!(texts.iter().any(|t| t.contains("仅单人/离线服")), "左侧缺少离线限制提示: {texts:?}");
                assert!(!texts.iter().any(|t| t.contains("正版已登录")), "离线模式不得显示正版已登录");
                assert!(texts.iter().any(|t| t.contains("星谷生存")), "缺少当前选中实例: {texts:?}");
                assert!(texts.iter().any(|t| t == "实例设置"), "左侧缺少实例设置入口: {texts:?}");
                assert!(!texts.iter().any(|t| t == "分配内存" || t == "游戏目录"), "左侧不得常驻技术参数表: {texts:?}");
                assert!(texts.iter().any(|t| t == "安装游戏与加载器"), "左侧缺少主 CTA: {texts:?}");
                assert!(texts.iter().any(|t| t == "任务动态"), "存在运行任务时应显示任务动态: {texts:?}");
                assert!(texts.iter().any(|t| t.contains("Fabric 1.21.4")), "任务动态缺少真实活动任务: {texts:?}");
                assert!(!texts.iter().any(|t| t == "快捷入口"), "首页不得出现重复快捷入口: {texts:?}");
                if size[0] >= 1000.0 {
                    assert!(texts.iter().any(|t| t.contains("24w45a")), "宽窗游戏资讯应展示官方快照: {texts:?}");
                }
                for cs in &out.shapes {
                    let r = cs.shape.visual_bounding_rect().intersect(cs.clip_rect);
                    if r.width() > 0.0 && r.height() > 0.0 && r.min.x.is_finite() && r.max.x.is_finite() {
                        assert!(
                            r.min.x >= screen.left() - 3.0 && r.max.x <= screen.right() + 3.0,
                            "home two-pane horizontal overflow at {size:?} {mode:?}: {r:?} vs {screen:?}"
                        );
                    }
                }
            }
        }

        // 3) 交互验证：点击左侧账号身份打开账号中心、点击实例设置打开编辑器、点击实例选择器展开列表
        app.settings.theme = ThemeMode::Light;
        app.sync_visuals(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1160.0, 712.0));
        let split = home_split_layout(screen.width(), screen.height());
        let draw_stage = |app: &mut StarTrailApp, ui: &mut Ui| {
            let mut stage = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(screen)
                    .layout(Layout::top_down(Align::LEFT)),
            );
            app.draw_home(&ctx, &mut stage);
        };
        let mut warm = ctx.run_ui(
            RawInput { screen_rect: Some(screen), focused: true, ..Default::default() },
            |ui| draw_stage(&mut app, ui),
        );
        warm.textures_delta.clear();
        let acct_pos = warm
            .shapes
            .iter()
            .find_map(|cs| match &cs.shape {
                Shape::Text(t) if t.galley.job.text.contains("StarPlayer") => {
                    let r = cs.shape.visual_bounding_rect();
                    (r.center().x < split.left_width).then_some(r.center())
                }
                _ => None,
            })
            .expect("应定位到左侧账号身份文本命中区域");
        let sel_pos = warm
            .shapes
            .iter()
            .find_map(|cs| match &cs.shape {
                Shape::Text(t) if t.galley.job.text.contains("星谷生存") => {
                    let r = cs.shape.visual_bounding_rect();
                    (r.center().x < split.left_width).then_some(r.center())
                }
                _ => None,
            })
            .expect("应定位到左侧实例选择器文本命中区域");
        let edit_pos = warm
            .shapes
            .iter()
            .find_map(|cs| match &cs.shape {
                Shape::Text(t) if t.galley.job.text == "实例设置" => {
                    let r = cs.shape.visual_bounding_rect();
                    (r.center().x < split.left_width).then_some(r.center())
                }
                _ => None,
            })
            .expect("应定位到左侧实例设置按钮命中区域");

        let click_at = |app: &mut StarTrailApp, pos: Pos2| {
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(screen),
                    focused: true,
                    events: vec![egui::Event::PointerMoved(pos)],
                    ..Default::default()
                },
                |ui| draw_stage(app, ui),
            );
            out.textures_delta.clear();
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(screen),
                    focused: true,
                    events: vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed: true,
                            modifiers: Default::default(),
                        },
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed: false,
                            modifiers: Default::default(),
                        },
                    ],
                    ..Default::default()
                },
                |ui| draw_stage(app, ui),
            );
            out.textures_delta.clear();
        };

        assert!(!app.dialogs.account_center);
        click_at(&mut app, acct_pos);
        assert!(app.dialogs.account_center, "点击左侧账号身份应打开账号中心弹窗");
        app.dialogs.account_center = false;

        assert!(app.dialogs.instance_editor.is_none());
        click_at(&mut app, edit_pos);
        assert!(app.dialogs.instance_editor.is_some(), "点击左侧实例设置应打开实例编辑器");
        app.dialogs.instance_editor = None;

        click_at(&mut app, sel_pos);
        let mut out_pop = ctx.run_ui(
            RawInput { screen_rect: Some(screen), focused: true, ..Default::default() },
            |ui| draw_stage(&mut app, ui),
        );
        out_pop.textures_delta.clear();
        let mut out_pop2 = ctx.run_ui(
            RawInput { screen_rect: Some(screen), focused: true, ..Default::default() },
            |ui| draw_stage(&mut app, ui),
        );
        out_pop2.textures_delta.clear();
        let pop_texts: Vec<String> = out_pop2
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        assert!(pop_texts.iter().any(|t| t == "选择实例 (2)"), "实例下拉菜单未展开: {pop_texts:?}");
        assert!(pop_texts.iter().any(|t| t.contains("红石工坊")), "实例下拉菜单应列出全部实例: {pop_texts:?}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn home_sections_customization_applies_via_patch_settings_and_handles_all_hidden() {
        let root = std::env::temp_dir().join(format!("startrail-home-sections-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Arc::new(Store::open(&root).unwrap());
        let ctx = egui::Context::default();
        theme::install_system_font(&ctx);
        theme::apply_visuals(&ctx, ThemeMode::Light, &AppearanceSettings::default());
        let mut app = StarTrailApp::from_ctx(&ctx, Arc::new(mock_service(store)));
        app.settings.appearance.motion = MotionPreference::Reduced;

        let drain_worker = |app: &mut StarTrailApp| {
            for _ in 0..300 {
                app.tick(&ctx);
                if !app.worker.busy.values().any(|_| true) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert!(!app.worker.busy.values().any(|_| true), "worker drain timeout");
        };
        drain_worker(&mut app);

        assert_eq!(app.settings.home_sections, HomeSections::default());
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1160.0, 712.0));
        let render_texts = |app: &mut StarTrailApp| -> Vec<String> {
            let mut out = ctx.run_ui(
                RawInput { screen_rect: Some(screen), time: Some(1.0), ..Default::default() },
                |ui| {
                    let mut stage = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(screen)
                            .layout(Layout::top_down(Align::LEFT)),
                    );
                    app.draw_home(&ctx, &mut stage);
                },
            );
            out.textures_delta.clear();
            out.shapes
                .iter()
                .filter_map(|cs| match &cs.shape {
                    Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };

        // 0) 即使旧配置反序列化为 shortcuts: true，R11 仍绝不展示重复快捷入口
        app.settings.home_sections.shortcuts = true;
        let legacy_texts = render_texts(&mut app);
        assert!(!legacy_texts.iter().any(|t| t == "快捷入口"), "旧配置 shortcuts=true 也不得展示重复快捷入口");

        // 1) 应用部分隐藏配置并持久化
        let custom = HomeSections {
            shortcuts: false,
            recent_instances: true,
            tasks: false,
            game_news: false,
            announcements: true,
            custom_content: true,
        };
        app.save_home_sections(&ctx, custom);
        drain_worker(&mut app);
        assert_eq!(app.settings.home_sections, custom);
        assert_eq!(Store::open(&root).unwrap().settings().home_sections, custom);
        let texts = render_texts(&mut app);
        assert!(!texts.iter().any(|t| t == "快捷入口"));
        assert!(texts.iter().any(|t| t == "最近游玩"), "保留最近游玩应继续展示");
        assert!(!texts.iter().any(|t| t == "游戏资讯"), "隐藏游戏资讯后不应绘制");
        assert!(texts.iter().any(|t| t == "启动器公告"), "保留启动器公告应继续展示");
        assert!(texts.iter().any(|t| t == "自定义内容"), "开启自定义内容后应展示");
        assert!(texts.iter().any(|t| t == "自定义主页"), "自定义入口必须始终保留");

        // 2) 全部隐藏时展示静谧空态，并保留自定义与恢复默认入口
        let all_hidden = HomeSections {
            shortcuts: false,
            recent_instances: false,
            tasks: false,
            game_news: false,
            announcements: false,
            custom_content: false,
        };
        app.save_home_sections(&ctx, all_hidden);
        drain_worker(&mut app);
        let hidden_texts = render_texts(&mut app);
        assert!(hidden_texts.iter().any(|t| t.contains("主页内容区块已全部隐藏")));
        assert!(hidden_texts.iter().any(|t| t == "自定义主页"));
        assert!(hidden_texts.iter().any(|t| t == "打开自定义"));
        assert!(hidden_texts.iter().any(|t| t == "恢复默认"));

        // 3) 显式忙态处理：SettingsSave 在途时拒绝并发覆盖并反馈提示
        app.worker.busy.insert(RequestKind::SettingsSave, 9999);
        app.home.customize_open = true;
        app.home.sections_draft = Some(HomeSections::default());
        app.save_home_sections(&ctx, HomeSections::default());
        assert_eq!(app.settings.home_sections, all_hidden);
        assert!(app.toasts.iter().any(|(_, msg)| msg.contains("保存中")));
        let _ = render_texts(&mut app); // Area 首帧布局，次帧验证可见文本。
        let busy_texts = render_texts(&mut app);
        assert!(busy_texts.iter().any(|t| t.contains("正在保存主页配置")), "忙态弹层内容: {busy_texts:?}");
        app.worker.busy.remove(&RequestKind::SettingsSave);

        // 4) 恢复默认并持久化
        app.save_home_sections(&ctx, HomeSections::default());
        drain_worker(&mut app);
        assert_eq!(app.settings.home_sections, HomeSections::default());
        assert_eq!(Store::open(&root).unwrap().settings().home_sections, HomeSections::default());
        assert!(!app.home.customize_open, "保存成功后应收起自定义弹层");
        let restored = render_texts(&mut app);
        assert!(!restored.iter().any(|t| t == "快捷入口"));
        assert!(restored.iter().any(|t| t == "最近游玩"));
        assert!(restored.iter().any(|t| t == "游戏资讯"));
        assert!(restored.iter().any(|t| t == "启动器公告"));
        assert!(!restored.iter().any(|t| t == "任务动态"), "空闲时默认不展示任务动态");

        app.closing.store(true, std::sync::atomic::Ordering::Relaxed);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn home_custom_text_persists_with_explicit_save_clear_and_busy_guard() {
        let root = std::env::temp_dir().join(format!("startrail-home-custom-text-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Arc::new(Store::open(&root).unwrap());
        store
            .update_settings(SettingsPatch {
                download_concurrency: Some(6),
                home_sections: Some(HomeSections {
                    custom_content: true,
                    ..Default::default()
                }),
                ..Default::default()
            })
            .unwrap();
        let ctx = egui::Context::default();
        theme::install_system_font(&ctx);
        theme::apply_visuals(&ctx, ThemeMode::Light, &AppearanceSettings::default());
        let mut app = StarTrailApp::from_ctx(&ctx, Arc::new(mock_service(store)));
        app.settings.appearance.motion = MotionPreference::Reduced;

        let drain_worker = |app: &mut StarTrailApp| {
            for _ in 0..300 {
                app.tick(&ctx);
                if !app.worker.busy.values().any(|_| true) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert!(!app.worker.busy.values().any(|_| true), "worker drain timeout");
        };
        drain_worker(&mut app);
        assert!(app.settings.home_sections.custom_content);

        // 1) 显式保存纯文本并通过 Store 持久化，同时保留其他配置
        let note = "周六联机服务器：mc.local\n待办：升级 Fabric 加载器".to_owned();
        app.home.custom_text_editing = true;
        app.home.custom_text_draft = Some(note.clone());
        app.save_home_custom_text(&ctx, note.clone());
        drain_worker(&mut app);
        assert_eq!(app.settings.home_custom_text, note);
        assert!(!app.home.custom_text_editing);
        assert!(app
            .home
            .custom_text_feedback
            .as_ref()
            .is_some_and(|(lvl, msg)| *lvl == BannerLevel::Ok && msg.contains("已保存")));
        let reopened = Store::open(&root).unwrap().settings();
        assert_eq!(reopened.home_custom_text, note);
        assert_eq!(reopened.download_concurrency, 6, "保存自定义文本不得覆盖其他设置");
        assert!(reopened.home_sections.custom_content);

        // 2) SettingsSave 忙态时拒绝覆盖并显示可见反馈
        app.worker.busy.insert(RequestKind::SettingsSave, 8888);
        app.save_home_custom_text(&ctx, "忙态写入尝试".into());
        assert_eq!(app.settings.home_custom_text, note);
        assert!(app
            .home
            .custom_text_feedback
            .as_ref()
            .is_some_and(|(lvl, msg)| *lvl == BannerLevel::Warn && msg.contains("保存中")));
        app.worker.busy.remove(&RequestKind::SettingsSave);

        // 3) 清空文本同样通过真实 Store patch 持久化并反馈
        app.save_home_custom_text(&ctx, String::new());
        drain_worker(&mut app);
        assert!(app.settings.home_custom_text.is_empty());
        assert!(Store::open(&root).unwrap().settings().home_custom_text.is_empty());
        assert!(app
            .home
            .custom_text_feedback
            .as_ref()
            .is_some_and(|(lvl, msg)| *lvl == BannerLevel::Ok && msg.contains("已清空")));

        app.closing.store(true, std::sync::atomic::Ordering::Relaxed);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn draw_instances_renders_cards_filter_actions_and_task_panel() {
        let root = std::env::temp_dir().join(format!("startrail-instances-page-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Arc::new(Store::open(&root).unwrap());
        let alpha = store
            .create_instance(InstanceCreate {
                name: "生存服 Alpha".into(),
                version_id: "1.21.4".into(),
                loader: LoaderType::Fabric,
                ..Default::default()
            })
            .unwrap();
        let beta = store
            .create_instance(InstanceCreate {
                name: "建筑服 Beta".into(),
                version_id: "1.20.1".into(),
                loader: LoaderType::Vanilla,
                ..Default::default()
            })
            .unwrap();
        let ctx = egui::Context::default();
        theme::install_system_font(&ctx);
        theme::apply_visuals(&ctx, ThemeMode::Dark, &AppearanceSettings::default());
        let mut app = StarTrailApp::from_ctx(&ctx, Arc::new(mock_service(store)));
        app.instances = vec![alpha.clone(), beta];
        app.selected_instance = Some(alpha.id.clone());
        app.settings.appearance.motion = MotionPreference::Reduced;
        app.tasks.push(TaskInfo {
            id: "t-inst-1".into(),
            kind: TaskKind::Mod,
            title: "下载 Sodium".into(),
            status: TaskStatus::Done,
            progress: 100.0,
            message: "完成".into(),
            done_bytes: 512 * 1024,
            total_bytes: 512 * 1024,
            error: None,
            cancellable: false,
            retryable: false,
            created_at: 1,
            updated_at: 2,
            ..Default::default()
        });

        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1160.0, 760.0));
        let mut out = ctx.run_ui(
            RawInput { screen_rect: Some(screen), time: Some(1.0), ..Default::default() },
            |ui| app.draw_instances(&ctx, ui),
        );
        out.textures_delta.clear();
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t == "我的实例 (2)"), "实例页缺少实例标题: {texts:?}");
        assert!(texts.iter().any(|t| t == "新建实例"), "实例页缺少新建入口: {texts:?}");
        assert!(texts.iter().any(|t| t == "生存服 Alpha"), "实例页缺少 Alpha 卡片");
        assert!(texts.iter().any(|t| t == "建筑服 Beta"), "实例页缺少 Beta 卡片");
        assert!(texts.iter().any(|t| t == "任务列表 (1)"), "实例页缺少任务面板: {texts:?}");

        // 筛选仅保留 Beta
        app.home.instance_filter = "Beta".into();
        let mut out_f = ctx.run_ui(
            RawInput { screen_rect: Some(screen), time: Some(2.0), ..Default::default() },
            |ui| app.draw_instances(&ctx, ui),
        );
        out_f.textures_delta.clear();
        let filtered: Vec<String> = out_f
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        assert!(filtered.iter().any(|t| t == "建筑服 Beta"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn card_key_actions_fit_fixed_height_at_various_widths() {
        let root = std::env::temp_dir().join(format!("startrail-home-card-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Arc::new(Store::open(&root).unwrap());
        let inst = store.create_instance(InstanceCreate {
            name: "超长实例名称测试-Minecraft 1.21.4 Fabric 整合包与自定义模组集合路径验证".into(),
            version_id: "1.21.4".into(),
            ..Default::default()
        }).unwrap();
        let ctx = egui::Context::default();
        theme::install_system_font(&ctx);
        theme::apply_visuals(&ctx, ThemeMode::Dark, &AppearanceSettings::default());
        let mut app = StarTrailApp::from_ctx(&ctx, Arc::new(mock_service(store)));
        app.instances = vec![inst.clone()];

        for density in [LayoutDensity::Compact, LayoutDensity::Comfortable, LayoutDensity::Spacious] {
            app.settings.appearance.density = density;
            app.sync_visuals(&ctx);
            let card_h = card_min_height(density);
            for col_w in [210.0_f32, 244.0, 280.0, 340.0] {
                let card_rect = Rect::from_min_size(pos2(20.0, 20.0), vec2(col_w, card_h));
                let screen = Rect::from_min_size(Pos2::ZERO, vec2(col_w + 40.0, card_h + 40.0));
                let mut texts = Vec::new();
                let mut out = ctx.run_ui(
                    RawInput { screen_rect: Some(screen), ..Default::default() },
                    |ui| {
                        let mut child = ui.new_child(
                            egui::UiBuilder::new().max_rect(card_rect).layout(Layout::top_down(Align::LEFT)),
                        );
                        app.draw_instance_card(&ctx, &mut child, &inst, col_w, card_h);
                    },
                );
                out.textures_delta.clear();
                for cs in &out.shapes {
                    if let Shape::Text(t) = &cs.shape {
                        texts.push(t.galley.job.text.clone());
                    }
                    let r = cs.shape.visual_bounding_rect();
                    if r.min.x == f32::INFINITY
                        && r.min.y == f32::INFINITY
                        && r.max.x == f32::NEG_INFINITY
                        && r.max.y == f32::NEG_INFINITY
                    {
                        continue;
                    }
                    assert!(r.min.x.is_finite() && r.max.x.is_finite() && r.min.y.is_finite() && r.max.y.is_finite(),
                        "{density:?} col {col_w}: non-finite shape {:?} {r:?} ({texts:?})", cs.shape);
                    assert!(r.min.x >= card_rect.left() - 3.0 && r.max.x <= card_rect.right() + 3.0,
                        "{density:?} col {col_w}: horizontal overflow {r:?} vs {card_rect:?}");
                    assert!(r.min.y >= card_rect.top() - 3.0 && r.max.y <= card_rect.bottom() + 3.0,
                        "{density:?} col {col_w}: vertical overflow {r:?} vs {card_rect:?} ({texts:?})");
                }
                assert!(!texts.iter().any(|t| t == "启动" || t == "停止"),
                    "{density:?} col {col_w}: cards must not duplicate launch action");
                assert!(!texts.iter().any(|t| matches!(t.as_str(), "配置" | "目录" | "选中" | "当前选中")),
                    "{density:?} col {col_w}: cards must not render duplicate bottom action buttons ({texts:?})");
                assert!(texts.iter().any(|t| t.contains("超长实例名称")),
                    "{density:?} col {col_w}: missing elided instance name");
                assert!(texts.iter().any(|t| t.contains("1.21.4")),
                    "{density:?} col {col_w}: missing concise version spec");
                assert!(texts.iter().any(|t| t == "未安装"),
                    "{density:?} col {col_w}: missing truthful install status");
            }
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn instance_card_menu_trigger_exposes_instance_specific_accessible_name() {
        let root = std::env::temp_dir().join(format!("startrail-home-a11y-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Arc::new(Store::open(&root).unwrap());
        let alpha = store.create_instance(InstanceCreate {
            name: "Alpha".into(),
            version_id: "1.21.4".into(),
            ..Default::default()
        }).unwrap();
        let beta = store.create_instance(InstanceCreate {
            name: "Beta".into(),
            version_id: "1.21.4".into(),
            ..Default::default()
        }).unwrap();
        let ctx = egui::Context::default();
        theme::install_system_font(&ctx);
        theme::apply_visuals(&ctx, ThemeMode::Dark, &AppearanceSettings::default());
        let mut app = StarTrailApp::from_ctx(&ctx, Arc::new(mock_service(store)));
        app.instances = vec![alpha.clone(), beta.clone()];
        let col_w = 260.0_f32;
        let card_h = card_min_height(LayoutDensity::Comfortable);
        let card_rect = Rect::from_min_size(pos2(20.0, 20.0), vec2(col_w, card_h));
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(col_w + 180.0, card_h + 220.0));
        let center = instance_card_menu_rect(card_rect, card_vertical_padding(LayoutDensity::Comfortable)).center();

        for inst in [&alpha, &beta] {
            let mut draw = |ui: &mut Ui| {
                let mut child = ui.new_child(
                    egui::UiBuilder::new().max_rect(card_rect).layout(Layout::top_down(Align::LEFT)),
                );
                app.draw_instance_card(&ctx, &mut child, inst, col_w, card_h);
            };
            let mut input = RawInput {
                screen_rect: Some(screen),
                focused: true,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input.clone(), &mut draw);
            out.textures_delta.clear();
            input.events.push(egui::Event::PointerMoved(center));
            let mut out = ctx.run_ui(input.clone(), &mut draw);
            out.textures_delta.clear();
            input.events.push(egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            });
            input.events.push(egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            });
            let mut out = ctx.run_ui(input.clone(), &mut draw);
            out.textures_delta.clear();
            let expected = format!("{} 更多操作", inst.name);
            assert!(out.platform_output.events.iter().any(|e| matches!(
                e,
                egui::output::OutputEvent::Clicked(info) if info.label.as_deref() == Some(expected.as_str())
            )), "卡片菜单按钮应暴露含实例名的无障碍标签：{expected}");

            // 下一帧由 egui::Area 完成尺寸计算，再下一帧稳定渲染出编辑/目录/克隆/删除动作
            input.events.clear();
            let mut out = ctx.run_ui(input.clone(), &mut draw);
            out.textures_delta.clear();
            let mut out = ctx.run_ui(input, &mut draw);
            out.textures_delta.clear();
            let menu_texts: Vec<String> = out.shapes.iter().filter_map(|cs| match &cs.shape {
                Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            }).collect();
            for action_label in ["编辑实例", "打开游戏目录", "克隆实例", "删除实例"] {
                assert!(menu_texts.iter().any(|t| t == action_label),
                    "展开的上下文菜单缺少动作 {action_label}: {menu_texts:?}");
            }
            // 按 Esc 关闭以准备下一例
            let esc = RawInput {
                screen_rect: Some(screen),
                focused: true,
                events: vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            };
            let mut out = ctx.run_ui(esc, &mut draw);
            out.textures_delta.clear();
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn instance_tile_supports_whole_tile_selection_right_click_and_keyboard_menu() {
        let root = std::env::temp_dir().join(format!("startrail-home-tile-ux-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Arc::new(Store::open(&root).unwrap());
        let alpha = store.create_instance(InstanceCreate {
            name: "Alpha".into(),
            version_id: "1.21.4".into(),
            ..Default::default()
        }).unwrap();
        let beta = store.create_instance(InstanceCreate {
            name: "Beta".into(),
            version_id: "1.20.1".into(),
            ..Default::default()
        }).unwrap();
        let ctx = egui::Context::default();
        theme::install_system_font(&ctx);
        theme::apply_visuals(&ctx, ThemeMode::Light, &AppearanceSettings::default());
        let mut app = StarTrailApp::from_ctx(&ctx, Arc::new(mock_service(store)));
        app.instances = vec![alpha.clone(), beta.clone()];
        app.selected_instance = Some(alpha.id.clone());

        let col_w = 260.0_f32;
        let card_h = card_min_height(LayoutDensity::Comfortable);
        let rect_a = Rect::from_min_size(pos2(20.0, 20.0), vec2(col_w, card_h));
        let rect_b = Rect::from_min_size(pos2(300.0, 20.0), vec2(col_w, card_h));
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(620.0, 420.0));

        let draw_both = |app: &mut StarTrailApp, ui: &mut Ui| {
            let mut ca = ui.new_child(egui::UiBuilder::new().max_rect(rect_a).layout(Layout::top_down(Align::LEFT)));
            app.draw_instance_card(&ctx, &mut ca, &alpha, col_w, card_h);
            let mut cb = ui.new_child(egui::UiBuilder::new().max_rect(rect_b).layout(Layout::top_down(Align::LEFT)));
            app.draw_instance_card(&ctx, &mut cb, &beta, col_w, card_h);
        };

        // 1) 左键点击 Beta 卡片主体任意位置 -> 选中 Beta
        let body_b = pos2(rect_b.left() + 80.0, rect_b.bottom() - 32.0);
        let mut out = ctx.run_ui(RawInput { screen_rect: Some(screen), focused: true, ..Default::default() }, |ui| draw_both(&mut app, ui));
        out.textures_delta.clear();
        let mut out = ctx.run_ui(RawInput {
            screen_rect: Some(screen),
            focused: true,
            events: vec![egui::Event::PointerMoved(body_b)],
            ..Default::default()
        }, |ui| draw_both(&mut app, ui));
        out.textures_delta.clear();
        let mut out = ctx.run_ui(RawInput {
            screen_rect: Some(screen),
            focused: true,
            events: vec![
                egui::Event::PointerMoved(body_b),
                egui::Event::PointerButton { pos: body_b, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
                egui::Event::PointerButton { pos: body_b, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() },
            ],
            ..Default::default()
        }, |ui| draw_both(&mut app, ui));
        out.textures_delta.clear();
        assert_eq!(app.selected_instance.as_deref(), Some(beta.id.as_str()), "点击整张卡片应选中 Beta");

        // 2) 右键点击 Alpha 卡片主体 -> 选中 Alpha 并展开同一上下文菜单
        let body_a = pos2(rect_a.left() + 80.0, rect_a.bottom() - 32.0);
        let mut out = ctx.run_ui(RawInput {
            screen_rect: Some(screen),
            focused: true,
            events: vec![
                egui::Event::PointerMoved(body_a),
                egui::Event::PointerButton { pos: body_a, button: egui::PointerButton::Secondary, pressed: true, modifiers: Default::default() },
                egui::Event::PointerButton { pos: body_a, button: egui::PointerButton::Secondary, pressed: false, modifiers: Default::default() },
            ],
            ..Default::default()
        }, |ui| draw_both(&mut app, ui));
        out.textures_delta.clear();
        assert_eq!(app.selected_instance.as_deref(), Some(alpha.id.as_str()), "右键卡片应同步选中 Alpha");
        assert!(widgets::is_overflow_menu_open(&ctx, &format!("inst-card-menu-{}", alpha.id)), "右键卡片应打开上下文菜单");

        // 3) Esc 关闭菜单后，通过键盘 Tab + Enter 触发菜单按钮并进入「编辑实例」
        let key = |k| egui::Event::Key {
            key: k,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let mut out = ctx.run_ui(RawInput { screen_rect: Some(screen), focused: true, events: vec![key(egui::Key::Escape)], ..Default::default() }, |ui| draw_both(&mut app, ui));
        out.textures_delta.clear();
        assert!(!widgets::is_overflow_menu_open(&ctx, &format!("inst-card-menu-{}", alpha.id)));

        // 清空焦点后 Tab 至 Alpha 卡片 -> Tab 至 Alpha 更多操作按钮 -> Enter 打开 -> Enter 触发编辑实例
        ctx.memory_mut(|m| m.surrender_focus(egui::Id::NULL));
        let mut opened_editor = false;
        for _ in 0..4 {
            let mut out = ctx.run_ui(RawInput { screen_rect: Some(screen), focused: true, events: vec![key(egui::Key::Tab)], ..Default::default() }, |ui| draw_both(&mut app, ui));
            out.textures_delta.clear();
            let mut out = ctx.run_ui(RawInput { screen_rect: Some(screen), focused: true, events: vec![key(egui::Key::Enter)], ..Default::default() }, |ui| draw_both(&mut app, ui));
            out.textures_delta.clear();
            if widgets::is_overflow_menu_open(&ctx, &format!("inst-card-menu-{}", alpha.id))
                || widgets::is_overflow_menu_open(&ctx, &format!("inst-card-menu-{}", beta.id))
            {
                let mut out = ctx.run_ui(RawInput { screen_rect: Some(screen), focused: true, ..Default::default() }, |ui| draw_both(&mut app, ui));
                out.textures_delta.clear();
                let mut out = ctx.run_ui(RawInput { screen_rect: Some(screen), focused: true, events: vec![key(egui::Key::Enter)], ..Default::default() }, |ui| draw_both(&mut app, ui));
                out.textures_delta.clear();
                opened_editor = app.dialogs.instance_editor.is_some();
                break;
            }
        }
        assert!(opened_editor, "键盘 Tab + Enter 应能打开卡片上下文菜单并激活编辑实例弹窗");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn full_app_tessellation_has_only_finite_vertices() {
        let root = std::env::temp_dir().join(format!("startrail-finite-meshes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Arc::new(Store::open(&root).unwrap());
        for i in 0..3 {
            store.create_instance(InstanceCreate {
                name: format!("实例 {i:02}"),
                version_id: "1.21.4".into(),
                ..Default::default()
            }).unwrap();
        }
        let ctx = egui::Context::default();
        theme::install_system_font(&ctx);
        theme::apply_visuals(&ctx, ThemeMode::Dark, &AppearanceSettings::default());
        let mut app = StarTrailApp::from_ctx(&ctx, Arc::new(mock_service(store)));
        app.settings.appearance.motion = MotionPreference::Reduced;
        for size in [[800.0_f32, 520.0], [1160.0, 760.0], [1600.0, 900.0]] {
            for mode in [ThemeMode::Dark, ThemeMode::Light] {
                app.settings.theme = mode;
                app.sync_visuals(&ctx);
                for page in crate::ui::Page::ALL {
                    app.page = page;
                    let screen = Rect::from_min_size(Pos2::ZERO, vec2(size[0], size[1]));
                    let mut input = RawInput {
                        screen_rect: Some(screen),
                        time: Some(3.0),
                        ..Default::default()
                    };
                    input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(1.0);
                    let mut out = ctx.run_ui(input, |ui| app.draw(ui));
                    out.textures_delta.clear();
                    let primitives = ctx.tessellate(out.shapes, out.pixels_per_point);
                    assert!(!primitives.is_empty(), "no primitives for {size:?} {mode:?} {page:?}");
                    for cp in primitives {
                        if let egui::epaint::Primitive::Mesh(mesh) = cp.primitive {
                            assert!(mesh.is_valid());
                            for v in &mesh.vertices {
                                assert!(v.pos.x.is_finite() && v.pos.y.is_finite(),
                                    "non-finite vertex {:?} at {size:?} {mode:?} {page:?}", v.pos);
                                assert!(v.uv.x.is_finite() && v.uv.y.is_finite());
                            }
                        }
                    }
                }
            }
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn compact_800x520_and_narrow_sidebar_have_no_horizontal_overflow() {
        assert!(card_min_height(LayoutDensity::Comfortable) < 112.0);
        let root = std::env::temp_dir().join(format!("startrail-responsive-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Arc::new(Store::open(&root).unwrap());
        let mut instances = Vec::new();
        for i in 0..4 {
            instances.push(
                store.create_instance(InstanceCreate {
                    name: format!("模组测试实例 {i:02} 1.21.4"),
                    version_id: "1.21.4".into(),
                    ..Default::default()
                }).unwrap(),
            );
        }
        let ctx = egui::Context::default();
        theme::install_system_font(&ctx);
        theme::apply_visuals(&ctx, ThemeMode::Dark, &AppearanceSettings::default());
        let mut app = StarTrailApp::from_ctx(&ctx, Arc::new(mock_service(store)));
        app.selected_instance = instances.first().map(|i| i.id.clone());
        app.instances = instances;
        app.settings.appearance.motion = MotionPreference::Reduced;
        for size in [[800.0_f32, 520.0], [820.0, 520.0], [1160.0, 760.0]] {
            let screen = Rect::from_min_size(Pos2::ZERO, vec2(size[0], size[1]));
            for mode in [ThemeMode::Dark, ThemeMode::Light] {
                app.settings.theme = mode;
                app.sync_visuals(&ctx);
                app.page = crate::ui::Page::Home;
                let mut out = ctx.run_ui(
                    RawInput { screen_rect: Some(screen), time: Some(1.0), ..Default::default() },
                    |ui| app.draw(ui),
                );
                out.textures_delta.clear();
                for cs in &out.shapes {
                    let r = cs.shape.visual_bounding_rect().intersect(cs.clip_rect);
                    if r.width() > 0.0 && r.height() > 0.0 && r.min.x.is_finite() && r.max.x.is_finite() {
                        assert!(
                            r.min.x >= screen.left() - 3.0 && r.max.x <= screen.right() + 3.0,
                            "horizontal overflow at {size:?} {mode:?}: {r:?} vs {screen:?}"
                        );
                    }
                }
            }
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}
