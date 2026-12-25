import { afterEach, describe, expect, it, vi } from 'vitest';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { Readable } from 'node:stream';
import axios, { type AxiosRequestConfig } from 'axios';
import { CURSEFORGE_API } from '../src/shared/constants';
import type { ModrinthVersion } from '../src/shared/types';
import type { Store } from '../src/main/config';
import { initRoots } from '../src/main/paths';
import { TaskManager } from '../src/main/tasks';
import { CurseForgeClient } from '../src/main/cf/client';
import { ModrinthClient, validateModrinthDownloadUrl } from '../src/main/modrinth/client';

const TMP = path.join(process.cwd(), 'tests', '.tmp', 'cf-modrinth-client');
fs.rmSync(TMP, { recursive: true, force: true });
const roots = initRoots(path.join(TMP, 'data'));

const PAYLOAD = Buffer.from('mock-mod-bytes-for-client-tests-0123456789');
const PAYLOAD_SHA1 = crypto.createHash('sha1').update(PAYLOAD).digest('hex');
const FAKE_CF_KEY = 'MOCK_CF_KEY_0123456789abcdef';
const FAKE_SIGNED_QUERY = 'FAKE_SIGNED_QUERY_TOKEN';

type CapturedRequest = { url: string; headers: Record<string, unknown> };
let captured: CapturedRequest[] = [];

function fakeResponse(config: AxiosRequestConfig, data: unknown, status = 200): unknown {
  return { data, status, statusText: 'OK', headers: {}, config };
}

function mockAxiosRequests(handler: (config: AxiosRequestConfig) => unknown | Promise<unknown>): void {
  captured = [];
  vi.spyOn(axios, 'request').mockImplementation(async (config?: AxiosRequestConfig) => {
    const cfg = config ?? {};
    captured.push({
      url: String(cfg.url ?? ''),
      headers: (cfg.headers ?? {}) as Record<string, unknown>,
    });
    return handler(cfg) as never;
  });
}

async function waitForTask(tasks: TaskManager, id: string): Promise<void> {
  await vi.waitFor(() => {
    const t = tasks.get(id);
    expect(t?.status === 'done' || t?.status === 'error' || t?.status === 'cancelled').toBe(true);
  }, { timeout: 3000 });
}

afterEach(() => {
  vi.restoreAllMocks();
});

describe('CurseForge 客户端下载与授权', () => {
  const fakeStore = { getCFKey: () => FAKE_CF_KEY } as unknown as Store;

  it('下载时仅向 CF API 发送 x-api-key，不向 CDN 泄漏，且校验 SHA-1', async () => {
    mockAxiosRequests((cfg) => {
      const url = String(cfg.url ?? '');
      if (url === `${CURSEFORGE_API}/mods/files/4242`) {
        return fakeResponse(cfg, {
          data: {
            id: 4242, modId: 7, fileName: 'mock.jar', fileLength: PAYLOAD.length,
            hashes: [{ algo: 1, value: PAYLOAD_SHA1 }],
          },
        });
      }
      if (url === `${CURSEFORGE_API}/mods/files/4242/download-url`) {
        return fakeResponse(cfg, { data: `https://cdn.curseforge.example/mock.jar?apiKey=${FAKE_SIGNED_QUERY}` });
      }
      if (url.startsWith('https://cdn.curseforge.example/mock.jar')) {
        return fakeResponse(cfg, Readable.from([PAYLOAD]), 200);
      }
      throw new Error(`unexpected URL: ${url}`);
    });

    const tasks = new TaskManager();
    const client = new CurseForgeClient(fakeStore);
    const info = client.downloadTo(tasks, roots, {
      fileId: 4242, fileName: 'mock.jar', targetDir: 'mods',
    });
    await waitForTask(tasks, info.id);
    expect(tasks.get(info.id)?.status).toBe('done');
    expect(tasks.get(info.id)?.message).not.toContain(FAKE_SIGNED_QUERY);
    expect(fs.readFileSync(path.join(roots.downloads, 'mods', 'mock.jar'))).toEqual(PAYLOAD);

    const apiCalls = captured.filter((c) => c.url.startsWith(CURSEFORGE_API));
    expect(apiCalls.length).toBe(2);
    expect(apiCalls.every((c) => c.headers['x-api-key'] === FAKE_CF_KEY)).toBe(true);
    const cdnCall = captured.find((c) => c.url.startsWith('https://cdn.curseforge.example'));
    expect(cdnCall).toBeDefined();
    expect(cdnCall?.headers['x-api-key']).toBeUndefined();
  });

  it('下载地址为空或接口 403 时清晰报错，尊重作者分发授权', async () => {
    mockAxiosRequests((cfg) => {
      const url = String(cfg.url ?? '');
      if (url === `${CURSEFORGE_API}/mods/files/4243`) {
        return fakeResponse(cfg, { data: { id: 4243, fileName: 'blocked.jar' } });
      }
      if (url === `${CURSEFORGE_API}/mods/files/4243/download-url`) {
        return fakeResponse(cfg, { data: null });
      }
      throw new Error(`unexpected URL: ${url}`);
    });
    const tasks = new TaskManager();
    const info = new CurseForgeClient(fakeStore).downloadTo(tasks, roots, {
      fileId: 4243, fileName: 'blocked.jar', targetDir: 'mods',
    });
    await waitForTask(tasks, info.id);
    expect(tasks.get(info.id)?.status).toBe('error');
    expect(tasks.get(info.id)?.error).toMatch(/未返回|未授权/);
    expect(captured.some((c) => !c.url.startsWith(CURSEFORGE_API))).toBe(false);

    mockAxiosRequests((cfg) => {
      const url = String(cfg.url ?? '');
      if (url === `${CURSEFORGE_API}/mods/files/4244`) {
        return fakeResponse(cfg, { data: { id: 4244, fileName: 'restricted.jar' } });
      }
      if (url === `${CURSEFORGE_API}/mods/files/4244/download-url`) {
        return fakeResponse(cfg, { error: 'forbidden' }, 403);
      }
      throw new Error(`unexpected URL: ${url}`);
    });
    const restricted = new CurseForgeClient(fakeStore).downloadTo(tasks, roots, {
      fileId: 4244, fileName: 'restricted.jar', targetDir: 'mods',
    });
    await waitForTask(tasks, restricted.id);
    expect(tasks.get(restricted.id)?.error).toMatch(/作者未授权/);
    expect(tasks.get(restricted.id)?.error).not.toContain(FAKE_CF_KEY);
  });

  it('清理文件名中的路径穿越并拒绝不安全文件名', async () => {
    mockAxiosRequests((cfg) => {
      const url = String(cfg.url ?? '');
      if (url === `${CURSEFORGE_API}/mods/files/4245`) {
        return fakeResponse(cfg, { data: { id: 4245, fileName: 'safe.jar' } });
      }
      if (url === `${CURSEFORGE_API}/mods/files/4245/download-url`) {
        return fakeResponse(cfg, { data: 'https://cdn.curseforge.example/safe.jar' });
      }
      if (url.startsWith('https://cdn.curseforge.example/safe.jar')) {
        return fakeResponse(cfg, Readable.from([PAYLOAD]));
      }
      throw new Error(`unexpected URL: ${url}`);
    });
    const tasks = new TaskManager();
    const info = new CurseForgeClient(fakeStore).downloadTo(tasks, roots, {
      fileId: 4245, fileName: '../../escaped.jar', targetDir: 'mods',
    });
    await waitForTask(tasks, info.id);
    expect(tasks.get(info.id)?.status).toBe('done');
    expect(fs.existsSync(path.join(roots.downloads, 'mods', 'escaped.jar'))).toBe(true);
    expect(fs.existsSync(path.join(roots.downloads, 'escaped.jar'))).toBe(false);
  });
});

describe('Modrinth 客户端下载与校验', () => {
  const version = (overrides: Partial<ModrinthVersion> = {}): ModrinthVersion => ({
    id: 'v1',
    project_id: 'p1',
    name: 'Mock release',
    version_number: '1.0.0',
    game_versions: ['1.20.1'],
    loaders: ['fabric'],
    files: [{
      primary: true,
      filename: 'mock-mod.jar',
      url: 'https://cdn.modrinth.com/data/ABC/mock-mod.jar',
      size: PAYLOAD.length,
      hashes: { sha1: PAYLOAD_SHA1 },
    }],
    ...overrides,
  } as ModrinthVersion);

  it('校验官方 CDN 地址、SHA-1 并写入目标目录', async () => {
    mockAxiosRequests((cfg) => fakeResponse(cfg, Readable.from([PAYLOAD])));
    const tasks = new TaskManager();
    const info = new ModrinthClient().downloadTo(tasks, roots, {
      version: version(), targetDir: 'mods', instanceId: 'i_test',
    });
    await waitForTask(tasks, info.id);
    expect(tasks.get(info.id)?.status).toBe('done');
    expect(fs.readFileSync(path.join(roots.instances, 'i_test', 'game', 'mods', 'mock-mod.jar'))).toEqual(PAYLOAD);
  });

  it('拒绝非官方 CDN、缺失 SHA-1 与恶意文件名', () => {
    const client = new ModrinthClient();
    const tasks = new TaskManager();
    expect(() => validateModrinthDownloadUrl('http://cdn.modrinth.com/a.jar')).toThrow(/cdn.modrinth.com/);
    expect(() => client.downloadTo(tasks, roots, {
      version: version({ files: [{ ...version().files[0], url: 'https://evil.invalid/a.jar' }] }),
      targetDir: 'mods',
    })).toThrow(/cdn.modrinth.com/);
    expect(() => client.downloadTo(tasks, roots, {
      version: version({ files: [{ ...version().files[0], hashes: {} }] }),
      targetDir: 'mods',
    })).toThrow(/SHA-1/);
    expect(() => client.downloadTo(tasks, roots, {
      version: version({ files: [{ ...version().files[0], filename: '../../evil.jar' }] }),
      targetDir: 'mods',
    })).not.toThrow();
  });

  it('重定向到未允许主机时被阻止', async () => {
    vi.spyOn(axios, 'request').mockImplementation(async (config?: AxiosRequestConfig) => {
      const cfg = config ?? {};
      captured.push({ url: String(cfg.url ?? ''), headers: (cfg.headers ?? {}) as Record<string, unknown> });
      return {
        data: '',
        status: 302,
        statusText: 'Found',
        headers: { location: 'https://evil.invalid/hijack.jar' },
        config: cfg,
      } as never;
    });
    const tasks = new TaskManager();
    const info = new ModrinthClient().downloadTo(tasks, roots, {
      version: version(), targetDir: 'mods',
    });
    await waitForTask(tasks, info.id);
    expect(tasks.get(info.id)?.status).toBe('error');
    expect(tasks.get(info.id)?.error).toMatch(/不允许的主机/);
    expect(captured.filter((c) => c.url.startsWith('https://evil.invalid'))).toHaveLength(0);
  });
});
