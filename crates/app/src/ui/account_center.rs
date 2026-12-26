//! 原创可复用账号中心纯 UI 组件（原生 egui，零磁盘/网络 I/O，零外部资产/WebView）。
//!
//! ## 设计原则与移植说明（供主 UI 重写直接接入）
//! 本模块刻意只依赖 `egui`、`startrail_core::model` 与 `super::theme::{Palette, ...}`，
//! 不耦合 `StarTrailApp`、`Store`、`widgets.rs` 或 `icons.rs`，可单文件平移到新版 UI：
//!
//! 1. **持有状态**：在宿主 App 中保存 `AccountCenterUi::default()` 与最新 `AccountSnapshot`；
//! 2. **绘制并收集意图**：
//!    - 完整账号中心：`account_ui.show(ui, &palette, &snapshot, busy) -> Option<AccountAction>`
//!    - 自定义选项：`account_ui.show_with_props(ui, &palette, AccountCenterProps { .. })`
//!    - 侧栏账号入口卡：`draw_account_badge_card(ui, &palette, &snapshot, busy)`
//!    - 窄窗顶栏胶囊：`draw_compact_account_pill(ui, &palette, &snapshot)`
//! 3. **后台执行与回写**：宿主收到 `AccountAction` 后通过 Worker 线程调用 `Store` / `AuthProvider`
//!    并回传新的 `AppService::account_snapshot()`，随后调用 `account_ui.sync_snapshot(&snap)`
//!    与对应的 `on_offline_created` / `on_offline_selected` / `on_offline_deleted` /
//!    `on_switched_microsoft` / `on_error` 更新就地反馈。
//! 4. **安全与合规边界**：
//!    - 离线模式绝不显示“正版已登录”，不伪造任何正版令牌或在线所有权；
//!    - 切回微软模式不清除既有加密正版凭据；
//!    - 启动实例时，若 `account_mode == AccountMode::Offline`，宿主必须传 `auth_token = None`。

use super::theme::{self, Palette};
use super::theme::typography::TextToken;
use egui::epaint::PathShape;
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Layout, Margin, Painter,
    Pos2, Rect, Response, RichText, Role, Sense, Shape, Stroke, StrokeKind, TextStyle, Ui, Vec2,
    WidgetInfo, pos2, vec2,
};
use startrail_core::model::{AccountMode, AccountSnapshot, OfflineProfile, offline_uuid_for_name};
use std::sync::Arc;

/// 纯 UI 组件发出的类型化账号操作；绘制线程不直接执行任何 I/O。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountAction {
    /// 创建新本地离线档案并设为当前启动账号（昵称已通过 3–16 位 ASCII 校验）。
    CreateOffline(String),
    /// 切换到已存在的本地离线档案（参数为档案 ID / UUID）。
    SelectOffline(String),
    /// 删除已存在的本地离线档案（经由卡片内二次确认后触发）。
    DeleteOffline(String),
    OpenOfflineSkin(String),
    ImportOfflineSkin { id: String, path: String, model: startrail_core::model::SkinModel },
    ResetOfflineSkin(String),
    ExportOfflineSkin { id: String, path: String },
    SyncOfflineSkin { id: String, instance_id: String },
    /// 切回微软正版账号模式（保留本地已加密的正版凭据）。
    SwitchMicrosoft,
    /// 打开微软 OAuth 2.0 设备码登录流程。
    OpenMsLogin,
    /// 退出当前微软正版登录。
    LogoutMicrosoft,
}

/// 账号中心当前浏览的类型标签（允许在尚未创建离线档案时先切换到离线面板进行创建）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AccountTab {
    #[default]
    Microsoft,
    Offline,
}

impl From<AccountMode> for AccountTab {
    fn from(mode: AccountMode) -> Self {
        match mode {
            AccountMode::Microsoft => Self::Microsoft,
            AccountMode::Offline => Self::Offline,
        }
    }
}

/// 就地反馈条级别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedbackKind {
    Info,
    Ok,
    Warn,
    Error,
}

/// 账号中心内联反馈消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineFeedback {
    pub kind: FeedbackKind,
    pub message: String,
}

impl InlineFeedback {
    pub fn info(message: impl Into<String>) -> Self {
        Self { kind: FeedbackKind::Info, message: message.into() }
    }
    pub fn ok(message: impl Into<String>) -> Self {
        Self { kind: FeedbackKind::Ok, message: message.into() }
    }
    #[allow(dead_code)]
    pub fn warn(message: impl Into<String>) -> Self {
        Self { kind: FeedbackKind::Warn, message: message.into() }
    }
    pub fn error(message: impl Into<String>) -> Self {
        Self { kind: FeedbackKind::Error, message: message.into() }
    }
}

/// 离线昵称实时校验结果，严格对齐 `OfflineProfile::valid_name` 与 `Store::create_offline_profile`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NicknameValidation {
    Empty,
    TooShort { len: usize },
    TooLong { len: usize },
    InvalidChars,
    Duplicate { existing_name: String },
    Valid { preview_uuid: String },
}

impl NicknameValidation {
    pub fn is_valid(&self) -> bool {
        matches!(self, Self::Valid { .. })
    }

    pub fn message(&self) -> String {
        match self {
            Self::Empty => "规则：3–16 位 ASCII 字母、数字或下划线；由核心生成经典离线 UUID。".into(),
            Self::TooShort { len } => format!("昵称至少需要 3 位字符（当前 {len}/16）"),
            Self::TooLong { len } => format!("昵称最多 16 位字符（当前 {len}/16）"),
            Self::InvalidChars => "仅支持英文字母（A-Z / a-z）、数字（0-9）和下划线（_），不能含空格或中文".into(),
            Self::Duplicate { existing_name } => format!("已存在同名离线档案「{existing_name}」（不区分大小写）"),
            Self::Valid { .. } => "昵称有效，可立即创建并启用".into(),
        }
    }
}

/// 纯函数昵称校验：保证与 `startrail_core::model::OfflineProfile::valid_name` 完全一致。
pub fn validate_offline_nickname(
    raw: &str,
    existing_profiles: &[OfflineProfile],
) -> NicknameValidation {
    if raw.is_empty() {
        return NicknameValidation::Empty;
    }
    let char_len = raw.chars().count();
    if !raw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return NicknameValidation::InvalidChars;
    }
    if raw.len() < 3 {
        return NicknameValidation::TooShort { len: char_len };
    }
    if raw.len() > 16 {
        return NicknameValidation::TooLong { len: char_len };
    }
    if let Some(dup) = existing_profiles
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(raw))
    {
        return NicknameValidation::Duplicate {
            existing_name: dup.name.clone(),
        };
    }
    debug_assert!(OfflineProfile::valid_name(raw));
    match offline_uuid_for_name(raw) {
        Some(preview_uuid) => NicknameValidation::Valid { preview_uuid },
        None => NicknameValidation::InvalidChars,
    }
}

/// 渲染 `AccountCenterUi` 时的外部只读参数。
#[derive(Clone, Copy)]
pub struct AccountCenterProps<'a> {
    pub snapshot: &'a AccountSnapshot,
    /// 是否存在在途账号请求（用于展示载入指示条）。
    pub busy: bool,
    /// 自定义载入文案；为 `None` 时显示默认文案。
    pub busy_label: Option<&'a str>,
    /// 是否在忙时禁用变更按钮；若宿主采用串行排队避免丢操作，可保持 `false`。
    pub disable_actions_when_busy: bool,
    /// 是否显示微软退出登录按钮（默认 `true`）。
    pub show_ms_logout: bool,
    /// 离线档案列表最大滚动高度；`None` 表示随容器自然展开。
    pub max_list_height: Option<f32>,
    /// 紧凑展示模式（例如嵌入设置页右栏时压缩竖向留白，默认 `false`）。
    pub compact_embed: bool,
}

impl<'a> AccountCenterProps<'a> {
    pub fn new(snapshot: &'a AccountSnapshot) -> Self {
        Self {
            snapshot,
            busy: false,
            busy_label: None,
            disable_actions_when_busy: false,
            show_ms_logout: true,
            max_list_height: None,
            compact_embed: false,
        }
    }
}

/// 可复用账号中心组件状态：仅保存编辑草稿、删除二次确认与就地反馈，不含任何服务句柄。
#[derive(Debug, Clone, Default)]
pub struct AccountCenterUi {
    pub active_tab: AccountTab,
    last_synced_mode: Option<AccountMode>,
    pub nickname_input: String,
    pub confirm_delete_id: Option<String>,
    pub feedback: Option<InlineFeedback>,
}

impl AccountCenterUi {
    /// 同步最新快照：首次同步时若核心处于离线模式则自动切换至离线标签（不覆盖调用方预选标签）；
    /// 后续当核心账号模式发生实际切换时自动跟随，并清理已不存在的删除确认。
    pub fn sync_snapshot(&mut self, snapshot: &AccountSnapshot) {
        match self.last_synced_mode {
            None => {
                if snapshot.mode == AccountMode::Offline {
                    self.active_tab = AccountTab::Offline;
                }
                self.last_synced_mode = Some(snapshot.mode);
            }
            Some(prev) if prev != snapshot.mode => {
                self.active_tab = AccountTab::from(snapshot.mode);
                self.last_synced_mode = Some(snapshot.mode);
            }
            Some(_) => {}
        }
        if let Some(id) = &self.confirm_delete_id {
            if !snapshot.offline_profiles.iter().any(|p| &p.id == id) {
                self.confirm_delete_id = None;
            }
        }
    }

    pub fn on_offline_created(&mut self, profile_name: &str) {
        self.nickname_input.clear();
        self.confirm_delete_id = None;
        self.active_tab = AccountTab::Offline;
        self.last_synced_mode = Some(AccountMode::Offline);
        self.feedback = Some(InlineFeedback::ok(format!(
            "已创建离线档案「{profile_name}」并设为当前启动账号（单人/离线服可用）"
        )));
    }

    pub fn on_offline_selected(&mut self, profile_name: &str) {
        self.confirm_delete_id = None;
        self.active_tab = AccountTab::Offline;
        self.last_synced_mode = Some(AccountMode::Offline);
        self.feedback = Some(InlineFeedback::ok(format!(
            "已切换至本地离线档案「{profile_name}」（正版凭据已完整保留）"
        )));
    }

    pub fn on_offline_deleted(&mut self, deleted_name: Option<&str>, fell_back_to_ms: bool) {
        self.confirm_delete_id = None;
        let who = deleted_name
            .map(|n| format!("「{n}」"))
            .unwrap_or_default();
        if fell_back_to_ms {
            self.active_tab = AccountTab::Microsoft;
            self.last_synced_mode = Some(AccountMode::Microsoft);
            self.feedback = Some(InlineFeedback::info(format!(
                "已删除离线档案{who}，已自动回退微软正版模式（既有正版凭据未受影响）"
            )));
        } else {
            self.feedback = Some(InlineFeedback::info(format!("已删除本地离线档案{who}")));
        }
    }

    pub fn on_switched_microsoft(&mut self, signed_in: bool) {
        self.confirm_delete_id = None;
        self.active_tab = AccountTab::Microsoft;
        self.last_synced_mode = Some(AccountMode::Microsoft);
        self.feedback = Some(if signed_in {
            InlineFeedback::ok("已切回微软正版模式，继续使用已保存的加密正版凭据")
        } else {
            InlineFeedback::info("已切回微软正版模式；请完成微软设备码登录后启动")
        });
    }

    pub fn on_ms_logged_out(&mut self) {
        self.confirm_delete_id = None;
        self.feedback = Some(InlineFeedback::info("已退出微软正版登录"));
    }

    pub fn on_error(&mut self, err: impl Into<String>) {
        self.feedback = Some(InlineFeedback::error(err));
    }

    #[allow(dead_code)]
    pub fn clear_feedback(&mut self) {
        self.feedback = None;
    }

    /// 便捷入口：以默认选项渲染完整账号中心并返回本帧触发的操作（最多一个）。
    #[allow(dead_code)]
    pub fn show(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        snapshot: &AccountSnapshot,
        busy: bool,
    ) -> Option<AccountAction> {
        let mut props = AccountCenterProps::new(snapshot);
        props.busy = busy;
        self.show_with_props(ui, p, props)
    }

    /// 完整可定制渲染入口。
    pub fn show_with_props(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        props: AccountCenterProps<'_>,
    ) -> Option<AccountAction> {
        self.sync_snapshot(props.snapshot);
        let mut action: Option<AccountAction> = None;
        let width = ui.available_width().max(220.0);
        let gap = if props.compact_embed { 6.0 } else { 10.0 };
        let actions_enabled = !(props.busy && props.disable_actions_when_busy);

        // 1. 顶部当前生效身份精致卡片
        self.draw_active_hero(ui, p, props, width, actions_enabled, &mut action);
        ui.add_space(gap);

        // 2. 载入中条 / 就地反馈条
        if props.busy {
            draw_busy_strip(ui, p, props.busy_label.unwrap_or("正在后台同步账号状态…"));
            ui.add_space(if props.compact_embed { 4.0 } else { 6.0 });
        }
        if let Some(fb) = self.feedback.clone() {
            if draw_feedback_strip(ui, p, &fb) {
                self.feedback = None;
            }
            ui.add_space(if props.compact_embed { 4.0 } else { 6.0 });
        }

        // 3. 微软正版 / 本地离线 分段类型切换器
        self.draw_mode_switcher(ui, p, props, width, actions_enabled, &mut action);
        ui.add_space(gap);

        // 4. 当前类型内容面板
        match self.active_tab {
            AccountTab::Microsoft => {
                self.draw_microsoft_panel(ui, p, props, width, actions_enabled, &mut action);
            }
            AccountTab::Offline => {
                self.draw_offline_panel(ui, p, props, width, actions_enabled, &mut action);
            }
        }

        action
    }

    fn draw_active_hero(
        &self,
        ui: &mut Ui,
        p: &Palette,
        props: AccountCenterProps<'_>,
        width: f32,
        actions_enabled: bool,
        action: &mut Option<AccountAction>,
    ) {
        let snap = props.snapshot;
        let is_offline = snap.mode == AccountMode::Offline;
        let is_official = snap.is_official_signed_in();
        let rail_color = if is_official {
            p.ok
        } else if is_offline {
            p.accent
        } else {
            p.warn
        };
        let radius = p.radius.clamp(4.0, 14.0) as u8;
        let stacked = width < 410.0;
        let pad_v = if props.compact_embed { 7 } else { 12 };
        let pad_left: i8 = 14;
        let pad_right: i8 = 12;
        let inner_w = (width - pad_left as f32 - pad_right as f32 - 4.0).max(160.0);

        let card = Frame::default()
            .fill(p.surface_alt)
            .stroke(Stroke::new(1.0, if is_offline { p.accent } else { p.border }))
            .corner_radius(CornerRadius::same(radius))
            .inner_margin(Margin { left: pad_left, right: pad_right, top: pad_v, bottom: pad_v });

        let resp = card.show(ui, |ui| {
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            let avatar_size = if props.compact_embed { 38.0 } else { 48.0 };
            let item_sp = ui.spacing().item_spacing.x;
            let cta_reserve = if stacked { 0.0 } else { 116.0 + item_sp };
            let info_w = (inner_w - avatar_size - item_sp - cta_reserve).max(96.0);

            ui.horizontal(|ui| {
                let (av_rect, _) = ui.allocate_exact_size(Vec2::splat(avatar_size), Sense::hover());
                match (snap.mode, &snap.active_offline) {
                    (AccountMode::Offline, Some(prof)) => {
                        paint_offline_avatar(ui.painter(), av_rect, &prof.name, &prof.uuid, p);
                    }
                    _ => {
                        paint_microsoft_avatar(ui.painter(), av_rect, is_official, p);
                    }
                }
                ui.allocate_ui_with_layout(vec2(info_w, 0.0), Layout::top_down(Align::LEFT), |ui| {
                    ui.set_width(info_w);
                    ui.set_max_width(info_w);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(TextToken::Badge.rich_text_static("当前启动身份").color(p.faint));
                        let (pill_text, pill_color) = if is_official {
                            ("微软正版 · 已登录", p.ok)
                        } else if is_offline {
                            ("本地离线档案", p.accent)
                        } else {
                            ("微软正版 · 未登录", p.warn)
                        };
                        draw_status_pill(ui, p, pill_text, pill_color);
                    });

                    let (title_text, sub_text, full_sub) = match (snap.mode, &snap.active_offline) {
                        (AccountMode::Offline, Some(prof)) => (
                            prof.name.as_str(),
                            format!("离线 UUID：{}", short_uuid(&prof.uuid, info_w < 220.0)),
                            format!("离线 UUID（RFC 4122 v3）：{}", prof.uuid),
                        ),
                        (AccountMode::Offline, None) => (
                            "未选择离线档案",
                            "请在下方选择或新建离线档案".into(),
                            String::new(),
                        ),
                        (AccountMode::Microsoft, _) if is_official => {
                            let uuid = snap.microsoft.uuid.as_deref().unwrap_or("—");
                            (
                                snap.microsoft.username.as_deref().unwrap_or("微软正版玩家"),
                                format!("正版 UUID：{}", short_uuid(uuid, info_w < 220.0)),
                                format!("微软正版 UUID：{uuid}"),
                            )
                        }
                        (AccountMode::Microsoft, _) => (
                            "尚未登录微软账号",
                            "可设备码登录正版，或切至本地离线单人游玩".into(),
                            String::new(),
                        ),
                    };

                    let title_size = if props.compact_embed { 14.5 } else { 16.5 };
                    draw_elided_text(ui, title_text, title_size, true, p.text, info_w);
                    let sub_resp = draw_elided_text(ui, &sub_text, 11.5, false, p.muted, info_w);
                    if !full_sub.is_empty() {
                        sub_resp.on_hover_text(full_sub);
                    }
                });

                if !stacked {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        draw_hero_cta(ui, p, snap, actions_enabled, action);
                    });
                }
            });

            if stacked {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    draw_hero_cta(ui, p, snap, actions_enabled, action);
                });
            }

            if is_offline && !props.compact_embed {
                ui.add_space(6.0);
                ui.label(
                    TextToken::Caption.rich_text_static("离线档案未正版登录，仅用于单人本地游玩与离线服；资源下载与版本校验均照常运行，正版联机请切回微软账号。")
                        .color(p.faint),
                );
            }
        });

        // 左侧语义色指示条
        let rect = resp.response.rect;
        let rail = Rect::from_min_max(
            pos2(rect.left() + 3.0, rect.top() + 8.0),
            pos2(rect.left() + 6.5, rect.bottom() - 8.0),
        );
        ui.painter().rect_filled(rail, CornerRadius::same(2), rail_color);
    }

    fn draw_mode_switcher(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        props: AccountCenterProps<'_>,
        width: f32,
        actions_enabled: bool,
        action: &mut Option<AccountAction>,
    ) {
        let snap = props.snapshot;
        let compact_labels = width < 360.0;
        let track_r = p.radius.clamp(4.0, 12.0) as u8;
        let inner_r = (p.radius - 2.0).clamp(3.0, 10.0) as u8;
        let inner_w = (width - 10.0).max(160.0);

        Frame::default()
            .fill(p.bg)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(track_r))
            .inner_margin(Margin::same(3))
            .show(ui, |ui| {
                ui.set_width(inner_w);
                ui.set_max_width(inner_w);
                let gap = 4.0;
                let seg_w = ((inner_w - gap) * 0.5).floor().max(72.0);
                let seg_h = if props.compact_embed { 28.0 } else { 34.0 };

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;

                    let ms_label = if compact_labels {
                        "微软正版".to_owned()
                    } else if snap.microsoft.signed_in {
                        "微软正版账号 · 已登录".to_owned()
                    } else {
                        "微软正版账号".to_owned()
                    };
                    let ms_active_tab = self.active_tab == AccountTab::Microsoft;
                    let ms_is_current = snap.mode == AccountMode::Microsoft;
                    let ms_resp = draw_segment_btn(
                        ui,
                        p,
                        vec2(seg_w, seg_h),
                        inner_r,
                        &ms_label,
                        SegmentIcon::Microsoft,
                        ms_active_tab,
                        ms_is_current,
                        if snap.microsoft.signed_in { p.ok } else { p.warn },
                    );
                    if ms_resp.clicked() {
                        self.active_tab = AccountTab::Microsoft;
                        self.confirm_delete_id = None;
                        if snap.mode == AccountMode::Offline && actions_enabled {
                            *action = Some(AccountAction::SwitchMicrosoft);
                        }
                    }

                    let off_count = snap.offline_profiles.len();
                    let off_label = if compact_labels {
                        if off_count > 0 {
                            format!("离线 ({off_count})")
                        } else {
                            "本地离线".to_owned()
                        }
                    } else if off_count > 0 {
                        format!("本地离线登录 ({off_count})")
                    } else {
                        "本地离线登录".to_owned()
                    };
                    let off_active_tab = self.active_tab == AccountTab::Offline;
                    let off_is_current = snap.mode == AccountMode::Offline;
                    let off_resp = draw_segment_btn(
                        ui,
                        p,
                        vec2(seg_w, seg_h),
                        inner_r,
                        &off_label,
                        SegmentIcon::Offline,
                        off_active_tab,
                        off_is_current,
                        p.accent,
                    );
                    if off_resp.clicked() {
                        self.active_tab = AccountTab::Offline;
                    }
                });
            });
    }

    fn draw_microsoft_panel(
        &self,
        ui: &mut Ui,
        p: &Palette,
        props: AccountCenterProps<'_>,
        width: f32,
        actions_enabled: bool,
        action: &mut Option<AccountAction>,
    ) {
        let snap = props.snapshot;
        let ms = &snap.microsoft;
        let pad = if props.compact_embed { 8 } else { 12 };
        let inner_w = (width - pad as f32 * 2.0 - 4.0).max(160.0);

        Frame::default()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(p.radius.clamp(4.0, 14.0) as u8))
            .inner_margin(Margin::same(pad))
            .show(ui, |ui| {
                ui.set_width(inner_w);
                ui.set_max_width(inner_w);

                ui.horizontal_wrapped(|ui| {
                    ui.label(TextToken::BodyStrong.rich_text_static("微软正版账号").color(p.text));
                    draw_status_pill(
                        ui,
                        p,
                        if ms.signed_in { "凭据有效" } else { "未登录" },
                        if ms.signed_in { p.ok } else { p.warn },
                    );
                    if snap.mode == AccountMode::Offline && ms.signed_in {
                        draw_status_pill(ui, p, "已保留凭据", p.accent);
                    }
                });
                ui.add_space(3.0);

                if ms.signed_in {
                    let uname = ms.username.as_deref().unwrap_or("微软玩家");
                    let uuid = ms.uuid.as_deref().unwrap_or("—");
                    draw_elided_text(ui, &format!("玩家昵称：{uname}"), 12.5, false, p.text, inner_w);
                    let u_resp = draw_elided_text(
                        ui,
                        &format!("正版 UUID：{}", short_uuid(uuid, inner_w < 300.0)),
                        11.5,
                        false,
                        p.muted,
                        inner_w,
                    );
                    u_resp.on_hover_text(format!("完整 UUID：{uuid}"));
                    if !ms.message.is_empty() && !props.compact_embed {
                        ui.label(TextToken::Caption.rich_text_static(&ms.message).color(p.faint));
                    }
                } else {
                    if !props.compact_embed {
                        ui.label(
                            TextToken::Aux.rich_text_static(
                                "通过微软官方 OAuth 2.0 设备码登录已拥有 Minecraft Java 版的账号，可正常加入正版在线服务器；绝不绕过正版所有权。",
                            )
                            .color(p.muted),
                        );
                    }
                    if !ms.client_id_configured {
                        ui.add_space(3.0);
                        draw_inline_notice(
                            ui,
                            p,
                            FeedbackKind::Warn,
                            if props.compact_embed {
                                "Client ID 仍为占位符，不会发起认证请求；请先在下方填入 Azure 应用 Client ID。"
                            } else {
                                "当前 Microsoft Client ID 仍为占位符，不会发起认证请求；请先在设置中填入你自己的 Azure 应用 Client ID。"
                            },
                        );
                    }
                }

                ui.add_space(if props.compact_embed { 5.0 } else { 8.0 });
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                    if snap.mode == AccountMode::Offline {
                        if draw_btn(ui, p, "切换为微软正版启动", BtnStyle::Primary, actions_enabled) {
                            *action = Some(AccountAction::SwitchMicrosoft);
                        }
                    }
                    let login_label = if ms.signed_in {
                        "重新登录 / 更换账号"
                    } else {
                        "开始微软设备码登录"
                    };
                    let style = if snap.mode == AccountMode::Microsoft && !ms.signed_in {
                        BtnStyle::Primary
                    } else {
                        BtnStyle::Ghost
                    };
                    if draw_btn(ui, p, login_label, style, actions_enabled) {
                        *action = Some(AccountAction::OpenMsLogin);
                    }
                    if ms.signed_in && props.show_ms_logout {
                        if draw_btn(ui, p, "退出登录", BtnStyle::DangerOutline, actions_enabled) {
                            *action = Some(AccountAction::LogoutMicrosoft);
                        }
                    }
                });

                if !props.compact_embed {
                    ui.add_space(6.0);
                    ui.label(
                        TextToken::Caption.rich_text_static("提示：离线档案与微软加密凭据完全隔离保存，随时可在「本地离线登录」与「微软正版账号」之间无损切换。")
                            .color(p.faint),
                    );
                }
            });
    }

    fn draw_offline_panel(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        props: AccountCenterProps<'_>,
        width: f32,
        actions_enabled: bool,
        action: &mut Option<AccountAction>,
    ) {
        let snap = props.snapshot;
        let pad = if props.compact_embed { 8 } else { 12 };
        let panel_inner_w = (width - pad as f32 * 2.0 - 4.0).max(160.0);

        // A. 创建新离线档案卡片
        Frame::default()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(p.radius.clamp(4.0, 14.0) as u8))
            .inner_margin(Margin::same(pad))
            .show(ui, |ui| {
                let inner_w = panel_inner_w;
                ui.set_width(inner_w);
                ui.set_max_width(inner_w);

                let validation =
                    validate_offline_nickname(&self.nickname_input, &snap.offline_profiles);
                let char_len = self.nickname_input.chars().count();

                ui.horizontal(|ui| {
                    ui.label(TextToken::BodyStrong.rich_text_static("新建离线档案").color(p.text));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let count_color = if char_len == 0 {
                            p.faint
                        } else if validation.is_valid() {
                            p.ok
                        } else {
                            p.danger
                        };
                        ui.label(
                            TextToken::Caption.rich_text_static(format!("{char_len}/16"))
                                .monospace()
                                .color(count_color),
                        );
                    });
                });
                ui.add_space(4.0);

                let narrow_form = inner_w < 310.0;
                let can_submit = validation.is_valid() && actions_enabled;
                let mut enter_submitted = false;

                if narrow_form {
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut self.nickname_input)
                            .hint_text("输入 3–16 位昵称（如 Steve_01）")
                            .char_limit(32)
                            .desired_width(inner_w),
                    );
                    if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        enter_submitted = true;
                    }
                    ui.add_space(4.0);
                    if draw_btn(ui, p, "创建并启用", BtnStyle::Primary, can_submit) {
                        enter_submitted = true;
                    }
                } else {
                    ui.horizontal(|ui| {
                        let btn_budget = 96.0;
                        let input_w = (inner_w - btn_budget - 8.0).max(120.0);
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut self.nickname_input)
                                .hint_text("输入 3–16 位昵称（如 Steve_01）")
                                .char_limit(32)
                                .desired_width(input_w),
                        );
                        if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            enter_submitted = true;
                        }
                        if draw_btn(ui, p, "创建并启用", BtnStyle::Primary, can_submit) {
                            enter_submitted = true;
                        }
                    });
                }

                if enter_submitted && can_submit {
                    *action = Some(AccountAction::CreateOffline(self.nickname_input.clone()));
                }

                ui.add_space(5.0);
                // 实时校验提示与确定性离线头像 + UUID 预览
                match &validation {
                    NicknameValidation::Empty => {
                        ui.label(TextToken::Caption.rich_text_static(validation.message()).color(p.faint));
                    }
                    NicknameValidation::Valid { preview_uuid } => {
                        ui.horizontal(|ui| {
                            let (av_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                            paint_offline_avatar(
                                ui.painter(),
                                av_rect,
                                &self.nickname_input,
                                preview_uuid,
                                p,
                            );
                            let preview_text = format!(
                                "离线 UUID：{}",
                                short_uuid(preview_uuid, inner_w < 340.0)
                            );
                            let r = draw_elided_text(
                                ui,
                                &preview_text,
                                11.5,
                                false,
                                p.ok,
                                (inner_w - 30.0).max(80.0),
                            );
                            r.on_hover_text(format!(
                                "经典离线 UUID（OfflinePlayer:{}）：{preview_uuid}",
                                self.nickname_input
                            ));
                        });
                    }
                    NicknameValidation::TooShort { .. }
                    | NicknameValidation::TooLong { .. }
                    | NicknameValidation::InvalidChars
                    | NicknameValidation::Duplicate { .. } => {
                        ui.horizontal_wrapped(|ui| {
                            let (ir, _) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
                            paint_warn_icon(ui.painter(), ir, p.danger);
                            ui.label(TextToken::Caption.rich_text_static(validation.message()).color(p.danger));
                        });
                    }
                }
            });

        ui.add_space(if props.compact_embed { 8.0 } else { 10.0 });

        // B. 离线档案列表
        Frame::default()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(p.radius.clamp(4.0, 14.0) as u8))
            .inner_margin(Margin::same(pad))
            .show(ui, |ui| {
                let inner_w = panel_inner_w;
                ui.set_width(inner_w);
                ui.set_max_width(inner_w);

                ui.horizontal(|ui| {
                    ui.label(
                        TextToken::BodyStrong.rich_text_static(format!("本地离线档案 ({})", snap.offline_profiles.len()))
                            .color(p.text),
                    );
                    if snap.mode == AccountMode::Microsoft && !snap.offline_profiles.is_empty() {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                TextToken::Caption.rich_text_static("点击档案即可切换离线")
                                    .color(p.faint),
                            );
                        });
                    }
                });
                ui.add_space(6.0);

                if snap.offline_profiles.is_empty() {
                    draw_empty_offline_state(ui, p, props.compact_embed);
                    return;
                }

                let active_id = if snap.mode == AccountMode::Offline {
                    snap.active_offline.as_ref().map(|a| a.id.as_str())
                } else {
                    None
                };

                let render_list = |ui: &mut Ui, confirm_delete_id: &mut Option<String>, action: &mut Option<AccountAction>| {
                    for (idx, prof) in snap.offline_profiles.iter().enumerate() {
                        if idx > 0 {
                            ui.add_space(6.0);
                        }
                        let is_active = active_id == Some(prof.id.as_str());
                        let is_confirming = confirm_delete_id.as_deref() == Some(prof.id.as_str());
                        draw_offline_profile_card(
                            ui,
                            p,
                            prof,
                            is_active,
                            is_confirming,
                            inner_w,
                            actions_enabled,
                            confirm_delete_id,
                            action,
                        );
                    }
                };

                if let Some(max_h) = props.max_list_height {
                    egui::ScrollArea::vertical()
                        .id_salt("startrail-offline-profiles-scroll")
                        .max_height(max_h)
                        .show(ui, |ui| {
                            render_list(ui, &mut self.confirm_delete_id, action);
                        });
                } else {
                    render_list(ui, &mut self.confirm_delete_id, action);
                }
            });
    }
}

/// 侧栏底部账号入口卡片（供主 UI 侧栏直接复用；离线模式绝不标为正版已登录）。
pub fn draw_account_badge_card(
    ui: &mut Ui,
    p: &Palette,
    snapshot: &AccountSnapshot,
    busy: bool,
) -> Response {
    let width = ui.available_width().max(120.0);
    let height = 52.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let radius = CornerRadius::same(p.radius.clamp(4.0, 12.0) as u8);
    let name_font = TextToken::BodyStrong.font_id(ui.ctx());
    let sub_font = TextToken::Caption.font_id(ui.ctx());
    let av_rect = Rect::from_min_size(pos2(rect.left() + 8.0, rect.center().y - 16.0), vec2(32.0, 32.0));
    let text_left = av_rect.right() + 8.0;
    let chevron_w = 14.0;
    let text_budget = (rect.right() - text_left - chevron_w - 8.0).max(40.0);

    let is_official = snapshot.is_official_signed_in();
    let is_offline = snapshot.mode == AccountMode::Offline;
    let display = match (snapshot.mode, snapshot.display_name()) {
        (AccountMode::Offline, Some(name)) => name.to_owned(),
        (AccountMode::Offline, None) => "未选择离线档案".into(),
        (AccountMode::Microsoft, Some(name)) if is_official => name.to_owned(),
        _ => "未登录".into(),
    };
    let subtitle = if busy {
        "正在同步账号…"
    } else if is_official {
        "微软正版 · 已登录"
    } else if is_offline {
        "本地离线档案"
    } else {
        "管理账号"
    };
    let shown_name = elide_string(ui, &display, &name_font, text_budget);
    let shown_sub = elide_string(ui, subtitle, &sub_font, (text_budget - 11.0).max(24.0));

    let painter = ui.painter();
    if resp.hovered() { painter.rect_filled(rect, radius, p.surface_elevated); }
    if resp.has_focus() {
        painter.rect_stroke(rect, radius, Stroke::new(1.6, p.accent), StrokeKind::Inside);
    }

    match (snapshot.mode, &snapshot.active_offline) {
        (AccountMode::Offline, Some(prof)) => {
            paint_offline_avatar(painter, av_rect, &prof.name, &prof.uuid, p);
        }
        _ => {
            paint_microsoft_avatar(painter, av_rect, is_official, p);
        }
    }

    let dot_color = if is_official {
        p.ok
    } else if is_offline {
        p.accent
    } else {
        p.warn
    };

    painter.text(
        pos2(text_left, rect.top() + 17.0),
        Align2::LEFT_CENTER,
        &shown_name,
        name_font,
        p.text,
    );

    let dot_pos = pos2(text_left + 3.5, rect.top() + 34.0);
    painter.circle_filled(dot_pos, 3.2, dot_color);

    painter.text(
        pos2(text_left + 10.0, rect.top() + 34.0),
        Align2::LEFT_CENTER,
        &shown_sub,
        sub_font,
        p.faint,
    );

    // 右侧小箭头
    let cx = rect.right() - 12.0;
    let cy = rect.center().y;
    let chev = Stroke::new(1.5, if resp.hovered() { p.accent } else { p.faint });
    painter.line_segment([pos2(cx - 2.5, cy - 4.0), pos2(cx + 2.0, cy)], chev);
    painter.line_segment([pos2(cx + 2.0, cy), pos2(cx - 2.5, cy + 4.0)], chev);

    let accessible = format!("账号中心：{display}（{subtitle}）");
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, accessible.clone()));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if shown_name != display {
        resp.on_hover_text(format!("{display} · {subtitle}"))
    } else {
        resp
    }
}

/// 窄窗顶栏紧凑账号胶囊按钮（离线模式显示“离线 · 昵称”，绝不标为正版已登录）。
pub fn draw_compact_account_pill(
    ui: &mut Ui,
    p: &Palette,
    snapshot: &AccountSnapshot,
) -> Response {
    let is_official = snapshot.is_official_signed_in();
    let is_offline = snapshot.mode == AccountMode::Offline;
    let raw_label = match (snapshot.mode, snapshot.display_name()) {
        (AccountMode::Offline, Some(name)) => format!("离线 · {name}"),
        (AccountMode::Offline, None) => "离线档案".into(),
        (AccountMode::Microsoft, Some(name)) if is_official => format!("正版 · {name}"),
        _ => "账号中心".into(),
    };
    let font_id = TextStyle::Button.resolve(ui.style());
    let max_text_w = 96.0;
    let shown = elide_string(ui, &raw_label, &font_id, max_text_w);
    let text_w = measure_text(ui, &shown, &font_id);
    let av = 17.0;
    let pad_x = 7.0;
    let gap = 5.0;
    let total_w = (pad_x * 2.0 + av + gap + text_w).ceil();
    let total_h = 26.0;

    let (rect, resp) = ui.allocate_exact_size(vec2(total_w, total_h), Sense::click());
    let radius = CornerRadius::same(p.radius.clamp(4.0, 12.0) as u8);
    let painter = ui.painter();
    let fill = if resp.hovered() { p.accent_soft } else { p.surface_alt };
    let stroke = if resp.hovered() || is_offline { p.accent } else { p.border };
    painter.rect_filled(rect, radius, fill);
    painter.rect_stroke(rect, radius, Stroke::new(1.0, stroke), StrokeKind::Inside);

    let av_rect = Rect::from_min_size(pos2(rect.left() + pad_x, rect.center().y - av * 0.5), Vec2::splat(av));
    match (snapshot.mode, &snapshot.active_offline) {
        (AccountMode::Offline, Some(prof)) => {
            paint_offline_avatar(painter, av_rect, &prof.name, &prof.uuid, p);
        }
        _ => {
            paint_microsoft_avatar(painter, av_rect, is_official, p);
        }
    }
    painter.text(
        pos2(av_rect.right() + gap, rect.center().y),
        Align2::LEFT_CENTER,
        &shown,
        font_id,
        if resp.hovered() { p.accent_soft_text } else { p.text },
    );

    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, raw_label.clone()));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if shown != raw_label {
        resp.on_hover_text(raw_label)
    } else {
        resp
    }
}

/// 原创离线档案程序化几何头像（纯 egui Painter）：
/// 按昵称与离线 UUID 确定性生成 5×5 轴对称星纹马赛克徽章 + 微光倒角，零外部资产。
pub fn paint_offline_avatar(
    painter: &Painter,
    rect: Rect,
    seed_name: &str,
    seed_uuid: &str,
    p: &Palette,
) {
    if !rect.is_positive() || !rect.min.x.is_finite() || !rect.max.y.is_finite() {
        return;
    }
    let side = rect.width().min(rect.height()).max(1.0);
    let sq = Rect::from_center_size(rect.center(), Vec2::splat(side));
    let hash = fnv1a_64(seed_uuid, seed_name);

    // 原创和谐色相池（兼顾深浅模式可读性）
    const SWATCHES: [(Color32, Color32); 8] = [
        (Color32::from_rgb(0x4b, 0x9b, 0xff), Color32::from_rgb(0x9a, 0xd0, 0xff)), // 星海蓝
        (Color32::from_rgb(0x2d, 0xc4, 0xa8), Color32::from_rgb(0x88, 0xeb, 0xd8)), // 青森碧
        (Color32::from_rgb(0xf2, 0x9a, 0x42), Color32::from_rgb(0xff, 0xd0, 0x8a)), // 琥珀橙
        (Color32::from_rgb(0x9d, 0x76, 0xff), Color32::from_rgb(0xd1, 0xbc, 0xff)), // 暮星紫
        (Color32::from_rgb(0xeb, 0x6b, 0x86), Color32::from_rgb(0xff, 0xb3, 0xc4)), // 晚霞莓
        (Color32::from_rgb(0x5d, 0xc9, 0x68), Color32::from_rgb(0xa9, 0xeb, 0xb0)), // 苔原绿
        (Color32::from_rgb(0x3a, 0xb8, 0xd9), Color32::from_rgb(0x9b, 0xe3, 0xf5)), // 极光青
        (Color32::from_rgb(0xd9, 0xa4, 0x41), Color32::from_rgb(0xf7, 0xdc, 0x99)), // 流沙金
    ];
    let (primary, hi) = SWATCHES[(hash as usize) % SWATCHES.len()];
    let base_bg = if p.is_dark {
        theme::blend(p.bg, primary, 0.22)
    } else {
        theme::blend(p.surface, primary, 0.16)
    };
    let fg_main = if p.is_dark { primary } else { theme::blend(primary, Color32::BLACK, 0.16) };
    let fg_hi = if p.is_dark { hi } else { primary };
    let r = (side * 0.22).clamp(3.0, 10.0) as u8;

    painter.rect_filled(sq, CornerRadius::same(r), base_bg);

    // 5x5 左右轴对称几何像素纹（15 bit 决定左半与中轴）
    let pad = (side * 0.16).max(2.0);
    let inner = sq.shrink(pad);
    let cell = (inner.width() / 5.0).max(1.0);
    let gap = (cell * 0.10).clamp(0.4, 1.2);
    let cell_r = CornerRadius::same((cell * 0.18).clamp(0.0, 2.0) as u8);

    let mut bits = (hash >> 8) & 0x7fff;
    // 确保至少点亮核心几格，避免极端哈希导致全空
    bits |= 0b001_010_111_010_000;

    for row in 0..5usize {
        for half_col in 0..3usize {
            let idx = row * 3 + half_col;
            if (bits >> idx) & 1 == 0 {
                continue;
            }
            let use_hi = ((hash >> (24 + (idx % 16))) & 1) == 1 && (row <= 1 || half_col == 2);
            let fill = if use_hi { fg_hi } else { fg_main };
            let cols: &[usize] = if half_col == 2 { &[2] } else { &[half_col, 4 - half_col] };
            for &col in cols {
                let x0 = inner.left() + col as f32 * cell + gap * 0.5;
                let y0 = inner.top() + row as f32 * cell + gap * 0.5;
                let tile = Rect::from_min_size(pos2(x0, y0), vec2((cell - gap).max(0.5), (cell - gap).max(0.5)));
                painter.rect_filled(tile, cell_r, fill);
            }
        }
    }

    // 外框精描边
    let border = theme::blend(p.border, fg_main, 0.55);
    painter.rect_stroke(sq, CornerRadius::same(r), Stroke::new(1.1, border), StrokeKind::Inside);

    // 较大尺寸下右上角增加极小四芒星点，体现星轨原创风格
    if side >= 30.0 {
        let sc = pos2(sq.right() - side * 0.16, sq.top() + side * 0.16);
        paint_tiny_diamond(painter, sc, side * 0.065, fg_hi);
    }
}

/// 原创微软正版几何棱镜头像（纯 egui Painter，零第三方位图）。
pub fn paint_microsoft_avatar(
    painter: &Painter,
    rect: Rect,
    signed_in: bool,
    p: &Palette,
) {
    if !rect.is_positive() || !rect.min.x.is_finite() || !rect.max.y.is_finite() {
        return;
    }
    let side = rect.width().min(rect.height()).max(1.0);
    let sq = Rect::from_center_size(rect.center(), Vec2::splat(side));
    let r = (side * 0.22).clamp(3.0, 10.0) as u8;
    let tint = if signed_in { p.ok } else { p.accent };
    let bg = theme::blend(p.surface, tint, if p.is_dark { 0.20 } else { 0.12 });
    let border = if signed_in { p.ok } else { p.border };

    painter.rect_filled(sq, CornerRadius::same(r), bg);
    painter.rect_stroke(sq, CornerRadius::same(r), Stroke::new(1.1, border), StrokeKind::Inside);

    // 2x2 简约几何窗格
    let pad = side * 0.24;
    let inner = sq.shrink(pad);
    let gap = (side * 0.06).clamp(1.2, 3.0);
    let tw = ((inner.width() - gap) * 0.5).max(1.0);
    let tr = CornerRadius::same((tw * 0.18).clamp(1.0, 2.0) as u8);
    let tiles = if signed_in {
        [
            p.accent,
            p.ok,
            theme::blend(p.accent, p.ok, 0.5),
            theme::blend(p.text, p.accent, 0.35),
        ]
    } else {
        [p.muted, p.faint, p.faint, p.muted]
    };
    for idx in 0..4usize {
        let cx = idx % 2;
        let cy = idx / 2;
        let x0 = inner.left() + cx as f32 * (tw + gap);
        let y0 = inner.top() + cy as f32 * (tw + gap);
        painter.rect_filled(Rect::from_min_size(pos2(x0, y0), vec2(tw, tw)), tr, tiles[idx]);
    }

    // 已登录时右下角正版校验徽点
    if signed_in && side >= 28.0 {
        let br = (side * 0.17).clamp(5.0, 9.0);
        let bc = pos2(sq.right() - br * 0.72, sq.bottom() - br * 0.72);
        painter.circle_filled(bc, br, p.ok);
        painter.circle_stroke(bc, br, Stroke::new(1.2, p.surface));
        let fg = theme::readable_text_on(p.ok);
        let s = br * 0.52;
        painter.line_segment([pos2(bc.x - s * 0.7, bc.y), pos2(bc.x - s * 0.12, bc.y + s * 0.62)], Stroke::new(1.5, fg));
        painter.line_segment([pos2(bc.x - s * 0.12, bc.y + s * 0.62), pos2(bc.x + s * 0.78, bc.y - s * 0.52)], Stroke::new(1.5, fg));
    }
}

// ---- 内部绘制辅助（自包含，不依赖 widgets.rs / icons.rs） ----

fn draw_hero_cta(
    ui: &mut Ui,
    p: &Palette,
    snap: &AccountSnapshot,
    enabled: bool,
    action: &mut Option<AccountAction>,
) {
    match snap.mode {
        AccountMode::Offline => {
            if draw_btn(ui, p, "切回微软正版", BtnStyle::Ghost, enabled) {
                *action = Some(AccountAction::SwitchMicrosoft);
            }
        }
        AccountMode::Microsoft if snap.microsoft.signed_in => {
            if draw_btn(ui, p, "重新登录", BtnStyle::Ghost, enabled) {
                *action = Some(AccountAction::OpenMsLogin);
            }
        }
        AccountMode::Microsoft => {
            if draw_btn(ui, p, "正版登录", BtnStyle::Primary, enabled) {
                *action = Some(AccountAction::OpenMsLogin);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_offline_profile_card(
    ui: &mut Ui,
    p: &Palette,
    prof: &OfflineProfile,
    is_active: bool,
    is_confirming: bool,
    avail_w: f32,
    actions_enabled: bool,
    confirm_delete_id: &mut Option<String>,
    action: &mut Option<AccountAction>,
) {
    let radius = (p.radius - 1.0).clamp(4.0, 12.0) as u8;
    let fill = if is_active { p.accent_soft } else { p.surface_alt };
    let border = if is_confirming {
        p.danger
    } else if is_active {
        p.accent
    } else {
        p.border
    };
    let name_fg = if is_active { p.accent_soft_text } else { p.text };
    let sub_fg = if is_active {
        theme::readable_on(fill, p.muted)
    } else {
        p.muted
    };
    let stacked = avail_w < 380.0;
    let inner_w = (avail_w - 24.0).max(140.0);

    Frame::default()
        .fill(fill)
        .stroke(Stroke::new(if is_active || is_confirming { 1.4 } else { 1.0 }, border))
        .corner_radius(CornerRadius::same(radius))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);

            let av_size = 36.0;
            let item_sp = ui.spacing().item_spacing.x;
            let btn_reserve = if stacked { 0.0 } else { 142.0 + item_sp };
            let info_w = (inner_w - av_size - item_sp - btn_reserve).max(84.0);

            ui.horizontal(|ui| {
                let (av_rect, av_resp) = ui.allocate_exact_size(Vec2::splat(av_size), Sense::click());
                paint_offline_avatar(ui.painter(), av_rect, &prof.name, &prof.uuid, p);
                if av_resp.clicked() && !is_active && actions_enabled {
                    *action = Some(AccountAction::SelectOffline(prof.id.clone()));
                }
                av_resp.on_hover_cursor(if is_active { CursorIcon::Default } else { CursorIcon::PointingHand });

                ui.allocate_ui_with_layout(vec2(info_w, 0.0), Layout::top_down(Align::LEFT), |ui| {
                    ui.set_width(info_w);
                    ui.set_max_width(info_w);
                    ui.horizontal(|ui| {
                        let badge_budget = if is_active { 66.0 + item_sp } else { 0.0 };
                        let name_resp = draw_clickable_elided_text(
                            ui,
                            &prof.name,
                            13.5,
                            true,
                            name_fg,
                            (info_w - badge_budget).max(48.0),
                        );
                        if name_resp.clicked() && !is_active && actions_enabled {
                            *action = Some(AccountAction::SelectOffline(prof.id.clone()));
                        }
                        if is_active {
                            draw_status_pill(ui, p, "当前启用", p.accent);
                        }
                    });
                    let uuid_line = short_uuid(&prof.uuid, info_w < 200.0);
                    let u_resp = draw_elided_text(ui, &uuid_line, 11.0, false, sub_fg, info_w);
                    u_resp.on_hover_text(format!("离线 UUID：{}", prof.uuid));
                });

                if !stacked && !is_confirming {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if draw_btn(ui, p, "删除", BtnStyle::DangerOutline, actions_enabled) {
                            *confirm_delete_id = Some(prof.id.clone());
                        }
                        if !is_active {
                            if draw_btn(ui, p, "切换使用", BtnStyle::Ghost, actions_enabled) {
                                *action = Some(AccountAction::SelectOffline(prof.id.clone()));
                            }
                        }
                    });
                }
            });

            if stacked && !is_confirming {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if !is_active {
                        if draw_btn(ui, p, "切换使用", BtnStyle::Ghost, actions_enabled) {
                            *action = Some(AccountAction::SelectOffline(prof.id.clone()));
                        }
                    }
                    if draw_btn(ui, p, "删除", BtnStyle::DangerOutline, actions_enabled) {
                        *confirm_delete_id = Some(prof.id.clone());
                    }
                });
            }

            if !is_confirming {
                ui.add_space(5.0);
                ui.horizontal_wrapped(|ui| {
                    let label=if prof.skin.is_some() {"更换皮肤"} else {"自定义皮肤"};
                    if draw_btn(ui,p,label,BtnStyle::Ghost,actions_enabled) {
                        *action=Some(AccountAction::OpenOfflineSkin(prof.id.clone()));
                    }
                    if prof.skin.is_some() {
                        ui.label(TextToken::Caption.rich_text_static("已保存本地皮肤").color(sub_fg));
                    }
                });
            }

            // 就地删除二次确认条（无需嵌套模态窗，移植零阻力）
            if is_confirming {
                ui.add_space(6.0);
                let confirm_bg = p.surface;
                let warn_fg = theme::readable_on(confirm_bg, p.danger);
                Frame::default()
                    .fill(confirm_bg)
                    .stroke(Stroke::new(1.0, p.danger))
                    .corner_radius(CornerRadius::same((radius.saturating_sub(1)).max(3)))
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        let msg = if is_active {
                            format!("确认删除当前离线档案「{}」？将自动回退微软模式并保留正版凭据。", prof.name)
                        } else {
                            format!("确认删除本地离线档案「{}」？仅移除档案，不删除游戏存档。", prof.name)
                        };
                        ui.label(TextToken::Caption.rich_text_static(msg).color(warn_fg));
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if draw_btn(ui, p, "确认删除", BtnStyle::DangerSolid, actions_enabled) {
                                *action = Some(AccountAction::DeleteOffline(prof.id.clone()));
                                *confirm_delete_id = None;
                            }
                            if draw_btn(ui, p, "取消", BtnStyle::Ghost, true) {
                                *confirm_delete_id = None;
                            }
                        });
                    });
            }
        });
}

fn draw_empty_offline_state(ui: &mut Ui, p: &Palette, compact: bool) {
    ui.vertical_centered(|ui| {
        ui.add_space(if compact { 6.0 } else { 12.0 });
        let (r, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
        paint_empty_profile_emblem(ui.painter(), r, p);
        ui.add_space(4.0);
        ui.label(TextToken::BodyStrong.rich_text_static("还没有本地离线档案").color(p.text));
        ui.label(
            TextToken::Caption.rich_text_static("在上方输入 3–16 位昵称即可创建离线档案，支持正常单人游玩并随时切回微软正版。")
                .color(p.faint),
        );
        ui.add_space(if compact { 6.0 } else { 12.0 });
    });
}

fn draw_busy_strip(ui: &mut Ui, p: &Palette, text: &str) {
    let fg = theme::readable_on(p.accent_soft, p.accent_soft_text);
    Frame::default()
        .fill(p.accent_soft)
        .stroke(Stroke::new(1.0, p.accent))
        .corner_radius(CornerRadius::same((p.radius - 2.0).clamp(3.0, 10.0) as u8))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(20.0, 12.0), Sense::hover());
                for i in 0..3 {
                    let cx = r.left() + 3.5 + i as f32 * 6.5;
                    let alpha = match i {
                        0 => 0.45,
                        1 => 0.75,
                        _ => 1.0,
                    };
                    ui.painter().circle_filled(
                        pos2(cx, r.center().y),
                        2.3,
                        p.accent.gamma_multiply(alpha),
                    );
                }
                ui.label(TextToken::Aux.rich_text_static(text).color(fg));
            });
        });
}

/// 返回 true 表示用户点击关闭了反馈条。
fn draw_feedback_strip(ui: &mut Ui, p: &Palette, fb: &InlineFeedback) -> bool {
    let (fill, preferred_fg, tag) = match fb.kind {
        FeedbackKind::Info => (p.accent_soft, p.accent, "提示"),
        FeedbackKind::Ok => (p.ok_soft, p.ok, "已更新"),
        FeedbackKind::Warn => (p.warn_soft, p.warn, "注意"),
        FeedbackKind::Error => (p.danger_soft, p.danger, "错误"),
    };
    let fg = theme::readable_on(fill, preferred_fg);
    let body_fg = theme::readable_on(fill, p.text);
    let border = theme::blend(p.border, fg, if p.is_dark { 0.48 } else { 0.58 });
    let mut dismissed = false;

    let resp = Frame::default()
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same((p.radius - 2.0).clamp(3.0, 10.0) as u8))
        .inner_margin(Margin { left: 13, right: 10, top: 6, bottom: 6 })
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let close_reserve = 26.0;
                let text_w = (ui.available_width() - close_reserve).max(80.0);
                ui.allocate_ui_with_layout(vec2(text_w, 0.0), Layout::top_down(Align::LEFT), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(TextToken::Badge.rich_text_static(tag).color(fg));
                        ui.label(TextToken::Aux.rich_text_static(&fb.message).color(body_fg));
                    });
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (cr, resp) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
                    let c = if resp.hovered() { fg } else { body_fg };
                    let s = 4.0;
                    ui.painter().line_segment([pos2(cr.center().x - s, cr.center().y - s), pos2(cr.center().x + s, cr.center().y + s)], Stroke::new(1.5, c));
                    ui.painter().line_segment([pos2(cr.center().x + s, cr.center().y - s), pos2(cr.center().x - s, cr.center().y + s)], Stroke::new(1.5, c));
                    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, "关闭提示"));
                    if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        dismissed = true;
                    }
                });
            });
        });

    let bar = Rect::from_min_max(
        pos2(resp.response.rect.left() + 2.0, resp.response.rect.top() + 4.0),
        pos2(resp.response.rect.left() + 5.0, resp.response.rect.bottom() - 4.0),
    );
    ui.painter().rect_filled(bar, CornerRadius::same(2), fg);

    dismissed
}

fn draw_inline_notice(ui: &mut Ui, p: &Palette, kind: FeedbackKind, text: &str) {
    let (fill, preferred) = match kind {
        FeedbackKind::Warn => (p.warn_soft, p.warn),
        FeedbackKind::Error => (p.danger_soft, p.danger),
        _ => (p.accent_soft, p.accent),
    };
    let fg = theme::readable_on(fill, preferred);
    let body = theme::readable_on(fill, p.text);
    let border = theme::blend(p.border, fg, if p.is_dark { 0.45 } else { 0.55 });
    Frame::default()
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same((p.radius - 2.0).clamp(3.0, 10.0) as u8))
        .inner_margin(Margin::symmetric(9, 6))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let (ir, _) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
                paint_warn_icon(ui.painter(), ir, fg);
                ui.label(TextToken::Caption.rich_text_static(text).color(body));
            });
        });
}

#[derive(Clone, Copy)]
enum SegmentIcon {
    Microsoft,
    Offline,
}

#[allow(clippy::too_many_arguments)]
fn draw_segment_btn(
    ui: &mut Ui,
    p: &Palette,
    size: Vec2,
    radius: u8,
    label: &str,
    icon: SegmentIcon,
    active_tab: bool,
    is_current_mode: bool,
    dot_color: Color32,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let font_id = TextToken::Aux.font_id_static();
    let icon_w = 13.0;
    let dot_w = if is_current_mode { 10.0 } else { 0.0 };
    let text_budget = (rect.width() - icon_w - dot_w - 22.0).max(24.0);
    let shown = elide_string(ui, label, &font_id, text_budget);
    let text_w = measure_text(ui, &shown, &font_id);

    let painter = ui.painter();
    let fill = if active_tab {
        p.accent_soft
    } else if resp.hovered() {
        p.surface_alt
    } else {
        Color32::TRANSPARENT
    };
    let stroke = if active_tab {
        Stroke::new(1.3, p.accent)
    } else if resp.hovered() {
        Stroke::new(1.0, p.border)
    } else {
        Stroke::NONE
    };
    let fg = if active_tab {
        p.accent_soft_text
    } else {
        p.text
    };

    painter.rect_filled(rect, CornerRadius::same(radius), fill);
    if stroke != Stroke::NONE {
        painter.rect_stroke(rect, CornerRadius::same(radius), stroke, StrokeKind::Inside);
    }

    let content_w = icon_w + 6.0 + text_w + dot_w;
    let start_x = rect.center().x - content_w * 0.5;
    let cy = rect.center().y;

    let ir = Rect::from_min_size(pos2(start_x, cy - icon_w * 0.5), Vec2::splat(icon_w));
    match icon {
        SegmentIcon::Microsoft => paint_mini_ms_icon(painter, ir, if active_tab { p.accent } else { p.muted }),
        SegmentIcon::Offline => paint_mini_offline_icon(painter, ir, if active_tab { p.accent } else { p.muted }),
    }
    painter.text(pos2(ir.right() + 6.0, cy), Align2::LEFT_CENTER, &shown, font_id, fg);
    if is_current_mode {
        painter.circle_filled(pos2(ir.right() + 6.0 + text_w + 6.0, cy), 3.0, dot_color);
    }

    resp.widget_info(|| WidgetInfo::labeled(Role::Tab, true, label.to_owned()));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if shown != label {
        resp.on_hover_text(label.to_owned())
    } else {
        resp
    }
}

#[derive(Clone, Copy)]
enum BtnStyle {
    Primary,
    Ghost,
    DangerOutline,
    DangerSolid,
}

fn draw_btn(ui: &mut Ui, p: &Palette, label: &str, style: BtnStyle, enabled: bool) -> bool {
    let (fill, stroke, text_color) = if !enabled {
        (p.surface_alt, Stroke::new(1.0, p.border), p.faint)
    } else {
        match style {
            BtnStyle::Primary => (p.accent, Stroke::NONE, p.accent_text),
            BtnStyle::Ghost => (p.surface_alt, Stroke::new(1.0, p.border), p.text),
            BtnStyle::DangerOutline => (
                p.surface_alt,
                Stroke::new(1.0, p.danger),
                theme::readable_on(p.surface_alt, p.danger),
            ),
            BtnStyle::DangerSolid => (p.danger, Stroke::NONE, theme::readable_text_on(p.danger)),
        }
    };
    let r = (p.radius.max(3.0) - 2.0) as u8;
    let rich = if matches!(style, BtnStyle::Primary | BtnStyle::DangerSolid) {
        TextToken::BodyStrong.rich_text_static(label).color(text_color)
    } else {
        RichText::new(label).color(text_color)
    };
    let btn = egui::Button::new(rich)
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(r));
    ui.add_enabled(enabled, btn).clicked()
}

fn draw_status_pill(ui: &mut Ui, p: &Palette, text: &str, accent: Color32) {
    let fill = theme::blend(p.surface, accent, if p.is_dark { 0.22 } else { 0.12 });
    let fg = theme::readable_on(fill, accent);
    let border = theme::blend(p.border, fg, if p.is_dark { 0.45 } else { 0.50 });
    let font_id = TextToken::Caption.font_id_static();
    let text_w = measure_text(ui, text, &font_id);
    let size = vec2((text_w + 12.0).ceil(), 18.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(9), fill);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(9),
        Stroke::new(0.9, border),
        StrokeKind::Inside,
    );
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, font_id, fg);
}

fn draw_elided_text(
    ui: &mut Ui,
    text: &str,
    size: f32,
    strong: bool,
    color: Color32,
    max_width: f32,
) -> Response {
    let token = TextToken::for_legacy_size(size, strong);
    let font_id = token.font_id(ui.ctx());
    let shown = elide_string(ui, text, &font_id, max_width);
    let elided = shown != text;
    let rt = token.rich_text_colored(ui.ctx(), shown, color);
    let resp = ui.add(egui::Label::new(rt).selectable(false));
    if elided {
        resp.on_hover_text(text.to_owned())
    } else {
        resp
    }
}

fn draw_clickable_elided_text(
    ui: &mut Ui,
    text: &str,
    size: f32,
    strong: bool,
    color: Color32,
    max_width: f32,
) -> Response {
    let token = TextToken::for_legacy_size(size, strong);
    let font_id = token.font_id(ui.ctx());
    let shown = elide_string(ui, text, &font_id, max_width);
    let elided = shown != text;
    let rt = token.rich_text_colored(ui.ctx(), shown, color);
    let resp = ui.add(egui::Label::new(rt).sense(Sense::click()));
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, text.to_owned()));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if elided {
        resp.on_hover_text(text.to_owned())
    } else {
        resp
    }
}

fn measure_text(ui: &mut Ui, text: &str, font_id: &FontId) -> f32 {
    ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), font_id.clone(), Color32::WHITE).size().x)
}

/// 基于真实字体宽度的二分截断，适配超长 ASCII/CJK 文本与窄容器。
pub(crate) fn elide_string(ui: &mut Ui, text: &str, font_id: &FontId, max_width: f32) -> String {
    if max_width <= 0.0 || measure_text(ui, text, font_id) <= max_width {
        return text.to_owned();
    }
    let ell_w = measure_text(ui, "…", font_id);
    let budget = (max_width - ell_w).max(0.0);
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let cand: String = chars[..mid].iter().collect();
        if measure_text(ui, &cand, font_id) <= budget {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    if lo == 0 {
        "…".into()
    } else {
        format!("{}…", chars[..lo].iter().collect::<String>())
    }
}

fn short_uuid(uuid: &str, compact: bool) -> String {
    if !compact || uuid.len() <= 18 {
        return uuid.to_owned();
    }
    let head: String = uuid.chars().take(8).collect();
    let tail: String = uuid.chars().rev().take(6).collect::<String>().chars().rev().collect();
    format!("{head}…{tail}")
}

fn fnv1a_64(primary: &str, fallback: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let bytes = if !primary.is_empty() {
        primary.as_bytes()
    } else {
        fallback.as_bytes()
    };
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn paint_tiny_diamond(painter: &Painter, c: Pos2, r: f32, color: Color32) {
    let pts = vec![
        pos2(c.x, c.y - r),
        pos2(c.x + r, c.y),
        pos2(c.x, c.y + r),
        pos2(c.x - r, c.y),
    ];
    painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

fn paint_mini_ms_icon(painter: &Painter, rect: Rect, color: Color32) {
    let side = rect.width().min(rect.height()).max(1.0);
    let sq = Rect::from_center_size(rect.center(), Vec2::splat(side * 0.86));
    let gap = 1.4;
    let w = ((sq.width() - gap) * 0.5).max(1.0);
    for i in 0..4usize {
        let x = sq.left() + (i % 2) as f32 * (w + gap);
        let y = sq.top() + (i / 2) as f32 * (w + gap);
        painter.rect_filled(Rect::from_min_size(pos2(x, y), vec2(w, w)), CornerRadius::same(1), color);
    }
}

fn paint_mini_offline_icon(painter: &Painter, rect: Rect, color: Color32) {
    let side = rect.width().min(rect.height()).max(1.0);
    let sq = Rect::from_center_size(rect.center(), Vec2::splat(side * 0.88));
    let r = CornerRadius::same(2);
    painter.rect_stroke(sq, r, Stroke::new(1.3, color), StrokeKind::Inside);
    let c = sq.center();
    let d = side * 0.22;
    painter.rect_filled(Rect::from_center_size(pos2(c.x - d * 0.65, c.y - d * 0.2), vec2(d * 0.6, d * 0.6)), CornerRadius::ZERO, color);
    painter.rect_filled(Rect::from_center_size(pos2(c.x + d * 0.65, c.y - d * 0.2), vec2(d * 0.6, d * 0.6)), CornerRadius::ZERO, color);
    painter.rect_filled(Rect::from_center_size(pos2(c.x, c.y + d * 0.72), vec2(d * 1.4, d * 0.45)), CornerRadius::ZERO, color);
}

fn paint_warn_icon(painter: &Painter, rect: Rect, color: Color32) {
    let side = rect.width().min(rect.height()).max(1.0);
    let sq = Rect::from_center_size(rect.center(), Vec2::splat(side));
    let pts = vec![
        pos2(sq.center().x, sq.top() + side * 0.12),
        pos2(sq.right() - side * 0.10, sq.bottom() - side * 0.14),
        pos2(sq.left() + side * 0.10, sq.bottom() - side * 0.14),
    ];
    painter.add(Shape::Path(PathShape::closed_line(pts, Stroke::new(1.3, color))));
    painter.line_segment(
        [pos2(sq.center().x, sq.top() + side * 0.40), pos2(sq.center().x, sq.top() + side * 0.64)],
        Stroke::new(1.3, color),
    );
    painter.circle_filled(pos2(sq.center().x, sq.top() + side * 0.76), (side * 0.06).max(0.8), color);
}

fn paint_empty_profile_emblem(painter: &Painter, rect: Rect, p: &Palette) {
    let side = rect.width().min(rect.height()).max(1.0);
    let sq = Rect::from_center_size(rect.center(), Vec2::splat(side));
    let r = CornerRadius::same((side * 0.24) as u8);
    painter.rect_filled(sq, r, p.accent_soft);
    painter.rect_stroke(sq, r, Stroke::new(1.2, p.accent), StrokeKind::Inside);
    let c = sq.center();
    // 简约四芒星 + 头像轮廓弧
    let mut mesh = egui::Mesh::default();
    let ci = 0u32;
    mesh.colored_vertex(pos2(c.x, c.y - side * 0.10), p.accent);
    let outer = side * 0.24;
    let inner = side * 0.08;
    for i in 0..8usize {
        let rad = if i % 2 == 0 { outer } else { inner };
        let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * i as f32 / 4.0;
        mesh.colored_vertex(pos2(c.x + rad * a.cos(), c.y - side * 0.10 + rad * a.sin()), p.accent);
    }
    for i in 0..8u32 {
        mesh.add_triangle(ci, 1 + i, 1 + (i + 1) % 8);
    }
    painter.add(Shape::Mesh(Arc::new(mesh)));
    painter.line_segment(
        [pos2(c.x - side * 0.22, c.y + side * 0.24), pos2(c.x + side * 0.22, c.y + side * 0.24)],
        Stroke::new(1.6, p.accent),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use egui::{Event, Modifiers, PointerButton, RawInput};
    use startrail_core::model::{AppearancePreset, AppearanceSettings, AuthStatus, ThemeMode};

    fn test_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        theme::install_system_font(&ctx);
        ctx
    }

    fn sample_profile(name: &str) -> OfflineProfile {
        OfflineProfile::from_name(name, 1_700_000_000_000).unwrap()
    }

    fn collect_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, Rect)> {
        let mut out = Vec::new();
        for cs in shapes {
            if let Shape::Text(t) = &cs.shape {
                out.push((t.galley.job.text.clone(), cs.shape.visual_bounding_rect()));
            }
        }
        out
    }

    fn assert_all_vertices_finite(ctx: &egui::Context, shapes: Vec<egui::epaint::ClippedShape>) {
        let prims = ctx.tessellate(shapes, 1.0);
        assert!(!prims.is_empty(), "应产生真实绘制图元");
        for cp in prims {
            if let egui::epaint::Primitive::Mesh(mesh) = cp.primitive {
                assert!(mesh.is_valid());
                for v in &mesh.vertices {
                    assert!(v.pos.x.is_finite() && v.pos.y.is_finite());
                    assert!(v.uv.x.is_finite() && v.uv.y.is_finite());
                }
            }
        }
    }

    #[test]
    fn nickname_validation_matches_core_rules_and_detects_duplicates() {
        let existing = vec![sample_profile("Steve_01")];
        assert_eq!(validate_offline_nickname("", &existing), NicknameValidation::Empty);
        assert_eq!(
            validate_offline_nickname("ab", &existing),
            NicknameValidation::TooShort { len: 2 }
        );
        assert_eq!(
            validate_offline_nickname("12345678901234567", &existing),
            NicknameValidation::TooLong { len: 17 }
        );
        assert_eq!(
            validate_offline_nickname("中文名", &existing),
            NicknameValidation::InvalidChars
        );
        assert_eq!(
            validate_offline_nickname("bad name", &existing),
            NicknameValidation::InvalidChars
        );
        assert_eq!(
            validate_offline_nickname("steve_01", &existing),
            NicknameValidation::Duplicate { existing_name: "Steve_01".into() }
        );
        let ok = validate_offline_nickname("Alex_99", &existing);
        assert!(ok.is_valid());
        assert_eq!(
            ok,
            NicknameValidation::Valid {
                preview_uuid: offline_uuid_for_name("Alex_99").unwrap(),
            }
        );
    }

    #[test]
    fn offline_avatar_is_deterministic_finite_and_handles_zero_rect() {
        let ctx = test_ctx();
        let p = theme::for_mode(ThemeMode::Dark);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(200.0, 200.0));
        let prof = sample_profile("StarRunner_01");

        let run_once = || {
            let mut out = ctx.run_ui(RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                let (r, _) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::hover());
                paint_offline_avatar(ui.painter(), r, &prof.name, &prof.uuid, &p);
                paint_offline_avatar(ui.painter(), Rect::NOTHING, &prof.name, &prof.uuid, &p);
                paint_microsoft_avatar(ui.painter(), r, true, &p);
                paint_microsoft_avatar(ui.painter(), Rect::NOTHING, false, &p);
            });
            out.textures_delta.clear();
            let count = out.shapes.len();
            assert_all_vertices_finite(&ctx, out.shapes);
            count
        };
        let a = run_once();
        let b = run_once();
        assert_eq!(a, b);
        assert!(a >= 8, "离线与正版程序化头像应绘制多层几何图形");
    }

    #[test]
    fn offline_mode_never_claims_official_signed_in_and_adapts_to_narrow_width() {
        let ctx = test_ctx();
        let long_prof = sample_profile("WWWWWWWWWWWWWWWW"); // 16位最宽 ASCII
        let snap = AccountSnapshot {
            mode: AccountMode::Offline,
            active_offline: Some(long_prof.clone()),
            offline_profiles: vec![long_prof.clone(), sample_profile("Alex")],
            microsoft: AuthStatus {
                signed_in: true,
                username: Some("OfficialPlayer".into()),
                uuid: Some("12345678-1234-1234-1234-123456789abc".into()),
                client_id_configured: true,
                ..Default::default()
            },
        };
        assert!(!snap.is_official_signed_in());

        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            for preset in AppearancePreset::ALL {
                let p = theme::palette_for(mode, &AppearanceSettings::with_preset(preset));
                for width in [300.0_f32, 380.0, 520.0] {
                    let mut ui_state = AccountCenterUi::default();
                    let screen = Rect::from_min_size(Pos2::ZERO, vec2(width, 900.0));
                    let mut out = ctx.run_ui(RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                        ui.set_width(width);
                        let _ = ui_state.show(ui, &p, &snap, false);
                        let _ = draw_account_badge_card(ui, &p, &snap, false);
                        let _ = draw_compact_account_pill(ui, &p, &snap);
                    });
                    out.textures_delta.clear();
                    let texts = collect_texts(&out.shapes);
                    let joined: String = texts.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>().join(" ");
                    assert!(joined.contains("本地离线档案"), "离线模式应明确标注本地离线档案");
                    assert!(!joined.contains("微软正版 · 已登录"), "离线模式绝不可显示微软正版已登录");
                    assert!(!joined.contains("正版 · OfficialPlayer"), "离线胶囊绝不可借用正版名");
                    for cs in &out.shapes {
                        // 空 Shape::Noop / 空 Shape::Vec / 空 TextEdit galley 不产出任何 mesh。
                        if matches!(&cs.shape, Shape::Noop)
                            || matches!(&cs.shape, Shape::Vec(v) if v.is_empty())
                            || matches!(&cs.shape, Shape::Text(t) if t.galley.job.text.is_empty())
                        {
                            continue;
                        }
                        let r = cs.shape.visual_bounding_rect();
                        if !r.is_positive() && r == Rect::NOTHING {
                            continue;
                        }
                        assert!(
                            r.min.x.is_finite() && r.max.x.is_finite()
                                && r.min.x >= -2.0 && r.max.x <= width + 4.0,
                            "窄宽 {width} ({mode:?}/{preset:?}) 横向溢出: {r:?}"
                        );
                    }
                    let prims = ctx.tessellate(out.shapes, 1.0);
                    assert!(!prims.is_empty());
                    for cp in prims {
                        if let egui::epaint::Primitive::Mesh(mesh) = cp.primitive {
                            assert!(mesh.is_valid());
                            for v in &mesh.vertices {
                                assert!(v.pos.x.is_finite() && v.pos.y.is_finite());
                                assert!(
                                    v.pos.x >= -2.0 && v.pos.x <= width + 4.0,
                                    "窄宽 {width} ({mode:?}/{preset:?}) 实际网格顶点横向溢出: {:?}",
                                    v.pos
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn interactive_create_select_delete_confirm_and_switch_actions() {
        let ctx = test_ctx();
        let p = theme::for_mode(ThemeMode::Dark);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(520.0, 820.0));
        let steve = sample_profile("Steve");
        let alex = sample_profile("Alex");
        let snap = AccountSnapshot {
            mode: AccountMode::Offline,
            active_offline: Some(steve.clone()),
            offline_profiles: vec![alex.clone(), steve.clone()],
            microsoft: AuthStatus {
                signed_in: true,
                username: Some("GenuineMs".into()),
                client_id_configured: true,
                ..Default::default()
            },
        };

        let mut ui_state = AccountCenterUi::default();
        ui_state.nickname_input = "NewPlayer_7".into();

        // 辅助：先绘一帧定位按钮中心，再点击并收集 AccountAction。
        let click_label = |ui_state: &mut AccountCenterUi, target: &str| -> Option<AccountAction> {
            let mut warmup = ctx.run_ui(RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                let _ = ui_state.show(ui, &p, &snap, false);
            });
            warmup.textures_delta.clear();
            let texts = collect_texts(&warmup.shapes);
            let pos = texts
                .iter()
                .find(|(t, _)| t == target)
                .map(|(_, r)| r.center())
                .unwrap_or_else(|| panic!("未找到按钮文本「{target}」，当前文本：{:?}", texts.iter().map(|(t, _)| t).collect::<Vec<_>>()));

            let mut moved = RawInput { screen_rect: Some(screen), ..Default::default() };
            moved.events.push(Event::PointerMoved(pos));
            let mut h = ctx.run_ui(moved, |ui| { let _ = ui_state.show(ui, &p, &snap, false); });
            h.textures_delta.clear();

            let mut click_in = RawInput { screen_rect: Some(screen), ..Default::default() };
            click_in.events.push(Event::PointerMoved(pos));
            click_in.events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
            click_in.events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
            let mut emitted = None;
            let mut out = ctx.run_ui(click_in, |ui| {
                emitted = ui_state.show(ui, &p, &snap, false);
            });
            out.textures_delta.clear();
            emitted
        };

        // 1. 创建新离线档案
        assert_eq!(
            click_label(&mut ui_state, "创建并启用"),
            Some(AccountAction::CreateOffline("NewPlayer_7".into()))
        );

        // 2. 切换至未启用的 Alex 档案
        assert_eq!(
            click_label(&mut ui_state, "切换使用"),
            Some(AccountAction::SelectOffline(alex.id.clone()))
        );

        // Each profile's skin editor is addressed by the exact offline UUID.
        let action=click_label(&mut ui_state,"自定义皮肤");
        assert!(matches!(action,Some(AccountAction::OpenOfflineSkin(id)) if id==alex.id||id==steve.id));

        // 3. 删除需二次确认：首次点击“删除”不发 DeleteOffline，进入确认态
        assert_eq!(click_label(&mut ui_state, "删除"), None);
        assert!(ui_state.confirm_delete_id.is_some());
        let expected_del = ui_state.confirm_delete_id.clone().unwrap();
        assert_eq!(
            click_label(&mut ui_state, "确认删除"),
            Some(AccountAction::DeleteOffline(expected_del))
        );
        assert_eq!(ui_state.confirm_delete_id, None);

        // 4. 切回微软正版
        assert_eq!(
            click_label(&mut ui_state, "切回微软正版"),
            Some(AccountAction::SwitchMicrosoft)
        );
    }

    #[test]
    fn empty_state_busy_and_error_feedback_render_cleanly() {
        let ctx = test_ctx();
        let p = theme::for_mode(ThemeMode::Light);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(460.0, 720.0));
        let snap = AccountSnapshot::default();

        let mut ui_state = AccountCenterUi::default();
        ui_state.active_tab = AccountTab::Offline;
        ui_state.on_error("该离线档案昵称已存在，请换一个昵称");

        let mut props = AccountCenterProps::new(&snap);
        props.busy = true;
        props.busy_label = Some("正在创建离线档案…");

        let mut out = ctx.run_ui(RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            let _ = ui_state.show_with_props(ui, &p, props);
        });
        out.textures_delta.clear();
        let texts: Vec<String> = collect_texts(&out.shapes).into_iter().map(|(t, _)| t).collect();
        let joined = texts.join(" ");
        assert!(joined.contains("还没有本地离线档案"));
        assert!(joined.contains("正在创建离线档案…"));
        assert!(joined.contains("该离线档案昵称已存在"));
        assert_all_vertices_finite(&ctx, out.shapes);

        // 覆盖 warn/clear_feedback 与微软面板动作
        ui_state.feedback = Some(InlineFeedback::warn("网络离线提示"));
        assert_eq!(ui_state.feedback.as_ref().unwrap().kind, FeedbackKind::Warn);
        ui_state.clear_feedback();
        assert!(ui_state.feedback.is_none());

        let ms_snap = AccountSnapshot {
            mode: AccountMode::Microsoft,
            active_offline: None,
            offline_profiles: Vec::new(),
            microsoft: AuthStatus {
                signed_in: true,
                username: Some("OfficialHero".into()),
                uuid: Some("12345678-1234-1234-1234-123456789abc".into()),
                client_id_configured: true,
                ..Default::default()
            },
        };
        let mut ms_ui = AccountCenterUi::default();
        let mut warmup = ctx.run_ui(RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            let _ = ms_ui.show(ui, &p, &ms_snap, false);
        });
        warmup.textures_delta.clear();
        let ms_texts = collect_texts(&warmup.shapes);
        for (label, expected) in [
            ("重新登录 / 更换账号", AccountAction::OpenMsLogin),
            ("退出登录", AccountAction::LogoutMicrosoft),
        ] {
            let pos = ms_texts.iter().find(|(t, _)| t == label).map(|(_, r)| r.center()).unwrap();
            let mut moved = RawInput { screen_rect: Some(screen), ..Default::default() };
            moved.events.push(Event::PointerMoved(pos));
            let mut w = ctx.run_ui(moved, |ui| { let _ = ms_ui.show(ui, &p, &ms_snap, false); });
            w.textures_delta.clear();

            let mut click = RawInput { screen_rect: Some(screen), ..Default::default() };
            click.events.push(Event::PointerMoved(pos));
            click.events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
            click.events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
            let mut got = None;
            let mut o = ctx.run_ui(click, |ui| { got = ms_ui.show(ui, &p, &ms_snap, false); });
            o.textures_delta.clear();
            assert_eq!(got, Some(expected));
        }
    }
}
