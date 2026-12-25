//! 认证核心独立安全测试：全部使用 fake transport / fake clock / fake delay，
//! 不连接任何真实微软、Xbox、Minecraft 账号或服务。

use startrail_core::auth::{
    allowed_hosts_set, auth_http_policy, canonical_ms_verification_url, encode_form,
    has_minecraft_java_entitlement, redact_auth_secrets, AccountService, AuthClock, AuthDelay,
    AuthHttpTransport, AUTH_ALLOWED_HOSTS, AUTH_MAX_RESPONSE_BYTES, AUTH_TIMEOUT, DEVICE_CODE_GRANT,
    MS_SCOPE,
};
use startrail_core::config::Store;
use startrail_core::constants::{MS_DEVICE_CODE_URL, MS_TOKEN_URL};
use startrail_core::contracts::AuthProvider;
use startrail_core::error::{CoreError, Result};
use startrail_core::http::{HttpMethod, RequestSpec};
use startrail_core::model::StoredAuth;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const WAIT_LIMIT: Duration = Duration::from_secs(5);

const CLIENT_ID: &str = "00000000-0000-4000-8000-000000000000";
const OTHER_CLIENT_ID: &str = "11111111-1111-4111-8111-111111111111";
const DEVICE_CODE: &str = "fake-device-code-0123456789";
const DEVICE_CODE_B: &str = "fake-device-code-B-0123456789";
const MS_ACCESS: &str = "fake-ms-access-0123456789abcdef";
const MS_REFRESH: &str = "fake-ms-refresh-0123456789abcdef";
const MS_REFRESH_ROTATED: &str = "fake-ms-refresh-rotated-0123456789";
const XBL_TOKEN: &str = "fake-xbl-token-0123456789abcdef";
const XSTS_TOKEN: &str = "fake-xsts-token-0123456789abcdef";
const MC_ACCESS: &str = "fake-mc-access-0123456789abcdef";
const UHS: &str = "fake-uhs-user-1";
const XUID: &str = "2533274800000001";
const UUID: &str = "12345678-1234-4321-8234-123456789abc";

const XBL_URL: &str = "https://user.auth.xboxlive.com/user/authenticate";
const XSTS_URL: &str = "https://xsts.auth.xboxlive.com/xsts/authorize";
const MC_LOGIN_URL: &str = "https://api.minecraftservices.com/authentication/login_with_xbox";
const ENTITLEMENTS_URL: &str = "https://api.minecraftservices.com/entitlements/mcstore";
const PROFILE_URL: &str = "https://api.minecraftservices.com/minecraft/profile";
const REVOKE_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/revoke";

#[derive(Clone)]
struct Deferred {
    requested: Arc<AtomicBool>,
    slot: Arc<Mutex<Option<std::result::Result<(u16, serde_json::Value), ()>>>>,
    cv: Arc<Condvar>,
}

impl Deferred {
    fn new() -> Self {
        Self {
            requested: Arc::new(AtomicBool::new(false)),
            slot: Arc::new(Mutex::new(None)),
            cv: Arc::new(Condvar::new()),
        }
    }
    fn resolve(&self, status: u16, body: serde_json::Value) {
        *self.slot.lock().unwrap() = Some(Ok((status, body)));
        self.cv.notify_all();
    }
    fn fail(&self) {
        *self.slot.lock().unwrap() = Some(Err(()));
        self.cv.notify_all();
    }
    fn wait_outcome(&self) -> std::result::Result<(u16, serde_json::Value), ()> {
        let mut guard = self.slot.lock().unwrap();
        let deadline = Instant::now() + WAIT_LIMIT;
        while guard.is_none() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                // 防止遗漏 resolve/fail 时挂死测试线程。
                *guard = Some(Err(()));
                self.cv.notify_all();
                return Err(());
            }
            let (next, _) = self.cv.wait_timeout(guard, left).unwrap();
            guard = next;
        }
        guard.take().unwrap()
    }
}

#[derive(Clone)]
enum Reply {
    Value(u16, serde_json::Value),
    Error,
    Deferred(Deferred),
}

#[derive(Clone)]
struct Call {
    spec: RequestSpec,
    body: Option<Vec<u8>>,
    max_bytes: u64,
}

#[derive(Default)]
struct FakeState {
    /// 测试按序注入的回复，优先于默认成功回复。
    replies: HashMap<String, VecDeque<Reply>>,
    /// 各端点的默认成功回复，可被重复消费。
    defaults: HashMap<String, Reply>,
    calls: Vec<Call>,
}

struct FakeTransport {
    state: Mutex<FakeState>,
    cv: Condvar,
}

impl FakeTransport {
    fn new() -> Self {
        Self { state: Mutex::new(FakeState::default()), cv: Condvar::new() }
    }
    fn push(&self, url: &str, reply: Reply) {
        self.state.lock().unwrap().replies.entry(url.to_owned()).or_default().push_back(reply);
    }
    fn set(&self, url: &str, status: u16, body: serde_json::Value) {
        self.push(url, Reply::Value(status, body));
    }
    fn set_default(&self, url: &str, status: u16, body: serde_json::Value) {
        self.state.lock().unwrap().defaults.insert(url.to_owned(), Reply::Value(status, body));
    }
    fn calls(&self) -> Vec<Call> {
        self.state.lock().unwrap().calls.clone()
    }
    fn calls_to(&self, url: &str) -> Vec<Call> {
        self.calls().into_iter().filter(|c| c.spec.url == url).collect()
    }
    fn wait_deferred(&self, d: &Deferred) {
        let mut st = self.state.lock().unwrap();
        let deadline = Instant::now() + WAIT_LIMIT;
        while !d.requested.load(Ordering::SeqCst) {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "timed out waiting for deferred request");
            let (next, _) = self.cv.wait_timeout(st, left).unwrap();
            st = next;
        }
    }
}

impl AuthHttpTransport for FakeTransport {
    fn request_json(&self, spec: &RequestSpec, body: Option<&[u8]>, max_bytes: u64) -> Result<(u16, serde_json::Value)> {
        let mut st = self.state.lock().unwrap();
        st.calls.push(Call { spec: spec.clone(), body: body.map(|b| b.to_vec()), max_bytes });
        self.cv.notify_all();
        let reply = st
            .replies
            .get_mut(&spec.url)
            .and_then(VecDeque::pop_front)
            .or_else(|| st.defaults.get(&spec.url).cloned())
            .unwrap_or(Reply::Error);
        match reply {
            Reply::Value(status, body) => Ok((status, body)),
            Reply::Error => Err(CoreError::Http("synthetic transport failure with secret".into())),
            Reply::Deferred(d) => {
                d.requested.store(true, Ordering::SeqCst);
                self.cv.notify_all();
                drop(st);
                d.wait_outcome().map_err(|_| CoreError::Http("synthetic deferred failure".into()))
            }
        }
    }
}

#[derive(Clone)]
struct TestClock {
    now: Arc<Mutex<u64>>,
}

impl TestClock {
    fn new(start: u64) -> Self {
        Self { now: Arc::new(Mutex::new(start)) }
    }
    fn advance(&self, ms: u64) {
        *self.now.lock().unwrap() += ms;
    }
}

impl AuthClock for TestClock {
    fn now_millis(&self) -> u64 {
        *self.now.lock().unwrap()
    }
}

#[derive(Clone)]
struct TestDelay {
    clock: TestClock,
    total_ms: Arc<AtomicU64>,
    chunks: Arc<Mutex<Vec<u64>>>,
}

impl TestDelay {
    fn new(clock: TestClock) -> Self {
        Self { clock, total_ms: Arc::new(AtomicU64::new(0)), chunks: Arc::new(Mutex::new(Vec::new())) }
    }
    fn total_ms(&self) -> u64 {
        self.total_ms.load(Ordering::SeqCst)
    }
}

impl AuthDelay for TestDelay {
    fn sleep(&self, duration: Duration, should_continue: &dyn Fn() -> bool) -> bool {
        if !should_continue() {
            return false;
        }
        let ms = duration.as_millis() as u64;
        self.clock.advance(ms);
        self.total_ms.fetch_add(ms, Ordering::SeqCst);
        let mut chunks = self.chunks.lock().unwrap();
        if chunks.len() < 256 {
            chunks.push(ms);
        }
        true
    }
}

struct Harness {
    store: Arc<Store>,
    transport: Arc<FakeTransport>,
    clock: TestClock,
    delay: TestDelay,
    service: AccountService,
    root: std::path::PathBuf,
}

impl Harness {
    fn new(client_id: Option<&str>) -> Self {
        let root = std::env::temp_dir().join(format!(
            "startrail-auth-test-{}-{:?}-{}",
            std::process::id(),
            std::thread::current().id(),
            atomic_seq()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let store = Arc::new(Store::open(&root).unwrap());
        if let Some(id) = client_id {
            store.update_settings(startrail_core::model::SettingsPatch {
                microsoft_client_id: Some(id.to_owned()),
                ..Default::default()
            }).unwrap();
        }
        let transport = Arc::new(FakeTransport::new());
        let clock = TestClock::new(1_700_000_000_000);
        let delay = TestDelay::new(clock.clone());
        let service = AccountService::with_timing(
            store.clone(),
            transport.clone(),
            Arc::new(clock.clone()),
            Arc::new(delay.clone()),
        );
        install_default_replies(&transport);
        Self { store, transport, clock, delay, service, root }
    }
    fn full_login(&self) -> StoredAuth {
        let start = self.service.start_device().unwrap();
        assert_eq!(start.user_code, "ABCD-EFGH");
        let status = self.service.poll_device().unwrap();
        assert!(status.signed_in);
        self.store.get_auth().unwrap()
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn atomic_seq() -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    SEQ.fetch_add(1, Ordering::Relaxed)
}

fn jv(s: &str) -> serde_json::Value {
    serde_json::from_str(s).unwrap()
}

fn install_default_replies(t: &FakeTransport) {
    t.set_default(MS_DEVICE_CODE_URL, 200, jv(&format!(r#"{{
        "device_code": "{DEVICE_CODE}", "user_code": "ABCD-EFGH",
        "verification_uri": "https://microsoft.com/devicelogin",
        "expires_in": 900, "interval": 3, "message": "IGNORED_REMOTE_MESSAGE"
    }}"#)));
    t.set_default(MS_TOKEN_URL, 200, jv(&format!(
        r#"{{"access_token": "{MS_ACCESS}", "refresh_token": "{MS_REFRESH}", "expires_in": 3600}}"#
    )));
    t.set_default(XBL_URL, 200, jv(&format!(
        r#"{{"Token": "{XBL_TOKEN}", "DisplayClaims": {{"xui": [{{"uhs": "{UHS}", "xid": "{XUID}"}}]}}}}"#
    )));
    t.set_default(XSTS_URL, 200, jv(&format!(
        r#"{{"Token": "{XSTS_TOKEN}", "DisplayClaims": {{"xui": [{{"uhs": "{UHS}", "xid": "{XUID}"}}]}}}}"#
    )));
    t.set_default(MC_LOGIN_URL, 200, jv(&format!(
        r#"{{"access_token": "{MC_ACCESS}", "expires_in": 7200}}"#
    )));
    t.set_default(ENTITLEMENTS_URL, 200, jv(r#"{"items": [{"name": "product_minecraft"}]}"#));
    t.set_default(PROFILE_URL, 200, jv(&format!(r#"{{"id": "{UUID}", "name": "TestPlayer"}}"#)));
}

fn device_reply(code: &str, user_code: &str) -> serde_json::Value {
    jv(&format!(r#"{{
        "device_code": "{code}", "user_code": "{user_code}",
        "verification_uri": "https://microsoft.com/devicelogin",
        "expires_in": 900, "interval": 3
    }}"#))
}

fn err_text(e: CoreError) -> String {
    e.to_string()
}

#[test]
fn standard_requests_policy_and_full_login() {
    let h = Harness::new(Some(CLIENT_ID));
    let session = h.service.start_device().unwrap();
    assert_eq!(session.user_code, "ABCD-EFGH");
    assert_eq!(session.verification_uri, "https://microsoft.com/devicelogin");
    assert_eq!(session.expires_in, 900);
    assert_eq!(session.interval, 3);
    assert!(!session.message.contains("IGNORED_REMOTE_MESSAGE"));
    assert!(!session.message.contains(DEVICE_CODE));

    let status = h.service.poll_device().unwrap();
    assert!(status.signed_in);
    assert_eq!(status.username.as_deref(), Some("TestPlayer"));
    assert_eq!(status.uuid.as_deref(), Some(UUID));
    assert_eq!(status.client_id_configured, true);
    let status_text = format!("{status:?}");
    for secret in [MS_ACCESS, MS_REFRESH, XBL_TOKEN, XSTS_TOKEN, DEVICE_CODE] {
        assert!(!status_text.contains(secret));
    }

    let auth = h.store.get_auth().unwrap();
    assert_eq!(auth.access_token, MC_ACCESS);
    assert_eq!(auth.refresh_token.as_deref(), Some(MS_REFRESH));
    assert_eq!(auth.username, "TestPlayer");
    assert_eq!(auth.uuid, UUID);
    assert_eq!(auth.xuid.as_deref(), Some(XUID));

    let calls = h.transport.calls();
    // devicecode + token + XBL + XSTS + MC login + entitlements + profile = 7
    assert_eq!(calls.len(), 7);
    for c in &calls {
        assert_eq!(c.max_bytes, AUTH_MAX_RESPONSE_BYTES);
        let p = &c.spec.policy;
        assert_eq!(p.max_redirects, 0);
        assert_eq!(p.timeout, AUTH_TIMEOUT);
        assert!(!p.allow_cross_origin);
        assert!(!p.allow_remote_http);
        assert_eq!(p.allowed_hosts.as_ref().unwrap().len(), AUTH_ALLOWED_HOSTS.len());
        assert!(p.allowed_hosts.as_ref().unwrap().contains(&"login.microsoftonline.com".to_owned()));
        assert!(startrail_core::http::UrlParts::parse(&c.spec.url).unwrap().scheme == "https");
        assert!(c.spec.url.starts_with("https://"));
        assert!(c.spec.headers.iter().any(|(k, _)| k == "Accept"));
    }
    let devicecode = h.transport.calls_to(MS_DEVICE_CODE_URL);
    assert_eq!(devicecode[0].spec.method, HttpMethod::Post);
    let body = String::from_utf8(devicecode[0].body.clone().unwrap()).unwrap();
    assert!(body.contains(&format!("client_id={CLIENT_ID}")));
    assert!(body.contains("scope=XboxLive.signin%20offline_access"));
    assert_eq!(body, encode_form(&[("client_id", CLIENT_ID), ("scope", MS_SCOPE)]).unwrap());
    let token_calls = h.transport.calls_to(MS_TOKEN_URL);
    assert_eq!(token_calls.len(), 1);
    let token_body = String::from_utf8(token_calls[0].body.clone().unwrap()).unwrap();
    assert_eq!(
        token_body,
        encode_form(&[
            ("grant_type", DEVICE_CODE_GRANT),
            ("device_code", DEVICE_CODE),
            ("client_id", CLIENT_ID),
        ]).unwrap()
    );
    assert!(!token_body.contains("refresh_token"));
    let xbl_body: serde_json::Value = serde_json::from_slice(&h.transport.calls_to(XBL_URL)[0].body.clone().unwrap()).unwrap();
    assert_eq!(xbl_body["Properties"]["RpsTicket"], format!("d={MS_ACCESS}"));
    assert_eq!(xbl_body["RelyingParty"], "http://auth.xboxlive.com");
    let xsts_body: serde_json::Value = serde_json::from_slice(&h.transport.calls_to(XSTS_URL)[0].body.clone().unwrap()).unwrap();
    assert_eq!(xsts_body["Properties"]["UserTokens"][0], XBL_TOKEN);
    assert_eq!(xsts_body["RelyingParty"], "rp://api.minecraftservices.com/");
    let mc_body: serde_json::Value = serde_json::from_slice(&h.transport.calls_to(MC_LOGIN_URL)[0].body.clone().unwrap()).unwrap();
    assert_eq!(mc_body["identityToken"], format!("XBL3.0 x={UHS};{XSTS_TOKEN}"));
    for url in [ENTITLEMENTS_URL, PROFILE_URL] {
        let c = &h.transport.calls_to(url)[0];
        assert_eq!(c.spec.method, HttpMethod::Get);
        assert_eq!(c.spec.headers[0].1, format!("Bearer {MC_ACCESS}"));
        assert!(c.body.is_none());
    }
    assert!(h.transport.calls_to(REVOKE_URL).is_empty());
}

#[test]
fn client_id_placeholder_and_invalid_rejected_without_network() {
    let h = Harness::new(None);
    assert!(!h.service.status().client_id_configured);
    for err in [
        h.service.start_device().unwrap_err(),
        h.service.poll_device().unwrap_err(),
        h.service.refresh_auth().unwrap_err(),
        h.service.ensure_valid_auth().unwrap_err(),
    ] {
        assert!(err_text(err).contains("未配置有效"));
    }
    assert!(h.transport.calls().is_empty());
    assert!(!h.service.cancel_device());
    assert_eq!(h.service.logout().unwrap().signed_in, false);

    h.store.update_settings(startrail_core::model::SettingsPatch {
        microsoft_client_id: Some("bad client id\r\nX-Injected: 1".into()),
        ..Default::default()
    }).unwrap();
    assert!(err_text(h.service.start_device().unwrap_err()).contains("未配置有效"));
    assert!(!h.service.cancel_device());
    assert!(h.service.logout().is_ok());
    assert!(h.transport.calls().is_empty());
}

#[test]
fn device_code_schema_and_verification_uri_rejections() {
    let bad_cases = [
        jv(&format!(r#"{{"device_code": "{DEVICE_CODE}", "user_code": "bad;code",
            "verification_uri": "https://microsoft.com/devicelogin", "expires_in": 900, "interval": 3}}"#)),
        jv(&format!(r#"{{"device_code": "{DEVICE_CODE}", "user_code": "ABCD-EFGH",
            "verification_uri": "https://evil.example/devicelogin", "expires_in": 900, "interval": 3}}"#)),
        jv(&format!(r#"{{"device_code": "{DEVICE_CODE}", "user_code": "ABCD-EFGH",
            "verification_uri": "https://microsoft.com/devicelogin?token=leak", "expires_in": 900, "interval": 3}}"#)),
        jv(&format!(r#"{{"device_code": "{DEVICE_CODE}", "user_code": "ABCD-EFGH",
            "verification_uri": "https://microsoft.com/devicelogin#frag", "expires_in": 900, "interval": 3}}"#)),
        jv(&format!(r#"{{"device_code": "{DEVICE_CODE}", "user_code": "ABCD-EFGH",
            "verification_uri": "https://microsoft.com:8443/link", "expires_in": 900, "interval": 3}}"#)),
        jv(&format!(r#"{{"device_code": "{DEVICE_CODE}", "user_code": "ABCD-EFGH",
            "verification_uri": "http://microsoft.com/devicelogin", "expires_in": 900, "interval": 3}}"#)),
        jv(&format!(r#"{{"device_code": "{DEVICE_CODE}", "user_code": "ABCD-EFGH",
            "verification_uri": "https://microsoft.com/devicelogin", "expires_in": -1, "interval": 3}}"#)),
        jv(&format!(r#"{{"device_code": "{DEVICE_CODE}", "user_code": "ABCD-EFGH",
            "verification_uri": "https://microsoft.com/devicelogin", "expires_in": 900, "interval": "3"}}"#)),
        jv(&format!(r#"{{"device_code": "short", "user_code": "ABCD-EFGH",
            "verification_uri": "https://microsoft.com/devicelogin", "expires_in": 900, "interval": 3}}"#)),
    ];
    for data in bad_cases {
        let h = Harness::new(Some(CLIENT_ID));
        h.transport.push(MS_DEVICE_CODE_URL, Reply::Value(200, data));
        assert!(h.service.start_device().is_err());
        assert!(h.transport.calls_to(MS_TOKEN_URL).is_empty());
    }
    let h = Harness::new(Some(CLIENT_ID));
    h.transport.set(MS_DEVICE_CODE_URL, 302, jv(r#"{"location": "https://evil.example"}"#));
    assert!(err_text(h.service.start_device().unwrap_err()).contains("意外重定向"));

    let h = Harness::new(Some(CLIENT_ID));
    h.transport.set(MS_DEVICE_CODE_URL, 400, jv(&format!(
        r#"{{"error": "invalid_client", "error_description": "{MS_ACCESS}"}}"#
    )));
    let e = err_text(h.service.start_device().unwrap_err());
    assert!(e.contains("Client ID 无效"));
    assert!(!e.contains(MS_ACCESS));
}

#[test]
fn canonical_verification_url_whitelist_and_percent_encoded_keys() {
    let h = Harness::new(Some(CLIENT_ID));
    for (raw, expected) in [
        ("https://microsoft.com/devicelogin", "https://microsoft.com/devicelogin"),
        ("https://microsoft.com/link/", "https://microsoft.com/link"),
        ("https://microsoft.com:443/link?foo=bar&client_id=abc", "https://microsoft.com/link?foo=bar&client_id=abc"),
        ("https://MICROSOFT.COM/link", "https://microsoft.com/link"),
        ("https://login.microsoftonline.com", "https://login.microsoftonline.com/"),
        ("https://login.microsoftonline.com/?foo=bar", "https://login.microsoftonline.com/?foo=bar"),
    ] {
        assert!(h.service.validate_verification_url(raw));
        assert_eq!(canonical_ms_verification_url(raw).as_deref(), Some(expected));
    }
    for bad in [
        "http://microsoft.com/devicelogin",
        "https://microsoft.com:8443/link",
        "https://microsoft.com:80/link",
        "https://user:pass@microsoft.com/link",
        "https://microsoft.com@evil.example/link",
        "https://microsoft.com/link#frag",
        "https://login.microsoftonline.com/#section",
        "https://microsoft.com",
        "https://microsoft.com/",
        "https://microsoft.com/link/evil",
        "https://microsoft.com/consumers/oauth2/v2.0/devicecode",
        "https://login.microsoftonline.com/consumers/oauth2/v2.0/token",
        "https://login.microsoftonline.com/devicelogin",
        "https://sub.microsoft.com/link",
        "https://microsoft.com.evil.example/link",
        "https://microsoft.com/devicelogin?token=fake",
        "https://microsoft.com/devicelogin?Password=fake",
        "https://microsoft.com/devicelogin?%70asswd=fake",
        "https://microsoft.com/devicelogin?%74oken=fake",
        "https://microsoft.com/devicelogin?client%5Fsecret=fake",
        "https://login.microsoftonline.com/?%73ecret=fake",
        "not-a-url",
        "",
    ] {
        assert!(!h.service.validate_verification_url(bad), "should reject {bad}");
        assert!(canonical_ms_verification_url(bad).is_none(), "should reject {bad}");
    }
}

#[test]
fn poll_pending_slow_down_and_delay_budget() {
    let h = Harness::new(Some(CLIENT_ID));
    h.service.start_device().unwrap();
    h.transport.set(MS_TOKEN_URL, 400, jv(r#"{"error": "authorization_pending", "error_description": "secret"}"#));
    h.transport.set(MS_TOKEN_URL, 400, jv(r#"{"error": "slow_down"}"#));
    h.transport.set(MS_TOKEN_URL, 200, jv(&format!(
        r#"{{"access_token": "{MS_ACCESS}", "refresh_token": "{MS_REFRESH}", "expires_in": 3600}}"#
    )));
    let status = h.service.poll_device().unwrap();
    assert!(status.signed_in);
    assert_eq!(h.transport.calls_to(MS_TOKEN_URL).len(), 3);
    // 3s 初始等待 + 3s pending + 8s slow_down(3+5) = 14s 虚拟等待，无真实 sleep。
    assert_eq!(h.delay.total_ms(), 14_000);
}

#[test]
fn poll_respects_expiry_deadline() {
    let h = Harness::new(Some(CLIENT_ID));
    h.transport.set(MS_DEVICE_CODE_URL, 200, jv(&format!(
        r#"{{"device_code": "{DEVICE_CODE}", "user_code": "ABCD-EFGH",
        "verification_uri": "https://microsoft.com/devicelogin", "expires_in": 6, "interval": 3}}"#
    )));
    h.transport.set(MS_TOKEN_URL, 400, jv(r#"{"error": "authorization_pending"}"#));
    h.service.start_device().unwrap();
    let e = err_text(h.service.poll_device().unwrap_err());
    assert!(e.contains("设备码已过期"));
    assert!(err_text(h.service.poll_device().unwrap_err()).contains("没有进行中的设备码"));
}

#[test]
fn poll_400_codes_never_echo_server_description() {
    for (code, expected) in [
        ("expired_token", "设备码已过期"),
        ("access_denied", "拒绝授权"),
        ("authorization_declined", "拒绝授权"),
        ("invalid_grant", "设备码已失效"),
        ("invalid_client", "Client ID 无效"),
        ("unknown_code", "验证失败"),
    ] {
        let h = Harness::new(Some(CLIENT_ID));
        h.transport.set(MS_TOKEN_URL, 400, jv(&format!(
            r#"{{"error": "{code}", "error_description": "failed device_code={DEVICE_CODE} token={MS_ACCESS}"}}"#
        )));
        h.service.start_device().unwrap();
        let e = err_text(h.service.poll_device().unwrap_err());
        assert!(e.contains(expected), "code={code}: {e}");
        assert!(!e.contains(DEVICE_CODE));
        assert!(!e.contains(MS_ACCESS));
        assert!(!e.contains("failed device_code"));
        assert!(err_text(h.service.poll_device().unwrap_err()).contains("没有进行中的设备码"));
    }
}

#[test]
fn transient_network_and_5xx_keep_session_for_retry() {
    let h = Harness::new(Some(CLIENT_ID));
    h.transport.push(MS_TOKEN_URL, Reply::Error);
    h.transport.set(MS_TOKEN_URL, 503, jv(r#"{"Message": "leak"}"#));
    h.transport.set(MS_TOKEN_URL, 200, jv(&format!(
        r#"{{"access_token": "{MS_ACCESS}", "refresh_token": "{MS_REFRESH}", "expires_in": 3600}}"#
    )));
    h.service.start_device().unwrap();
    let e1 = err_text(h.service.poll_device().unwrap_err());
    assert!(e1.contains("暂时不可用"));
    assert!(!e1.contains("leak"));
    let e2 = err_text(h.service.poll_device().unwrap_err());
    assert!(e2.contains("暂时不可用"));
    assert!(h.service.poll_device().unwrap().signed_in);
    assert!(h.store.get_auth().is_some());
}

#[test]
fn two_deferred_starts_out_of_order_old_success_cannot_override() {
    let h = Harness::new(Some(CLIENT_ID));
    let slow = Deferred::new();
    h.transport.push(MS_DEVICE_CODE_URL, Reply::Deferred(slow.clone()));
    h.transport.set(MS_DEVICE_CODE_URL, 200, device_reply(DEVICE_CODE_B, "IJKL-MNOP"));
    let t = h.service.clone();
    let first = std::thread::spawn(move || t.start_device());
    h.transport.wait_deferred(&slow);
    let newest = h.service.start_device().unwrap();
    assert_eq!(newest.user_code, "IJKL-MNOP");
    slow.resolve(200, device_reply(DEVICE_CODE, "ABCD-EFGH"));
    let e = err_text(first.join().unwrap().unwrap_err());
    assert!(e.contains("已变更"));
    assert!(h.service.poll_device().unwrap().signed_in);
    let token_body = String::from_utf8(h.transport.calls_to(MS_TOKEN_URL)[0].body.clone().unwrap()).unwrap();
    assert!(token_body.contains(DEVICE_CODE_B));
    assert!(!token_body.contains(DEVICE_CODE));
}

#[test]
fn two_deferred_starts_out_of_order_old_failure_ignored() {
    let h = Harness::new(Some(CLIENT_ID));
    let slow = Deferred::new();
    h.transport.push(MS_DEVICE_CODE_URL, Reply::Deferred(slow.clone()));
    h.transport.set(MS_DEVICE_CODE_URL, 200, device_reply(DEVICE_CODE_B, "IJKL-MNOP"));
    let t = h.service.clone();
    let first = std::thread::spawn(move || t.start_device());
    h.transport.wait_deferred(&slow);
    assert_eq!(h.service.start_device().unwrap().user_code, "IJKL-MNOP");
    slow.fail();
    assert!(err_text(first.join().unwrap().unwrap_err()).contains("已变更"));
    assert!(h.service.poll_device().unwrap().signed_in);
}

#[test]
fn cancel_during_in_flight_start_prevents_late_login() {
    let h = Harness::new(Some(CLIENT_ID));
    let slow = Deferred::new();
    h.transport.push(MS_DEVICE_CODE_URL, Reply::Deferred(slow.clone()));
    let t = h.service.clone();
    let started = std::thread::spawn(move || t.start_device());
    h.transport.wait_deferred(&slow);
    assert!(!h.service.cancel_device());
    slow.resolve(200, device_reply(DEVICE_CODE, "ABCD-EFGH"));
    assert!(err_text(started.join().unwrap().unwrap_err()).contains("已变更"));
    assert!(err_text(h.service.poll_device().unwrap_err()).contains("没有进行中的设备码"));
    assert!(h.transport.calls_to(MS_TOKEN_URL).is_empty());
}

#[test]
fn cancel_and_config_change_during_poll() {
    let h = Harness::new(Some(CLIENT_ID));
    h.service.start_device().unwrap();
    let slow = Deferred::new();
    h.transport.push(MS_TOKEN_URL, Reply::Deferred(slow.clone()));
    let t = h.service.clone();
    let p1 = std::thread::spawn(move || t.poll_device());
    h.transport.wait_deferred(&slow);
    assert!(h.service.cancel_device());
    slow.resolve(200, jv(&format!(
        r#"{{"access_token": "{MS_ACCESS}", "refresh_token": "{MS_REFRESH}", "expires_in": 3600}}"#
    )));
    assert!(err_text(p1.join().unwrap().unwrap_err()).contains("登录已取消"));
    assert!(h.store.get_auth().is_none());
    assert!(!h.service.cancel_device());

    h.service.start_device().unwrap();
    h.store.update_settings(startrail_core::model::SettingsPatch {
        microsoft_client_id: Some(OTHER_CLIENT_ID.into()),
        ..Default::default()
    }).unwrap();
    assert!(err_text(h.service.poll_device().unwrap_err()).contains("会话已变更"));
    let token_calls = h.transport.calls_to(MS_TOKEN_URL).len();
    assert_eq!(token_calls, 1);

    h.store.update_settings(startrail_core::model::SettingsPatch {
        microsoft_client_id: Some(CLIENT_ID.into()),
        ..Default::default()
    }).unwrap();
    h.service.start_device().unwrap();
    let slow2 = Deferred::new();
    h.transport.push(MS_TOKEN_URL, Reply::Deferred(slow2.clone()));
    let t = h.service.clone();
    let p2 = std::thread::spawn(move || t.poll_device());
    h.transport.wait_deferred(&slow2);
    // SettingsPatch 的 None 表示不修改；置为占位符才等同清空配置。
    h.store.update_settings(startrail_core::model::SettingsPatch {
        microsoft_client_id: Some("YOUR_MICROSOFT_CLIENT_ID".into()),
        ..Default::default()
    }).unwrap();
    slow2.resolve(200, jv(&format!(
        r#"{{"access_token": "{MS_ACCESS}", "refresh_token": "{MS_REFRESH}", "expires_in": 3600}}"#
    )));
    let e = err_text(p2.join().unwrap().unwrap_err());
    assert!(e.contains("未配置有效") || e.contains("会话已变更"), "unexpected: {e}");
    assert!(h.store.get_auth().is_none());
}

#[test]
fn in_flight_poll_token_cancelled_does_not_exchange_or_write() {
    let h = Harness::new(Some(CLIENT_ID));
    h.service.start_device().unwrap();
    let slow = Deferred::new();
    h.transport.push(MS_TOKEN_URL, Reply::Deferred(slow.clone()));
    let t = h.service.clone();
    let pending = std::thread::spawn(move || t.poll_device());
    h.transport.wait_deferred(&slow);
    assert!(h.service.cancel_device());
    slow.resolve(200, jv(&format!(
        r#"{{"access_token": "{MS_ACCESS}", "refresh_token": "{MS_REFRESH}", "expires_in": 3600}}"#
    )));
    assert!(err_text(pending.join().unwrap().unwrap_err()).contains("登录已取消"));
    assert!(h.transport.calls_to(XBL_URL).is_empty());
    assert!(h.store.get_auth().is_none());
}

#[test]
fn concurrent_poll_same_session_rejected() {
    let h = Harness::new(Some(CLIENT_ID));
    h.service.start_device().unwrap();
    let slow = Deferred::new();
    h.transport.push(MS_TOKEN_URL, Reply::Deferred(slow.clone()));
    let t = h.service.clone();
    let p1 = std::thread::spawn(move || t.poll_device());
    h.transport.wait_deferred(&slow);
    let e = err_text(h.service.poll_device().unwrap_err());
    assert!(e.contains("正在验证中"));
    slow.resolve(200, jv(&format!(
        r#"{{"access_token": "{MS_ACCESS}", "refresh_token": "{MS_REFRESH}", "expires_in": 3600}}"#
    )));
    assert!(p1.join().unwrap().is_ok());
}

#[test]
fn xbox_xsts_uhs_xid_and_safe_error_mapping() {
    let cases = [
        (XBL_URL, 200, jv(r#"{"Token": "fake-xbl-token-0123456789abcdef", "DisplayClaims": {"xui": []}}"#), "Xbox Live 认证响应异常"),
        (XSTS_URL, 200, jv(&format!(r#"{{"Token": "{XSTS_TOKEN}", "DisplayClaims": {{"xui": [{{"uhs": "other-user"}}]}}}}"#)), "用户标识校验失败"),
        (XSTS_URL, 200, jv(&format!(r#"{{"Token": "{XSTS_TOKEN}", "DisplayClaims": {{"xui": [{{"uhs": "{UHS}", "xid": "9999999999999999"}}]}}}}"#)), "账号不一致"),
        (XSTS_URL, 401, jv(&format!(r#"{{"XErr": 2148916233, "Message": "leak {MS_ACCESS}"}}"#)), "尚未创建 Xbox 档案"),
        (XSTS_URL, 401, jv(&format!(r#"{{"XErr": 2148916238, "Message": "leak {DEVICE_CODE}"}}"#)), "家长控制"),
        (XSTS_URL, 403, jv(&format!(r#"{{"XErr": "2148916235", "Message": "leak {MS_ACCESS}"}}"#)), "地区不可用"),
        (XSTS_URL, 401, jv(&format!(r#"{{"XErr": 999999, "Message": "leak {MS_ACCESS} {DEVICE_CODE}"}}"#)), "错误码 999999"),
    ];
    for (url, status, body, expected) in cases {
        let h = Harness::new(Some(CLIENT_ID));
        h.transport.set(url, status, body);
        h.service.start_device().unwrap();
        let e = err_text(h.service.poll_device().unwrap_err());
        assert!(e.contains(expected), "url={url}, expected={expected}, got={e}");
        assert!(!e.contains(MS_ACCESS));
        assert!(!e.contains(DEVICE_CODE));
        assert!(!e.contains("leak"));
        assert!(h.store.get_auth().is_none());
    }
}

#[test]
fn ownership_and_profile_verification_required() {
    for (url, status, body, expected) in [
        (ENTITLEMENTS_URL, 200, jv(r#"{"items": [{"name": "some_other_product"}]}"#), "未验证到 Minecraft Java 版所有权"),
        (ENTITLEMENTS_URL, 200, jv(r#"{"items": "not-array"}"#), "所有权响应异常"),
        (ENTITLEMENTS_URL, 503, jv(r#"{}"#), "无法验证 Minecraft 所有权"),
        (ENTITLEMENTS_URL, 401, jv(r#"{}"#), "所有权验证被拒绝"),
        (PROFILE_URL, 404, jv(r#"{}"#), "尚未创建 Minecraft 档案"),
        (PROFILE_URL, 200, jv(r#"{"id": "not-a-uuid", "name": "TestPlayer"}"#), "档案响应异常"),
        (PROFILE_URL, 502, jv(r#"{}"#), "无法获取 Minecraft 档案"),
    ] {
        let h = Harness::new(Some(CLIENT_ID));
        h.transport.set(url, status, body);
        h.service.start_device().unwrap();
        let e = err_text(h.service.poll_device().unwrap_err());
        assert!(e.contains(expected), "url={url}: {e}");
        assert!(h.store.get_auth().is_none());
        assert!(!h.service.status().signed_in);
    }
    // 合法 Game Pass 权益名通过。
    for name in ["game_minecraft", "minecraft_java", "product_minecraft"] {
        let h = Harness::new(Some(CLIENT_ID));
        h.transport.set(ENTITLEMENTS_URL, 200, jv(&format!(r#"{{"items": [{{"name": "{name}"}}]}}"#)));
        assert!(has_minecraft_java_entitlement(
            h.transport.calls_to(ENTITLEMENTS_URL).is_empty().then_some(serde_json::json!([{"name": name}])).unwrap().as_array().unwrap()
        ));
        h.service.start_device().unwrap();
        assert!(h.service.poll_device().unwrap().signed_in);
    }
}

#[test]
fn refresh_rotation_and_permanent_vs_transient_failure() {
    let old = StoredAuth {
        access_token: "old-mc-token-000000000000".into(),
        refresh_token: Some(MS_REFRESH.into()),
        username: "Old".into(),
        uuid: UUID.into(),
        expires_at: 1,
        xuid: None,
    };
    let h = Harness::new(Some(CLIENT_ID));
    h.store.set_auth(old.clone()).unwrap();
    h.transport.set(MS_TOKEN_URL, 200, jv(&format!(
        r#"{{"access_token": "{MS_ACCESS}", "refresh_token": "{MS_REFRESH_ROTATED}", "expires_in": 3600}}"#
    )));
    let fresh = h.service.refresh_auth().unwrap();
    assert_eq!(fresh.refresh_token.as_deref(), Some(MS_REFRESH_ROTATED));
    assert_eq!(h.store.get_auth().unwrap().refresh_token.as_deref(), Some(MS_REFRESH_ROTATED));
    let refresh_call = h.transport.calls_to(MS_TOKEN_URL)[0].clone();
    let body = String::from_utf8(refresh_call.body.unwrap()).unwrap();
    assert!(body.contains(&format!("refresh_token={MS_REFRESH}")));
    assert!(!body.contains(MS_REFRESH_ROTATED));

    // 服务端省略新 refresh_token 时沿用旧令牌。
    let h2 = Harness::new(Some(CLIENT_ID));
    h2.store.set_auth(old.clone()).unwrap();
    assert_eq!(h2.service.refresh_auth().unwrap().refresh_token.as_deref(), Some(MS_REFRESH));

    // 永久失败清除本地，临时故障保留。
    let h3 = Harness::new(Some(CLIENT_ID));
    h3.store.set_auth(old.clone()).unwrap();
    h3.transport.set(MS_TOKEN_URL, 400, jv(r#"{"error": "invalid_grant"}"#));
    assert!(err_text(h3.service.refresh_auth().unwrap_err()).contains("刷新令牌已失效"));
    assert!(h3.store.get_auth().is_none());

    let h4 = Harness::new(Some(CLIENT_ID));
    h4.store.set_auth(old.clone()).unwrap();
    h4.transport.set(MS_TOKEN_URL, 502, jv(r#"{}"#));
    assert!(err_text(h4.service.refresh_auth().unwrap_err()).contains("暂时不可用"));
    assert_eq!(h4.store.get_auth().unwrap().refresh_token.as_deref(), Some(MS_REFRESH));

    // ensure_valid_auth：合法且未过期的缓存直接返回（零请求），过期则刷新。
    let h5 = Harness::new(Some(CLIENT_ID));
    h5.store.set_auth(StoredAuth { expires_at: h5.clock.now_millis() + 3600_000, ..old.clone() }).unwrap();
    assert!(h5.service.status().signed_in);
    assert_eq!(h5.service.ensure_valid_auth().unwrap().access_token, old.access_token);
    assert!(h5.transport.calls().is_empty());
    h5.clock.advance(3600_001);
    assert!(!h5.service.status().signed_in);
    assert_eq!(h5.service.ensure_valid_auth().unwrap().access_token, MC_ACCESS);
    assert!(h5.service.status().signed_in);

    // 结构异常（短 token / 空用户名 / 非法 UUID / 控制字符）的缓存不得视为已登录或直接放行。
    for bad in [
        StoredAuth { access_token: "short".into(), ..old.clone() },
        StoredAuth { username: String::new(), ..old.clone() },
        StoredAuth { uuid: "not-a-uuid".into(), ..old.clone() },
        StoredAuth { username: "Bad\nName".into(), ..old.clone() },
        StoredAuth { xuid: Some("abc".into()), ..old.clone() },
    ] {
        let h = Harness::new(Some(CLIENT_ID));
        h.store.set_auth(StoredAuth { expires_at: h.clock.now_millis() + 3600_000, ..bad }).unwrap();
        let status = h.service.status();
        assert!(!status.signed_in);
        assert_eq!(status.username, None);
        assert_eq!(status.uuid, None);
        assert_eq!(h.service.ensure_valid_auth().unwrap().access_token, MC_ACCESS);
    }
    // Client ID 不合格时，即使缓存结构合法且未过期，也不得视为可启动。
    let h6 = Harness::new(Some(CLIENT_ID));
    h6.store.set_auth(StoredAuth { expires_at: h6.clock.now_millis() + 3600_000, ..old.clone() }).unwrap();
    h6.store.update_settings(startrail_core::model::SettingsPatch {
        microsoft_client_id: Some("YOUR_MICROSOFT_CLIENT_ID".into()),
        ..Default::default()
    }).unwrap();
    let status = h6.service.status();
    assert!(!status.signed_in);
    assert!(!status.client_id_configured);
    assert!(err_text(h6.service.ensure_valid_auth().unwrap_err()).contains("未配置有效"));
    assert!(h6.transport.calls().is_empty());
}

#[test]
fn in_flight_refresh_cannot_write_back_after_cancel_or_logout_or_config_change() {
    for action in ["cancel", "logout", "config"] {
        let h = Harness::new(Some(CLIENT_ID));
        h.store.set_auth(StoredAuth {
            access_token: "old-mc-token-000000000000".into(),
            refresh_token: Some(MS_REFRESH.into()),
            username: "Old".into(),
            uuid: UUID.into(),
            expires_at: 1,
            xuid: None,
        }).unwrap();
        let slow = Deferred::new();
        h.transport.push(MS_TOKEN_URL, Reply::Deferred(slow.clone()));
        let t = h.service.clone();
        let pending = std::thread::spawn(move || t.refresh_auth());
        h.transport.wait_deferred(&slow);
        match action {
            "cancel" => { assert!(h.service.cancel_device()); }
            "logout" => { h.service.logout().unwrap(); }
            _ => {
                h.store.update_settings(startrail_core::model::SettingsPatch {
                    microsoft_client_id: Some(OTHER_CLIENT_ID.into()),
                    ..Default::default()
                }).unwrap();
            }
        }
        slow.resolve(200, jv(&format!(
            r#"{{"access_token": "{MS_ACCESS}", "refresh_token": "{MS_REFRESH_ROTATED}", "expires_in": 3600}}"#
        )));
        let e = err_text(pending.join().unwrap().unwrap_err());
        assert!(e.contains("已放弃过期刷新") || e.contains("已变更"), "action={action}: {e}");
        // 取消与配置变更不得清除本地登录，但绝不能回写轮换后的过期刷新结果；logout 才清除本地。
        match action {
            "logout" => assert!(h.store.get_auth().is_none(), "logout must clear local auth"),
            _ => {
                let unchanged = h.store.get_auth().expect("cancel/config must keep local auth");
                assert_eq!(unchanged.access_token, "old-mc-token-000000000000");
                assert_eq!(unchanged.refresh_token.as_deref(), Some(MS_REFRESH));
            }
        }
        assert!(h.transport.calls_to(XBL_URL).is_empty());
    }
}

#[test]
fn logout_clears_local_only_and_cancels_pending_poll() {
    let h = Harness::new(Some(CLIENT_ID));
    h.full_login();
    assert!(h.service.status().signed_in);
    let xbl_before = h.transport.calls_to(XBL_URL).len();
    h.service.start_device().unwrap();
    let slow = Deferred::new();
    h.transport.push(MS_TOKEN_URL, Reply::Deferred(slow.clone()));
    let t = h.service.clone();
    let pending = std::thread::spawn(move || t.poll_device());
    h.transport.wait_deferred(&slow);
    let status = h.service.logout().unwrap();
    slow.resolve(200, jv(&format!(
        r#"{{"access_token": "{MS_ACCESS}", "refresh_token": "{MS_REFRESH}", "expires_in": 3600}}"#
    )));
    assert!(!status.signed_in);
    assert!(h.store.get_auth().is_none());
    assert!(err_text(pending.join().unwrap().unwrap_err()).contains("登录已取消"));
    assert_eq!(h.transport.calls_to(XBL_URL).len(), xbl_before);
    assert!(h.transport.calls_to(REVOKE_URL).is_empty());
}

#[test]
fn secret_redaction_and_allowed_hosts() {
    let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ0ZXN0In0.signature123456";
    let text = format!(
        "token={MS_ACCESS} | Bearer {MS_ACCESS} | XBL3.0 x={UHS};{XSTS_TOKEN} | {jwt}"
    );
    let out = redact_auth_secrets(&text, &[]);
    for secret in [MS_ACCESS, XSTS_TOKEN, jwt] {
        assert!(!out.contains(secret), "leaked {secret} in {out}");
    }
    assert_eq!(allowed_hosts_set().len(), 4);
    assert_eq!(auth_http_policy().allowed_hosts.as_ref().unwrap()[0], "login.microsoftonline.com");
}

#[test]
fn auth_provider_trait_cancel_device_invalidates_pending_poll() {
    let h = Harness::new(Some(CLIENT_ID));
    let provider: Arc<dyn AuthProvider> = Arc::new(h.service.clone());
    provider.start_device().unwrap();
    let slow = Deferred::new();
    h.transport.push(MS_TOKEN_URL, Reply::Deferred(slow.clone()));
    let service = h.service.clone();
    let poll = std::thread::spawn(move || service.poll_device());
    h.transport.wait_deferred(&slow);
    assert!(provider.cancel_device());
    slow.resolve(200, jv(&format!(
        r#"{{"access_token": "{MS_ACCESS}", "refresh_token": "{MS_REFRESH}", "expires_in": 3600}}"#
    )));
    assert!(err_text(poll.join().unwrap().unwrap_err()).contains("登录已取消"));
    assert!(h.store.get_auth().is_none());
}
