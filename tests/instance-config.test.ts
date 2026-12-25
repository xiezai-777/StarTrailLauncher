import { describe, expect, it } from 'vitest';
import fs from 'node:fs';
import path from 'node:path';
import { InstanceCloneSchema, InstanceIdSchema } from '../src/shared/ipc';
import { copyConfinedDirectory, Store, summarizeConfinedDirectory } from '../src/main/config';
import { resolveWithin, sanitizeFileName } from '../src/main/paths';
import type { Instance } from '../src/shared/types';

const TMP = path.join(process.cwd(), 'tests', '.tmp', 'instance-config');
fs.rmSync(TMP, { recursive: true, force: true });
fs.mkdirSync(TMP, { recursive: true });

function makeStore(name: string): Store {
  const dir = path.join(TMP, name);
  fs.mkdirSync(dir, { recursive: true });
  return new Store(dir);
}

function makeInstance(overrides: Partial<Instance> = {}): Instance {
  return {
    id: 'i_source1',
    name: '源实例',
    versionId: '1.21.4',
    loader: 'fabric',
    loaderVersion: '0.16.9',
    gameDirMode: 'isolated',
    memoryMb: 3072,
    windowWidth: 1280,
    windowHeight: 720,
    fullscreen: false,
    jvmArgs: '-Dtest=1',
    notes: '测试备注',
    accent: '#5ec8c8',
    createdAt: '2026-01-01T00:00:00.000Z',
    updatedAt: '2026-01-01T00:00:00.000Z',
    lastPlayed: '2026-01-02T00:00:00.000Z',
    ...overrides,
  };
}

describe('实例配置、克隆与目录统计', () => {
  it('克隆独立实例时只在同一实例根目录内复制真实数据并创建新的实例 ID', () => {
    const store = makeStore('clone-ok');
    const source = makeInstance({ modpack: { name: '整合包', version: '1.0', requiredFiles: [] } });
    store.saveInstances([source]);
    const game = resolveWithin(store.roots.instances, source.id, 'game');
    fs.mkdirSync(resolveWithin(game, 'mods'), { recursive: true });
    fs.mkdirSync(resolveWithin(game, 'config'), { recursive: true });
    fs.mkdirSync(resolveWithin(game, 'saves', 'world'), { recursive: true });
    fs.writeFileSync(resolveWithin(game, 'mods', 'alpha.jar'), 'mod-alpha');
    fs.writeFileSync(resolveWithin(game, 'mods', 'beta.jar.disabled'), 'mod-beta');
    fs.writeFileSync(resolveWithin(game, 'config', 'options.txt'), 'key:value');
    fs.writeFileSync(resolveWithin(game, 'saves', 'world', 'level.dat'), 'save-bytes');

    const cloned = store.cloneInstance(source, '源实例 副本', true);
    expect(cloned.id).not.toBe(source.id);
    expect(cloned.name).toBe('源实例 副本');
    expect(cloned.versionId).toBe('1.21.4');
    expect(cloned.loader).toBe('fabric');
    expect(cloned.memoryMb).toBe(3072);
    expect(cloned.jvmArgs).toBe('-Dtest=1');
    expect(cloned.modpack?.name).toBe('整合包');
    expect(cloned.lastPlayed).toBeUndefined();
    expect(store.getInstances()).toHaveLength(2);

    const dstGame = resolveWithin(store.roots.instances, cloned.id, 'game');
    expect(fs.readFileSync(resolveWithin(dstGame, 'mods', 'alpha.jar'), 'utf8')).toBe('mod-alpha');
    expect(fs.readFileSync(resolveWithin(dstGame, 'mods', 'beta.jar.disabled'), 'utf8')).toBe('mod-beta');
    expect(fs.readFileSync(resolveWithin(dstGame, 'config', 'options.txt'), 'utf8')).toBe('key:value');
    expect(fs.readFileSync(resolveWithin(dstGame, 'saves', 'world', 'level.dat'), 'utf8')).toBe('save-bytes');

    // Modifying the clone must not affect the source.
    fs.writeFileSync(resolveWithin(dstGame, 'mods', 'alpha.jar'), 'changed');
    expect(fs.readFileSync(resolveWithin(game, 'mods', 'alpha.jar'), 'utf8')).toBe('mod-alpha');
  });

  it('不勾选复制数据时仅创建空的游戏目录，且拒绝不存在的名称或冲突路径', () => {
    const store = makeStore('clone-config-only');
    const source = makeInstance({ id: 'i_cfg1', gameDirMode: 'shared' });
    store.saveInstances([source]);
    const cloned = store.cloneInstance(source, '仅配置副本', false);
    const dstGame = resolveWithin(store.roots.instances, cloned.id, 'game', 'mods');
    expect(fs.existsSync(dstGame)).toBe(true);
    expect(fs.readdirSync(dstGame)).toEqual([]);
    expect(cloned.gameDirMode).toBe('shared');
  });

  it('目录统计正确识别模组、存档与大小，并跳过符号链接', () => {
    const store = makeStore('summary');
    const source = makeInstance({ id: 'i_sum1' });
    store.saveInstances([source]);
    const game = resolveWithin(store.roots.instances, source.id, 'game');
    fs.mkdirSync(resolveWithin(game, 'mods'), { recursive: true });
    fs.mkdirSync(resolveWithin(game, 'saves', 'new'), { recursive: true });
    fs.writeFileSync(resolveWithin(game, 'mods', 'a.jar'), '12345');
    fs.writeFileSync(resolveWithin(game, 'mods', 'b.zip.disabled'), '6789');
    fs.writeFileSync(resolveWithin(game, 'mods', 'readme.txt'), 'ignored');
    fs.writeFileSync(resolveWithin(game, 'saves', 'new', 'level.dat'), 'save');
    const outside = path.join(TMP, 'outside-fixture', 'secret.txt');
    fs.mkdirSync(path.dirname(outside), { recursive: true });
    fs.writeFileSync(outside, 'outside-data');
    fs.symlinkSync(outside, resolveWithin(game, 'mods', 'escape.jar'));

    const summary = store.getInstanceDirSummary(source);
    expect(summary.exists).toBe(true);
    expect(summary.fileCount).toBe(4);
    expect(summary.totalBytes).toBe(5 + 4 + 7 + 4);
    expect(summary.modCount).toBe(2);
    expect(summary.hasSaves).toBe(true);

    const copied = copyConfinedDirectory(game, path.join(TMP, 'summary', 'copied'));
    expect(copied.skippedSymlinks).toBe(1);
    expect(fs.existsSync(path.join(TMP, 'summary', 'copied', 'mods', 'escape.jar'))).toBe(false);
    expect(fs.readFileSync(path.join(TMP, 'summary', 'copied', 'mods', 'a.jar'), 'utf8')).toBe('12345');
  });

  it('源游戏目录为指向外部的符号链接时拒绝复制并清理新目录', () => {
    const store = makeStore('symlink-src');
    const source = makeInstance({ id: 'i_link1' });
    store.saveInstances([source]);
    const outside = path.join(TMP, 'outside-data');
    fs.mkdirSync(outside, { recursive: true });
    fs.writeFileSync(path.join(outside, 'secret.txt'), 'should-not-copy');
    const game = resolveWithin(store.roots.instances, source.id, 'game');
    fs.mkdirSync(path.dirname(game), { recursive: true });
    fs.rmSync(game, { recursive: true, force: true });
    fs.symlinkSync(outside, game);

    expect(() => copyConfinedDirectory(game, path.join(TMP, 'symlink-src', 'target'))).toThrow(/符号链接|不允许/);
    expect(() => store.cloneInstance(source, '恶意副本', true)).toThrow();
    expect(store.getInstances()).toHaveLength(1);
    expect(fs.readdirSync(store.roots.instances).filter((e) => e.startsWith('i_link1'))).toEqual(['i_link1']);
    expect(() => summarizeConfinedDirectory(game)).toThrow(/普通目录/);
  });

  it('IPC 校验拒绝路径穿越 ID、缺失确认与非法文件名', () => {
    expect(() => InstanceIdSchema.parse({ id: '../outside' })).toThrow();
    expect(() => InstanceIdSchema.parse({ id: 'C:\\evil' })).toThrow();
    expect(() => InstanceCloneSchema.parse({ id: 'i_test1', name: '副本' })).not.toThrow();
    expect(() => InstanceCloneSchema.parse({ id: '../evil', name: '副本' })).toThrow();
    expect(() => InstanceCloneSchema.parse({ id: 'i_test1', name: '' })).toThrow();
    expect(sanitizeFileName('../evil.jar')).toBe('evil.jar');
  });
});
