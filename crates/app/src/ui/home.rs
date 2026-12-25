//! 启动主页：原创星轨 Hero 启动舞台、主启动 CTA、加载器图形身份卡片网格、目录摘要与任务面板。

use super::art;
use super::helpers::{format_bytes, loader_label};
use super::icons::{self, Icon};
use super::theme;
use super::widgets::{self, BannerLevel, MenuAction};
use super::worker::{Payload, RequestKind};
use super::StarTrailApp;
use egui::{
    Align, Align2, CornerRadius, CursorIcon, FontId, Id, Layout, Rect, RichText, Role,
    Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use startrail_core::constants::PLACEHOLDER_MS_CLIENT_ID;
use startrail_core::model::{
    AccountMode, InstalledVersion, Instance, InstanceDirSummary, LayoutDensity, LoaderType,
    TaskStatus,
};
use startrail_core::tasks::now_millis;

/// 网格常量：由净宽推导等宽列，最后一行不放宽补齐（800 宽 2 列、1160 宽 3 列、1600 宽 4 列）。
pub const GRID_GAP: f32 = 14.0;
pub const GRID_MIN_CARD: f32 = 256.0;
pub const GRID_MAX_COLS: usize = 4;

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

/// 实例陈列卡片高度：顶部微景观封面 + 简洁标题、规格与状态，去除冗余底部按钮行。
pub fn card_min_height(density: LayoutDensity) -> f32 {
    match density {
        LayoutDensity::Compact => 126.0,
        LayoutDensity::Comfortable => 136.0,
        LayoutDensity::Spacious => 148.0,
    }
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

/// Hero 左侧内容列宽度：固定左对齐的一组信息/主操作，右侧交给受控艺术空间。
pub fn hero_content_width(available: f32) -> f32 {
    let avail = if available.is_finite() { available.max(1.0) } else { 1.0 };
    if avail < 620.0 {
        avail
    } else {
        (avail * 0.52).clamp(340.0, 480.0)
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
}

impl StarTrailApp {
    /// 页面逻辑帧时间（来自 egui 输入时钟；减少动效或 headless 时固定为 0，保证确定性）。
    pub(super) fn anim_time(&self, ctx: &egui::Context) -> f32 {
        if self.active_appearance().motion == startrail_core::model::MotionPreference::Reduced {
            0.0
        } else {
            ctx.input(|i| (i.time % 3600.0) as f32)
        }
    }

    pub(super) fn draw_home(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        let appearance = self.active_appearance();
        let time = self.anim_time(ctx);

        if self.instances.is_empty() {
            art::hero_card(ui, &p, &appearance, time, |ui| {
                let width = hero_content_width(ui.available_width());
                ui.set_width(width);
                ui.label(widgets::hero_title_text("还没有游戏实例").color(p.text));
                ui.add_space(6.0);
                ui.label(widgets::aux_text("创建实例并选择 Minecraft 版本与加载器，安装后即可启动。").color(p.muted));
                ui.add_space(18.0);
                if widgets::launch_cta(
                    ui,
                    &p,
                    Icon::Plus,
                    "创建第一个实例",
                    "",
                    false,
                    true,
                    width.min(228.0),
                ) {
                    self.dialogs.open_instance_editor(None);
                }
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if icons::quiet_button(ui, Icon::Versions, "浏览官方版本", &p, true) {
                        self.page = super::Page::Versions;
                    }
                    if icons::quiet_button(ui, Icon::Download, "前往下载中心", &p, true) {
                        self.page = super::Page::Download;
                    }
                });
                if self.account.mode == AccountMode::Offline && self.account.active_offline.is_some() {
                    ui.add_space(6.0);
                    widgets::faint(
                        ui,
                        &p,
                        format!(
                            "离线档案「{}」· 仅单人/离线服",
                            self.account.display_name().unwrap_or("未选择")
                        ),
                    );
                }
            });
            if !self.tasks.is_empty() {
                ui.add_space(16.0);
                self.draw_task_panel(ctx, ui, false);
            }
            return;
        }

        art::hero_card(ui, &p, &appearance, time, |ui| {
            if let Some(inst) = self.selected().cloned() {
                self.draw_hero(ctx, ui, &inst);
            }
        });

        ui.add_space(22.0);

        let total_count = self.instances.len();
        widgets::section_plain(
            ui,
            &p,
            Icon::Cube,
            &format!("我的实例 ({total_count})"),
            self,
            |app, ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if icons::compact_button(ui, Icon::Plus, "新建实例", &p, false, true) {
                    app.dialogs.open_instance_editor(None);
                }
                if icons::quiet_button(ui, Icon::Download, "下载中心", &p, true) {
                    app.page = super::Page::Download;
                }
            },
            |app, ui| {
                // 实例较多时提供轻量内联筛选，避免翻找困难
                if total_count > 6 {
                    ui.horizontal(|ui| {
                        icons::icon(ui, Icon::Search, 14.0, p.faint);
                        ui.add(
                            egui::TextEdit::singleline(&mut app.home.instance_filter)
                                .hint_text("按名称或版本筛选实例…")
                                .desired_width(220.0),
                        );
                        if !app.home.instance_filter.is_empty()
                            && widgets::ghost_btn(ui, &p, "清空", true)
                        {
                            app.home.instance_filter.clear();
                        }
                    });
                    ui.add_space(10.0);
                }

                let q = app.home.instance_filter.trim().to_ascii_lowercase();
                let ids: Vec<String> = app
                    .instances
                    .iter()
                    .filter(|i| {
                        q.is_empty()
                            || i.name.to_ascii_lowercase().contains(&q)
                            || i.version_id.to_ascii_lowercase().contains(&q)
                    })
                    .map(|i| i.id.clone())
                    .collect();

                if ids.is_empty() {
                    widgets::empty_state(ui, &p, Icon::Search, "没有匹配的实例", "请尝试修改筛选关键词。");
                    return;
                }

                let net = ui.available_width();
                let (cols, col_w) = grid_layout(net, GRID_GAP, GRID_MIN_CARD, GRID_MAX_COLS);
                let card_h = card_min_height(appearance.density);
                for chunk in ids.chunks(cols) {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = GRID_GAP;
                        for id in chunk {
                            let (rect, _) = ui.allocate_exact_size(Vec2::new(col_w, card_h), Sense::hover());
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
                    ui.add_space(GRID_GAP * 0.72);
                }
            },
        );

        if !self.tasks.is_empty() {
            ui.add_space(14.0);
            self.draw_task_panel(ctx, ui, true);
        }
    }

    fn draw_hero(&mut self, ctx: &egui::Context, ui: &mut Ui, inst: &Instance) {
        let width = hero_content_width(ui.available_width());
        ui.set_width(width);
        self.draw_hero_info(ui, inst, width);
        ui.add_space(16.0);
        self.draw_hero_actions(ctx, ui, inst, width);
    }

    fn draw_hero_info(&self, ui: &mut Ui, inst: &Instance, width: f32) {
        let p = self.palette;
        ui.set_width(width);
        let custom_accent = theme::parse_hex_accent(&inst.accent);
        let loader_tint = custom_accent.unwrap_or_else(|| icons::loader_color(inst.loader, &p));
        let running = self.is_running(&inst.id);

        // 克制规格眉标：直接矢量加载器图标 + 版本与内存，不额外套盒
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            icons::icon(ui, icons::loader_icon(inst.loader), 14.0, theme::readable_on(p.surface, loader_tint));
            let spec = format!(
                "Minecraft {} · {} · {}",
                inst.version_id,
                loader_label(inst.loader),
                format_memory_short(inst.memory_mb),
            );
            let spec_budget = (width - if running { 76.0 } else { 22.0 }).max(60.0);
            let shown_spec = widgets::elide_string(ui, &spec, FontId::proportional(theme::fonts::AUX_SIZE), spec_budget);
            widgets::muted(ui, &p, shown_spec);
            if running {
                let (dot_r, _) = ui.allocate_exact_size(vec2(6.0, 12.0), Sense::hover());
                ui.painter().circle_filled(dot_r.center(), 3.0, p.ok);
                ui.label(RichText::new("运行中").size(theme::fonts::AUX_SIZE).color(p.ok));
            }
        });

        ui.add_space(4.0);
        widgets::elided_label(ui, &p, &inst.name, theme::fonts::HERO_TITLE_SIZE, width);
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

    fn draw_hero_actions(&mut self, ctx: &egui::Context, ui: &mut Ui, inst: &Instance, width: f32) {
        let p = self.palette;
        ui.set_width(width);
        let step = self.hero_action(inst);
        let enabled = !self.hero_busy();

        if widgets::launch_cta(
            ui,
            &p,
            step.icon(),
            step.label(),
            "",
            step == HeroAction::Stop,
            enabled,
            width.min(236.0),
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
        ui.add_space(7.0);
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
        if step.needs_attention() {
            ui.label(RichText::new(hint).size(theme::fonts::AUX_SIZE).color(p.warn));
        } else {
            widgets::muted(ui, &p, hint);
        }
        if step == HeroAction::Install
            && self.account.mode == AccountMode::Offline
            && self.account.active_offline.is_some()
        {
            widgets::faint(
                ui,
                &p,
                format!(
                    "离线档案「{}」· 仅单人/离线服",
                    self.account.display_name().unwrap_or("未选择")
                ),
            );
        }
        ui.add_space(8.0);

        // 次要操作：直接无边框图标+文本动作与单一上下文溢出菜单，零嵌套边框按钮
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
            if icons::quiet_button(ui, Icon::Edit, "编辑实例", &p, true) {
                self.dialogs.open_instance_editor(Some(inst));
            }
            if icons::quiet_button(
                ui,
                Icon::Folder,
                "打开目录",
                &p,
                !self.busy(RequestKind::OpenLocal),
            ) {
                self.open_instance_dir(ctx, &inst.id);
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
            if let Some(action) = widgets::overflow_menu(ui, &p, "hero-more-menu", "更多", &menu_items) {
                match action {
                    "clone" => self.dialogs.open_clone(inst.id.clone(), inst.name.clone()),
                    "delete" => self.dialogs.open_delete_instance(inst.id.clone(), inst.name.clone()),
                    _ => {}
                }
            }
        });
    }

    /// 设计感实例陈列卡片：整卡可点/键盘可选、右键与单一「⋯」触发同一上下文菜单、
    /// 顶部原创微景观封面与加载器纹章、底部零重复按钮行。
    #[allow(deprecated)]
    fn draw_instance_card(&mut self, ctx: &egui::Context, ui: &mut Ui, inst: &Instance, width: f32, card_h: f32) {
        let p = self.palette;
        let selected = self.selected_instance.as_deref() == Some(inst.id.as_str());
        let running = self.is_running(&inst.id);
        let installed = instance_installed(&self.installed_versions, inst);
        let custom_accent = theme::parse_hex_accent(&inst.accent);
        let menu_salt = format!("inst-card-menu-{}", inst.id);
        let menu_open = widgets::is_overflow_menu_open(ctx, &menu_salt);

        let tile_rect = Rect::from_min_size(ui.cursor().min, vec2(width, card_h));
        let tile_id = Id::new("startrail-inst-tile").with(&inst.id);
        let tile_resp = ui.interact(tile_rect, tile_id, Sense::click());
        let tile_hovered = tile_resp.hovered() || menu_open;

        // 预先测量并截断文本，避免与 painter 借用冲突
        let pad_x = 14.0_f32;
        let text_w = (tile_rect.width() - pad_x * 2.0).max(40.0);
        let title_font = FontId {
            size: theme::fonts::CARD_TITLE_SIZE,
            family: theme::fonts::bold_family_for(ctx),
        };
        let shown_name = widgets::elide_string(ui, &inst.name, title_font.clone(), text_w);
        let name_elided = shown_name != inst.name;
        let spec = format!(
            "{} · {} · {}",
            inst.version_id,
            loader_label(inst.loader),
            format_memory_short(inst.memory_mb),
        );
        let spec_font = FontId::proportional(theme::fonts::AUX_SIZE);
        let shown_spec = widgets::elide_string(ui, &spec, spec_font.clone(), text_w);

        // 1) 整卡底层表面：以柔和色调抬升与细微印记区分选中态，告别粗重边框
        let radius = CornerRadius::same(p.radius.clamp(6.0, 14.0) as u8);
        let base_fill = if selected {
            theme::blend(
                if p.is_dark { p.surface_elevated } else { p.surface },
                p.accent,
                if p.is_dark { 0.09 } else { 0.05 },
            )
        } else if tile_hovered {
            p.surface_elevated
        } else {
            p.surface
        };
        let border_stroke = if selected {
            Stroke::new(1.0, theme::blend(p.border_subtle, p.accent, 0.52))
        } else if p.is_dark {
            Stroke::NONE
        } else {
            Stroke::new(0.8, p.border_subtle)
        };
        let painter = ui.painter();
        painter.rect_filled(tile_rect, radius, base_fill);

        // 2) 顶部微景观封面带（含原创星轨与等轴测体素剪影 + 左侧加载器纹章）
        let cover_h = (card_h * 0.36).clamp(44.0, 54.0);
        let cover_rect = Rect::from_min_size(tile_rect.min, vec2(tile_rect.width(), cover_h));
        art::draw_instance_motif(painter, cover_rect, &inst.id, inst.loader, custom_accent, selected, &p);

        let emblem_r = Rect::from_min_size(
            pos2(cover_rect.left() + 14.0, cover_rect.center().y - 13.0),
            vec2(26.0, 26.0),
        );
        let loader_tint = custom_accent.unwrap_or_else(|| icons::loader_color(inst.loader, &p));
        let emblem_bg = theme::blend(p.surface, loader_tint, if p.is_dark { 0.22 } else { 0.14 });
        painter.rect_filled(emblem_r, CornerRadius::same(7), emblem_bg);
        icons::paint(
            painter,
            emblem_r.shrink(5.5),
            icons::loader_icon(inst.loader),
            theme::readable_on(emblem_bg, loader_tint),
        );

        // 选中轻标记：封面右上角小圆点 + “当前”字标（留出右侧菜单按钮位）
        let menu_w = 28.0_f32;
        if selected {
            let mark_right = cover_rect.right() - 10.0 - menu_w - 6.0;
            let mark_font = FontId {
                size: 11.0,
                family: theme::fonts::bold_family_for(ctx),
            };
            let mark_col = theme::readable_on(
                theme::blend(p.surface_alt, loader_tint, if p.is_dark { 0.16 } else { 0.12 }),
                p.accent,
            );
            painter.text(
                pos2(mark_right, cover_rect.center().y),
                Align2::RIGHT_CENTER,
                "当前",
                mark_font,
                mark_col,
            );
            let dot_x = mark_right - 26.0;
            if dot_x > emblem_r.right() + 8.0 {
                painter.circle_filled(pos2(dot_x, cover_rect.center().y), 2.8, mark_col);
            }
        }

        if border_stroke != Stroke::NONE {
            painter.rect_stroke(tile_rect, radius, border_stroke, StrokeKind::Inside);
        }
        painter.rect_stroke(
            tile_rect.expand(1.5),
            radius,
            widgets::focus_stroke(&p, &tile_resp),
            StrokeKind::Outside,
        );

        // 3) 卡片正文区：克制标题 + 单行精炼规格 + 无框轻状态指示
        let title_y = cover_rect.bottom() + 19.0;
        painter.text(
            pos2(tile_rect.left() + pad_x, title_y),
            Align2::LEFT_CENTER,
            &shown_name,
            title_font,
            p.text,
        );

        let spec_y = title_y + 21.0;
        painter.text(
            pos2(tile_rect.left() + pad_x, spec_y),
            Align2::LEFT_CENTER,
            &shown_spec,
            spec_font,
            p.muted,
        );

        let (status_label, status_dot, status_fg) = if running {
            ("运行中", p.ok, p.ok)
        } else if !installed {
            ("未安装", p.warn, p.muted)
        } else {
            ("已就绪", p.faint, p.faint)
        };
        let status_y = (tile_rect.bottom() - 15.0).max(spec_y + 18.0);
        let dot_c = pos2(tile_rect.left() + pad_x + 3.0, status_y);
        painter.circle_filled(dot_c, 2.6, status_dot);
        painter.text(
            pos2(dot_c.x + 7.5, status_y),
            Align2::LEFT_CENTER,
            status_label,
            FontId::proportional(11.5),
            status_fg,
        );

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
        if name_elided {
            let _ = tile_resp.on_hover_text(inst.name.clone());
        }

        // 5) 唯一溢出菜单触发器（位于卡片右上角，始终支持键盘 Tab / 点击，无冗余操作按钮）
        let menu_rect = Rect::from_min_size(
            pos2(cover_rect.right() - 8.0 - menu_w, cover_rect.center().y - 14.0),
            vec2(menu_w, 28.0),
        );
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

        let mut menu_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(menu_rect)
                .layout(Layout::right_to_left(Align::Center)),
        );
        if let Some(action) = widgets::overflow_menu_accessible(
            &mut menu_ui,
            &p,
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
                ui.spacing_mut().item_spacing.x = 6.0;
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
                                    ui.label(RichText::new(&task.title).strong().color(p.text));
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
                                    ui.add_space(3.0);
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
                            ui.add_space(6.0);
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
    use startrail_core::model::{AppearanceSettings, ThemeMode};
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
        let cover_h = (card_h * 0.36).clamp(44.0, 54.0);
        let center = pos2(20.0 + col_w - 8.0 - 14.0, 20.0 + cover_h * 0.5);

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
        app.settings.appearance.motion = startrail_core::model::MotionPreference::Reduced;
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
}
