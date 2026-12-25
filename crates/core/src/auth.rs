//! Microsoft 正版设备码登录与 Xbox/Minecraft 所有权验证（无 async runtime、无浏览器）。
//!
//! 仅通过内部 [`AuthHttpTransport`] 访问固定官方 HTTPS 端点；共用 `HttpClient::request_json`
//! 提供实际网络实现。所有对外错误均为固定安全文案，绝不回显服务端描述或凭据。
//! 认证状态与刷新令牌只经 `Store::get_auth` / `set_auth` / `clear_auth` 持久化。

use crate::config::Store;
use crate::constants::{
    MC_ENTITLEMENTS_URL, MC_LOGIN_URL, MC_PROFILE_URL, MS_DEVICE_CODE_URL, MS_TOKEN_URL,
    PLACEHOLDER_MS_CLIENT_ID, XBL_AUTH_URL, XSTS_AUTH_URL,
};
use crate::contracts::AuthProvider;
use crate::error::{CoreError, Result};
use crate::http::{HttpClient, HttpMethod, HttpPolicy, RequestSpec};
use crate::model::{AuthStatus, DeviceCodeSession, StoredAuth};
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

pub const MS_SCOPE: &str = "XboxLive.signin offline_access";
pub const DEVICE_CODE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
pub const REFRESH_GRANT: &str = "refresh_token";

pub const AUTH_TIMEOUT: Duration = Duration::from_secs(15);
pub const AUTH_MAX_RESPONSE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_REQUEST_BODY_BYTES: usize = 8192;
const MIN_POLL_INTERVAL_MS: u64 = 3000;
const MAX_POLL_INTERVAL_MS: u64 = 30_000;
const SLOW_DOWN_MS: u64 = 5000;
const MAX_DEVICE_EXPIRES_IN_S: u64 = 900;
const MAX_ENTITY_TTL_S: u64 = 86_400;
const REFRESH_MARGIN_MS: u64 = 60_000;
const WAKE_CHUNK_MS: u64 = 100;
const CLIENT_ID_MIN_LEN: usize = 8;
const CLIENT_ID_MAX_LEN: usize = 128;

/// 官方认证主机精确白名单（不使用任何服务端返回的地址）。
pub const AUTH_ALLOWED_HOSTS: &[&str] = &[
    "login.microsoftonline.com",
    "user.auth.xboxlive.com",
    "xsts.auth.xboxlive.com",
    "api.minecraftservices.com",
];

/// 严格零重定向、仅 HTTPS 官方主机、固定超时的请求策略。
pub fn auth_http_policy() -> HttpPolicy {
    HttpPolicy {
        allowed_hosts: Some(AUTH_ALLOWED_HOSTS.iter().map(|s| (*s).to_owned()).collect()),
        allow_cross_origin: false,
        allow_remote_http: false,
        max_redirects: 0,
        timeout: AUTH_TIMEOUT,
    }
}

// ---- 固定安全文案：不拼接服务端错误、原始状态、请求头或令牌 ----
const MSG_CLIENT_ID_UNCONFIGURED: &str = "未配置有效的 Microsoft Client ID。请先在 Azure Portal 注册自己的「移动和桌面应用程序」，填入设置并遵守微软许可条款；未配置时不发起任何认证请求。";
const MSG_INVALID_CLIENT: &str = "Microsoft Client ID 无效或应用类型不正确，请在 Azure Portal 使用「移动和桌面应用程序」";
const MSG_UNAUTHORIZED_CLIENT: &str = "Azure 应用未启用设备码授权流程，请检查应用配置";
const MSG_EXPIRED: &str = "设备码已过期，请重新发起登录";
const MSG_DENIED: &str = "用户已拒绝授权";
const MSG_INVALID_GRANT: &str = "设备码已失效或已被撤销，请重新获取设备码";
const MSG_400_GENERIC: &str = "微软设备码验证失败，请重新发起登录";
const MSG_TRANSIENT: &str = "微软认证服务暂时不可用，请稍后重试";
const MSG_REDIRECT: &str = "认证服务返回意外重定向，已停止处理以保护凭据";
const MSG_NO_SESSION: &str = "没有进行中的设备码登录，请先获取设备码";
const MSG_POLL_BUSY: &str = "该设备码正在验证中，请勿重复提交";
const MSG_CHANGED: &str = "设备码登录已变更，已放弃过期响应";
const MSG_CANCELLED: &str = "登录已取消";
const MSG_SESSION_CHANGED: &str = "设备码会话已变更，已停止旧会话验证";
const MSG_SCHEMA: &str = "认证服务响应异常，请稍后重试";
const MSG_TOKEN_SCHEMA: &str = "微软令牌响应异常，请重新登录";
const MSG_UNTRUSTED_URI: &str = "微软设备码验证地址不受信任，已拒绝展示";
const MSG_XBL_SCHEMA: &str = "Xbox Live 认证响应异常";
const MSG_XSTS_SCHEMA: &str = "XSTS 授权响应异常";
const MSG_UHS_MISMATCH: &str = "Xbox 用户标识校验失败：Xbox Live 与 XSTS 用户不一致";
const MSG_XID_MISMATCH: &str = "Xbox 用户标识校验失败：Xbox Live 与 XSTS 账号不一致";
const MSG_XBL_DENIED: &str = "Xbox / XSTS 授权被拒绝，请确认微软账号已绑定 Xbox 且所在地区支持 XSTS 策略";
const MSG_MC_TOKEN: &str = "Minecraft 服务令牌获取失败，请稍后重试";
const MSG_ENTITLEMENTS: &str = "无法验证 Minecraft 所有权（服务暂时不可用），请稍后重试，登录未完成";
const MSG_ENTITLEMENTS_SCHEMA: &str = "Minecraft 所有权响应异常，无法确认游戏权限，登录未完成";
const MSG_NO_OWNERSHIP: &str = "该微软账号未验证到 Minecraft Java 版所有权（含 Game Pass 需绑定微软账号并激活）。请通过官方渠道购买或激活，登录未完成。";
const MSG_PROFILE_MISSING: &str = "已验证 Minecraft 授权，但该账号尚未创建 Minecraft 档案/角色名，请前往 minecraft.net 完成档案设置后重试。";
const MSG_PROFILE_SCHEMA: &str = "Minecraft 档案响应异常，登录未完成";
const MSG_PROFILE_DENIED: &str = "Minecraft 档案验证被拒绝，请重新登录";
const MSG_PROFILE_UNAVAILABLE: &str = "无法获取 Minecraft 档案（服务暂时不可用），请稍后重试，登录未完成";
const MSG_ENTITLEMENTS_DENIED: &str = "Minecraft 所有权验证被拒绝，请重新登录";
const MSG_NO_REFRESH_TOKEN: &str = "无可用刷新令牌，请重新登录";
const MSG_REFRESH_EXPIRED: &str = "刷新令牌已失效或被撤销，请重新登录";
const MSG_REFRESH_CHANGED: &str = "登录状态已变更，已放弃过期刷新";
const MSG_REFRESH_BUSY: &str = "登录刷新正在进行中，请稍后重试";
const MSG_REFRESH_FAILED: &str = "刷新登录失败，请检查配置或重新登录";
const MSG_SIGN_IN_REQUIRED: &str = "尚未登录，请先完成 Microsoft 正版登录";
const MSG_SAVE_FAILED: &str = "本地登录状态保存失败，请检查磁盘权限";
const MSG_DEVICE_SESSION: &str = "请在浏览器中打开验证地址并输入设备码，随后点击「我已完成授权，验证并登录」。";
const MSG_SIGNED_IN: &str = "已登录 Minecraft 正版账号";
const MSG_TOKEN_EXPIRED: &str = "登录凭据已过期，启动前将尝试刷新，或请重新登录";
const MSG_SIGNED_OUT: &str = "未登录";
const MSG_XBOX_NO_PROFILE: &str = "该微软账号尚未创建 Xbox 档案，请先在 Xbox 完成账号设置并确认拥有 Minecraft Java 版。";
const MSG_XBOX_REGION_UNAVAILABLE: &str = "Xbox 服务在当前地区不可用，请检查账号所在地区与 XSTS 策略。";
const MSG_XBOX_REGION_RESTRICTED: &str = "Xbox 授权在当前地区受限，请检查账号所在地区与 XSTS 策略。";
const MSG_XBOX_MINOR: &str = "该账号受家长控制或未成年限制，需由监护人授权后才能登录。";

fn auth_err(msg: &'static str) -> CoreError {
    CoreError::Auth(msg.to_owned())
}

/// 把未知传输错误映射为固定安全文案，绝不透传底层 cause。
fn transport_err() -> CoreError {
    auth_err(MSG_TRANSIENT)
}

/// 可注入 HTTP 传输；默认实现委托给共用 `HttpClient::request_json`。
pub trait AuthHttpTransport: Send + Sync {
    fn request_json(
        &self,
        spec: &RequestSpec,
        body: Option<&[u8]>,
        max_bytes: u64,
    ) -> Result<(u16, Value)>;
}

#[derive(Clone)]
pub struct SharedHttpTransport {
    http: HttpClient,
}

impl SharedHttpTransport {
    pub fn new(http: HttpClient) -> Self {
        Self { http }
    }
}

impl AuthHttpTransport for SharedHttpTransport {
    fn request_json(
        &self,
        spec: &RequestSpec,
        body: Option<&[u8]>,
        max_bytes: u64,
    ) -> Result<(u16, Value)> {
        self.http.request_json(spec, body, max_bytes)
    }
}

/// 可注入时钟，便于确定性测试。
pub trait AuthClock: Send + Sync {
    fn now_millis(&self) -> u64;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;
impl AuthClock for SystemClock {
    fn now_millis(&self) -> u64 {
        crate::tasks::now_millis()
    }
}

/// 可注入等待/延时实现。`is_cancelled` 允许快速响应取消与配置变更。
pub trait AuthDelay: Send + Sync {
    fn sleep(&self, duration: Duration, is_cancelled: &dyn Fn() -> bool) -> bool;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemDelay;
impl AuthDelay for SystemDelay {
    fn sleep(&self, duration: Duration, is_cancelled: &dyn Fn() -> bool) -> bool {
        let step = Duration::from_millis(WAKE_CHUNK_MS).min(duration);
        let mut left = duration;
        while left > Duration::ZERO {
            if is_cancelled() {
                return false;
            }
            let slice = step.min(left);
            std::thread::sleep(slice);
            left -= slice;
        }
        !is_cancelled()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reason {
    Cancelled,
    Replaced,
}

struct DeviceSession {
    id: u64,
    client_id: String,
    device_code: String,
    interval_ms: u64,
    expires_at_ms: u64,
    next_poll_at_ms: u64,
}

struct AuthState {
    generation: u64,
    next_session_id: u64,
    session: Option<DeviceSession>,
    polling: bool,
    refresh_in_flight: bool,
    reason: Option<Reason>,
}

impl AuthState {
    fn new() -> Self {
        Self {
            generation: 0,
            next_session_id: 0,
            session: None,
            polling: false,
            refresh_in_flight: false,
            reason: None,
        }
    }
}

struct AuthCore {
    state: Mutex<AuthState>,
    cv: Condvar,
}

/// 正版账号认证服务：实现 [`AuthProvider`]，并提供刷新与凭据获取（仅可信启动进程调用）。
#[derive(Clone)]
pub struct AccountService {
    store: Arc<Store>,
    transport: Arc<dyn AuthHttpTransport>,
    clock: Arc<dyn AuthClock>,
    delay: Arc<dyn AuthDelay>,
    core: Arc<AuthCore>,
}

impl AccountService {
    /// 标准构造：共用 `HttpClient` 提供 `request_json`。
    pub fn new(store: Arc<Store>, http: HttpClient) -> Self {
        Self::with_transport(store, Arc::new(SharedHttpTransport::new(http)))
    }

    /// 注入自定义传输（测试/proxy）。
    pub fn with_transport(store: Arc<Store>, transport: Arc<dyn AuthHttpTransport>) -> Self {
        Self::with_timing(
            store,
            transport,
            Arc::new(SystemClock),
            Arc::new(SystemDelay),
        )
    }

    /// 完整依赖注入：transport + clock + delay。
    pub fn with_timing(
        store: Arc<Store>,
        transport: Arc<dyn AuthHttpTransport>,
        clock: Arc<dyn AuthClock>,
        delay: Arc<dyn AuthDelay>,
    ) -> Self {
        Self {
            store,
            transport,
            clock,
            delay,
            core: Arc::new(AuthCore {
                state: Mutex::new(AuthState::new()),
                cv: Condvar::new(),
            }),
        }
    }

    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    fn now(&self) -> u64 {
        self.clock.now_millis()
    }

    fn configured_client_id(&self) -> Option<String> {
        let id = self.store.settings().microsoft_client_id;
        let id = id.trim();
        if id.is_empty()
            || id == PLACEHOLDER_MS_CLIENT_ID
            || id.starts_with("YOUR_")
            || id.len() < CLIENT_ID_MIN_LEN
            || id.len() > CLIENT_ID_MAX_LEN
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return None;
        }
        Some(id.to_owned())
    }

    fn assert_client_id(&self) -> Result<String> {
        self.configured_client_id().ok_or_else(|| auth_err(MSG_CLIENT_ID_UNCONFIGURED))
    }

    fn lock(&self) -> MutexGuard<'_, AuthState> {
        self.core.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn cv(&self) -> &Condvar {
        &self.core.cv
    }

    /// 使当前所有 in-flight 操作失效并唤醒等待者；不需要有效的 Client ID。
    fn invalidate(&self, reason: Reason) -> bool {
        let mut st = self.lock();
        st.generation = st.generation.wrapping_add(1);
        st.session = None;
        st.polling = false;
        st.refresh_in_flight = false;
        st.reason = Some(reason);
        self.cv().notify_all();
        true
    }

    fn had_session_or_activity(&self) -> bool {
        let mut st = self.lock();
        let had = st.session.is_some() || st.polling || st.refresh_in_flight;
        if had {
            st.generation = st.generation.wrapping_add(1);
            st.session = None;
            st.polling = false;
            st.refresh_in_flight = false;
            st.reason = Some(Reason::Cancelled);
            self.cv().notify_all();
        } else {
            st.generation = st.generation.wrapping_add(1);
        }
        had
    }

    /// 取消进行中的设备码登录与 in-flight 刷新/轮询（即使 Client ID 无效）。
    pub fn cancel_device(&self) -> bool {
        self.had_session_or_activity()
    }

    fn assert_attempt_active(&self, gen: u64, client_id: &str) -> Result<()> {
        let st = self.lock();
        if st.generation != gen || self.configured_client_id().as_deref() != Some(client_id) {
            return Err(auth_err(MSG_CHANGED));
        }
        Ok(())
    }

    fn assert_session_active(
        &self,
        st: &AuthState,
        gen: u64,
        session_id: u64,
        client_id: &str,
    ) -> Result<()> {
        if st.generation != gen {
            return Err(auth_err(match st.reason {
                Some(Reason::Cancelled) => MSG_CANCELLED,
                _ => MSG_SESSION_CHANGED,
            }));
        }
        if self.configured_client_id().as_deref() != Some(client_id) {
            return Err(auth_err(MSG_SESSION_CHANGED));
        }
        match &st.session {
            Some(s) if s.id == session_id => Ok(()),
            _ => Err(auth_err(match st.reason {
                Some(Reason::Cancelled) => MSG_CANCELLED,
                _ => MSG_SESSION_CHANGED,
            })),
        }
    }

    fn wait_until(&self, target_ms: u64, gen: u64, session_id: u64, client_id: &str) -> Result<()> {
        loop {
            {
                let st = self.lock();
                self.assert_session_active(&st, gen, session_id, client_id)?;
            }
            let remaining = target_ms.saturating_sub(self.now());
            if remaining == 0 {
                let st = self.lock();
                return self.assert_session_active(&st, gen, session_id, client_id);
            }
            let chunk = Duration::from_millis(remaining.min(WAKE_CHUNK_MS));
            let keep_waiting = self.delay.sleep(chunk, &|| {
                if let Ok(st) = self.core.state.lock() {
                    self.assert_session_active(&st, gen, session_id, client_id).is_ok()
                } else {
                    false
                }
            });
            let st = self.lock();
            self.assert_session_active(&st, gen, session_id, client_id)?;
            if !keep_waiting && self.now() < target_ms {
                // 被中断但尚未到期：继续通过下一轮严格状态检查。
                continue;
            }
        }
    }

    fn post_form(&self, url: &'static str, fields: &[(&str, &str)], max_bytes: u64) -> Result<(u16, Value)> {
        let body = encode_form(fields)?;
        if body.len() > MAX_REQUEST_BODY_BYTES {
            return Err(auth_err(MSG_SCHEMA));
        }
        let spec = RequestSpec {
            method: HttpMethod::Post,
            url: url.to_owned(),
            headers: vec![
                ("Content-Type".into(), "application/x-www-form-urlencoded".into()),
                ("Accept".into(), "application/json".into()),
            ],
            policy: auth_http_policy(),
        };
        self.transport.request_json(&spec, Some(body.as_bytes()), max_bytes).map_err(|_| transport_err())
    }

    fn post_json(&self, url: &'static str, body: &Value, max_bytes: u64) -> Result<(u16, Value)> {
        let bytes = serde_json::to_vec(body).map_err(|_| auth_err(MSG_SCHEMA))?;
        if bytes.len() > MAX_REQUEST_BODY_BYTES {
            return Err(auth_err(MSG_SCHEMA));
        }
        let spec = RequestSpec {
            method: HttpMethod::Post,
            url: url.to_owned(),
            headers: vec![
                ("Content-Type".into(), "application/json".into()),
                ("Accept".into(), "application/json".into()),
            ],
            policy: auth_http_policy(),
        };
        self.transport.request_json(&spec, Some(&bytes), max_bytes).map_err(|_| transport_err())
    }

    fn get_bearer(&self, url: &'static str, token: &str, max_bytes: u64) -> Result<(u16, Value)> {
        if token.len() < 8 || token.len() > 8192 || token.bytes().any(|b| b < 0x20 || b == 0x7f) {
            return Err(auth_err(MSG_SCHEMA));
        }
        let spec = RequestSpec {
            method: HttpMethod::Get,
            url: url.to_owned(),
            headers: vec![
                ("Authorization".into(), format!("Bearer {token}")),
                ("Accept".into(), "application/json".into()),
            ],
            policy: auth_http_policy(),
        };
        self.transport.request_json(&spec, None, max_bytes).map_err(|_| transport_err())
    }

    /// 已缓存凭据的结构完整性：令牌长度/可打印性、用户名、UUID、XUID 都必须合法。
    fn cached_auth_structure_valid(&self, auth: &StoredAuth) -> bool {
        (16..=8192).contains(&auth.access_token.len())
            && !auth.access_token.bytes().any(|b| b < 0x20 || b == 0x7f)
            && auth.refresh_token.as_deref().map_or(true, |t| {
                (8..=8192).contains(&t.len()) && !t.bytes().any(|b| b < 0x20 || b == 0x7f)
            })
            && (1..=64).contains(&auth.username.chars().count())
            && !auth.username.chars().any(|c| c.is_control())
            && is_uuid_hex(&auth.uuid)
            && auth.xuid.as_deref().map_or(true, |x| {
                (1..=32).contains(&x.len()) && x.bytes().all(|b| b.is_ascii_digit())
            })
    }

    fn safe_status(&self, auth: &StoredAuth) -> AuthStatus {
        let configured = self.configured_client_id().is_some();
        let structural = configured && self.cached_auth_structure_valid(auth);
        let valid = structural && auth.expires_at > self.now();
        let message = if !configured {
            MSG_CLIENT_ID_UNCONFIGURED
        } else if !self.cached_auth_structure_valid(auth) {
            MSG_SIGNED_OUT
        } else if auth.expires_at <= self.now() {
            MSG_TOKEN_EXPIRED
        } else {
            MSG_SIGNED_IN
        };
        AuthStatus {
            signed_in: valid,
            username: if structural { Some(auth.username.clone()) } else { None },
            uuid: if structural { Some(auth.uuid.clone()) } else { None },
            expires_at: if structural { Some(auth.expires_at) } else { None },
            client_id_configured: configured,
            message: message.to_owned(),
        }
    }

    /// 刷新 Microsoft + Xbox + Minecraft 令牌链并轮换 refresh_token；成功后仅写回 Store。
    pub fn refresh_auth(&self) -> Result<StoredAuth> {
        let client_id = self.assert_client_id()?;
        let gen = {
            let mut st = self.lock();
            if st.refresh_in_flight {
                return Err(auth_err(MSG_REFRESH_BUSY));
            }
            st.generation = st.generation.wrapping_add(1);
            st.session = None;
            st.polling = false;
            st.refresh_in_flight = true;
            st.reason = Some(Reason::Replaced);
            self.cv().notify_all();
            st.generation
        };

        let outcome = self.refresh_inner(gen, &client_id);
        if outcome.is_err() {
            let mut st = self.lock();
            if st.generation == gen {
                st.refresh_in_flight = false;
                self.cv().notify_all();
            }
        }
        outcome
    }

    fn refresh_inner(&self, gen: u64, client_id: &str) -> Result<StoredAuth> {
        let current = self.store.get_auth();
        let refresh_token = current
            .as_ref()
            .and_then(|a| a.refresh_token.as_deref())
            .filter(|t| (8..=8192).contains(&t.len()) && !t.bytes().any(|b| b < 0x20 || b == 0x7f))
            .ok_or_else(|| auth_err(MSG_NO_REFRESH_TOKEN))?
            .to_owned();
        self.assert_attempt_active(gen, client_id)?;

        let (status, data) = self.post_form(
            MS_TOKEN_URL,
            &[
                ("grant_type", REFRESH_GRANT),
                ("refresh_token", &refresh_token),
                ("client_id", client_id),
                ("scope", MS_SCOPE),
            ],
            AUTH_MAX_RESPONSE_BYTES,
        )?;
        self.assert_attempt_active(gen, client_id)?;

        if status != 200 {
            let code = safe_oauth_code(&data);
            if status == 400 || status == 401 {
                let permanent = matches!(
                    code,
                    Some("invalid_grant" | "interaction_required" | "consent_required" | "invalid_client" | "unauthorized_client")
                );
                if permanent {
                    let st = self.lock();
                    if st.generation == gen && self.configured_client_id().as_deref() == Some(client_id) {
                        self.store.clear_auth().map_err(|_| auth_err(MSG_SAVE_FAILED))?;
                    }
                    return Err(auth_err(match code {
                        Some("invalid_client") => MSG_INVALID_CLIENT,
                        Some("unauthorized_client") => MSG_UNAUTHORIZED_CLIENT,
                        _ => MSG_REFRESH_EXPIRED,
                    }));
                }
            }
            return Err(map_http_status(status, MSG_REFRESH_FAILED));
        }

        let token = parse_success_token(&data)?;
        let next_refresh = token.refresh_token.unwrap_or(refresh_token);
        if next_refresh.len() < 8 || next_refresh.len() > 8192 {
            return Err(auth_err(MSG_TOKEN_SCHEMA));
        }
        let fresh = self.exchange_xbox_for_minecraft(
            &token.access_token,
            Some(next_refresh),
            &|| self.assert_attempt_active(gen, client_id),
        )?;
        {
            let mut st = self.lock();
            if st.generation != gen || self.configured_client_id().as_deref() != Some(client_id) {
                return Err(auth_err(MSG_REFRESH_CHANGED));
            }
            self.store.set_auth(fresh.clone()).map_err(|_| auth_err(MSG_SAVE_FAILED))?;
            st.refresh_in_flight = false;
            self.cv().notify_all();
        }
        Ok(fresh)
    }

    /// 启动器调用：返回当前尚有效的 Minecraft 访问令牌；若已过期则尝试合法刷新。
    /// 仅可信进程内部使用，禁止写入日志、GUI 或错误对象。
    pub fn ensure_valid_auth(&self) -> Result<StoredAuth> {
        let _ = self.assert_client_id()?;
        let now = self.now();
        if let Some(auth) = self.store.get_auth() {
            if self.cached_auth_structure_valid(&auth)
                && auth.expires_at.saturating_sub(REFRESH_MARGIN_MS) > now
            {
                return Ok(auth);
            }
            if auth
                .refresh_token
                .as_deref()
                .filter(|t| (8..=8192).contains(&t.len()) && !t.bytes().any(|b| b < 0x20 || b == 0x7f))
                .is_some()
            {
                return self.refresh_auth();
            }
        }
        Err(auth_err(MSG_SIGN_IN_REQUIRED))
    }

    fn exchange_xbox_for_minecraft<F>(
        &self,
        ms_access: &str,
        ms_refresh: Option<String>,
        assert_active: &F,
    ) -> Result<StoredAuth>
    where
        F: Fn() -> Result<()>,
    {
        assert_active()?;
        let xbl_body = serde_json::json!({
            "Properties": {
                "AuthMethod": "RPS",
                "SiteName": "user.auth.xboxlive.com",
                "RpsTicket": format!("d={ms_access}"),
            },
            "RelyingParty": "http://auth.xboxlive.com",
            "TokenType": "JWT",
        });
        let (xbl_status, xbl_data) = self.post_json(XBL_AUTH_URL, &xbl_body, AUTH_MAX_RESPONSE_BYTES)?;
        assert_active()?;
        if xbl_status != 200 {
            return Err(map_xbox_status(xbl_status, &xbl_data));
        }
        let xbl = parse_identity(&xbl_data, MSG_XBL_SCHEMA)?;

        assert_active()?;
        let xsts_body = serde_json::json!({
            "Properties": { "Sandbox": "RETAIL", "UserTokens": [xbl.token] },
            "RelyingParty": "rp://api.minecraftservices.com/",
            "TokenType": "JWT",
        });
        let (xsts_status, xsts_data) = self.post_json(XSTS_AUTH_URL, &xsts_body, AUTH_MAX_RESPONSE_BYTES)?;
        assert_active()?;
        if xsts_status != 200 {
            return Err(map_xbox_status(xsts_status, &xsts_data));
        }
        let xsts = parse_identity(&xsts_data, MSG_XSTS_SCHEMA)?;
        if xsts.uhs != xbl.uhs {
            return Err(auth_err(MSG_UHS_MISMATCH));
        }
        if let (Some(a), Some(b)) = (xbl.xid.as_deref(), xsts.xid.as_deref()) {
            if a != b {
                return Err(auth_err(MSG_XID_MISMATCH));
            }
        }

        assert_active()?;
        let identity_token = format!("XBL3.0 x={};{}", xsts.uhs, xsts.token);
        let (mc_status, mc_data) = self.post_json(
            MC_LOGIN_URL,
            &serde_json::json!({ "identityToken": identity_token }),
            AUTH_MAX_RESPONSE_BYTES,
        )?;
        assert_active()?;
        if mc_status != 200 {
            return Err(map_http_status(mc_status, MSG_MC_TOKEN));
        }
        let mc_access = str_field(&mc_data, "access_token")
            .filter(|s| (16..=8192).contains(&s.len()))
            .ok_or_else(|| auth_err(MSG_SCHEMA))?
            .to_owned();
        let expires_in = num_field(&mc_data, "expires_in")
            .filter(|n| *n > 0.0 && *n <= MAX_ENTITY_TTL_S as f64)
            .unwrap_or(3600.0) as u64;
        let expires_in = expires_in.clamp(60, MAX_ENTITY_TTL_S);
        let mc_access_owned = mc_access;

        assert_active()?;
        let (ent_status, ent_data) = self.get_bearer(MC_ENTITLEMENTS_URL, &mc_access_owned, AUTH_MAX_RESPONSE_BYTES)?;
        assert_active()?;
        if ent_status != 200 {
            return Err(match ent_status {
                401 | 403 => auth_err(MSG_ENTITLEMENTS_DENIED),
                300..=399 => auth_err(MSG_REDIRECT),
                _ => auth_err(MSG_ENTITLEMENTS),
            });
        }
        let items = ent_data
            .get("items")
            .and_then(Value::as_array)
            .ok_or_else(|| auth_err(MSG_ENTITLEMENTS_SCHEMA))?;
        let owned = items.iter().any(|item| {
            item.get("name")
                .and_then(Value::as_str)
                .map(|n| matches!(n, "product_minecraft" | "game_minecraft" | "minecraft_java"))
                .unwrap_or(false)
        });
        if !owned {
            return Err(auth_err(MSG_NO_OWNERSHIP));
        }

        assert_active()?;
        let (profile_status, profile_data) = self.get_bearer(MC_PROFILE_URL, &mc_access_owned, AUTH_MAX_RESPONSE_BYTES)?;
        assert_active()?;
        if profile_status != 200 {
            return Err(match profile_status {
                404 => auth_err(MSG_PROFILE_MISSING),
                401 | 403 => auth_err(MSG_PROFILE_DENIED),
                300..=399 => auth_err(MSG_REDIRECT),
                _ => auth_err(MSG_PROFILE_UNAVAILABLE),
            });
        }
        let raw_id = str_field(&profile_data, "id")
            .filter(|s| is_uuid_hex(s))
            .ok_or_else(|| auth_err(MSG_PROFILE_SCHEMA))?;
        let username = str_field(&profile_data, "name")
            .filter(|s| (1..=64).contains(&s.chars().count()))
            .ok_or_else(|| auth_err(MSG_PROFILE_SCHEMA))?;
        let xuid = xbl
            .xid
            .or(xsts.xid)
            .filter(|x| (1..=32).contains(&x.len()) && x.bytes().all(|b| b.is_ascii_digit()));

        Ok(StoredAuth {
            access_token: mc_access_owned,
            refresh_token: ms_refresh,
            username: username.to_owned(),
            uuid: normalize_uuid(raw_id),
            xuid,
            expires_at: self.now().saturating_add(expires_in.saturating_mul(1000)),
        })
    }
}

impl AuthProvider for AccountService {
    fn status(&self) -> AuthStatus {
        match self.store.get_auth() {
            Some(auth) => self.safe_status(&auth),
            None => AuthStatus {
                client_id_configured: self.configured_client_id().is_some(),
                message: if self.configured_client_id().is_some() {
                    MSG_SIGNED_OUT.to_owned()
                } else {
                    MSG_CLIENT_ID_UNCONFIGURED.to_owned()
                },
                ..AuthStatus::default()
            },
        }
    }

    fn start_device(&self) -> Result<DeviceCodeSession> {
        let client_id = self.assert_client_id()?;
        let gen = {
            let mut st = self.lock();
            st.generation = st.generation.wrapping_add(1);
            st.session = None;
            st.polling = false;
            st.refresh_in_flight = false;
            st.reason = Some(Reason::Replaced);
            self.cv().notify_all();
            st.generation
        };
        let started_at = self.now();
        let response = self.post_form(
            MS_DEVICE_CODE_URL,
            &[("client_id", client_id.as_str()), ("scope", MS_SCOPE)],
            AUTH_MAX_RESPONSE_BYTES,
        );
        let (status, data) = match response {
            Ok(v) => v,
            Err(_) => {
                self.assert_attempt_active(gen, &client_id)?;
                return Err(transport_err());
            }
        };
        self.assert_attempt_active(gen, &client_id)?;
        if status != 200 {
            return Err(oauth_device_error(status, &data));
        }
        let device_code = str_field(&data, "device_code")
            .filter(|s| (8..=4096).contains(&s.len()) && !s.bytes().any(|b| b < 0x20 || b == 0x7f))
            .ok_or_else(|| auth_err(MSG_SCHEMA))?
            .to_owned();
        let user_code = str_field(&data, "user_code")
            .filter(|s| {
                (4..=64).contains(&s.len())
                    && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b' ' || b == b'-')
            })
            .ok_or_else(|| auth_err(MSG_SCHEMA))?
            .to_owned();
        let verification_uri = str_field(&data, "verification_uri")
            .filter(|s| s.len() <= 2048)
            .ok_or_else(|| auth_err(MSG_SCHEMA))?;
        let canonical_uri = canonical_ms_verification_url(verification_uri)
            .ok_or_else(|| auth_err(MSG_UNTRUSTED_URI))?;
        let expires_in_raw = num_field(&data, "expires_in")
            .filter(|n| n.is_finite() && *n > 0.0 && *n <= 3600.0)
            .ok_or_else(|| auth_err(MSG_SCHEMA))? as u64;
        let interval_raw = num_field(&data, "interval")
            .filter(|n| n.is_finite() && *n > 0.0 && *n <= 120.0)
            .ok_or_else(|| auth_err(MSG_SCHEMA))? as u64;

        let elapsed_s = self.now().saturating_sub(started_at) / 1000;
        let expires_in = expires_in_raw.saturating_sub(elapsed_s).clamp(1, MAX_DEVICE_EXPIRES_IN_S);
        let interval_ms = (interval_raw * 1000).clamp(MIN_POLL_INTERVAL_MS, MAX_POLL_INTERVAL_MS);
        let expires_at_ms = started_at.saturating_add(expires_in.saturating_mul(1000));
        let now = self.now();

        let mut st = self.lock();
        if st.generation != gen || self.configured_client_id().as_deref() != Some(client_id.as_str()) {
            return Err(auth_err(MSG_CHANGED));
        }
        let id = st.next_session_id.wrapping_add(1);
        st.next_session_id = id;
        st.session = Some(DeviceSession {
            id,
            client_id: client_id.clone(),
            device_code,
            interval_ms,
            expires_at_ms,
            next_poll_at_ms: now.saturating_add(interval_ms),
        });
        st.polling = false;
        st.reason = None;
        self.cv().notify_all();

        Ok(DeviceCodeSession {
            user_code,
            verification_uri: canonical_uri,
            expires_in,
            interval: interval_ms / 1000,
            message: MSG_DEVICE_SESSION.to_owned(),
        })
    }

    fn poll_device(&self) -> Result<AuthStatus> {
        let client_id = self.assert_client_id()?;
        let (gen, session_id, mut device_code, mut interval_ms, expires_at_ms, mut next_poll_at_ms) = {
            let mut st = self.lock();
            let session = st.session.as_ref().ok_or_else(|| auth_err(MSG_NO_SESSION))?;
            if session.client_id != client_id {
                return Err(auth_err(MSG_SESSION_CHANGED));
            }
            if st.polling {
                return Err(auth_err(MSG_POLL_BUSY));
            }
            if self.now() >= session.expires_at_ms {
                drop(st);
                self.invalidate(Reason::Replaced);
                return Err(auth_err(MSG_EXPIRED));
            }
            let captured = (
                st.generation,
                session.id,
                session.device_code.clone(),
                session.interval_ms,
                session.expires_at_ms,
                session.next_poll_at_ms,
            );
            st.polling = true;
            self.cv().notify_all();
            captured
        };

        let result = self.poll_loop(
            gen,
            session_id,
            &client_id,
            &mut device_code,
            &mut interval_ms,
            expires_at_ms,
            &mut next_poll_at_ms,
        );
        {
            let mut st = self.lock();
            if st.session.as_ref().map(|s| s.id) == Some(session_id) {
                if let (Ok(_), Ok(())) = (
                    &result,
                    self.assert_session_active(&st, gen, session_id, &client_id),
                ) {
                    // 成功路径已在 poll_loop 中原地写回并结束会话。
                } else {
                    st.polling = false;
                    if let Some(s) = st.session.as_mut() {
                        if s.id == session_id {
                            s.next_poll_at_ms = next_poll_at_ms;
                            s.interval_ms = interval_ms;
                        }
                    }
                    self.cv().notify_all();
                }
            }
        }
        result
    }

    fn logout(&self) -> Result<AuthStatus> {
        self.had_session_or_activity();
        self.store.clear_auth().map_err(|_| auth_err(MSG_SAVE_FAILED))?;
        Ok(self.status())
    }

    fn validate_verification_url(&self, url: &str) -> bool {
        canonical_ms_verification_url(url).is_some()
    }

    fn cancel_device(&self) -> bool {
        AccountService::cancel_device(self)
    }
}

impl AccountService {
    #[allow(clippy::too_many_arguments)]
    fn poll_loop(
        &self,
        gen: u64,
        session_id: u64,
        client_id: &str,
        device_code: &mut String,
        interval_ms: &mut u64,
        expires_at_ms: u64,
        next_poll_at_ms: &mut u64,
    ) -> Result<AuthStatus> {
        loop {
            {
                let st = self.lock();
                self.assert_session_active(&st, gen, session_id, client_id)?;
            }
            let target = (*next_poll_at_ms).min(expires_at_ms);
            self.wait_until(target, gen, session_id, client_id)?;
            {
                let st = self.lock();
                self.assert_session_active(&st, gen, session_id, client_id)?;
            }
            let now = self.now();
            if now >= expires_at_ms {
                self.invalidate(Reason::Replaced);
                return Err(auth_err(MSG_EXPIRED));
            }

            let (status, data) = self.post_form(
                MS_TOKEN_URL,
                &[
                    ("grant_type", DEVICE_CODE_GRANT),
                    ("device_code", device_code),
                    ("client_id", client_id),
                ],
                AUTH_MAX_RESPONSE_BYTES,
            )?;
            {
                let st = self.lock();
                self.assert_session_active(&st, gen, session_id, client_id)?;
            }
            let now = self.now();

            if status == 200 {
                let token = parse_success_token(&data)?;
                let exchanged = self.exchange_xbox_for_minecraft(
                    &token.access_token,
                    token.refresh_token,
                    &|| {
                        let st = self.lock();
                        self.assert_session_active(&st, gen, session_id, client_id)
                    },
                );
                let exchanged = match exchanged {
                    Ok(v) => v,
                    Err(e) => {
                        let st = self.lock();
                        if st.generation == gen && st.session.as_ref().map(|s| s.id) == Some(session_id) {
                            drop(st);
                            self.invalidate(Reason::Replaced);
                        }
                        return Err(e);
                    }
                };
                // 在持有状态锁期间完成最后一次有效性检查与 Store 写回，杜绝异步间隙。
                let mut st = self.lock();
                self.assert_session_active(&st, gen, session_id, client_id)?;
                self.store.set_auth(exchanged.clone()).map_err(|_| auth_err(MSG_SAVE_FAILED))?;
                st.session = None;
                st.polling = false;
                st.generation = st.generation.wrapping_add(1);
                st.reason = Some(Reason::Replaced);
                self.cv().notify_all();
                return Ok(self.safe_status(&exchanged));
            }

            let code = safe_oauth_code(&data);
            if status == 400 {
                match code {
                    Some("authorization_pending") => {
                        *next_poll_at_ms = now.saturating_add(*interval_ms);
                        continue;
                    }
                    Some("slow_down") => {
                        *interval_ms = (*interval_ms + SLOW_DOWN_MS).min(MAX_POLL_INTERVAL_MS);
                        *next_poll_at_ms = now.saturating_add(*interval_ms);
                        continue;
                    }
                    _ => {
                        self.invalidate(Reason::Replaced);
                        let msg = match code {
                            Some("expired_token") => MSG_EXPIRED,
                            Some("access_denied" | "authorization_declined") => MSG_DENIED,
                            Some("invalid_grant") => MSG_INVALID_GRANT,
                            Some("invalid_client") => MSG_INVALID_CLIENT,
                            Some("unauthorized_client") => MSG_UNAUTHORIZED_CLIENT,
                            _ => MSG_400_GENERIC,
                        };
                        return Err(auth_err(msg));
                    }
                }
            }
            if (300..400).contains(&status) {
                self.invalidate(Reason::Replaced);
                return Err(auth_err(MSG_REDIRECT));
            }
            if status == 401 || status == 403 {
                self.invalidate(Reason::Replaced);
                return Err(auth_err(MSG_400_GENERIC));
            }
            // 网络/5xx 等临时错误：保留会话，允许用户重试。
            return Err(transport_err());
        }
    }
}

// ---- OAuth 表单编码（严格 UTF-8 percent-encoding） ----

pub fn encode_form(fields: &[(&str, &str)]) -> Result<String> {
    let mut out = String::new();
    for (i, (k, v)) in fields.iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        out.push_str(&percent_encode(k.as_bytes()));
        out.push('=');
        out.push_str(&percent_encode(v.as_bytes()));
    }
    Ok(out)
}

fn percent_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0xf) as usize] as char);
        }
    }
    out
}

fn percent_decode_to_string(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// 拒绝含凭据类参数名的 query key（含 percent-encoded 字段名）。
fn has_secret_query_key(query: &str) -> bool {
    for part in query.split('&') {
        if part.is_empty() {
            continue;
        }
        let key = part.split_once('=').map(|(k, _)| k).unwrap_or(part);
        if key.is_empty() || key.len() > 256 {
            return true;
        }
        let decoded = percent_decode_to_string(key).to_ascii_lowercase();
        if decoded.contains("pass")
            || decoded.contains("secret")
            || decoded.contains("token")
            || decoded.contains("auth")
            || decoded.contains("key")
        {
            return true;
        }
    }
    false
}

/// 官方设备码验证地址严格规范化；非官方/不安全地址返回 `None`。
pub fn canonical_ms_verification_url(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > 2048 || raw.bytes().any(|b| b < 0x20 || b == 0x7f || b == b' ') {
        return None;
    }
    let rest = raw.strip_prefix("https://")?;
    let (authority, tail) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains('@') || authority.contains('[') {
        return None;
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if host.is_empty() || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') {
        return None;
    }
    if port.map(|p| p != "443").unwrap_or(false) {
        return None;
    }
    let host = host.to_ascii_lowercase();
    if tail.contains('#') {
        return None;
    }
    let (path_raw, query) = match tail.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (tail, None),
    };
    if query.map(has_secret_query_key).unwrap_or(false) {
        return None;
    }
    let path = path_raw.trim_end_matches('/');
    let canonical_path = match host.as_str() {
        "microsoft.com" => match path {
            "/link" => "/link",
            "/devicelogin" => "/devicelogin",
            _ => return None,
        },
        "login.microsoftonline.com" => match path {
            "" | "/" => "/",
            _ => return None,
        },
        _ => return None,
    };
    let mut out = format!("https://{host}{canonical_path}");
    if let Some(q) = query {
        if !q.is_empty() {
            out.push('?');
            out.push_str(q);
        }
    }
    Some(out)
}

/// 脱敏工具：导出供可信调用方在展示/日志前过滤文本；本模块自身不记录任何文本。
pub fn redact_auth_secrets(text: &str, known: &[String]) -> String {
    let mut out = text.to_owned();
    let mut secrets: Vec<String> = known
        .iter()
        .filter(|s| s.len() >= 6)
        .cloned()
        .collect();
    // 从 URL 查询和常见 KV 形式中收集敏感值。
    let kv = [
        "access_token", "refresh_token", "device_code", "id_token",
        "accessToken", "refreshToken", "deviceCode", "RpsTicket",
        "identityToken", "client_secret", "password", "token",
    ];
    for key in kv {
        let lower = key.to_ascii_lowercase();
        let mut search = 0;
        while let Some(pos) = out[search..].to_ascii_lowercase().find(&lower) {
            let start = search + pos;
            let after = &out[start + key.len()..];
            let after = after.trim_start_matches(|c: char| c == '=' || c == ':' || c == ' ' || c == '"' || c == '\'');
            let val: String = after
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '~' | '+' | '/' | '='))
                .collect();
            if val.len() >= 6 && !val.chars().all(|c| c == '=') {
                secrets.push(val);
            }
            search = start + key.len();
            if search >= out.len() {
                break;
            }
        }
    }
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    secrets.dedup();
    for secret in secrets.iter().take(128) {
        if secret.len() < 6 {
            continue;
        }
        out = out.replace(secret.as_str(), "<REDACTED>");
        out = out.replace(&percent_encode(secret.as_bytes()), "<REDACTED>");
    }
    // Bearer / XBL3.0 / JWT 形态兜底。
    let scrub = |input: &str| -> String {
        let bytes = input.as_bytes();
        let mut result = String::with_capacity(input.len());
        let mut i = 0;
        while i < bytes.len() {
            let tail = &input[i..];
            if let Some(rest) = tail.strip_prefix("Bearer ") {
                let tok_len = rest
                    .bytes()
                    .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'~' | b'+' | b'/' | b'='))
                    .count();
                if tok_len >= 6 {
                    result.push_str("Bearer <REDACTED>");
                    i += 7 + tok_len;
                    continue;
                }
            }
            if tail.starts_with("XBL3.0 x=") {
                let rest = &tail["XBL3.0 x=".len()..];
                let tok_len = rest.bytes().take_while(|b| *b != b' ' && *b != b';').count() + 1;
                let second = &rest[tok_len..];
                let second_len = second.bytes().take_while(|b| *b != b' ').count();
                if second_len >= 6 {
                    result.push_str("XBL3.0 <REDACTED>");
                    i += "XBL3.0 x=".len() + tok_len + second_len;
                    continue;
                }
            }
            let ch = input[i..].chars().next().unwrap();
            result.push(ch);
            i += ch.len_utf8();
        }
        result
    };
    out = scrub(&out);
    // 简单 JWT 形态（三段 base64url）。
    let mut result = String::with_capacity(out.len());
    for seg in out.split(' ') {
        if seg.starts_with("eyJ")
            && seg.split('.').count() == 3
            && seg.split('.').all(|p| p.len() >= 6 && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
        {
            result.push_str("<REDACTED> ");
        } else {
            result.push_str(seg);
            result.push(' ');
        }
    }
    result.trim_end().to_owned()
}

// ---- 严格响应 schema 与固定错误映射 ----

fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn num_field(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64)
}

fn safe_oauth_code(data: &Value) -> Option<&str> {
    str_field(data, "error").filter(|s| {
        (1..=64).contains(&s.len())
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    })
}

fn oauth_device_error(status: u16, data: &Value) -> CoreError {
    if (300..400).contains(&status) {
        return auth_err(MSG_REDIRECT);
    }
    let code = safe_oauth_code(data);
    if status == 400 || status == 401 {
        return err_for_device_code(code);
    }
    map_http_status(status, MSG_TRANSIENT)
}

fn err_for_device_code(code: Option<&str>) -> CoreError {
    auth_err(match code {
        Some("invalid_client") => MSG_INVALID_CLIENT,
        Some("unauthorized_client") => MSG_UNAUTHORIZED_CLIENT,
        Some("invalid_grant") => MSG_INVALID_GRANT,
        _ => MSG_400_GENERIC,
    })
}

fn map_http_status(status: u16, generic: &'static str) -> CoreError {
    if (300..400).contains(&status) {
        auth_err(MSG_REDIRECT)
    } else if (500..600).contains(&status) || status == 429 || status == 408 {
        auth_err(MSG_TRANSIENT)
    } else {
        auth_err(generic)
    }
}

fn map_xbox_status(status: u16, data: &Value) -> CoreError {
    if (300..400).contains(&status) {
        return auth_err(MSG_REDIRECT);
    }
    if status == 401 || status == 403 {
        let xerr = data.get("XErr").and_then(|v| match v {
            Value::Number(n) => n.as_u64().map(|n| n.to_string()),
            Value::String(s) if (1..=12).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()) => {
                Some(s.clone())
            }
            _ => None,
        });
        if let Some(code) = xerr {
            let msg = match code.as_str() {
                "2148916233" => MSG_XBOX_NO_PROFILE,
                "2148916235" => MSG_XBOX_REGION_UNAVAILABLE,
                "2148916236" => MSG_XBOX_REGION_RESTRICTED,
                "2148916238" => MSG_XBOX_MINOR,
                _ => MSG_XBL_DENIED,
            };
            // 仅允许固定文案；未知安全数字错误码通过固定模板（不含服务端 Message）。
            if matches!(code.as_str(), "2148916233" | "2148916235" | "2148916236" | "2148916238") {
                return auth_err(msg);
            }
            return CoreError::Auth(format!(
                "Xbox / XSTS 授权被拒绝（错误码 {code}），请确认微软账号已绑定 Xbox 且所在地区支持 XSTS 策略"
            ));
        }
        return auth_err(MSG_XBL_DENIED);
    }
    map_http_status(status, MSG_XBL_DENIED)
}

struct ParsedToken {
    access_token: String,
    refresh_token: Option<String>,
}

fn parse_success_token(data: &Value) -> Result<ParsedToken> {
    let access_token = str_field(data, "access_token")
        .filter(|s| (8..=8192).contains(&s.len()) && !s.bytes().any(|b| b < 0x20 || b == 0x7f))
        .ok_or_else(|| auth_err(MSG_TOKEN_SCHEMA))?
        .to_owned();
    let refresh_token = match data.get("refresh_token") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if (8..=8192).contains(&s.len()) && !s.bytes().any(|b| b < 0x20 || b == 0x7f) => {
            Some(s.clone())
        }
        _ => return Err(auth_err(MSG_TOKEN_SCHEMA)),
    };
    Ok(ParsedToken { access_token, refresh_token })
}

struct XboxIdentity {
    token: String,
    uhs: String,
    xid: Option<String>,
}

fn parse_identity(data: &Value, schema_msg: &'static str) -> Result<XboxIdentity> {
    let token = str_field(data, "Token")
        .filter(|s| (16..=8192).contains(&s.len()) && !s.bytes().any(|b| b < 0x20 || b == 0x7f))
        .ok_or_else(|| auth_err(schema_msg))?
        .to_owned();
    let xui = data
        .get("DisplayClaims")
        .and_then(|d| d.get("xui"))
        .and_then(Value::as_array)
        .ok_or_else(|| auth_err(schema_msg))?;
    let first = xui.first().ok_or_else(|| auth_err(schema_msg))?;
    let uhs = str_field(first, "uhs")
        .filter(|s| (1..=256).contains(&s.len()) && !s.bytes().any(|b| b < 0x20 || b == 0x7f))
        .ok_or_else(|| auth_err(schema_msg))?
        .to_owned();
    let xid = match first.get("xid") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.len() <= 64 && s.bytes().all(|b| b.is_ascii_digit()) => Some(s.clone()),
        _ => return Err(auth_err(schema_msg)),
    };
    Ok(XboxIdentity { token, uhs, xid })
}

fn is_uuid_hex(s: &str) -> bool {
    if s.len() == 32 {
        return s.bytes().all(|b| b.is_ascii_hexdigit());
    }
    if s.len() == 36 {
        let b = s.as_bytes();
        return b[8] == b'-'
            && b[13] == b'-'
            && b[18] == b'-'
            && b[23] == b'-'
            && [0..8, 9..13, 14..18, 19..23, 24..36]
                .iter()
                .all(|r| b[r.clone()].iter().all(|c| c.is_ascii_hexdigit()));
    }
    false
}

fn normalize_uuid(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.len() == 32 {
        format!(
            "{}-{}-{}-{}-{}",
            &lower[0..8],
            &lower[8..12],
            &lower[12..16],
            &lower[16..20],
            &lower[20..32]
        )
    } else {
        lower
    }
}

/// 检查响应中是否含合法 Java 版权益（供审核/测试复用）。
pub fn has_minecraft_java_entitlement(items: &[Value]) -> bool {
    const NAMES: &[&str] = &["product_minecraft", "game_minecraft", "minecraft_java"];
    items.iter().any(|item| {
        item.get("name")
            .and_then(Value::as_str)
            .map(|n| NAMES.contains(&n))
            .unwrap_or(false)
    })
}

/// 供测试确认白名单内容不被意外放宽。
pub fn allowed_hosts_set() -> BTreeSet<String> {
    AUTH_ALLOWED_HOSTS.iter().map(|s| (*s).to_owned()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::UrlParts;

    #[test]
    fn policy_is_strict_and_hosts_exact() {
        let p = auth_http_policy();
        assert_eq!(p.max_redirects, 0);
        assert!(!p.allow_cross_origin);
        assert!(!p.allow_remote_http);
        assert_eq!(p.timeout, AUTH_TIMEOUT);
        assert_eq!(allowed_hosts_set().len(), 4);
        let host = p.allowed_hosts.as_ref().unwrap();
        assert!(host.contains(&"login.microsoftonline.com".to_owned()));
        assert_eq!(UrlParts::parse(MS_DEVICE_CODE_URL).unwrap().port, 443);
        assert_eq!(UrlParts::parse(XBL_AUTH_URL).unwrap().port, 443);
    }

    #[test]
    fn percent_encoding_utf8() {
        assert_eq!(encode_form(&[("scope", "XboxLive.signin offline_access"), ("k", "中文 &=")]).unwrap(),
            "scope=XboxLive.signin%20offline_access&k=%E4%B8%AD%E6%96%87%20%26%3D");
    }

    #[test]
    fn canonical_url_allow_and_block() {
        for (raw, expected) in [
            ("https://microsoft.com/devicelogin", "https://microsoft.com/devicelogin"),
            ("https://microsoft.com/link/", "https://microsoft.com/link"),
            ("https://microsoft.com/devicelogin///?foo=bar&client_id=abc", "https://microsoft.com/devicelogin?foo=bar&client_id=abc"),
            ("https://microsoft.com:443/link", "https://microsoft.com/link"),
            ("https://MICROSOFT.COM/link", "https://microsoft.com/link"),
            ("https://login.microsoftonline.com", "https://login.microsoftonline.com/"),
            ("https://login.microsoftonline.com/?foo=bar", "https://login.microsoftonline.com/?foo=bar"),
        ] {
            assert_eq!(canonical_ms_verification_url(raw).as_deref(), Some(expected), "raw={raw}");
        }
        for bad in [
            "http://microsoft.com/devicelogin",
            "https://microsoft.com:8443/link",
            "https://microsoft.com:80/link",
            "https://user:pass@microsoft.com/link",
            "https://microsoft.com@evil.example/link",
            "https://microsoft.com/link#frag",
            "https://microsoft.com/",
            "https://microsoft.com/link/evil",
            "https://login.microsoftonline.com/consumers/oauth2/v2.0/token",
            "https://microsoft.com/devicelogin?token=fake",
            "https://microsoft.com/devicelogin?%70assword=x",
            "https://microsoft.com/devicelogin?access%5Ftoken=x",
            "https://microsoft.com/devicelogin?%74oken=x",
            "https://login.microsoftonline.com/?client_secret=x",
            "https://sub.microsoft.com/link",
            "https://microsoft.com.evil.example/link",
            "not-a-url",
            "",
        ] {
            assert!(canonical_ms_verification_url(bad).is_none(), "should reject {bad}");
        }
    }

    #[test]
    fn redaction_removes_tokens_bearer_jwt() {
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ0ZXN0In0.signature123456";
        let text = format!(
            "token=fake-secret-0123456789 | Bearer fake-secret-0123456789 | XBL3.0 x=uhs123;fake-xsts-token-0123 | {jwt}"
        );
        let out = redact_auth_secrets(&text, &["fake-secret-0123456789".into()]);
        assert!(!out.contains("fake-secret-0123456789"));
        assert!(!out.contains("fake-xsts-token-0123"));
        assert!(!out.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(out.contains("<REDACTED>"));
    }

    #[test]
    fn uuid_validation_and_normalization() {
        assert!(is_uuid_hex("12345678123443218234123456789abc"));
        assert!(is_uuid_hex("12345678-1234-4321-8234-123456789abc"));
        assert!(!is_uuid_hex("not-a-uuid"));
        assert_eq!(normalize_uuid("12345678123443218234123456789ABC"),
            "12345678-1234-4321-8234-123456789abc");
    }
}
