import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import axios from 'axios';
import { spawn, type ChildProcess } from 'node:child_process';
import { EventEmitter } from 'node:events';
import fs from 'node:fs';
import path from 'node:path';
import type { Store, StoredAuth } from '../src/main/config';
import {
  AuthError, canonicalMsVerificationUrl, cancelDeviceCode, pollDeviceCode, redactAuthSecrets,
  refreshAuth, registerDeviceCode, revokeAuth, startDeviceCode,
} from '../src/main/mc/auth';
import { Launcher, redactLaunchText, validateLaunchAuth } from '../src/main/launcher';
import { initRoots, type DataRoots } from '../src/main/paths';
import { writeVersionJson, type VersionJson } from '../src/main/mc/version';
import type { Instance } from '../src/shared/types';

vi.mock('axios', async () => {
  const actual = await vi.importActual<typeof import('axios')>('axios');
  const post = vi.fn();
  const get = vi.fn();
  return {
    ...actual,
    post,
    get,
    default: {
      ...actual.default,
      post,
      get,
      isAxiosError: actual.default.isAxiosError,
      AxiosError: actual.default.AxiosError,
    },
  };
});

vi.mock('node:child_process', async () => {
  const actual = await vi.importActual<typeof import('node:child_process')>('node:child_process');
  return { ...actual, spawn: vi.fn() };
});

const mockPost = vi.mocked(axios.post);
const mockGet = vi.mocked(axios.get);
const mockSpawn = vi.mocked(spawn);

// All identifiers/tokens below are synthetic test fixtures, never real credentials or client IDs.
const FAKE_CLIENT_ID = '00000000-0000-4000-8000-000000000000';
const OTHER_CLIENT_ID = '11111111-1111-4111-8111-111111111111';
const DEVICE_CODE = 'fake-device-code-0123456789';
const DEVICE_CODE_B = 'fake-device-code-B-0123456789';
const MS_ACCESS = 'fake-ms-access-0123456789abcdef';
const MS_REFRESH = 'fake-ms-refresh-0123456789abcdef';
const MS_REFRESH_ROTATED = 'fake-ms-refresh-rotated-0123456789';
const XBL_TOKEN = 'fake-xbl-token-0123456789abcdef';
const XSTS_TOKEN = 'fake-xsts-token-0123456789abcdef';
const MC_ACCESS = 'fake-mc-access-0123456789abcdef';
const UHS = 'fake-uhs-user-1';
const XUID = '2533274800000001';
const UUID = '12345678-1234-4321-8234-123456789abc';

const MS_TENANT = 'https://login.microsoftonline.com/consumers/oauth2/v2.0';
const DEVICODE_URL = `${MS_TENANT}/devicecode`;
const TOKEN_URL = `${MS_TENANT}/token`;
const REVOKE_URL = `${MS_TENANT}/revoke`;
const XBL_URL = 'https://user.auth.xboxlive.com/user/authenticate';
const XSTS_URL = 'https://xsts.auth.xboxlive.com/xsts/authorize';
const MC_LOGIN_URL = 'https://api.minecraftservices.com/authentication/login_with_xbox';
const ENTITLEMENTS_URL = 'https://api.minecraftservices.com/entitlements/mcstore';
const PROFILE_URL = 'https://api.minecraftservices.com/minecraft/profile';

interface Reply {
  status: number;
  data?: unknown;
  error?: unknown;
}
type ReplyFn = (body: any, config: any) => Reply | Promise<Reply>;
type Replies = Record<string, Reply | ReplyFn>;

interface HttpCall {
  url: string;
  body?: any;
  config?: any;
}

function defaultReplies(): Replies {
  return {
    [DEVICODE_URL]: {
      status: 200,
      data: {
        device_code: DEVICE_CODE,
        user_code: 'ABCD-EFGH',
        verification_uri: 'https://microsoft.com/devicelogin',
        expires_in: 900,
        interval: 5,
        message: 'ignored remote message',
      },
    },
    [TOKEN_URL]: {
      status: 200,
      data: { access_token: MS_ACCESS, refresh_token: MS_REFRESH, expires_in: 3600 },
    },
    [XBL_URL]: {
      status: 200,
      data: { Token: XBL_TOKEN, DisplayClaims: { xui: [{ uhs: UHS, xid: XUID }] } },
    },
    [XSTS_URL]: {
      status: 200,
      data: { Token: XSTS_TOKEN, DisplayClaims: { xui: [{ uhs: UHS, xid: XUID }] } },
    },
    [MC_LOGIN_URL]: { status: 200, data: { access_token: MC_ACCESS, expires_in: 7200 } },
    [ENTITLEMENTS_URL]: { status: 200, data: { items: [{ name: 'product_minecraft' }] } },
    [PROFILE_URL]: { status: 200, data: { id: UUID, name: 'TestPlayer' } },
    [REVOKE_URL]: { status: 200, data: {} },
  };
}

let replies: Replies;
let postCalls: HttpCall[];
let getCalls: HttpCall[];

function installHttpMock(overrides: Replies = {}): void {
  replies = { ...defaultReplies(), ...overrides };
  postCalls = [];
  getCalls = [];
  mockPost.mockReset();
  mockGet.mockReset();
  mockPost.mockImplementation(async (url: any, body: any, config: any) => {
    const entry = { url: String(url), body, config };
    postCalls.push(entry);
    const handler = replies[entry.url];
    if (!handler) throw new Error(`Unexpected POST ${entry.url}`);
    const reply = typeof handler === 'function' ? await handler(body, config) : handler;
    if (reply.error) throw reply.error;
    return { status: reply.status, data: reply.data, headers: {}, config };
  });
  mockGet.mockImplementation(async (url: any, config: any) => {
    const entry = { url: String(url), config };
    getCalls.push(entry);
    const handler = replies[entry.url];
    if (!handler) throw new Error(`Unexpected GET ${entry.url}`);
    const reply = typeof handler === 'function' ? await handler(undefined, config) : handler;
    if (reply.error) throw reply.error;
    return { status: reply.status, data: reply.data, headers: {}, config };
  });
}

interface FakeStore {
  clientId: string | null;
  auth: StoredAuth | null;
  getMicrosoftClientId: ReturnType<typeof vi.fn>;
  getAuth: ReturnType<typeof vi.fn>;
  setAuth: ReturnType<typeof vi.fn>;
  clearAuth: ReturnType<typeof vi.fn>;
}

function makeStore(clientId: string | null = FAKE_CLIENT_ID, auth: StoredAuth | null = null): FakeStore {
  const store: FakeStore = {
    clientId,
    auth,
    getMicrosoftClientId: vi.fn(() => store.clientId),
    getAuth: vi.fn(() => store.auth),
    setAuth: vi.fn((next: StoredAuth) => { store.auth = next; }),
    clearAuth: vi.fn(() => { store.auth = null; }),
  };
  return store;
}

function asStore(fake: FakeStore): Store {
  return fake as unknown as Store;
}

function axiosError(message: string, code?: string): unknown {
  const err = Object.assign(new Error(message), { isAxiosError: true, code });
  return err;
}

function deferred<T = Reply>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

function deviceReply(deviceCode: string, userCode = 'ABCD-EFGH'): Reply {
  return { status: 200, data: {
    device_code: deviceCode, user_code: userCode,
    verification_uri: 'https://microsoft.com/devicelogin', expires_in: 900, interval: 3,
  } };
}

async function settleWithFakeTimers<T>(promise: Promise<T>, stepMs = 5000, maxSteps = 4): Promise<T> {
  let result: { ok: true; value: T } | { ok: false; error: unknown } | undefined;
  promise.then(
    (value) => { result = { ok: true, value }; },
    (error) => { result = { ok: false, error }; },
  );
  for (let i = 0; i < maxSteps && !result; i++) {
    await vi.advanceTimersByTimeAsync(stepMs);
  }
  if (!result) throw new Error('poll did not settle within fake timer budget');
  if (result.ok) return result.value;
  throw result.error;
}

async function runFullLogin(overrides: Replies = {}): Promise<{ fake: FakeStore; auth: StoredAuth }> {
  installHttpMock(overrides);
  const fake = makeStore();
  await startDeviceCode(asStore(fake));
  const auth = await settleWithFakeTimers(pollDeviceCode(asStore(fake)));
  return { fake, auth };
}

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe('auth: Client ID 与设备码启动校验', () => {
  it('未配置 Client ID 时不发起任何请求', async () => {
    installHttpMock();
    const fake = makeStore(null);
    await expect(startDeviceCode(asStore(fake))).rejects.toThrow(AuthError);
    await expect(pollDeviceCode(asStore(fake))).rejects.toThrow(/未配置有效/);
    await expect(refreshAuth(asStore(fake))).rejects.toThrow(/未配置有效/);
    expect(mockPost).not.toHaveBeenCalled();
    expect(mockGet).not.toHaveBeenCalled();
  });

  it('拒绝格式非法的 Client ID，避免表单/请求注入', async () => {
    installHttpMock();
    const fake = makeStore('bad client id\r\nX-Injected: 1');
    await expect(startDeviceCode(asStore(fake))).rejects.toThrow(/未配置有效/);
    expect(mockPost).not.toHaveBeenCalled();
  });

  it('校验设备码响应结构、验证地址与非 200 状态', async () => {
    installHttpMock({
      [DEVICODE_URL]: { status: 200, data: {
        device_code: DEVICE_CODE, user_code: 'ABCD-EFGH',
        verification_uri: 'https://evil.example/devicelogin', expires_in: 900, interval: 5,
      } },
    });
    await expect(startDeviceCode(asStore(makeStore()))).rejects.toThrow(/不受信任/);

    installHttpMock({
      [DEVICODE_URL]: { status: 200, data: {
        device_code: DEVICE_CODE, user_code: 'bad;code',
        verification_uri: 'https://microsoft.com/devicelogin', expires_in: 900, interval: 5,
      } },
    });
    await expect(startDeviceCode(asStore(makeStore()))).rejects.toThrow(/响应异常/);

    installHttpMock({
      [DEVICODE_URL]: { status: 200, data: {
        device_code: DEVICE_CODE, user_code: 'ABCD-EFGH',
        verification_uri: 'http://microsoft.com/devicelogin', expires_in: 900, interval: 5,
      } },
    });
    await expect(startDeviceCode(asStore(makeStore()))).rejects.toThrow(/不受信任/);

    installHttpMock({ [DEVICODE_URL]: { status: 302, data: { location: 'https://evil.example' } } });
    await expect(startDeviceCode(asStore(makeStore()))).rejects.toThrow(/意外重定向/);

    installHttpMock({ [DEVICODE_URL]: { status: 200, data: {
      device_code: DEVICE_CODE, user_code: 'ABCD-EFGH',
      verification_uri: 'https://microsoft.com/devicelogin', expires_in: -1, interval: '5',
    } } });
    await expect(startDeviceCode(asStore(makeStore()))).rejects.toThrow(/响应异常/);

    expect(postCalls.every((c) => c.config?.maxRedirects === 0)).toBe(true);
  });

  it('返回合约兼容且不含远端注入文本的 DeviceCodeSession', async () => {
    installHttpMock();
    const session = await startDeviceCode(asStore(makeStore()));
    expect(session.userCode).toBe('ABCD-EFGH');
    expect(session.verificationUri).toBe('https://microsoft.com/devicelogin');
    expect(session.expiresIn).toBe(900);
    expect(session.interval).toBe(5);
    expect(session.message).not.toContain('ignored remote message');
    expect(postCalls[0].body).toContain(`client_id=${FAKE_CLIENT_ID}`);
    expect(postCalls[0].body).toContain('XboxLive.signin');
  });

  it('startDeviceCode 通过共享 helper 拒绝不安全验证地址并规范化官方地址', async () => {
    const blockedUris = [
      'https://login.microsoftonline.com/consumers/oauth2/v2.0/token',
      'https://microsoft.com/devicelogin?token=fake',
      'https://microsoft.com/devicelogin#frag',
      'https://microsoft.com:8443/link',
      'https://user:pass@microsoft.com/link',
    ];
    for (const verification_uri of blockedUris) {
      installHttpMock({ [DEVICODE_URL]: { status: 200, data: {
        device_code: DEVICE_CODE, user_code: 'ABCD-EFGH',
        verification_uri, expires_in: 900, interval: 5,
      } } });
      await expect(startDeviceCode(asStore(makeStore()))).rejects.toThrow(/不受信任/);
    }

    installHttpMock({ [DEVICODE_URL]: { status: 200, data: {
      device_code: DEVICE_CODE, user_code: 'ABCD-EFGH',
      verification_uri: 'https://microsoft.com:443/devicelogin///?foo=bar',
      expires_in: 900, interval: 5,
    } } });
    const session = await startDeviceCode(asStore(makeStore()));
    expect(session.verificationUri).toBe('https://microsoft.com/devicelogin?foo=bar');
  });
});

describe('auth: canonicalMsVerificationUrl 共享校验边界回归', () => {
  it('仅规范化并放行官方验证路径与无害 query', () => {
    const allowed: Array<[string, string]> = [
      ['https://microsoft.com/devicelogin', 'https://microsoft.com/devicelogin'],
      ['https://microsoft.com/link', 'https://microsoft.com/link'],
      ['https://microsoft.com/link/', 'https://microsoft.com/link'],
      ['https://microsoft.com/devicelogin///', 'https://microsoft.com/devicelogin'],
      ['https://microsoft.com:443/link?foo=bar&client_id=abc', 'https://microsoft.com/link?foo=bar&client_id=abc'],
      ['https://login.microsoftonline.com/', 'https://login.microsoftonline.com/'],
      ['https://login.microsoftonline.com', 'https://login.microsoftonline.com/'],
      ['https://login.microsoftonline.com/?foo=bar', 'https://login.microsoftonline.com/?foo=bar'],
      ['https://MICROSOFT.COM/link', 'https://microsoft.com/link'],
    ];
    for (const [raw, expected] of allowed) {
      expect(canonicalMsVerificationUrl(raw)).toBe(expected);
    }
  });

  it('拒绝非 HTTPS、非默认端口、用户凭据与 fragment', () => {
    const blocked = [
      'http://microsoft.com/devicelogin',
      'https://microsoft.com:8443/link',
      'https://microsoft.com:80/link',
      'https://user@microsoft.com/link',
      'https://user:pass@microsoft.com/link',
      'https://microsoft.com@evil.example/link',
      'https://microsoft.com/link#frag',
      'https://login.microsoftonline.com/#section',
    ];
    for (const raw of blocked) expect(canonicalMsVerificationUrl(raw)).toBeNull();
  });

  it('拒绝恶意 host、任意路径与 OAuth token endpoint', () => {
    const blocked = [
      'https://evil.example/devicelogin',
      'https://microsoft.com.evil.example/link',
      'https://login.microsoftonline.com.evil.example/',
      'https://sub.microsoft.com/link',
      'https://microsoft.com',
      'https://microsoft.com/',
      'https://microsoft.com/link/evil',
      'https://microsoft.com/consumers/oauth2/v2.0/devicecode',
      'https://login.microsoftonline.com/consumers/oauth2/v2.0/token',
      'https://login.microsoftonline.com/devicelogin',
      'https://login.microsoftonline.com/link',
      'not-a-url',
      '',
    ];
    for (const raw of blocked) expect(canonicalMsVerificationUrl(raw)).toBeNull();
    expect(canonicalMsVerificationUrl(123 as unknown as string)).toBeNull();
  });

  it('禁止凭据类 query 参数名（大小写不敏感），保留其他参数', () => {
    const blockedKeys = [
      'password', 'passwd', 'pass', 'secret', 'token', 'client_secret',
      'PASSWORD', 'Access_Token', 'my-secret-key',
    ];
    for (const key of blockedKeys) {
      expect(canonicalMsVerificationUrl(`https://microsoft.com/devicelogin?${key}=fake-value`)).toBeNull();
      expect(canonicalMsVerificationUrl(`https://login.microsoftonline.com/?foo=bar&${key}=fake-value`)).toBeNull();
    }
    expect(canonicalMsVerificationUrl('https://microsoft.com/devicelogin?client_id=fake&foo=bar'))
      .toBe('https://microsoft.com/devicelogin?client_id=fake&foo=bar');
  });
});

describe('auth: 设备码 OAuth 轮询', () => {
  it('正确处理 400 authorization_pending 与 slow_down 并调整等待间隔', async () => {
    vi.useFakeTimers();
    let tokenCalls = 0;
    installHttpMock({
      [DEVICODE_URL]: { status: 200, data: {
        device_code: DEVICE_CODE, user_code: 'ABCD-EFGH',
        verification_uri: 'https://microsoft.com/devicelogin', expires_in: 900, interval: 2,
      } },
      [TOKEN_URL]: (_body, _cfg) => {
        tokenCalls++;
        if (tokenCalls === 1) return { status: 400, data: { error: 'authorization_pending', error_description: 'pending' } };
        if (tokenCalls === 2) return { status: 400, data: { error: 'slow_down' } };
        return { status: 200, data: { access_token: MS_ACCESS, refresh_token: MS_REFRESH, expires_in: 3600 } };
      },
    });
    const fake = makeStore();
    await startDeviceCode(asStore(fake));
    const pending = pollDeviceCode(asStore(fake));

    await vi.advanceTimersByTimeAsync(2999);
    expect(tokenCalls).toBe(0);
    await vi.advanceTimersByTimeAsync(1);
    expect(tokenCalls).toBe(1);
    await vi.advanceTimersByTimeAsync(2999);
    expect(tokenCalls).toBe(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(tokenCalls).toBe(2);
    // slow_down adds 5s to the 3s floor => 8s before next request.
    await vi.advanceTimersByTimeAsync(7999);
    expect(tokenCalls).toBe(2);
    await vi.advanceTimersByTimeAsync(1);
    const auth = await pending;
    expect(auth.accessToken).toBe(MC_ACCESS);
    expect(auth.username).toBe('TestPlayer');
    expect(auth.uuid).toBe(UUID);
    expect(auth.xuid).toBe(XUID);
    expect(auth.refreshToken).toBe(MS_REFRESH);
    expect(tokenCalls).toBe(3);
  });

  it('处理 expired_token / access_denied / invalid_grant / invalid_client 等 400 错误', async () => {
    vi.useFakeTimers();
    const cases: Array<[string, RegExp]> = [
      ['expired_token', /设备码已过期/],
      ['access_denied', /拒绝授权/],
      ['invalid_grant', /设备码已失效/],
      ['invalid_client', /Client ID 无效/],
      ['unknown_code', /验证失败/],
    ];
    for (const [code, expected] of cases) {
      installHttpMock({
        [TOKEN_URL]: { status: 400, data: { error: code, error_description: `secret=${MS_ACCESS}` } },
      });
      const fake = makeStore();
      registerDeviceCode(asStore(fake), DEVICE_CODE, 900, 3);
      const pending = pollDeviceCode(asStore(fake));
      const assertion = expect(pending).rejects.toThrow(expected);
      await vi.advanceTimersByTimeAsync(3000);
      await assertion;
      try { await pending; } catch { /* expected */ }
      expect(JSON.stringify(pending)).not.toContain(MS_ACCESS);
      // Session was consumed/invalidated on terminal OAuth errors.
      await expect(pollDeviceCode(asStore(fake))).rejects.toThrow(/没有进行中的设备码/);
    }
  });

  it('不回显 error_description 中的凭据，也不泄漏 device_code', async () => {
    vi.useFakeTimers();
    installHttpMock({
      [TOKEN_URL]: { status: 400, data: {
        error: 'invalid_request',
        error_description: `failed for device_code=${DEVICE_CODE} token=${MS_ACCESS}`,
      } },
    });
    const fake = makeStore();
    registerDeviceCode(asStore(fake), DEVICE_CODE, 900, 3);
    const pending = pollDeviceCode(asStore(fake));
    const assertion = expect(pending).rejects.toThrow(/验证失败/);
    await vi.advanceTimersByTimeAsync(3000);
    await assertion;
    let message = '';
    try { await pending; } catch (e) { message = (e as Error).message; }
    expect(message).not.toContain(DEVICE_CODE);
    expect(message).not.toContain(MS_ACCESS);
  });

  it('遵守设备码期限，超时后清理会话', async () => {
    vi.useFakeTimers();
    installHttpMock({ [TOKEN_URL]: { status: 400, data: { error: 'authorization_pending' } } });
    const fake = makeStore();
    registerDeviceCode(asStore(fake), DEVICE_CODE, 6, 3);
    const pending = pollDeviceCode(asStore(fake));
    const assertion = expect(pending).rejects.toThrow(/设备码已过期/);
    await vi.advanceTimersByTimeAsync(6000);
    await assertion;
    await expect(pollDeviceCode(asStore(fake))).rejects.toThrow(/没有进行中的设备码/);
  });

  it('旧会话隔离：新设备码启动会使旧轮询立即失效，且拒绝并发轮询同一会话', async () => {
    vi.useFakeTimers();
    installHttpMock();
    const fake = makeStore();
    await startDeviceCode(asStore(fake));
    const oldPoll = pollDeviceCode(asStore(fake));
    await expect(pollDeviceCode(asStore(fake))).rejects.toThrow(/正在验证中/);

    // Start a new device session while the old poll is waiting.
    replies[DEVICODE_URL] = { status: 200, data: {
      device_code: DEVICE_CODE_B, user_code: 'IJKL-MNOP',
      verification_uri: 'https://microsoft.com/devicelogin', expires_in: 900, interval: 5,
    } };
    await startDeviceCode(asStore(fake));
    await expect(oldPoll).rejects.toThrow(/会话已变更/);

    const newPoll = pollDeviceCode(asStore(fake));
    await vi.advanceTimersByTimeAsync(5000);
    const auth = await newPoll;
    expect(auth.accessToken).toBe(MC_ACCESS);
    const tokenPosts = postCalls.filter((c) => c.url === TOKEN_URL);
    expect(tokenPosts).toHaveLength(1);
    expect(tokenPosts[0].body).toContain(`device_code=${DEVICE_CODE_B}`);
    expect(tokenPosts[0].body).not.toContain(DEVICE_CODE);
  });

  it('支持 cancelDeviceCode 与 AbortSignal 取消等待', async () => {
    vi.useFakeTimers();
    installHttpMock();
    const fake = makeStore();
    registerDeviceCode(asStore(fake), DEVICE_CODE, 900, 3);
    const p1 = pollDeviceCode(asStore(fake));
    expect(cancelDeviceCode(asStore(fake))).toBe(true);
    await expect(p1).rejects.toThrow(/登录已取消/);
    expect(cancelDeviceCode(asStore(fake))).toBe(false);

    registerDeviceCode(asStore(fake), DEVICE_CODE, 900, 3);
    const controller = new AbortController();
    const p2 = pollDeviceCode(asStore(fake), controller.signal);
    controller.abort();
    await expect(p2).rejects.toThrow(/登录已取消/);
    expect(postCalls.filter((c) => c.url === TOKEN_URL)).toHaveLength(0);
  });

  it('网络/5xx 故障不销毁可重试的设备码会话', async () => {
    vi.useFakeTimers();
    installHttpMock({ [TOKEN_URL]: { status: 500, data: {} } });
    const fake = makeStore();
    registerDeviceCode(asStore(fake), DEVICE_CODE, 900, 3);
    const p1 = pollDeviceCode(asStore(fake));
    const assertion = expect(p1).rejects.toThrow(/暂时不可用/);
    await vi.advanceTimersByTimeAsync(3000);
    await assertion;
    // Session remains for a retry once the service recovers.
    replies[TOKEN_URL] = { status: 200, data: { access_token: MS_ACCESS, refresh_token: MS_REFRESH, expires_in: 3600 } };
    const p2 = pollDeviceCode(asStore(fake));
    await vi.advanceTimersByTimeAsync(3000);
    expect((await p2).accessToken).toBe(MC_ACCESS);
  });

  it('所有认证请求禁用重定向并显式处理状态码', async () => {
    vi.useFakeTimers();
    installHttpMock();
    await runFullLogin();
    for (const call of [...postCalls, ...getCalls]) {
      expect(call.config?.maxRedirects).toBe(0);
      expect(call.config?.timeout).toBeGreaterThan(0);
      expect(typeof call.config?.validateStatus).toBe('function');
      expect(call.config?.validateStatus(400)).toBe(true);
      expect(call.config?.maxContentLength).toBeGreaterThan(0);
    }
    expect(new Set([...postCalls, ...getCalls].map((c) => new URL(c.url).host)).size).toBeLessThanOrEqual(4);
  });
});

describe('auth: 并发启动、取消与 store 隔离', () => {
  it('并发 startDeviceCode：先发后到的旧响应不得覆盖最新发起的登录', async () => {
    vi.useFakeTimers();
    const slow = deferred<Reply>();
    let calls = 0;
    installHttpMock({ [DEVICODE_URL]: () => {
      calls++;
      return calls === 1 ? slow.promise : deviceReply(DEVICE_CODE_B, 'IJKL-MNOP');
    } });
    const fake = makeStore();
    const first = startDeviceCode(asStore(fake));
    const newest = await startDeviceCode(asStore(fake));
    expect(newest.userCode).toBe('IJKL-MNOP');
    slow.resolve(deviceReply(DEVICE_CODE, 'ABCD-EFGH'));
    await expect(first).rejects.toThrow(/已变更/);

    const pending = pollDeviceCode(asStore(fake));
    await vi.advanceTimersByTimeAsync(3000);
    expect((await pending).accessToken).toBe(MC_ACCESS);
    const tokenPosts = postCalls.filter((c) => c.url === TOKEN_URL);
    expect(tokenPosts).toHaveLength(1);
    expect(tokenPosts[0].body).toContain(`device_code=${DEVICE_CODE_B}`);
    expect(tokenPosts[0].body).not.toContain(DEVICE_CODE);
  });

  it('并发 startDeviceCode：旧响应延迟失败不得影响新会话', async () => {
    vi.useFakeTimers();
    const slow = deferred<Reply>();
    let calls = 0;
    installHttpMock({ [DEVICODE_URL]: () => {
      calls++;
      return calls === 1 ? slow.promise : deviceReply(DEVICE_CODE_B, 'IJKL-MNOP');
    } });
    const fake = makeStore();
    const first = startDeviceCode(asStore(fake));
    await startDeviceCode(asStore(fake));
    slow.reject(axiosError(`late network failure ${MS_ACCESS}`, 'ECONNRESET'));
    await expect(first).rejects.toThrow(/已变更/);

    const pending = pollDeviceCode(asStore(fake));
    await vi.advanceTimersByTimeAsync(3000);
    expect((await pending).accessToken).toBe(MC_ACCESS);
    expect(postCalls.filter((c) => c.url === TOKEN_URL)[0].body).toContain(`device_code=${DEVICE_CODE_B}`);
  });

  it('startDeviceCode 进行中取消：过期响应不得重新登入', async () => {
    vi.useFakeTimers();
    const slow = deferred<Reply>();
    installHttpMock({ [DEVICODE_URL]: () => slow.promise });
    const fake = makeStore();
    const started = startDeviceCode(asStore(fake));
    expect(cancelDeviceCode(asStore(fake))).toBe(false);
    slow.resolve(deviceReply(DEVICE_CODE));
    await expect(started).rejects.toThrow(/已变更/);
    await expect(pollDeviceCode(asStore(fake))).rejects.toThrow(/没有进行中的设备码/);
    expect(postCalls.filter((c) => c.url === TOKEN_URL)).toHaveLength(0);
  });

  it('配置变更（clientId 切换/清空）使 in-flight 启动与轮询失效', async () => {
    vi.useFakeTimers();
    const slow = deferred<Reply>();
    let calls = 0;
    installHttpMock({ [DEVICODE_URL]: () => {
      calls++;
      return calls === 1 ? slow.promise : deviceReply(DEVICE_CODE_B, 'IJKL-MNOP');
    } });
    const fake = makeStore();
    const first = startDeviceCode(asStore(fake));
    fake.clientId = OTHER_CLIENT_ID;
    slow.resolve(deviceReply(DEVICE_CODE));
    await expect(first).rejects.toThrow(/已变更/);
    await expect(pollDeviceCode(asStore(fake))).rejects.toThrow(/没有进行中的设备码/);

    const next = await startDeviceCode(asStore(fake));
    expect(next.userCode).toBe('IJKL-MNOP');
    const waiting = pollDeviceCode(asStore(fake));
    fake.clientId = null;
    const assertion = expect(waiting).rejects.toThrow(/会话已变更/);
    await vi.advanceTimersByTimeAsync(3000);
    await assertion;
    expect(postCalls.filter((c) => c.url === TOKEN_URL)).toHaveLength(0);
  });

  it('无配置或非法 Client ID 时 cancelDeviceCode 不抛异常，且能取消已进行的会话', async () => {
    vi.useFakeTimers();
    installHttpMock();
    const fake = makeStore(null);
    expect(() => cancelDeviceCode(asStore(fake))).not.toThrow();
    fake.clientId = 'bad client id\r\nX-Injected: 1';
    expect(() => cancelDeviceCode(asStore(fake))).not.toThrow();

    fake.clientId = FAKE_CLIENT_ID;
    registerDeviceCode(asStore(fake), DEVICE_CODE, 900, 3);
    const waiting = pollDeviceCode(asStore(fake));
    fake.clientId = null;
    expect(cancelDeviceCode(asStore(fake))).toBe(true);
    await expect(waiting).rejects.toThrow(/登录已取消/);
    fake.clientId = FAKE_CLIENT_ID;
    expect(cancelDeviceCode(asStore(fake))).toBe(false);
    expect(postCalls.filter((c) => c.url === TOKEN_URL)).toHaveLength(0);
  });

  it('多 store/clientId 会话监听互不串扰，取消仅作用于目标 store', async () => {
    vi.useFakeTimers();
    installHttpMock();
    const store1 = makeStore(FAKE_CLIENT_ID);
    const store2 = makeStore(FAKE_CLIENT_ID);
    const store3 = makeStore(OTHER_CLIENT_ID);
    registerDeviceCode(asStore(store1), DEVICE_CODE, 900, 3);
    registerDeviceCode(asStore(store2), DEVICE_CODE_B, 900, 3);
    registerDeviceCode(asStore(store3), DEVICE_CODE, 900, 3);
    const p1 = pollDeviceCode(asStore(store1));
    const p2 = pollDeviceCode(asStore(store2));
    const p3 = pollDeviceCode(asStore(store3));

    expect(cancelDeviceCode(asStore(store2))).toBe(true);
    await expect(p2).rejects.toThrow(/登录已取消/);
    await vi.advanceTimersByTimeAsync(3000);
    expect((await p1).accessToken).toBe(MC_ACCESS);
    expect((await p3).accessToken).toBe(MC_ACCESS);
  });

  it('轮询 HTTP in-flight 时中止信号，不继续交换或写入凭据', async () => {
    vi.useFakeTimers();
    const token = deferred<Reply>();
    installHttpMock({ [TOKEN_URL]: () => token.promise });
    const fake = makeStore();
    registerDeviceCode(asStore(fake), DEVICE_CODE, 900, 3);
    const controller = new AbortController();
    const pending = pollDeviceCode(asStore(fake), controller.signal);
    await vi.advanceTimersByTimeAsync(3000);
    expect(postCalls.filter((c) => c.url === TOKEN_URL)).toHaveLength(1);
    controller.abort();
    token.resolve({ status: 200, data: { access_token: MS_ACCESS, refresh_token: MS_REFRESH, expires_in: 3600 } });
    await expect(pending).rejects.toThrow(/登录已取消/);
    expect(postCalls.filter((c) => c.url === XBL_URL)).toHaveLength(0);
    expect(fake.setAuth).not.toHaveBeenCalled();
  });

  it('令牌交换 in-flight 时取消，不得继续验证或返回凭据', async () => {
    vi.useFakeTimers();
    const xbl = deferred<Reply>();
    const xblRequested = deferred<void>();
    installHttpMock({ [XBL_URL]: () => { xblRequested.resolve(); return xbl.promise; } });
    const fake = makeStore();
    await startDeviceCode(asStore(fake));
    const pending = pollDeviceCode(asStore(fake));
    await vi.advanceTimersByTimeAsync(5000);
    await xblRequested.promise;
    expect(postCalls.filter((c) => c.url === XBL_URL)).toHaveLength(1);
    expect(cancelDeviceCode(asStore(fake))).toBe(true);
    xbl.resolve(defaultReplies()[XBL_URL] as Reply);
    await expect(pending).rejects.toThrow(/登录已取消/);
    expect(fake.setAuth).not.toHaveBeenCalled();
    expect(postCalls.filter((c) => c.url === XSTS_URL)).toHaveLength(0);
  });
});

describe('auth: Xbox Live / XSTS / Minecraft 所有权验证', () => {
  beforeEach(() => vi.useFakeTimers());

  it('校验 XBL 与 XSTS 响应并核对用户标识 (uhs)', async () => {
    await expect(runFullLogin({
      [XBL_URL]: { status: 200, data: { Token: XBL_TOKEN, DisplayClaims: { xui: [] } } },
    })).rejects.toThrow(/Xbox Live 认证响应异常/);

    await expect(runFullLogin({
      [XSTS_URL]: { status: 200, data: { Token: XSTS_TOKEN, DisplayClaims: { xui: [{ uhs: 'other-user' }] } } },
    })).rejects.toThrow(/用户标识校验失败/);

    await expect(runFullLogin({
      [XSTS_URL]: { status: 200, data: { Token: XSTS_TOKEN, DisplayClaims: { xui: [{ uhs: UHS, xid: '9999999999999999' }] } } },
    })).rejects.toThrow(/账号不一致/);

    const { auth } = await runFullLogin();
    expect(auth.uuid).toBe(UUID);
    expect(auth.username).toBe('TestPlayer');
  });

  it('安全映射 XSTS 401 XErr，绝不回显服务端 Message', async () => {
    await expect(runFullLogin({
      [XSTS_URL]: { status: 401, data: { XErr: 2148916233, Message: `blocked with ${MS_ACCESS}` } },
    })).rejects.toThrow(/尚未创建 Xbox 档案/);

    await expect(runFullLogin({
      [XSTS_URL]: { status: 401, data: { XErr: 2148916238, Message: 'minor' } },
    })).rejects.toThrow(/家长控制/);

    await expect(runFullLogin({
      [XSTS_URL]: { status: 401, data: { XErr: '2148916235', Message: `secret ${DEVICE_CODE}` } },
    })).rejects.toThrow(/地区不可用/);

    let text = '';
    try {
      await runFullLogin({
        [XSTS_URL]: { status: 401, data: { XErr: 999999, Message: `leak ${MS_ACCESS} ${DEVICE_CODE}` } },
      });
    } catch (e) { text = (e as Error).message; }
    expect(text).toContain('999999');
    expect(text).not.toContain(MS_ACCESS);
    expect(text).not.toContain(DEVICE_CODE);
    expect(text).not.toContain('leak');
  });

  it('无 Java 版所有权时不假装已登录，且合法 Game Pass 授权可通过', async () => {
    installHttpMock({
      [ENTITLEMENTS_URL]: { status: 200, data: { items: [{ name: 'some_other_product' }] } },
    });
    const fake = makeStore();
    await startDeviceCode(asStore(fake));
    await expect(settleWithFakeTimers(pollDeviceCode(asStore(fake)))).rejects.toThrow(/未验证到 Minecraft Java 版所有权/);
    expect(fake.setAuth).not.toHaveBeenCalled();
    expect(fake.auth).toBeNull();

    const gamePass = await runFullLogin({
      [ENTITLEMENTS_URL]: { status: 200, data: { items: [{ name: 'game_minecraft' }] } },
    });
    expect(gamePass.auth.username).toBe('TestPlayer');
    expect(gamePass.auth.accessToken).toBe(MC_ACCESS);
  });

  it('所有权/档案响应异常或网络故障时明确提示，不写入凭据', async () => {
    await expect(runFullLogin({
      [ENTITLEMENTS_URL]: { status: 503, data: {} },
    })).rejects.toThrow(/无法验证 Minecraft 所有权/);

    await expect(runFullLogin({
      [ENTITLEMENTS_URL]: { status: 200, data: { items: 'not-array' } },
    })).rejects.toThrow(/所有权响应异常/);

    await expect(runFullLogin({
      [PROFILE_URL]: { status: 404, data: {} },
    })).rejects.toThrow(/尚未创建 Minecraft 档案/);

    await expect(runFullLogin({
      [PROFILE_URL]: { status: 200, data: { id: 'not-a-uuid', name: 'TestPlayer' } },
    })).rejects.toThrow(/档案响应异常/);

    const fake = makeStore();
    await startDeviceCode(asStore(fake));
    await expect(settleWithFakeTimers(pollDeviceCode(asStore(fake)))).rejects.toThrow(/档案响应异常/);
    expect(fake.setAuth).not.toHaveBeenCalled();
    expect(fake.auth).toBeNull();
  });

  it('拒绝包含凭据的错误文本脱敏后再抛出，并保留安全结构化 code', async () => {
    let error: unknown;
    try {
      await runFullLogin({
        [XBL_URL]: { error: axiosError(`connect failed ${MS_ACCESS} ${XBL_TOKEN}`, 'ECONNRESET') },
      });
    } catch (e) { error = e; }
    expect(error).toBeInstanceOf(AuthError);
    const authError = error as AuthError;
    // http.ts now emits a Chinese safe message; the transport code is preserved structurally.
    expect(authError.code).toBe('ECONNRESET');
    expect(authError.message).toContain('连接中断或响应不完整');
    for (const value of [
      authError.message, authError.name, authError.code ?? '', String(authError.status ?? ''),
      JSON.stringify(Object.entries(authError)), authError.stack ?? '',
    ]) {
      expect(value).not.toContain(MS_ACCESS);
      expect(value).not.toContain(XBL_TOKEN);
      expect(value).not.toContain('connect failed');
    }
  });
});

describe('auth: 刷新、轮换与撤销', () => {
  it('使用轮换后的 refresh_token 并仅在全链路验证成功后写入', async () => {
    installHttpMock({
      [TOKEN_URL]: { status: 200, data: {
        access_token: MS_ACCESS, refresh_token: MS_REFRESH_ROTATED, expires_in: 3600,
      } },
    });
    const fake = makeStore(FAKE_CLIENT_ID, {
      accessToken: 'old-mc-token-000000000000',
      refreshToken: MS_REFRESH,
      username: 'Old',
      uuid: UUID,
      expiresAt: new Date(Date.now() - 1000).toISOString(),
    });
    const refreshed = await refreshAuth(asStore(fake));
    expect(refreshed.refreshToken).toBe(MS_REFRESH_ROTATED);
    expect(fake.auth?.refreshToken).toBe(MS_REFRESH_ROTATED);
    const refreshPost = postCalls.find((c) => c.url === TOKEN_URL);
    expect(refreshPost?.body).toContain(`refresh_token=${MS_REFRESH}`);
    expect(refreshPost?.body).not.toContain(MS_REFRESH_ROTATED);
  });

  it('服务端省略新 refresh_token 时沿用旧令牌', async () => {
    installHttpMock({
      [TOKEN_URL]: { status: 200, data: { access_token: MS_ACCESS, expires_in: 3600 } },
    });
    const fake = makeStore(FAKE_CLIENT_ID, {
      accessToken: 'old-mc-token-000000000000',
      refreshToken: MS_REFRESH,
      username: 'Old',
      uuid: UUID,
      expiresAt: new Date(Date.now() - 1000).toISOString(),
    });
    expect((await refreshAuth(asStore(fake))).refreshToken).toBe(MS_REFRESH);
  });

  it('invalid_grant 时清除失效凭据，临时故障时保留现有凭据', async () => {
    installHttpMock({ [TOKEN_URL]: { status: 400, data: { error: 'invalid_grant' } } });
    const fake = makeStore(FAKE_CLIENT_ID, {
      accessToken: 'old-mc-token-000000000000',
      refreshToken: MS_REFRESH, username: 'Old', uuid: UUID, expiresAt: '',
    });
    await expect(refreshAuth(asStore(fake))).rejects.toThrow(/刷新令牌已失效/);
    expect(fake.clearAuth).toHaveBeenCalledTimes(1);
    expect(fake.auth).toBeNull();

    installHttpMock({ [TOKEN_URL]: { status: 502, data: {} } });
    const fake2 = makeStore(FAKE_CLIENT_ID, {
      accessToken: 'old-mc-token-000000000000',
      refreshToken: MS_REFRESH, username: 'Old', uuid: UUID, expiresAt: '',
    });
    await expect(refreshAuth(asStore(fake2))).rejects.toThrow(/暂时不可用/);
    expect(fake2.clearAuth).not.toHaveBeenCalled();
    expect(fake2.auth?.refreshToken).toBe(MS_REFRESH);
  });

  it('无刷新令牌或凭据结构异常时拒绝刷新', async () => {
    installHttpMock();
    await expect(refreshAuth(asStore(makeStore()))).rejects.toThrow(/无可用刷新令牌/);
    await expect(refreshAuth(asStore(makeStore(FAKE_CLIENT_ID, {
      accessToken: MC_ACCESS, refreshToken: 12345 as unknown as string,
      username: 'x', uuid: UUID, expiresAt: '',
    })))).rejects.toThrow(/无可用刷新令牌/);
    expect(mockPost).not.toHaveBeenCalled();
  });

  it('revokeAuth 清理本地会话并尽力撤销远端刷新令牌，远端失败不影响本地退出', async () => {
    installHttpMock();
    const fake = makeStore(FAKE_CLIENT_ID, {
      accessToken: MC_ACCESS, refreshToken: MS_REFRESH, username: 'TestPlayer', uuid: UUID, expiresAt: '',
    });
    registerDeviceCode(asStore(fake), DEVICE_CODE, 900, 3);
    expect(await revokeAuth(asStore(fake))).toBe(true);
    expect(fake.auth).toBeNull();
    await expect(pollDeviceCode(asStore(fake))).rejects.toThrow(/没有进行中的设备码/);
    const revokeCall = postCalls.find((c) => c.url === REVOKE_URL);
    expect(revokeCall?.body).toContain(`token=${MS_REFRESH}`);
    expect(revokeCall?.body).toContain('token_type_hint=refresh_token');

    installHttpMock({ [REVOKE_URL]: { error: axiosError('network down') } });
    expect(await revokeAuth(asStore(fake))).toBe(false);
    expect(fake.clearAuth).toHaveBeenCalled();
  });

  it('redactAuthSecrets 清除已知令牌、URL 编码、KV、Bearer、JWT 与 XBL3.0', () => {
    const jwt = 'eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ0ZXN0In0.signature123456';
    const text = [
      `token=${MS_ACCESS}`,
      `encoded=${encodeURIComponent(MS_ACCESS)}`,
      `--accessToken ${MS_REFRESH}`,
      `"refresh_token": "${MS_REFRESH_ROTATED}"`,
      `Authorization: Bearer ${MS_ACCESS}`,
      `XBL3.0 x=${UHS};${XSTS_TOKEN}`,
      jwt,
    ].join(' | ');
    const out = redactAuthSecrets(text, [MS_ACCESS, MS_REFRESH, MS_REFRESH_ROTATED, XSTS_TOKEN]);
    for (const secret of [MS_ACCESS, MS_REFRESH, MS_REFRESH_ROTATED, XSTS_TOKEN, jwt, encodeURIComponent(MS_ACCESS)]) {
      expect(out).not.toContain(secret);
    }
    expect(out).toContain('<REDACTED>');
  });
});

const TMP = path.join(process.cwd(), 'tests', '.tmp', 'auth-launch-security');
let roots: DataRoots;
let launcher: Launcher;

const VERSION_JSON: VersionJson = {
  id: '1.21.4',
  type: 'release',
  mainClass: 'net.minecraft.client.main.Main',
  assets: '21',
  assetIndex: { id: '21', sha1: 'a'.repeat(40), size: 10, url: 'https://example.invalid/idx' },
  downloads: { client: { sha1: 'b'.repeat(40), size: 10, url: 'https://example.invalid/client' } },
  libraries: [],
  arguments: {
    jvm: [],
    game: [
      '--username', '${auth_player_name}',
      '--uuid', '${auth_uuid}',
      '--accessToken', '${auth_access_token}',
      '--userType', '${user_type}',
    ],
  },
};

const INSTANCE: Instance = {
  id: 'i_auth_test',
  name: '安全测试实例',
  versionId: '1.21.4',
  loader: 'vanilla',
  gameDirMode: 'isolated',
  memoryMb: 2048,
  windowWidth: 1280,
  windowHeight: 720,
  fullscreen: false,
  jvmArgs: '',
  accent: '#5ec8c8',
  createdAt: '',
  updatedAt: '',
};

const LAUNCH_AUTH = {
  username: 'TestPlayer',
  uuid: UUID,
  accessToken: MC_ACCESS,
  xuid: XUID,
};

class FakeChild extends EventEmitter {
  pid = 4242;
  stdout = new EventEmitter();
  stderr = new EventEmitter();
  exitCode: number | null = null;
  signalCode: NodeJS.Signals | null = null;
  kill = vi.fn(() => true);
  closeWith(code: number | null, signal: NodeJS.Signals | null = null): void {
    this.exitCode = code;
    this.signalCode = signal;
    this.emit('close', code, signal);
  }
}

function readDiskLogs(): string {
  const dir = path.join(roots.data, 'logs');
  return fs.readdirSync(dir).map((f) => fs.readFileSync(path.join(dir, f), 'utf8')).join('\n');
}

beforeEach(() => {
  fs.rmSync(TMP, { recursive: true, force: true });
  roots = initRoots(path.join(TMP, 'data'));
  writeVersionJson(roots, '1.21.4', VERSION_JSON);
  launcher = new Launcher(roots);
  mockSpawn.mockReset();
});

describe('launcher: 进程生命周期与凭据脱敏', () => {
  it('正常启动返回脱敏 commandPreview，日志与磁盘文件不含访问令牌，退出后保留日志', () => {
    const child = new FakeChild();
    mockSpawn.mockReturnValue(child as unknown as ChildProcess);
    const exits: unknown[] = [];
    launcher.on('exit', (e) => exits.push(e));

    const result = launcher.launch({ instance: INSTANCE, javaPath: '/fake/java', auth: LAUNCH_AUTH, clientId: FAKE_CLIENT_ID });
    expect(result.pid).toBe(4242);
    expect(result.commandPreview).not.toContain(MC_ACCESS);
    expect(result.commandPreview).toContain('<REDACTED>');
    expect(launcher.isRunning(INSTANCE.id)).toBe(true);
    expect(launcher.status()).toEqual([{
      instanceId: INSTANCE.id, pid: 4242, startedAt: expect.any(String), running: true,
    }]);
    const spawnedArgs = mockSpawn.mock.calls[0][1] as string[];
    expect(spawnedArgs).toContain(MC_ACCESS);
    expect(mockSpawn.mock.calls[0][2]).toMatchObject({ cwd: path.join(roots.instances, INSTANCE.id, 'game'), windowsHide: true });

    child.stdout.emit('data', Buffer.from(`Client started --accessToken ${MC_ACCESS}\n`));
    child.stderr.emit('data', Buffer.from(`Exception with Bearer ${MC_ACCESS}\n`));
    expect(launcher.getLogs(INSTANCE.id).some((l) => l.text.includes('<REDACTED>'))).toBe(true);
    expect(readDiskLogs()).not.toContain(MC_ACCESS);

    child.closeWith(0);
    expect(exits).toEqual([{ instanceId: INSTANCE.id, exitCode: 0, reason: undefined }]);
    expect(launcher.isRunning(INSTANCE.id)).toBe(false);
    expect(launcher.getLogs(INSTANCE.id).some((l) => l.text.includes('游戏进程已退出'))).toBe(true);
    expect(readDiskLogs()).not.toContain(MC_ACCESS);
  });

  it('拒绝同一实例重复启动', () => {
    const child = new FakeChild();
    mockSpawn.mockReturnValue(child as unknown as ChildProcess);
    launcher.launch({ instance: INSTANCE, javaPath: '/fake/java', auth: LAUNCH_AUTH });
    expect(() => launcher.launch({ instance: INSTANCE, javaPath: '/fake/java', auth: LAUNCH_AUTH }))
      .toThrow('该实例已在运行中');
    expect(mockSpawn).toHaveBeenCalledTimes(1);
  });

  it('跨 chunk 分割的令牌不会影响脱敏', () => {
    const child = new FakeChild();
    mockSpawn.mockReturnValue(child as unknown as ChildProcess);
    launcher.launch({ instance: INSTANCE, javaPath: '/fake/java', auth: LAUNCH_AUTH });
    const cut = 11;
    child.stdout.emit('data', Buffer.from(`log: ${MC_ACCESS.slice(0, cut)}`));
    expect(launcher.getLogs(INSTANCE.id).some((l) => l.text.includes(MC_ACCESS.slice(0, cut)))).toBe(false);
    child.stdout.emit('data', Buffer.from(`${MC_ACCESS.slice(cut)} end\n`));
    for (const entry of launcher.getLogs(INSTANCE.id)) expect(entry.text).not.toContain(MC_ACCESS);
    expect(readDiskLogs()).not.toContain(MC_ACCESS);
  });

  it('脱敏常见令牌形态（JWT/Bearer/--accessToken/XBL3.0/URL 编码）', () => {
    const jwt = 'eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ0ZXN0In0.signature123456';
    const other = 'another-secret-token-987654321';
    const text = [
      `--accessToken ${other}`,
      `Bearer ${jwt}`,
      `XBL3.0 x=${UHS};${XSTS_TOKEN}`,
      `url=${encodeURIComponent(MC_ACCESS)}`,
      `"accessToken": "${other}"`,
    ].join(' | ');
    const out = redactLaunchText(text, [MC_ACCESS]);
    for (const secret of [other, jwt, XSTS_TOKEN, MC_ACCESS, encodeURIComponent(MC_ACCESS)]) {
      expect(out).not.toContain(secret);
    }
    expect(out).toContain('<REDACTED>');
  });

  it('超长单行输出触发缓冲上限时仍脱敏且不丢失日志', () => {
    const child = new FakeChild();
    mockSpawn.mockReturnValue(child as unknown as ChildProcess);
    launcher.launch({ instance: INSTANCE, javaPath: '/fake/java', auth: LAUNCH_AUTH });
    child.stdout.emit('data', Buffer.from(`x`.repeat(70 * 1024) + MC_ACCESS));
    for (const l of launcher.getLogs(INSTANCE.id)) expect(l.text).not.toContain(MC_ACCESS);
    child.stdout.emit('data', Buffer.from(`token: ${MC_ACCESS}\n`));
    expect(launcher.getLogs(INSTANCE.id).some((l) => l.text.includes('<REDACTED>'))).toBe(true);
    expect(readDiskLogs()).not.toContain(MC_ACCESS);
  });

  it('error 事件只发出一次 exit，且错误信息脱敏', () => {
    const child = new FakeChild();
    mockSpawn.mockReturnValue(child as unknown as ChildProcess);
    const exits: any[] = [];
    launcher.on('exit', (e) => exits.push(e));
    launcher.launch({ instance: INSTANCE, javaPath: '/fake/java', auth: LAUNCH_AUTH });

    child.emit('error', new Error(`spawn failed for ${MC_ACCESS}`));
    child.closeWith(1);
    expect(exits).toHaveLength(1);
    expect(exits[0]).toEqual({ instanceId: INSTANCE.id, exitCode: -1, reason: expect.stringContaining('<REDACTED>') });
    expect(exits[0].reason).not.toContain(MC_ACCESS);
    expect(launcher.isRunning(INSTANCE.id)).toBe(false);
    expect(readDiskLogs()).not.toContain(MC_ACCESS);
  });

  it('stop/stopAll 终止进程，clearLogs 仅清空内存日志', () => {
    const c1 = new FakeChild();
    const c2 = new FakeChild();
    mockSpawn.mockReturnValueOnce(c1 as unknown as ChildProcess).mockReturnValueOnce(c2 as unknown as ChildProcess);
    launcher.launch({ instance: INSTANCE, javaPath: '/fake/java', auth: LAUNCH_AUTH });
    launcher.launch({ instance: { ...INSTANCE, id: 'i_auth_test_2' }, javaPath: '/fake/java', auth: LAUNCH_AUTH });
    expect(launcher.stop('missing')).toBe(false);
    launcher.stopAll();
    expect(c1.kill).toHaveBeenCalledTimes(1);
    expect(c2.kill).toHaveBeenCalledTimes(1);
    const diskBefore = readDiskLogs();
    expect(diskBefore.length).toBeGreaterThan(0);
    launcher.clearLogs();
    expect(launcher.getLogs()).toEqual([]);
    expect(readDiskLogs()).toBe(diskBefore);
  });

  it('启动前校验凭据与 Java 路径，拒绝非法输入', () => {
    const bad = [
      { ...LAUNCH_AUTH, accessToken: 'short' },
      { ...LAUNCH_AUTH, accessToken: `${MC_ACCESS}\n--evil` },
      { ...LAUNCH_AUTH, uuid: '../evil' },
      { ...LAUNCH_AUTH, username: 'bad\r\nname' },
      { ...LAUNCH_AUTH, xuid: 'abc' },
    ];
    for (const auth of bad) {
      expect(() => validateLaunchAuth(auth)).toThrow(/启动凭据无效/);
      expect(() => launcher.launch({ instance: INSTANCE, javaPath: '/fake/java', auth })).toThrow(/启动凭据无效/);
    }
    expect(() => launcher.launch({ instance: INSTANCE, javaPath: '/fake/java\0bad', auth: LAUNCH_AUTH }))
      .toThrow(/Java 路径无效/);
    expect(mockSpawn).not.toHaveBeenCalled();
  });

  it('spawn 抛错或无 PID 时不泄漏凭据且不留僵尸记录', () => {
    mockSpawn.mockImplementationOnce(() => { throw new Error(`ENOENT ${MC_ACCESS}`); });
    expect(() => launcher.launch({ instance: INSTANCE, javaPath: '/fake/java', auth: LAUNCH_AUTH }))
      .toThrow(/无法启动 Java 进程/);
    expect(readDiskLogs()).not.toContain(MC_ACCESS);
    expect(launcher.isRunning(INSTANCE.id)).toBe(false);

    const noPid = new FakeChild();
    noPid.pid = 0 as unknown as number;
    mockSpawn.mockReturnValueOnce(noPid as unknown as ChildProcess);
    expect(() => launcher.launch({ instance: INSTANCE, javaPath: '/fake/java', auth: LAUNCH_AUTH }))
      .toThrow('无法启动 Java 进程');
    expect(launcher.isRunning(INSTANCE.id)).toBe(false);
  });
});
