//! 稳定跨模块数据契约（与各并行 worker 共享）。
//! 所有外部 JSON 字段名使用 camelCase，与参考实现兼容；新增模块只需实现 `contracts.rs` 中的 trait。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LoaderType {
    Vanilla,
    Fabric,
    Forge,
    NeoForge,
}

impl Default for LoaderType {
    fn default() -> Self {
        LoaderType::Vanilla
    }
}

impl LoaderType {
    pub fn as_str(&self) -> &'static str {
        match self {
            LoaderType::Vanilla => "vanilla",
            LoaderType::Fabric => "fabric",
            LoaderType::Forge => "forge",
            LoaderType::NeoForge => "neoforge",
        }
    }
    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "vanilla" => Some(LoaderType::Vanilla),
            "fabric" => Some(LoaderType::Fabric),
            "forge" => Some(LoaderType::Forge),
            "neoforge" => Some(LoaderType::NeoForge),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReleaseType {
    Release,
    Snapshot,
    OldAlpha,
    OldBeta,
    Modified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    Dark,
    Light,
}
impl Default for ThemeMode {
    fn default() -> Self {
        ThemeMode::Light
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    #[default]
    Queued,
    Running,
    Done,
    Error,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskKind {
    #[default]
    Version,
    Asset,
    Library,
    Mod,
    Modpack,
    Installer,
    Java,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskInfo {
    pub id: String,
    pub kind: TaskKind,
    pub title: String,
    pub status: TaskStatus,
    pub progress: f32,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub message: String,
    pub error: Option<String>,
    pub cancellable: bool,
    pub retryable: bool,
    pub created_at: u64,
    pub updated_at: u64,
    pub target: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct VersionManifestEntry {
    pub id: String,
    #[serde(rename = "type")]
    pub release_type: String,
    pub url: String,
    pub time: String,
    pub release_time: String,
    pub sha1: Option<String>,
    pub compliance_level: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct VersionManifestLatest {
    pub release: String,
    pub snapshot: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct VersionManifest {
    pub latest: VersionManifestLatest,
    pub versions: Vec<VersionManifestEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct InstalledVersion {
    pub id: String,
    #[serde(rename = "type")]
    pub release_type: String,
    pub loader: LoaderType,
    pub loader_version: Option<String>,
    pub inherits_from: Option<String>,
    pub main_class: Option<String>,
    pub installed_at: u64,
    pub source: String,
    pub jar_sha1: Option<String>,
    pub json_sha1: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct RequiredFile {
    pub project_id: u64,
    pub file_id: u64,
    pub required: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct MrpackMeta {
    pub game_version: String,
    pub loader_version: Option<String>,
    pub required_files: Vec<RequiredFile>,
    pub optional_installed: Vec<String>,
    pub skipped_files: Vec<String>,
    pub applied_overrides: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ModpackMeta {
    pub source: Option<String>,
    pub name: String,
    pub version: String,
    pub project_id: Option<u64>,
    pub file_id: Option<u64>,
    pub required_files: Vec<RequiredFile>,
    pub mrpack: Option<MrpackMeta>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Instance {
    pub id: String,
    pub name: String,
    pub version_id: String,
    pub loader: LoaderType,
    pub loader_version: Option<String>,
    pub game_dir_mode: String, // "isolated" | "shared"
    pub game_dir_name: Option<String>,
    pub java_path: Option<String>,
    pub memory_mb: u32,
    pub window_width: u32,
    pub window_height: u32,
    pub fullscreen: bool,
    pub jvm_args: String,
    pub notes: Option<String>,
    pub accent: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub last_played: Option<u64>,
    pub modpack: Option<ModpackMeta>,
}

impl Default for Instance {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            version_id: String::new(),
            loader: LoaderType::Vanilla,
            loader_version: None,
            game_dir_mode: "isolated".into(),
            game_dir_name: None,
            java_path: None,
            memory_mb: 2048,
            window_width: 1280,
            window_height: 720,
            fullscreen: false,
            jvm_args: String::new(),
            notes: None,
            accent: "#4f8cff".into(),
            created_at: 0,
            updated_at: 0,
            last_played: None,
            modpack: None,
        }
    }
}

/// R4 外观预设：决定调色板、字体层级与背景基调。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AppearancePreset {
    #[default]
    Starport,
    Aomori,
    Amber,
    Twilight,
}

impl AppearancePreset {
    pub const ALL: [Self; 4] = [Self::Starport, Self::Aomori, Self::Amber, Self::Twilight];

    pub fn label(self) -> &'static str {
        match self {
            Self::Starport => "星港",
            Self::Aomori => "青森",
            Self::Amber => "琥珀",
            Self::Twilight => "暮紫",
        }
    }
}

/// 界面密度。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum LayoutDensity {
    Compact,
    #[default]
    Comfortable,
    Spacious,
}

/// 背景来源：无背景 / 程序化渐变 / 用户自定义图片。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum BackgroundKind {
    #[default]
    None,
    Procedural,
    Image,
}

/// 动效偏好。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum MotionPreference {
    #[default]
    Full,
    Reduced,
}

/// R4 外观与交互自定义设置；嵌套于 `Settings.appearance`，缺省字段使用默认值。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppearanceSettings {
    pub preset: AppearancePreset,
    /// `#RRGGBB`；`None` 表示使用预设强调色。
    pub accent: Option<String>,
    /// 圆角半径 0..=18。
    pub corner_radius: f32,
    pub density: LayoutDensity,
    pub background: BackgroundKind,
    /// 安全相对路径，仅允许 `backgrounds/<name>.png|jpg|jpeg`。
    pub background_image: Option<String>,
    /// 背景亮度 0.25..=1.5。
    pub background_brightness: f32,
    /// 背景不透明度 0.0..=1.0。
    pub background_opacity: f32,
    pub motion: MotionPreference,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            preset: AppearancePreset::Starport,
            accent: None,
            corner_radius: 10.0,
            density: LayoutDensity::Comfortable,
            background: BackgroundKind::None,
            background_image: None,
            background_brightness: 1.0,
            background_opacity: 0.85,
            motion: MotionPreference::Full,
        }
    }
}

impl AppearanceSettings {
    pub fn with_preset(preset: AppearancePreset) -> Self {
        Self {
            preset,
            ..Self::default()
        }
    }

    /// 收敛数值范围、规范化强调色，并丢弃不安全的背景图路径。
    pub fn sanitized(&self) -> Self {
        let accent = self
            .accent
            .as_deref()
            .map(str::trim)
            .filter(|v| {
                v.len() == 7
                    && v.starts_with('#')
                    && v[1..].bytes().all(|b| b.is_ascii_hexdigit())
            })
            .map(str::to_owned);
        let background_image = self
            .background_image
            .as_deref()
            .and_then(safe_background_image);
        Self {
            preset: self.preset,
            accent,
            corner_radius: clamp_finite(self.corner_radius, 0.0, 18.0, 10.0),
            density: self.density,
            background: self.background,
            background_image,
            background_brightness: clamp_finite(self.background_brightness, 0.25, 1.5, 1.0),
            background_opacity: clamp_finite(self.background_opacity, 0.0, 1.0, 0.85),
            motion: self.motion,
        }
    }
}

fn clamp_finite(v: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v.clamp(min, max)
    } else {
        fallback
    }
}

/// 背景图只允许 `backgrounds/<filename>` 严格两组件且为 png/jpg/jpeg。
/// 统一 `/` 与 `\`（含 Windows `PathBuf` 分隔符）为规范 `/` 形式；
/// 先经 `safe_relative_path` 拒绝绝对、UNC、盘符、ADS 与 `..` 遍历。
fn safe_background_image(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > 4096 {
        return None;
    }
    let rel = crate::paths::safe_relative_path(raw).ok()?;
    let comps: Vec<_> = rel.components().collect();
    if comps.len() != 2 {
        return None;
    }
    let dir = comps[0].as_os_str().to_str()?;
    #[cfg(windows)]
    let dir_ok = dir.eq_ignore_ascii_case("backgrounds");
    #[cfg(not(windows))]
    let dir_ok = dir == "backgrounds";
    if !dir_ok {
        return None;
    }
    let name = comps[1].as_os_str().to_str()?;
    if name.is_empty() || name.contains(['/', '\\']) {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    let has_valid_ext = [".png", ".jpg", ".jpeg"]
        .iter()
        .any(|ext| lower.ends_with(ext) && lower.len() > ext.len());
    if !has_valid_ext {
        return None;
    }
    Some(format!("backgrounds/{name}"))
}

/// 账号模式：默认 Microsoft（正版在线），可显式选择本地 Offline 档案。
/// 仅影响本地启动身份，不禁用版本/资源下载等合法联网功能。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccountMode {
    #[default]
    Microsoft,
    Offline,
}

impl AccountMode {
    pub fn is_offline(self) -> bool {
        matches!(self, Self::Offline)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Microsoft => "微软正版账号",
            Self::Offline => "本地离线档案",
        }
    }
}

/// 本地皮肤的经典四像素手臂 / 纤细三像素手臂模型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum SkinModel {
    #[default]
    Classic,
    Slim,
}

/// Normalized 64×64 RGBA pixels, stored locally with the offline profile.
/// No path, remote URL, account secret, or executable image metadata is saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct OfflineSkin {
    pub model: SkinModel,
    rgba_hex: String,
    revision: String,
}

impl OfflineSkin {
    pub const PIXELS: usize = 64*64*4;
    pub fn from_rgba(model: SkinModel, rgba: &[u8]) -> Option<Self> {
        if rgba.len()!=Self::PIXELS { return None; }
        use sha2::{Digest,Sha256};
        let revision=hex::encode(Sha256::digest(rgba));
        Some(Self { model, rgba_hex:hex::encode(rgba), revision })
    }
    pub fn rgba(&self)->Option<Vec<u8>> {
        if self.rgba_hex.len()!=Self::PIXELS*2 || self.revision.len()!=64 {return None;}
        let bytes=hex::decode(&self.rgba_hex).ok()?;
        use sha2::{Digest,Sha256};
        if bytes.len()!=Self::PIXELS || hex::encode(Sha256::digest(&bytes))!=self.revision {return None;}
        Some(bytes)
    }
    pub fn revision(&self)->&str { &self.revision }
}

fn deserialize_offline_skin<'de,D:serde::Deserializer<'de>>(d:D)->std::result::Result<Option<OfflineSkin>,D::Error>{
    let value=serde_json::Value::deserialize(d)?;
    let skin=serde_json::from_value::<OfflineSkin>(value).ok().filter(|skin|skin.rgba().is_some());
    Ok(skin)
}

/// 本地离线账号档案：不包含任何微软/XSTS/访问令牌，仅用于用户有权使用的本地游戏。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct OfflineProfile {
    /// 稳定 ID，等于规范化的离线 UUID（带连字符）。
    pub id: String,
    pub name: String,
    pub uuid: String,
    pub created_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "deserialize_offline_skin")]
    pub skin: Option<OfflineSkin>,
}

impl OfflineProfile {
    /// 校验经典离线昵称：3–16 位 ASCII 字母、数字或下划线。
    pub fn valid_name(name: &str) -> bool {
        (3..=16).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    }

    /// 从已校验昵称确定性构造离线档案；ID 与 UUID 一致。
    pub fn from_name(name: &str, created_at: u64) -> Option<Self> {
        let uuid = offline_uuid_for_name(name)?;
        Some(Self {
            id: uuid.clone(),
            name: name.to_owned(),
            uuid,
            created_at,
            skin: None,
        })
    }

    /// 磁盘/内存中的档案必须完整且 UUID 与昵称严格一致，拒绝篡改条目。
    pub fn is_consistent(&self) -> bool {
        !self.id.is_empty()
            && self.id.len() <= 64
            && Self::valid_name(&self.name)
            && offline_uuid_for_name(&self.name).as_deref() == Some(self.uuid.as_str())
            && self.id == self.uuid
    }
}

/// 经典 Minecraft 离线 UUID：`UUID.nameUUIDFromBytes("OfflinePlayer:" + name)`
/// 即 MD5 后设置 UUID v3 版本位与 RFC 4122 variant 位。
pub fn offline_uuid_for_name(name: &str) -> Option<String> {
    if !OfflineProfile::valid_name(name) {
        return None;
    }
    let mut digest = *md5::compute(format!("OfflinePlayer:{name}"));
    digest[6] = (digest[6] & 0x0f) | 0x30;
    digest[8] = (digest[8] & 0x3f) | 0x80;
    Some(format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]),
        u16::from_be_bytes([digest[4], digest[5]]),
        u16::from_be_bytes([digest[6], digest[7]]),
        u16::from_be_bytes([digest[8], digest[9]]),
        u64::from_be_bytes([
            digest[10], digest[11], digest[12], digest[13], digest[14], digest[15], 0, 0,
        ]) >> 16
    ))
}

/// UI 当前账号快照：把微软正版状态与离线档案并列呈现，绝不把离线标记为正版登录。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct AccountSnapshot {
    pub mode: AccountMode,
    pub active_offline: Option<OfflineProfile>,
    pub offline_profiles: Vec<OfflineProfile>,
    pub microsoft: AuthStatus,
}

impl AccountSnapshot {
    /// 当前账号展示昵称；离线模式只返回离线档案昵称，绝不借用正版用户名。
    pub fn display_name(&self) -> Option<&str> {
        match self.mode {
            AccountMode::Microsoft => self.microsoft.username.as_deref(),
            AccountMode::Offline => self.active_offline.as_ref().map(|p| p.name.as_str()),
        }
    }

    /// 仅当处于 Microsoft 模式且存在有效正版登录时为 true；离线模式恒 false。
    pub fn is_official_signed_in(&self) -> bool {
        self.mode == AccountMode::Microsoft && self.microsoft.signed_in
    }
}

/// 本地主页区块偏好：仅声明显示开关，不执行任意远程代码或加载网页。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HomeSections {
    /// R10 旧字段保留反序列化兼容；R11 主页不再显示重复快捷入口。
    pub shortcuts: bool,
    pub recent_instances: bool,
    pub tasks: bool,
    pub game_news: bool,
    pub announcements: bool,
    pub custom_content: bool,
}

impl Default for HomeSections {
    fn default() -> Self {
        Self { shortcuts: false, recent_instances: true, tasks: true, game_news: true, announcements: true, custom_content: false }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub theme: ThemeMode,
    pub data_dir: String,
    pub download_concurrency: u32,
    pub max_retries: u32,
    pub java_path: Option<String>,
    pub memory_mb: u32,
    pub close_on_launch: bool,
    pub close_after_game_exit: bool,
    pub microsoft_client_id: String,
    pub demo_mode: bool,
    pub cf_key_stored: bool,
    pub cf_key_encrypted: bool,
    /// R4 外观设置；旧版无此字段的 config.json 自动使用默认值。
    #[serde(default)]
    pub appearance: AppearanceSettings,
    #[serde(default)]
    pub home_sections: HomeSections,
    /// 本地纯文本主页内容，不解释 HTML、链接或脚本。
    #[serde(default)]
    pub home_custom_text: String,
    /// 账号模式；旧版配置缺省为 Microsoft（正版在线）。
    #[serde(default)]
    pub account_mode: AccountMode,
    /// 最近/当前选中的离线档案 ID；仅当 accountMode 为 offline 时生效。
    #[serde(default)]
    pub selected_offline_id: Option<String>,
}

impl Settings {
    pub fn with_defaults(data_dir: String) -> Self {
        Self {
            theme: ThemeMode::Light,
            data_dir,
            download_concurrency: 4,
            max_retries: 2,
            java_path: None,
            memory_mb: 2048,
            close_on_launch: false,
            close_after_game_exit: false,
            microsoft_client_id: crate::constants::PLACEHOLDER_MS_CLIENT_ID.into(),
            demo_mode: false,
            cf_key_stored: false,
            cf_key_encrypted: false,
            appearance: AppearanceSettings::default(),
            home_sections: HomeSections::default(),
            home_custom_text: String::new(),
            account_mode: AccountMode::Microsoft,
            selected_offline_id: None,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self::with_defaults(String::new())
    }
}

/// 仅允许补丁中出现的字段；避免整份 Settings 覆盖导致未知字段丢失。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SettingsPatch {
    pub theme: Option<ThemeMode>,
    pub download_concurrency: Option<u32>,
    pub max_retries: Option<u32>,
    pub java_path: Option<String>,
    pub memory_mb: Option<u32>,
    pub close_on_launch: Option<bool>,
    pub close_after_game_exit: Option<bool>,
    pub microsoft_client_id: Option<String>,
    pub demo_mode: Option<bool>,
    pub appearance: Option<AppearanceSettings>,
    pub home_sections: Option<HomeSections>,
    pub home_custom_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct StoredAuth {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub username: String,
    pub uuid: String,
    pub xuid: Option<String>,
    pub expires_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct AuthStatus {
    pub signed_in: bool,
    pub username: Option<String>,
    pub uuid: Option<String>,
    pub expires_at: Option<u64>,
    pub client_id_configured: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct DeviceCodeSession {
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct JavaInfo {
    pub path: String,
    pub version: String,
    pub major: u32,
    pub architecture: String,
    pub source: String,
    pub valid: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct JavaRuntimeResolution {
    pub java: Option<JavaInfo>,
    pub java_path: Option<String>,
    pub major: u32,
    pub version: Option<String>,
    pub image_type: Option<String>,
    pub reused: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct LaunchResult {
    pub ok: bool,
    pub pid: Option<u32>,
    pub reason: Option<String>,
    pub warning: Option<String>,
    pub command_preview: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct RunningProcess {
    pub instance_id: String,
    pub pid: u32,
    pub started_at: u64,
    pub exit_code: Option<i32>,
    pub running: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct LogEntry {
    pub id: u64,
    pub instance_id: String,
    pub timestamp: u64,
    pub level: String, // info | warn | error | debug
    pub source: String, // launcher | stdout | stderr
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct InstanceDirSummary {
    pub exists: bool,
    pub file_count: u64,
    pub total_bytes: u64,
    pub mod_count: u64,
    pub has_saves: bool,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct LocalMod {
    pub file_name: String,
    pub size: u64,
    pub enabled: bool,
    pub sha1: Option<String>,
    pub title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct LoaderOption {
    pub loader: LoaderType,
    pub version: String,
    pub recommended: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct LoaderListResult {
    pub fabric: Vec<LoaderOption>,
    pub forge: Vec<LoaderOption>,
    pub neoforge: Vec<LoaderOption>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct SearchQuery {
    pub source: String, // "curseforge" | "modrinth"
    pub text: String,
    pub class_id: Option<u32>,
    pub game_version: Option<String>,
    pub loader: Option<String>,
    pub sort: Option<String>,
    pub page: u32,
    pub page_size: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct CFKeyStatus {
    pub configured: bool,
    pub is_placeholder: bool,
    pub encrypted: bool,
    pub source: String, // stored | env | none
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct CFFile {
    pub id: u64,
    pub mod_id: u64,
    pub display_name: String,
    pub file_name: String,
    pub release_type: u32,
    pub file_date: String,
    pub file_length: u64,
    pub game_versions: Vec<String>,
    pub loaders: Vec<String>,
    pub download_url: Option<String>,
    pub sha1: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ModrinthFile {
    pub filename: String,
    pub url: String,
    pub sha1: Option<String>,
    pub sha512: Option<String>,
    pub size: u64,
    pub primary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ModrinthVersion {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub version_number: String,
    pub game_versions: Vec<String>,
    pub loaders: Vec<String>,
    pub release_type: String,
    pub date_published: String,
    pub files: Vec<ModrinthFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct MrpackOptionalFile {
    pub path: String,
    pub file_size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct MrpackPickSummary {
    pub token: String,
    pub file_name: String,
    pub name: String,
    pub version_id: String,
    pub summary: Option<String>,
    pub loader: LoaderType,
    pub loader_version: Option<String>,
    pub required_files: Vec<RequiredFile>,
    pub required_bytes: u64,
    pub optional_files: Vec<MrpackOptionalFile>,
    pub skipped_files: Vec<String>,
    pub warnings: Vec<String>,
    pub overrides: Vec<String>,
    pub ignored_server_entries: Vec<String>,
}

/// 版本 JSON 核心字段（原版/加载器继承链）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct VersionJson {
    pub id: String,
    #[serde(rename = "type")]
    pub release_type: Option<String>,
    pub inherits_from: Option<String>,
    pub jar: Option<String>,
    pub main_class: Option<String>,
    pub minecraft_version: Option<String>,
    pub assets: Option<String>,
    pub asset_index: Option<serde_json::Value>,
    pub downloads: Option<serde_json::Value>,
    pub libraries: Vec<serde_json::Value>,
    pub arguments: Option<serde_json::Value>,
    pub minecraft_arguments: Option<String>,
    pub java_version: Option<serde_json::Value>,
    pub logging: Option<serde_json::Value>,
}

/// 通用分页结构。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total_items: u64,
    pub page: u32,
    pub page_size: u32,
    pub total_pages: u32,
}

pub type CFMod = BTreeMap<String, serde_json::Value>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_presets_labels_and_serde() {
        assert_eq!(AppearancePreset::ALL.len(), 4);
        assert_eq!(AppearancePreset::Starport.label(), "星港");
        assert_eq!(AppearancePreset::Aomori.label(), "青森");
        assert_eq!(AppearancePreset::Amber.label(), "琥珀");
        assert_eq!(AppearancePreset::Twilight.label(), "暮紫");
        assert_eq!(serde_json::to_string(&AppearancePreset::Aomori).unwrap(), "\"aomori\"");
        assert_eq!(serde_json::to_string(&LayoutDensity::Spacious).unwrap(), "\"spacious\"");
        assert_eq!(serde_json::to_string(&BackgroundKind::Procedural).unwrap(), "\"procedural\"");
        assert_eq!(serde_json::to_string(&MotionPreference::Reduced).unwrap(), "\"reduced\"");
        assert_eq!(
            serde_json::from_str::<AppearancePreset>("\"twilight\"").unwrap(),
            AppearancePreset::Twilight
        );
    }

    #[test]
    fn appearance_defaults_and_partial_json() {
        let d = AppearanceSettings::default();
        assert_eq!(d.preset, AppearancePreset::Starport);
        assert_eq!(d.accent, None);
        assert_eq!(d.corner_radius, 10.0);
        assert_eq!(d.density, LayoutDensity::Comfortable);
        assert_eq!(d.background, BackgroundKind::None);
        assert_eq!(d.background_image, None);
        assert_eq!(d.background_brightness, 1.0);
        assert_eq!(d.background_opacity, 0.85);
        assert_eq!(d.motion, MotionPreference::Full);
        assert_eq!(AppearanceSettings::with_preset(AppearancePreset::Amber).preset, AppearancePreset::Amber);

        let partial: AppearanceSettings = serde_json::from_str(
            r#"{"preset":"aomori","density":"compact","motion":"reduced"}"#,
        )
        .unwrap();
        assert_eq!(partial.preset, AppearancePreset::Aomori);
        assert_eq!(partial.density, LayoutDensity::Compact);
        assert_eq!(partial.motion, MotionPreference::Reduced);
        assert_eq!(partial.corner_radius, 10.0);
        assert_eq!(partial.background_opacity, 0.85);
        assert_eq!(partial.background, BackgroundKind::None);
        let explicit: AppearanceSettings = serde_json::from_str(r#"{"background":"procedural"}"#).unwrap();
        assert_eq!(explicit.background, BackgroundKind::Procedural);

        // camelCase 字段序列化兼容旧版 JSON 契约。
        let s = Settings::with_defaults("data".into());
        let v = serde_json::to_value(&s).unwrap();
        assert!(v.get("appearance").is_some());
        assert!(v["appearance"].get("cornerRadius").is_some());
        assert!(v["appearance"].get("backgroundImage").is_some());
        assert!(v["appearance"].get("backgroundBrightness").is_some());
        assert!(v["appearance"].get("backgroundOpacity").is_some());
    }

    #[test]
    fn appearance_sanitization_clamps_numbers_and_normalizes_optional_fields() {
        let raw = AppearanceSettings {
            preset: AppearancePreset::Twilight,
            accent: Some("#ab12CD".into()),
            corner_radius: 99.0,
            density: LayoutDensity::Spacious,
            background: BackgroundKind::Image,
            background_image: Some("backgrounds/a.png".into()),
            background_brightness: 9.0,
            background_opacity: -1.0,
            motion: MotionPreference::Reduced,
        };
        let got = raw.sanitized();
        assert_eq!(got.preset, AppearancePreset::Twilight);
        assert_eq!(got.accent.as_deref(), Some("#ab12CD"));
        assert_eq!(got.corner_radius, 18.0);
        assert_eq!(got.density, LayoutDensity::Spacious);
        assert_eq!(got.background, BackgroundKind::Image);
        assert_eq!(got.background_image.as_deref(), Some("backgrounds/a.png"));
        assert_eq!(got.background_brightness, 1.5);
        assert_eq!(got.background_opacity, 0.0);
        assert_eq!(got.motion, MotionPreference::Reduced);

        let low = AppearanceSettings {
            accent: Some("  #00ff88  ".into()),
            corner_radius: -3.0,
            background_image: Some("backgrounds/photo.JPEG".into()),
            background_brightness: 0.0,
            background_opacity: 4.0,
            ..Default::default()
        }
        .sanitized();
        assert_eq!(low.accent.as_deref(), Some("#00ff88"));
        assert_eq!(low.corner_radius, 0.0);
        assert_eq!(low.background_image.as_deref(), Some("backgrounds/photo.JPEG"));
        assert_eq!(low.background_brightness, 0.25);
        assert_eq!(low.background_opacity, 1.0);

        // NaN / 无穷大回退默认值，避免写入非法 JSON 数值。
        let non_finite = AppearanceSettings {
            corner_radius: f32::NAN,
            background_brightness: f32::INFINITY,
            background_opacity: f32::NAN,
            ..Default::default()
        }
        .sanitized();
        assert_eq!(non_finite.corner_radius, 10.0);
        assert_eq!(non_finite.background_brightness, 1.0);
        assert_eq!(non_finite.background_opacity, 0.85);
    }

    #[test]
    fn appearance_sanitization_drops_invalid_accent_and_background_path() {
        for bad in [
            "red",
            "#12345",
            "#1234567",
            "#gggggg",
            "#1234 6",
            "javascript:alert(1)",
            "",
        ] {
            let got = AppearanceSettings {
                accent: Some(bad.into()),
                ..Default::default()
            }
            .sanitized();
            assert_eq!(got.accent, None, "should reject accent {bad:?}");
        }

        for bad in [
            "/etc/passwd.png",
            "\\\\server\\share\\a.png",
            "C:/Windows/a.png",
            "C:backgrounds/a.png",
            "../backgrounds/a.png",
            "backgrounds/../a.png",
            "backgrounds/a/../b.png",
            "images/a.png",
            "backgrounds/a/b.png",
            "backgrounds/a.gif",
            "backgrounds/a.svg",
            "backgrounds/a.png.txt",
            "backgrounds/a:stream.png",
            "backgrounds/.png",
            "backgrounds/a.png ",
            "backgrounds/CON.png",
            "",
        ] {
            let got = AppearanceSettings {
                background_image: Some(bad.into()),
                background: BackgroundKind::Image,
                ..Default::default()
            }
            .sanitized();
            assert_eq!(got.background_image, None, "should reject path {bad:?}");
        }

        for good in ["backgrounds/a.png", "backgrounds/a.jpg", "backgrounds/My Sky.JPEG"] {
            let got = AppearanceSettings {
                background_image: Some(good.into()),
                ..Default::default()
            }
            .sanitized();
            assert_eq!(got.background_image.as_deref(), Some(good));
        }
    }

    #[test]
    fn legacy_settings_json_without_appearance_uses_defaults() {
        let legacy = r#"{"theme":"light","dataDir":"D:/mc","downloadConcurrency":6}"#;
        let s: Settings = serde_json::from_str(legacy).unwrap();
        assert_eq!(s.theme, ThemeMode::Light);
        assert_eq!(s.data_dir, "D:/mc");
        assert_eq!(s.download_concurrency, 6);
        assert_eq!(s.appearance, AppearanceSettings::default());

        let patch: SettingsPatch = serde_json::from_str(
            r##"{"appearance":{"preset":"twilight","accent":"#ff8800","cornerRadius":4}}"##,
        )
        .unwrap();
        let a = patch.appearance.unwrap().sanitized();
        assert_eq!(a.preset, AppearancePreset::Twilight);
        assert_eq!(a.accent.as_deref(), Some("#ff8800"));
        assert_eq!(a.corner_radius, 4.0);
    }

    #[test]
    fn safe_background_image_canonicalizes_separators_and_rejects_escape() {
        // Unix 与 Windows PathBuf 的 `/`、`\` 及混合分隔符统一为规范 slash。
        for (raw, expected) in [
            ("backgrounds/a.png", "backgrounds/a.png"),
            ("backgrounds\\a.png", "backgrounds/a.png"),
            ("backgrounds\\night.SKY.JPEG", "backgrounds/night.SKY.JPEG"),
            ("backgrounds\\./a.jpg", "backgrounds/a.jpg"),
        ] {
            assert_eq!(safe_background_image(raw).as_deref(), Some(expected), "should accept {raw:?}");
            let got = AppearanceSettings {
                background_image: Some(raw.into()),
                ..Default::default()
            }
            .sanitized();
            assert_eq!(got.background_image.as_deref(), Some(expected), "should sanitize {raw:?}");
        }
        #[cfg(windows)]
        assert_eq!(
            safe_background_image(r"BACKGROUNDS\a.png").as_deref(),
            Some("backgrounds/a.png")
        );

        for bad in [
            r"BACKGROUND\a.png",
            "backgrounds\\a\\b.png",
            "backgrounds/a/b.png",
            "backgrounds\\..\\a.png",
            "..\\backgrounds\\a.png",
            "backgrounds\\\\server\\share\\a.png",
            "C:\\backgrounds\\a.png",
            "\\\\server\\share\\a.png",
            "backgrounds\\a.png:stream",
            "backgrounds\\CON.png",
            "backgrounds\\a.gif",
            "backgrounds\\.png",
            "backgrounds",
            "backgrounds\\",
        ] {
            assert_eq!(safe_background_image(bad), None, "should reject {bad:?}");
        }
    }

    #[test]
    fn legacy_settings_missing_fields_use_true_defaults_and_camel_case() {
        let minimal: Settings = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert_eq!(minimal.theme, ThemeMode::Light);
        assert_eq!(minimal.download_concurrency, 4);
        assert_eq!(minimal.max_retries, 2);
        assert_eq!(minimal.memory_mb, 2048);
        assert_eq!(minimal.microsoft_client_id, crate::constants::PLACEHOLDER_MS_CLIENT_ID);
        assert_eq!(minimal.appearance, AppearanceSettings::default());
        assert_eq!(Settings::default().download_concurrency, 4);
        assert_eq!(Settings::default().memory_mb, 2048);

        let mut partial_appearance: Settings = serde_json::from_str(
            r#"{"appearance":{"cornerRadius":3,"backgroundImage":"backgrounds\\a.png"}}"#,
        )
        .unwrap();
        assert_eq!(partial_appearance.appearance.corner_radius, 3.0);
        assert_eq!(partial_appearance.appearance.background_opacity, 0.85);
        assert_eq!(partial_appearance.appearance.preset, AppearancePreset::Starport);
        partial_appearance.appearance = partial_appearance.appearance.sanitized();
        let v = serde_json::to_value(&partial_appearance).unwrap();
        assert_eq!(v["appearance"]["backgroundImage"], "backgrounds/a.png");
        assert_eq!(v["appearance"]["cornerRadius"], 3.0);
    }

    #[test]
    fn offline_uuid_fixed_vectors_and_v3_variant() {
        let vectors = [
            ("Notch", "b50ad385-829d-3141-a216-7e7d7539ba7f"),
            ("Steve", "5627dd98-e6be-3c21-b8a8-e92344183641"),
            ("Alex", "36532b5e-c442-3dbb-a24c-c7e55d0f979a"),
            ("TestPlayer", "bb77495a-a740-3169-a238-69654c8bd2c1"),
            ("Player123", "3da1e349-17b0-38ed-a07b-1e78c8ebd956"),
            ("A_1", "0f20fc23-0935-3c24-9603-4c4ab6a40bb0"),
        ];
        for (name, expected) in vectors {
            assert_eq!(offline_uuid_for_name(name).as_deref(), Some(expected));
            let mut bytes = *md5::compute(format!("OfflinePlayer:{name}"));
            bytes[6] = (bytes[6] & 0x0f) | 0x30;
            bytes[8] = (bytes[8] & 0x3f) | 0x80;
            assert_eq!(bytes[6] >> 4, 3, "UUID v3");
            assert_eq!(bytes[8] >> 6, 0b10, "RFC 4122 variant");
            assert_eq!(expected.as_bytes()[14], b'3', "UUID 字符串版本位");
            assert!(matches!(expected.as_bytes()[19], b'8' | b'9' | b'a' | b'b'), "RFC 4122 variant");
            let profile = OfflineProfile::from_name(name, 42).unwrap();
            assert_eq!(profile.id, expected);
            assert_eq!(profile.uuid, expected);
            assert_eq!(profile.name, name);
            assert!(profile.is_consistent());
        }
        assert_eq!(offline_uuid_for_name("Steve"), offline_uuid_for_name("Steve"));
        assert_ne!(offline_uuid_for_name("Steve"), offline_uuid_for_name("steve"));
    }

    #[test]
    fn offline_nickname_validation_rejects_illegal_names() {
        for good in ["abc", "A_1", "Steve", "a1234567890_bcd", "___"] {
            assert!(OfflineProfile::valid_name(good), "should accept {good:?}");
            assert!(offline_uuid_for_name(good).is_some());
        }
        for bad in [
            "", "ab", "a", "abcdefghijklmnopq", "Steve ", " Steve", "Ste ve",
            "Ste-ve", "Ste.ve", "Steve!", "中文名", "Stéve", "Ste\nve", "a/b",
        ] {
            assert!(!OfflineProfile::valid_name(bad), "should reject {bad:?}");
            assert_eq!(offline_uuid_for_name(bad), None);
            assert_eq!(OfflineProfile::from_name(bad, 0), None);
        }
        let mut forged = OfflineProfile::from_name("Steve", 0).unwrap();
        forged.uuid = "00000000-0000-3000-8000-000000000000".into();
        assert!(!forged.is_consistent());
        forged.uuid = offline_uuid_for_name("Steve").unwrap();
        forged.name = "Alex".into();
        assert!(!forged.is_consistent());
    }

    #[test]
    fn legacy_settings_json_defaults_to_microsoft_online() {
        let s: Settings = serde_json::from_str(r#"{"theme":"light","memoryMb":4096}"#).unwrap();
        assert_eq!(s.account_mode, AccountMode::Microsoft);
        assert_eq!(s.selected_offline_id, None);
        assert!(!s.account_mode.is_offline());
        assert_eq!(AccountMode::default(), AccountMode::Microsoft);
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["accountMode"], "microsoft");
    }

    #[test]
    fn account_snapshot_never_labels_offline_as_official() {
        let ms = AuthStatus {
            signed_in: true,
            username: Some("GenuineUser".into()),
            ..Default::default()
        };
        let steve = OfflineProfile::from_name("Steve", 1).unwrap();
        let mut snap = AccountSnapshot {
            mode: AccountMode::Microsoft,
            microsoft: ms.clone(),
            ..Default::default()
        };
        assert_eq!(snap.display_name(), Some("GenuineUser"));
        assert!(snap.is_official_signed_in());

        snap.mode = AccountMode::Offline;
        snap.active_offline = Some(steve);
        assert_eq!(snap.display_name(), Some("Steve"));
        assert!(!snap.is_official_signed_in(), "离线模式绝不标记为正版已登录");
    }
}
