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
        ThemeMode::Dark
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

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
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
}

impl Settings {
    pub fn with_defaults(data_dir: String) -> Self {
        Self {
            theme: ThemeMode::Dark,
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
        }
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
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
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
