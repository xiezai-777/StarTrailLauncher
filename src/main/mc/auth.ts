import axios from 'axios';
import { z } from 'zod';
import type { DeviceCodeSession } from '../../shared/types';
import { describeHttpError } from '../http';
import type { Store, StoredAuth } from '../config';

const MS_TENANT = 'https://login.microsoftonline.com/consumers/oauth2/v2.0';
const MS_DEVICE_CODE_URL = `${MS_TENANT}/devicecode`;
const MS_TOKEN_URL = `${MS_TENANT}/token`;
const MS_REVOKE_URL = `${MS_TENANT}/revoke`;
const XBL_AUTH_URL = 'https://user.auth.xboxlive.com/user/authenticate';
const XSTS_AUTH_URL = 'https://xsts.auth.xboxlive.com/xsts/authorize';
const MC_LOGIN_URL = 'https://api.minecraftservices.com/authentication/login_with_xbox';
const MC_ENTITLEMENTS_URL = 'https://api.minecraftservices.com/entitlements/mcstore';
const MC_PROFILE_URL = 'https://api.minecraftservices.com/minecraft/profile';
const MS_SCOPE = 'XboxLive.signin offline_access';
const DEVICE_CODE_GRANT = 'urn:ietf:params:oauth:grant-type:device_code';

const HTTP_TIMEOUT = 15_000;
const MAX_RESPONSE_BYTES = 2 * 1024 * 1024;
const MIN_POLL_INTERVAL = 3;
const MAX_POLL_INTERVAL = 30;
const SLOW_DOWN_INCREMENT = 5;
const MAX_DEVICE_EXPIRES_IN = 900;
const EXPIRED_MESSAGE = '设备码已过期，请重新发起登录';
const MC_ENTITLEMENT_NAMES = new Set(['product_minecraft', 'game_minecraft', 'minecraft_java']);
const SECRET_QUERY_KEY_RE = /(?:pass(?:word|wd)?|secret|token|client_secret)/i;

/**
 * Shared canonical validator for official Microsoft device-code verification URLs.
 * Mirrors the external browser-opening contract: only https, default port, no userinfo,
 * no fragment, no credential-like query keys, and exact allowlisted host/path pairs.
 */
export function canonicalMsVerificationUrl(raw: string): string | null {
  if (typeof raw !== 'string') return null;
  let u: URL;
  try {
    u = new URL(raw);
  } catch {
    return null;
  }
  if (u.protocol !== 'https:' || u.username || u.password || u.port || u.hash) return null;
  for (const key of u.searchParams.keys()) {
    if (SECRET_QUERY_KEY_RE.test(key)) return null;
  }
  const path = u.pathname.replace(/\/+$/, '');
  if (u.hostname === 'microsoft.com' && (path === '/link' || path === '/devicelogin')) {
    return `${u.origin}${path}${u.search}`;
  }
  if (u.hostname === 'login.microsoftonline.com' && path === '') {
    return `${u.origin}/${u.search}`;
  }
  return null;
}

const DeviceCodeResponseSchema = z.object({
  device_code: z.string().min(8).max(4096),
  user_code: z.string().regex(/^[A-Za-z0-9 -]{4,64}$/),
  verification_uri: z.string().url().max(2048),
  expires_in: z.number().finite().positive().max(3600),
  interval: z.number().finite().positive().max(120),
  message: z.string().max(2048).optional(),
}).passthrough();

const OAuthErrorSchema = z.object({
  error: z.string().max(128).optional(),
  error_description: z.string().max(2048).optional(),
}).passthrough();

const SuccessTokenSchema = z.object({
  access_token: z.string().min(8).max(8192),
  refresh_token: z.string().min(8).max(8192).optional(),
  expires_in: z.number().finite().positive().max(86400).optional(),
  token_type: z.string().max(64).optional(),
}).passthrough();

const XblResponseSchema = z.object({
  Token: z.string().min(16).max(8192),
  DisplayClaims: z.object({
    xui: z.array(z.object({
      uhs: z.string().min(1).max(256),
      xid: z.string().max(64).optional(),
    })).min(1),
  }),
}).passthrough();

const XstsResponseSchema = z.object({
  Token: z.string().min(16).max(8192),
  DisplayClaims: z.object({
    xui: z.array(z.object({
      uhs: z.string().min(1).max(256),
      xid: z.string().max(64).optional(),
    })).min(1),
  }),
}).passthrough();

const XboxErrorSchema = z.object({
  XErr: z.union([z.number(), z.string()]).optional(),
}).passthrough();

const McTokenSchema = z.object({
  access_token: z.string().min(16).max(8192),
  expires_in: z.number().finite().positive().max(86400).optional(),
}).passthrough();

const McEntitlementsSchema = z.object({
  items: z.array(z.object({ name: z.string().max(256) }).passthrough()),
}).passthrough();

const McProfileSchema = z.object({
  id: z.string().regex(
    /^[a-fA-F0-9]{32}$|^[a-fA-F0-9]{8}-[a-fA-F0-9]{4}-[a-fA-F0-9]{4}-[a-fA-F0-9]{4}-[a-fA-F0-9]{12}$/,
  ),
  name: z.string().min(1).max(64),
}).passthrough();

const XBOX_ERROR_MESSAGES: Record<number, string> = {
  2148916233: '该微软账号尚未创建 Xbox 档案，请先在 Xbox 完成账号设置并确认拥有 Minecraft Java 版。',
  2148916235: 'Xbox 服务在当前地区不可用，请检查账号所在地区与 XSTS 策略。',
  2148916236: 'Xbox 授权在当前地区受限，请检查账号所在地区与 XSTS 策略。',
  2148916238: '该账号受家长控制或未成年限制，需由监护人授权后才能登录。',
  2148916227: 'Xbox 授权失败，请确认账号状态后重试。',
  2148916237: 'Xbox 授权失败，请稍后重试。',
};

const SAFE_ERROR_CODE_RE = /^[A-Z0-9_]{3,32}$/;
const SECRET_KV_RE = /((?:--)?["']?(?:access_token|refresh_token|device_code|id_token|accessToken|refreshToken|deviceCode|RpsTicket|identityToken)["']?\s*(?:[:=]\s*|\s+))(["']?)([^\s"',;&]+)\2/gi;
const BEARER_RE = /(\bBearer\s+)([A-Za-z0-9._~+/=-]{6,})/gi;
const XBL3_RE = /XBL3\.0\s+x=[^\s;]+;\S+/gi;
const JWT_RE = /\beyJ[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}\b/g;

/** Remove known secrets and common token shapes before any error or display text leaves this module. */
export function redactAuthSecrets(text: string, secrets: Iterable<string> = []): string {
  let out = typeof text === 'string' ? text : String(text);
  const values = [...secrets]
    .filter((s): s is string => typeof s === 'string' && s.length >= 6)
    .sort((a, b) => b.length - a.length);
  for (const secret of values) {
    out = out.split(secret).join('<REDACTED>');
    try {
      out = out.split(encodeURIComponent(secret)).join('<REDACTED>');
    } catch {
      // Ignore lone surrogate pairs in untrusted text.
    }
  }
  out = out.replace(SECRET_KV_RE, (_m, prefix: string, quote: string) => `${prefix}${quote}<REDACTED>${quote}`);
  out = out.replace(BEARER_RE, (_m, prefix: string) => `${prefix}<REDACTED>`);
  out = out.replace(XBL3_RE, '<REDACTED>');
  out = out.replace(JWT_RE, '<REDACTED>');
  return out;
}

export class AuthError extends Error {
  readonly status?: number;
  readonly code?: string;
  constructor(message: string, status?: number, code?: string) {
    super(message);
    this.name = 'AuthError';
    this.status = status;
    this.code = code;
  }
}

function assertClientId(store: Store): string {
  const clientId = store.getMicrosoftClientId();
  if (!clientId || !/^[A-Za-z0-9._-]{8,128}$/.test(clientId)) {
    throw new AuthError(
      '未配置有效的 Microsoft Client ID。请先在 Azure Portal 注册自己的「移动和桌面应用程序」，填入设置并遵守微软许可条款；未配置时不发起任何认证请求。',
    );
  }
  return clientId;
}

function safeHttpError(err: unknown, context: string, secrets: Iterable<string> = []): AuthError {
  const described = describeHttpError(err, context);
  // Preserve only whitelisted structural transport codes/status from the HTTP layer,
  // never arbitrary untrusted server fields.
  const status = typeof described.status === 'number' && Number.isInteger(described.status)
    && described.status >= 100 && described.status <= 599 ? described.status : undefined;
  const code = typeof described.code === 'string' && SAFE_ERROR_CODE_RE.test(described.code)
    ? described.code : undefined;
  return new AuthError(redactAuthSecrets(described.message, secrets), status, code);
}

function requestConfig(headers: Record<string, string>) {
  return {
    headers,
    timeout: HTTP_TIMEOUT,
    maxRedirects: 0,
    maxContentLength: MAX_RESPONSE_BYTES,
    maxBodyLength: MAX_RESPONSE_BYTES,
    // Never let axios turn an OAuth 4xx into an opaque exception: status and response body are handled explicitly.
    validateStatus: () => true,
  };
}

async function postForm(
  url: string,
  form: URLSearchParams,
  secrets: Iterable<string> = [],
): Promise<{ status: number; data: unknown }> {
  try {
    const res = await axios.post(url, form.toString(), requestConfig({
      'Content-Type': 'application/x-www-form-urlencoded',
      Accept: 'application/json',
    }));
    return { status: res.status, data: res.data };
  } catch (err) {
    throw safeHttpError(err, '微软认证', secrets);
  }
}

async function postJson(
  url: string,
  body: unknown,
  secrets: Iterable<string> = [],
): Promise<{ status: number; data: unknown }> {
  try {
    const res = await axios.post(url, body, requestConfig({
      'Content-Type': 'application/json',
      Accept: 'application/json',
    }));
    return { status: res.status, data: res.data };
  } catch (err) {
    throw safeHttpError(err, 'Xbox / Minecraft 验证', secrets);
  }
}

async function getWithBearer(
  url: string,
  accessToken: string,
  secrets: Iterable<string> = [],
): Promise<{ status: number; data: unknown }> {
  try {
    const res = await axios.get(url, requestConfig({
      Authorization: `Bearer ${accessToken}`,
      Accept: 'application/json',
    }));
    return { status: res.status, data: res.data };
  } catch (err) {
    throw safeHttpError(err, 'Minecraft 所有权验证', secrets);
  }
}

function parseOAuthCode(data: unknown): string | undefined {
  const parsed = OAuthErrorSchema.safeParse(data);
  const code = parsed.success ? parsed.data.error : undefined;
  return typeof code === 'string' && /^[A-Za-z0-9_.-]{1,64}$/.test(code) ? code : undefined;
}

function throwOAuthError(status: number, data: unknown, context: string): never {
  if (status >= 300 && status < 400) {
    throw new AuthError(`${context}返回意外重定向，已停止处理以保护凭据`, status);
  }
  const code = parseOAuthCode(data);
  if (status === 400 || status === 401) {
    if (code === 'invalid_client') {
      throw new AuthError('Microsoft Client ID 无效或应用类型不正确，请在 Azure Portal 使用「移动和桌面应用程序」', status, code);
    }
    if (code === 'invalid_grant') {
      throw new AuthError('授权已失效或已被撤销，请重新登录', status, code);
    }
    if (code === 'unauthorized_client') {
      throw new AuthError('Azure 应用未启用设备码授权流程，请检查应用配置', status, code);
    }
    throw new AuthError(`${context}失败（HTTP ${status}${code ? `，${code}` : ''}），请检查配置或重新登录`, status, code);
  }
  throw new AuthError(`${context}暂时不可用（HTTP ${status}），请稍后重试`, status, code);
}

function throwXboxError(status: number, data: unknown, context: string): never {
  if (status >= 300 && status < 400) {
    throw new AuthError('Xbox / Minecraft 服务返回意外重定向，已停止处理以保护凭据', status);
  }
  if (status === 401 || status === 403) {
    const parsed = XboxErrorSchema.safeParse(data);
    const raw = parsed.success ? parsed.data.XErr : undefined;
    const code = typeof raw === 'number' && Number.isInteger(raw)
      ? String(raw)
      : typeof raw === 'string' && /^\d{1,12}$/.test(raw) ? raw : undefined;
    const mapped = code ? XBOX_ERROR_MESSAGES[Number(code)] : undefined;
    throw new AuthError(
      mapped ?? `Xbox / XSTS 授权被拒绝（HTTP ${status}${code ? `，错误码 ${code}` : ''}），请确认微软账号已绑定 Xbox 且所在地区支持 XSTS 策略`,
      status,
      code,
    );
  }
  throw new AuthError(`${context}暂时不可用（HTTP ${status}），请稍后重试`, status);
}

function normalizeUuid(raw: string): string {
  if (raw.length === 32) {
    return `${raw.slice(0, 8)}-${raw.slice(8, 12)}-${raw.slice(12, 16)}-${raw.slice(16, 20)}-${raw.slice(20)}`.toLowerCase();
  }
  return raw.toLowerCase();
}

function clamp(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, value));
}

async function exchangeXboxForMinecraft(
  msAccessToken: string,
  refreshToken?: string,
  extraSecrets: Iterable<string> = [],
  assertAllowed?: () => void,
): Promise<StoredAuth> {
  const secrets = new Set<string>([...extraSecrets, msAccessToken, refreshToken].filter(
    (s): s is string => typeof s === 'string' && s.length >= 6,
  ));

  assertAllowed?.();
  const xblRes = await postJson(XBL_AUTH_URL, {
    Properties: { AuthMethod: 'RPS', SiteName: 'user.auth.xboxlive.com', RpsTicket: `d=${msAccessToken}` },
    RelyingParty: 'http://auth.xboxlive.com',
    TokenType: 'JWT',
  }, secrets);
  assertAllowed?.();
  if (xblRes.status !== 200) throwXboxError(xblRes.status, xblRes.data, 'Xbox Live 认证');
  const xbl = XblResponseSchema.safeParse(xblRes.data);
  if (!xbl.success) throw new AuthError('Xbox Live 认证响应异常');
  const uhs = xbl.data.DisplayClaims.xui[0].uhs;
  secrets.add(xbl.data.Token);

  assertAllowed?.();
  const xstsRes = await postJson(XSTS_AUTH_URL, {
    Properties: { Sandbox: 'RETAIL', UserTokens: [xbl.data.Token] },
    RelyingParty: 'rp://api.minecraftservices.com/',
    TokenType: 'JWT',
  }, secrets);
  assertAllowed?.();
  if (xstsRes.status !== 200) throwXboxError(xstsRes.status, xstsRes.data, 'XSTS 授权');
  const xsts = XstsResponseSchema.safeParse(xstsRes.data);
  if (!xsts.success) throw new AuthError('XSTS 授权响应异常');
  if (xsts.data.DisplayClaims.xui[0].uhs !== uhs) {
    throw new AuthError('Xbox 用户标识校验失败：Xbox Live 与 XSTS 用户不一致');
  }
  const xblXid = xbl.data.DisplayClaims.xui[0].xid;
  const xstsXid = xsts.data.DisplayClaims.xui[0].xid;
  if (xblXid && xstsXid && xblXid !== xstsXid) {
    throw new AuthError('Xbox 用户标识校验失败：Xbox Live 与 XSTS 账号不一致');
  }
  secrets.add(xsts.data.Token);

  assertAllowed?.();
  const mcRes = await postJson(MC_LOGIN_URL, {
    identityToken: `XBL3.0 x=${uhs};${xsts.data.Token}`,
  }, secrets);
  assertAllowed?.();
  if (mcRes.status >= 300 && mcRes.status < 400) {
    throw new AuthError('Minecraft 服务返回意外重定向，已停止处理以保护凭据', mcRes.status);
  }
  if (mcRes.status !== 200) {
    throw new AuthError(`Minecraft 服务令牌获取失败（HTTP ${mcRes.status}），请稍后重试`, mcRes.status);
  }
  const mc = McTokenSchema.safeParse(mcRes.data);
  if (!mc.success) throw new AuthError('Minecraft 服务令牌响应异常');
  secrets.add(mc.data.access_token);

  // Verify Java Edition / Game Pass entitlement from Mojang before claiming the user is signed in.
  assertAllowed?.();
  const entRes = await getWithBearer(MC_ENTITLEMENTS_URL, mc.data.access_token, secrets);
  if (entRes.status !== 200) {
    if (entRes.status === 401 || entRes.status === 403) {
      throw new AuthError(`Minecraft 所有权验证被拒绝（HTTP ${entRes.status}），请重新登录`, entRes.status);
    }
    throw new AuthError(
      `无法验证 Minecraft 所有权（HTTP ${entRes.status}，服务暂时不可用），请稍后重试，登录未完成`,
      entRes.status,
    );
  }
  const ent = McEntitlementsSchema.safeParse(entRes.data);
  if (!ent.success) throw new AuthError('Minecraft 所有权响应异常，无法确认游戏权限，登录未完成');
  if (!ent.data.items.some((item) => MC_ENTITLEMENT_NAMES.has(item.name))) {
    throw new AuthError('该微软账号未验证到 Minecraft Java 版所有权（含 Game Pass 需绑定微软账号并激活）。请通过官方渠道购买或激活，登录未完成。');
  }

  assertAllowed?.();
  const profileRes = await getWithBearer(MC_PROFILE_URL, mc.data.access_token, secrets);
  assertAllowed?.();
  if (profileRes.status !== 200) {
    if (profileRes.status === 404) {
      throw new AuthError('已验证 Minecraft 授权，但该账号尚未创建 Minecraft 档案/角色名，请前往 minecraft.net 完成档案设置后重试。', 404);
    }
    if (profileRes.status === 401 || profileRes.status === 403) {
      throw new AuthError(`Minecraft 档案验证被拒绝（HTTP ${profileRes.status}），请重新登录`, profileRes.status);
    }
    throw new AuthError(
      `无法获取 Minecraft 档案（HTTP ${profileRes.status}，服务暂时不可用），请稍后重试，登录未完成`,
      profileRes.status,
    );
  }
  const profile = McProfileSchema.safeParse(profileRes.data);
  if (!profile.success) throw new AuthError('Minecraft 档案响应异常，登录未完成');

  const xid = xsts.data.DisplayClaims.xui[0].xid;
  const xuid = xid && /^\d{1,32}$/.test(xid) ? xid : undefined;
  const expiresIn = clamp(mc.data.expires_in ?? 3600, 60, 86400);
  return {
    accessToken: mc.data.access_token,
    refreshToken,
    username: profile.data.name,
    uuid: normalizeUuid(profile.data.id),
    xuid,
    expiresAt: new Date(Date.now() + expiresIn * 1000).toISOString(),
  };
}

interface PendingDeviceSession {
  clientId: string;
  deviceCode: string;
  interval: number;
  expiresAt: number;
  polling: boolean;
  reason?: 'cancelled' | 'replaced';
}

interface StoreAuthState {
  /** Monotonic generation per Store; bumped before every attempt/cancellation. */
  generation: number;
  sessions: Map<string, PendingDeviceSession>;
  listeners: Set<(reason: 'cancelled' | 'replaced') => void>;
}

// Key listeners and generations by Store identity so unrelated stores/clientIds never interfere.
const storeStates = new WeakMap<Store, StoreAuthState>();

function stateFor(store: Store): StoreAuthState {
  let state = storeStates.get(store);
  if (!state) {
    state = { generation: 0, sessions: new Map(), listeners: new Set() };
    storeStates.set(store, state);
  }
  return state;
}

function nextGeneration(store: Store): StoreAuthState {
  const state = stateFor(store);
  state.generation += 1;
  return state;
}

function isCurrentSession(state: StoreAuthState, session: PendingDeviceSession): boolean {
  return state.sessions.get(session.clientId) === session;
}

function isCurrentAttempt(store: Store, generation: number, clientId: string): boolean {
  return stateFor(store).generation === generation && store.getMicrosoftClientId() === clientId;
}

/** Clear every pending session for this store and immediately wake its polls. */
function invalidateSession(store: Store, reason: 'cancelled' | 'replaced' = 'cancelled'): boolean {
  const state = nextGeneration(store);
  let had = false;
  for (const session of state.sessions.values()) {
    session.reason = reason;
    had = true;
  }
  state.sessions.clear();
  for (const listener of [...state.listeners]) listener(reason);
  return had;
}

function waitForNextPoll(
  store: Store,
  session: PendingDeviceSession,
  ms: number,
  signal?: AbortSignal,
): Promise<void> {
  const state = stateFor(store);
  return new Promise((resolve, reject) => {
    if (ms <= 0) return resolve();
    if (signal?.aborted) return reject(new AuthError('登录已取消'));
    let timer: ReturnType<typeof setTimeout>;
    const cleanup = () => {
      clearTimeout(timer);
      signal?.removeEventListener('abort', onAbort);
      state.listeners.delete(onInvalidated);
    };
    const onAbort = () => {
      cleanup();
      reject(new AuthError('登录已取消'));
    };
    const onInvalidated = (reason: 'cancelled' | 'replaced') => {
      if (isCurrentSession(state, session)) return;
      cleanup();
      reject(new AuthError(reason === 'replaced' ? '设备码会话已变更，已停止旧会话验证' : '登录已取消'));
    };
    timer = setTimeout(() => {
      cleanup();
      resolve();
    }, ms);
    signal?.addEventListener('abort', onAbort, { once: true });
    state.listeners.add(onInvalidated);
  });
}

function validateVerificationUri(raw: string): string {
  const canonical = canonicalMsVerificationUrl(raw);
  if (canonical) return canonical;
  let parseable = false;
  try {
    new URL(raw);
    parseable = true;
  } catch {
    // Malformed verification URI.
  }
  throw new AuthError(parseable ? '微软设备码验证地址不受信任，已拒绝展示' : '微软设备码验证地址无效');
}

/** Store the device code returned by the UI flow before polling. */
export function registerDeviceCode(store: Store, deviceCode: string, expiresIn: number, interval: number): void {
  const clientId = assertClientId(store);
  if (typeof deviceCode !== 'string' || deviceCode.length < 8 || deviceCode.length > 4096 || /[\r\n\0]/.test(deviceCode)) {
    throw new AuthError('设备码响应异常');
  }
  if (!Number.isFinite(expiresIn) || expiresIn <= 0 || !Number.isFinite(interval) || interval <= 0) {
    throw new AuthError('设备码有效期或轮询间隔异常');
  }
  invalidateSession(store, 'replaced');
  const state = stateFor(store);
  state.sessions.set(clientId, {
    clientId,
    deviceCode,
    interval: clamp(Math.floor(interval), MIN_POLL_INTERVAL, 30),
    expiresAt: Date.now() + clamp(expiresIn, 1, MAX_DEVICE_EXPIRES_IN) * 1000,
    polling: false,
  });
}

/** Cancel the active device-code login (also invalidates any in-flight poll immediately). */
export function cancelDeviceCode(store: Store): boolean {
  // Must not require a valid Client ID: cancellation/logout works even after config changes.
  return invalidateSession(store, 'cancelled');
}

export async function startDeviceCode(store: Store): Promise<DeviceCodeSession> {
  const clientId = assertClientId(store);
  // Bump generation before the HTTP await so any older in-flight response is discarded.
  invalidateSession(store, 'replaced');
  const generation = stateFor(store).generation;
  const startedAt = Date.now();
  let res: { status: number; data: unknown };
  try {
    res = await postForm(MS_DEVICE_CODE_URL, new URLSearchParams({
      client_id: clientId,
      scope: MS_SCOPE,
    }), [clientId]);
  } catch (err) {
    if (!isCurrentAttempt(store, generation, clientId)) {
      throw new AuthError('设备码登录已变更，已放弃过期响应');
    }
    throw err;
  }
  if (!isCurrentAttempt(store, generation, clientId)) {
    throw new AuthError('设备码登录已变更，已放弃过期响应');
  }
  if (res.status !== 200) throwOAuthError(res.status, res.data, '获取设备码');
  const data = DeviceCodeResponseSchema.safeParse(res.data);
  if (!data.success) throw new AuthError('微软设备码响应异常，请稍后重试');
  const verificationUri = validateVerificationUri(data.data.verification_uri);
  const elapsedSec = Math.floor((Date.now() - startedAt) / 1000);
  const expiresIn = Math.max(1, Math.min(MAX_DEVICE_EXPIRES_IN, data.data.expires_in - elapsedSec));
  const interval = clamp(Math.floor(data.data.interval), MIN_POLL_INTERVAL, 30);
  registerDeviceCode(store, data.data.device_code, expiresIn, interval);
  return {
    userCode: data.data.user_code,
    verificationUri,
    expiresIn,
    interval,
    message: '请在浏览器中打开验证地址并输入设备码，随后点击「我已完成授权，验证并登录」。',
  };
}

/**
 * Poll the device-code session until completion. An optional `commit` callback
 * runs synchronously at the final `assertActive()` boundary, immediately before
 * the session is invalidated: callers (IPC) can persist the verified auth there
 * without any async gap where logout or a Client ID change could interleave and
 * cause a stale poll to write back credentials.
 */
export async function pollDeviceCode(
  store: Store,
  signal?: AbortSignal,
  commit?: (auth: StoredAuth) => void,
): Promise<StoredAuth> {
  const clientId = assertClientId(store);
  const state = stateFor(store);
  const session = state.sessions.get(clientId);
  if (!session) throw new AuthError('没有进行中的设备码登录，请先获取设备码');
  if (signal?.aborted) throw new AuthError('登录已取消');
  if (Date.now() >= session.expiresAt) {
    invalidateSession(store, 'replaced');
    throw new AuthError(EXPIRED_MESSAGE);
  }
  if (session.polling) throw new AuthError('该设备码正在验证中，请勿重复提交');
  session.polling = true;

  let interval = clamp(session.interval, MIN_POLL_INTERVAL, MAX_POLL_INTERVAL);
  const deadline = session.expiresAt;
  const secrets = [session.deviceCode];
  const assertActive = (): void => {
    if (signal?.aborted) throw new AuthError('登录已取消');
    if (store.getMicrosoftClientId() !== clientId) throw new AuthError('设备码会话已变更，已停止旧会话验证');
    if (!isCurrentSession(state, session)) {
      throw new AuthError(session.reason === 'cancelled' ? '登录已取消' : '设备码会话已变更，已停止旧会话验证');
    }
  };

  try {
    while (Date.now() < deadline) {
      assertActive();
      await waitForNextPoll(store, session, Math.min(interval * 1000, deadline - Date.now()), signal);
      assertActive();
      if (Date.now() >= deadline) {
        invalidateSession(store, 'replaced');
        throw new AuthError(EXPIRED_MESSAGE);
      }

      let res: { status: number; data: unknown };
      try {
        res = await postForm(MS_TOKEN_URL, new URLSearchParams({
          grant_type: DEVICE_CODE_GRANT,
          device_code: session.deviceCode,
          client_id: clientId,
        }), secrets);
      } catch (err) {
        assertActive();
        throw err;
      }
      assertActive();

      if (res.status === 200) {
        const token = SuccessTokenSchema.safeParse(res.data);
        if (!token.success) {
          invalidateSession(store, 'replaced');
          throw new AuthError('微软令牌响应异常，请重新登录');
        }
        const accessToken = token.data.access_token;
        let exchanged: StoredAuth;
        try {
          exchanged = await exchangeXboxForMinecraft(
            accessToken, token.data.refresh_token, [...secrets, accessToken], assertActive,
          );
        } catch (err) {
          if (isCurrentSession(state, session)) invalidateSession(store, 'replaced');
          throw err;
        }
        assertActive();
        try {
          // Persist while the session is still active: no async gap between the
          // final check and the writeback allows a stale poll to overwrite auth.
          commit?.(exchanged);
        } finally {
          invalidateSession(store, 'replaced');
        }
        return exchanged;
      }

      const code = parseOAuthCode(res.data);
      if (res.status === 400) {
        if (code === 'authorization_pending') continue;
        if (code === 'slow_down') {
          interval = Math.min(MAX_POLL_INTERVAL, interval + SLOW_DOWN_INCREMENT);
          continue;
        }
        invalidateSession(store, 'replaced');
        if (code === 'expired_token') throw new AuthError(EXPIRED_MESSAGE, 400, code);
        if (code === 'access_denied') throw new AuthError('用户已拒绝授权', 400, code);
        if (code === 'invalid_grant') throw new AuthError('设备码已失效或已使用，请重新获取设备码', 400, code);
        if (code === 'invalid_client') {
          throw new AuthError('Microsoft Client ID 无效或应用类型不正确，请检查 Azure 应用配置', 400, code);
        }
        throw new AuthError(`微软设备码验证失败（HTTP 400${code ? `，${code}` : ''}），请重新发起登录`, 400, code);
      }
      if (res.status >= 300 && res.status < 400) {
        invalidateSession(store, 'replaced');
        throw new AuthError('设备码认证返回意外重定向，已停止处理以保护凭据', res.status);
      }
      // Transient server failure: keep the session so the user can retry polling.
      throw new AuthError(`微软认证服务暂时不可用（HTTP ${res.status}），请稍后重试`, res.status, code);
    }
    invalidateSession(store, 'replaced');
    throw new AuthError(EXPIRED_MESSAGE);
  } finally {
    if (isCurrentSession(state, session)) session.polling = false;
  }
}

/** Refresh Minecraft token using the stored Microsoft refresh token (legal OAuth refresh). */
export async function refreshAuth(store: Store): Promise<StoredAuth> {
  const clientId = assertClientId(store);
  const generation = stateFor(store).generation;
  const current = store.getAuth();
  if (!current?.refreshToken || typeof current.refreshToken !== 'string') {
    throw new AuthError('无可用刷新令牌，请重新登录');
  }
  const secrets = [current.refreshToken, current.accessToken].filter(
    (s): s is string => typeof s === 'string' && s.length >= 6,
  );
  const assertActive = (): void => {
    if (!isCurrentAttempt(store, generation, clientId)) {
      throw new AuthError('登录状态已变更，已放弃过期刷新');
    }
  };
  let res: { status: number; data: unknown };
  try {
    res = await postForm(MS_TOKEN_URL, new URLSearchParams({
      grant_type: 'refresh_token',
      refresh_token: current.refreshToken,
      client_id: clientId,
      scope: MS_SCOPE,
    }), secrets);
  } catch (err) {
    assertActive();
    throw err;
  }
  assertActive();
  if (res.status !== 200) {
    const code = parseOAuthCode(res.data);
    if (res.status === 400 && (code === 'invalid_grant' || code === 'interaction_required' || code === 'consent_required')) {
      store.clearAuth();
      throw new AuthError('刷新令牌已失效或被撤销，请重新登录', res.status, code);
    }
    throwOAuthError(res.status, res.data, '刷新登录');
  }
  const token = SuccessTokenSchema.safeParse(res.data);
  if (!token.success) throw new AuthError('微软刷新令牌响应异常，请重新登录');
  // Honor refresh token rotation; fall back to the existing token only when the server omits a new one.
  const nextRefreshToken = token.data.refresh_token ?? current.refreshToken;
  const fresh = await exchangeXboxForMinecraft(token.data.access_token, nextRefreshToken, [
    ...secrets, token.data.access_token, nextRefreshToken,
  ], assertActive);
  assertActive();
  store.setAuth(fresh);
  return fresh;
}

/** Best-effort remote revocation plus local cleanup; local logout always succeeds. */
export async function revokeAuth(store: Store): Promise<boolean> {
  invalidateSession(store, 'cancelled');
  const current = store.getAuth();
  store.clearAuth();
  let clientId: string;
  try {
    clientId = assertClientId(store);
  } catch {
    return false;
  }
  if (!current?.refreshToken || typeof current.refreshToken !== 'string') return false;
  try {
    const res = await postForm(MS_REVOKE_URL, new URLSearchParams({
      client_id: clientId,
      token: current.refreshToken,
      token_type_hint: 'refresh_token',
    }), [current.refreshToken]);
    return res.status >= 200 && res.status < 300;
  } catch {
    return false;
  }
}
