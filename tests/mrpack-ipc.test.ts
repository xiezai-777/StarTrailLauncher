import { beforeEach, describe, expect, it, vi } from 'vitest';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import yazl from 'yazl';

const ipcState = vi.hoisted(() => ({
  handlers: new Map<string, (event: unknown, payload?: unknown) => unknown>(),
  pickedPath: '',
  downloads: [] as Array<{ url: string; dest: string; allowedHosts?: readonly string[] }>,
  failUrl: '',
  hangUrl: '',
}));

vi.mock('electron', () => ({
  ipcMain: {
    handle: (channel: string, fn: (event: unknown, payload?: unknown) => unknown) => {
      ipcState.handlers.set(channel, fn);
    },
  },
  dialog: { showOpenDialog: async () => ({ canceled: false, filePaths: [ipcState.pickedPath] }) },
  shell: { openPath: async () => '' },
  safeStorage: { isEncryptionAvailable: () => false },
  app: { getPath: () => process.cwd() },
}));

// Offline HTTP boundary: createHttpMrpackDownloader calls downloadFile from ../http.
// Inject a deterministic local writer while leaving inspectMrpack/importMrpack real.
vi.mock('../src/main/http', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../src/main/http')>();
  return {
    ...actual,
    downloadFile: vi.fn(async (req: any) => {
      ipcState.downloads.push({ url: req.url, dest: req.dest, allowedHosts: req.allowedHosts });
      if (req.signal?.aborted) throw new Error('已取消');
      if (ipcState.hangUrl && req.url === ipcState.hangUrl) {
        await new Promise<void>((resolve, reject) => {
          const timer = setTimeout(() => resolve(), 60_000);
          req.signal?.addEventListener('abort', () => { clearTimeout(timer); reject(new Error('已取消')); }, { once: true });
        });
      }
      if (ipcState.failUrl && req.url === ipcState.failUrl) throw new Error('模拟下载失败 https://cdn.modrinth.com/x?token=SECRET');
      const payload = PAYLOADS_BY_URL.get(req.url);
      if (!payload) throw new Error(`unexpected download url: ${req.url}`);
      if (req.allowedHosts && !req.allowedHosts.includes(new URL(req.url).hostname)) {
        throw new Error('host not allowed');
      }
      fs.writeFileSync(req.dest, payload);
      req.onProgress?.(payload.length, payload.length);
    }),
  };
});

const TMP = path.join(process.cwd(), 'tests', '.tmp', 'mrpack-ipc');
fs.rmSync(TMP, { recursive: true, force: true });
fs.mkdirSync(TMP, { recursive: true });

const REQ_URL = 'https://cdn.modrinth.com/data/x/versions/y/required.jar';
const OPT_URL = 'https://cdn.modrinth.com/data/x/versions/y/optional.jar';
const SERVER_URL = 'https://cdn.modrinth.com/data/x/versions/y/server.jar';
const REQ_PAYLOAD = Buffer.from('required-mod-payload');
const OPT_PAYLOAD = Buffer.from('optional-mod-payload');
const SERVER_PAYLOAD = Buffer.from('server-only-payload');
const PAYLOADS_BY_URL = new Map<string, Buffer>([
  [REQ_URL, REQ_PAYLOAD],
  [OPT_URL, OPT_PAYLOAD],
  [SERVER_URL, SERVER_PAYLOAD],
]);

function hashes(buf: Buffer) {
  return { sha1: crypto.createHash('sha1').update(buf).digest('hex'), sha512: crypto.createHash('sha512').update(buf).digest('hex') };
}

const INDEX = {
  formatVersion: 1,
  game: 'minecraft',
  versionId: '1.20.1',
  name: 'MRPack IPC 测试',
  summary: '用于 IPC 集成测试',
  dependencies: { minecraft: '1.20.1', 'fabric-loader': '0.15.0' },
  files: [
    { path: 'mods/required.jar', hashes: hashes(REQ_PAYLOAD), fileSize: REQ_PAYLOAD.length, downloads: [REQ_URL] },
    { path: 'mods/optional.jar', hashes: hashes(OPT_PAYLOAD), fileSize: OPT_PAYLOAD.length, env: { client: 'optional', server: 'optional' }, downloads: [OPT_URL] },
    { path: 'mods/server.jar', hashes: hashes(SERVER_PAYLOAD), fileSize: SERVER_PAYLOAD.length, env: { client: 'unsupported', server: 'required' }, downloads: [SERVER_URL] },
  ],
};

async function makeMrpack(file: string, overrides: Array<[string, string]> = []): Promise<void> {
  const zip = new yazl.ZipFile();
  zip.addBuffer(Buffer.from(JSON.stringify(INDEX)), 'modrinth.index.json');
  for (const [name, content] of overrides) zip.addBuffer(Buffer.from(content), name);
  zip.end();
  await new Promise<void>((resolve, reject) => {
    const out = fs.createWriteStream(file);
    zip.outputStream.pipe(out);
    out.on('finish', resolve);
    out.on('error', reject);
  });
}

const { Store } = await import('../src/main/config');
const { TaskManager } = await import('../src/main/tasks');
const { registerIpc } = await import('../src/main/ipc');
const { IpcChannels } = await import('../src/shared/ipc');
import type { TaskInfo } from '../src/shared/types';

const invoke = (channel: string, payload?: unknown) => {
  const handler = ipcState.handlers.get(channel);
  if (!handler) throw new Error(`未注册 IPC 通道：${channel}`);
  return handler({}, payload) as Promise<any>;
};

async function waitForTask(tasks: TaskManager, id: string): Promise<TaskInfo> {
  for (let i = 0; i < 300; i++) {
    const t = tasks.get(id);
    if (t && ['done', 'error', 'cancelled'].includes(t.status)) return t;
    await new Promise((r) => setTimeout(r, 10));
  }
  throw new Error('任务未在预期时间内结束');
}

function setup(name: string) {
  const dir = path.join(TMP, name);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
  const store = new Store(path.join(dir, 'data'));
  const tasks = new TaskManager();
  const cf = { search: vi.fn(), getFiles: vi.fn(), downloadTo: vi.fn() };
  registerIpc({
    store,
    tasks,
    launcher: { isRunning: () => false } as any,
    cf: cf as any,
    modrinth: {} as any,
    discovery: {} as any,
    getWindow: () => null,
  });
  return { dir, store, tasks, cf };
}

beforeEach(() => {
  delete process.env.CURSEFORGE_API_KEY;
  ipcState.downloads.length = 0;
  ipcState.failUrl = '';
  ipcState.hangUrl = '';
});

describe('Modrinth .mrpack 主 IPC 集成（离线 mock 下载，不触碰 CF key）', () => {
  it('pickMrpack 离线预检返回确认信息且零下载、零 CF 请求', async () => {
    const { cf } = setup('pick');
    const zip = path.join(TMP, 'pick.mrpack');
    await makeMrpack(zip, [
      ['overrides/config/options.txt', 'key:value'],
      ['client-overrides/config/client.txt', 'client-only'],
      ['server-overrides/config/server.txt', 'server-only'],
    ]);
    ipcState.pickedPath = zip;

    const summary = await invoke(IpcChannels.modrinthPickMrpack);
    expect(summary).toMatchObject({
      fileName: 'pick.mrpack',
      name: 'MRPack IPC 测试',
      versionId: '1.20.1',
      loader: 'fabric',
      loaderVersion: '0.15.0',
      requiredFiles: 1,
      requiredBytes: REQ_PAYLOAD.length,
      overrides: 2,
      skippedFiles: 1,
      ignoredServerEntries: 1,
    });
    expect(summary.token).toMatch(/^[a-f0-9]{32}$/);
    expect(summary.optionalFiles).toEqual([{ path: 'mods/optional.jar', fileSize: OPT_PAYLOAD.length }]);
    expect(summary.filePath).toBeUndefined();
    expect(ipcState.downloads).toEqual([]);
    expect(cf.search).not.toHaveBeenCalled();
    expect(cf.downloadTo).not.toHaveBeenCalled();
  });

  it('默认不下载 optional，导入后实例独立且标示待安装；可安装版本/loader', async () => {
    const { dir, store, tasks, cf } = setup('default');
    const zip = path.join(TMP, 'default.mrpack');
    await makeMrpack(zip, [
      ['overrides/config/options.txt', 'key:value'],
      ['client-overrides/options.txt', 'client-wins'],
    ]);
    ipcState.pickedPath = zip;
    const summary = await invoke(IpcChannels.modrinthPickMrpack);

    const messages: string[] = [];
    tasks.on('update', (t) => messages.push(t.message));
    const task = await invoke(IpcChannels.modrinthImportMrpack, { token: summary.token });
    const result = await waitForTask(tasks, task.id);
    expect(result.status).toBe('done');
    // TaskManager replaces the terminal message with '完成'; the pending-version
    // notice is emitted while the import finishes.
    expect(messages.some((m) => m.includes('待安装'))).toBe(true);

    const inst = store.getInstances();
    expect(inst).toHaveLength(1);
    expect(inst[0]).toMatchObject({
      versionId: '1.20.1',
      loader: 'fabric',
      loaderVersion: '0.15.0',
      gameDirMode: 'isolated',
      modpack: {
        source: 'modrinth',
        name: 'MRPack IPC 测试',
        version: '1.20.1',
        requiredFiles: [],
        mrpack: { gameVersion: '1.20.1', requiredFiles: 1, optionalInstalled: [], skippedFiles: 1, appliedOverrides: 2 },
      },
    });
    const game = path.join(store.roots.instances, inst[0].id, 'game');
    expect(fs.readFileSync(path.join(game, 'mods', 'required.jar'))).toEqual(REQ_PAYLOAD);
    expect(fs.existsSync(path.join(game, 'mods', 'optional.jar'))).toBe(false);
    expect(fs.existsSync(path.join(game, 'mods', 'server.jar'))).toBe(false);
    expect(fs.readFileSync(path.join(game, 'config', 'options.txt'), 'utf8')).toBe('key:value');
    expect(fs.readFileSync(path.join(game, 'options.txt'), 'utf8')).toBe('client-wins');
    expect(ipcState.downloads.map((d) => d.url)).toEqual([REQ_URL]);
    expect(fs.readdirSync(path.dirname(game)).some((n) => n.startsWith('.mrpack-stage-'))).toBe(false);

    // Modrinth instance must never trigger CurseForge downloads without a key.
    expect(cf.downloadTo).not.toHaveBeenCalled();
    await expect(invoke('modpack:downloadMods', { id: inst[0].id })).rejects.toThrow(/没有关联的 CurseForge 模组列表/);
    expect(cf.downloadTo).not.toHaveBeenCalled();
    expect(dir).toBeTruthy();
  });

  it('显式勾选可选路径时安装该文件并记录 optionalInstalled', async () => {
    const { store, tasks } = setup('with-optional');
    const zip = path.join(TMP, 'with-optional.mrpack');
    await makeMrpack(zip);
    ipcState.pickedPath = zip;
    const summary = await invoke(IpcChannels.modrinthPickMrpack);
    const task = await invoke(IpcChannels.modrinthImportMrpack, {
      token: summary.token,
      name: '自定义名称',
      selectedOptionalPaths: ['mods/optional.jar'],
    });
    expect((await waitForTask(tasks, task.id)).status).toBe('done');
    const inst = store.getInstances()[0];
    expect(inst.name).toBe('自定义名称');
    expect(inst.modpack?.mrpack?.optionalInstalled).toEqual(['mods/optional.jar']);
    expect(fs.readFileSync(path.join(store.roots.instances, inst.id, 'game', 'mods', 'optional.jar'))).toEqual(OPT_PAYLOAD);
    expect(ipcState.downloads.map((d) => d.url)).toEqual([REQ_URL, OPT_URL]);
  });

  it('拒绝无效 token 或未知可选路径，不创建实例目录', async () => {
    const { store, tasks, cf } = setup('invalid');
    const zip = path.join(TMP, 'invalid.mrpack');
    await makeMrpack(zip);
    ipcState.pickedPath = zip;
    const summary = await invoke(IpcChannels.modrinthPickMrpack);

    await expect(invoke(IpcChannels.modrinthImportMrpack, { token: '0'.repeat(32) })).rejects.toThrow(/选择已失效/);
    const task = await invoke(IpcChannels.modrinthImportMrpack, {
      token: summary.token,
      selectedOptionalPaths: ['../escape.jar'],
    });
    const result = await waitForTask(tasks, task.id);
    expect(result.status).toBe('error');
    expect(result.error).toContain('未知的可选文件路径');
    expect(store.getInstances()).toEqual([]);
    expect(fs.readdirSync(store.roots.instances)).toEqual([]);
    expect(cf.downloadTo).not.toHaveBeenCalled();
  });

  it('导入失败时完整回滚实例目录与 staging', async () => {
    const { dir, store, tasks } = setup('rollback');
    const zip = path.join(TMP, 'rollback.mrpack');
    await makeMrpack(zip);
    ipcState.pickedPath = zip;
    ipcState.failUrl = REQ_URL;
    const summary = await invoke(IpcChannels.modrinthPickMrpack);
    const task = await invoke(IpcChannels.modrinthImportMrpack, { token: summary.token });
    const result = await waitForTask(tasks, task.id);
    expect(result.status).toBe('error');
    expect(result.error).toContain('模拟下载失败');
    expect(result.error).not.toContain('SECRET');
    expect(store.getInstances()).toEqual([]);
    expect(fs.readdirSync(store.roots.instances)).toEqual([]);
    expect(fs.readdirSync(dir).some((n) => n.startsWith('.mrpack-stage-'))).toBe(false);
  });

  it('取消正在下载的任务时回滚且不保存实例', async () => {
    const { store, tasks } = setup('cancel');
    const zip = path.join(TMP, 'cancel.mrpack');
    await makeMrpack(zip);
    ipcState.pickedPath = zip;
    ipcState.hangUrl = REQ_URL;
    const summary = await invoke(IpcChannels.modrinthPickMrpack);
    const task = await invoke(IpcChannels.modrinthImportMrpack, { token: summary.token });
    await vi.waitFor(() => expect(ipcState.downloads.some((d) => d.url === REQ_URL)).toBe(true));
    expect(tasks.cancel(task.id)).toBe(true);
    const result = await waitForTask(tasks, task.id);
    expect(result.status).toBe('cancelled');
    // Rollback runs asynchronously after the abort signal; wait for cleanup to settle.
    await vi.waitFor(() => expect(fs.readdirSync(store.roots.instances)).toEqual([]));
    expect(store.getInstances()).toEqual([]);
  });
});
