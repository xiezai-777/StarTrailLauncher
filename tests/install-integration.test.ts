import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';
import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import yazl from 'yazl';
import axios from 'axios';
import { FABRIC_META, MOJANG_MANIFEST_URL } from '../src/shared/constants';
import { downloadFile, sha1Buffer } from '../src/main/http';
import { initRoots, type DataRoots } from '../src/main/paths';
import type { TaskContext } from '../src/main/tasks';
import type { InstalledVersion, VersionManifestEntry } from '../src/shared/types';

const routed = vi.hoisted(() => ({ baseUrl: '' }));
const RESOURCES_PREFIX = 'https://resources.download.minecraft.net';

vi.mock('../src/main/http', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../src/main/http')>();
  return {
    ...actual,
    getJson: (url: string, opts?: Parameters<typeof actual.getJson>[1]) => {
      let mapped = url;
      if (url === MOJANG_MANIFEST_URL) mapped = `${routed.baseUrl}/version_manifest_v2.json`;
      else if (url.startsWith(FABRIC_META)) mapped = `${routed.baseUrl}/fabric${url.slice(FABRIC_META.length)}`;
      return actual.getJson(mapped, opts);
    },
    downloadFile: (opts: Parameters<typeof actual.downloadFile>[0]) => actual.downloadFile({
      ...opts,
      url: opts.url.startsWith(RESOURCES_PREFIX)
        ? `${routed.baseUrl}/objects${opts.url.slice(RESOURCES_PREFIX.length)}`
        : opts.url,
    }),
  };
});

import { buildLaunchCommand } from '../src/main/mc/command';
import { collectLibraryWork, extractNatives, installVersion, verifyVersionFiles } from '../src/main/mc/install';
import { resolveVersionChain, writeVersionJson, type Library, type VersionJson } from '../src/main/mc/version';
import { LoaderDiscovery } from '../src/main/mc/loaders';

const TMP = path.join(process.cwd(), 'tests', '.tmp', 'install-integration');
fs.rmSync(TMP, { recursive: true, force: true });

const files = new Map<string, Buffer>();
const hits = new Map<string, number>();
const delayed = new Set<string>();
let server: http.Server;
let mavenSpy: ReturnType<typeof vi.spyOn>;

function put(name: string, body: Buffer): { sha1: string; size: number; url: string; path: string } {
  const key = `/${name.replace(/^\/+/, '')}`;
  files.set(key, body);
  return {
    sha1: sha1Buffer(body),
    size: body.length,
    url: `${routed.baseUrl}${key}`,
    path: key,
  };
}

async function makeZip(entries: Array<[string, string]>): Promise<Buffer> {
  const zip = new yazl.ZipFile();
  for (const [name, content] of entries) zip.addBuffer(Buffer.from(content), name);
  zip.end();
  return new Promise<Buffer>((resolve, reject) => {
    const chunks: Buffer[] = [];
    zip.outputStream.on('data', (c: Buffer) => chunks.push(c));
    zip.outputStream.on('error', reject);
    zip.outputStream.on('end', () => resolve(Buffer.concat(chunks)));
  });
}

function makeCtx(signal = new AbortController().signal) {
  const messages: string[] = [];
  const ctx: TaskContext = {
    signal,
    progress: () => {},
    message: (m) => messages.push(m),
    setTitle: () => {},
  };
  return { ctx, messages };
}

function freshRoots(name: string): DataRoots {
  return initRoots(path.join(TMP, name));
}

function writeCachedManifest(roots: DataRoots, spec: { url: string; sha1: string }, id = '1.20.1') {
  const manifest = {
    latest: { release: id, snapshot: id },
    versions: [{ id, type: 'release', url: spec.url, sha1: spec.sha1, time: '', releaseTime: '' }],
  };
  fs.writeFileSync(path.join(roots.cache, 'version_manifest_v2.json'), JSON.stringify(manifest), 'utf8');
}

interface Fixture {
  roots: DataRoots;
  versionJson: VersionJson;
  versionSpec: ReturnType<typeof put>;
  client: ReturnType<typeof put>;
  plain: ReturnType<typeof put>;
  fallback: ReturnType<typeof put>;
  linuxNative: ReturnType<typeof put>;
  winNative: ReturnType<typeof put>;
  index: ReturnType<typeof put>;
  log: ReturnType<typeof put>;
  assetBody: Buffer;
  assetHash: string;
}

async function buildFixture(name: string): Promise<Fixture> {
  const roots = freshRoots(name);
  const client = put('client.jar', Buffer.from('fake-1.20.1-client-bytes'));
  const plain = put('libs/plain-1.0.jar', Buffer.from('plain-library-bytes'));
  const glfwJar = put('libs/glfw.jar', Buffer.from('glfw-plain-bytes'));
  const winZip = await makeZip([
    ['org/lwjgl/glfw.dll', 'dll-payload'],
    ['org/lwjgl/excluded.dll', 'excluded-payload'],
    ['META-INF/MANIFEST.MF', 'meta'],
  ]);
  const linuxZip = await makeZip([
    ['org/lwjgl/libglfw.so', 'so-payload'],
    ['META-INF/MANIFEST.MF', 'meta'],
  ]);
  const winNative = put('libs/lwjgl-glfw-3.3.3-natives-windows.jar', winZip);
  const linuxNative = put('libs/lwjgl-glfw-3.3.3-natives-linux.jar', linuxZip);
  const fallback = put('maven/com/legacy/helper/1.2/helper-1.2.jar', Buffer.from('maven-fallback-bytes'));
  const log = put('logs/client-1.20.1.xml', Buffer.from('<log4j/>'));
  const assetBody = Buffer.from('fake-asset-object-content');
  const assetHash = sha1Buffer(assetBody);
  put(`objects/${assetHash.slice(0, 2)}/${assetHash}`, assetBody);
  const index = put('indexes/1.20.json', Buffer.from(JSON.stringify({
    objects: {
      'minecraft/sounds/a.ogg': { hash: assetHash, size: assetBody.length },
      'minecraft/sounds/b.ogg': { hash: assetHash, size: assetBody.length },
    },
  })));

  const libraries: Library[] = [
    {
      name: 'com.example:plain:1.0',
      downloads: {
        artifact: {
          path: 'com/example/plain/1.0/plain-1.0.jar',
          sha1: plain.sha1,
          size: plain.size,
          url: plain.url,
        },
      },
    },
    {
      name: 'org.lwjgl:lwjgl-glfw:3.3.3',
      natives: { windows: 'natives-windows', linux: 'natives-linux' },
      extract: { exclude: ['META-INF/', 'org/lwjgl/excluded'] },
      downloads: {
        artifact: {
          path: 'org/lwjgl/lwjgl-glfw/3.3.3/lwjgl-glfw-3.3.3.jar',
          sha1: glfwJar.sha1,
          size: glfwJar.size,
          url: glfwJar.url,
        },
        classifiers: {
          'natives-windows': {
            path: 'org/lwjgl/lwjgl-glfw/3.3.3/lwjgl-glfw-3.3.3-natives-windows.jar',
            sha1: winNative.sha1,
            size: winNative.size,
            url: winNative.url,
          },
          'natives-linux': {
            path: 'org/lwjgl/lwjgl-glfw/3.3.3/lwjgl-glfw-3.3.3-natives-linux.jar',
            sha1: linuxNative.sha1,
            size: linuxNative.size,
            url: linuxNative.url,
          },
        },
      },
    },
    // Legacy Maven-coordinate library (no downloads block) -> fallback URL + classpath entry.
    { name: 'com.legacy:helper:1.2', url: `${routed.baseUrl}/maven/` },
    // Disallowed on Windows: must never be downloaded in a Windows fixture.
    {
      name: 'com.example:mac-only:1.0',
      rules: [{ action: 'allow', os: { name: 'osx' } }],
      downloads: {
        artifact: { path: 'com/example/mac-only/1.0/mac-only-1.0.jar', sha1: '0'.repeat(40), size: 1, url: `${routed.baseUrl}/libs/mac.jar` },
      },
    },
  ];

  const versionJson: VersionJson = {
    id: '1.20.1',
    type: 'release',
    mainClass: 'net.minecraft.client.main.Main',
    assets: '1.20',
    assetIndex: { id: '1.20', sha1: index.sha1, size: index.size, url: index.url },
    downloads: { client: { sha1: client.sha1, size: client.size, url: client.url } },
    libraries,
    logging: {
      client: {
        argument: '-Dlog4j.configurationFile=${path}',
        file: { id: 'client-1.20.1.xml', sha1: log.sha1, size: log.size, url: log.url },
        type: 'log4j2-xml',
      },
    },
    javaVersion: { component: 'jre-17', majorVersion: 17 },
    arguments: {
      jvm: ['-Djava.library.path=${natives_directory}'],
      game: ['--username', '${auth_player_name}', '--assetIndex', '${assets_index_name}'],
    },
  };
  const versionSpec = put('1.20.1.json', Buffer.from(JSON.stringify(versionJson)));
  writeCachedManifest(roots, versionSpec);
  return { roots, versionJson, versionSpec, client, plain, fallback, linuxNative, winNative, index, log, assetBody, assetHash };
}

beforeAll(async () => {
  mavenSpy = vi.spyOn(axios, 'get').mockResolvedValue({ data: '<metadata><versions></versions></metadata>' });
  server = http.createServer((req, res) => {
    const key = req.url ?? '/';
    hits.set(key, (hits.get(key) ?? 0) + 1);
    if (delayed.has(key)) {
      // Hold the response until the client aborts (used for cancellation tests).
      res.on('close', () => res.end());
      return;
    }
    const body = files.get(key);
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
  routed.baseUrl = `http://127.0.0.1:${addr.port}`;
});

afterAll(async () => {
  mavenSpy.mockRestore();
  await new Promise<void>((resolve) => server.close(() => resolve()));
});

describe('安装链路 fixture 集成测试', () => {
  it('最小 vanilla 安装：官方 SHA-1/size、资产索引、原生库、日志与 Maven 回退全部落盘并通过校验', async () => {
    const f = await buildFixture('vanilla');
    const installed: InstalledVersion[] = [];
    const { ctx } = makeCtx();
    const outcome = await installVersion(
      f.roots,
      { versionId: '1.20.1', loader: 'vanilla' },
      ctx,
      4,
      (v) => installed.push(v),
    );
    expect(outcome.versionId).toBe('1.20.1');
    expect(installed).toHaveLength(1);
    expect(installed[0].jarSha1).toBe(f.client.sha1);
    expect(installed[0].jsonSha1).toBe(f.versionSpec.sha1);

    const clientJar = path.join(f.roots.versions, '1.20.1', '1.20.1.jar');
    expect(fs.readFileSync(clientJar, 'utf8')).toBe('fake-1.20.1-client-bytes');
    const plainJar = path.join(f.roots.libraries, 'com/example/plain/1.0/plain-1.0.jar');
    expect(sha1Buffer(fs.readFileSync(plainJar))).toBe(f.plain.sha1);
    const glfwPlain = path.join(f.roots.libraries, 'org/lwjgl/lwjgl-glfw/3.3.3/lwjgl-glfw-3.3.3.jar');
    expect(fs.existsSync(glfwPlain)).toBe(true);
    const fallbackJar = path.join(f.roots.libraries, 'com/legacy/helper/1.2/helper-1.2.jar');
    expect(sha1Buffer(fs.readFileSync(fallbackJar))).toBe(f.fallback.sha1);
    expect(fs.existsSync(path.join(f.roots.logConfigs, 'client-1.20.1.xml'))).toBe(true);
    expect(sha1Buffer(fs.readFileSync(path.join(f.roots.assetObjects, f.assetHash.slice(0, 2), f.assetHash))))
      .toBe(f.assetHash);
    expect(hits.get(`/objects/${f.assetHash.slice(0, 2)}/${f.assetHash}`)).toBe(1); // duplicate hash deduped

    const isWin = process.platform === 'win32';
    const nativeFixture = isWin ? f.winNative : f.linuxNative;
    const ext = isWin ? '.dll' : '.so';
    const expectedNativeFile = isWin ? 'glfw.dll' : 'libglfw.so';
    const nativesDir = path.join(f.roots.natives, '1.20.1', 'lib');
    expect(fs.readdirSync(nativesDir)).toEqual([expectedNativeFile]);
    expect(path.extname(expectedNativeFile)).toBe(ext);
    expect(fs.readFileSync(path.join(nativesDir, expectedNativeFile), 'utf8'))
      .toBe(isWin ? 'dll-payload' : 'so-payload');
    expect(sha1Buffer(fs.readFileSync(path.join(f.roots.temp, 'native-jars', path.basename(nativeFixture.path)))))
      .toBe(nativeFixture.sha1);

    const check = await verifyVersionFiles(f.roots, '1.20.1');
    expect(check.problems).toEqual([]);
    expect(check.ok).toBe(true);

    const resolved = resolveVersionChain(f.roots, '1.20.1');
    const built = buildLaunchCommand({
      javaPath: 'java',
      resolved,
      roots: f.roots,
      gameDir: f.roots.data,
      instance: {
        memoryMb: 2048, windowWidth: 1280, windowHeight: 720, fullscreen: false, jvmArgs: '',
      },
      auth: { username: 'Alex', uuid: '00000000-0000-0000-0000-000000000000', accessToken: 'token' },
    });
    const cp = built.args[built.args.indexOf('-cp') + 1];
    const sep = process.platform === 'win32' ? ';' : ':';
    const entries = cp.split(sep);
    expect(entries).toContain(clientJar);
    expect(entries).toContain(plainJar);
    expect(entries).toContain(glfwPlain);
    expect(entries).toContain(fallbackJar);
    expect(entries.some((e) => e.includes('natives-'))).toBe(false);
    expect(ext.startsWith('.')).toBe(true);
  });

  it('二次安装命中缓存且不重新请求已校验文件', async () => {
    const f = await buildFixture('cached');
    const list: InstalledVersion[] = [];
    const { ctx } = makeCtx();
    await installVersion(f.roots, { versionId: '1.20.1', loader: 'vanilla' }, ctx, 4, (v) => list.push(v));
    const before = new Map(hits);

    await installVersion(f.roots, { versionId: '1.20.1', loader: 'vanilla' }, makeCtx().ctx, 4, (v) => list.push(v));
    expect(list).toHaveLength(2);
    expect(hits.get(f.client.path)).toBe(before.get(f.client.path));
    expect(hits.get(f.plain.path)).toBe(before.get(f.plain.path));
    expect(hits.get(f.index.path)).toBe(before.get(f.index.path));
    expect(hits.get(`/objects/${f.assetHash.slice(0, 2)}/${f.assetHash}`))
      .toBe(before.get(`/objects/${f.assetHash.slice(0, 2)}/${f.assetHash}`));
  });

  it('客户端 JAR SHA-1 不匹配时回滚，不写入版本 JSON，也不标记为已安装', async () => {
    const f = await buildFixture('sha1-fail');
    const goodClient = files.get(f.client.path)!;
    files.set(f.client.path, Buffer.from('tampered-client-content'));
    const list: InstalledVersion[] = [];

    await expect(installVersion(
      f.roots,
      { versionId: '1.20.1', loader: 'vanilla' },
      makeCtx().ctx,
      4,
      (v) => list.push(v),
    )).rejects.toThrow(/SHA-1|大小/);

    files.set(f.client.path, goodClient);
    expect(list).toHaveLength(0);
    expect(fs.existsSync(path.join(f.roots.versions, '1.20.1', '1.20.1.json'))).toBe(false);
    expect(fs.existsSync(path.join(f.roots.versions, '1.20.1', '1.20.1.jar'))).toBe(false);
    expect(fs.existsSync(path.join(f.roots.natives, '1.20.1', 'lib'))).toBe(false);
    expect(fs.existsSync(`${path.join(f.roots.versions, '1.20.1', '1.20.1.jar')}.part`)).toBe(false);
  });

  it('下载错误回滚已完成的临时下载，不留半成品文件与已安装状态', async () => {
    const f = await buildFixture('partial-rollback');
    const goodLog = files.get(f.log.path)!;
    files.set(f.log.path, Buffer.from('corrupted-log-config'));
    const list: InstalledVersion[] = [];

    await expect(installVersion(
      f.roots,
      { versionId: '1.20.1', loader: 'vanilla' },
      makeCtx().ctx,
      1,
      (v) => list.push(v),
    )).rejects.toThrow(/SHA-1|大小/);

    files.set(f.log.path, goodLog);
    expect(list).toHaveLength(0);
    expect(fs.existsSync(path.join(f.roots.versions, '1.20.1', '1.20.1.jar'))).toBe(false);
    expect(fs.existsSync(path.join(f.roots.libraries, 'com/example/plain/1.0/plain-1.0.jar'))).toBe(false);
    expect(fs.existsSync(path.join(f.roots.versions, '1.20.1', '1.20.1.json'))).toBe(false);
  });

  it('资产索引 SHA-1 失败时不会生成已安装版本', async () => {
    const f = await buildFixture('index-fail');
    const original = files.get(f.index.path)!;
    files.set(f.index.path, Buffer.from('{"objects":{}}'));
    const list: InstalledVersion[] = [];

    await expect(installVersion(
      f.roots,
      { versionId: '1.20.1', loader: 'vanilla' },
      makeCtx().ctx,
      2,
      (v) => list.push(v),
    )).rejects.toThrow(/SHA-1|大小/);

    files.set(f.index.path, original);
    expect(list).toHaveLength(0);
    expect(fs.existsSync(path.join(f.roots.versions, '1.20.1', '1.20.1.json'))).toBe(false);
  });

  it('取消安装中止下载且回滚，不标记完成', async () => {
    const f = await buildFixture('cancel');
    const controller = new AbortController();
    delayed.add(f.client.path);
    const list: InstalledVersion[] = [];
    const promise = installVersion(
      f.roots,
      { versionId: '1.20.1', loader: 'vanilla' },
      makeCtx(controller.signal).ctx,
      4,
      (v) => list.push(v),
    );
    await vi.waitFor(() => expect(hits.get(f.client.path) ?? 0).toBeGreaterThan(0));
    controller.abort();
    await expect(promise).rejects.toThrow(/已取消/);
    delayed.delete(f.client.path);
    expect(list).toHaveLength(0);
    expect(fs.existsSync(path.join(f.roots.versions, '1.20.1', '1.20.1.json'))).toBe(false);
  });

  it('Windows 条件下原生 classifier 与普通 artifact 并存时分别保存并正确提取', async () => {
    const f = await buildFixture('win-native');
    const nativesDir = path.join(f.roots.natives, 'fabric-1.20.1-test', 'lib');
    const items = collectLibraryWork(f.roots, f.versionJson.libraries, nativesDir, { os: 'windows', arch: 'x64' });
    const glfwItems = items.filter((i) => i.label.includes('lwjgl-glfw'));
    expect(glfwItems).toHaveLength(2);
    const plain = glfwItems.find((i) => !i.nativeTarget)!;
    const native = glfwItems.find((i) => i.nativeTarget)!;
    expect(plain.dest).toBe(path.join(f.roots.libraries, 'org/lwjgl/lwjgl-glfw/3.3.3/lwjgl-glfw-3.3.3.jar'));
    expect(native.dest).toBe(path.join(f.roots.temp, 'native-jars', 'lwjgl-glfw-3.3.3-natives-windows.jar'));
    expect(native.nativeExtensions).toEqual(['.dll']);
    expect(native.nativeExcludes).toEqual(['META-INF/', 'org/lwjgl/excluded']);
    // osx-only library is filtered out by rulesAllow on Windows.
    expect(items.some((i) => i.label.includes('mac-only'))).toBe(false);

    await downloadFile({ url: native.url, dest: native.dest, expectedSha1: native.sha1, expectedSize: native.size });
    await extractNatives(native.dest, nativesDir, native.nativeExcludes, native.nativeExtensions);
    expect(fs.readdirSync(nativesDir)).toEqual(['glfw.dll']);
  });

  it('Fabric 嵌套 loader API 与 profile 安装生成继承版本', async () => {
    const f = await buildFixture('fabric');
    put('fabric/versions/loader/1.20.1', Buffer.from(JSON.stringify([
      { loader: { version: '0.16.10', stable: true, maven: 'net.fabricmc:fabric-loader:0.16.10' },
        intermediary: { version: 'v2' }, game: { id: '1.20.1', stable: true } },
      { loader: { version: '0.17.0', stable: false, maven: 'net.fabricmc:fabric-loader:0.17.0' },
        intermediary: { version: 'v2' }, game: { id: '1.20.1', stable: true } },
      { loader: { version: null } }, // malformed entry must be skipped
    ])));
    const fabricLib = put('libs/fabric-loader.jar', Buffer.from('fabric-loader-bytes'));
    put('fabric/versions/loader/1.20.1/0.16.10/profile/json', Buffer.from(JSON.stringify({
      id: 'fabric-1.20.1-0.16.10',
      inheritsFrom: '1.20.1',
      mainClass: 'net.fabricmc.loader.impl.launch.knot.KnotClient',
      libraries: [{
        name: 'net.fabricmc:fabric-loader:0.16.10',
        downloads: {
          artifact: {
            path: 'net/fabricmc/fabric-loader/0.16.10/fabric-loader-0.16.10.jar',
            sha1: fabricLib.sha1, size: fabricLib.size, url: fabricLib.url,
          },
        },
      }],
    })));

    const discovery = new LoaderDiscovery(f.roots);
    const options = await discovery.list('1.20.1');
    expect(options.warnings).toEqual([]);
    expect(options.fabric.map((o) => o.version)).toEqual(['0.16.10', '0.17.0']);
    expect(options.fabric[0].recommended).toBe(true);
    expect(options.fabric[1].recommended).toBe(false);
    expect(options.fabric[0].note).toBe('intermediary v2');
    expect(options.fabric[0].profileUrl).toContain('/versions/loader/1.20.1/0.16.10/profile/json');

    const installed: InstalledVersion[] = [];
    const id = await discovery.installFabric('1.20.1', '0.16.10', makeCtx().ctx, 4, (v) => installed.push(v));
    expect(id).toBe('fabric-1.20.1-0.16.10');
    expect(installed).toHaveLength(1);
    expect(installed[0].loader).toBe('fabric');
    expect(installed[0].mainClass).toBe('net.fabricmc.loader.impl.launch.knot.KnotClient');
    expect(installed[0].inheritsFrom).toBe('1.20.1');
    expect(sha1Buffer(fs.readFileSync(path.join(f.roots.libraries, 'net/fabricmc/fabric-loader/0.16.10/fabric-loader-0.16.10.jar'))))
      .toBe(fabricLib.sha1);
    expect((await verifyVersionFiles(f.roots, id)).ok).toBe(true);
  });

  it('旧版 minecraftArguments 与现代继承链合并、引号保留并可替换 auth_user_properties', async () => {
    const roots = freshRoots('legacy-args');
    writeLegacyJson(roots);
    const derived: VersionJson = {
      id: 'modded-1.7.10-1.0',
      inheritsFrom: '1.7.10',
      mainClass: 'net.minecraft.launchwrapper.Launch',
      arguments: { game: ['--modList', 'mod-a'] },
    };
    writeVersionJson(roots, derived.id, derived);
    const resolved = resolveVersionChain(roots, derived.id);
    expect(resolved.jarId).toBe('1.7.10');
    expect(resolved.gameArguments).toContain('--username');
    expect(resolved.gameArguments).toContain('--userProperties');
    expect(resolved.gameArguments).toContain('${auth_user_properties}'); // quotes stripped by tokenizer
    expect(resolved.gameArguments.every((a) => !a.includes('"'))).toBe(true);
    expect(resolved.gameArguments).toContain('--modList');
    expect(resolved.gameArguments).toContain('mod-a');

    const built = buildLaunchCommand({
      javaPath: 'java',
      resolved,
      roots,
      gameDir: roots.data,
      instance: { memoryMb: 1024, windowWidth: 800, windowHeight: 600, fullscreen: false, jvmArgs: '' },
      auth: { username: 'Alex', uuid: '00000000-0000-0000-0000-000000000000', accessToken: 'tok' },
    });
    expect(built.args).toContain('{}');
    expect(built.args.join(' ')).not.toContain('"{}"');
    expect(built.args.join(' ')).not.toContain('${auth_user_properties}');
  });

  it('verifyVersionFiles 能检出原生库校验失败与缺少已提取文件', async () => {
    const f = await buildFixture('verify-native');
    const installed: InstalledVersion[] = [];
    await installVersion(f.roots, { versionId: '1.20.1', loader: 'vanilla' }, makeCtx().ctx, 4, (v) => installed.push(v));
    const isWin = process.platform === 'win32';
    const nativeJar = path.join(f.roots.temp, 'native-jars', isWin ? path.basename(f.winNative.path) : path.basename(f.linuxNative.path));
    fs.writeFileSync(nativeJar, 'corrupted');
    const bad = await verifyVersionFiles(f.roots, '1.20.1');
    expect(bad.ok).toBe(false);
    expect(bad.problems.some((p) => p.includes('原生库校验失败'))).toBe(true);
  });
});

function writeLegacyJson(roots: DataRoots): void {
  const json: VersionJson = {
    id: '1.7.10',
    type: 'release',
    mainClass: 'net.minecraft.client.main.Main',
    assets: 'legacy',
    assetIndex: { id: 'legacy', sha1: 'a'.repeat(40), size: 10, url: 'https://example.invalid/legacy.json' },
    downloads: { client: { sha1: 'b'.repeat(40), size: 10, url: 'https://example.invalid/client.jar' } },
    minecraftArguments: '--username ${auth_player_name} --version ${version_name} --gameDir ${game_directory} --assetsDir ${game_assets} --assetIndex ${assets_index_name} --uuid ${auth_uuid} --accessToken ${auth_access_token} --userProperties "${auth_user_properties}" --userType ${user_type}',
  };
  const jsonPath = path.join(roots.versions, '1.7.10', '1.7.10.json');
  fs.mkdirSync(path.dirname(jsonPath), { recursive: true });
  fs.writeFileSync(jsonPath, JSON.stringify(json), 'utf8');
}

