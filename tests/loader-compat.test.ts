import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';
import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import axios from 'axios';
import { FABRIC_META } from '../src/shared/constants';

const routed = vi.hoisted(() => ({ baseUrl: '' }));

vi.mock('../src/main/http', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../src/main/http')>();
  return {
    ...actual,
    getJson: (url: string, opts?: Parameters<typeof actual.getJson>[1]) => {
      if (url.startsWith(FABRIC_META)) {
        return actual.getJson(`${routed.baseUrl}/fabric${url.slice(FABRIC_META.length)}`, opts);
      }
      return actual.getJson(url, opts);
    },
  };
});

import { sha1Buffer } from '../src/main/http';
import { initRoots, type DataRoots } from '../src/main/paths';
import type { TaskContext } from '../src/main/tasks';
import type { LoaderOption } from '../src/main/mc/loaders';
import {
  candidateJavaExe,
  detectJava,
  findOnPath,
  inspectJava,
  minecraftVersionFromId,
  parseJavaArchitecture,
  parseJavaVersion,
  requiredJavaMajor,
} from '../src/main/mc/java';
import { LoaderDiscovery, neoForgeToMcVersion } from '../src/main/mc/loaders';
import { writeVersionJson } from '../src/main/mc/version';

const TMP = path.join(process.cwd(), 'tests', '.tmp', 'loader-compat');
fs.rmSync(TMP, { recursive: true, force: true });

const files = new Map<string, Buffer>();
let server: http.Server;
let baseUrl = '';
let mavenSpy: ReturnType<typeof vi.spyOn>;

function makeCtx() {
  const ctx: TaskContext = {
    signal: new AbortController().signal,
    progress: () => {},
    message: () => {},
    setTitle: () => {},
  };
  return ctx;
}

function makeFakeJava(name: string, versionOutput: string): string {
  fs.mkdirSync(TMP, { recursive: true });
  const script = path.join(TMP, name);
  fs.writeFileSync(script, `#!/bin/sh
if [ "$1" = "-version" ]; then
  printf '%s\\n' '${versionOutput.replace(/'/g, "'\\''")}' >&2
  exit 0
fi
if [ "$1" = "-jar" ]; then
  printf '%s\\n' "$*" >> "$FAKE_INSTALLER_LOG"
  if [ ! -f "$4/launcher_profiles.json" ]; then
    echo "missing launcher_profiles.json" >&2
    exit 42
  fi
  id="$FAKE_INSTALLER_ID"
  mc="$FAKE_INSTALLER_MC"
  mkdir -p "$4/versions/$id"
  cat > "$4/versions/$id/$id.json" <<EOF
{"id":"$id","inheritsFrom":"$mc","mainClass":"$FAKE_INSTALLER_MAINCLASS","libraries":[]}
EOF
  exit \${FAKE_INSTALLER_EXIT:-0}
fi
exit 1
`, 'utf8');
  fs.chmodSync(script, 0o755);
  return script;
}

beforeAll(async () => {
  server = http.createServer((req, res) => {
    const body = files.get(req.url ?? '/');
    if (!body) {
      res.writeHead(404);
      res.end('not found');
      return;
    }
    res.writeHead(200, { 'Content-Length': String(body.length) });
    res.end(body);
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const addr = server.address();
  if (!addr || typeof addr === 'string') throw new Error('无法启动测试服务器');
  baseUrl = `http://127.0.0.1:${addr.port}`;
  routed.baseUrl = baseUrl;
  files.set('/fabric/versions/loader/1.20.1', Buffer.from(JSON.stringify([
    { loader: { version: '0.16.10', stable: true, maven: 'net.fabricmc:fabric-loader:0.16.10' }, intermediary: { version: 'v2' } },
    { loader: { version: '0.17.0', stable: false, maven: 'net.fabricmc:fabric-loader:0.17.0' } },
    { game: { id: '1.20.1' } },
  ])));
  files.set('/fabric/versions/loader/1.20.1-bad', Buffer.from(JSON.stringify({ error: 'unexpected object' })));
  mavenSpy = vi.spyOn(axios, 'get').mockImplementation(async (url: string) => {
    if (url.endsWith('.sha1')) {
      return { data: files.get(new URL(url).pathname)?.toString('utf8') ?? '' };
    }
    return { data: '<metadata><versions></versions></metadata>' };
  });
});

afterAll(async () => {
  mavenSpy.mockRestore();
  await new Promise<void>((resolve) => server.close(() => resolve()));
});

describe('Java 发现、版本与 Windows 路径', () => {
  it('解析带引号、无引号、EA 与旧版 java -version 输出，并识别 JVM 位数', () => {
    expect(parseJavaVersion('openjdk version "21.0.5" 2024-10-15')).toEqual({ version: '21.0.5', major: 21 });
    expect(parseJavaVersion('java version "1.8.0_392"')).toEqual({ version: '1.8.0_392', major: 8 });
    expect(parseJavaVersion('Picked up JAVA_TOOL_OPTIONS: -Xmx1g\nopenjdk 17.0.9 2023-10-17\nOpenJDK 64-Bit Server VM')).toEqual({ version: '17.0.9', major: 17 });
    expect(parseJavaVersion('openjdk version "21-ea" 2023-09-19')).toEqual({ version: '21-ea', major: 21 });
    expect(parseJavaVersion('not a java version')).toBeNull();
    expect(parseJavaArchitecture('OpenJDK 64-Bit Server VM')).toBe('x64');
    expect(parseJavaArchitecture('Java HotSpot(TM) Client VM (32-Bit)')).toBe('x86');
  });

  it('按 Minecraft 版本与加载器派生 ID 判断所需 Java 主版本', () => {
    expect(minecraftVersionFromId('fabric-1.21.4-0.16.10')).toBe('1.21.4');
    expect(minecraftVersionFromId('1.20.1-forge-47.2.0')).toBe('1.20.1');
    expect(minecraftVersionFromId('neoforge-21.1.77')).toBe('1.21.1');
    expect(minecraftVersionFromId('neoforge-20.4.237')).toBe('1.20.4');
    expect(requiredJavaMajor('1.16.5')).toBe(8);
    expect(requiredJavaMajor('1.17.1')).toBe(16);
    expect(requiredJavaMajor('1.18.2')).toBe(17);
    expect(requiredJavaMajor('1.20.4')).toBe(17);
    expect(requiredJavaMajor('1.20.5')).toBe(21);
    expect(requiredJavaMajor('1.21')).toBe(21);
    expect(requiredJavaMajor('fabric-1.21.4-0.16.10')).toBe(21);
    expect(requiredJavaMajor('1.21.1-forge-52.0.25')).toBe(21);
    expect(requiredJavaMajor('neoforge-21.1.77')).toBe(21);
    expect(requiredJavaMajor('neoforge-20.4.237')).toBe(17);
  });

  it('Windows 下 JAVA_HOME/安装目录正确拼接 bin\\java.exe（含已含 bin 的情况）', () => {
    const original = process.platform;
    try {
      Object.defineProperty(process, 'platform', { value: 'win32', configurable: true });
      expect(candidateJavaExe('C:\\Program Files\\Java\\jdk-21')).toBe('C:\\Program Files\\Java\\jdk-21\\bin\\java.exe');
      expect(candidateJavaExe('C:\\Program Files\\Java\\jdk-21\\bin')).toBe('C:\\Program Files\\Java\\jdk-21\\bin\\java.exe');
      expect(candidateJavaExe('C:\\Program Files\\Java\\jdk-21\\')).toBe('C:\\Program Files\\Java\\jdk-21\\bin\\java.exe');
    } finally {
      Object.defineProperty(process, 'platform', { value: original, configurable: true });
    }
  });

  it('真实执行 java -version 并通过 PATH/JAVA_HOME/manual 发现运行时', async () => {
    const java = makeFakeJava('java21', 'openjdk version "21.0.5" 2024-10-15\nOpenJDK 64-Bit Server VM');
    const info = await inspectJava(java, 'manual');
    expect(info).toMatchObject({ major: 21, version: '21.0.5', architecture: 'x64', source: 'manual', valid: true });
    expect(info?.path).toBe(path.resolve(java));

    const oldJava = await detectJava(java);
    expect(oldJava.some((j) => j.major === 21 && j.source === 'manual')).toBe(true);

    const binDir = path.join(TMP, 'path-bin');
    fs.mkdirSync(binDir, { recursive: true });
    fs.copyFileSync(java, path.join(binDir, 'java'));
    const previousPath = process.env.PATH;
    const previousHome = process.env.JAVA_HOME;
    try {
      process.env.PATH = `${binDir}${path.delimiter}${previousPath ?? ''}`;
      process.env.JAVA_HOME = `"${binDir}"`;
      expect(await findOnPath('java')).toBe(path.join(binDir, 'java'));
      const found = await detectJava();
      expect(found.some((j) => j.major === 21 && j.path === path.join(binDir, 'java'))).toBe(true);
      const paths = found.map((j) => j.path);
      expect(new Set(paths.map((p) => p.toLowerCase())).size).toBe(paths.length);
    } finally {
      process.env.PATH = previousPath;
      if (previousHome === undefined) delete process.env.JAVA_HOME;
      else process.env.JAVA_HOME = previousHome;
    }
  });
});

describe('Fabric/Forge/NeoForge 元数据与兼容性', () => {
  it('解析 Fabric 官方 API 的嵌套 loader 字段并对异常响应给出警告', async () => {
    const roots: DataRoots = initRoots(path.join(TMP, 'fabric-api'));
    const discovery = new LoaderDiscovery(roots);
    const res = await discovery.list('1.20.1');
    expect(res.warnings).toEqual([]);
    expect(res.fabric).toHaveLength(2);
    expect(res.fabric[0]).toMatchObject({
      loader: 'fabric', version: '0.16.10', mcVersion: '1.20.1', recommended: true,
      note: 'intermediary v2',
      profileUrl: 'https://meta.fabricmc.net/v2/versions/loader/1.20.1/0.16.10/profile/json',
    });
    expect(res.fabric[1].recommended).toBe(false);

    const bad = await discovery.list('1.20.1-bad');
    expect(bad.fabric).toEqual([]);
    expect(bad.warnings.some((w) => w.includes('Fabric') && w.includes('格式异常'))).toBe(true);
  });

  it('NeoForge 版本号到 Minecraft 版本映射覆盖 20.x/21.x/26.x', () => {
    expect(neoForgeToMcVersion('20.4.237')).toBe('1.20.4');
    expect(neoForgeToMcVersion('21.0.143')).toBe('1.21');
    expect(neoForgeToMcVersion('21.1.77')).toBe('1.21.1');
    expect(neoForgeToMcVersion('26.1.2.71')).toBe('26.1');
    expect(neoForgeToMcVersion('invalid')).toBeNull();
  });

  it('准确识别 Forge 与 NeoForge 安装器生成的版本目录，拒绝不匹配项', () => {
    const roots = initRoots(path.join(TMP, 'find-installed'));
    const discovery = new LoaderDiscovery(roots);
    writeVersionJson(roots, '1.20.1-forge-47.2.0', {
      id: '1.20.1-forge-47.2.0', inheritsFrom: '1.20.1', mainClass: 'cpw.mods.modlauncher.Launcher',
    });
    writeVersionJson(roots, 'neoforge-21.1.1', {
      id: 'neoforge-21.1.1', inheritsFrom: '1.21.1', mainClass: 'cpw.mods.modlauncher.Launcher',
    });
    writeVersionJson(roots, 'neoforge-21.1.2', {
      id: 'neoforge-21.1.2', inheritsFrom: '1.21.1', mainClass: 'cpw.mods.modlauncher.Launcher',
    });
    const forge: LoaderOption = { loader: 'forge', version: '47.2.0', mcVersion: '1.20.1', installerUrl: `${baseUrl}/forge.jar` };
    const neo: LoaderOption = { loader: 'neoforge', version: '21.1.1', mcVersion: '1.21.1', installerUrl: `${baseUrl}/neoforge.jar` };
    expect(discovery.findInstalledLoaderVersion(forge)).toBe('1.20.1-forge-47.2.0');
    expect(discovery.findInstalledLoaderVersion(neo)).toBe('neoforge-21.1.1');
    expect(() => discovery.findInstalledLoaderVersion({ ...forge, version: '47.3.0' })).toThrow(/未生成可识别/);
    expect(() => discovery.findInstalledLoaderVersion({ ...neo, version: '21.1.99' })).toThrow(/未生成可识别/);
  });
});

describe('官方安装器调用 fixture 模拟（非真实 Forge/NeoForge 安装器）', () => {
  const installerBody = Buffer.from('fake-installer-jar-bytes');
  const installerSha1 = sha1Buffer(installerBody);
  let java21: string;
  let java8x86: string;
  let logFile: string;
  const envBackup: Record<string, string | undefined> = {};

  beforeAll(() => {
    java21 = makeFakeJava('java21-installer', 'openjdk version "21.0.5" 2024-10-15\nOpenJDK 64-Bit Server VM');
    java8x86 = makeFakeJava('java8-x86-installer', 'java version "1.8.0_392"\nJava HotSpot(TM) Client VM (32-Bit)');
    files.set('/neoforge-21.1.1-installer.jar', installerBody);
    files.set('/neoforge-21.1.1-installer.jar.sha1', Buffer.from(`${installerSha1}\n`));
    files.set('/forge-1.12.2-14.23.5.2859-installer.jar', installerBody);
    files.set('/forge-1.20.1-47.2.0-installer.jar', installerBody);
    files.set('/bad-installer.jar', Buffer.from('tampered-installer'));
    files.set('/bad-installer.jar.sha1', Buffer.from(`${'0'.repeat(40)}\n`));
    logFile = path.join(TMP, 'installer.log');
    for (const key of ['FAKE_INSTALLER_LOG', 'FAKE_INSTALLER_ID', 'FAKE_INSTALLER_MC', 'FAKE_INSTALLER_MAINCLASS', 'FAKE_INSTALLER_EXIT']) {
      envBackup[key] = process.env[key];
    }
    process.env.FAKE_INSTALLER_LOG = logFile;
  });

  afterAll(() => {
    for (const [key, value] of Object.entries(envBackup)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  });

  it('校验安装器 .sha1、创建 launcher_profiles.json 并识别 NeoForge 安装结果', async () => {
    const roots = initRoots(path.join(TMP, 'neo-success'));
    fs.rmSync(logFile, { force: true });
    process.env.FAKE_INSTALLER_ID = 'neoforge-21.1.1';
    process.env.FAKE_INSTALLER_MC = '1.21.1';
    process.env.FAKE_INSTALLER_MAINCLASS = 'cpw.mods.modlauncher.Launcher';
    delete process.env.FAKE_INSTALLER_EXIT;

    const discovery = new LoaderDiscovery(roots);
    const option: LoaderOption = {
      loader: 'neoforge', version: '21.1.1', mcVersion: '1.21.1',
      installerUrl: `${baseUrl}/neoforge-21.1.1-installer.jar`,
    };
    let scanned = 0;
    const id = await discovery.installWithOfficialInstaller(option, java21, makeCtx(), () => {}, () => { scanned++; });
    expect(id).toBe('neoforge-21.1.1');
    expect(scanned).toBe(1);
    expect(fs.existsSync(path.join(roots.data, 'launcher_profiles.json'))).toBe(true);
    expect(sha1Buffer(fs.readFileSync(path.join(roots.temp, 'installers', 'neoforge-21.1.1-installer.jar')))).toBe(installerSha1);
    const args = fs.readFileSync(logFile, 'utf8');
    expect(args).toContain(`-jar ${path.join(roots.temp, 'installers', 'neoforge-21.1.1-installer.jar')} --installClient ${roots.data}`);
  });

  it('安装器非零退出时给出明确错误，且不会触发 detectInstalled', async () => {
    const roots = initRoots(path.join(TMP, 'neo-fail'));
    process.env.FAKE_INSTALLER_ID = 'neoforge-21.1.1';
    process.env.FAKE_INSTALLER_MC = '1.21.1';
    process.env.FAKE_INSTALLER_EXIT = '1';
    const discovery = new LoaderDiscovery(roots);
    let scanned = 0;
    await expect(discovery.installWithOfficialInstaller(
      { loader: 'neoforge', version: '21.1.1', mcVersion: '1.21.1', installerUrl: `${baseUrl}/neoforge-21.1.1-installer.jar` },
      java21,
      makeCtx(),
      () => {},
      () => { scanned++; },
    )).rejects.toThrow(/退出码 1/);
    expect(scanned).toBe(0);
    delete process.env.FAKE_INSTALLER_EXIT;
  });

  it('旧版 Forge 提前拒绝无人值守安装，避免挂起 5 分钟', async () => {
    const roots = initRoots(path.join(TMP, 'legacy-forge'));
    const discovery = new LoaderDiscovery(roots);
    await expect(discovery.installWithOfficialInstaller(
      { loader: 'forge', version: '14.23.5.2859', mcVersion: '1.12.2', installerUrl: `${baseUrl}/forge-1.12.2-14.23.5.2859-installer.jar` },
      java21,
      makeCtx(),
      () => {},
      () => {},
    )).rejects.toThrow(/不支持无人值守/);
    expect(fs.existsSync(path.join(roots.temp, 'installers'))).toBe(false);
  });

  it('安装器哈希与官方 .sha1 不符时拒绝执行安装器', async () => {
    fs.rmSync(logFile, { force: true });
    const roots = initRoots(path.join(TMP, 'installer-sha1-fail'));
    const discovery = new LoaderDiscovery(roots);
    await expect(discovery.installWithOfficialInstaller(
      { loader: 'neoforge', version: '21.1.1', mcVersion: '1.21.1', installerUrl: `${baseUrl}/bad-installer.jar` },
      java21,
      makeCtx(),
      () => {},
      () => {},
    )).rejects.toThrow(/SHA-1/);
    expect(fs.existsSync(logFile)).toBe(false);
    fs.rmSync(logFile, { force: true });
  });

  it('Java 版本或位数不足时拒绝运行安装器并说明所需版本', async () => {
    const roots = initRoots(path.join(TMP, 'java-gate'));
    const discovery = new LoaderDiscovery(roots);
    await expect(discovery.installWithOfficialInstaller(
      { loader: 'forge', version: '47.2.0', mcVersion: '1.20.1', installerUrl: `${baseUrl}/forge-1.20.1-47.2.0-installer.jar` },
      java8x86,
      makeCtx(),
      () => {},
      () => {},
    )).rejects.toThrow(/需要 Java 17\+/);
    expect(fs.existsSync(path.join(roots.temp, 'installers'))).toBe(false);
  });
});
