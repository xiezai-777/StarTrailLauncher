import { describe, expect, it } from 'vitest';
import path from 'node:path';
import {
  assertRelativeSafe, initRoots, resolveWithin, sanitizeFileName, PathSafetyError,
} from '../src/main/paths';
import { buildLaunchCommand, parseUserJvmArgs, resolveGameDir, resolveModsDir, substitute } from '../src/main/mc/command';
import { resolveVersionChain, writeVersionJson, type VersionJson } from '../src/main/mc/version';
import type { Instance } from '../src/shared/types';
import fs from 'node:fs';

const TMP = path.join(process.cwd(), 'tests', '.tmp', 'command-path');
fs.rmSync(TMP, { recursive: true, force: true });
const roots = initRoots(path.join(TMP, 'data'));

const base: VersionJson = {
  id: '1.21.4',
  type: 'release',
  mainClass: 'net.minecraft.client.main.Main',
  assets: '21',
  assetIndex: { id: '21', sha1: 'a'.repeat(40), size: 10, url: 'https://example.invalid/idx' },
  downloads: { client: { sha1: 'b'.repeat(40), size: 10, url: 'https://example.invalid/client' } },
  libraries: [
    {
      name: 'com.example:lib:1.0',
      downloads: {
        artifact: { path: 'com/example/lib/1.0/lib-1.0.jar', sha1: '1'.repeat(40), size: 1, url: 'https://example.invalid/lib.jar' },
      },
    },
  ],
  arguments: {
    jvm: ['-Djava.library.path=${natives_directory}', '-Dlauncher=${launcher_name}/${launcher_version}'],
    game: [
      '--username', '${auth_player_name}',
      '--version', '${version_name}',
      '--gameDir', '${game_directory}',
      '--assetsDir', '${assets_root}',
      '--assetIndex', '${assets_index_name}',
      '--uuid', '${auth_uuid}',
      '--accessToken', '${auth_access_token}',
      '--userType', '${user_type}',
      '--width', '${resolution_width}',
      '--height', '${resolution_height}',
    ],
  },
  logging: {
    client: {
      argument: '-Dlog4j.configurationFile=${path}',
      file: { id: 'client-1.21.4.xml', sha1: 'c'.repeat(40), size: 1, url: 'https://example.invalid/log.xml' },
      type: 'log4j2-xml',
    },
  },
  javaVersion: { component: 'java-runtime-gamma', majorVersion: 21 },
};

writeVersionJson(roots, '1.21.4', base);
const resolved = resolveVersionChain(roots, '1.21.4');

const instance: Instance = {
  id: 'i_test',
  name: '测试实例',
  versionId: '1.21.4',
  loader: 'vanilla',
  gameDirMode: 'isolated',
  memoryMb: 4096,
  windowWidth: 1600,
  windowHeight: 900,
  fullscreen: false,
  jvmArgs: '-Dfoo="bar baz" -jar evil.jar -cp /tmp -Xmx999M',
  accent: '#5ec8c8',
  createdAt: '',
  updatedAt: '',
};

describe('路径安全', () => {
  it('拒绝穿越、绝对路径与盘符', () => {
    expect(() => assertRelativeSafe('../secrets')).toThrow(PathSafetyError);
    expect(() => assertRelativeSafe('/etc/passwd')).toThrow(PathSafetyError);
    expect(() => assertRelativeSafe('C:\\Windows\\System32')).toThrow(PathSafetyError);
    expect(() => assertRelativeSafe('a/../../b')).toThrow(PathSafetyError);
    expect(() => assertRelativeSafe('a\0b')).toThrow(PathSafetyError);
    expect(assertRelativeSafe('versions/1.21.4/1.21.4.json')).toBe(path.join('versions', '1.21.4', '1.21.4.json'));
    expect(() => resolveWithin(roots.data, 'instances', '../../outside')).toThrow(PathSafetyError);
    expect(resolveWithin(roots.data, 'instances', 'i_test', 'game')).toContain('i_test');
  });

  it('清理文件名中的危险字符与 Windows 保留名', () => {
    expect(sanitizeFileName('../../evil:mod?.jar')).toBe('evil_mod_.jar');
    expect(sanitizeFileName('CON.jar')).toBe('_CON.jar');
    expect(sanitizeFileName('   ')).toBe('file');
  });

  it('按隔离/共享模式解析游戏与模组目录', () => {
    expect(resolveGameDir(roots, instance)).toBe(path.join(roots.instances, 'i_test', 'game'));
    expect(resolveModsDir(roots, instance)).toBe(path.join(roots.instances, 'i_test', 'game', 'mods'));
    const shared = { ...instance, gameDirMode: 'shared' as const };
    expect(resolveGameDir(roots, shared)).toBe(roots.data);
  });
});

describe('JVM 与游戏命令构建', () => {
  it('替换全部占位符并隐藏访问令牌', () => {
    const token = 'secret-access-token-12345';
    const built = buildLaunchCommand({
      javaPath: 'C:\\Java\\bin\\java.exe',
      resolved,
      roots,
      gameDir: resolveGameDir(roots, instance),
      instance,
      auth: { username: 'Alex', uuid: '12345678-1234-1234-1234-123456789abc', accessToken: token, xuid: 'xuid-1' },
      clientId: 'my-client-id',
      platform: 'win32',
    });
    expect(built.args[0]).toBe('C:\\Java\\bin\\java.exe');
    expect(built.args).toContain('-Xmx4096M');
    expect(built.args).toContain('-cp');
    expect(built.args.join(' ')).toContain(';'); // Windows classpath separator
    expect(built.args.join(' ')).toContain('net.minecraft.client.main.Main');
    expect(built.args.join(' ')).toContain(`${roots.natives}${path.sep}1.21.4${path.sep}lib`);
    expect(built.args.join(' ')).toContain('client-1.21.4.xml');
    expect(built.args.join(' ')).toContain('12345678123412341234123456789abc');
    expect(built.args.join(' ')).toContain('1600');
    expect(built.args.join(' ')).toContain(token);
    expect(built.safePreview).not.toContain(token);
    expect(built.safePreview).toContain('<REDACTED>');
    expect(built.warnings.some((w) => w.includes('不安全的 JVM 参数'))).toBe(true);
    expect(built.args.join(' ')).not.toContain('evil.jar');
    expect(built.args.join(' ')).not.toContain('Xmx999M');
    expect(built.args).toContain('-Dfoo=bar baz');
  });

  it('过滤危险 JVM 参数并保留合法参数', () => {
    const parsed = parseUserJvmArgs('-Dfoo=bar -XX:+UseG1GC -jar x.jar --class-path y -cp z -javaagent:a.jar');
    expect(parsed.flags).toEqual(['-Dfoo=bar', '-XX:+UseG1GC']);
    expect(parsed.blocked.length).toBe(4);
  });

  it('substitute 不把 $ 当特殊替换符', () => {
    expect(substitute('a=${x} b=$&', { x: 'value$1' })).toBe('a=value$1 b=$&');
  });
});
