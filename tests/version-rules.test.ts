import { describe, expect, it } from 'vitest';
import fs from 'node:fs';
import path from 'node:path';
import {
  buildMavenUrl,
  expandArguments,
  filterReleaseVersions,
  libraryArtifacts,
  resolveVersionChain,
  rulesAllow,
  writeVersionJson,
  type VersionJson,
} from '../src/main/mc/version';
import { requiredJavaMajor, parseJavaVersion } from '../src/main/mc/java';
import { initRoots } from '../src/main/paths';
import type { VersionManifest } from '../src/shared/types';

const TMP = path.join(process.cwd(), 'tests', '.tmp', 'version-rules');
fs.rmSync(TMP, { recursive: true, force: true });
const roots = initRoots(path.join(TMP, 'data'));

describe('版本规则与继承解析', () => {
  it('按操作系统、架构与特性评估规则', () => {
    expect(rulesAllow(undefined)).toBe(true);
    expect(rulesAllow([{ action: 'allow', os: { name: 'windows' } }], { os: 'windows' })).toBe(true);
    expect(rulesAllow([{ action: 'allow', os: { name: 'osx' } }], { os: 'windows' })).toBe(false);
    expect(rulesAllow([
      { action: 'allow', os: { name: 'windows' } },
      { action: 'disallow', os: { arch: 'x86' } },
    ], { os: 'windows', arch: 'x64' })).toBe(true);
    expect(rulesAllow([
      { action: 'allow', os: { name: 'windows' } },
      { action: 'disallow', os: { arch: 'x86' } },
    ], { os: 'windows', arch: 'x86' })).toBe(false);
    expect(rulesAllow([
      { action: 'allow', features: { has_custom_resolution: true } },
      { action: 'disallow', features: { is_demo_user: true } },
    ], { features: { has_custom_resolution: true } })).toBe(true);
    expect(rulesAllow([
      { action: 'allow', features: { has_custom_resolution: true } },
      { action: 'disallow', features: { is_demo_user: true } },
    ], { features: {} })).toBe(false);
  });

  it('展开参数并应用规则过滤', () => {
    const args = expandArguments([
      { value: ['--width', '${resolution_width}'] },
      { rules: [{ action: 'allow', features: { has_custom_resolution: true } }], value: '--height' },
      { rules: [{ action: 'allow', features: { is_demo_user: true } }], value: '--demo' },
    ], undefined, { has_custom_resolution: true });
    expect(args).toEqual(['--width', '${resolution_width}', '--height']);
    expect(expandArguments(undefined, '--username ${auth_player_name} --version ${version_name}'))
      .toEqual(['--username', '${auth_player_name}', '--version', '${version_name}']);
  });

  it('筛选正式版/快照并保留最新信息', () => {
    const manifest: VersionManifest = {
      latest: { release: '1.21.4', snapshot: '26.4.1' },
      versions: [
        { id: '1.21.4', type: 'release', url: 'https://example.invalid/a', time: '', releaseTime: '' },
        { id: '26.4.1', type: 'snapshot', url: 'https://example.invalid/b', time: '', releaseTime: '' },
      ],
    };
    expect(filterReleaseVersions(manifest, 'release').map((v) => v.id)).toEqual(['1.21.4']);
    expect(filterReleaseVersions(manifest, 'snapshot').map((v) => v.id)).toEqual(['26.4.1']);
    expect(filterReleaseVersions(manifest, 'all')).toHaveLength(2);
  });

  it('解析继承链并合并库与参数', () => {
    const base: VersionJson = {
      id: '1.20.1',
      type: 'release',
      mainClass: 'net.minecraft.client.main.Main',
      assets: '1.20',
      assetIndex: { id: '1.20', sha1: 'a'.repeat(40), size: 100, url: 'https://example.invalid/idx' },
      downloads: { client: { sha1: 'b'.repeat(40), size: 20, url: 'https://example.invalid/client' } },
      libraries: [
        { name: 'com.example:base:1.0', downloads: { artifact: { path: 'com/example/base/1.0/base-1.0.jar', sha1: 'c'.repeat(40), size: 10, url: 'https://example.invalid/base.jar' } } },
        { name: 'com.example:mac-only:1.0', rules: [{ action: 'allow', os: { name: 'osx' } }] },
      ],
      arguments: { game: ['--base'], jvm: ['-Dbase=1'] },
      javaVersion: { component: 'jre-legacy', majorVersion: 17 },
    };
    const child: VersionJson = {
      id: 'fabric-1.20.1-0.16.0',
      inheritsFrom: '1.20.1',
      jar: '1.20.1',
      mainClass: 'net.fabricmc.loader.impl.launch.knot.KnotClient',
      libraries: [
        { name: 'net.fabricmc:fabric-loader:0.16.0', downloads: { artifact: { path: 'net/fabricmc/fabric-loader/0.16.0/fabric-loader-0.16.0.jar', sha1: 'd'.repeat(40), size: 30, url: 'https://example.invalid/fabric.jar' } } },
      ],
      arguments: { game: ['--fabric'], jvm: ['-Dfabric=1'] },
    };
    writeVersionJson(roots, '1.20.1', base);
    writeVersionJson(roots, 'fabric-1.20.1-0.16.0', child);

    const resolved = resolveVersionChain(roots, 'fabric-1.20.1-0.16.0');
    expect(resolved.chain).toEqual(['1.20.1', 'fabric-1.20.1-0.16.0']);
    expect(resolved.jarId).toBe('1.20.1');
    expect(resolved.mainClass).toBe('net.fabricmc.loader.impl.launch.knot.KnotClient');
    expect(resolved.libraries.map((l) => l.name)).toEqual([
      'net.fabricmc:fabric-loader:0.16.0', 'com.example:base:1.0',
    ]);
    expect(resolved.gameArguments).toEqual(['--base', '--fabric']);
    expect(resolved.javaMajor).toBe(17);
    expect(resolved.assetIndex.id).toBe('1.20');
  });

  it('检测继承循环并抛出错误', () => {
    writeVersionJson(roots, 'loop-a', { id: 'loop-a', inheritsFrom: 'loop-b', mainClass: 'X' });
    writeVersionJson(roots, 'loop-b', { id: 'loop-b', inheritsFrom: 'loop-a', mainClass: 'X' });
    expect(() => resolveVersionChain(roots, 'loop-a')).toThrow(/循环/);
  });

  it('正确构造 Maven 回退地址与原生库分类', () => {
    expect(buildMavenUrl('org.lwjgl:lwjgl-glfw:3.3.3:natives-windows', 'https://libraries.minecraft.net/'))
      .toBe('https://libraries.minecraft.net/org/lwjgl/lwjgl-glfw/3.3.3/lwjgl-glfw-3.3.3-natives-windows.jar');
    expect(buildMavenUrl('bad-coords')).toBeNull();
    const specs = libraryArtifacts({
      name: 'org.lwjgl:lwjgl:3.3.3',
      natives: { windows: 'natives-windows', linux: 'natives-linux' },
      downloads: {
        artifact: { path: 'org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3.jar', sha1: '1'.repeat(40), size: 1, url: 'https://example.invalid/a.jar' },
        classifiers: {
          'natives-windows': { path: 'org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-windows.jar', sha1: '2'.repeat(40), size: 2, url: 'https://example.invalid/win.jar' },
          'natives-linux': { path: 'org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-linux.jar', sha1: '3'.repeat(40), size: 3, url: 'https://example.invalid/linux.jar' },
        },
      },
    });
    expect(specs).toHaveLength(2);
    expect(libraryArtifacts({
      name: 'org.lwjgl:lwjgl:3.3.3',
      natives: { windows: 'natives-windows', linux: 'natives-linux' },
      downloads: {
        classifiers: {
          'natives-windows': { path: 'org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-windows.jar', sha1: '2'.repeat(40), size: 2, url: 'https://example.invalid/win.jar' },
        },
      },
    }, 'windows')[0].path).toContain('natives-windows');
  });

  it('按 Minecraft 版本判断所需 Java 主版本并解析 java -version', () => {
    expect(requiredJavaMajor('1.16.5')).toBe(8);
    expect(requiredJavaMajor('1.18.2')).toBe(17);
    expect(requiredJavaMajor('1.20.4')).toBe(17);
    expect(requiredJavaMajor('1.20.5')).toBe(21);
    expect(requiredJavaMajor('26.4.1')).toBe(25); // 26.x 使用 java-runtime-epsilon (Java 25)
    expect(requiredJavaMajor('1.21')).toBe(21);
    expect(requiredJavaMajor('1.21.4')).toBe(21);
    expect(parseJavaVersion('openjdk version "21.0.5" 2024-10-15')).toEqual({ version: '21.0.5', major: 21 });
    expect(parseJavaVersion('java version "1.8.0_392"')).toEqual({ version: '1.8.0_392', major: 8 });
  });
});
