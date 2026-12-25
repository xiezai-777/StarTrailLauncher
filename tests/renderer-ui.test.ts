// @vitest-environment jsdom
import { describe, expect, it, beforeEach, vi } from 'vitest';
import React from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { act } from 'react';

(globalThis as any).IS_REACT_ACT_ENVIRONMENT = true;

const calls: Array<{ channel: string; payload?: unknown }> = [];
const state = {
  theme: 'dark',
  platform: 'win32',
  instances: [] as any[],
  settings: {
    theme: 'dark', dataDir: 'C:\\StarTrail', downloadConcurrency: 4, maxRetries: 3,
    javaPath: '', memoryMb: 2048, closeOnLaunch: false, closeAfterGameExit: false,
    microsoftClientId: 'YOUR_MICROSOFT_CLIENT_ID', demoMode: false,
    cfKeyStored: false, cfKeyEncrypted: false,
  },
};

const manifest = {
  latest: { release: '26.4.1', snapshot: '26.4.1' },
  versions: [
    { id: '26.4.1', type: 'release', url: 'https://example.invalid/26.4.1', time: '', releaseTime: '' },
    { id: '1.21.4', type: 'release', url: 'https://example.invalid/1.21.4', time: '', releaseTime: '' },
  ],
};

const responses: Record<string, unknown> = {
  'app:getInfo': () => ({ version: '0.1.0', electron: '45.8.2', platform: state.platform, architecture: 'x64', dataDir: 'C:\\StarTrail', safeStorageAvailable: true }),
  'app:getSettings': () => ({ ...state.settings }),
  'app:updateSettings': (p: any) => { Object.assign(state.settings, p); state.theme = state.settings.theme; return { ...state.settings }; },
  'java:detect': [{ path: 'C:\\Java\\bin\\java.exe', version: '21.0.5', major: 21, architecture: 'x64', source: 'registry', valid: true }],
  'java:managedList': () => [],
  'java:ensureRuntime': (p: any) => ({ id: 't_java', kind: 'java', title: `安装托管 Java ${p.major}`, status: 'queued' }),
  'java:runtimeResult': () => null,
  'manifest:get': manifest,
  'versions:getInstalled': [{ id: '1.21.4', type: 'release', loader: 'vanilla', installedAt: '2026-01-01T00:00:00Z', source: 'mojang' }],
  'instances:list': () => [...state.instances],
  'instances:create': (d: any) => {
    const inst = { ...d, id: 'i_test1', accent: '#5ec8c8', createdAt: '', updatedAt: '' };
    state.instances.push(inst);
    return inst;
  },
  'instances:update': (d: any) => {
    state.instances = state.instances.map((i) => i.id === d.id ? { ...i, ...d } : i);
    return state.instances.find((i) => i.id === d.id);
  },
  'instances:launch': () => ({ ok: false, reason: '未登录有效的微软正版账号，无法启动 Minecraft。' }),
  'instances:getStatus': () => [],
  'logs:get': () => [],
  'tasks:list': () => [],
  'auth:getStatus': () => ({ signedIn: false, clientIdConfigured: false, message: '未配置 Microsoft Client ID' }),
  'cf:getKeyStatus': () => ({ configured: false, isPlaceholder: true, encrypted: false, source: 'none' }),
  'cf:search': () => { throw new Error('无 API key 时不应调用 CurseForge 搜索'); },
  'mods:list': () => [],
  'modrinth:pickMrpack': () => ({
    token: 'a'.repeat(32), fileName: 'ui-demo.mrpack', name: 'UI 测试整合包', versionId: '1.20.1',
    summary: '离线预检结果', loader: 'fabric', loaderVersion: '0.15.0',
    requiredFiles: 1, requiredBytes: 1024, optionalFiles: [{ path: 'mods/optional.jar', fileSize: 512 }],
    skippedFiles: 0, warnings: [], overrides: 1, ignoredServerEntries: 0,
  }),
  'modrinth:importMrpack': () => ({ id: 't_import', kind: 'modpack', status: 'queued' }),
  'versions:install': () => ({ id: 't_install', kind: 'version', status: 'queued' }),
};

const taskListeners: Array<(task: any) => void> = [];
const emitTaskUpdate = (task: any) => { for (const fn of taskListeners) fn(task); };

(globalThis as any).window.startrail = {
  invoke: async (channel: string, payload?: unknown) => {
    calls.push({ channel, payload });
    const handler = responses[channel];
    return typeof handler === 'function' ? handler(payload) : handler ?? null;
  },
  onTaskUpdate: (fn: (task: any) => void) => {
    taskListeners.push(fn);
    return () => { const idx = taskListeners.indexOf(fn); if (idx >= 0) taskListeners.splice(idx, 1); };
  },
  onLogAppend: () => () => {},
  onInstanceExit: () => () => {},
  onToast: () => () => {},
};

let root: Root;
let container: HTMLDivElement;

const flush = async () => {
  await act(async () => {
    await new Promise((r) => setTimeout(r, 0));
  });
};
const click = async (el: Element | null) => {
  if (!el) throw new Error('目标按钮不存在');
  await act(async () => {
    (el as HTMLElement).dispatchEvent(new MouseEvent('click', { bubbles: true }));
  });
  await flush();
};
const byButtonText = (text: string) => [...document.querySelectorAll('button')]
  .find((e) => e.textContent?.includes(text));
const byText = (text: string) => byButtonText(text) ?? [...document.querySelectorAll('span, div, label')]
  .find((e) => e.textContent?.includes(text));
const byLabel = (label: string) => document.querySelector(`[aria-label="${label}"]`);

describe('渲染层交互冒烟测试（显式测试替身，无真实 API）', () => {
  beforeEach(async () => {
    calls.length = 0;
    state.instances = [];
    state.settings.theme = 'dark';
    state.platform = 'win32';
    document.body.innerHTML = '';
    container = document.createElement('div');
    document.body.appendChild(container);
    root = createRoot(container);
    const { App } = await import('../src/renderer/App');
    await act(async () => { root.render(React.createElement(App)); });
    await flush();
  });

  it('首页空状态、创建实例、无凭据启动提示、主题切换', async () => {
    expect(document.body.textContent).toContain('还没有游戏实例');
    expect(document.body.textContent).toContain('星轨启动器');

    await click(byButtonText('创建第一个实例'));
    expect(document.body.textContent).toContain('新建游戏实例');
    const nameInput = document.querySelector('input[maxlength="64"]') as HTMLInputElement;
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
      setter.call(nameInput, '星轨测试实例');
      nameInput.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await click(byText('创建实例'));
    expect(document.body.textContent).toContain('星轨测试实例');

    const launchBtn = [...document.querySelectorAll('button')].find((b) => b.textContent?.includes('启动游戏'));
    await click(launchBtn ?? null);
    expect(document.body.textContent).toContain('未登录有效的微软正版账号');

    await click(byLabel('切换明暗主题'));
    expect(container.querySelector('.theme-light')).not.toBeNull();
  });

  it('下载中心显示 CF 占位符状态且无 key 不调用接口；版本管理与设置页可见', async () => {
    await click([...document.querySelectorAll('button')].find((b) => b.textContent?.includes('下载中心')) ?? null);
    expect(document.body.textContent).toContain('YOUR_CURSEFORGE_API_KEY');
    expect(document.body.textContent).toContain('未配置');
    expect(calls.some((c) => c.channel === 'cf:search')).toBe(false);

    await click([...document.querySelectorAll('button')].find((b) => b.textContent?.includes('版本管理')) ?? null);
    expect(document.body.textContent).toContain('官方版本清单');
    expect(document.body.textContent).toContain('1.21.4');

    await click([...document.querySelectorAll('button')].find((b) => b.textContent?.includes('设置')) ?? null);
    expect(document.body.textContent).toContain('CurseForge API v1 下载源');
    const clientIdInput = [...document.querySelectorAll('input')]
      .find((i) => (i as HTMLInputElement).value === 'YOUR_MICROSOFT_CLIENT_ID');
    expect(clientIdInput).toBeDefined();
  });

  it('Modrinth .mrpack 预览确认、默认不选可选文件、显式勾选与待安装入口', async () => {
    await click([...document.querySelectorAll('button')].find((b) => b.textContent?.includes('下载中心')) ?? null);
    await click(byButtonText('导入 Modrinth .mrpack'));
    expect(document.body.textContent).toContain('确认导入 Modrinth .mrpack');
    expect(document.body.textContent).toContain('默认不下载');
    const checkbox = document.querySelector('input[type="checkbox"]') as HTMLInputElement;
    expect(checkbox).toBeTruthy();
    expect(checkbox.checked).toBe(false);

    await click(byButtonText('确认导入'));
    const first = calls.find((c) => c.channel === 'modrinth:importMrpack');
    expect(first?.payload).toMatchObject({ token: 'a'.repeat(32), selectedOptionalPaths: [] });
    expect(calls.some((c) => c.channel === 'cf:search')).toBe(false);

    // Explicit opt-in for optional files.
    await click(byButtonText('导入 Modrinth .mrpack'));
    const box = document.querySelector('input[type="checkbox"]') as HTMLInputElement;
    await click(box);
    expect(box.checked).toBe(true);
    await click(byButtonText('确认导入'));
    const second = calls.filter((c) => c.channel === 'modrinth:importMrpack').at(-1);
    expect(second?.payload).toMatchObject({ selectedOptionalPaths: ['mods/optional.jar'] });

    // Imported .mrpack instance with missing Minecraft/loader is marked pending and can install.
    state.instances = [{
      id: 'i_mrpack', name: 'UI 测试整合包 1.20.1', versionId: '1.20.1',
      loader: 'fabric', loaderVersion: '0.15.0', gameDirMode: 'isolated',
      memoryMb: 2048, windowWidth: 1280, windowHeight: 720, fullscreen: false, jvmArgs: '',
      accent: '#5ec8c8', createdAt: '', updatedAt: '',
      modpack: { source: 'modrinth', name: 'UI 测试整合包', version: '1.20.1', requiredFiles: [] },
    }];
    await act(async () => { emitTaskUpdate({ id: 't_import', kind: 'modpack', status: 'done' }); });
    await flush();
    expect(document.body.textContent).toContain('待安装');
    await click(byButtonText('安装 Minecraft / loader'));
    expect(calls.some((c) => c.channel === 'versions:install'
      && (c.payload as any)?.versionId === '1.20.1' && (c.payload as any)?.loader === 'fabric')).toBe(true);
  });

  it('自动 Java 运行时仅在显式点击后入队，不默认下载', async () => {
    await click([...document.querySelectorAll('button')].find((b) => b.textContent?.includes('设置')) ?? null);
    expect(document.body.textContent).toContain('Windows x64 自动 Java 运行时');
    expect(calls.some((c) => c.channel === 'java:ensureRuntime')).toBe(false);

    const majorSelect = document.querySelector('#st-runtime-major') as HTMLSelectElement;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')!.set!.call(majorSelect, '8');
      majorSelect.dispatchEvent(new Event('change', { bubbles: true }));
    });
    await click(byButtonText('显式安装 Java 8 托管运行时'));
    const install = calls.filter((c) => c.channel === 'java:ensureRuntime').at(-1);
    expect(install?.payload).toMatchObject({ major: 8, applyTo: 'settings' });
    expect(calls.filter((c) => c.channel === 'java:ensureRuntime')).toHaveLength(1);
  });
});
