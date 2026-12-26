//! 启动主页与独立实例库：
//! - `paint_home_scene`：全窗原生体素山谷壁纸（懒缓存 `TextureHandle`、Cover 裁剪、用户自选图、
//!   亮度/不透明度/无背景、视差与柔和漂浮粒子、减少动效完全静止与有界重绘）
//! - `draw_home`：全高纯净视野 + 底部悬浮半透明圆角启动坞（账号入口、实例下拉选择器、
//!   快捷操作、主启动 CTA、空态可达入口、窄窗 800×520 自动双行重排与紧凑任务状态条）
//! - `draw_instances`：独立 `Page::Instances` 实例管理页（完整磁贴网格、实时筛选、
//!   新建/编辑/打开目录/克隆/删除/右键与溢出上下文菜单及完整任务面板）

use super::account_center;
use super::background;
use super::helpers::{format_bytes, loader_label};
use super::icons::{self, Icon};
use super::theme::{self, Palette};
use super::theme::typography::TextToken;
use super::widgets::{self, BannerLevel, MenuAction};
use super::worker::{Payload, RequestKind};
use super::StarTrailApp;
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, Frame, Id, Layout, Margin, Mesh, Painter,
    Pos2, Rect, Role, Sense, Shadow, Shape, Stroke, StrokeKind, TextureHandle, Ui, Vec2,
    WidgetInfo, pos2, vec2,
};
use startrail_core::constants::PLACEHOLDER_MS_CLIENT_ID;
use startrail_core::model::{
    AccountMode, BackgroundKind, InstalledVersion, Instance, InstanceDirSummary, LayoutDensity,
    LoaderType, MotionPreference, TaskInfo, TaskStatus,
};
use startrail_core::tasks::now_millis;
use std::sync::Arc;
use std::time::Duration;

/// 网格常量：由净宽推导等宽列，最后一行不放宽补齐（800 宽 2 列、1160 宽 3 列、1600 宽 4 列）。
pub const GRID_GAP: f32 = 12.0;
pub const GRID_MIN_CARD: f32 = 256.0;
pub const GRID_MAX_COLS: usize = 4;

const DOCK_INSTANCE_POPUP_KEY: &str = "startrail-home-dock-instance-open";
const DOCK_HOVER_ANIM_S: f32 = 0.18;
const DOCK_CTA_ANIM_S: f32 = 0.20;
const DOCK_PRESS_ANIM_S: f32 = 0.15;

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

/// 启动坞响应式几何求解：宽窗单行优雅展开，窄窗（含 800×520）自动双行重排，永不裁剪或越界。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DockLayout {
    pub two_rows: bool,
    pub dock_width: f32,
    pub pad_x: f32,
    pub pad_y: f32,
    pub row_gap: f32,
    pub item_gap: f32,
    pub divider_w: f32,
    pub account_w: f32,
    pub selector_w: f32,
    pub actions_w: f32,
    pub cta_w: f32,
    pub row_h: f32,
    pub inner_w: f32,
}

impl DockLayout {
    pub fn total_height(self) -> f32 {
        if self.two_rows {
            self.pad_y * 2.0 + self.row_h * 2.0 + self.row_gap
        } else {
            self.pad_y * 2.0 + self.row_h
        }
    }
}

pub fn dock_layout_metrics(avail_width: f32) -> DockLayout {
    let avail = if avail_width.is_finite() { avail_width.max(240.0) } else { 800.0 };
    let side_margin = if avail >= 1040.0 {
        24.0
    } else if avail >= 740.0 {
        12.0
    } else {
        4.0
    };
    let dock_width = (avail - side_margin * 2.0).clamp(240.0, 1240.0).min(avail);
    let pad_x = if dock_width >= 760.0 { 16.0 } else { 12.0 };
    let pad_y = if dock_width >= 760.0 { 14.0 } else { 10.0 };
    let inner_w = (dock_width - pad_x * 2.0).max(200.0);
    let actions_w = 116.0_f32; // 3 × 36px 快捷按钮 + 2 × 4px 间距
    let divider_w = 17.0_f32; // 8px + 1px + 8px
    let two_rows = inner_w < 760.0;

    if !two_rows {
        let item_gap = 12.0_f32;
        let row_h = 52.0_f32;
        let cta_w = (inner_w * 0.23).clamp(216.0, 252.0).round();
        let account_w = (inner_w * 0.19).clamp(164.0, 208.0).round();
        let selector_w = (inner_w - account_w - divider_w - item_gap - actions_w - divider_w - cta_w)
            .max(160.0);
        DockLayout {
            two_rows: false,
            dock_width,
            pad_x,
            pad_y,
            row_gap: 0.0,
            item_gap,
            divider_w,
            account_w,
            selector_w,
            actions_w,
            cta_w,
            row_h,
            inner_w,
        }
    } else {
        let item_gap = 10.0_f32;
        let row_gap = 10.0_f32;
        let row_h = 48.0_f32;
        let selector_w = (inner_w - actions_w - item_gap).max(100.0);
        let max_cta = ((inner_w - item_gap) * 0.56).max(140.0);
        let cta_w = (inner_w * 0.42).clamp(184.0, 236.0).min(max_cta).round();
        let account_w = (inner_w - cta_w - item_gap).max(100.0);
        DockLayout {
            two_rows: true,
            dock_width,
            pad_x,
            pad_y,
            row_gap,
            item_gap,
            divider_w,
            account_w,
            selector_w,
            actions_w,
            cta_w,
            row_h,
            inner_w,
        }
    }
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

    /// 坞内主按钮副标题（精炼直白，完整说明由悬停提示补足）。
    fn dock_subtitle(
        self,
        mode: AccountMode,
        account_ready: bool,
        client_id_configured: bool,
        offline_name: Option<&str>,
    ) -> String {
        match self {
            Self::Stop => "运行中 · 点击停止".into(),
            Self::Install if !account_ready && mode == AccountMode::Offline => {
                "下载游戏与加载器 · 随后选离线".into()
            }
            Self::Install if !account_ready && !client_id_configured => {
                "下载所需文件 · 随后配置登录".into()
            }
            Self::Install if !account_ready => "下载所需文件 · 随后登录".into(),
            Self::Install => "下载缺失的版本与加载器".into(),
            Self::ConfigClientId => "需先配置 Client ID".into(),
            Self::SelectOffline => "点击选择本地离线档案".into(),
            Self::Login => "微软正版登录后启动".into(),
            Self::Launch if mode == AccountMode::Offline => {
                format!("离线 · {}", offline_name.unwrap_or("未选择"))
            }
            Self::Launch => "微软正版 · 准备就绪".into(),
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
    builtin_wallpaper: Option<TextureHandle>,
    builtin_wallpaper_failed: bool,
    parallax_offset: Vec2,
    scene_last_time: Option<f64>,
}

impl HomeUi {
    /// 懒加载并缓存内置原创山谷壁纸纹理；仅解码本地内嵌字节，绝无网络或重复解码。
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

/// 确定性轻量 PRNG，用于首页微粒漂浮参数（无外部依赖）。
struct SceneRng(u64);

impl SceneRng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u64 << 24) as f32)
    }
    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.next_f32()
    }
}

fn with_alpha_u8(c: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha)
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

fn dock_anim(
    ctx: &egui::Context,
    id: Id,
    active: bool,
    reduced_motion: bool,
    duration_s: f32,
) -> f32 {
    if reduced_motion {
        if active { 1.0 } else { 0.0 }
    } else {
        ctx.animate_bool_with_time(id, active, duration_s)
    }
}

/// 底部悬浮启动坞的半透明高对比度样式令牌（自动适配深浅主题与四套预设）。
struct DockStyle {
    shell_fill: Color32,
    shell_border: Color32,
    top_highlight: Color32,
    shadow: Shadow,
    dock_radius: CornerRadius,
    item_radius: CornerRadius,
    item_bg: Color32,
    item_hover: Color32,
    item_pressed: Color32,
    item_border: Color32,
    divider: Color32,
    opaque_ref: Color32,
}

impl DockStyle {
    fn from_palette(p: &Palette) -> Self {
        let dock_radius = if p.radius <= 0.5 {
            CornerRadius::same(0)
        } else {
            CornerRadius::same((p.radius + 6.0).clamp(12.0, 20.0).round() as u8)
        };
        let item_radius = if p.radius <= 0.5 {
            CornerRadius::same(0)
        } else {
            CornerRadius::same((p.radius + 1.0).clamp(6.0, 14.0).round() as u8)
        };
        if p.is_dark {
            let opaque_ref = theme::blend(p.bg, p.surface, 0.72);
            Self {
                shell_fill: with_alpha_u8(opaque_ref, 220),
                shell_border: with_alpha_u8(theme::blend(p.border, Color32::WHITE, 0.22), 148),
                top_highlight: Color32::from_rgba_unmultiplied(255, 255, 255, 28),
                shadow: Shadow {
                    offset: [0, 8],
                    blur: 20,
                    spread: 0,
                    color: Color32::from_black_alpha(112),
                },
                dock_radius,
                item_radius,
                item_bg: with_alpha_u8(p.surface_alt, 165),
                item_hover: with_alpha_u8(p.surface_elevated, 224),
                item_pressed: with_alpha_u8(theme::blend(p.surface_alt, p.bg, 0.35), 236),
                item_border: with_alpha_u8(p.border, 128),
                divider: with_alpha_u8(p.border, 112),
                opaque_ref,
            }
        } else {
            let opaque_ref = p.surface;
            Self {
                shell_fill: with_alpha_u8(p.surface, 232),
                shell_border: with_alpha_u8(p.border, 188),
                top_highlight: Color32::from_rgba_unmultiplied(255, 255, 255, 212),
                shadow: Shadow {
                    offset: [0, 8],
                    blur: 20,
                    spread: 0,
                    color: Color32::from_black_alpha(48),
                },
                dock_radius,
                item_radius,
                item_bg: with_alpha_u8(p.surface_alt, 198),
                item_hover: with_alpha_u8(p.surface_elevated, 240),
                item_pressed: with_alpha_u8(theme::blend(p.surface_alt, p.border, 0.35), 245),
                item_border: with_alpha_u8(p.border_subtle, 220),
                divider: with_alpha_u8(p.border, 136),
                opaque_ref,
            }
        }
    }
}

/// 在壁纸上下缘绘制克制柔光渐变遮罩：保障顶栏与底坞可读性，中央山谷、木屋与星轨完全通透。
fn paint_scene_edge_scrims(painter: &Painter, rect: Rect, p: &Palette, opacity: f32) {
    let h = rect.height();
    if h < 8.0 || opacity <= 0.001 {
        return;
    }
    let veil = if p.is_dark {
        theme::blend(p.bg, Color32::from_rgb(0x09, 0x12, 0x22), 0.55)
    } else {
        theme::blend(p.bg, Color32::from_rgb(0x10, 0x1d, 0x33), 0.25)
    };
    let top_alpha = if p.is_dark { 0.24 } else { 0.08 } * opacity;
    let bot_alpha = if p.is_dark { 0.48 } else { 0.24 } * opacity;

    let stops: [(f32, f32); 4] = [
        (0.0, top_alpha),
        (0.16, 0.0),
        (0.68, 0.0),
        (1.0, bot_alpha),
    ];
    let mut mesh = Mesh::default();
    for &(ty, a) in &stops {
        let y = rect.top() + h * ty;
        let col = premul_scale(veil, a);
        mesh.colored_vertex(pos2(rect.left(), y), col);
        mesh.colored_vertex(pos2(rect.right(), y), col);
    }
    for row in 0..3u32 {
        let i = row * 2;
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i + 2, i + 1, i + 3);
    }
    painter.add(Shape::Mesh(Arc::new(mesh)));
}

/// 在实景壁纸之上绘制克制的星光尘粒与暖色湖畔微光萤火；减少动效时 `time == 0.0` 完全静止。
fn paint_scene_particles(
    painter: &Painter,
    rect: Rect,
    p: &Palette,
    opacity: f32,
    brightness: f32,
    time: f32,
    parallax: Vec2,
) {
    if rect.width() < 64.0 || rect.height() < 64.0 || opacity <= 0.01 {
        return;
    }
    let safe_rect = rect.shrink(6.0);
    if !safe_rect.is_positive() {
        return;
    }
    let vis_scale = opacity * brightness.clamp(0.35, 1.15);
    let mut rng = SceneRng::new(0x57a2_7a11_cafe_babe);

    // 1) 上空 12 枚极轻星尘（微弱闪烁，随远景视差慢移）
    for idx in 0..12usize {
        let bx = rng.range(0.06, 0.94);
        let by = rng.range(0.05, 0.42);
        let vx = rng.range(0.0012, 0.0032) * if idx % 2 == 0 { 1.0 } else { -1.0 };
        let phase = rng.range(0.0, std::f32::consts::TAU);
        let twinkle_speed = rng.range(0.65, 1.35);
        let base_r = rng.range(0.9, 1.75);
        let warm_star = idx % 4 == 0;

        let nx = (bx + vx * time).rem_euclid(1.0);
        let ny = by + (time * 0.25 + phase).sin() * 0.006;
        let pos = pos2(
            rect.left() + nx * rect.width() + parallax.x * 0.42,
            rect.top() + ny * rect.height() + parallax.y * 0.42,
        );
        if !safe_rect.contains(pos) {
            continue;
        }
        let twinkle = 0.48 + 0.52 * (time * twinkle_speed + phase).sin();
        let alpha = (if p.is_dark { 0.48 } else { 0.30 }) * twinkle * vis_scale;
        let col = if warm_star {
            Color32::from_rgb(0xff, 0xe8, 0xb8)
        } else {
            Color32::from_rgb(0xe8, 0xf3, 0xff)
        };
        painter.circle_filled(pos, base_r * 2.2, premul_scale(col, alpha * 0.22));
        painter.circle_filled(pos, base_r, premul_scale(col, alpha));
    }

    // 2) 山谷与湖畔 10 枚柔和上升微光粒子（呼应木屋灯火与碧蓝湖面，近景视差层次）
    for idx in 0..10usize {
        let bx = rng.range(0.08, 0.92);
        let by = rng.range(0.0, 1.0);
        let rise_speed = rng.range(0.016, 0.032);
        let sway_amp = rng.range(0.008, 0.020);
        let sway_freq = rng.range(0.45, 0.95);
        let phase = rng.range(0.0, std::f32::consts::TAU);
        let base_r = rng.range(1.15, 2.05);
        let is_mist = idx % 3 == 2;

        // 在 [0.46..0.88] 垂直区间循环缓升，并在上下边缘柔和淡入淡出避免突兀跳变
        let life = (by + time * rise_speed).rem_euclid(1.0);
        let fade = (life * 5.0).min((1.0 - life) * 5.0).clamp(0.0, 1.0);
        let nx = (bx + (time * sway_freq + phase).sin() * sway_amp).clamp(0.03, 0.97);
        let ny = 0.88 - life * 0.42;
        let pos = pos2(
            rect.left() + nx * rect.width() + parallax.x * 1.35,
            rect.top() + ny * rect.height() + parallax.y * 1.35,
        );
        if !safe_rect.contains(pos) {
            continue;
        }
        let pulse = 0.65 + 0.35 * (time * 1.4 + phase).sin();
        let alpha = (if p.is_dark { 0.62 } else { 0.42 }) * fade * pulse * vis_scale;
        let col = if is_mist {
            Color32::from_rgb(0x8c, 0xeb, 0xf2)
        } else {
            Color32::from_rgb(0xff, 0xd8, 0x82)
        };
        painter.circle_filled(pos, base_r * 2.9, premul_scale(col, alpha * 0.16));
        painter.circle_filled(pos, base_r, premul_scale(col, alpha));
    }
}

fn paint_dock_chevron(painter: &Painter, center: Pos2, open: bool, color: Color32, ppp: f32) {
    let half_w = 4.0_f32;
    let half_h = 2.2_f32;
    let cx = theme::snap_to_pixel(center.x, ppp);
    let cy = theme::snap_to_pixel(center.y, ppp);
    // 底部坞向上弹出：关闭时箭头向上示意展开，展开后箭头向下示意收起
    let (y_edge, y_tip) = if open {
        (cy - half_h, cy + half_h)
    } else {
        (cy + half_h, cy - half_h)
    };
    let stroke = Stroke::new(1.5, color);
    painter.line_segment([pos2(cx - half_w, y_edge), pos2(cx, y_tip)], stroke);
    painter.line_segment([pos2(cx, y_tip), pos2(cx + half_w, y_edge)], stroke);
}

fn draw_dock_divider(ui: &mut Ui, width: f32, height: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let x = theme::snap_stroke_center(rect.center().x, ui.ctx().pixels_per_point());
    let inset = 8.0_f32.min(height * 0.25);
    ui.painter().line_segment(
        [pos2(x, rect.top() + inset), pos2(x, rect.bottom() - inset)],
        Stroke::new(1.0, color),
    );
}

impl StarTrailApp {
    /// 页面逻辑帧时间（来自 egui 输入时钟；减少动效或 headless 时固定为 0，保证确定性）。
    pub(super) fn anim_time(&self, ctx: &egui::Context) -> f32 {
        if self.active_appearance().motion == MotionPreference::Reduced {
            0.0
        } else {
            ctx.input(|i| (i.time % 3600.0) as f32)
        }
    }

    /// 绘制首页全窗实景壁纸舞台（由外壳在 `Page::Home` 背景层调用）：
    /// - 默认使用内嵌原创山谷 JPEG（懒缓存 `TextureHandle` + Cover 裁剪）
    /// - 用户自选背景图复用 `settings_ui.background_texture`
    /// - 严格遵循 `background_brightness`、`background_opacity` 与 `BackgroundKind::None` 纯色底
    /// - 启用标准动效时提供柔和鼠标视差与微粒漂浮并有界重绘；减少动效时完全静止、零重绘循环
    #[allow(dead_code)]
    pub(super) fn paint_home_scene(
        &mut self,
        ctx: &egui::Context,
        painter: &Painter,
        rect: Rect,
    ) {
        if !rect.is_positive()
            || !rect.min.x.is_finite()
            || !rect.min.y.is_finite()
            || !rect.max.x.is_finite()
            || !rect.max.y.is_finite()
        {
            return;
        }
        let p = self.palette;
        let appearance = self.active_appearance();
        let painter = painter.with_clip_rect(rect);
        painter.rect_filled(rect, CornerRadius::ZERO, p.bg);

        let tex_handle: Option<TextureHandle> = match appearance.background {
            BackgroundKind::None => {
                self.home.parallax_offset = Vec2::ZERO;
                self.home.scene_last_time = None;
                return;
            }
            BackgroundKind::Image => self
                .settings_ui
                .background_texture
                .clone()
                .or_else(|| self.home.ensure_builtin_wallpaper(ctx).cloned()),
            BackgroundKind::Procedural => self.home.ensure_builtin_wallpaper(ctx).cloned(),
        };

        let opacity = appearance.background_opacity.clamp(0.0, 1.0);
        let brightness = appearance.background_brightness.clamp(0.0, 2.0);
        if opacity <= 0.001 {
            self.home.parallax_offset = Vec2::ZERO;
            self.home.scene_last_time = None;
            return;
        }

        let reduced_motion = appearance.motion == MotionPreference::Reduced;
        let max_shift = (rect.width().min(rect.height()) * 0.015).clamp(6.0, 14.0);
        let (time, parallax) = if reduced_motion {
            self.home.parallax_offset = Vec2::ZERO;
            self.home.scene_last_time = None;
            (0.0_f32, Vec2::ZERO)
        } else {
            let (now, pointer_pos) = ctx.input(|i| (i.time, i.pointer.interact_pos()));
            let dt = match self.home.scene_last_time {
                Some(prev) if now >= prev => (now - prev).clamp(0.0, 0.05) as f32,
                _ => 0.016_f32,
            };
            self.home.scene_last_time = Some(now);
            let target = if let Some(pos) = pointer_pos.filter(|pos| rect.contains(*pos)) {
                let nx = ((pos.x - rect.center().x) / (rect.width() * 0.5).max(1.0))
                    .clamp(-1.0, 1.0);
                let ny = ((pos.y - rect.center().y) / (rect.height() * 0.5).max(1.0))
                    .clamp(-1.0, 1.0);
                vec2(-nx * max_shift, -ny * max_shift * 0.7)
            } else {
                Vec2::ZERO
            };
            let ease = 1.0 - (-dt * 8.0).exp();
            self.home.parallax_offset += (target - self.home.parallax_offset) * ease;
            self.home.parallax_offset.x = self.home.parallax_offset.x.clamp(-max_shift, max_shift);
            self.home.parallax_offset.y = self.home.parallax_offset.y.clamp(-max_shift, max_shift);
            let settling = (target - self.home.parallax_offset).length_sq() > 0.04;
            ctx.request_repaint_after(Duration::from_millis(if settling { 33 } else { 50 }));
            ((now % 3600.0) as f32, self.home.parallax_offset)
        };

        if let Some(handle) = tex_handle {
            let [tw, th] = handle.resolution();
            if tw > 0 && th > 0 {
                let overscan = if reduced_motion { 0.0 } else { max_shift * 2.0 + 2.0 };
                let scale = ((rect.width() + overscan) / tw as f32)
                    .max((rect.height() + overscan) / th as f32);
                let dw = (tw as f32 * scale).max(1.0);
                let dh = (th as f32 * scale).max(1.0);
                let left = rect.center().x + parallax.x - dw * 0.5;
                let top = rect.center().y + parallax.y - dh * 0.5;
                let u0 = ((rect.left() - left) / dw).clamp(0.0, 1.0);
                let u1 = ((rect.right() - left) / dw).clamp(0.0, 1.0);
                let v0 = ((rect.top() - top) / dh).clamp(0.0, 1.0);
                let v1 = ((rect.bottom() - top) / dh).clamp(0.0, 1.0);
                if u1 > u0 && v1 > v0 {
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
                }
            }
        }

        paint_scene_edge_scrims(&painter, rect, &p, opacity);
        paint_scene_particles(&painter, rect, &p, opacity, brightness, time, parallax);
    }

    /// 首页前景：全高通透山谷舞台 + 底部悬浮半透明圆角启动坞（零卡片网格与旧横幅）。
    pub(super) fn draw_home(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        let dock_style = DockStyle::from_palette(&p);
        let reduced_motion = self.active_appearance().motion == MotionPreference::Reduced;

        let avail = ui.available_rect_before_wrap();
        let avail_w = avail.width().max(240.0);
        let layout = dock_layout_metrics(avail_w);
        let has_tasks = !self.tasks.is_empty();
        let task_strip_h = if has_tasks { 42.0 } else { 0.0 };
        let task_gap = if has_tasks { 8.0 } else { 0.0 };
        let bottom_inset = if avail_w >= 960.0 { 20.0 } else { 10.0 };
        let top_min_gap = 12.0_f32;
        let dock_h = layout.total_height();
        let needed_h = top_min_gap + task_strip_h + task_gap + dock_h + bottom_inset;
        let avail_h = if avail.height().is_finite() { avail.height().max(0.0) } else { needed_h };
        let stage_h = avail_h.max(needed_h);

        let (stage_rect, _) = ui.allocate_exact_size(vec2(avail_w, stage_h), Sense::hover());

        let dock_left = theme::snap_to_pixel(
            stage_rect.center().x - layout.dock_width * 0.5,
            ctx.pixels_per_point(),
        );
        let dock_bottom = (stage_rect.bottom() - bottom_inset).max(stage_rect.top() + dock_h);
        let dock_top = (dock_bottom - dock_h).max(stage_rect.top() + task_strip_h + task_gap);
        let dock_rect = Rect::from_min_size(pos2(dock_left, dock_top), vec2(layout.dock_width, dock_h));

        // 若存在后台任务，在启动坞正上方呈现紧凑半透明状态条（含实时进度与快捷取消/重试/清除）
        if has_tasks {
            let strip_rect = Rect::from_min_size(
                pos2(dock_left, (dock_rect.top() - task_gap - task_strip_h).max(stage_rect.top())),
                vec2(layout.dock_width, task_strip_h),
            );
            let mut strip_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(strip_rect)
                    .layout(Layout::top_down(Align::LEFT)),
            );
            self.draw_home_task_strip(ctx, &mut strip_ui, &dock_style, layout.dock_width, reduced_motion);
        }

        // 底部悬浮半透明圆角启动坞
        let mut dock_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(dock_rect)
                .layout(Layout::top_down(Align::LEFT)),
        );
        let frame_resp = Frame::default()
            .fill(dock_style.shell_fill)
            .stroke(Stroke::new(1.0, dock_style.shell_border))
            .corner_radius(dock_style.dock_radius)
            .inner_margin(Margin::symmetric(layout.pad_x as i8, layout.pad_y as i8))
            .shadow(dock_style.shadow)
            .show(&mut dock_ui, |ui| {
                ui.set_width(layout.inner_w);
                ui.set_min_height(dock_h - layout.pad_y * 2.0);
                ui.spacing_mut().item_spacing.y = layout.row_gap;
                if self.instances.is_empty() {
                    self.draw_home_dock_empty(ctx, ui, &dock_style, layout, reduced_motion);
                } else {
                    self.draw_home_dock_populated(ctx, ui, &dock_style, layout, reduced_motion);
                }
            });

        // 顶部柔和内高光边线，营造克制的悬浮磨砂质感
        let r = frame_resp.response.rect;
        let inset_x = (dock_style.dock_radius.nw as f32).max(4.0).min(r.width() * 0.25);
        let hi_y = theme::snap_stroke_center(r.top() + 1.0, ctx.pixels_per_point());
        ui.painter().with_clip_rect(stage_rect).line_segment(
            [pos2(r.left() + inset_x, hi_y), pos2(r.right() - inset_x, hi_y)],
            Stroke::new(1.0, dock_style.top_highlight),
        );
    }

    fn headline_task(&self) -> Option<TaskInfo> {
        self.tasks
            .iter()
            .find(|t| t.status == TaskStatus::Running)
            .or_else(|| self.tasks.iter().find(|t| t.status == TaskStatus::Queued))
            .or_else(|| self.tasks.iter().rev().find(|t| t.status == TaskStatus::Error))
            .or_else(|| self.tasks.last())
            .cloned()
    }

    fn draw_home_task_strip(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        dock: &DockStyle,
        width: f32,
        reduced_motion: bool,
    ) {
        let Some(task) = self.headline_task() else {
            return;
        };
        let p = self.palette;
        let active_count = self.active_task_count();
        let tone = match task.status {
            TaskStatus::Running | TaskStatus::Queued => p.accent,
            TaskStatus::Done => p.ok,
            TaskStatus::Error => p.danger,
            TaskStatus::Cancelled => p.muted,
        };
        let fg_tone = theme::readable_on(dock.opaque_ref, tone);
        let strip_r = if p.radius <= 0.5 {
            CornerRadius::same(0)
        } else {
            CornerRadius::same((p.radius + 2.0).clamp(8.0, 14.0).round() as u8)
        };

        Frame::default()
            .fill(dock.shell_fill)
            .stroke(Stroke::new(1.0, dock.shell_border))
            .corner_radius(strip_r)
            .inner_margin(Margin::symmetric(12, 6))
            .shadow(Shadow {
                offset: [0, 4],
                blur: 12,
                spread: 0,
                color: Color32::from_black_alpha(if p.is_dark { 72 } else { 28 }),
            })
            .show(ui, |ui| {
                let inner_w = (width - 24.0).max(180.0);
                ui.set_width(inner_w);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;

                    let cancelable =
                        matches!(task.status, TaskStatus::Queued | TaskStatus::Running)
                            && task.cancellable;
                    let retryable =
                        matches!(task.status, TaskStatus::Error | TaskStatus::Cancelled)
                            && task.retryable;
                    let clearable = active_count == 0
                        && matches!(
                            task.status,
                            TaskStatus::Done | TaskStatus::Error | TaskStatus::Cancelled
                        );

                    let show_bar = task.status == TaskStatus::Running && inner_w >= 520.0;
                    let bar_w = if show_bar { 92.0 } else { 0.0 };
                    let right_reserve = 96.0
                        + if cancelable || retryable || clearable { 72.0 } else { 0.0 }
                        + if show_bar { bar_w + 54.0 } else { 0.0 };
                    let text_budget = (inner_w - right_reserve - 28.0).max(72.0);

                    let icon_kind = match task.status {
                        TaskStatus::Done => Icon::Check,
                        TaskStatus::Error => Icon::Error,
                        TaskStatus::Cancelled => Icon::Info,
                        TaskStatus::Running | TaskStatus::Queued => Icon::Download,
                    };
                    icons::icon(ui, icon_kind, 14.0, fg_tone);

                    let summary = if let Some(err) = task.error.as_deref() {
                        format!("{}：{}", task.title, err)
                    } else if active_count > 1 {
                        format!("{} 等 {} 项任务进行中", task.title, active_count)
                    } else if task.total_bytes > 0 {
                        format!(
                            "{} · {} / {}",
                            task.title,
                            format_bytes(task.done_bytes),
                            format_bytes(task.total_bytes),
                        )
                    } else if !task.message.is_empty() {
                        format!("{} · {}", task.title, task.message)
                    } else {
                        format!(
                            "{} · {}",
                            task.title,
                            super::helpers::task_status_label(task.status)
                        )
                    };
                    let font_id = TextToken::Aux.font_id(ctx);
                    let shown = widgets::elide_string(ui, &summary, font_id.clone(), text_budget);
                    let summary_col = if task.status == TaskStatus::Error {
                        fg_tone
                    } else {
                        p.text
                    };
                    let lbl = ui.label(TextToken::Aux.rich_text(ctx, &shown).color(summary_col));
                    if shown != summary {
                        let _ = lbl.on_hover_text(summary);
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if self.draw_dock_pill_btn(
                            ctx,
                            ui,
                            dock,
                            Icon::Download,
                            "下载中心",
                            true,
                            reduced_motion,
                        ) {
                            self.page = super::Page::Download;
                        }
                        if cancelable
                            && self.draw_dock_pill_btn(
                                ctx,
                                ui,
                                dock,
                                Icon::Close,
                                "取消",
                                true,
                                reduced_motion,
                            )
                        {
                            if !self.service.tasks.cancel(&task.id) {
                                self.notify_err("该任务当前无法取消（core 拒绝）");
                            }
                        } else if retryable
                            && self.draw_dock_pill_btn(
                                ctx,
                                ui,
                                dock,
                                Icon::Refresh,
                                "重试",
                                true,
                                reduced_motion,
                            )
                        {
                            if self.service.tasks.retry(&task.id).is_none() {
                                self.notify_err("该任务当前无法重试（core 拒绝）");
                            }
                        } else if clearable
                            && self.draw_dock_pill_btn(
                                ctx,
                                ui,
                                dock,
                                Icon::Close,
                                "清除",
                                true,
                                reduced_motion,
                            )
                        {
                            self.service.tasks.clear_finished();
                            self.tasks = self.service.tasks.list();
                        }

                        if show_bar {
                            let pct = task.progress.clamp(0.0, 100.0);
                            ui.label(
                                TextToken::TabularNumeric
                                    .rich_text(ctx, format!("{pct:.0}%"))
                                    .color(p.muted),
                            );
                            let (bar_r, _) = ui.allocate_exact_size(vec2(bar_w, 6.0), Sense::hover());
                            let br = CornerRadius::same(3);
                            ui.painter().rect_filled(bar_r, br, dock.item_bg);
                            let fill_w = (bar_r.width() * (pct / 100.0)).max(0.0);
                            if fill_w > 0.5 {
                                let fill_r = Rect::from_min_size(bar_r.min, vec2(fill_w, bar_r.height()));
                                ui.painter().rect_filled(fill_r, br, tone);
                            }
                        }
                    });
                });
            });
    }

    fn draw_home_dock_empty(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        dock: &DockStyle,
        layout: DockLayout,
        reduced_motion: bool,
    ) {
        let p = self.palette;
        if !layout.two_rows {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                self.draw_dock_account_entry(ctx, ui, dock, layout.account_w, layout.row_h, reduced_motion);
                draw_dock_divider(ui, layout.divider_w, layout.row_h, dock.divider);

                let mid_w = (layout.selector_w + layout.item_gap + layout.actions_w).max(160.0);
                ui.allocate_ui_with_layout(
                    vec2(mid_w, layout.row_h),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let links_reserve = 204.0_f32;
                        let prompt_w = (mid_w - links_reserve).max(96.0);
                        self.draw_empty_dock_prompt(ctx, ui, prompt_w, layout.row_h);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if self.draw_dock_pill_btn(
                                ctx,
                                ui,
                                dock,
                                Icon::Download,
                                "下载中心",
                                true,
                                reduced_motion,
                            ) {
                                self.page = super::Page::Download;
                            }
                            if self.draw_dock_pill_btn(
                                ctx,
                                ui,
                                dock,
                                Icon::Versions,
                                "官方版本",
                                true,
                                reduced_motion,
                            ) {
                                self.page = super::Page::Versions;
                            }
                        });
                    },
                );

                draw_dock_divider(ui, layout.divider_w, layout.row_h, dock.divider);
                if self.draw_dock_cta(
                    ctx,
                    ui,
                    &p,
                    dock,
                    Icon::Plus,
                    "创建第一个实例",
                    "选择版本与加载器即可开玩",
                    "创建第一个游戏实例并配置 Minecraft 版本与加载器",
                    false,
                    false,
                    true,
                    reduced_motion,
                    layout.cta_w,
                    layout.row_h,
                ) {
                    self.dialogs.open_instance_editor(None);
                }
            });
        } else {
            // 紧凑双行模式（如 800×520）：上行空态引导 + 官方版本/下载中心，下行账号 + 创建第一个实例 CTA
            ui.allocate_ui_with_layout(
                vec2(layout.inner_w, layout.row_h),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let links_reserve = 204.0_f32;
                    let prompt_w = (layout.inner_w - links_reserve).max(88.0);
                    self.draw_empty_dock_prompt(ctx, ui, prompt_w, layout.row_h);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if self.draw_dock_pill_btn(
                            ctx,
                            ui,
                            dock,
                            Icon::Download,
                            "下载中心",
                            true,
                            reduced_motion,
                        ) {
                            self.page = super::Page::Download;
                        }
                        if self.draw_dock_pill_btn(
                            ctx,
                            ui,
                            dock,
                            Icon::Versions,
                            "官方版本",
                            true,
                            reduced_motion,
                        ) {
                            self.page = super::Page::Versions;
                        }
                    });
                },
            );
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = layout.item_gap;
                self.draw_dock_account_entry(ctx, ui, dock, layout.account_w, layout.row_h, reduced_motion);
                if self.draw_dock_cta(
                    ctx,
                    ui,
                    &p,
                    dock,
                    Icon::Plus,
                    "创建第一个实例",
                    "选择版本与加载器",
                    "创建第一个游戏实例并配置 Minecraft 版本与加载器",
                    false,
                    false,
                    true,
                    reduced_motion,
                    layout.cta_w,
                    layout.row_h,
                ) {
                    self.dialogs.open_instance_editor(None);
                }
            });
        }
    }

    fn draw_empty_dock_prompt(&self, ctx: &egui::Context, ui: &mut Ui, width: f32, height: f32) {
        let p = self.palette;
        let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        let ppp = ctx.pixels_per_point();
        let badge_r = Rect::from_min_size(
            pos2(rect.left(), theme::snap_to_pixel(rect.center().y - 16.0, ppp)),
            vec2(32.0, 32.0),
        );
        let text_x = badge_r.right() + 10.0;
        let text_w = (rect.right() - text_x).max(40.0);
        let title_font = TextToken::CardTitle.font_id(ctx);
        let sub_font = TextToken::Caption.font_id(ctx);
        let title = widgets::elide_string(ui, "还没有游戏实例", title_font.clone(), text_w);
        let subtitle = if self.account.mode == AccountMode::Offline
            && self.account.active_offline.is_some()
        {
            format!(
                "离线档案「{}」· 创建实例后即可开始游玩",
                self.account.display_name().unwrap_or("未选择")
            )
        } else {
            "创建实例并选择 Minecraft 版本与加载器".to_owned()
        };
        let shown_sub = widgets::elide_string(ui, &subtitle, sub_font.clone(), text_w);

        let painter = ui.painter();
        let br = p.control_radius();
        painter.rect_filled(badge_r, br, theme::blend(p.surface_alt, p.accent, 0.16));
        icons::paint(painter, badge_r.shrink(7.0), Icon::Cube, theme::readable_on(p.surface_alt, p.accent));
        painter.text(
            pos2(text_x, theme::snap_to_pixel(rect.center().y - 8.5, ppp)),
            Align2::LEFT_CENTER,
            title,
            title_font,
            p.text,
        );
        painter.text(
            pos2(text_x, theme::snap_to_pixel(rect.center().y + 9.5, ppp)),
            Align2::LEFT_CENTER,
            shown_sub,
            sub_font,
            p.muted,
        );
    }

    fn draw_home_dock_populated(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        dock: &DockStyle,
        layout: DockLayout,
        reduced_motion: bool,
    ) {
        let Some(inst) = self.selected().cloned().or_else(|| self.instances.first().cloned()) else {
            return;
        };

        if !layout.two_rows {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                self.draw_dock_account_entry(ctx, ui, dock, layout.account_w, layout.row_h, reduced_motion);
                draw_dock_divider(ui, layout.divider_w, layout.row_h, dock.divider);
                self.draw_dock_instance_selector(
                    ctx,
                    ui,
                    dock,
                    &inst,
                    layout.selector_w,
                    layout.row_h,
                    reduced_motion,
                );
                ui.add_space(layout.item_gap);
                self.draw_dock_quick_actions(
                    ctx,
                    ui,
                    dock,
                    &inst,
                    layout.actions_w,
                    layout.row_h,
                    reduced_motion,
                );
                draw_dock_divider(ui, layout.divider_w, layout.row_h, dock.divider);
                self.draw_dock_hero_cta(
                    ctx,
                    ui,
                    dock,
                    &inst,
                    layout.cta_w,
                    layout.row_h,
                    reduced_motion,
                );
            });
        } else {
            // 紧凑双行模式（含 800×520）：
            // 第一行：实例下拉选择器（充裕宽度）+ 快捷操作（编辑/打开目录/溢出菜单）
            // 第二行：账号入口（完整昵称与状态）+ 大号主启动 CTA
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = layout.item_gap;
                self.draw_dock_instance_selector(
                    ctx,
                    ui,
                    dock,
                    &inst,
                    layout.selector_w,
                    layout.row_h,
                    reduced_motion,
                );
                self.draw_dock_quick_actions(
                    ctx,
                    ui,
                    dock,
                    &inst,
                    layout.actions_w,
                    layout.row_h,
                    reduced_motion,
                );
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = layout.item_gap;
                self.draw_dock_account_entry(ctx, ui, dock, layout.account_w, layout.row_h, reduced_motion);
                self.draw_dock_hero_cta(
                    ctx,
                    ui,
                    dock,
                    &inst,
                    layout.cta_w,
                    layout.row_h,
                    reduced_motion,
                );
            });
        }
    }

    fn draw_dock_account_entry(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        dock: &DockStyle,
        width: f32,
        height: f32,
        reduced_motion: bool,
    ) {
        let p = self.palette;
        let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
        let hovered = resp.hovered();
        let pressed = resp.is_pointer_button_down_on();
        let hover_t = dock_anim(ctx, resp.id.with("acct-hover"), hovered, reduced_motion, DOCK_HOVER_ANIM_S);
        let press_t = dock_anim(ctx, resp.id.with("acct-press"), pressed, reduced_motion, DOCK_PRESS_ANIM_S);

        let is_official = self.account.is_official_signed_in();
        let is_offline = self.account.mode == AccountMode::Offline;
        let display = match (self.account.mode, self.account.display_name()) {
            (AccountMode::Offline, Some(name)) => name.to_owned(),
            (AccountMode::Offline, None) => "未选择离线档案".into(),
            (AccountMode::Microsoft, Some(name)) if is_official => name.to_owned(),
            _ => "未登录账号".into(),
        };
        let subtitle = if self.account_busy() {
            "正在同步账号…"
        } else if is_official {
            "微软正版 · 已登录"
        } else if is_offline && self.account.active_offline.is_some() {
            "仅单人/离线服"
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

        let fill = lerp_color(
            lerp_color(Color32::TRANSPARENT, dock.item_hover, hover_t),
            dock.item_pressed,
            press_t,
        );
        let border = if hovered || pressed {
            dock.item_border
        } else {
            Color32::TRANSPARENT
        };

        let ppp = ctx.pixels_per_point();
        let av_side = 32.0_f32;
        let av_rect = Rect::from_min_size(
            pos2(
                theme::snap_to_pixel(rect.left() + 8.0, ppp),
                theme::snap_to_pixel(rect.center().y - av_side * 0.5, ppp),
            ),
            vec2(av_side, av_side),
        );
        let text_left = av_rect.right() + 10.0;
        let chev_reserve = 16.0_f32;
        let text_budget = (rect.right() - text_left - chev_reserve).max(32.0);
        let name_font = TextToken::BodyStrong.font_id(ctx);
        let sub_font = TextToken::Caption.font_id(ctx);
        let shown_name = widgets::elide_string(ui, &display, name_font.clone(), text_budget);
        let shown_sub = widgets::elide_string(ui, subtitle, sub_font.clone(), (text_budget - 10.0).max(24.0));

        let painter = ui.painter();
        if fill != Color32::TRANSPARENT {
            painter.rect_filled(rect, dock.item_radius, fill);
        }
        if border != Color32::TRANSPARENT {
            painter.rect_stroke(rect, dock.item_radius, Stroke::new(1.0, border), StrokeKind::Inside);
        }
        painter.rect_stroke(
            rect.expand(1.0),
            dock.item_radius,
            widgets::focus_stroke(&p, &resp),
            StrokeKind::Outside,
        );

        match (self.account.mode, &self.account.active_offline) {
            (AccountMode::Offline, Some(prof)) => {
                account_center::paint_offline_avatar(painter, av_rect, &prof.name, &prof.uuid, &p);
            }
            _ => {
                account_center::paint_microsoft_avatar(painter, av_rect, is_official, &p);
            }
        }

        let name_y = theme::snap_to_pixel(rect.center().y - 8.5, ppp);
        let sub_y = theme::snap_to_pixel(rect.center().y + 9.0, ppp);
        painter.text(pos2(text_left, name_y), Align2::LEFT_CENTER, &shown_name, name_font, p.text);
        painter.circle_filled(pos2(text_left + 3.0, sub_y), 3.0, dot_color);
        painter.text(pos2(text_left + 10.0, sub_y), Align2::LEFT_CENTER, &shown_sub, sub_font, p.muted);

        let cx = theme::snap_to_pixel(rect.right() - 10.0, ppp);
        let cy = theme::snap_to_pixel(rect.center().y, ppp);
        let chev_col = if hovered || pressed { p.accent } else { p.faint };
        painter.line_segment([pos2(cx - 2.5, cy - 4.0), pos2(cx + 2.0, cy)], Stroke::new(1.4, chev_col));
        painter.line_segment([pos2(cx + 2.0, cy), pos2(cx - 2.5, cy + 4.0)], Stroke::new(1.4, chev_col));

        let accessible = format!("账号中心：{display}（{subtitle}）");
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, accessible.clone()));
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        if resp.clicked() {
            self.dialogs.account_center = true;
        }
        if shown_name != display || shown_sub != subtitle {
            let _ = resp.on_hover_text(format!("{display}\n{subtitle}"));
        }
    }

    #[allow(deprecated)]
    fn draw_dock_instance_selector(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        dock: &DockStyle,
        inst: &Instance,
        width: f32,
        height: f32,
        reduced_motion: bool,
    ) {
        let p = self.palette;
        let state_id = Id::new(DOCK_INSTANCE_POPUP_KEY);
        let this_id = Id::new("startrail-home-instance-dropdown");
        let is_open = ctx.memory(|m| m.data.get_temp::<Option<Id>>(state_id).flatten() == Some(this_id));

        let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
        let hovered = resp.hovered();
        let pressed = resp.is_pointer_button_down_on();
        let hover_t = dock_anim(
            ctx,
            resp.id.with("sel-hover"),
            hovered || is_open,
            reduced_motion,
            DOCK_HOVER_ANIM_S,
        );
        let press_t = dock_anim(ctx, resp.id.with("sel-press"), pressed, reduced_motion, DOCK_PRESS_ANIM_S);

        let running = self.is_running(&inst.id);
        let installed = instance_installed(&self.installed_versions, inst);
        let custom_accent = theme::parse_hex_accent(&inst.accent);

        let fill = lerp_color(
            lerp_color(dock.item_bg, dock.item_hover, hover_t),
            dock.item_pressed,
            press_t,
        );
        let border = if is_open {
            Stroke::new(1.2, p.accent)
        } else if hovered || pressed {
            Stroke::new(1.0, p.border)
        } else {
            Stroke::new(1.0, dock.item_border)
        };

        let ppp = ctx.pixels_per_point();
        let emb_side = 30.0_f32;
        let emb_rect = Rect::from_min_size(
            pos2(
                theme::snap_to_pixel(rect.left() + 10.0, ppp),
                theme::snap_to_pixel(rect.center().y - emb_side * 0.5, ppp),
            ),
            vec2(emb_side, emb_side),
        );
        let text_left = emb_rect.right() + 10.0;
        let chev_reserve = 28.0_f32;
        let text_budget = (rect.right() - text_left - chev_reserve).max(40.0);

        let title_font = TextToken::CardTitle.font_id(ctx);
        let spec_font = TextToken::Caption.font_id(ctx);
        let shown_name = widgets::elide_string(ui, &inst.name, title_font.clone(), text_budget);
        let status_word = if running {
            "运行中"
        } else if !installed {
            "未安装"
        } else {
            "已就绪"
        };
        let status_dot = if running {
            p.ok
        } else if !installed {
            p.warn
        } else {
            theme::blend(p.faint, p.ok, 0.55)
        };
        let spec = format!(
            "MC {} · {} · {} · {}",
            inst.version_id,
            loader_label(inst.loader),
            format_memory_short(inst.memory_mb),
            status_word,
        );
        let shown_spec = widgets::elide_string(ui, &spec, spec_font.clone(), (text_budget - 10.0).max(28.0));

        let painter = ui.painter();
        painter.rect_filled(rect, dock.item_radius, fill);
        painter.rect_stroke(rect, dock.item_radius, border, StrokeKind::Inside);
        painter.rect_stroke(
            rect.expand(1.0),
            dock.item_radius,
            widgets::focus_stroke(&p, &resp),
            StrokeKind::Outside,
        );

        icons::loader_emblem(painter, emb_rect, inst.loader, custom_accent, &p);

        let name_y = theme::snap_to_pixel(rect.center().y - 8.5, ppp);
        let spec_y = theme::snap_to_pixel(rect.center().y + 9.0, ppp);
        painter.text(pos2(text_left, name_y), Align2::LEFT_CENTER, &shown_name, title_font, p.text);
        painter.circle_filled(pos2(text_left + 3.0, spec_y), 2.8, status_dot);
        painter.text(pos2(text_left + 10.0, spec_y), Align2::LEFT_CENTER, &shown_spec, spec_font, p.muted);

        let chev_col = if is_open { p.accent } else if hovered { p.text } else { p.muted };
        paint_dock_chevron(painter, pos2(rect.right() - 14.0, rect.center().y), is_open, chev_col, ppp);

        let accessible = format!("切换游戏实例：{}（{}）", inst.name, spec);
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, accessible.clone()));
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

        let key_open = resp.has_focus()
            && !is_open
            && ctx.input(|i| i.key_pressed(egui::Key::ArrowUp) || i.key_pressed(egui::Key::ArrowDown));
        if resp.clicked() || key_open {
            ctx.memory_mut(|m| {
                if is_open {
                    m.data.insert_temp::<Option<Id>>(state_id, None);
                } else {
                    m.data.insert_temp::<Option<Id>>(state_id, Some(this_id));
                }
            });
            return;
        }
        if !is_open {
            if shown_name != inst.name || shown_spec != spec {
                let _ = resp.on_hover_text(format!("{}\n{}", inst.name, spec));
            }
            return;
        }

        // 向上展开的悬浮实例选择菜单（显示全部当前实例、加载器纹章、状态与新建入口）
        let screen = ctx.content_rect();
        let menu_w = rect
            .width()
            .clamp(260.0, 420.0)
            .min((screen.width() - 16.0).max(200.0));
        let header_h = 32.0_f32;
        let row_h = 44.0_f32;
        let max_list_h = (rect.top() - screen.top() - header_h - 36.0).clamp(96.0, 308.0);
        let raw_list_h = self.instances.len() as f32 * row_h
            + self.instances.len().saturating_sub(1) as f32 * 4.0;
        let est_h = 16.0 + header_h + 24.0 + raw_list_h.min(max_list_h);
        let x = rect.left().clamp(
            screen.left() + 8.0,
            (screen.right() - menu_w - 8.0).max(screen.left() + 8.0),
        );
        let y = (rect.top() - 8.0 - est_h).max(screen.top() + 8.0);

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
                    .corner_radius(dock.item_radius)
                    .inner_margin(Margin::same(8))
                    .shadow(Shadow {
                        offset: [0, 10],
                        blur: 24,
                        spread: 0,
                        color: Color32::from_black_alpha(if p.is_dark { 116 } else { 44 }),
                    })
                    .show(ui, |ui| {
                        let content_w = (menu_w - 16.0).max(160.0);
                        ui.set_width(content_w);

                        // 菜单头：实例总数 + 快捷新建按钮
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
                                    let row_fill = if is_selected {
                                        if item_pressed {
                                            p.accent_soft_pressed()
                                        } else if b.hovered() {
                                            p.accent_soft_hover()
                                        } else {
                                            p.accent_soft
                                        }
                                    } else if item_pressed {
                                        p.control_pressed()
                                    } else if b.hovered() {
                                        p.control_hover()
                                    } else {
                                        Color32::TRANSPARENT
                                    };
                                    let name_col = if is_selected {
                                        if b.hovered() || item_pressed {
                                            theme::readable_text_on(row_fill)
                                        } else {
                                            p.accent_soft_text
                                        }
                                    } else {
                                        p.text
                                    };
                                    let sub_col = if is_selected {
                                        theme::readable_on(row_fill, p.muted)
                                    } else {
                                        p.muted
                                    };

                                    let er = Rect::from_min_size(
                                        pos2(
                                            theme::snap_to_pixel(r.left() + 8.0, ppp),
                                            theme::snap_to_pixel(r.center().y - 12.0, ppp),
                                        ),
                                        vec2(24.0, 24.0),
                                    );
                                    let tx = er.right() + 8.0;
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
                                        theme::blend(p.faint, p.ok, 0.55)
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
                                    pnt.rect_stroke(r, inner_r, widgets::focus_stroke(&p, &b), StrokeKind::Inside);
                                    icons::loader_emblem(pnt, er, item.loader, item_accent, &p);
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
                                            pos2(r.right() - 20.0, theme::snap_to_pixel(r.center().y - 6.0, ppp)),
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

        let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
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

    fn draw_dock_quick_actions(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        dock: &DockStyle,
        inst: &Instance,
        width: f32,
        height: f32,
        reduced_motion: bool,
    ) {
        let p = self.palette;
        let installed = instance_installed(&self.installed_versions, inst);
        ui.allocate_ui_with_layout(
            vec2(width, height),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if self.draw_dock_icon_btn(
                    ctx,
                    ui,
                    dock,
                    Icon::Edit,
                    "编辑实例",
                    true,
                    reduced_motion,
                ) {
                    self.dialogs.open_instance_editor(Some(inst));
                }
                if self.draw_dock_icon_btn(
                    ctx,
                    ui,
                    dock,
                    Icon::Folder,
                    "打开游戏目录",
                    !self.busy(RequestKind::OpenLocal),
                    reduced_motion,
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
                    id: "versions",
                    icon: Icon::Versions,
                    label: "浏览官方版本",
                    danger: false,
                    enabled: true,
                });
                menu_items.push(MenuAction {
                    id: "download",
                    icon: Icon::Download,
                    label: "前往下载中心",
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
                    "home-dock-more-menu",
                    "",
                    "更多实例操作",
                    &menu_items,
                ) {
                    match action {
                        "new" => self.dialogs.open_instance_editor(None),
                        "clone" => self.dialogs.open_clone(inst.id.clone(), inst.name.clone()),
                        "install" => self.install_for_instance(ctx, inst),
                        "versions" => self.page = super::Page::Versions,
                        "download" => self.page = super::Page::Download,
                        "delete" => {
                            self.dialogs.open_delete_instance(inst.id.clone(), inst.name.clone())
                        }
                        _ => {}
                    }
                }
            },
        );
    }

    fn draw_dock_icon_btn(
        &self,
        ctx: &egui::Context,
        ui: &mut Ui,
        dock: &DockStyle,
        icon: Icon,
        label: &str,
        enabled: bool,
        reduced_motion: bool,
    ) -> bool {
        let p = self.palette;
        let effective = enabled && ui.is_enabled();
        let side = 36.0_f32;
        let sense = if effective { Sense::click() } else { Sense::hover() };
        let (rect, resp) = ui.allocate_exact_size(vec2(side, side), sense);
        let hovered = effective && resp.hovered();
        let pressed = effective && resp.is_pointer_button_down_on();
        let hover_t = dock_anim(ctx, resp.id.with("icon-hover"), hovered, reduced_motion, DOCK_HOVER_ANIM_S);
        let press_t = dock_anim(ctx, resp.id.with("icon-press"), pressed, reduced_motion, DOCK_PRESS_ANIM_S);

        let fill = if !effective {
            Color32::TRANSPARENT
        } else {
            lerp_color(
                lerp_color(dock.item_bg, dock.item_hover, hover_t),
                dock.item_pressed,
                press_t,
            )
        };
        let border = if !effective {
            Stroke::new(1.0, p.control_disabled_border())
        } else if hovered || pressed {
            Stroke::new(1.0, p.border)
        } else {
            Stroke::new(1.0, dock.item_border)
        };
        let fg = if !effective {
            p.faint
        } else if hovered || pressed {
            p.text
        } else {
            p.muted
        };

        let ppp = ctx.pixels_per_point();
        let painter = ui.painter();
        if fill != Color32::TRANSPARENT {
            painter.rect_filled(rect, dock.item_radius, fill);
        }
        painter.rect_stroke(rect, dock.item_radius, border, StrokeKind::Inside);
        painter.rect_stroke(
            rect.expand(1.0),
            dock.item_radius,
            widgets::focus_stroke(&p, &resp),
            StrokeKind::Outside,
        );
        let icon_s = 15.0_f32;
        let ir = Rect::from_min_size(
            pos2(
                theme::snap_to_pixel(rect.center().x - icon_s * 0.5, ppp),
                theme::snap_to_pixel(rect.center().y - icon_s * 0.5, ppp),
            ),
            vec2(icon_s, icon_s),
        );
        icons::paint(painter, ir, icon, fg);

        resp.widget_info(|| WidgetInfo::labeled(Role::Button, effective, label.to_owned()));
        let resp = if effective {
            resp.on_hover_cursor(CursorIcon::PointingHand)
        } else {
            resp
        };
        let clicked = effective && resp.clicked();
        let _ = resp.on_hover_text(label);
        clicked
    }

    fn draw_dock_pill_btn(
        &self,
        ctx: &egui::Context,
        ui: &mut Ui,
        dock: &DockStyle,
        icon: Icon,
        label: &str,
        enabled: bool,
        reduced_motion: bool,
    ) -> bool {
        let p = self.palette;
        let effective = enabled && ui.is_enabled();
        let font_id = TextToken::Aux.font_id(ctx);
        let text_w = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), font_id.clone(), Color32::WHITE).size().x);
        let icon_s = 13.0_f32;
        let gap = 5.0_f32;
        let pad_x = 9.0_f32;
        let h = 28.0_f32;
        let w = (pad_x * 2.0 + icon_s + gap + text_w).ceil();
        let sense = if effective { Sense::click() } else { Sense::hover() };
        let (rect, resp) = ui.allocate_exact_size(vec2(w, h), sense);
        let hovered = effective && resp.hovered();
        let pressed = effective && resp.is_pointer_button_down_on();
        let hover_t = dock_anim(ctx, resp.id.with("pill-hover"), hovered, reduced_motion, DOCK_HOVER_ANIM_S);
        let press_t = dock_anim(ctx, resp.id.with("pill-press"), pressed, reduced_motion, DOCK_PRESS_ANIM_S);

        let fill = if !effective {
            p.control_disabled_bg()
        } else {
            lerp_color(
                lerp_color(dock.item_bg, dock.item_hover, hover_t),
                dock.item_pressed,
                press_t,
            )
        };
        let border = if !effective {
            p.control_disabled_border()
        } else if hovered || pressed {
            p.border
        } else {
            dock.item_border
        };
        let fg = if !effective {
            p.faint
        } else if hovered || pressed {
            p.text
        } else {
            p.muted
        };
        let r = p.control_radius();
        let ppp = ctx.pixels_per_point();
        let cy = theme::snap_to_pixel(rect.center().y, ppp);
        let painter = ui.painter();
        painter.rect_filled(rect, r, fill);
        painter.rect_stroke(rect, r, Stroke::new(1.0, border), StrokeKind::Inside);
        painter.rect_stroke(rect.expand(1.0), r, widgets::focus_stroke(&p, &resp), StrokeKind::Outside);
        let ir = Rect::from_min_size(
            pos2(
                theme::snap_to_pixel(rect.left() + pad_x, ppp),
                theme::snap_to_pixel(cy - icon_s * 0.5, ppp),
            ),
            vec2(icon_s, icon_s),
        );
        icons::paint(painter, ir, icon, fg);
        painter.text(pos2(ir.right() + gap, cy), Align2::LEFT_CENTER, label, font_id, fg);

        resp.widget_info(|| WidgetInfo::labeled(Role::Button, effective, label.to_owned()));
        let resp = if effective {
            resp.on_hover_cursor(CursorIcon::PointingHand)
        } else {
            resp
        };
        effective && resp.clicked()
    }

    fn draw_dock_hero_cta(
        &mut self,
        ctx: &egui::Context,
        ui: &mut Ui,
        dock: &DockStyle,
        inst: &Instance,
        width: f32,
        height: f32,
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
        let full_hint = step.hint(
            self.account.mode,
            ready,
            client_id_ok,
            self.account.display_name(),
        );
        let subtitle = if busy {
            "正在执行操作…".to_owned()
        } else {
            step.dock_subtitle(
                self.account.mode,
                ready,
                client_id_ok,
                self.account.display_name(),
            )
        };

        if self.draw_dock_cta(
            ctx,
            ui,
            &p,
            dock,
            step.icon(),
            step.label(),
            &subtitle,
            &full_hint,
            step == HeroAction::Stop,
            step.needs_attention(),
            enabled,
            reduced_motion,
            width,
            height,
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

    #[allow(clippy::too_many_arguments)]
    fn draw_dock_cta(
        &self,
        ctx: &egui::Context,
        ui: &mut Ui,
        p: &Palette,
        dock: &DockStyle,
        kind: Icon,
        heading: &str,
        subtitle: &str,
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
        let hover_t = dock_anim(ctx, resp.id.with("cta-hover"), hovered, reduced_motion, DOCK_CTA_ANIM_S);
        let press_t = dock_anim(ctx, resp.id.with("cta-press"), pressed, reduced_motion, DOCK_PRESS_ANIM_S);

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
        let sub_fg = if !effective {
            p.faint
        } else {
            theme::blend(fg, fill, 0.20)
        };

        let radius = dock.item_radius;
        let icon_s = 17.0_f32;
        let gap = 10.0_f32;
        let pad_x = 14.0_f32;
        let text_budget = (rect.width() - pad_x * 2.0 - icon_s - gap).max(24.0);
        let head_font = TextToken::CardTitle.font_id(ctx);
        let sub_font = TextToken::Caption.font_id(ctx);
        let head_shown = widgets::elide_string(ui, heading, head_font.clone(), text_budget);
        let head_w = ui.fonts_mut(|f| f.layout_no_wrap(head_shown.clone(), head_font.clone(), fg).size().x);
        let sub_shown = if subtitle.is_empty() {
            String::new()
        } else {
            widgets::elide_string(ui, subtitle, sub_font.clone(), text_budget)
        };
        let sub_w = if sub_shown.is_empty() {
            0.0
        } else {
            ui.fonts_mut(|f| f.layout_no_wrap(sub_shown.clone(), sub_font.clone(), sub_fg).size().x)
        };
        let content_w = icon_s + gap + head_w.max(sub_w);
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
            // 顶部极细高光线，强化主按钮作为全屏唯一核心视觉锚点的层次
            let inset = (radius.nw as f32).max(4.0).min(rect.width() * 0.25);
            let hy = theme::snap_stroke_center(rect.top() + 1.0, ppp);
            painter.line_segment(
                [pos2(rect.left() + inset, hy), pos2(rect.right() - inset, hy)],
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 48)),
            );
            if attention_mode {
                let dot_c = pos2(rect.right() - 10.0, rect.top() + 10.0);
                painter.circle_filled(dot_c, 3.2, theme::readable_on(fill, p.warn));
            }
        }
        painter.rect_stroke(
            rect.expand(1.5),
            radius,
            widgets::focus_stroke(p, &resp),
            StrokeKind::Outside,
        );

        icons::paint(painter, icon_r, kind, fg);
        if sub_shown.is_empty() {
            painter.text(pos2(text_x, cy), Align2::LEFT_CENTER, &head_shown, head_font, fg);
        } else {
            painter.text(
                pos2(text_x, theme::snap_to_pixel(cy - 8.5, ppp)),
                Align2::LEFT_CENTER,
                &head_shown,
                head_font,
                fg,
            );
            painter.text(
                pos2(text_x, theme::snap_to_pixel(cy + 9.0, ppp)),
                Align2::LEFT_CENTER,
                &sub_shown,
                sub_font,
                sub_fg,
            );
        }

        resp.widget_info(|| WidgetInfo::labeled(Role::Button, effective, heading.to_owned()));
        let resp = if effective {
            resp.on_hover_cursor(CursorIcon::PointingHand)
        } else {
            resp
        };
        let clicked = effective && resp.clicked();
        if !tooltip.is_empty() {
            let _ = resp.on_hover_text(tooltip);
        } else if !subtitle.is_empty() && (sub_shown != subtitle || head_shown != heading) {
            let _ = resp.on_hover_text(format!("{heading}\n{subtitle}"));
        }
        clicked
    }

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
        let hover = dock_anim(ctx, tile_id.with("hover-tone"), tile_hovered, reduced_motion, DOCK_HOVER_ANIM_S);
        let resting_fill = if selected {
            theme::blend(p.surface, p.accent, if p.is_dark { 0.08 } else { 0.045 })
        } else {
            p.surface
        };
        let hover_fill = theme::blend(resting_fill, p.surface_elevated, hover * 0.72);
        let base_fill = if tile_pressed {
            theme::blend(hover_fill, p.bg, if p.is_dark { 0.18 } else { 0.08 })
        } else {
            hover_fill
        };
        let border_col = if selected {
            theme::blend(
                p.border_subtle,
                p.accent,
                if tile_pressed {
                    0.62
                } else if tile_hovered {
                    0.52
                } else {
                    0.42
                },
            )
        } else if tile_pressed {
            theme::blend(p.border_subtle, p.accent, 0.24)
        } else {
            let rest_alpha = if p.is_dark { 0.55 } else { 0.78 };
            theme::blend(p.surface, p.border_subtle, rest_alpha + hover * (1.0 - rest_alpha))
        };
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
                                    ui.add(
                                        egui::ProgressBar::new(pct)
                                            .desired_width(f32::INFINITY)
                                            .fill(color)
                                            .show_percentage(),
                                    );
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
    use startrail_core::model::{AppearanceSettings, OfflineProfile, TaskKind, ThemeMode};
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
    fn dock_layout_switches_between_single_and_two_rows_without_overflow() {
        let compact = dock_layout_metrics(768.0);
        assert!(compact.two_rows, "800x520 内容区应切换双行启动坞");
        assert!(compact.selector_w + compact.item_gap + compact.actions_w <= compact.inner_w + 0.5);
        assert!(compact.account_w + compact.item_gap + compact.cta_w <= compact.inner_w + 0.5);

        let desktop = dock_layout_metrics(1112.0);
        assert!(!desktop.two_rows, "桌面宽窗应使用单行悬浮启动坞");
        let single_sum = desktop.account_w
            + desktop.divider_w
            + desktop.selector_w
            + desktop.item_gap
            + desktop.actions_w
            + desktop.divider_w
            + desktop.cta_w;
        assert!(
            (single_sum - desktop.inner_w).abs() <= 1.0,
            "single row sum {single_sum} vs inner_w {}",
            desktop.inner_w
        );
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
    fn paint_home_scene_caches_builtin_wallpaper_honors_modes_and_reduced_motion() {
        let root = std::env::temp_dir().join(format!("startrail-home-scene-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Arc::new(Store::open(&root).unwrap());
        let ctx = egui::Context::default();
        theme::install_system_font(&ctx);
        theme::apply_visuals(&ctx, ThemeMode::Dark, &AppearanceSettings::default());
        let mut app = StarTrailApp::from_ctx(&ctx, Arc::new(mock_service(store)));
        assert!(app.home.builtin_wallpaper.is_none(), "内置壁纸应懒加载缓存");

        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1160.0, 760.0));
        // 1) Reduced motion 下：首次绘制解码并缓存纹理；不同时刻渲染结果完全静态一致
        app.settings.appearance.motion = MotionPreference::Reduced;
        app.settings.appearance.background = BackgroundKind::Procedural;
        app.sync_visuals(&ctx);

        let mut out1 = ctx.run_ui(
            RawInput { screen_rect: Some(screen), time: Some(1.0), ..Default::default() },
            |ui| app.paint_home_scene(&ctx, ui.painter(), screen),
        );
        out1.textures_delta.clear();
        let tex_id = app
            .home
            .builtin_wallpaper
            .as_ref()
            .expect("paint_home_scene 必须懒缓存内置山谷壁纸")
            .id();
        assert_eq!(app.home.parallax_offset, Vec2::ZERO);
        let fp1 = tessellated_fingerprint(&ctx, out1.shapes);
        assert!(
            fp1.iter().any(|(id, _)| *id == tex_id),
            "默认首页场景应渲染已缓存的原创山谷壁纸纹理"
        );

        let mut out2 = ctx.run_ui(
            RawInput { screen_rect: Some(screen), time: Some(25.0), ..Default::default() },
            |ui| app.paint_home_scene(&ctx, ui.painter(), screen),
        );
        out2.textures_delta.clear();
        assert_eq!(app.home.builtin_wallpaper.as_ref().unwrap().id(), tex_id, "必须复用已缓存纹理句柄");
        let fp2 = tessellated_fingerprint(&ctx, out2.shapes);
        assert_eq!(fp1, fp2, "减少动效模式下不同时刻应完全静止一致");

        // 2) Full motion 下：时间推进与指针移动带来粒子漂移与柔和视差
        app.settings.appearance.motion = MotionPreference::Full;
        let mut out_full1 = ctx.run_ui(
            RawInput {
                screen_rect: Some(screen),
                time: Some(26.0),
                events: vec![egui::Event::PointerMoved(pos2(200.0, 180.0))],
                ..Default::default()
            },
            |ui| app.paint_home_scene(&ctx, ui.painter(), screen),
        );
        out_full1.textures_delta.clear();
        let fp_full1 = tessellated_fingerprint(&ctx, out_full1.shapes);
        let mut out_full2 = ctx.run_ui(
            RawInput {
                screen_rect: Some(screen),
                time: Some(31.0),
                events: vec![egui::Event::PointerMoved(pos2(960.0, 520.0))],
                ..Default::default()
            },
            |ui| app.paint_home_scene(&ctx, ui.painter(), screen),
        );
        out_full2.textures_delta.clear();
        let fp_full2 = tessellated_fingerprint(&ctx, out_full2.shapes);
        assert_ne!(fp_full1, fp_full2, "标准动效下粒子与视差应平滑演化");

        // 3) BackgroundKind::None 仅绘制平坦底色，不含壁纸纹理或漂浮粒子
        app.settings.appearance.background = BackgroundKind::None;
        let mut out_none = ctx.run_ui(
            RawInput { screen_rect: Some(screen), time: Some(32.0), ..Default::default() },
            |ui| app.paint_home_scene(&ctx, ui.painter(), screen),
        );
        out_none.textures_delta.clear();
        assert!(
            out_none.shapes.iter().all(|cs| matches!(cs.shape, Shape::Rect(_))),
            "无背景模式应只绘制平坦底色矩形"
        );
        let fp_none = tessellated_fingerprint(&ctx, out_none.shapes);
        assert!(
            !fp_none.iter().any(|(id, _)| *id == tex_id),
            "无背景模式不得绘制壁纸纹理"
        );

        // 4) BackgroundKind::Image 优先使用用户自选 settings_ui.background_texture，支持亮度/不透明度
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
        app.settings.appearance.background = BackgroundKind::Image;
        app.settings.appearance.background_brightness = 1.25;
        app.settings.appearance.background_opacity = 0.75;
        app.settings.appearance.motion = MotionPreference::Full;

        let mut out_custom = ctx.run_ui(
            RawInput {
                screen_rect: Some(screen),
                time: Some(33.0),
                events: vec![egui::Event::PointerMoved(pos2(900.0, 220.0))],
                ..Default::default()
            },
            |ui| app.paint_home_scene(&ctx, ui.painter(), screen),
        );
        out_custom.textures_delta.clear();
        let fp_custom = tessellated_fingerprint(&ctx, out_custom.shapes);
        assert!(
            fp_custom.iter().any(|(id, _)| *id == custom_id),
            "Image 背景应使用 settings_ui.background_texture"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn home_dock_empty_populated_and_compact_two_row_are_reachable_without_clipping() {
        let root = std::env::temp_dir().join(format!("startrail-home-dock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Arc::new(Store::open(&root).unwrap());
        let ctx = egui::Context::default();
        theme::install_system_font(&ctx);
        theme::apply_visuals(&ctx, ThemeMode::Dark, &AppearanceSettings::default());
        let mut app = StarTrailApp::from_ctx(&ctx, Arc::new(mock_service(store.clone())));
        app.settings.appearance.motion = MotionPreference::Reduced;

        // 1) 空态：创建实例 / 官方版本 / 下载中心全部可达，不出现卡片网格标题
        for size in [[800.0_f32, 520.0], [1160.0, 760.0]] {
            let screen = Rect::from_min_size(Pos2::ZERO, vec2(size[0], size[1]));
            let mut out = ctx.run_ui(
                RawInput { screen_rect: Some(screen), time: Some(1.0), ..Default::default() },
                |ui| {
                    app.paint_home_scene(&ctx, ui.painter(), screen);
                    app.draw_home(&ctx, ui);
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
            assert!(texts.iter().any(|t| t == "创建第一个实例"), "空态缺少创建实例 CTA: {texts:?}");
            assert!(texts.iter().any(|t| t == "官方版本"), "空态缺少官方版本入口: {texts:?}");
            assert!(texts.iter().any(|t| t == "下载中心"), "空态缺少下载中心入口: {texts:?}");
            assert!(!texts.iter().any(|t| t.starts_with("我的实例")), "首页不得渲染旧实例卡片网格");
        }

        // 2) 有实例 + 离线档案 + 后台任务：检验账号显示、下拉、主 CTA 及双行紧凑布局不裁剪
        let alpha = store
            .create_instance(InstanceCreate {
                name: "星谷生存 1.21.4".into(),
                version_id: "1.21.4".into(),
                loader: LoaderType::Fabric,
                ..Default::default()
            })
            .unwrap();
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
        app.account.mode = AccountMode::Offline;
        app.account.active_offline = Some(OfflineProfile {
            id: "off-1".into(),
            name: "StarPlayer".into(),
            uuid: "00000000-0000-3000-8000-000000000001".into(),
            created_at: 1,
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

        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            app.settings.theme = mode;
            app.sync_visuals(&ctx);
            for size in [[800.0_f32, 520.0], [1160.0, 760.0]] {
                let screen = Rect::from_min_size(Pos2::ZERO, vec2(size[0], size[1]));
                let mut out = ctx.run_ui(
                    RawInput { screen_rect: Some(screen), time: Some(2.0), ..Default::default() },
                    |ui| {
                        app.paint_home_scene(&ctx, ui.painter(), screen);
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
                assert!(texts.iter().any(|t| t.contains("StarPlayer")), "启动坞缺少离线昵称: {texts:?}");
                assert!(!texts.iter().any(|t| t.contains("正版已登录")), "离线模式不得显示正版已登录");
                assert!(texts.iter().any(|t| t.contains("星谷生存")), "启动坞缺少当前选中实例: {texts:?}");
                assert!(texts.iter().any(|t| t == "安装游戏与加载器"), "启动坞缺少主 CTA: {texts:?}");
                assert!(texts.iter().any(|t| t.contains("Fabric 1.21.4")), "启动坞上方缺少任务状态条: {texts:?}");
                for cs in &out.shapes {
                    let r = cs.shape.visual_bounding_rect().intersect(cs.clip_rect);
                    if r.width() > 0.0 && r.height() > 0.0 && r.min.x.is_finite() && r.max.x.is_finite() {
                        assert!(
                            r.min.x >= screen.left() - 3.0 && r.max.x <= screen.right() + 3.0,
                            "home dock horizontal overflow at {size:?} {mode:?}: {r:?} vs {screen:?}"
                        );
                    }
                }
            }
        }

        // 3) 交互验证：点击启动坞账号入口打开账号中心，点击实例选择器展开全部实例列表
        app.settings.theme = ThemeMode::Dark;
        app.sync_visuals(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1160.0, 760.0));
        let layout = dock_layout_metrics(screen.width());
        let dock_left = (screen.width() - layout.dock_width) * 0.5;
        let dock_top = screen.height() - 20.0 - layout.total_height();
        let row_cy = dock_top + layout.pad_y + layout.row_h * 0.5;
        let acct_pos = pos2(dock_left + layout.pad_x + layout.account_w * 0.5, row_cy);
        let sel_pos = pos2(
            dock_left + layout.pad_x + layout.account_w + layout.divider_w + layout.selector_w * 0.5,
            row_cy,
        );
        let draw_stage = |app: &mut StarTrailApp, ui: &mut Ui| {
            let mut stage = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(screen)
                    .layout(Layout::top_down(Align::LEFT)),
            );
            app.draw_home(&ctx, &mut stage);
        };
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
        assert!(app.dialogs.account_center, "点击启动坞账号入口应打开账号中心弹窗");
        app.dialogs.account_center = false;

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
