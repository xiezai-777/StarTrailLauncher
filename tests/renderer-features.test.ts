// @vitest-environment jsdom
import { describe, expect, it, beforeEach, vi, afterEach } from 'vitest';
import React from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { act } from 'react';

(globalThis as any).IS_REACT_ACT_ENVIRONMENT = true;

const calls: Array<{ channel: string; payload?: unknown }> = [];
const state = {
  settings: {
    theme: 'dark', dataDir: '/data', downloadConcurrency: 4, maxRetries: 3,
    javaPath: '', memoryMb: 2048, closeOnLaunch: false, closeAfterGameExit: false,
    microsoftClientId: 'YOUR_MICROSOFT_CLIENT_ID', demoMode: false,
    cfKeyStored: false, cfKeyEncrypted: false,
  },
  instances: [] as any[],
  mods: [
    { fileName: 'sodium.jar', size: 1000, enabled: true },
    { fileName: 'iris.jar.disabled', size: 2000, enabled: false },
  ],
  tasks: [
    { id: 't_fail', kind: 'mod', title: '下载 sodium.jar', status: 'error', progress: 40, doneBytes: 40, totalBytes: 100, message: '失败', error: '校验和不匹配', cancellable: false, retryable: true, createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:00Z', target: 'sodium.jar' },
    { id: 't_queued', kind: 'version', title: '安装 1.21.4', status: 'queued', progress: 0, doneBytes: 0, totalBytes: 0, message: '排队中…', cancellable: true, retryable: true, createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:00Z' },
  ],
  toggles: [] as any[],
  deletes: [] as any[],
  cloned: [] as any[],
  deleted: [] as any[],
  installed: [] as any[],
};

const manifest = {
  latest: { release: '26.4.1', snapshot: '26.4.1' },
  versions: [
    { id: '26.4.1', type: 'release', url: 'https://example.invalid/26.4.1', time: '', releaseTime: '' },
    { id: '1.21.4', type: 'release', url: 'https://example.invalid/1.21.4', time: '', releaseTime: '' },
    { id: '1.20.1', type: 'release', url: 'https://example.invalid/1.20.1', time: '', releaseTime: '' },
  ],
};

function baseInstance(id: string, name: string, gameDirMode: 'isolated' | 'shared', versionId = '1.21.4'): any {
  return {
    id, name, versionId, loader: 'vanilla', gameDirMode,
    memoryMb: 2048, windowWidth: 1280, windowHeight: 720, fullscreen: false, jvmArgs: '',
    accent: '#5ec8c8', createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:00Z',
  };
}

const responses: Record<string, unknown> = {
  'app:getInfo': { version: '0.1.0', electron: '35.2.0', platform: 'win32', dataDir: '/data', safeStorageAvailable: true },
  'app:getSettings': () => ({ ...state.settings }),
  'app:updateSettings': (p: any) => { Object.assign(state.settings, p); return { ...state.settings }; },
  'java:detect': [{ path: '/java/bin/java', version: '21.0.5', major: 21, architecture: 'x64', source: 'registry', valid: true }],
  'manifest:get': manifest,
  'versions:getInstalled': () => [...state.installed],
  'versions:getLoaders': () => ({
    fabric: [{ loader: 'fabric', version: '0.17.1', mcVersion: '1.21.4' }, { loader: 'fabric', version: '0.16.9', mcVersion: '1.21.4', recommended: true }],
    forge: [{ loader: 'forge', version: '52.0.1', mcVersion: '1.21.4' }],
    neoforge: [{ loader: 'neoforge', version: '21.4.1', mcVersion: '1.21.4' }],
    warnings: [],
  }),
  'versions:install': (p: any) => { state.installed.push({ id: p.loader === 'vanilla' ? p.versionId : p.loaderVersion ? p.versionId + '-' + p.loaderVersion : p.versionId, type: 'release', loader: p.loader, loaderVersion: p.loaderVersion, installedAt: '2026-01-01T00:00:00Z', source: 'mojang' }); return { id: 't_new', status: 'queued' }; },
  'instances:list': () => [...state.instances],
  'instances:create': (d: any) => {
    const inst = { ...d, id: `i_${state.instances.length + 1}`, createdAt: '', updatedAt: '' };
    state.instances.push(inst);
    return inst;
  },
  'instances:update': (d: any) => {
    state.instances = state.instances.map((i) => i.id === d.id ? { ...i, ...d } : i);
    return state.instances.find((i) => i.id === d.id);
  },
  'instances:clone': (p: any) => {
    state.cloned.push(p);
    const created = baseInstance('i_clone_' + state.cloned.length, p.name, 'isolated');
    state.instances.push(created);
    return created;
  },
  'instances:getDirSummary': () => ({ exists: true, fileCount: 12, totalBytes: 2048, modCount: 2, hasSaves: true, truncated: false }),
  'instances:delete': (p: any) => { state.deleted.push(p); state.instances = state.instances.filter((i) => i.id !== p.id); return { ok: true, removedFiles: p.removeFiles }; },
  'instances:launch': () => ({ ok: false, reason: '未登录有效的微软正版账号' }),
  'instances:getStatus': () => [],
  'logs:get': () => [],
  'tasks:list': () => [...state.tasks],
  'tasks:retry': (p: any) => ({ ok: p.id }),
  'tasks:cancel': (p: any) => ({ ok: p.id }),
  'tasks:clearFinished': () => true,
  'auth:getStatus': () => ({ signedIn: false, clientIdConfigured: false, message: '未登录' }),
  'cf:getKeyStatus': () => ({ configured: false, isPlaceholder: true, encrypted: false, source: 'none' }),
  'cf:getGameVersions': () => [],
  'cf:getCategories': () => [],
  'mods:list': () => [...state.mods],
  'mods:toggle': (p: any) => { state.toggles.push(p); return true; },
  'mods:delete': (p: any) => { state.deletes.push(p); return true; },
  'app:openInstanceDir': () => true,
};

(globalThis as any).window.startrail = {
  invoke: async (channel: string, payload?: unknown) => {
    calls.push({ channel, payload });
    const handler = responses[channel];
    return typeof handler === 'function' ? handler(payload) : handler ?? null;
  },
  onTaskUpdate: () => () => {},
  onLogAppend: () => () => {},
  onInstanceExit: () => () => {},
  onToast: () => () => {},
};

let root: Root;
let container: HTMLDivElement;

const flush = async () => {
  await act(async () => { await new Promise((r) => setTimeout(r, 0)); });
};
const click = async (el: Element | null) => {
  if (!el) throw new Error('目标按钮不存在');
  await act(async () => { (el as HTMLElement).dispatchEvent(new MouseEvent('click', { bubbles: true })); });
  await flush();
};
const setControl = async (el: Element | null, value: string) => {
  if (!el) throw new Error('目标控件不存在');
  await act(async () => {
    const proto = el instanceof HTMLSelectElement ? HTMLSelectElement.prototype
      : el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, 'value')!.set!.call(el, value);
    el.dispatchEvent(new Event(el instanceof HTMLSelectElement ? 'change' : 'input', { bubbles: true }));
  });
  await flush();
};
const byButtonText = (text: string) => [...document.querySelectorAll('button')]
  .find((e) => e.textContent?.includes(text));
const byLabel = (label: string) => document.querySelector(`[aria-label="${label}"]`);
const byText = (text: string) => byButtonText(text) ?? [...document.querySelectorAll('div, span, label, p')]
  .find((e) => e.textContent?.includes(text));

describe('渲染层真实功能交互（显式测试替身，无真实 API）', () => {
  beforeEach(async () => {
    calls.length = 0;
    state.settings.theme = 'dark';
    state.instances = [baseInstance('i_a', '主实例', 'isolated'), baseInstance('i_b', '共享实例', 'shared')];
    state.installed = [
      { id: '1.21.4', type: 'release', loader: 'vanilla', installedAt: '2026-01-01T00:00:00Z', source: 'mojang' },
      { id: '1.20.1', type: 'release', loader: 'vanilla', installedAt: '2026-01-01T00:00:00Z', source: 'mojang' },
    ];
    state.mods = [
      { fileName: 'sodium.jar', size: 1000, enabled: true },
      { fileName: 'iris.jar.disabled', size: 2000, enabled: false },
    ];
    state.toggles.length = 0;
    state.deletes.length = 0;
    state.cloned.length = 0;
    state.deleted.length = 0;
    document.body.innerHTML = '';
    container = document.createElement('div');
    document.body.appendChild(container);
    root = createRoot(container);
    const { App } = await import('../src/renderer/App');
    await act(async () => { root.render(React.createElement(App)); });
    await flush();
  });

  afterEach(async () => {
    await act(async () => { root.unmount(); });
  });

  it('克隆独立实例显示真实目录统计并调用后端复制，共享实例仅复制配置', async () => {
    await click(byLabel('克隆 主实例'));
    expect(document.body.textContent).toContain('12 个文件');
    expect(document.body.textContent).toContain('含存档');
    expect(document.activeElement?.id).toBe('st-clone-name');
    await setControl(document.querySelector('#st-clone-name'), '主实例 测试副本');
    await click(byButtonText('确认克隆'));
    expect(state.cloned).toEqual([{ id: 'i_a', name: '主实例 测试副本', copyGameFiles: true }]);

    await click(byLabel('克隆 共享实例'));
    expect(document.body.textContent).toContain('共享 .minecraft 目录');
    expect(document.body.textContent).not.toContain('复制独立游戏目录数据');
    await click(byButtonText('确认克隆'));
    expect(state.cloned[1]).toEqual({ id: 'i_b', name: '共享实例 副本', copyGameFiles: false });
  });

  it('删除确认弹窗展示数据范围并经确认后才调用删除 IPC', async () => {
    const confirmSpy = vi.spyOn(window, 'confirm').mockImplementation(() => true);
    await click(byLabel('删除 主实例'));
    expect(document.body.textContent).toContain('删除操作不可撤销');
    expect(document.body.textContent).toContain('12 个文件');
    await click(byButtonText('确认删除'));
    expect(state.deleted).toEqual([{ id: 'i_a', confirm: true, removeFiles: true }]);
    expect(confirmSpy).not.toHaveBeenCalled();
    confirmSpy.mockRestore();
  });

  it('任务面板展示真实错误、支持失败重试与等待任务取消', async () => {
    expect(document.body.textContent).toContain('校验和不匹配');
    expect(document.body.textContent).toContain('1 失败');
    expect(calls.some((c) => c.channel === 'tasks:retry' && (c.payload as any)?.id === 't_fail')).toBe(false);
    await click(byButtonText('重试'));
    expect(calls.some((c) => c.channel === 'tasks:retry' && (c.payload as any)?.id === 't_fail')).toBe(true);
    await click(byButtonText('取消'));
    expect(calls.some((c) => c.channel === 'tasks:cancel' && (c.payload as any)?.id === 't_queued')).toBe(true);
  });

  it('下载中心显示任务队列、筛选本地模组、启停与确认删除模组文件', async () => {
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: '2', ctrlKey: true, bubbles: true }));
    });
    await flush();
    expect(document.body.textContent).toContain('下载中心');
    expect(document.body.textContent).toContain('校验和不匹配');
    expect(document.body.textContent).toContain('2 个文件');

    await setControl(byLabel('筛选模组文件'), 'sodium');
    expect(document.body.textContent).toContain('sodium.jar');
    expect(document.body.textContent).not.toContain('iris.jar.disabled');

    await click(byLabel('禁用 sodium.jar'));
    expect(state.toggles).toEqual([{ id: 'i_a', fileName: 'sodium.jar', enabled: false }]);

    await click(byLabel('删除 sodium.jar'));
    expect(document.body.textContent).toContain('确认删除模组文件');
    await click(byButtonText('确认删除'));
    expect(state.deletes).toEqual([{ id: 'i_a', fileName: 'sodium.jar', confirm: true }]);
  });

  it('版本安装弹窗自动选择推荐加载器并预览派生版本 ID', async () => {
    await click(byButtonText('版本管理'));
    const installBtn = [...document.querySelectorAll('button')].find((b) => b.textContent?.trim() === '安装' && !b.disabled);
    await click(installBtn ?? null);
    const fabricTab = [...document.querySelectorAll('[role="tab"]')].find((b) => b.textContent?.includes('Fabric'));
    await click(fabricTab ?? null);
    const select = document.querySelector('#st-loader-choice') as HTMLSelectElement;
    expect(select?.value).toBe('0.16.9');
    expect(document.body.textContent).toContain('fabric-26.4.1-0.16.9');
    await click(byButtonText('开始安装'));
    expect(calls.some((c) => c.channel === 'versions:install' && (c.payload as any)?.loaderVersion === '0.16.9')).toBe(true);
  });

  it('Ctrl+1–5 快捷键可达且 Escape 关闭弹窗', async () => {
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: '5', ctrlKey: true, bubbles: true }));
    });
    await flush();
    expect(document.body.textContent).toContain('CurseForge API v1 下载源');
    await click(byButtonText('开始微软登录'));
    expect(document.body.textContent).toContain('微软账号登录');
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    });
    await flush();
    expect(document.querySelector('[role="dialog"]')).toBeNull();
  });
});
