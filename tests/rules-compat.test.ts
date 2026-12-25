import { describe, expect, it } from 'vitest';
import fs from 'node:fs';
import path from 'node:path';
import { initRoots } from '../src/main/paths';
import {
  expandArguments,
  libraryArtifactSpec,
  libraryNativeSpec,
  mergeVersionChain,
  resolveVersionChain,
  rulesAllow,
  writeVersionJson,
  type VersionJson,
} from '../src/main/mc/version';
import { buildLaunchCommand } from '../src/main/mc/command';

const TMP = path.join(process.cwd(), 'tests', '.tmp', 'rules-compat');
fs.rmSync(TMP, { recursive: true, force: true });
const roots = initRoots(path.join(TMP, 'data'));

describe('规则、架构特性与继承边界', () => {
  it('支持 !feature 取反与 Windows os.version 正则匹配', () => {
    expect(rulesAllow([
      { action: 'allow', features: { '!is_demo_user': true } },
    ], { features: { is_demo_user: false } })).toBe(true);
    expect(rulesAllow([
      { action: 'allow', features: { '!is_demo_user': true } },
    ], { features: { is_demo_user: true } })).toBe(false);
    expect(rulesAllow([
      { action: 'allow', os: { name: 'windows', version: '^10\\.' } },
    ], { os: 'windows', osVersion: '10.0.22631', features: {} })).toBe(true);
    expect(rulesAllow([
      { action: 'allow', os: { name: 'windows', version: '^10\\.' } },
    ], { os: 'windows', osVersion: '6.1.7601', features: {} })).toBe(false);
    expect(expandArguments([
      { rules: [{ action: 'allow', features: { '!is_demo_user': true } }], value: '--realms' },
    ], undefined, { is_demo_user: false })).toEqual(['--realms']);
  });

  it('按 windows-x64/windows-arm64 键优先选择原生 classifier 并展开 ${arch}', () => {
    const lib = {
      name: 'org.lwjgl:lwjgl:3.3.3',
      natives: { windows: 'natives-windows-${arch}', 'windows-arm64': 'natives-windows-arm64' },
      downloads: {
        classifiers: {
          'natives-windows-x64': { path: 'p/x64.jar', sha1: 'a'.repeat(40), size: 1, url: 'https://example.invalid/x64' },
          'natives-windows-arm64': { path: 'p/arm64.jar', sha1: 'b'.repeat(40), size: 1, url: 'https://example.invalid/arm64' },
        },
      },
    };
    expect(libraryNativeSpec(lib, 'windows', 'x64')?.path).toBe('p/x64.jar');
    expect(libraryNativeSpec(lib, 'windows', 'arm64')?.path).toBe('p/arm64.jar');
  });

  it('Fabric profile 顶层 sha1/size 参与校验而非静默跳过', () => {
    const spec = libraryArtifactSpec({
      name: 'net.fabricmc:fabric-loader:0.16.10',
      url: 'https://maven.fabricmc.net/net/fabricmc/fabric-loader/0.16.10/fabric-loader-0.16.10.jar',
      sha1: 'c'.repeat(40),
      size: 1234,
    });
    expect(spec).toEqual({
      url: 'https://maven.fabricmc.net/net/fabricmc/fabric-loader/0.16.10/fabric-loader-0.16.10.jar',
      path: 'net/fabricmc/fabric-loader/0.16.10/fabric-loader-0.16.10.jar',
      sha1: 'c'.repeat(40),
      size: 1234,
    });
  });

  it('继承链保留中间祖先的 jar，并正确处理 legacy 子版本覆盖', () => {
    const base: VersionJson = {
      id: '1.12.2', jar: '1.12.2-base', mainClass: 'net.minecraft.client.main.Main',
      assets: '1.12', assetIndex: { id: '1.12', sha1: 'a'.repeat(40), size: 1, url: 'https://example.invalid/i' },
      minecraftArguments: '--username ${auth_player_name} --version ${version_name}',
      libraries: [{ name: 'com.example:parent:1.0' }],
    };
    const mid: VersionJson = { id: 'mid', inheritsFrom: '1.12.2' };
    const child: VersionJson = {
      id: 'forge-child', inheritsFrom: 'mid', mainClass: 'net.minecraft.launchwrapper.Launch',
      minecraftArguments: '--username ${auth_player_name} --version ${version_name} --forge',
    };
    const resolved = mergeVersionChain([base, mid, child], 'forge-child');
    expect(resolved.jarId).toBe('1.12.2-base');
    expect(resolved.mainClass).toBe('net.minecraft.launchwrapper.Launch');
    expect(resolved.gameArguments).toEqual(['--username', '${auth_player_name}', '--version', '${version_name}', '--forge']);
  });

  it('旧版父版本 + 现代子版本的参数合并不丢失 legacy game 参数', () => {
    const base: VersionJson = {
      id: '1.12.2', mainClass: 'net.minecraft.client.main.Main',
      assets: '1.12', assetIndex: { id: '1.12', sha1: 'a'.repeat(40), size: 1, url: 'https://example.invalid/i' },
      minecraftArguments: '--username ${auth_player_name} --version ${version_name}',
    };
    const child: VersionJson = {
      id: 'derived', inheritsFrom: '1.12.2',
      arguments: { game: ['--extra'], jvm: ['-Dchild=1'] },
    };
    const resolved = mergeVersionChain([base, child], 'derived');
    expect(resolved.gameArguments).toEqual(['--username', '${auth_player_name}', '--version', '${version_name}', '--extra']);
    expect(resolved.jvmArguments).toEqual(['-Dchild=1']);
  });

  it('启动命令跳过 jvmArguments 中重复的 -cp ${classpath} 并保留真实 version_type', () => {
    const json: VersionJson = {
      id: '26.4.1', type: 'snapshot', mainClass: 'net.minecraft.client.main.Main',
      assets: '26', assetIndex: { id: '26', sha1: 'a'.repeat(40), size: 1, url: 'https://example.invalid/i' },
      arguments: { jvm: ['-Djava.library.path=${natives_directory}', '-cp', '${classpath}'], game: ['--version', '${version_name}', '--versionType', '${version_type}'] },
    };
    writeVersionJson(roots, json.id, json);
    const built = buildLaunchCommand({
      javaPath: 'java',
      resolved: resolveVersionChain(roots, json.id),
      roots,
      gameDir: roots.data,
      instance: { memoryMb: 2048, windowWidth: 1280, windowHeight: 720, fullscreen: false, jvmArgs: '' },
      auth: { username: 'Alex', uuid: '00000000-0000-0000-0000-000000000000', accessToken: 'tok' },
    });
    expect(built.args.filter((a) => a === '-cp')).toHaveLength(1);
    expect(built.args).toContain('snapshot');
    expect(built.args).toContain('-Djava.library.path=' + path.join(roots.natives, '26.4.1', 'lib'));
  });
});
