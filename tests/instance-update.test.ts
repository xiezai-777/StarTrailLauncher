import { describe, expect, it, vi } from 'vitest';
import fs from 'node:fs';
import path from 'node:path';

const ipcState = vi.hoisted(() => ({
  handlers: new Map<string, (event: unknown, payload?: unknown) => unknown>(),
}));

vi.mock('electron', () => ({
  ipcMain: {
    handle: (channel: string, fn: (event: unknown, payload?: unknown) => unknown) => {
      ipcState.handlers.set(channel, fn);
    },
  },
  dialog: {},
  shell: { openPath: async () => '' },
  safeStorage: { isEncryptionAvailable: () => false },
  app: { getPath: () => process.cwd() },
}));

const { Store } = await import('../src/main/config');
const { TaskManager } = await import('../src/main/tasks');
const { registerIpc } = await import('../src/main/ipc');
const { IpcChannels, InstanceCreateSchema, InstanceUpdateSchema } = await import('../src/shared/ipc');
import type { Instance } from '../src/shared/types';

const TMP = path.join(process.cwd(), 'tests', '.tmp', 'instance-update');
fs.rmSync(TMP, { recursive: true, force: true });
fs.mkdirSync(TMP, { recursive: true });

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

function seed(): Instance {
  const inst: Instance = {
    id: 'i_update1',
    name: '原始名称',
    versionId: '1.21.4',
    loader: 'fabric',
    loaderVersion: '0.16.9',
    gameDirMode: 'isolated',
    javaPath: 'C:\\Java\\bin\\java.exe',
    memoryMb: 4096,
    windowWidth: 1600,
    windowHeight: 900,
    fullscreen: true,
    jvmArgs: '-Dfoo=bar',
    notes: '旧备注',
    accent: '#e5a34e',
    createdAt: '2026-01-01T00:00:00.000Z',
    updatedAt: '2026-01-01T00:00:00.000Z',
    lastPlayed: '2026-01-02T00:00:00.000Z',
  };
  store.saveInstances([inst]);
  return inst;
}

describe('实例部分更新与 Zod 默认值隔离', () => {
  it('Zod 3 下 partial patch schema 不注入 create 的默认值（Zod 4 迁移亦安全）', () => {
    expect(InstanceUpdateSchema.parse({ id: 'i_x' })).toEqual({ id: 'i_x' });
    expect(InstanceUpdateSchema.parse({ id: 'i_x', javaPath: '' })).toEqual({ id: 'i_x', javaPath: '' });
    expect(InstanceUpdateSchema.parse({ id: 'i_x', name: '新名字' })).toEqual({ id: 'i_x', name: '新名字' });
    // Defaults remain available only on the create schema.
    const created = InstanceCreateSchema.parse({ name: '实例', versionId: '1.21.4' });
    expect(created.loader).toBe('vanilla');
    expect(created.memoryMb).toBe(2048);
    expect(created.fullscreen).toBe(false);
    expect(created.jvmArgs).toBe('');
  });

  it('遗漏字段保留旧值，显式空字符串可清除 javaPath / notes / loaderVersion', async () => {
    const original = seed();
    const renamed = await invoke(IpcChannels.instancesUpdate, { id: original.id, name: '改名' });
    expect(renamed.name).toBe('改名');
    expect(renamed.javaPath).toBe(original.javaPath);
    expect(renamed.memoryMb).toBe(4096);
    expect(renamed.loader).toBe('fabric');
    expect(renamed.loaderVersion).toBe('0.16.9');
    expect(renamed.notes).toBe('旧备注');
    expect(renamed.jvmArgs).toBe('-Dfoo=bar');
    expect(renamed.windowWidth).toBe(1600);
    expect(renamed.fullscreen).toBe(true);
    expect(renamed.lastPlayed).toBe(original.lastPlayed);

    const cleared = await invoke(IpcChannels.instancesUpdate, {
      id: original.id, javaPath: '', notes: '', loaderVersion: '',
    });
    expect(cleared.name).toBe('改名');
    expect(cleared.javaPath).toBeUndefined();
    expect(cleared.notes).toBe('');
    expect(cleared.loaderVersion).toBe('');
    expect(cleared.memoryMb).toBe(4096);
    expect(JSON.stringify(cleared)).not.toContain('javaPath');

    const persisted = store.getInstances()[0];
    expect(persisted.javaPath).toBeUndefined();
    expect(persisted.memoryMb).toBe(4096);

    const setJava = await invoke(IpcChannels.instancesUpdate, { id: original.id, javaPath: '/opt/java/bin/java' });
    expect(setJava.javaPath).toBe('/opt/java/bin/java');
    expect(setJava.name).toBe('改名');
  });
});
