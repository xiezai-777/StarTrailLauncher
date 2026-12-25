import { describe, expect, it, beforeEach, vi } from 'vitest';
import fs from 'node:fs';
import path from 'node:path';

const ipcState = vi.hoisted(() => ({
  handlers: new Map<string, (event: unknown, payload?: unknown) => unknown>(),
  opened: [] as string[],
  running: new Set<string>(),
}));

vi.mock('electron', () => ({
  ipcMain: {
    handle: (channel: string, fn: (event: unknown, payload?: unknown) => unknown) => {
      ipcState.handlers.set(channel, fn);
    },
  },
  dialog: {},
  shell: { openPath: async (p: string) => { ipcState.opened.push(p); return ''; } },
  safeStorage: { isEncryptionAvailable: () => false },
  app: { getPath: () => process.cwd() },
}));

const { Store } = await import('../src/main/config');
const { TaskManager } = await import('../src/main/tasks');
const { registerIpc } = await import('../src/main/ipc');
const { IpcChannels } = await import('../src/shared/ipc');
const { resolveWithin } = await import('../src/main/paths');
import type { Instance } from '../src/shared/types';

const TMP = path.join(process.cwd(), 'tests', '.tmp', 'path-containment');
fs.rmSync(TMP, { recursive: true, force: true });
fs.mkdirSync(TMP, { recursive: true });

// Windows CI often cannot create file symlinks without Developer Mode; probe once
// and explicitly skip those cases instead of faking success.
const FILE_SYMLINKS_SUPPORTED = (() => {
  const probe = path.join(TMP, 'symlink-probe');
  const target = path.join(TMP, 'symlink-probe-target');
  try {
    fs.writeFileSync(target, 'probe');
    fs.symlinkSync(target, probe, 'file');
    const ok = fs.lstatSync(probe).isSymbolicLink();
    fs.rmSync(probe, { force: true });
    return ok;
  } catch {
    return false;
  }
})();

function linkDir(target: string, linkPath: string): void {
  fs.mkdirSync(path.dirname(linkPath), { recursive: true });
  fs.symlinkSync(target, linkPath, process.platform === 'win32' ? 'junction' : 'dir');
}
function linkFile(target: string, linkPath: string): void {
  fs.mkdirSync(path.dirname(linkPath), { recursive: true });
  fs.symlinkSync(target, linkPath, 'file');
}
function replaceWithDirLink(target: string, linkPath: string): void {
  fs.rmSync(linkPath, { recursive: true, force: true });
  linkDir(target, linkPath);
}

const invoke = (channel: string, payload?: unknown) => {
  const handler = ipcState.handlers.get(channel);
  if (!handler) throw new Error(`未注册 IPC 通道：${channel}`);
  return handler({}, payload) as Promise<any>;
};

function fixture(name: string) {
  const dir = path.join(TMP, name);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
  const store = new Store(path.join(dir, 'data'));
  registerIpc({
    store,
    tasks: new TaskManager(),
    launcher: { isRunning: (id: string) => ipcState.running.has(id) } as any,
    cf: {} as any,
    modrinth: {} as any,
    discovery: {} as any,
    getWindow: () => null,
  });
  return { dir, store };
}

function seedInstance(store: Store, id: string, gameDirMode: 'isolated' | 'shared' = 'isolated'): Instance {
  const inst: Instance = {
    id,
    name: `实例 ${id}`,
    versionId: '1.21.4',
    loader: 'vanilla',
    gameDirMode,
    memoryMb: 2048,
    windowWidth: 1280,
    windowHeight: 720,
    fullscreen: false,
    jvmArgs: '',
    accent: '#5ec8c8',
    createdAt: '2026-01-01T00:00:00.000Z',
    updatedAt: '2026-01-01T00:00:00.000Z',
  };
  const list = store.getInstances().filter((i) => i.id !== id);
  list.push(inst);
  store.saveInstances(list);
  if (gameDirMode === 'isolated') {
    fs.mkdirSync(resolveWithin(store.roots.instances, id, 'game', 'mods'), { recursive: true });
  } else {
    fs.mkdirSync(resolveWithin(store.roots.data, 'mods'), { recursive: true });
  }
  return inst;
}

describe('实例路径符号链接 / junction 逃逸防护', () => {
  beforeEach(() => {
    ipcState.opened.length = 0;
    ipcState.running.clear();
  });

  it('平台符号链接能力报告', (ctx) => {
    if (!FILE_SYMLINKS_SUPPORTED) {
      ctx.skip('当前 Windows CI 不支持创建文件符号链接（需开发者模式/管理员权限），显式跳过文件 symlink 用例，未伪造成功');
      return;
    }
    expect(FILE_SYMLINKS_SUPPORTED).toBe(true);
  });

  it('实例根为指向外部真实文件的链接时，读取/写入/删除均被拒绝且外界完好', async () => {
    const { dir, store } = fixture('instance-root-link');
    const outside = path.join(dir, 'outside');
    fs.mkdirSync(path.join(outside, 'game', 'mods'), { recursive: true });
    const secret = path.join(outside, 'game', 'mods', 'outside.jar');
    fs.writeFileSync(secret, 'outside-secret-bytes');
    const inst = seedInstance(store, 'i_rootlink');
    replaceWithDirLink(outside, resolveWithin(store.roots.instances, inst.id));

    await expect(invoke(IpcChannels.instancesGetDirSummary, { id: inst.id })).rejects.toThrow(/符号链接|普通目录/);
    await expect(invoke(IpcChannels.instancesClone, { id: inst.id, name: '副本' })).rejects.toThrow();
    await expect(invoke(IpcChannels.modsList, { instanceId: inst.id })).rejects.toThrow(/符号链接/);
    await expect(invoke(IpcChannels.modsToggle, { id: inst.id, fileName: 'outside.jar', enabled: false }))
      .rejects.toThrow(/符号链接/);
    await expect(invoke(IpcChannels.modsDelete, { id: inst.id, fileName: 'outside.jar', confirm: true }))
      .rejects.toThrow(/符号链接/);
    await expect(invoke(IpcChannels.appOpenInstanceDir, { id: inst.id })).rejects.toThrow(/符号链接/);
    await expect(invoke(IpcChannels.instancesDelete, { id: inst.id, confirm: true, removeFiles: true }))
      .rejects.toThrow(/符号链接/);

    expect(ipcState.opened).toEqual([]);
    expect(fs.readFileSync(secret, 'utf8')).toBe('outside-secret-bytes');
    expect(fs.readdirSync(path.dirname(secret))).toEqual(['outside.jar']);
    expect(store.getInstances().map((i) => i.id)).toEqual(['i_rootlink']);
    expect(fs.readdirSync(store.roots.instances)).toEqual(['i_rootlink']);
  });

  it('整个 instances 根被替换成外部链接时拒绝读写', async () => {
    const { dir, store } = fixture('instances-root-link');
    const inst = seedInstance(store, 'i_rootfull');
    const outside = path.join(dir, 'outside');
    const outsideMods = path.join(outside, inst.id, 'game', 'mods');
    fs.mkdirSync(outsideMods, { recursive: true });
    const marker = path.join(outsideMods, 'outside.jar');
    fs.writeFileSync(marker, 'outside-marker');
    replaceWithDirLink(outside, store.roots.instances);
    await expect(invoke(IpcChannels.modsList, { instanceId: inst.id })).rejects.toThrow(/符号链接/);
    await expect(invoke(IpcChannels.instancesClone, { id: inst.id, name: '副本', copyGameFiles: true })).rejects.toThrow(/符号链接/);
    await expect(invoke(IpcChannels.modsDelete, { id: inst.id, fileName: 'outside.jar', confirm: true })).rejects.toThrow(/符号链接/);
    expect(fs.readFileSync(marker, 'utf8')).toBe('outside-marker');
    expect(fs.readdirSync(outside)).toEqual([inst.id]);
  });

  it('game 目录为指向外部的链接时，克隆与统计不读取外界且外界不被写入', async () => {
    const { dir, store } = fixture('game-link');
    const outside = path.join(dir, 'outside', 'game');
    fs.mkdirSync(path.join(outside, 'mods'), { recursive: true });
    const secret = path.join(outside, 'mods', 'outside.jar');
    fs.writeFileSync(secret, 'outside-game-bytes');
    const inst = seedInstance(store, 'i_gamelink');
    replaceWithDirLink(outside, resolveWithin(store.roots.instances, inst.id, 'game'));

    await expect(invoke(IpcChannels.instancesGetDirSummary, { id: inst.id })).rejects.toThrow(/符号链接|普通目录/);
    await expect(invoke(IpcChannels.instancesClone, { id: inst.id, name: '副本', copyGameFiles: true }))
      .rejects.toThrow();
    await expect(invoke(IpcChannels.modsList, { instanceId: inst.id })).rejects.toThrow(/符号链接/);
    await expect(invoke(IpcChannels.modsToggle, { id: inst.id, fileName: 'outside.jar', enabled: false }))
      .rejects.toThrow(/符号链接/);
    await expect(invoke(IpcChannels.modsDelete, { id: inst.id, fileName: 'outside.jar', confirm: true }))
      .rejects.toThrow(/符号链接/);
    await expect(invoke(IpcChannels.appOpenInstanceDir, { id: inst.id })).rejects.toThrow(/符号链接/);

    expect(fs.readFileSync(secret, 'utf8')).toBe('outside-game-bytes');
    expect(fs.readdirSync(path.dirname(secret))).toEqual(['outside.jar']);
    expect(store.getInstances()).toHaveLength(1);
  });

  it('mods 目录为指向外部的链接时，模组操作与下载目的路径均被拒绝', async () => {
    const { dir, store } = fixture('mods-link');
    const outsideMods = path.join(dir, 'outside', 'mods');
    fs.mkdirSync(outsideMods, { recursive: true });
    const secret = path.join(outsideMods, 'outside.jar');
    fs.writeFileSync(secret, 'outside-mods-bytes');
    const inst = seedInstance(store, 'i_modslink');
    replaceWithDirLink(outsideMods, resolveWithin(store.roots.instances, inst.id, 'game', 'mods'));

    // Summary skips symlink children instead of following them into outside data.
    const summary = await invoke(IpcChannels.instancesGetDirSummary, { id: inst.id });
    expect(summary.exists).toBe(true);
    expect(summary.fileCount).toBe(0);
    expect(summary.modCount).toBe(0);
    // Clone skips the symlinked mods directory instead of reading outside files.
    const cloned = await invoke(IpcChannels.instancesClone, { id: inst.id, name: '副本', copyGameFiles: true });
    const clonedMods = resolveWithin(store.roots.instances, cloned.id, 'game', 'mods');
    expect(fs.existsSync(clonedMods)).toBe(false); // symlink entry skipped, never dereferenced
    await expect(invoke(IpcChannels.modsList, { instanceId: inst.id })).rejects.toThrow(/符号链接/);
    await expect(invoke(IpcChannels.modsToggle, { id: inst.id, fileName: 'outside.jar', enabled: false }))
      .rejects.toThrow(/符号链接/);
    await expect(invoke(IpcChannels.modsDelete, { id: inst.id, fileName: 'outside.jar', confirm: true }))
      .rejects.toThrow(/符号链接/);
    await expect(invoke(IpcChannels.downloadFile, {
      source: 'modrinth',
      instanceId: inst.id,
      targetDir: 'mods',
      fileName: 'downloaded.jar',
      url: 'https://cdn.modrinth.com/data/x/versions/y/a.jar',
    })).rejects.toThrow(/符号链接/);
    await expect(invoke(IpcChannels.downloadFile, {
      source: 'curseforge',
      fileId: 123,
      instanceId: inst.id,
      targetDir: 'mods',
      fileName: 'cf.jar',
    })).rejects.toThrow(/符号链接/);

    expect(fs.readFileSync(secret, 'utf8')).toBe('outside-mods-bytes');
    expect(fs.readdirSync(outsideMods)).toEqual(['outside.jar']);
  });

  it('共享模式只接受 roots.data/mods，链接到外部时拒绝读写删', async () => {
    const { dir, store } = fixture('shared-mods-link');
    const outsideMods = path.join(dir, 'outside', 'mods');
    fs.mkdirSync(outsideMods, { recursive: true });
    const secret = path.join(outsideMods, 'shared.jar');
    fs.writeFileSync(secret, 'shared-outside-bytes');
    const inst = seedInstance(store, 'i_sharedlink', 'shared');
    replaceWithDirLink(outsideMods, resolveWithin(store.roots.data, 'mods'));

    await expect(invoke(IpcChannels.modsList, { instanceId: inst.id })).rejects.toThrow(/符号链接/);
    await expect(invoke(IpcChannels.modsToggle, { id: inst.id, fileName: 'shared.jar', enabled: false }))
      .rejects.toThrow(/符号链接/);
    await expect(invoke(IpcChannels.modsDelete, { id: inst.id, fileName: 'shared.jar', confirm: true }))
      .rejects.toThrow(/符号链接/);
    expect(fs.readFileSync(secret, 'utf8')).toBe('shared-outside-bytes');
    expect(fs.readdirSync(outsideMods)).toEqual(['shared.jar']);
  });

  it('打开游戏目录前验证既有祖先，不会通过链接在外部 mkdir', async () => {
    const { dir, store } = fixture('open-dir-link');
    const outsideRoot = path.join(dir, 'outside');
    fs.mkdirSync(outsideRoot, { recursive: true });
    const outsideMissing = path.join(outsideRoot, 'should-not-be-created');
    const inst = seedInstance(store, 'i_openlink');
    replaceWithDirLink(outsideRoot, resolveWithin(store.roots.instances, inst.id));

    await expect(invoke(IpcChannels.appOpenInstanceDir, { id: inst.id })).rejects.toThrow(/符号链接/);
    expect(fs.existsSync(outsideMissing)).toBe(false);
    expect(fs.existsSync(outsideRoot)).toBe(true);
    expect(ipcState.opened).toEqual([]);
  });

  it('链接仅指向可信根内部同样被 lstat 拒绝', async () => {
    const { store } = fixture('in-root-link');
    const source = seedInstance(store, 'i_real');
    fs.writeFileSync(resolveWithin(store.roots.instances, source.id, 'game', 'mods', 'real.jar'), 'real');
    const alias = resolveWithin(store.roots.instances, 'i_alias');
    linkDir(resolveWithin(store.roots.instances, source.id), alias);
    store.saveInstances([source, { ...source, id: 'i_alias', name: '别名' }]);

    await expect(invoke(IpcChannels.instancesGetDirSummary, { id: 'i_alias' })).rejects.toThrow(/符号链接|普通目录/);
    await expect(invoke(IpcChannels.instancesClone, { id: 'i_alias', name: '别名副本' })).rejects.toThrow();
    await expect(invoke(IpcChannels.modsList, { instanceId: 'i_alias' })).rejects.toThrow(/符号链接/);
    expect(fs.readFileSync(resolveWithin(store.roots.instances, source.id, 'game', 'mods', 'real.jar'), 'utf8'))
      .toBe('real');
  });

  it.skipIf(!FILE_SYMLINKS_SUPPORTED)(
    '文件符号链接与目录冒充文件的目标均被拒绝（不支持文件 symlink 的 Windows 环境显式跳过）',
    async () => {
      const { dir, store } = fixture('file-link');
      const outsideFile = path.join(dir, 'outside', 'secret.jar');
      fs.mkdirSync(path.dirname(outsideFile), { recursive: true });
      fs.writeFileSync(outsideFile, 'outside-file-bytes');
      const inst = seedInstance(store, 'i_filelink');
      const mods = resolveWithin(store.roots.instances, inst.id, 'game', 'mods');
      linkFile(outsideFile, path.join(mods, 'link.jar'));
      fs.mkdirSync(path.join(mods, 'dir.jar'));

      await expect(invoke(IpcChannels.modsToggle, { id: inst.id, fileName: 'link.jar', enabled: false }))
        .rejects.toThrow(/符号链接/);
      await expect(invoke(IpcChannels.modsDelete, { id: inst.id, fileName: 'link.jar', confirm: true }))
        .rejects.toThrow(/符号链接/);
      await expect(invoke(IpcChannels.modsToggle, { id: inst.id, fileName: 'dir.jar', enabled: false }))
        .rejects.toThrow(/普通文件|符号链接/);
      await expect(invoke(IpcChannels.modsDelete, { id: inst.id, fileName: 'dir.jar', confirm: true }))
        .rejects.toThrow(/普通文件|符号链接/);
      await expect(invoke(IpcChannels.downloadFile, {
        source: 'modrinth',
        instanceId: inst.id,
        targetDir: 'mods',
        fileName: 'link.jar',
        url: 'https://cdn.modrinth.com/data/x/versions/y/a.jar',
      })).rejects.toThrow(/符号链接/);
      expect(fs.readFileSync(outsideFile, 'utf8')).toBe('outside-file-bytes');
      expect(fs.existsSync(path.dirname(outsideFile)) && fs.readdirSync(path.dirname(outsideFile)))
        .toEqual(['secret.jar']);
    },
  );

  it('运行中实例拒绝克隆、删除与模组启停删除', async () => {
    const { store } = fixture('running-guard');
    const inst = seedInstance(store, 'i_running');
    const mods = resolveWithin(store.roots.instances, inst.id, 'game', 'mods');
    fs.writeFileSync(path.join(mods, 'a.jar'), 'a');
    ipcState.running.add(inst.id);

    await expect(invoke(IpcChannels.instancesClone, { id: inst.id, name: '副本' })).rejects.toThrow(/正在运行/);
    await expect(invoke(IpcChannels.instancesDelete, { id: inst.id, confirm: true })).rejects.toThrow(/正在运行/);
    await expect(invoke(IpcChannels.modsToggle, { id: inst.id, fileName: 'a.jar', enabled: false }))
      .rejects.toThrow(/正在运行/);
    await expect(invoke(IpcChannels.modsDelete, { id: inst.id, fileName: 'a.jar', confirm: true }))
      .rejects.toThrow(/正在运行/);
    expect(fs.existsSync(path.join(mods, 'a.jar'))).toBe(true);

    ipcState.running.delete(inst.id);
    const cloned = await invoke(IpcChannels.instancesClone, { id: inst.id, name: '停止后副本' });
    expect(cloned.id).not.toBe(inst.id);
    expect(fs.readFileSync(path.join(store.roots.instances, cloned.id, 'game', 'mods', 'a.jar'), 'utf8')).toBe('a');
  });
});
