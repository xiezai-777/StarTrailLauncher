import { afterEach, describe, expect, it, vi } from 'vitest';
import axios from 'axios';
import fs from 'node:fs';
import path from 'node:path';

const ipcState = vi.hoisted(() => ({
  handlers: new Map<string, (event: unknown, payload?: unknown) => unknown>(),
  externalOpened: [] as string[],
  resolveReady: null as (() => void) | null,
  appListeners: new Map<string, (...args: unknown[]) => void>(),
  warnings: [] as unknown[],
}));

vi.mock('electron', () => ({
  app: {
    requestSingleInstanceLock: () => true,
    isPackaged: false,
    getAppPath: () => process.cwd(),
    getPath: () => process.cwd(),
    on: (event: string, cb: (...args: unknown[]) => void) => { ipcState.appListeners.set(event, cb); },
    whenReady: () => new Promise<void>((resolve) => { ipcState.resolveReady = resolve; }),
    quit: vi.fn(),
  },
  BrowserWindow: class {
    static getAllWindows() { return []; }
    once() { /* no-op in mock */ }
    on() { /* no-op in mock */ }
    loadURL() { /* no-op in mock */ }
    loadFile() { /* no-op in mock */ }
    isMinimized() { return false; }
    restore() { /* no-op in mock */ }
    focus() { /* no-op in mock */ }
    webContents = { setWindowOpenHandler: () => {}, send: () => {} };
  },
  session: { defaultSession: { webRequest: { onHeadersReceived: vi.fn() } } },
  shell: {
    openExternal: async (url: string) => { ipcState.externalOpened.push(url); },
    openPath: async () => '',
  },
  dialog: {},
  safeStorage: { isEncryptionAvailable: () => false },
  ipcMain: {
    handle: (channel: string, fn: (event: unknown, payload?: unknown) => unknown) => {
      ipcState.handlers.set(channel, fn);
    },
  },
}));

vi.mock('axios', async () => {
  const actual = await vi.importActual<typeof import('axios')>('axios');
  const post = vi.fn();
  const get = vi.fn();
  return {
    ...actual,
    post,
    get,
    default: { ...actual.default, post, get, isAxiosError: actual.default.isAxiosError },
  };
});

const mockPost = vi.mocked(axios.post);
const mockGet = vi.mocked(axios.get);

// Synthetic fixtures only; never real client IDs, codes or tokens.
const FAKE_CLIENT_ID = '00000000-0000-4000-8000-000000000000';
const NEXT_CLIENT_ID = '11111111-1111-4111-8111-111111111111';
const DEVICE_CODE = 'fake-device-code-0123456789';
const MS_ACCESS = 'fake-ms-access-0123456789abcdef';
const MS_REFRESH = 'fake-ms-refresh-0123456789abcdef';
const XBL_TOKEN = 'fake-xbl-token-0123456789abcdef';
const XSTS_TOKEN = 'fake-xsts-token-0123456789abcdef';
const MC_ACCESS = 'fake-mc-access-0123456789abcdef';
const UHS = 'fake-uhs-user-1';
const XUID = '2533274800000001';
const UUID = '12345678-1234-4321-8234-123456789abc';

const DEVICODE_URL = 'https://login.microsoftonline.com/consumers/oauth2/v2.0/devicecode';
const TOKEN_URL = 'https://login.microsoftonline.com/consumers/oauth2/v2.0/token';
const XBL_URL = 'https://user.auth.xboxlive.com/user/authenticate';
const XSTS_URL = 'https://xsts.auth.xboxlive.com/xsts/authorize';
const MC_LOGIN_URL = 'https://api.minecraftservices.com/authentication/login_with_xbox';
const ENTITLEMENTS_URL = 'https://api.minecraftservices.com/entitlements/mcstore';
const PROFILE_URL = 'https://api.minecraftservices.com/minecraft/profile';

type Reply = { status: number; data?: unknown; error?: unknown };
type Replies = Record<string, Reply | ((body: any) => Reply | Promise<Reply>)>;

let replies: Replies;
let postCalls: Array<{ url: string; body?: any }>;

function installHttpMock(overrides: Replies = {}): void {
  replies = {
    [DEVICODE_URL]: { status: 200, data: {
      device_code: DEVICE_CODE, user_code: 'ABCD-EFGH',
      verification_uri: 'https://microsoft.com/devicelogin', expires_in: 900, interval: 3,
    } },
    [TOKEN_URL]: { status: 200, data: { access_token: MS_ACCESS, refresh_token: MS_REFRESH, expires_in: 3600 } },
    [XBL_URL]: { status: 200, data: { Token: XBL_TOKEN, DisplayClaims: { xui: [{ uhs: UHS, xid: XUID }] } } },
    [XSTS_URL]: { status: 200, data: { Token: XSTS_TOKEN, DisplayClaims: { xui: [{ uhs: UHS, xid: XUID }] } } },
    [MC_LOGIN_URL]: { status: 200, data: { access_token: MC_ACCESS, expires_in: 7200 } },
    [ENTITLEMENTS_URL]: { status: 200, data: { items: [{ name: 'product_minecraft' }] } },
    [PROFILE_URL]: { status: 200, data: { id: UUID, name: 'TestPlayer' } },
    ...overrides,
  };
  postCalls = [];
  mockPost.mockReset();
  mockGet.mockReset();
  mockPost.mockImplementation(async (url: any, body: any, config: any) => {
    const entry = { url: String(url), body };
    postCalls.push(entry);
    const handler = replies[entry.url];
    if (!handler) throw new Error(`Unexpected POST ${entry.url}`);
    const reply = typeof handler === 'function' ? await handler(body) : handler;
    if (reply.error) throw reply.error;
    return { status: reply.status, data: reply.data, headers: {}, config };
  });
  mockGet.mockImplementation(async (url: any, config: any) => {
    const handler = replies[String(url)];
    if (!handler) throw new Error(`Unexpected GET ${url}`);
    const reply = typeof handler === 'function' ? await handler(undefined) : handler;
    if (reply.error) throw reply.error;
    return { status: reply.status, data: reply.data, headers: {}, config };
  });
}

const TMP = path.join(process.cwd(), 'tests', '.tmp', 'auth-ipc');
fs.rmSync(TMP, { recursive: true, force: true });
fs.mkdirSync(TMP, { recursive: true });

const { Store } = await import('../src/main/config');
const { TaskManager } = await import('../src/main/tasks');
const { registerIpc } = await import('../src/main/ipc');
const { IpcChannels } = await import('../src/shared/ipc');
await import('../src/main/index');

const store = new Store(path.join(TMP, 'data'));
registerIpc({
  store,
  tasks: new TaskManager(),
  launcher: { isRunning: () => false } as any,
  cf: {} as any,
  modrinth: {} as any,
  discovery: {} as any,
  getWindow: () => null,
});

const invoke = (channel: string, payload?: unknown) => {
  const handler = ipcState.handlers.get(channel);
  if (!handler) throw new Error(`未注册 IPC 通道：${channel}`);
  return handler({}, payload) as Promise<any>;
};

const SEED_AUTH = {
  accessToken: MC_ACCESS,
  refreshToken: MS_REFRESH,
  username: 'ExistingPlayer',
  uuid: UUID,
  expiresAt: new Date(Date.now() + 3600_000).toISOString(),
};

async function settleWithFakeTimers<T>(promise: Promise<T>, stepMs = 3000, maxSteps = 5): Promise<T> {
  let result: { ok: true; value: T } | { ok: false; error: unknown } | undefined;
  promise.then((value) => { result = { ok: true, value }; }, (error) => { result = { ok: false, error }; });
  for (let i = 0; i < maxSteps && !result; i++) await vi.advanceTimersByTimeAsync(stepMs);
  if (!result) throw new Error('promise did not settle within fake timer budget');
  if (result.ok) return result.value;
  throw result.error;
}

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  ipcState.externalOpened.length = 0;
  store.clearAuth();
  store.updateSettings({ microsoftClientId: '' });
});

describe('auth 与主 IPC 整合（全 mock，不接触真实账号）', () => {
  it('authStartDevice 不提前清除旧账号，startDeviceCode 使旧 poll 失效；成功后才替换凭据', async () => {
    vi.useFakeTimers();
    installHttpMock();
    store.setAuth(SEED_AUTH);
    store.updateSettings({ microsoftClientId: FAKE_CLIENT_ID });

    const session = await invoke(IpcChannels.authStartDevice);
    expect(session.userCode).toBe('ABCD-EFGH');
    expect(session.verificationUri).toBe('https://microsoft.com/devicelogin');
    expect(store.getAuth()?.username).toBe('ExistingPlayer');

    // Starting another device session invalidates the old poll.
    const oldPoll = invoke(IpcChannels.authPollDevice);
    replies[DEVICODE_URL] = { status: 200, data: {
      device_code: 'fake-device-code-B-0123456789', user_code: 'IJKL-MNOP',
      verification_uri: 'https://microsoft.com/devicelogin', expires_in: 900, interval: 3,
    } };
    await invoke(IpcChannels.authStartDevice);
    await expect(oldPoll).rejects.toThrow(/会话已变更/);
    expect(store.getAuth()?.username).toBe('ExistingPlayer');

    const status = await settleWithFakeTimers(invoke(IpcChannels.authPollDevice));
    expect(status.signedIn).toBe(true);
    expect(status.username).toBe('TestPlayer');
    expect(store.getAuth()?.uuid).toBe(UUID);
    expect(postCalls.filter((c) => c.url === TOKEN_URL)).toHaveLength(1);
  });

  it('authLogout 调用 cancelDeviceCode 中止进行中的 poll 并清除本地凭据', async () => {
    vi.useFakeTimers();
    installHttpMock();
    store.setAuth(SEED_AUTH);
    store.updateSettings({ microsoftClientId: FAKE_CLIENT_ID });
    await invoke(IpcChannels.authStartDevice);
    const pending = invoke(IpcChannels.authPollDevice);

    const status = await invoke(IpcChannels.authLogout);
    expect(status.signedIn).toBe(false);
    expect(store.getAuth()).toBeNull();
    await expect(pending).rejects.toThrow(/登录已取消/);
    expect(postCalls.filter((c) => c.url === TOKEN_URL)).toHaveLength(0);
  });

  it('Client ID 变更调用 cancelDeviceCode，旧设备码轮询不回写凭据', async () => {
    vi.useFakeTimers();
    installHttpMock();
    store.setAuth(SEED_AUTH);
    store.updateSettings({ microsoftClientId: FAKE_CLIENT_ID });
    await invoke(IpcChannels.authStartDevice);
    const pending = invoke(IpcChannels.authPollDevice);

    const next = await invoke(IpcChannels.appUpdateSettings, { microsoftClientId: NEXT_CLIENT_ID });
    expect(next.microsoftClientId).toBe(NEXT_CLIENT_ID);
    await expect(pending).rejects.toThrow(/登录已取消|会话已变更/);
    expect(store.getAuth()?.username).toBe('ExistingPlayer');
    expect(postCalls.filter((c) => c.url === TOKEN_URL)).toHaveLength(0);

    // Even if an in-flight token request resolves after cancellation, no new auth is persisted.
    await expect(invoke(IpcChannels.authPollDevice)).rejects.toThrow(/没有进行中的设备码/);
    expect(store.getAuth()?.username).toBe('ExistingPlayer');
  });

  it('index.ts 通过 auth 导出的 canonicalMsVerificationUrl 放行官方地址并拒绝其他地址', async () => {
    await vi.waitFor(() => expect(ipcState.resolveReady).not.toBeNull());
    ipcState.resolveReady?.();
    await vi.waitFor(() => expect(ipcState.handlers.has('app:openMsVerification')).toBe(true));

    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    expect(await invoke('app:openMsVerification', 'https://microsoft.com/devicelogin///?foo=bar')).toBe(true);
    expect(ipcState.externalOpened).toEqual(['https://microsoft.com/devicelogin?foo=bar']);

    ipcState.externalOpened.length = 0;
    for (const blocked of [
      'https://evil.example/devicelogin',
      'https://microsoft.com/devicelogin?token=fake',
      'http://microsoft.com/link',
      'https://login.microsoftonline.com/consumers/oauth2/v2.0/token',
      'not-a-url',
    ]) {
      expect(await invoke('app:openMsVerification', blocked)).toBe(false);
    }
    expect(ipcState.externalOpened).toEqual([]);
    expect(warn).toHaveBeenCalledTimes(5);

    // Guard against re-introducing a duplicated validator inside index.ts.
    const indexSource = fs.readFileSync(path.join(process.cwd(), 'src', 'main', 'index.ts'), 'utf8');
    expect(indexSource).toContain("import { canonicalMsVerificationUrl } from './mc/auth'");
    expect(indexSource).not.toContain('function canonicalMsVerificationUrl');
  });
});
