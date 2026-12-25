import { describe, expect, it, vi } from 'vitest';
import fs from 'node:fs';
import path from 'node:path';

const ipcState = vi.hoisted(() => ({
  handlers: new Map<string, (event: unknown, payload?: unknown) => unknown>(),
  opened: [] as string[],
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

const TMP = path.join(process.cwd(), 'tests', '.tmp', 'ipc-instance');
fs.rmSync(TMP, { recursive: true, force: true });
fs.mkdirSync(TMP, { recursive: true });

const store = new Store(path.join(TMP, 'data'));
const tasks = new TaskManager();
const running = new Set<string>();

registerIpc({
  store,
  tasks,
  launcher: { isRunning: (id: string) => running.has(id) } as any,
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

function seedInstance(overrides: Partial<Instance> = {}): Instance {
  const inst: Instance = {
    id: 'i_ipc1',
    name: 'IPC 测试实例',
    versionId: '1.21.4',
    loader: 'vanilla',
    gameDirMode: 'isolated',
    memoryMb: 2048,
    windowWidth: 1280,
    windowHeight: 720,
    fullscreen: false,
    jvmArgs: '',
    accent: '#5ec8c8',
    createdAt: '2026-01-01T00:00:00.000Z',
    updatedAt: '2026-01-01T00:00:00.000Z',
    ...overrides,
  };
  const list = store.getInstances().filter((i) => i.id !== inst.id);
  list.push(inst);
  store.saveInstances(list);
  ensureInstanceDirs(inst);
  return inst;
}

function ensureInstanceDirs(inst: Instance): string {
  if (inst.gameDirMode === 'shared') {
    const dir = resolveWithin(store.roots.data, 'mods');
    fs.mkdirSync(dir, { recursive: true });
    return dir;
  }
  const dir = resolveWithin(store.roots.instances, inst.id, 'game', 'mods');
  fs.mkdirSync(dir, { recursive: true });
  return dir;
}

describe('实例与模组 IPC 真实闭环和安全边界', () => {
  it('克隆、目录统计与删除确认均经过参数校验与实际文件操作', async () => {
    const inst = seedInstance();
    const mods = ensureInstanceDirs(inst);
    fs.writeFileSync(path.join(mods, 'jei.jar'), 'jei-bytes');
    fs.writeFileSync(resolveWithin(store.roots.instances, inst.id, 'game', 'options.txt'), 'opt');

    const summary = await invoke(IpcChannels.instancesGetDirSummary, { id: inst.id });
    expect(summary.exists).toBe(true);
    expect(summary.fileCount).toBe(2);
    expect(summary.modCount).toBe(1);

    await expect(invoke(IpcChannels.instancesClone, { id: inst.id, name: '' })).rejects.toThrow();
    await expect(invoke(IpcChannels.instancesClone, { id: '../escape', name: '副本' })).rejects.toThrow();

    const clone = await invoke(IpcChannels.instancesClone, { id: inst.id, name: '克隆实例', copyGameFiles: true });
    expect(clone.id).not.toBe(inst.id);
    expect(fs.readFileSync(path.join(store.roots.instances, clone.id, 'game', 'mods', 'jei.jar'), 'utf8')).toBe('jei-bytes');

    // Deletion requires explicit confirmation and refuses running instances.
    await expect(invoke(IpcChannels.instancesDelete, { id: clone.id })).rejects.toThrow(/确认删除/);
    running.add(clone.id);
    await expect(invoke(IpcChannels.instancesDelete, { id: clone.id, confirm: true })).rejects.toThrow(/正在运行/);
    running.delete(clone.id);

    const deleted = await invoke(IpcChannels.instancesDelete, { id: clone.id, confirm: true, removeFiles: true });
    expect(deleted).toEqual({ ok: true, removedFiles: true });
    expect(fs.existsSync(path.join(store.roots.instances, clone.id))).toBe(false);
    expect(store.getInstances().some((i) => i.id === clone.id)).toBe(false);

    // Without removeFiles, registry is cleaned but data stays.
    const delConfig = await invoke(IpcChannels.instancesDelete, { id: inst.id, confirm: true, removeFiles: false });
    expect(delConfig).toEqual({ ok: true, removedFiles: false });
    expect(fs.existsSync(path.join(store.roots.instances, inst.id, 'game', 'mods', 'jei.jar'))).toBe(true);
  });

  it('共享目录实例不复制独立数据，打开游戏目录指向数据根目录', async () => {
    const shared = seedInstance({ id: 'i_shared1', gameDirMode: 'shared' });
    const sharedMods = ensureInstanceDirs(shared);
    fs.writeFileSync(path.join(sharedMods, 'shared.jar'), 'shared-mod');

    const summary = await invoke(IpcChannels.instancesGetDirSummary, { id: shared.id });
    expect(summary.exists).toBe(false);
    await expect(invoke(IpcChannels.instancesClone, { id: shared.id, name: '共享副本', copyGameFiles: true }))
      .rejects.toThrow(/共享目录/);
    const cloned = await invoke(IpcChannels.instancesClone, { id: shared.id, name: '共享副本', copyGameFiles: false });
    expect(cloned.gameDirMode).toBe('shared');

    ipcState.opened.length = 0;
    await invoke(IpcChannels.appOpenInstanceDir, { id: shared.id });
    expect(ipcState.opened).toEqual([path.resolve(store.roots.data)]);
  });

  it('模组启停与删除仅作用于所属实例目录，并拦截路径穿越、符号链接与非法扩展名', async () => {
    const inst = seedInstance({ id: 'i_mods1' });
    const mods = ensureInstanceDirs(inst);
    fs.writeFileSync(path.join(mods, 'sodium.jar'), 'sodium');
    fs.writeFileSync(path.join(mods, 'iris.jar'), 'iris');
    fs.writeFileSync(path.join(mods, 'notes.txt'), 'not a mod');
    const outsideFile = path.join(TMP, 'outside-mod-fixture', 'secret.jar');
    fs.mkdirSync(path.dirname(outsideFile), { recursive: true });
    fs.writeFileSync(outsideFile, 'outside-secret');
    fs.symlinkSync(outsideFile, path.join(mods, 'link.jar'));

    let list = await invoke(IpcChannels.modsList, { instanceId: inst.id });
    expect(list.map((m: any) => m.fileName)).toEqual(['iris.jar', 'sodium.jar']);
    expect(list.every((m: any) => m.enabled)).toBe(true);

    await expect(invoke(IpcChannels.modsToggle, { id: inst.id, fileName: '../outside.jar', enabled: false })).rejects.toThrow();
    await expect(invoke(IpcChannels.modsToggle, { id: inst.id, fileName: 'link.jar', enabled: false })).rejects.toThrow(/符号链接/);
    await expect(invoke(IpcChannels.modsToggle, { id: inst.id, fileName: 'notes.txt', enabled: false })).rejects.toThrow(/仅支持/);
    await expect(invoke(IpcChannels.modsDelete, { id: inst.id, fileName: '../outside.jar', confirm: true })).rejects.toThrow();

    await invoke(IpcChannels.modsToggle, { id: inst.id, fileName: 'sodium.jar', enabled: false });
    expect(fs.existsSync(path.join(mods, 'sodium.jar.disabled'))).toBe(true);
    expect(fs.existsSync(path.join(mods, 'sodium.jar'))).toBe(false);
    list = await invoke(IpcChannels.modsList, { instanceId: inst.id });
    expect(list.find((m: any) => m.fileName === 'sodium.jar.disabled').enabled).toBe(false);

    // Conflict when enabling a disabled mod while a file with the enabled name exists.
    fs.writeFileSync(path.join(mods, 'iris.jar.disabled'), 'old-iris');
    await expect(invoke(IpcChannels.modsToggle, { id: inst.id, fileName: 'iris.jar.disabled', enabled: true }))
      .rejects.toThrow(/已存在/);

    await invoke(IpcChannels.modsDelete, { id: inst.id, fileName: 'sodium.jar.disabled', confirm: true });
    expect(fs.existsSync(path.join(mods, 'sodium.jar.disabled'))).toBe(false);
    expect(fs.readFileSync(outsideFile, 'utf8')).toBe('outside-secret');
  });

  it('共享模式实例读写共享 mods 目录，不会影响独立实例目录', async () => {
    const shared = seedInstance({ id: 'i_mods_shared', gameDirMode: 'shared' });
    const sharedMods = ensureInstanceDirs(shared);
    for (const f of fs.readdirSync(sharedMods)) fs.rmSync(path.join(sharedMods, f), { force: true });
    fs.writeFileSync(path.join(sharedMods, 'common.jar'), 'common');

    const list = await invoke(IpcChannels.modsList, { instanceId: shared.id });
    expect(list.map((m: any) => m.fileName)).toEqual(['common.jar']);
    await invoke(IpcChannels.modsToggle, { id: shared.id, fileName: 'common.jar', enabled: false });
    expect(fs.existsSync(path.join(sharedMods, 'common.jar.disabled'))).toBe(true);
  });

  it('实例根目录为指向外部的符号链接时，列表、启停、统计与克隆均被拒绝', async () => {
    const inst = seedInstance({ id: 'i_symroot' });
    const outside = path.join(TMP, 'outside-root');
    fs.mkdirSync(path.join(outside, 'game', 'mods'), { recursive: true });
    fs.writeFileSync(path.join(outside, 'game', 'mods', 'outside.jar'), 'outside');
    const instRoot = resolveWithin(store.roots.instances, inst.id);
    fs.rmSync(instRoot, { recursive: true, force: true });
    fs.symlinkSync(outside, instRoot);

    await expect(invoke(IpcChannels.modsList, { instanceId: inst.id })).rejects.toThrow(/符号链接/);
    await expect(invoke(IpcChannels.modsToggle, { id: inst.id, fileName: 'outside.jar', enabled: false })).rejects.toThrow(/符号链接/);
    await expect(invoke(IpcChannels.instancesGetDirSummary, { id: inst.id })).rejects.toThrow(/符号链接/);
    await expect(invoke(IpcChannels.instancesClone, { id: inst.id, name: '越界副本', copyGameFiles: true })).rejects.toThrow();
    expect(fs.existsSync(path.join(outside, 'game', 'mods', 'outside.jar.disabled'))).toBe(false);
  });
});
