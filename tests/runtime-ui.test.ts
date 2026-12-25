// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import React from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { act } from 'react';

(globalThis as any).IS_REACT_ACT_ENVIRONMENT = true;

const uiState = vi.hoisted(() => ({
  calls: [] as Array<{ channel: string; payload?: unknown }>,
  platform: 'win32',
  architecture: 'x64',
  instances: [] as any[],
  settings: {
    theme: 'dark', dataDir: 'C:\\StarTrail', downloadConcurrency: 4, maxRetries: 3,
    javaPath: '', memoryMb: 2048, closeOnLaunch: false, closeAfterGameExit: false,
    microsoftClientId: 'YOUR_MICROSOFT_CLIENT_ID', demoMode: false,
    cfKeyStored: false, cfKeyEncrypted: false,
  },
  managed: [] as any[],
  detected: [] as any[],
  runtimeResult: null as any,
  taskListeners: [] as Array<(task: any) => void>,
}));

const RESOLVED_PATH = 'C:\\StarTrail\\runtimes\\java-8-win-x64\\jdk8u452-b08-jre\\bin\\java.exe';

const responses: Record<string, unknown> = {
  'app:getInfo': () => ({
    version: '0.1.0', electron: '45.8.2', platform: uiState.platform,
    architecture: uiState.architecture, dataDir: 'C:\\StarTrail', safeStorageAvailable: true,
  }),
  'app:getSettings': () => ({ ...uiState.settings }),
  'app:updateSettings': (p: any) => {
    Object.assign(uiState.settings, p);
    return { ...uiState.settings };
  },
  'java:detect': () => [...uiState.detected],
  'java:managedList': () => [...uiState.managed],
  'java:ensureRuntime': (p: any) => {
    return { id: 't_java1', kind: 'java', title: `安装托管 Java ${p.major}`, status: 'running', progress: 0 };
  },
  'java:runtimeResult': () => uiState.runtimeResult,
  'manifest:get': { latest: { release: '1.21.4', snapshot: '1.21.4' }, versions: [] },
  'versions:getInstalled': () => [],
  'instances:list': () => [...uiState.instances],
  'instances:update': (p: any) => {
    uiState.instances = uiState.instances.map((i) => i.id === p.id ? { ...i, ...p } : i);
    return uiState.instances.find((i) => i.id === p.id);
  },
  'instances:getStatus': () => [],
  'logs:get': () => [],
  'tasks:list': () => [],
  'auth:getStatus': () => ({ signedIn: false, clientIdConfigured: false, message: '未登录' }),
  'cf:getKeyStatus': () => ({ configured: false, isPlaceholder: true, encrypted: false, source: 'none' }),
  'mods:list': () => [],
};

(globalThis as any).window.startrail = {
  invoke: async (channel: string, payload?: unknown) => {
    uiState.calls.push({ channel, payload });
    const handler = responses[channel];
    return typeof handler === 'function' ? handler(payload) : handler ?? null;
  },
  onTaskUpdate: (fn: (task: any) => void) => {
    uiState.taskListeners.push(fn);
    return () => {
      const idx = uiState.taskListeners.indexOf(fn);
      if (idx >= 0) uiState.taskListeners.splice(idx, 1);
    };
  },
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
const byButtonText = (text: string) => [...document.querySelectorAll('button')]
  .find((e) => e.textContent?.includes(text));
const setControl = async (el: Element | null, value: string) => {
  if (!el) throw new Error('目标控件不存在');
  await act(async () => {
    const proto = el instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, 'value')!.set!.call(el, value);
    el.dispatchEvent(new Event(el instanceof HTMLSelectElement ? 'change' : 'input', { bubbles: true }));
  });
  await flush();
};
const emitTask = async (task: any) => {
  await act(async () => { for (const fn of uiState.taskListeners) fn(task); });
  await flush();
};

const OLD_INSTANCE = {
  id: 'i_old',
  name: '旧版 1.16.5',
  versionId: '1.16.5',
  loader: 'vanilla' as const,
  gameDirMode: 'isolated' as const,
  javaPath: '',
  memoryMb: 2048,
  windowWidth: 1280,
  windowHeight: 720,
  fullscreen: false,
  jvmArgs: '',
  accent: '#5ec8c8',
  createdAt: '',
  updatedAt: '',
};

describe('Java 自动运行时 UI 连线（显式点击、手工路径优先、非 Windows 提示）', () => {
  beforeEach(() => {
    uiState.calls.length = 0;
    uiState.platform = 'win32';
    uiState.architecture = 'x64';
    uiState.settings.javaPath = '';
    uiState.instances = [{ ...OLD_INSTANCE }];
    uiState.managed = [
      { path: RESOLVED_PATH, version: '1.8.0_452', major: 8, architecture: 'x64', source: 'common', valid: true },
    ];
    // java:detect merges managed runtimes in the real main process.
    uiState.detected = [{ ...uiState.managed[0] }];
    uiState.runtimeResult = {
      java: uiState.managed[0],
      javaPath: RESOLVED_PATH,
      major: 8,
      version: '1.8.0_452',
      imageType: 'jre',
      reused: false,
    };
    uiState.taskListeners.length = 0;
    document.body.innerHTML = '';
    container = document.createElement('div');
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    await act(async () => { root.unmount(); });
  });

  const renderApp = async () => {
    const { App } = await import('../src/renderer/App');
    await act(async () => { root.render(React.createElement(App)); });
    await flush();
  };

  it('设置页展示托管运行时，精确选择 Java 8 且只在实际点击后请求安装', async () => {
    await renderApp();
    await click(byButtonText('设置'));
    expect(document.body.textContent).toContain('使用托管 Java 8');
    expect(uiState.calls.some((c) => c.channel === 'java:ensureRuntime')).toBe(false);

    await setControl(document.querySelector('#st-runtime-major'), '8');
    await click(byButtonText('显式安装 Java 8 托管运行时'));
    const install = uiState.calls.filter((c) => c.channel === 'java:ensureRuntime').at(-1);
    expect(install?.payload).toMatchObject({ major: 8, applyTo: 'settings' });

    await emitTask({ id: 't_java1', kind: 'java', status: 'done' });
    expect(document.body.textContent).toContain(RESOLVED_PATH);
    expect(uiState.calls.some((c) => c.channel === 'java:runtimeResult')).toBe(true);
  });

  it('已有手工 Java 路径时不自动覆盖设置；勾选后才显式写入', async () => {
    uiState.settings.javaPath = 'C:\\Manual\\java-21\\bin\\java.exe';
    await renderApp();
    await click(byButtonText('设置'));
    const checkbox = [...document.querySelectorAll('input[type="checkbox"]')]
      .find((el) => el.parentElement?.textContent?.includes('安装成功后设为默认 Java')) as HTMLInputElement;
    expect(checkbox.checked).toBe(false);
    await click(byButtonText('显式安装 Java 8 托管运行时'));
    expect(uiState.calls.filter((c) => c.channel === 'java:ensureRuntime').at(-1)?.payload).toEqual({ major: 8 });
    await click(checkbox);
    expect(checkbox.checked).toBe(true);
    await click(byButtonText('显式安装 Java 8 托管运行时'));
    expect(uiState.calls.filter((c) => c.channel === 'java:ensureRuntime').at(-1)?.payload)
      .toEqual({ major: 8, applyTo: 'settings' });
  });

  it('非 Windows x64 明确提示且禁用安装按钮，不调用安装通道', async () => {
    uiState.platform = 'linux';
    await renderApp();
    await click(byButtonText('设置'));
    expect(document.body.textContent).toContain('仅支持 Windows x64');
    expect(byButtonText('显式安装 Java')?.hasAttribute('disabled')).toBe(true);
    expect(uiState.calls.some((c) => c.channel === 'java:ensureRuntime')).toBe(false);
  });

  it('实例编辑弹窗按 MC 版本要求 Java 8 显式安装，并直接使用返回的 javaPath', async () => {
    await renderApp();
    await click(byButtonText('编辑'));
    expect(document.body.textContent).toContain('当前版本要求 Java 8+');
    expect(uiState.calls.some((c) => c.channel === 'java:ensureRuntime')).toBe(false);

    await click(byButtonText('显式安装所需 Java 8 运行时'));
    const install = uiState.calls.filter((c) => c.channel === 'java:ensureRuntime').at(-1);
    expect(install?.payload).toMatchObject({ major: 8, applyTo: 'instance', instanceId: 'i_old' });

    await emitTask({ id: 't_java1', kind: 'java', status: 'done' });
    const select = document.querySelector('#st-java') as HTMLSelectElement;
    expect(select.value).toBe(RESOLVED_PATH);
    expect(document.body.textContent).toContain(RESOLVED_PATH);

    await click(byButtonText('保存更改'));
    expect(uiState.calls.filter((c) => c.channel === 'instances:update').at(-1)?.payload)
      .toMatchObject({ id: 'i_old', javaPath: RESOLVED_PATH });
  });

  it('实例弹窗中手工路径默认不被安装任务覆盖，且失败提示清楚', async () => {
    uiState.instances = [{ ...OLD_INSTANCE, javaPath: 'C:\\Manual\\java-8\\bin\\java.exe' }];
    uiState.detected = [{
      path: 'C:\\Manual\\java-8\\bin\\java.exe', version: '1.8.0_452', major: 8,
      architecture: 'x64', source: 'manual', valid: true,
    }];
    await renderApp();
    await click(byButtonText('编辑'));
    const checkbox = [...document.querySelectorAll('input[type="checkbox"]')]
      .find((el) => el.parentElement?.textContent?.includes('安装成功后使用此运行时')) as HTMLInputElement;
    expect(checkbox.checked).toBe(false);
    await click(byButtonText('显式安装所需 Java 8 运行时'));
    expect(uiState.calls.filter((c) => c.channel === 'java:ensureRuntime').at(-1)?.payload).toEqual({ major: 8 });

    await emitTask({ id: 't_java1', kind: 'java', status: 'error', error: '模拟校验失败' });
    expect(document.body.textContent).toContain('模拟校验失败');
    expect((document.querySelector('#st-java') as HTMLSelectElement).value)
      .toBe('C:\\Manual\\java-8\\bin\\java.exe');
  });
});
