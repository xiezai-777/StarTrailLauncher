// @vitest-environment jsdom
import { describe, expect, it, beforeEach, afterEach, vi } from 'vitest';
import React from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { act } from 'react';

(globalThis as any).IS_REACT_ACT_ENVIRONMENT = true;

const state = vi.hoisted(() => ({
  updates: [] as any[],
  creates: [] as any[],
  refreshes: 0,
  failUpdate: null as Error | null,
  deferred: null as { promise: Promise<unknown>; resolve: (v: unknown) => void } | null,
  toasts: [] as any[],
}));

(globalThis as any).window.startrail = {
  invoke: async (channel: string, payload?: unknown) => {
    if (channel === 'java:detect') {
      return [
        { path: '/java/bin/java', version: '21.0.5', major: 21, architecture: 'x64', source: 'env', valid: true },
      ];
    }
    if (channel === 'instances:update') {
      state.updates.push(payload);
      if (state.deferred) return state.deferred.promise;
      if (state.failUpdate) throw state.failUpdate;
      return { ...(payload as object) };
    }
    if (channel === 'instances:create') {
      state.creates.push(payload);
      return { ...(payload as object), id: 'i_new' };
    }
    return null;
  },
  onTaskUpdate: () => () => {},
  onLogAppend: () => () => {},
  onInstanceExit: () => () => {},
  onToast: () => () => {},
};

let root: Root;
let container: HTMLDivElement;
let closed = 0;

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

const editing = {
  id: 'i_edit1',
  name: '测试实例',
  versionId: '1.21.4',
  loader: 'vanilla' as const,
  gameDirMode: 'isolated' as const,
  javaPath: '/java/bin/java',
  memoryMb: 2048,
  windowWidth: 1280,
  windowHeight: 720,
  fullscreen: false,
  jvmArgs: '',
  notes: '旧备注',
  accent: '#5ec8c8',
  createdAt: '2026-01-01T00:00:00Z',
  updatedAt: '2026-01-01T00:00:00Z',
};

describe('实例编辑弹窗：显式清空、错误保留与防重复提交', () => {
  beforeEach(async () => {
    state.updates.length = 0;
    state.creates.length = 0;
    state.refreshes = 0;
    state.failUpdate = null;
    state.deferred = null;
    state.toasts.length = 0;
    closed = 0;
    document.body.innerHTML = '';
    container = document.createElement('div');
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    await act(async () => { root.unmount(); });
  });

  const renderModal = async (inst: typeof editing | null) => {
    const { AppContext } = await import('../src/renderer/context');
    const { InstanceModal } = await import('../src/renderer/modals/InstanceModal');
    const ctx: any = {
      installedVersions: [],
      manifest: null,
      setPage: () => {},
      run: async () => { throw new Error('不应使用吞掉异常的 run'); },
      refreshInstances: async () => { state.refreshes++; },
      notify: (level: string, text: string) => { state.toasts.push({ level, text }); },
    };
    await act(async () => {
      root.render(React.createElement(AppContext.Provider, { value: ctx },
        React.createElement(InstanceModal, { editing: inst, onClose: () => { closed++; } })));
    });
    await flush();
  };

  it('编辑时显式传递空字符串以清除 javaPath 与备注，成功后刷新并关闭', async () => {
    await renderModal(editing);
    await setControl(document.querySelector('#st-java'), '');
    await setControl(document.querySelector('#st-notes'), '');
    await click(byButtonText('保存更改'));
    expect(state.updates).toHaveLength(1);
    expect(state.updates[0]).toMatchObject({ id: 'i_edit1', javaPath: '', notes: '' });
    expect(state.refreshes).toBe(1);
    expect(closed).toBe(1);
  });

  it('更新失败时保持表单打开并显示错误，不刷新列表', async () => {
    state.failUpdate = new Error('实例名称已被占用');
    await renderModal(editing);
    await click(byButtonText('保存更改'));
    expect(document.querySelector('[role="dialog"]')).not.toBeNull();
    expect(document.body.textContent).toContain('实例名称已被占用');
    expect(document.querySelector('.banner.error')).not.toBeNull();
    expect(state.refreshes).toBe(0);
    expect(closed).toBe(0);
  });

  it('提交中 busy 状态阻止重复提交，且仅真正成功后关闭', async () => {
    let resolve!: (v: unknown) => void;
    state.deferred = { promise: new Promise((r) => { resolve = r; }), resolve: (v) => resolve(v) };
    await renderModal(editing);
    await click(byButtonText('保存更改'));
    expect(state.updates).toHaveLength(1);
    const submitBtn = byButtonText('保存中…');
    expect(submitBtn?.hasAttribute('disabled')).toBe(true);
    await click(submitBtn);
    expect(state.updates).toHaveLength(1);
    expect(closed).toBe(0);
    await act(async () => { state.deferred!.resolve({}); state.deferred = null; });
    await flush();
    expect(state.refreshes).toBe(1);
    expect(closed).toBe(1);
  });
});
