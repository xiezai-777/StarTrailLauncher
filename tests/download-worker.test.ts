import { describe, expect, it, beforeEach, vi } from 'vitest';
import fs from 'node:fs';
import path from 'node:path';
import yazl from 'yazl';

const ipcState = vi.hoisted(() => ({
  handlers: new Map<string, (event: unknown, payload?: unknown) => unknown>(),
  zipPath: '',
}));

vi.mock('electron', () => ({
  ipcMain: {
    handle: (channel: string, fn: (event: unknown, payload?: unknown) => unknown) => {
      ipcState.handlers.set(channel, fn);
    },
  },
  dialog: {
    showOpenDialog: async () => ({ canceled: false, filePaths: [ipcState.zipPath] }),
  },
  shell: { openPath: async () => '' },
  safeStorage: { isEncryptionAvailable: () => false },
  app: { getPath: () => process.cwd() },
}));

vi.mock('../src/main/cf/import', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../src/main/cf/import')>();
  return { ...actual, importModpackZip: vi.fn(actual.importModpackZip) };
});

const { Store } = await import('../src/main/config');
const { TaskManager } = await import('../src/main/tasks');
const { registerIpc } = await import('../src/main/ipc');
const { importModpackZip } = await import('../src/main/cf/import');
const actualImport = await vi.importActual<typeof import('../src/main/cf/import')>('../src/main/cf/import');
import type { TaskInfo } from '../src/shared/types';

const TMP = path.join(process.cwd(), 'tests', '.tmp', 'download-worker');
fs.rmSync(TMP, { recursive: true, force: true });
fs.mkdirSync(TMP, { recursive: true });

const FAKE_TEST_KEY = 'CF_TEST_ONLY_REDACT_1234567890';

const manifest = {
  manifestType: 'minecraftModpack',
  manifestVersion: 1,
  name: '下载审查测试包',
  version: '1.0.0',
  author: 'Tester',
  minecraft: { version: '1.20.1', modLoaders: [{ id: 'fabric-0.15.0', primary: true }] },
  files: [{ projectID: 12345, fileID: 67890, required: true }],
};

async function makeZip(file: string, entries: Array<{ name: string; content: string }>): Promise<void> {
  const zip = new yazl.ZipFile();
  for (const e of entries) zip.addBuffer(Buffer.from(e.content), e.name);
  zip.end();
  await new Promise<void>((resolve, reject) => {
    const out = fs.createWriteStream(file);
    zip.outputStream.pipe(out);
    out.on('finish', resolve);
    out.on('error', reject);
  });
}

async function waitForTask(tasks: TaskManager, id: string): Promise<TaskInfo> {
  for (let i = 0; i < 200; i++) {
    const t = tasks.get(id);
    if (t && (t.status === 'done' || t.status === 'error' || t.status === 'cancelled')) return t;
    await new Promise((r) => setTimeout(r, 10));
  }
  throw new Error('任务未在预期时间内结束（可能存在未关闭的 ZIP/流）');
}

const invoke = (channel: string, payload?: unknown) => {
  const handler = ipcState.handlers.get(channel);
  if (!handler) throw new Error(`未注册 IPC 通道：${channel}`);
  return handler({}, payload) as Promise<any>;
};

function setup(name: string, cfOverrides: Record<string, unknown> = {}) {
  const dir = path.join(TMP, name);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
  const store = new Store(path.join(dir, 'data'));
  const tasks = new TaskManager();
  const cf = {
    downloadTo: vi.fn(() => ({ id: 't_cf', kind: 'mod', title: 'cf', status: 'queued' })),
    search: vi.fn(async () => ({ items: [], pagination: { page: 0, pageSize: 20, totalItems: 0, totalPages: 0 } })),
    ...cfOverrides,
  };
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

describe('下载 worker 审查：manifest 限额、密钥脱敏与回滚', () => {
  beforeEach(() => {
    vi.mocked(importModpackZip).mockImplementation(actualImport.importModpackZip);
    delete process.env.CURSEFORGE_API_KEY;
  });

  it('manifest 超过字节上限时拒绝，关闭 zip/stream 并回滚新建的游戏目录', async () => {
    const { dir, store, tasks } = setup('oversize-manifest');
    const zip = path.join(dir, 'oversize.zip');
    await makeZip(zip, [
      { name: 'manifest.json', content: JSON.stringify({ ...manifest, author: 'A'.repeat(5 * 1024 * 1024) }) },
      { name: 'overrides/config/options.txt', content: 'key:value' },
    ]);
    ipcState.zipPath = zip;

    const task = await invoke('modpack:pickImport');
    const result = await waitForTask(tasks, task.id);
    expect(result.status).toBe('error');
    expect(result.error).toContain('manifest.json 过大');
    expect(store.getInstances()).toEqual([]);
    expect(fs.readdirSync(store.roots.instances)).toEqual([]);
    // On Windows an open ZIP handle prevents rename; success here proves the handle was closed.
    const renamed = path.join(dir, 'oversize.closed.zip');
    fs.renameSync(zip, renamed);
    expect(fs.existsSync(renamed)).toBe(true);
  });

  it('取消导入任务时不新建实例且可释放 ZIP 文件', async () => {
    const { dir, store, tasks } = setup('cancelled-import');
    const zip = path.join(dir, 'valid.zip');
    await makeZip(zip, [
      { name: 'manifest.json', content: JSON.stringify(manifest) },
      { name: 'overrides/config/options.txt', content: 'key:value' },
    ]);
    ipcState.zipPath = zip;

    const task = await invoke('modpack:pickImport');
    expect(tasks.cancel(task.id)).toBe(true);
    const result = await waitForTask(tasks, task.id);
    expect(result.status).toBe('cancelled');
    expect(store.getInstances()).toEqual([]);
    expect(fs.readdirSync(store.roots.instances)).toEqual([]);
    fs.renameSync(zip, path.join(dir, 'valid.closed.zip'));
  });

  it('合法整合包成功导入并创建实例', async () => {
    const { dir, store, tasks } = setup('valid-import');
    const zip = path.join(dir, 'good.zip');
    await makeZip(zip, [
      { name: 'manifest.json', content: JSON.stringify(manifest) },
      { name: 'overrides/config/options.txt', content: 'key:value' },
    ]);
    ipcState.zipPath = zip;

    const task = await invoke('modpack:pickImport');
    const result = await waitForTask(tasks, task.id);
    expect(result.status).toBe('done');
    expect(store.getInstances()).toHaveLength(1);
    const inst = store.getInstances()[0];
    expect(inst.name).toBe('下载审查测试包 1.0.0');
    expect(inst.modpack?.requiredFiles).toHaveLength(1);
    expect(fs.readFileSync(path.join(store.roots.instances, inst.id, 'game', 'config', 'options.txt'), 'utf8'))
      .toBe('key:value');
  });

  it('解压失败时仅回滚新建实例目录，不误删已有实例与共享数据', async () => {
    const { dir, store, tasks } = setup('rollback-import', {
      search: vi.fn(async () => { throw new Error(`x-api-key: ${FAKE_TEST_KEY} 无效`); }),
    });
    store.setCFKey(FAKE_TEST_KEY);
    const existing = {
      id: 'i_keep',
      name: '已有实例',
      versionId: '1.20.1',
      loader: 'vanilla' as const,
      gameDirMode: 'isolated' as const,
      memoryMb: 2048,
      windowWidth: 1280,
      windowHeight: 720,
      fullscreen: false,
      jvmArgs: '',
      accent: '#5ec8c8',
      createdAt: '2026-01-01T00:00:00.000Z',
      updatedAt: '2026-01-01T00:00:00.000Z',
    };
    store.saveInstances([existing]);
    const existingGame = path.join(store.roots.instances, 'i_keep', 'game');
    fs.mkdirSync(existingGame, { recursive: true });
    fs.writeFileSync(path.join(existingGame, 'keep.txt'), 'keep');
    fs.mkdirSync(path.join(store.roots.data, 'mods'), { recursive: true });
    fs.writeFileSync(path.join(store.roots.data, 'mods', 'shared.jar'), 'shared');

    const zip = path.join(dir, 'fail.zip');
    await makeZip(zip, [
      { name: 'manifest.json', content: JSON.stringify(manifest) },
      { name: 'overrides/config/options.txt', content: 'key:value' },
    ]);
    ipcState.zipPath = zip;
    vi.mocked(importModpackZip).mockImplementationOnce(async (zipPath, gameDir) => {
      fs.writeFileSync(path.join(gameDir, 'partial.txt'), 'partial');
      throw new Error(`解压失败：x-api-key=${FAKE_TEST_KEY} 被拒绝`);
    });

    const task = await invoke('modpack:pickImport');
    const result = await waitForTask(tasks, task.id);
    expect(result.status).toBe('error');
    // Secret is redacted in both IPC and task error surfaces.
    expect(result.error).not.toContain(FAKE_TEST_KEY);
    expect(result.error).toContain('<REDACTED>');
    await expect(invoke('cf:search', { source: 'curseforge' })).rejects.toMatchObject({
      message: expect.not.stringContaining(FAKE_TEST_KEY),
    });
    expect(store.getInstances().map((i) => i.id)).toEqual(['i_keep']);
    expect(fs.readdirSync(store.roots.instances)).toEqual(['i_keep']);
    expect(fs.readFileSync(path.join(existingGame, 'keep.txt'), 'utf8')).toBe('keep');
    expect(fs.readFileSync(path.join(store.roots.data, 'mods', 'shared.jar'), 'utf8')).toBe('shared');
  });

  it('占位符 CF key 在 modpack:downloadMods 发请求前拒绝', async () => {
    const { store, cf, tasks } = setup('placeholder-key');
    store.saveInstances([{
      id: 'i_pack',
      name: '整合包实例',
      versionId: '1.20.1',
      loader: 'fabric' as const,
      gameDirMode: 'isolated' as const,
      memoryMb: 2048,
      windowWidth: 1280,
      windowHeight: 720,
      fullscreen: false,
      jvmArgs: '',
      accent: '#5ec8c8',
      createdAt: '2026-01-01T00:00:00.000Z',
      updatedAt: '2026-01-01T00:00:00.000Z',
      modpack: { name: 'pack', version: '1', requiredFiles: [{ projectID: 1, fileID: 2 }] },
    }]);
    process.env.CURSEFORGE_API_KEY = 'YOUR_CURSEFORGE_API_KEY_FAKE';
    try {
      await expect(invoke('modpack:downloadMods', { id: 'i_pack' }))
        .rejects.toThrow(/尚未配置 CurseForge API key|占位符/);
      expect(cf.downloadTo).not.toHaveBeenCalled();
      expect(tasks.list()).toEqual([]);
    } finally {
      delete process.env.CURSEFORGE_API_KEY;
    }
  });
});
