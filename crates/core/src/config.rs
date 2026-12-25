//! 配置与实例持久化：原子写入、字段白名单、隔离目录安全复制与目录摘要。
//!
//! 凭据文件 `secrets.json` 在 Windows 上以当前用户 DPAPI 信封整体保护（无 UI）；
//! 非 Windows 仅使用 `secret::portable:v1` 可逆混淆，**不提供加密**，依赖 0600 权限，
//! 并向调用方如实报告 `encrypted = false`。

use crate::constants::{PLACEHOLDER_CF_KEY, PLACEHOLDER_MS_CLIENT_ID};
use crate::error::{CoreError, Result};
use crate::model::{
    CFKeyStatus, Instance, InstanceDirSummary, LoaderType, Settings, SettingsPatch, StoredAuth,
};
use crate::paths::{contained_child_dir, contained_join, safe_instance_id, LauncherPaths};
use crate::secret::{self, protection_status, ProtectionStatus};
use crate::tasks::now_millis;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_CLONE_FILE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_CLONE_TOTAL_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const MAX_CLONE_FILES: u64 = 20_000;
const MAX_CLONE_DEPTH: usize = 16;
const ID_MAX_ATTEMPTS: u32 = 64;
const SECRET_CORRUPT_MSG: &str = "凭据文件损坏或无法解密，已拒绝覆盖，请重新登录或重新配置";
const SECRET_READ_MSG: &str = "无法读取凭据文件，已拒绝覆盖";
const SECRET_WRITE_MSG: &str = "凭据保护或保存失败，原有数据未被覆盖";
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
/// 仅用于 Windows：序列化当前进程的临时文件写入与原子替换，避免同一进程内
/// 并发 MoveFileExW 相互触发 ACCESS_DENIED / SHARING_VIOLATION。
#[cfg(windows)]
static WIN_ATOMIC_WRITE_LOCK: Mutex<()> = Mutex::new(());

/// 可被测试注入环境的根目录解析：Windows 只接受绝对路径并优先标准用户配置目录，
/// 避免落到 System32/Program Files 等不可写目录；其它平台保持原有行为。
fn resolve_data_dir<F>(env_path: F, cwd: PathBuf) -> PathBuf
where
    F: Fn(&str) -> Option<PathBuf>,
{
    if let Some(p) = env_path("STARTRAIL_DATA_DIR") {
        let trimmed = p.to_string_lossy().trim().to_owned();
        let candidate = PathBuf::from(&trimmed);
        if !trimmed.is_empty() && (candidate.is_absolute() || !cfg!(windows)) {
            return candidate;
        }
    }
    #[cfg(windows)]
    {
        let base = env_path("APPDATA")
            .filter(|p| p.is_absolute())
            .or_else(|| {
                env_path("USERPROFILE")
                    .map(|p| p.join("AppData").join("Roaming"))
                    .filter(|p| p.is_absolute())
            })
            .or_else(|| {
                match (env_path("HOMEDRIVE"), env_path("HOMEPATH")) {
                    (Some(d), Some(h)) => {
                        let p = d.join(h).join("AppData").join("Roaming");
                        if p.is_absolute() { Some(p) } else { None }
                    }
                    _ => None,
                }
            });
        if let Some(base) = base {
            return base.join("StarTrail").join("startrail-data");
        }
    }
    cwd.join("startrail-data")
}

pub fn default_data_dir() -> PathBuf {
    resolve_data_dir(
        |key| std::env::var_os(key).map(PathBuf::from),
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    )
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InstanceCreate {
    pub name: String,
    pub version_id: String,
    pub loader: LoaderType,
    pub loader_version: Option<String>,
    pub game_dir_mode: String,
    pub memory_mb: u32,
    pub window_width: u32,
    pub window_height: u32,
    pub fullscreen: bool,
    pub jvm_args: String,
    pub notes: Option<String>,
    pub accent: Option<String>,
    pub java_path: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InstancePatch {
    pub id: String,
    pub name: Option<String>,
    pub version_id: Option<String>,
    pub loader: Option<LoaderType>,
    pub loader_version: Option<String>,
    pub game_dir_mode: Option<String>,
    pub java_path: Option<String>,
    pub memory_mb: Option<u32>,
    pub window_width: Option<u32>,
    pub window_height: Option<u32>,
    pub fullscreen: Option<bool>,
    pub jvm_args: Option<String>,
    pub notes: Option<String>,
    pub accent: Option<String>,
}

fn valid_mc_version(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 96
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
}

fn valid_accent(v: &str) -> bool {
    v.len() == 7
        && v.starts_with('#')
        && v[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn validate_name(name: &str) -> Result<String> {
    let t = name.trim();
    if t.is_empty() || t.chars().count() > 64 {
        return Err(CoreError::Http("实例名称长度必须为 1..64".into()));
    }
    Ok(t.to_owned())
}

fn validate_instance_common(inst: &Instance) -> Result<()> {
    if !valid_mc_version(&inst.version_id) {
        return Err(CoreError::Http("Minecraft 版本 ID 非法".into()));
    }
    if !(512..=65536).contains(&inst.memory_mb) {
        return Err(CoreError::Http("内存必须为 512..65536 MiB".into()));
    }
    if !(320..=7680).contains(&inst.window_width) || !(240..=4320).contains(&inst.window_height) {
        return Err(CoreError::Http("窗口尺寸非法".into()));
    }
    if inst.jvm_args.chars().count() > 2000 || inst.notes.as_deref().map(|s| s.chars().count()).unwrap_or(0) > 2000 {
        return Err(CoreError::Http("JVM 参数或备注过长".into()));
    }
    if !valid_accent(&inst.accent) {
        return Err(CoreError::Http("主题色格式非法".into()));
    }
    if !matches!(inst.game_dir_mode.as_str(), "isolated" | "shared") {
        return Err(CoreError::Http("游戏目录模式非法".into()));
    }
    if inst.loader_version.as_deref().map(|s| s.len() > 96).unwrap_or(false) {
        return Err(CoreError::Http("加载器版本过长".into()));
    }
    if inst.java_path.as_deref().map(|s| s.len() > 1024).unwrap_or(false) {
        return Err(CoreError::Http("Java 路径过长".into()));
    }
    Ok(())
}

pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    write_bytes_atomic(path, &bytes)
}

/// 原子写入原始字节：唯一临时文件 + 原子替换，失败不破坏目标文件。
/// Windows 上整个写入临界区由进程内锁序列化；Linux 保持原有无锁语义。
fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    // 毒化锁不应导致配置/凭据写入 panic；恢复锁后继续执行。
    #[cfg(windows)]
    let _write_guard = WIN_ATOMIC_WRITE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let parent = path
        .parent()
        .ok_or_else(|| CoreError::Path("目标文件缺少父目录".into()))?;
    std::fs::create_dir_all(parent)?;
    let mut tmp = path.to_path_buf();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    tmp.set_file_name(format!(
        ".{}.{}.{}.{:x}.tmp",
        path.file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "config".into()),
        std::process::id(),
        nanos,
        seq
    ));
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        let written = f
            .write_all(bytes)
            .and_then(|_| f.flush())
            .and_then(|_| f.sync_all());
        // Windows 上必须先关闭句柄再清理临时文件；句柄仍打开时 remove_file 会失败并遗留 .tmp。
        drop(f);
        if let Err(e) = written {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
    }
    set_private_permissions(&tmp);
    if let Err(e) = replace_file(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    set_private_permissions(path);
    Ok(())
}

/// Windows 的 `std::fs::rename` 不能覆盖已存在文件；使用 MoveFileExW 的
/// MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH 实现真正的原子替换，
/// 绝不先删除目标文件；失败保留既有目标且返回固定安全错误（不含路径/凭据）。
#[cfg(windows)]
fn replace_file(tmp: &Path, dst: &Path) -> Result<()> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    const MOVEFILE_REPLACE_EXISTING: u32 = 0x0000_0001;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x0000_0008;
    const ERROR_ACCESS_DENIED: u32 = 5;
    const ERROR_SHARING_VIOLATION: u32 = 32;
    const ERROR_LOCK_VIOLATION: u32 = 33;
    const MAX_ATTEMPTS: u32 = 8;
    const REPLACE_FAILED_MSG: &str = "原子替换目标文件失败";

    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileExW(
            lp_existing_file_name: *const u16,
            lp_new_file_name: *const u16,
            dw_flags: u32,
        ) -> i32;
        fn GetLastError() -> u32;
    }
    fn to_wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }
    let from = to_wide(tmp.as_os_str());
    let to = to_wide(dst.as_os_str());
    for attempt in 0..MAX_ATTEMPTS {
        // 立即在同一 unsafe 块中捕获 GetLastError，避免被其它 Win32 调用覆盖。
        let (ok, code) = unsafe {
            let ok = MoveFileExW(
                from.as_ptr(),
                to.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            );
            (ok, if ok == 0 { GetLastError() } else { 0 })
        };
        if ok != 0 {
            return Ok(());
        }
        let transient = matches!(
            code,
            ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION
        );
        // 非暂态错误立即失败；暂态错误有界指数退避 5..320ms（总等待 635ms < 1s）。
        if !transient || attempt + 1 == MAX_ATTEMPTS {
            return Err(CoreError::Http(REPLACE_FAILED_MSG.into()));
        }
        std::thread::sleep(std::time::Duration::from_millis(5 << attempt));
    }
    Err(CoreError::Http(REPLACE_FAILED_MSG.into()))
}

#[cfg(not(windows))]
fn replace_file(tmp: &Path, dst: &Path) -> Result<()> {
    std::fs::rename(tmp, dst).map_err(Into::into)
}

#[cfg(unix)]
fn set_private_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}
#[cfg(not(unix))]
fn set_private_permissions(_path: &Path) {}

pub struct Store {
    paths: LauncherPaths,
    settings: Mutex<Settings>,
    /// 共享锁：序列化凭据读取、旧明文迁移、auth 与 CF 写入，防止并发覆盖丢失。
    secrets_lock: Mutex<()>,
}

impl Store {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let paths = LauncherPaths::new(root);
        paths.ensure_layout()?;
        let settings = match std::fs::read(paths.config_path()) {
            Ok(bytes) => serde_json::from_slice::<Settings>(&bytes).unwrap_or_else(|_| {
                Settings::with_defaults(paths.root().to_string_lossy().into_owned())
            }),
            Err(_) => Settings::with_defaults(paths.root().to_string_lossy().into_owned()),
        };
        if !paths.config_path().exists() {
            write_json_atomic(&paths.config_path(), &settings)?;
        }
        Ok(Self {
            paths,
            settings: Mutex::new(settings),
            secrets_lock: Mutex::new(()),
        })
    }

    pub fn paths(&self) -> &LauncherPaths {
        &self.paths
    }

    pub fn settings(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }

    pub fn update_settings(&self, patch: SettingsPatch) -> Result<Settings> {
        let mut s = self.settings.lock().unwrap();
        if let Some(v) = patch.theme {
            s.theme = v;
        }
        if let Some(v) = patch.download_concurrency {
            s.download_concurrency = v.clamp(1, 8);
        }
        if let Some(v) = patch.max_retries {
            s.max_retries = v.min(5);
        }
        if let Some(v) = patch.java_path {
            s.java_path = if v.is_empty() { None } else { Some(v) };
        }
        if let Some(v) = patch.memory_mb {
            if !(512..=65536).contains(&v) {
                return Err(CoreError::Http("内存必须为 512..65536 MiB".into()));
            }
            s.memory_mb = v;
        }
        if let Some(v) = patch.close_on_launch {
            s.close_on_launch = v;
        }
        if let Some(v) = patch.close_after_game_exit {
            s.close_after_game_exit = v;
        }
        if let Some(v) = patch.microsoft_client_id {
            let t = v.trim();
            if t.len() > 256 {
                return Err(CoreError::Http("Client ID 过长".into()));
            }
            s.microsoft_client_id = t.to_owned();
        }
        if let Some(v) = patch.demo_mode {
            s.demo_mode = v;
        }
        write_json_atomic(&self.paths.config_path(), &*s)?;
        Ok(s.clone())
    }

    pub fn is_client_id_configured(&self) -> bool {
        let id = self.settings().microsoft_client_id;
        !id.is_empty() && id != PLACEHOLDER_MS_CLIENT_ID && !id.starts_with("YOUR_")
    }

    /// 当前平台凭据保护能力：Windows 为 DPAPI 加密，其它平台明确未加密。
    pub fn secret_protection_status(&self) -> ProtectionStatus {
        protection_status()
    }

    fn secrets_path(&self) -> PathBuf {
        self.paths.root().join("secrets.json")
    }

    /// 读取凭据（调用方须持有 `secrets_lock`）。
    /// 已保护信封经 `unprotect_secret_bytes` 校验；历史明文仅在解析并原子迁移成功后返回。
    /// 损坏/解密失败一律返回固定安全消息，绝不静默默认或覆盖文件。
    fn read_secrets_inner(&self) -> Result<StoredSecrets> {
        let bytes = match std::fs::read(self.secrets_path()) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(StoredSecrets::default())
            }
            Err(_) => return Err(CoreError::Http(SECRET_READ_MSG.into())),
        };
        if bytes.len() > secret::MAX_ENVELOPE_BYTES.max(4 * 1024 * 1024) {
            return Err(CoreError::Http(SECRET_CORRUPT_MSG.into()));
        }
        if secret::is_protected_envelope(&bytes) {
            let plain = secret::unprotect_secret_bytes(&bytes)
                .map_err(|_| CoreError::Http(SECRET_CORRUPT_MSG.into()))?;
            return serde_json::from_slice::<StoredSecrets>(&plain)
                .map_err(|_| CoreError::Http(SECRET_CORRUPT_MSG.into()));
        }
        // 历史明文：先成功解析，再整体保护并原子写入；任一步失败都保留原明文不动。
        let legacy: StoredSecrets = serde_json::from_slice(&bytes)
            .map_err(|_| CoreError::Http(SECRET_CORRUPT_MSG.into()))?;
        self.write_secrets_inner(&legacy)?;
        Ok(legacy)
    }

    /// 整体序列化 secret JSON 并写入保护信封（调用方须持有 `secrets_lock`）。
    fn write_secrets_inner(&self, secrets: &StoredSecrets) -> Result<()> {
        let plain = serde_json::to_vec_pretty(secrets)
            .map_err(|_| CoreError::Http(SECRET_WRITE_MSG.into()))?;
        let envelope = secret::protect_secret_bytes(&plain)
            .map_err(|_| CoreError::Http(SECRET_WRITE_MSG.into()))?;
        write_bytes_atomic(&self.secrets_path(), &envelope)
            .map_err(|_| CoreError::Http(SECRET_WRITE_MSG.into()))
    }

    /// 在共享锁内完成读取-修改-原子写入；失败时不覆盖既有凭据文件。
    fn mutate_secrets<F>(&self, f: F) -> Result<StoredSecrets>
    where
        F: FnOnce(&mut StoredSecrets),
    {
        let _guard = self.secrets_lock.lock().unwrap();
        let mut secrets = self.read_secrets_inner()?;
        f(&mut secrets);
        self.write_secrets_inner(&secrets)?;
        Ok(secrets)
    }

    pub fn get_cf_key_status(&self) -> CFKeyStatus {
        if let Ok(v) = std::env::var("CURSEFORGE_API_KEY") {
            if !v.is_empty() && !v.starts_with("YOUR_") {
                return CFKeyStatus {
                    configured: true,
                    is_placeholder: false,
                    encrypted: false,
                    source: "env".into(),
                };
            }
        }
        let _guard = self.secrets_lock.lock().unwrap();
        match self.read_secrets_inner() {
            Ok(s) => cf_key_status_from(&s),
            Err(_) => cf_key_status_unavailable(),
        }
    }

    pub fn cf_key(&self) -> Option<String> {
        if let Ok(v) = std::env::var("CURSEFORGE_API_KEY") {
            if v.len() >= 8 && !v.starts_with("YOUR_") {
                return Some(v);
            }
        }
        let _guard = self.secrets_lock.lock().unwrap();
        let s = self.read_secrets_inner().ok()?;
        s.cf_api_key
            .filter(|k| k.len() >= 8 && k != PLACEHOLDER_CF_KEY && !k.starts_with("YOUR_"))
    }

    pub fn set_cf_key(&self, key: &str) -> Result<CFKeyStatus> {
        let k = key.trim();
        if k.len() < 8 || k.len() > 256 || k.starts_with("YOUR_") {
            return Err(CoreError::Http("CurseForge API Key 非法或仍为占位符".into()));
        }
        let s = self.mutate_secrets(|s| s.cf_api_key = Some(k.to_owned()))?;
        Ok(cf_key_status_from(&s))
    }

    pub fn clear_cf_key(&self) -> Result<CFKeyStatus> {
        let s = self.mutate_secrets(|s| s.cf_api_key = None)?;
        Ok(cf_key_status_from(&s))
    }

    pub fn get_auth(&self) -> Option<StoredAuth> {
        let _guard = self.secrets_lock.lock().unwrap();
        self.read_secrets_inner().ok()?.auth
    }

    pub fn set_auth(&self, auth: StoredAuth) -> Result<()> {
        self.mutate_secrets(|s| s.auth = Some(auth))?;
        Ok(())
    }

    pub fn clear_auth(&self) -> Result<()> {
        self.mutate_secrets(|s| s.auth = None)?;
        Ok(())
    }

    pub fn list_instances(&self) -> Result<Vec<Instance>> {
        let dir = self.paths.instances_dir();
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if safe_instance_id(&name).is_err() {
                continue;
            }
            let cfg = entry.path().join("instance.json");
            if let Ok(bytes) = std::fs::read(&cfg) {
                if let Ok(inst) = serde_json::from_slice::<Instance>(&bytes) {
                    if inst.id == name {
                        out.push(inst);
                    }
                }
            }
        }
        out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(out)
    }

    pub fn instance(&self, id: &str) -> Result<Instance> {
        let id = safe_instance_id(id)?;
        let bytes = std::fs::read(self.paths.instance_config(&id)?)?;
        let inst: Instance = serde_json::from_slice(&bytes)?;
        if inst.id != id {
            return Err(CoreError::Path("实例 ID 与文件名不一致".into()));
        }
        Ok(inst)
    }

    pub fn create_instance(&self, input: InstanceCreate) -> Result<Instance> {
        let name = validate_name(&input.name)?;
        if !valid_mc_version(&input.version_id) {
            return Err(CoreError::Http("Minecraft 版本 ID 非法".into()));
        }
        let mut id_base: String = name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(16)
            .collect();
        if id_base.is_empty() {
            id_base = "inst".into();
        }
        let (id, t) = allocate_instance_id(&id_base, &self.paths.instances_dir(), now_millis)?;
        let inst = Instance {
            id,
            name,
            version_id: input.version_id,
            loader: input.loader,
            loader_version: input.loader_version,
            game_dir_mode: if input.game_dir_mode == "shared" {
                "shared"
            } else {
                "isolated"
            }
            .into(),
            java_path: input.java_path,
            memory_mb: if input.memory_mb == 0 {
                2048
            } else {
                input.memory_mb
            },
            window_width: if input.window_width == 0 {
                1280
            } else {
                input.window_width
            },
            window_height: if input.window_height == 0 {
                720
            } else {
                input.window_height
            },
            fullscreen: input.fullscreen,
            jvm_args: input.jvm_args,
            notes: input.notes,
            accent: input.accent.unwrap_or_else(|| "#4f8cff".into()),
            created_at: t,
            updated_at: t,
            ..Instance::default()
        };
        validate_instance_common(&inst)?;
        let dir = contained_child_dir(&self.paths.instances_dir(), &inst.id)?;
        std::fs::create_dir(&dir)?;
        if inst.game_dir_mode == "isolated" {
            std::fs::create_dir(contained_join(&dir, std::path::Path::new("game"))?)?;
        }
        write_json_atomic(&self.paths.instance_config(&inst.id)?, &inst)?;
        Ok(inst)
    }

    pub fn update_instance(&self, patch: InstancePatch) -> Result<Instance> {
        let mut inst = self.instance(&patch.id)?;
        if let Some(v) = patch.name {
            inst.name = validate_name(&v)?;
        }
        if let Some(v) = patch.version_id {
            inst.version_id = v;
        }
        if let Some(v) = patch.loader {
            inst.loader = v;
        }
        if let Some(v) = patch.loader_version {
            inst.loader_version = Some(v);
        }
        if let Some(v) = patch.game_dir_mode {
            inst.game_dir_mode = v;
        }
        if let Some(v) = patch.java_path {
            inst.java_path = if v.is_empty() { None } else { Some(v) };
        }
        if let Some(v) = patch.memory_mb {
            inst.memory_mb = v;
        }
        if let Some(v) = patch.window_width {
            inst.window_width = v;
        }
        if let Some(v) = patch.window_height {
            inst.window_height = v;
        }
        if let Some(v) = patch.fullscreen {
            inst.fullscreen = v;
        }
        if let Some(v) = patch.jvm_args {
            inst.jvm_args = v;
        }
        if let Some(v) = patch.notes {
            inst.notes = Some(v);
        }
        if let Some(v) = patch.accent {
            inst.accent = v;
        }
        validate_instance_common(&inst)?;
        inst.updated_at = now_millis();
        write_json_atomic(&self.paths.instance_config(&inst.id)?, &inst)?;
        Ok(inst)
    }

    pub fn clone_instance(&self, id: &str, name: &str, copy_game_files: bool) -> Result<Instance> {
        let src = self.instance(id)?;
        let new_name = validate_name(name)?;
        let (new_id, t) = allocate_instance_id("i", &self.paths.instances_dir(), now_millis)?;
        let new_dir = contained_child_dir(&self.paths.instances_dir(), &new_id)?;
        let mut inst = src.clone();
        inst.id = new_id;
        inst.name = new_name;
        inst.created_at = t;
        inst.updated_at = t;
        inst.last_played = None;
        std::fs::create_dir(&new_dir)?;
        if let Err(e) = (|| -> Result<()> {
            write_json_atomic(&self.paths.instance_config(&inst.id)?, &inst)?;
            if copy_game_files && src.game_dir_mode == "isolated" {
                let src_game = contained_join(&self.paths.instance_dir(&src.id)?, Path::new("game"))?;
                let dst_game = contained_join(&new_dir, Path::new("game"))?;
                if src_game.exists() {
                    copy_confined_directory(&src_game, &dst_game)?;
                }
            }
            Ok(())
        })() {
            let _ = std::fs::remove_dir_all(&new_dir);
            return Err(e);
        }
        Ok(inst)
    }

    pub fn delete_instance(&self, id: &str, confirm: bool, remove_files: bool) -> Result<bool> {
        if !confirm {
            return Err(CoreError::Http("删除实例需要 confirm=true".into()));
        }
        let inst = self.instance(id)?;
        let dir = self.paths.instance_dir(&inst.id)?;
        let mut removed = false;
        if remove_files && inst.game_dir_mode == "isolated" {
            let root = self.paths.instances_dir();
            let real_root = std::fs::canonicalize(&root)?;
            let real_dir = std::fs::canonicalize(&dir)?;
            if !real_dir.starts_with(&real_root) || real_dir == real_root {
                return Err(CoreError::Path("实例目录逃逸出安全根目录".into()));
            }
            std::fs::remove_dir_all(&real_dir)?;
            removed = true;
        } else {
            let cfg = self.paths.instance_config(&inst.id)?;
            if cfg.exists() {
                std::fs::remove_file(cfg)?;
            }
        }
        Ok(removed)
    }

    pub fn instance_dir_summary(&self, id: &str) -> Result<InstanceDirSummary> {
        let inst = self.instance(id)?;
        if inst.game_dir_mode == "shared" {
            return Ok(InstanceDirSummary::default());
        }
        let game = contained_join(&self.paths.instance_dir(&inst.id)?, Path::new("game"))?;
        summarize_confined_directory(&game)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct StoredSecrets {
    cf_api_key: Option<String>,
    auth: Option<StoredAuth>,
}

fn cf_key_status_unavailable() -> CFKeyStatus {
    CFKeyStatus {
        configured: false,
        is_placeholder: true,
        encrypted: false,
        source: "none".into(),
    }
}

fn cf_key_status_from(s: &StoredSecrets) -> CFKeyStatus {
    match s.cf_api_key.as_deref() {
        Some(k) if !k.is_empty() && k != PLACEHOLDER_CF_KEY && !k.starts_with("YOUR_") => {
            CFKeyStatus {
                configured: true,
                is_placeholder: false,
                // 如实报告：非 Windows 的 portable 信封不是加密。
                encrypted: protection_status().encrypted,
                source: "stored".into(),
            }
        }
        _ => cf_key_status_unavailable(),
    }
}

fn candidate_instance_id(base: &str, t: u64, attempt: u32) -> String {
    let salt = t ^ (std::process::id() as u64);
    if attempt == 0 {
        format!("{base}_{salt:x}")
    } else {
        format!("{base}_{salt:x}_{attempt:x}")
    }
}

/// 每次尝试重新取时间戳并混入尝试序号，有限次重试后失败，避免同毫秒碰撞死循环。
fn allocate_instance_id<F>(base: &str, instances_dir: &Path, mut clock: F) -> Result<(String, u64)>
where
    F: FnMut() -> u64,
{
    for attempt in 0..ID_MAX_ATTEMPTS {
        let t = clock();
        let candidate = candidate_instance_id(base, t, attempt);
        if safe_instance_id(&candidate).is_ok()
            && !contained_child_dir(instances_dir, &candidate)?.exists()
        {
            return Ok((candidate, t));
        }
        if attempt % 8 == 7 {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
    Err(CoreError::Http("无法分配唯一实例 ID，请稍后重试".into()))
}

/// 安全复制目录：拒绝符号链接、超深、超大和已存在目标文件；失败清理新建目录。
pub fn copy_confined_directory(src: &Path, dst: &Path) -> Result<()> {
    let mut files = 0u64;
    let mut total = 0u64;
    let mut created: Vec<PathBuf> = Vec::new();
    let res = copy_dir_inner(src, dst, 0, &mut files, &mut total, &mut created);
    if res.is_err() {
        for p in created.into_iter().rev() {
            let _ = std::fs::remove_dir_all(p);
        }
    }
    res
}

fn copy_dir_inner(
    src: &Path,
    dst: &Path,
    depth: usize,
    files: &mut u64,
    total: &mut u64,
    created: &mut Vec<PathBuf>,
) -> Result<()> {
    if depth > MAX_CLONE_DEPTH {
        return Err(CoreError::LimitExceeded("目录层级超过上限".into()));
    }
    if !dst.exists() {
        std::fs::create_dir(dst)?;
        created.push(dst.to_path_buf());
    }
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            continue; // 跳过符号链接
        }
        let name = entry.file_name();
        let name = name.to_str().ok_or_else(|| CoreError::Path("非 UTF-8 文件名".into()))?;
        let rel = crate::paths::safe_relative_path(name)?;
        let src_child = contained_join(src, &rel)?;
        let dst_child = contained_join(dst, &rel)?;
        if ft.is_dir() {
            copy_dir_inner(&src_child, &dst_child, depth + 1, files, total, created)?;
        } else if ft.is_file() {
            *files += 1;
            if *files > MAX_CLONE_FILES {
                return Err(CoreError::LimitExceeded("文件数量超过上限".into()));
            }
            let len = entry.metadata()?.len();
            if len > MAX_CLONE_FILE_BYTES || *total + len > MAX_CLONE_TOTAL_BYTES {
                return Err(CoreError::LimitExceeded("复制总大小超过上限".into()));
            }
            *total += len;
            std::fs::copy(&src_child, &dst_child)?;
        }
    }
    Ok(())
}

pub fn summarize_confined_directory(root: &Path) -> Result<InstanceDirSummary> {
    let mut s = InstanceDirSummary {
        exists: root.exists(),
        ..Default::default()
    };
    if !s.exists {
        return Ok(s);
    }
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut seen = 0u64;
    while let Some((dir, depth)) = stack.pop() {
        if depth > MAX_CLONE_DEPTH {
            s.truncated = true;
            continue;
        }
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            seen += 1;
            if seen > 50_000 {
                s.truncated = true;
                break;
            }
            let ft = entry.file_type()?;
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push((entry.path(), depth + 1));
            } else if ft.is_file() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let lower = name.to_ascii_lowercase();
                let len = entry.metadata()?.len();
                s.file_count += 1;
                s.total_bytes += len;
                if (lower.ends_with(".jar") || lower.ends_with(".zip"))
                    && dir.file_name().map(|x| x == "mods").unwrap_or(false)
                {
                    s.mod_count += 1;
                }
                if lower == "level.dat" {
                    s.has_saves = true;
                }
            }
        }
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn temp_root(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("startrail-config-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn settings_patch_and_atomic_persistence() {
        let root = temp_root("settings");
        let store = Store::open(&root).unwrap();
        assert_eq!(store.settings().download_concurrency, 4);
        let s = store
            .update_settings(SettingsPatch {
                memory_mb: Some(4096),
                download_concurrency: Some(99),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(s.memory_mb, 4096);
        assert_eq!(s.download_concurrency, 8);
        assert!(store.update_settings(SettingsPatch { memory_mb: Some(100), ..Default::default() }).is_err());
        let reopened = Store::open(&root).unwrap();
        assert_eq!(reopened.settings().memory_mb, 4096);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn instance_crud_clone_and_delete() {
        let root = temp_root("instance");
        let store = Store::open(&root).unwrap();
        let inst = store
            .create_instance(InstanceCreate {
                name: " 我的世界 ".into(),
                version_id: "1.21.4".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(inst.name, "我的世界");
        assert_eq!(inst.memory_mb, 2048);
        assert_eq!(store.list_instances().unwrap().len(), 1);

        let mod_dir = contained_join(
            &contained_join(&store.paths.instance_dir(&inst.id).unwrap(), Path::new("game")).unwrap(),
            Path::new("mods"),
        )
        .unwrap();
        std::fs::create_dir_all(&mod_dir).unwrap();
        std::fs::write(mod_dir.join("test.jar"), b"jar").unwrap();

        let cloned = store.clone_instance(&inst.id, "复制版", true).unwrap();
        assert_ne!(cloned.id, inst.id);
        let cloned_mods = contained_join(
            &contained_join(&store.paths.instance_dir(&cloned.id).unwrap(), Path::new("game")).unwrap(),
            Path::new("mods"),
        )
        .unwrap();
        assert!(cloned_mods.join("test.jar").exists());

        let updated = store
            .update_instance(InstancePatch {
                id: inst.id.clone(),
                memory_mb: Some(6144),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(updated.memory_mb, 6144);

        assert!(store.delete_instance(&inst.id, false, true).is_err());
        assert!(store.delete_instance(&inst.id, true, true).unwrap());
        assert_eq!(store.list_instances().unwrap().len(), 1);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn cf_key_status_placeholder() {
        let root = temp_root("cfkey");
        let store = Store::open(&root).unwrap();
        assert!(!store.get_cf_key_status().configured);
        assert!(store.set_cf_key(PLACEHOLDER_CF_KEY).is_err());
        let status = store.set_cf_key("abcdefgh12345678").unwrap();
        assert!(status.configured);
        assert_eq!(store.cf_key().as_deref(), Some("abcdefgh12345678"));
        store.clear_cf_key().unwrap();
        assert!(!store.get_cf_key_status().configured);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn resolve_data_dir_prefers_configured_and_safe_roots() {
        #[cfg(windows)]
        {
            // Windows 上必须是带盘符/UNC 的完整绝对路径，Unix 风格 /foo 不算绝对。
            let configured = |key: &str| match key {
                "STARTRAIL_DATA_DIR" => Some(PathBuf::from(r"C:\custom\startrail")),
                _ => None,
            };
            assert_eq!(
                resolve_data_dir(configured, PathBuf::from(r"C:\work")),
                PathBuf::from(r"C:\custom\startrail")
            );
            let blank = |_: &str| Some(PathBuf::from("   "));
            assert_eq!(
                resolve_data_dir(blank, PathBuf::from(r"C:\work")),
                PathBuf::from(r"C:\work").join("startrail-data")
            );
            let safe_root = PathBuf::from(r"C:\Users\Fake\AppData\Roaming")
                .join("StarTrail")
                .join("startrail-data");
            for bad in [
                r"relative\dir",
                r"\root-relative",
                "/custom/startrail",
                "C:relative",
            ] {
                assert!(!PathBuf::from(bad).is_absolute());
                let env = |key: &str| match key {
                    "STARTRAIL_DATA_DIR" => Some(PathBuf::from(bad)),
                    "APPDATA" => Some(PathBuf::from(r"C:\Users\Fake\AppData\Roaming")),
                    _ => None,
                };
                assert_eq!(
                    resolve_data_dir(env, PathBuf::from(r"C:\Windows\System32")),
                    safe_root
                );
            }
            // APPDATA 优先于 USERPROFILE，且都不会落到 System32。
            let appdata = |key: &str| match key {
                "APPDATA" => Some(PathBuf::from(r"C:\Users\Fake\AppData\Roaming")),
                "USERPROFILE" => Some(PathBuf::from(r"C:\Users\Other")),
                "STARTRAIL_DATA_DIR" => Some(PathBuf::from(r"relative\dir")),
                _ => None,
            };
            assert_eq!(
                resolve_data_dir(appdata, PathBuf::from(r"C:\Windows\System32")),
                safe_root
            );
            let profile = |key: &str| match key {
                "APPDATA" => Some(PathBuf::from("not-absolute")),
                "USERPROFILE" => Some(PathBuf::from(r"C:\Users\Fake")),
                _ => None,
            };
            assert_eq!(
                resolve_data_dir(profile, PathBuf::from(r"C:\Windows\System32")),
                safe_root
            );
            let home_drive = |key: &str| match key {
                "HOMEDRIVE" => Some(PathBuf::from(r"C:")),
                "HOMEPATH" => Some(PathBuf::from(r"\Users\Fake")),
                _ => None,
            };
            assert_eq!(
                resolve_data_dir(home_drive, PathBuf::from(r"C:\Windows\System32")),
                safe_root
            );
            let no_safe_root = |key: &str| match key {
                "STARTRAIL_DATA_DIR" => Some(PathBuf::from("/custom/startrail")),
                "APPDATA" => Some(PathBuf::from("relative")),
                _ => None,
            };
            assert_eq!(
                resolve_data_dir(no_safe_root, PathBuf::from(r"C:\work")),
                PathBuf::from(r"C:\work").join("startrail-data")
            );
        }
        #[cfg(not(windows))]
        {
            let env = |key: &str| match key {
                "STARTRAIL_DATA_DIR" => Some(PathBuf::from("/custom/startrail")),
                _ => None,
            };
            assert_eq!(
                resolve_data_dir(env, PathBuf::from("/work")),
                PathBuf::from("/custom/startrail")
            );
            let blank = |_: &str| Some(PathBuf::from("   "));
            assert_eq!(
                resolve_data_dir(blank, PathBuf::from("/work")),
                PathBuf::from("/work").join("startrail-data")
            );
        }
    }

    #[test]
    fn instance_id_collision_retries_are_bounded() {
        let root = temp_root("id-collision");
        let store = Store::open(&root).unwrap();
        let dir = store.paths.instances_dir();
        let fixed_t = 1_700_000_000_000u64;
        let mut clock = || fixed_t;
        let (first, got_t) = allocate_instance_id("Fake", &dir, &mut clock).unwrap();
        assert_eq!(got_t, fixed_t);
        for attempt in 0..ID_MAX_ATTEMPTS {
            let candidate = candidate_instance_id("Fake", fixed_t, attempt);
            std::fs::create_dir(dir.join(&candidate)).unwrap();
        }
        assert_eq!(first, candidate_instance_id("Fake", fixed_t, 0));
        let err = allocate_instance_id("Fake", &dir, &mut clock).unwrap_err();
        assert!(err.to_string().contains("无法分配唯一实例 ID"));

        // 真实 API 在同一毫秒全部候选被占用时也应有限次重试并成功分配。
        let live_t = now_millis();
        for t in live_t.saturating_sub(1)..=live_t + 2 {
            std::fs::create_dir(dir.join(candidate_instance_id("Demo", t, 0))).unwrap();
        }
        let inst = store
            .create_instance(InstanceCreate {
                name: "Demo".into(),
                version_id: "1.21.4".into(),
                ..Default::default()
            })
            .unwrap();
        assert!(safe_instance_id(&inst.id).is_ok());
        assert!(store.instance(&inst.id).is_ok());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn secrets_are_protected_on_disk_and_legacy_plaintext_migrates() {
        let root = temp_root("secrets-protect");
        let store = Store::open(&root).unwrap();
        let status = store.secret_protection_status();
        let path = store.paths().root().join("secrets.json");
        let fake_key = "fake-cf-key-12345678";
        let fake_access = "fake-ms-access-token-0001";
        let fake_refresh = "fake-ms-refresh-token-0002";
        let auth = StoredAuth {
            access_token: fake_access.into(),
            refresh_token: Some(fake_refresh.into()),
            username: "FakeUser".into(),
            uuid: "00000000-0000-0000-0000-000000000000".into(),
            xuid: None,
            expires_at: 1_700_000_000,
        };
        let cf_status = store.set_cf_key(fake_key).unwrap();
        assert!(cf_status.configured);
        assert_eq!(cf_status.encrypted, status.encrypted);
        store.set_auth(auth.clone()).unwrap();
        if std::env::var("CURSEFORGE_API_KEY").is_err() {
            assert_eq!(store.cf_key().as_deref(), Some(fake_key));
        }
        assert_eq!(store.get_auth().unwrap().access_token, fake_access);

        let raw = std::fs::read(&path).unwrap();
        assert!(secret::is_protected_envelope(&raw));
        assert!(raw.starts_with(status.envelope_prefix.as_bytes()));
        let plain = secret::unprotect_secret_bytes(&raw).unwrap();
        assert!(plain.windows(fake_access.len()).any(|w| w == fake_access.as_bytes()));
        assert!(plain.windows(fake_refresh.len()).any(|w| w == fake_refresh.as_bytes()));
        assert!(!raw.windows(fake_access.len()).any(|w| w == fake_access.as_bytes()));
        assert!(!raw.windows(fake_key.len()).any(|w| w == fake_key.as_bytes()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        #[cfg(not(windows))]
        assert!(!status.encrypted, "non-Windows protection must disclose not encrypted");

        // 历史明文 JSON：解析成功后再原子迁移为保护信封，并保留原值。
        let legacy = StoredSecrets {
            cf_api_key: Some("fake-legacy-key-987654".into()),
            auth: Some(auth),
        };
        std::fs::write(&path, serde_json::to_vec_pretty(&legacy).unwrap()).unwrap();
        let reopened = Store::open(&root).unwrap();
        assert_eq!(reopened.get_auth().unwrap().access_token, fake_access);
        if std::env::var("CURSEFORGE_API_KEY").is_err() {
            assert_eq!(reopened.cf_key().as_deref(), Some("fake-legacy-key-987654"));
        }
        let migrated = std::fs::read(&path).unwrap();
        assert!(secret::is_protected_envelope(&migrated));
        assert!(!migrated.windows(fake_access.len()).any(|w| w == fake_access.as_bytes()));
        assert_eq!(
            Store::open(&root).unwrap().get_auth().unwrap().refresh_token.as_deref(),
            Some(fake_refresh)
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn corrupt_secrets_fail_closed_without_overwrite() {
        let root = temp_root("secrets-corrupt");
        let store = Store::open(&root).unwrap();
        let path = store.paths().root().join("secrets.json");

        let bad_envelope = b"dpapi:v1:deadbeef";
        std::fs::write(&path, bad_envelope).unwrap();
        let err = store.set_cf_key("fake-key-abcdef123").unwrap_err();
        assert!(err.to_string().contains("凭据文件"));
        assert!(!err.to_string().contains("deadbeef"));
        assert_eq!(std::fs::read(&path).unwrap(), bad_envelope);
        assert!(store.set_auth(StoredAuth::default()).is_err());
        assert!(store.clear_auth().is_err());
        assert!(store.get_auth().is_none());
        assert!(store.cf_key().is_none());
        assert!(!store.get_cf_key_status().configured);
        assert_eq!(std::fs::read(&path).unwrap(), bad_envelope);

        let bad_json = b"{not valid json";
        std::fs::write(&path, bad_json).unwrap();
        assert!(store.clear_cf_key().is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bad_json);

        // 合法信封被篡改后同样拒绝解密、拒绝覆盖。
        let valid_envelope = secret::protect_secret_bytes(
            &serde_json::to_vec_pretty(&StoredSecrets::default()).unwrap(),
        )
        .unwrap();
        std::fs::write(&path, &valid_envelope).unwrap();
        let mut tampered = valid_envelope;
        let last = tampered.len() - 1;
        tampered[last] = if tampered[last] == b'0' { b'1' } else { b'0' };
        std::fs::write(&path, &tampered).unwrap();
        assert!(store.set_auth(StoredAuth::default()).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), tampered);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn concurrent_auth_and_cf_writes_do_not_lose_updates() {
        let root = temp_root("secrets-concurrent");
        let store = Arc::new(Store::open(&root).unwrap());
        let a = store.clone();
        let t1 = std::thread::spawn(move || {
            for i in 0..16 {
                let auth = StoredAuth {
                    access_token: format!("fake-access-{i:04}"),
                    username: format!("user{i}"),
                    ..Default::default()
                };
                a.set_auth(auth).unwrap();
            }
        });
        let b = store.clone();
        let t2 = std::thread::spawn(move || {
            for i in 0..16 {
                b.set_cf_key(&format!("fake-cf-key-{i:04}")).unwrap();
            }
        });
        t1.join().unwrap();
        t2.join().unwrap();
        assert!(store.get_auth().is_some());
        assert!(store.get_cf_key_status().configured);
        let raw = std::fs::read(store.paths().root().join("secrets.json")).unwrap();
        assert!(secret::is_protected_envelope(&raw));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn atomic_writes_survive_concurrent_same_path_updates() {
        let root = temp_root("atomic");
        let path = root.join("state.json");
        write_json_atomic(&path, &serde_json::json!({"writer": -1, "pad": "x".repeat(512)}))
            .unwrap();
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader_path = path.clone();
        let reader_done = done.clone();
        // 并发读取校验：原子替换保证读者永远看到完整的合法 JSON，不会看到半截文件。
        let reader = std::thread::spawn(move || {
            while !reader_done.load(Ordering::Relaxed) {
                if let Ok(bytes) = std::fs::read(&reader_path) {
                    let v: serde_json::Value =
                        serde_json::from_slice(&bytes).expect("目标文件出现非原子半截内容");
                    assert!(v.get("writer").unwrap().as_i64().is_some());
                    assert_eq!(v["pad"].as_str().unwrap().len(), 512);
                }
            }
        });
        const WRITERS: u32 = 12;
        const WRITES_PER_THREAD: u32 = 6;
        let mut handles = Vec::new();
        for i in 0..WRITERS {
            let p = path.clone();
            handles.push(std::thread::spawn(move || {
                for j in 0..WRITES_PER_THREAD {
                    write_json_atomic(
                        &p,
                        &serde_json::json!({"writer": i, "round": j, "pad": "x".repeat(512)}),
                    )
                    .unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        done.store(true, Ordering::Relaxed);
        reader.join().unwrap();
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(v.get("writer").unwrap().as_u64().is_some());
        let leftovers: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn failed_atomic_replace_preserves_existing_target_and_cleans_tmp() {
        let root = temp_root("atomic-failure");
        let target = root.join("target.json");
        // 目标是目录时无法用文件原子替换，必然在 replace_file 阶段失败。
        std::fs::create_dir_all(&target).unwrap();
        let sentinel = target.join("keep.txt");
        std::fs::write(&sentinel, b"original-bytes").unwrap();
        let err = write_bytes_atomic(&target, b"{\"overwrite\":true}").unwrap_err();
        // 固定安全错误：不含路径或内容。
        assert!(!err.to_string().contains("target.json"));
        assert!(!err.to_string().contains("overwrite"));
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"original-bytes");
        let leftovers: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn concurrent_secret_writes_stay_encrypted_under_contention() {
        let root = temp_root("secrets-12way");
        let store = Arc::new(Store::open(&root).unwrap());
        let path = store.paths().root().join("secrets.json");
        let mut handles = Vec::new();
        for i in 0..12u32 {
            let s = store.clone();
            let p = path.clone();
            handles.push(std::thread::spawn(move || {
                for j in 0..4u32 {
                    let marker = format!("fake-secret-token-{i:02}-{j:02}");
                    s.set_auth(StoredAuth {
                        access_token: marker.clone(),
                        ..Default::default()
                    })
                    .unwrap();
                    let raw = std::fs::read(&p).unwrap();
                    assert!(secret::is_protected_envelope(&raw));
                    assert!(!raw.windows(marker.len()).any(|w| w == marker.as_bytes()));
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let raw = std::fs::read(&path).unwrap();
        assert!(secret::is_protected_envelope(&raw));
        assert!(store.get_auth().is_some());
        let leftovers: Vec<_> = std::fs::read_dir(store.paths().root())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
