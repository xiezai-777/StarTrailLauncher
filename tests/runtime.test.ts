import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';
import http from 'node:http';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import axios, { type AxiosRequestConfig, type AxiosResponse } from 'axios';
import yazl from 'yazl';
import { downloadFile as realDownloadFile } from '../src/main/http';
import { initRoots, type DataRoots } from '../src/main/paths';
import type { TaskContext } from '../src/main/tasks';
import type { JavaInfo } from '../src/shared/types';
import {
  ADOPTIUM_API_ORIGIN,
  DEFAULT_RUNTIME_LIMITS,
  OFFICIAL_DISTRIBUTION_HOSTS,
  adoptiumAssetsUrl,
  discoverManagedRuntimes,
  ensureWindowsRuntime,
  extractRuntimeZip,
  fetchAdoptiumReleases,
  findAcceptableManagedRuntime,
  findStagedJavaBinary,
  resolveAdoptiumRelease,
  RuntimeCancelledError,
  selectRuntimeRelease,
  validateAdoptiumAsset,
  type DownloadOptions,
  type RuntimeAdapter,
  type RuntimeImageType,
  type RuntimeRelease,
} from '../src/main/mc/runtime';

const TMP = path.join(process.cwd(), 'tests', '.tmp', 'runtime-provisioning');
fs.rmSync(TMP, { recursive: true, force: true });

interface ZipEntry {
  name: string;
  body?: Buffer | string;
  mode?: number;
  directory?: boolean;
}

async function makeZip(entries: ZipEntry[]): Promise<Buffer> {
  const zip = new yazl.ZipFile();
  for (const e of entries) {
    if (e.directory || e.name.endsWith('/')) {
      zip.addEmptyDirectory(e.name, e.mode !== undefined ? { mode: e.mode } : undefined);
    } else {
      zip.addBuffer(Buffer.isBuffer(e.body) ? e.body : Buffer.from(e.body ?? 'data'), e.name,
        e.mode !== undefined ? { mode: e.mode } : undefined);
    }
  }
  zip.end();
  return new Promise<Buffer>((resolve, reject) => {
    const chunks: Buffer[] = [];
    zip.outputStream.on('data', (c: Buffer) => chunks.push(c));
    zip.outputStream.on('error', reject);
    zip.outputStream.on('end', () => resolve(Buffer.concat(chunks)));
  });
}

/** Replace an ASCII entry name in both local and central zip headers without changing offsets. */
function patchZipName(zip: Buffer, from: string, to: string): Buffer {
  if (Buffer.byteLength(from) !== Buffer.byteLength(to) || from.includes('/') !== to.includes('/')) {
    // Slash count difference does not affect ZIP validity, only equal byte length matters.
    if (Buffer.byteLength(from) !== Buffer.byteLength(to)) throw new Error('patch length mismatch');
  }
  const buf = Buffer.from(zip);
  const needle = Buffer.from(from);
  const replacement = Buffer.from(to);
  let count = 0;
  let idx = 0;
  while ((idx = buf.indexOf(needle, idx)) !== -1) {
    replacement.copy(buf, idx);
    idx += replacement.length;
    count++;
  }
  if (count === 0) throw new Error(`entry name not found: ${from}`);
  return buf;
}

/** Patch declared uncompressed sizes in local + central headers (zip-bomb / bad-size fixtures). */
function patchDeclaredUncompressedSize(zip: Buffer, oldSize: number, newSize: number): Buffer {
  const buf = Buffer.from(zip);
  const oldBytes = Buffer.alloc(4);
  const newBytes = Buffer.alloc(4);
  oldBytes.writeUInt32LE(oldSize);
  newBytes.writeUInt32LE(newSize);
  let patched = 0;
  for (let i = 0; i <= buf.length - 46; i++) {
    const sig = buf.readUInt32LE(i);
    if (sig === 0x04034b50 && buf.subarray(i + 22, i + 26).equals(oldBytes)) {
      newBytes.copy(buf, i + 22);
      patched++;
    } else if (sig === 0x02014b50 && buf.subarray(i + 24, i + 28).equals(oldBytes)) {
      newBytes.copy(buf, i + 24);
      patched++;
    }
  }
  if (patched < 2) throw new Error('failed to patch declared sizes');
  return buf;
}

function sha256(buf: Buffer): string {
  return crypto.createHash('sha256').update(buf).digest('hex');
}

async function validZip(major = 21): Promise<Buffer> {
  return makeZip([
    { name: `jdk-${major}.0.5+11-jre/`, directory: true },
    { name: `jdk-${major}.0.5+11-jre/release`, body: `JAVA_VERSION="${major}.0.5"\n` },
    { name: `jdk-${major}.0.5+11-jre/bin/`, directory: true },
    { name: `jdk-${major}.0.5+11-jre/bin/java.exe`, body: Buffer.from('MZ-fake-windows-java-binary') },
    { name: `jdk-${major}.0.5+11-jre/bin/javaw.exe`, body: Buffer.from('MZ-fake-windows-javaw') },
    { name: `jdk-${major}.0.5+11-jre/lib/modules`, body: Buffer.from('fake-modules') },
  ]);
}

interface FixtureVersion {
  semver: string;
  openjdkVersion: string;
  releaseName: string;
  fileName: string;
}

/** Derive consistent official VersionData, release_name and package.name from a requested major/version. */
function fixtureVersion(major: number, version: string, imageType: RuntimeImageType): FixtureVersion {
  const [core, buildPart] = version.split('+');
  const build = (buildPart ?? '0').split('.')[0];
  const security = core.split('.')[2] ?? '0';
  if (major === 8) {
    const b = build.padStart(2, '0');
    return {
      semver: version,
      openjdkVersion: `1.8.0_${security}-b${b}`,
      releaseName: `jdk8u${security}-b${b}`,
      fileName: `OpenJDK8U-${imageType}_x64_windows_hotspot_8u${security}b${b}.zip`,
    };
  }
  return {
    semver: `${core}+${build}.0.LTS`,
    openjdkVersion: `${core}+${build}-LTS`,
    releaseName: `jdk-${core}+${build}`,
    fileName: `OpenJDK${major}U-${imageType}_x64_windows_hotspot_${core}_${build}.zip`,
  };
}

function canonicalAssetUrl(major: number, releaseName: string, fileName: string): string {
  return `https://github.com/adoptium/temurin${major}-binaries/releases/download/${encodeURIComponent(releaseName)}/${fileName}`;
}

/** Real-ish minimal official BinaryAssetView fixture from Adoptium v3 models. */
const OFFICIAL_MINIMAL_FIXTURE = {
  binary: {
    architecture: 'x64',
    image_type: 'jre',
    os: 'windows',
    jvm_impl: 'hotspot',
    heap_size: 'normal',
    project: 'jdk',
    package: {
      name: 'OpenJDK21U-jre_x64_windows_hotspot_21.0.5_11.zip',
      link: 'https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.5%2B11/OpenJDK21U-jre_x64_windows_hotspot_21.0.5_11.zip',
      checksum: '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef',
      checksum_link: 'https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.5%2B11/OpenJDK21U-jre_x64_windows_hotspot_21.0.5_11.zip.sha256.txt',
      size: 123456,
    },
  },
  release_name: 'jdk-21.0.5+11',
  release_link: 'https://github.com/adoptium/temurin21-binaries/releases/tag/jdk-21.0.5%2B11',
  vendor: 'eclipse',
  version: {
    major: 21,
    minor: 0,
    security: 5,
    semver: '21.0.5+11.0.LTS',
    openjdk_version: '21.0.5+11-LTS',
  },
};

function makeRelease(zip: Buffer, overrides: Partial<RuntimeRelease> = {}): RuntimeRelease {
  const major = overrides.major ?? 21;
  const version = overrides.version ?? '21.0.5+11';
  const imageType = overrides.imageType ?? 'jre';
  const fv = fixtureVersion(major, version, imageType);
  return {
    major,
    version: fv.semver,
    imageType,
    os: 'windows',
    architecture: 'x64',
    vendor: 'eclipse',
    format: 'zip',
    checksumType: 'sha256',
    sha256: sha256(zip),
    size: zip.length,
    url: canonicalAssetUrl(major, fv.releaseName, fv.fileName),
    ...overrides,
  };
}

function makeAdoptiumAsset(release: RuntimeRelease): Record<string, unknown> {
  const fv = fixtureVersion(release.major, release.version, release.imageType);
  const link = canonicalAssetUrl(release.major, fv.releaseName, fv.fileName);
  const [core, buildPart] = release.version.split('+');
  const build = (buildPart ?? '0').split('.')[0];
  return {
    binary: {
      architecture: release.architecture,
      heap_size: 'normal',
      image_type: release.imageType,
      jvm_impl: 'hotspot',
      os: release.os,
      package: {
        checksum: release.sha256,
        checksum_link: `${link}.sha256.txt`,
        download_count: 100,
        link,
        name: fv.fileName,
        size: release.size,
      },
      project: 'jdk',
    },
    release_link: `https://github.com/adoptium/temurin${release.major}-binaries/releases/tag/${encodeURIComponent(fv.releaseName)}`,
    release_name: fv.releaseName,
    vendor: release.vendor,
    version: {
      build: Number(build),
      major: release.major,
      minor: Number(core.split('.')[1] ?? 0),
      openjdk_version: fv.openjdkVersion,
      security: Number(core.split('.')[2] ?? 0),
      semver: fv.semver,
    },
  };
}

interface Route {
  status?: number;
  location?: string;
  body?: Buffer;
  hold?: boolean;
  hits?: number;
}

const routes = new Map<string, Route>();
let server: http.Server;
let baseUrl = '';

function setAssetRoute(route: Route): void {
  routes.set('/asset', { hits: 0, ...route });
}

const downloadCalls: DownloadOptions[] = [];
const jsonCalls: string[] = [];

function makeAdapter(opts: {
  release: RuntimeRelease;
  assets?: unknown;
  inspect?: RuntimeAdapter['inspectJava'];
  onDownload?: () => void;
} = {} as { release: RuntimeRelease }): RuntimeAdapter {
  return {
    getJson: async (url) => {
      jsonCalls.push(url);
      return opts.assets ?? [makeAdoptiumAsset(opts.release)];
    },
    downloadFile: (call) => {
      downloadCalls.push(call);
      opts.onDownload?.();
      // Test-only loopback rewrite; allows official-host checks on `call` via downloadCalls.
      return realDownloadFile({
        ...call,
        url: `${baseUrl}/asset`,
        allowedHosts: ['127.0.0.1'],
        retries: 0,
      });
    },
    inspectJava: opts.inspect ?? (async (binPath, source) => ({
      path: binPath,
      version: opts.release.version.split('+')[0],
      major: opts.release.major,
      architecture: 'x64',
      source,
      valid: true,
    })),
  };
}

function makeCtx(signal = new AbortController().signal): { ctx: TaskContext; messages: string[]; progress: number[] } {
  const messages: string[] = [];
  const progress: number[] = [];
  return {
    messages,
    progress,
    ctx: {
      signal,
      progress: (done) => progress.push(done),
      message: (m) => messages.push(m),
      setTitle: () => {},
    },
  };
}

function freshRoots(name: string): DataRoots {
  return initRoots(path.join(TMP, name));
}

async function expectCancelled(promise: Promise<unknown>): Promise<void> {
  try {
    await promise;
  } catch (err) {
    expect(err).toBeInstanceOf(RuntimeCancelledError);
    expect((err as Error).message).toBe('已取消');
    expect((err as { code?: string }).code).toBe('CANCELLED');
    return;
  }
  throw new Error('expected cancellation but request succeeded');
}

function runtimeDirs(roots: DataRoots): { staged: string[]; backups: string[]; installs: string[] } {
  const root = path.join(roots.data, 'runtimes');
  const entries = fs.existsSync(root) ? fs.readdirSync(root) : [];
  return {
    staged: entries.filter((e) => e.startsWith('.stage-')),
    backups: entries.filter((e) => e.startsWith('.old-')),
    installs: entries.filter((e) => !e.startsWith('.')),
  };
}

beforeAll(async () => {
  server = http.createServer((req, res) => {
    const route = routes.get(req.url ?? '/');
    if (!route) {
      res.writeHead(404);
      res.end('not found');
      return;
    }
    route.hits = (route.hits ?? 0) + 1;
    if (route.status) {
      res.writeHead(route.status, route.location ? { Location: route.location } : undefined);
      res.end();
      return;
    }
    if (route.hold) {
      // Never finish until the client aborts.
      res.on('close', () => res.end());
      return;
    }
    const body = route.body ?? Buffer.alloc(0);
    res.writeHead(200, { 'Content-Length': String(body.length) });
    res.end(body);
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const addr = server.address();
  if (!addr || typeof addr === 'string') throw new Error('测试服务器启动失败');
  baseUrl = `http://127.0.0.1:${addr.port}`;
});

afterAll(async () => {
  await new Promise<void>((resolve) => server.close(() => resolve()));
  fs.rmSync(TMP, { recursive: true, force: true });
});

describe('官方 Adoptium 元数据校验', () => {
  it('构造官方 Windows x64 HTTPS 查询，接受并规范化官方最小 fixture 与合法资产', () => {
    const jreUrl = adoptiumAssetsUrl(21, 'jre');
    expect(jreUrl.startsWith(`${ADOPTIUM_API_ORIGIN}/v3/assets/latest/21/hotspot?`)).toBe(true);
    const u = new URL(jreUrl);
    expect(Object.fromEntries(u.searchParams)).toEqual({
      vendor: 'eclipse', os: 'windows', architecture: 'x64', image_type: 'jre',
    });
    expect(adoptiumAssetsUrl(17, 'jdk')).toContain('image_type=jdk');
    expect(() => adoptiumAssetsUrl(5, 'jre')).toThrow(/主版本/);

    const validated = validateAdoptiumAsset(OFFICIAL_MINIMAL_FIXTURE, { major: 21, imageType: 'jre' });
    expect(validated).toEqual({
      major: 21,
      version: '21.0.5+11.0.LTS',
      imageType: 'jre',
      os: 'windows',
      architecture: 'x64',
      vendor: 'eclipse',
      format: 'zip',
      checksumType: 'sha256',
      sha256: '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef',
      size: 123456,
      url: OFFICIAL_MINIMAL_FIXTURE.binary.package.link,
      fileName: 'OpenJDK21U-jre_x64_windows_hotspot_21.0.5_11.zip',
    });

    const release = makeRelease(Buffer.from('zip'));
    expect(validateAdoptiumAsset(makeAdoptiumAsset(release), { major: 21, imageType: 'jre' }))
      .toMatchObject({ major: 21, version: '21.0.5+11.0.LTS', sha256: release.sha256, size: release.size, url: release.url });

    // Official installer metadata (e.g. JDK MSI) is tolerated; portable zip is still selected.
    const withInstaller = {
      ...OFFICIAL_MINIMAL_FIXTURE,
      binary: {
        ...OFFICIAL_MINIMAL_FIXTURE.binary,
        installer: [{
          name: 'OpenJDK21U-jdk_x64_windows_hotspot_21.0.5_11.msi',
          link: 'https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.5%2B11/OpenJDK21U-jdk_x64_windows_hotspot_21.0.5_11.msi',
          checksum: 'a'.repeat(64),
          size: 200_000_000,
        }],
      },
    };
    expect(validateAdoptiumAsset(withInstaller, { major: 21, imageType: 'jre' }).format).toBe('zip');
  });

  it('Java 8 官方 VersionData（major=8 / semver 8.0.432+6 / openjdk_version 1.8.0_432-b06）通过校验', () => {
    const release = makeRelease(Buffer.from('zip'), { major: 8, version: '8.0.432+6' });
    const asset = makeAdoptiumAsset(release);
    expect(asset.version).toMatchObject({
      major: 8, semver: '8.0.432+6', openjdk_version: '1.8.0_432-b06',
    });
    expect(asset.release_name).toBe('jdk8u432-b06');
    expect((asset.binary as any).package.name).toBe('OpenJDK8U-jre_x64_windows_hotspot_8u432b06.zip');
    expect(validateAdoptiumAsset(asset, { major: 8, imageType: 'jre' })).toMatchObject({
      major: 8,
      version: '8.0.432+6',
      sha256: release.sha256,
      url: 'https://github.com/adoptium/temurin8-binaries/releases/download/jdk8u432-b06/OpenJDK8U-jre_x64_windows_hotspot_8u432b06.zip',
    });
    expect(() => validateAdoptiumAsset(asset, { major: 21, imageType: 'jre' })).toThrow(/主版本/);
  });

  it('拒绝错误 OS、架构、主版本、镜像类型、发布方、版本一致性、校验和与大小', () => {
    const base = makeAdoptiumAsset(makeRelease(Buffer.from('zip')));
    const mutate = (fn: (obj: any) => void) => {
      const copy = JSON.parse(JSON.stringify(base));
      fn(copy);
      return copy;
    };
    const expectReject = (obj: unknown, pattern: RegExp) => {
      expect(() => validateAdoptiumAsset(obj, { major: 21, imageType: 'jre' })).toThrow(pattern);
    };

    expectReject(mutate((o) => { o.binary.os = 'linux'; }), /操作系统/);
    expectReject(mutate((o) => { o.binary.architecture = 'aarch64'; }), /架构/);
    expectReject(mutate((o) => { o.binary.architecture = 'x86'; }), /架构/);
    expectReject(mutate((o) => { o.binary.image_type = 'jdk'; }), /镜像类型/);
    expectReject(mutate((o) => { o.binary.jvm_impl = 'openj9'; }), /JVM 实现/);
    expectReject(mutate((o) => { o.binary.project = 'other'; }), /项目/);
    expectReject(mutate((o) => { o.vendor = 'oracle'; }), /发布方/);
    expectReject(mutate((o) => { o.vendor = 'adoptium'; }), /发布方/);
    expectReject(mutate((o) => { o.version.major = 17; }), /主版本/);
    expectReject(mutate((o) => { o.version.semver = '17.0.13+11'; }), /不一致/);
    expectReject(mutate((o) => { o.version.semver = ''; }), /缺少官方版本号/);
    expectReject(mutate((o) => { o.version.openjdk_version = '21.0.9+11-LTS'; }), /不一致/);
    expectReject(mutate((o) => { o.version.openjdk_version = '21.0.5+12-LTS'; }), /不一致/);
    expectReject(mutate((o) => { o.release_name = ''; }), /缺少发布名称/);
    expectReject(mutate((o) => { o.binary.package.checksum = 'a'.repeat(40); }), /SHA-256/);
    expectReject(mutate((o) => { o.binary.package.checksum = 'z'.repeat(64); }), /SHA-256/);
    expectReject(mutate((o) => { o.binary.package.name = 'OpenJDK21U-jre_x64_windows_hotspot_21.0.5_11.tar.gz'; }), /压缩包格式/);
    expectReject(mutate((o) => { o.binary.package.name = 'OpenJDK21U-jdk_x64_windows_hotspot_21.0.5_11.zip'; }), /文件名与 Java/);
    expectReject(mutate((o) => { o.binary.package.name = '../evil.zip'; }), /路径分隔符/);
    expectReject(mutate((o) => { o.binary.package.name = 'OpenJDK21U-jre_x64_windows_hotspot_21.0.5_12.zip'; }), /下载链接路径不一致/);
    expectReject(mutate((o) => { o.binary.package.link = o.binary.package.link.replace('_11.zip', '_12.zip'); }), /下载链接路径不一致/);
    expectReject(mutate((o) => { o.release_name = 'jdk-21.0.6+12'; }), /发布标签/);
    expectReject(mutate((o) => { o.binary.package.checksum_link += '.bak'; }), /校验和链接/);
    expectReject(mutate((o) => { o.release_link = o.release_link.replace('jdk-21.0.5%2B11', 'jdk-21.0.6%2B12'); }), /发布页面标签/);
    expectReject(mutate((o) => { o.binary.package.size = 0; }), /大小/);
    expectReject(mutate((o) => { o.binary.package.size = DEFAULT_RUNTIME_LIMITS.maxDownloadBytes + 1; }), /大小/);
    // Fictional legacy schema without VersionData is rejected, not silently accepted.
    expectReject({
      vendor: 'eclipse',
      version: '21.0.5+11',
      release: { vendor: 'eclipse', major_version: 21, java_version: '21.0.5+11', release_name: 'jdk-21.0.5+11' },
      binary: {
        os: 'windows', architecture: 'x64', image_type: 'jre',
        package: { format: 'zip', checksum_type: 'sha256', checksum: 'a'.repeat(64), size: 123456, link: OFFICIAL_MINIMAL_FIXTURE.binary.package.link },
      },
    }, /version.*格式无效/);
  });

  it('拒绝非官方下载主机、非官方路径、降级与带凭据链接，且路径必须匹配请求主版本', () => {
    const base = makeAdoptiumAsset(makeRelease(Buffer.from('zip')));
    const mutateLink = (link: string) => {
      const copy = JSON.parse(JSON.stringify(base));
      copy.binary.package.link = link;
      return copy;
    };
    const good = makeRelease(Buffer.from('zip')).url;
    const expectReject = (link: string, pattern: RegExp) => {
      expect(() => validateAdoptiumAsset(mutateLink(link), { major: 21, imageType: 'jre' })).toThrow(pattern);
    };
    expectReject('https://evil.example.com/temurin/jre.zip', /白名单/);
    expectReject('http://github.com/adoptium/temurin21-binaries/releases/download/a/jre.zip', /HTTPS 官方地址/);
    expectReject('https://user:pass@github.com/adoptium/temurin21-binaries/releases/download/a/jre.zip', /HTTPS 官方地址/);
    expectReject('https://github.com/adoptium/temurin21-binaries/releases/download/a/jre.zip?token=abc', /HTTPS 官方地址/);
    expectReject('https://github.com/attacker/repo/releases/download/a/jre.zip', /官方发布路径/);
    expectReject('https://github.com/adoptium/temurin17-binaries/releases/download/jdk-21.0.5%2B11/OpenJDK21U-jre_x64_windows_hotspot_21.0.5_11.zip', /官方发布路径/);
    expect(() => {
      const copy = JSON.parse(JSON.stringify(base));
      copy.release_link = 'https://github.com/adoptium/temurin17-binaries/releases/tag/jdk-21.0.5%2B11';
      validateAdoptiumAsset(copy, { major: 21, imageType: 'jre' });
    }).toThrow(/官方发布路径/);
    expect(OFFICIAL_DISTRIBUTION_HOSTS).toContain('github.com');
    expect(OFFICIAL_DISTRIBUTION_HOSTS).toContain('objects.githubusercontent.com');
    expect(() => validateAdoptiumAsset(mutateLink(good), { major: 21, imageType: 'jre' })).not.toThrow();
  });

  it('元数据请求拒绝空/畸形响应与混入的恶意条目；JRE 优先且仅在 [] 或官方 404 时回退 JDK', async () => {
    const zip = await validZip();
    const jre = makeRelease(zip, { imageType: 'jre' });
    const jdk = makeRelease(zip, { imageType: 'jdk' });
    const adapter = makeAdapter({ release: jre });

    jsonCalls.length = 0;
    expect(await resolveAdoptiumRelease(21, { adapter })).toMatchObject({ imageType: 'jre' });
    expect(jsonCalls).toEqual([adoptiumAssetsUrl(21, 'jre')]);

    const jdkAdapter: RuntimeAdapter = {
      ...makeAdapter({ release: jre }),
      getJson: async (url) => {
        jsonCalls.push(url);
        return url.includes('image_type=jre') ? [] : [makeAdoptiumAsset(jdk)];
      },
    };
    jsonCalls.length = 0;
    expect(await resolveAdoptiumRelease(21, { adapter: jdkAdapter })).toMatchObject({ imageType: 'jdk' });
    expect(jsonCalls).toEqual([adoptiumAssetsUrl(21, 'jre'), adoptiumAssetsUrl(21, 'jdk')]);
    jsonCalls.length = 0;
    await expect(resolveAdoptiumRelease(21, { adapter: jdkAdapter, allowJdkFallback: false }))
      .rejects.toThrow(/未提供/);
    expect(jsonCalls).toEqual([adoptiumAssetsUrl(21, 'jre')]);

    // Official 404 counts as "no asset" and triggers JDK fallback.
    const notFoundAdapter: RuntimeAdapter = {
      ...jdkAdapter,
      getJson: async (url) => {
        jsonCalls.push(url);
        if (url.includes('image_type=jre')) throw Object.assign(new Error('Not Found'), { status: 404 });
        return [makeAdoptiumAsset(jdk)];
      },
    };
    jsonCalls.length = 0;
    expect(await resolveAdoptiumRelease(21, { adapter: notFoundAdapter })).toMatchObject({ imageType: 'jdk' });
    expect(jsonCalls).toEqual([adoptiumAssetsUrl(21, 'jre'), adoptiumAssetsUrl(21, 'jdk')]);

    // Malformed response must never trigger a JDK fallback query.
    const malformedAdapter: RuntimeAdapter = { ...adapter, getJson: async (url) => { jsonCalls.push(url); return {}; } };
    jsonCalls.length = 0;
    await expect(resolveAdoptiumRelease(21, { adapter: malformedAdapter })).rejects.toThrow(/格式无效/);
    expect(jsonCalls).toEqual([adoptiumAssetsUrl(21, 'jre')]);

    // Security error in JRE metadata must never trigger a JDK fallback query.
    const bad = makeAdoptiumAsset(jre);
    bad.binary.package.link = 'https://evil.example.com/jre.zip';
    const unsafeAdapter: RuntimeAdapter = { ...adapter, getJson: async (url) => { jsonCalls.push(url); return [bad]; } };
    jsonCalls.length = 0;
    await expect(resolveAdoptiumRelease(21, { adapter: unsafeAdapter })).rejects.toThrow(/白名单/);
    expect(jsonCalls).toEqual([adoptiumAssetsUrl(21, 'jre')]);

    expect(selectRuntimeRelease([jre, jdk], { major: 21 })).toBe(jre);
    expect(() => selectRuntimeRelease([jdk], { major: 21, allowJdkFallback: false })).toThrow(/未提供/);
    expect(await fetchAdoptiumReleases(21, 'jre', { adapter: makeAdapter({ release: jre, assets: [] }) }))
      .toEqual([]);
    await expect(fetchAdoptiumReleases(21, 'jre', {
      adapter: makeAdapter({ release: jre, assets: [makeAdoptiumAsset(jre), bad] }),
    })).rejects.toThrow(/白名单/);
  });

  it('默认元数据适配器锁定官方主机、禁止重定向、限制 4MiB 并支持取消', async () => {
    const spy = vi.spyOn(axios, 'request');
    const response = (status: number, data: unknown, config: AxiosRequestConfig): Promise<AxiosResponse> =>
      Promise.resolve({ status, statusText: '', data, headers: {}, config } as AxiosResponse);
    try {
      let seenConfig: AxiosRequestConfig | undefined;
      spy.mockImplementation((config: AxiosRequestConfig) => {
        seenConfig = config;
        return response(200, [OFFICIAL_MINIMAL_FIXTURE], config) as never;
      });
      const releases = await fetchAdoptiumReleases(21, 'jre');
      expect(releases).toHaveLength(1);
      expect(releases[0].version).toBe('21.0.5+11.0.LTS');
      expect(String(seenConfig?.url)).toBe(adoptiumAssetsUrl(21, 'jre'));
      expect(seenConfig).toMatchObject({ maxRedirects: 0, maxContentLength: 4 * 1024 * 1024, method: 'GET' });
      expect(seenConfig?.signal).toBeInstanceOf(AbortSignal);

      spy.mockImplementation((config: AxiosRequestConfig) => response(302, undefined, config) as never);
      await expect(fetchAdoptiumReleases(21, 'jre')).rejects.toThrow(/重定向/);

      spy.mockImplementation((config: AxiosRequestConfig) => response(403, undefined, config) as never);
      await expect(resolveAdoptiumRelease(21)).rejects.toThrow(/HTTP 403/);
      expect(spy).toHaveBeenCalledTimes(3); // 403 must not trigger a JDK fallback request

      const jdkFixture = makeAdoptiumAsset(makeRelease(Buffer.from('zip'), { imageType: 'jdk' }));
      spy.mockImplementation((config: AxiosRequestConfig) => {
        if (String(config.url).includes('image_type=jre')) return response(404, undefined, config) as never;
        return response(200, [jdkFixture], config) as never;
      });
      expect(await resolveAdoptiumRelease(21)).toMatchObject({ imageType: 'jdk', version: '21.0.5+11.0.LTS' });
      expect(spy).toHaveBeenCalledTimes(5); // official JRE 404 -> single JDK query after 3 earlier calls

      const controller = new AbortController();
      spy.mockImplementation((config: AxiosRequestConfig) => new Promise<AxiosResponse>((_resolve, reject) => {
        config.signal?.addEventListener('abort', () => reject(new Error('aborted')), { once: true });
      }) as never);
      const promise = fetchAdoptiumReleases(21, 'jre', { signal: controller.signal });
      await vi.waitFor(() => expect(spy).toHaveBeenCalledTimes(6));
      controller.abort();
      await expectCancelled(promise);
    } finally {
      spy.mockRestore();
    }
  });
});

describe('下载完整性与主机白名单', () => {
  it('大小与 SHA-256 均通过时完成安装，下载器收到官方主机白名单和期望大小', async () => {
    const roots = freshRoots('happy');
    const zip = await validZip(21);
    const release = makeRelease(zip);
    setAssetRoute({ body: zip });
    downloadCalls.length = 0;
    const { ctx, messages } = makeCtx();
    const result = await ensureWindowsRuntime(roots, { major: 21, platform: 'win32', architecture: 'x64', adapter: makeAdapter({ release }) }, ctx);

    expect(result.reused).toBe(false);
    expect(result.major).toBe(21);
    expect(result.imageType).toBe('jre');
    expect(result.installDir).toBe(path.join(roots.data, 'runtimes', 'java-21-win-x64'));
    expect(result.javaPath).toBe(path.join(result.installDir, 'jdk-21.0.5+11-jre', 'bin', 'java.exe'));
    expect(result.javaPath.startsWith(`${result.installDir}${path.sep}`)).toBe(true);
    expect(result.javaPath).not.toContain('.stage-');
    expect(fs.existsSync(result.javaPath)).toBe(true);
    expect(result.java).toMatchObject({ major: 21, architecture: 'x64', valid: true, source: 'common' });
    expect(fs.readFileSync(result.javaPath)).toEqual(Buffer.from('MZ-fake-windows-java-binary'));
    expect(downloadCalls).toHaveLength(1);
    expect(downloadCalls[0]).toMatchObject({ expectedSize: zip.length, maxBytes: zip.length });
    expect(downloadCalls[0].allowedHosts).toEqual([...OFFICIAL_DISTRIBUTION_HOSTS]);
    expect(messages.some((m) => m.includes('SHA-256'))).toBe(true);
    expect(runtimeDirs(roots)).toEqual({ staged: [], backups: [], installs: ['java-21-win-x64'] });
    expect(fs.existsSync(path.join(roots.cache, 'runtimes', `${release.sha256}.zip`))).toBe(true);
  });

  it('同大小篡改内容触发 SHA-256 失败，清理缓存与暂存且不安装', async () => {
    const roots = freshRoots('sha-mismatch');
    const zip = await validZip();
    const release = makeRelease(zip);
    const corrupt = Buffer.from(zip);
    corrupt[corrupt.length - 1] ^= 0xff; // same size, different bytes
    expect(corrupt.length).toBe(release.size);
    setAssetRoute({ body: corrupt });
    const { ctx } = makeCtx();
    await expect(ensureWindowsRuntime(roots, {
      major: 21, platform: 'win32', architecture: 'x64', adapter: makeAdapter({ release }),
    }, ctx)).rejects.toThrow(/SHA-256 校验失败/);
    expect(fs.existsSync(path.join(roots.cache, 'runtimes', `${release.sha256}.zip`))).toBe(false);
    expect(runtimeDirs(roots)).toEqual({ staged: [], backups: [], installs: [] });
  });

  it('实际下载大小不符时拒绝安装', async () => {
    const roots = freshRoots('size-mismatch');
    const zip = await validZip();
    const release = makeRelease(zip, { size: zip.length + 12, sha256: sha256(Buffer.concat([zip, Buffer.alloc(12)])) });
    setAssetRoute({ body: zip });
    await expect(ensureWindowsRuntime(roots, {
      major: 21, platform: 'win32', architecture: 'x64', adapter: makeAdapter({ release }),
    })).rejects.toThrow(/大小|不完整/);
    expect(runtimeDirs(roots)).toEqual({ staged: [], backups: [], installs: [] });
  });

  it('重定向到非官方主机时由 HTTP 下载器拒绝，且不信任任意 URL', async () => {
    const roots = freshRoots('bad-redirect');
    const zip = await validZip();
    const release = makeRelease(zip);
    setAssetRoute({ status: 302, location: 'https://evil.example.com/jre.zip' });
    downloadCalls.length = 0;
    await expect(ensureWindowsRuntime(roots, {
      major: 21, platform: 'win32', architecture: 'x64', adapter: makeAdapter({ release }),
    })).rejects.toThrow(/不允许的主机/);
    expect(downloadCalls[0].allowedHosts).not.toContain('evil.example.com');
    expect(runtimeDirs(roots)).toEqual({ staged: [], backups: [], installs: [] });
  });
});

describe('Java 二进制验证与单实例约束', () => {
  it('java -version 返回 null、版本不符、架构不符或无效时均拒绝发布', async () => {
    const cases: Array<{ name: string; inspect: RuntimeAdapter['inspectJava']; pattern: RegExp }> = [
      { name: 'null', inspect: async () => null, pattern: /java -version 校验/ },
      {
        name: 'wrong-major',
        inspect: async (p, s): Promise<JavaInfo> => ({ path: p, version: '17.0.13', major: 17, architecture: 'x64', source: s, valid: true }),
        pattern: /主版本不匹配/,
      },
      {
        name: 'wrong-arch',
        inspect: async (p, s): Promise<JavaInfo> => ({ path: p, version: '21.0.5', major: 21, architecture: 'x86', source: s, valid: true }),
        pattern: /架构不匹配/,
      },
      {
        name: 'wrong-version',
        inspect: async (p, s): Promise<JavaInfo> => ({ path: p, version: '21.0.9', major: 21, architecture: 'x64', source: s, valid: true }),
        pattern: /版本与官方发布不一致/,
      },
      {
        name: 'prefix-collision-version',
        inspect: async (p, s): Promise<JavaInfo> => ({ path: p, version: '21.0.50', major: 21, architecture: 'x64', source: s, valid: true }),
        pattern: /版本与官方发布不一致/,
      },
      {
        name: 'invalid',
        inspect: async (p, s): Promise<JavaInfo> => ({ path: p, version: '21.0.5', major: 21, architecture: 'x64', source: s, valid: false }),
        pattern: /java -version 校验/,
      },
    ];
    for (const c of cases) {
      const roots = freshRoots(`java-check-${c.name}`);
      const zip = await validZip();
      const release = makeRelease(zip);
      setAssetRoute({ body: zip });
      await expect(ensureWindowsRuntime(roots, {
        major: 21, platform: 'win32', architecture: 'x64',
        adapter: makeAdapter({ release, inspect: c.inspect }),
      })).rejects.toThrow(c.pattern);
      expect(runtimeDirs(roots)).toEqual({ staged: [], backups: [], installs: [] });
    }
  });

  it('Java 8 传统 1.8.0_452 输出与官方 8.0.452+8 匹配并成功安装', async () => {
    const roots = freshRoots('java8-legacy');
    const zip = await validZip(8);
    const release = makeRelease(zip, {
      major: 8,
      version: '8.0.452+8',
      url: 'https://github.com/adoptium/temurin8-binaries/releases/download/jdk8u452-b08/OpenJDK8U-jre_x64_windows_hotspot_8u452b08.zip',
    });
    setAssetRoute({ body: zip });
    const adapter = makeAdapter({
      release,
      inspect: async (p, s): Promise<JavaInfo> => ({
        path: p, version: '1.8.0_452', major: 8, architecture: 'x64', source: s, valid: true,
      }),
    });
    jsonCalls.length = 0;
    const result = await ensureWindowsRuntime(roots, {
      major: 8, platform: 'win32', architecture: 'x64', adapter,
    });
    expect(jsonCalls).toEqual([adoptiumAssetsUrl(8, 'jre')]);
    expect(result).toMatchObject({ major: 8, version: '1.8.0_452', reused: false });
    expect(result.release).toMatchObject({
      major: 8, version: '8.0.452+8', imageType: 'jre', url: release.url,
    });
    expect(result.javaPath).toBe(path.join(result.installDir, 'jdk-8.0.5+11-jre', 'bin', 'java.exe'));
  });

  it('要求恰好一个位于嵌套 JRE/JDK bin 目录内的 java.exe', async () => {
    const roots = freshRoots('java-count');
    const zip = await validZip();
    const release = makeRelease(zip);
    const withTwo = await makeZip([
      { name: 'jdk-21/bin/java.exe', body: 'a' },
      { name: 'other/bin/java.exe', body: 'b' },
    ]);
    const withFlat = await makeZip([{ name: 'bin/java.exe', body: 'a' }]);
    setAssetRoute({ body: withTwo });
    await expect(ensureWindowsRuntime(roots, {
      major: 21, platform: 'win32', architecture: 'x64',
      adapter: makeAdapter({ release: makeRelease(withTwo) }),
    })).rejects.toThrow(/恰好包含一个/);
    setAssetRoute({ body: withFlat });
    await expect(ensureWindowsRuntime(roots, {
      major: 21, platform: 'win32', architecture: 'x64',
      adapter: makeAdapter({ release: makeRelease(withFlat) }),
    })).rejects.toThrow(/bin 子目录/);
    expect(runtimeDirs(roots)).toEqual({ staged: [], backups: [], installs: [] });
    expect(zip.length).toBeGreaterThan(0);
  });
});

describe('安全解压：路径攻击、特殊文件、重复项与资源上限', () => {
  it('拒绝上级跳转、绝对路径、盘符、Windows 保留名与尾随点', async () => {
    const staging = path.join(TMP, 'extract-path-attacks');
    const outside = path.join(TMP, 'outside-sentinel.txt');
    fs.rmSync(staging, { recursive: true, force: true });
    fs.writeFileSync(outside, 'do-not-touch');
    const attacks = [
      'jdk-21/../../evil.txt',
      '/absolute/evil.txt',
      'C:/windows/evil.txt',
      'jdk-21/CON.txt',
      'jdk-21/evil.',
      'jdk-21/bin/../evil.txt',
    ];
    for (const attack of attacks) {
      const placeholder = 'x'.repeat(attack.length);
      const zip = await makeZip([{ name: placeholder, body: 'pwned' }]);
      const malicious = patchZipName(zip, placeholder, attack);
      await expect(extractRuntimeZip(malicious, staging)).rejects.toThrow();
      expect(fs.existsSync(outside)).toBe(true);
      expect(fs.readFileSync(outside, 'utf8')).toBe('do-not-touch');
    }
    expect(fs.existsSync(staging)).toBe(false);
  });

  it('拒绝反斜杠混淆路径攻击（Windows/Linux 均安全）', async () => {
    const staging = path.join(TMP, 'extract-backslash');
    const attack = 'jdk-21\\..\\..\\evil.txt';
    const zip = await makeZip([{ name: 'x'.repeat(attack.length), body: 'pwned' }]);
    const malicious = patchZipName(zip, 'x'.repeat(attack.length), attack);
    await expect(extractRuntimeZip(malicious, staging)).rejects.toThrow(/非法路径段|上级目录|绝对路径|invalid relative path/);
  });

  it('拒绝符号链接、FIFO 等特殊文件条目', async () => {
    const staging = path.join(TMP, 'extract-special');
    const symlinkZip = await makeZip([{ name: 'jdk-21/bin/java.exe', body: '../../outside', mode: 0o120777 }]);
    await expect(extractRuntimeZip(symlinkZip, staging)).rejects.toThrow(/符号链接或特殊文件/);
    const fifoZip = await makeZip([{ name: 'jdk-21/bin/java.exe', body: 'x', mode: 0o010644 }]);
    await expect(extractRuntimeZip(fifoZip, staging)).rejects.toThrow(/符号链接或特殊文件/);
  });

  it('拒绝重复及大小写不敏感重复路径与目录/文件前缀冲突', async () => {
    const staging = path.join(TMP, 'extract-duplicates');
    const exact = await makeZip([
      { name: 'jdk-21/bin/java.exe', body: 'a' },
      { name: 'jdk-21/bin/java.exe', body: 'b' },
    ]);
    await expect(extractRuntimeZip(exact, staging)).rejects.toThrow(/重复路径/);
    const caseInsensitive = await makeZip([
      { name: 'jdk-21/bin/java.exe', body: 'a' },
      { name: 'JDK-21/BIN/JAVA.EXE', body: 'b' },
    ]);
    await expect(extractRuntimeZip(caseInsensitive, staging)).rejects.toThrow(/重复路径/);
    const prefixConflict = await makeZip([
      { name: 'jdk-21/bin', body: 'a' },
      { name: 'jdk-21/bin/java.exe', body: 'b' },
    ]);
    await expect(extractRuntimeZip(prefixConflict, staging)).rejects.toThrow(/冲突/);
  });

  it('拒绝声明过大/实际不符的解压大小、条目数与总大小超限（zip bomb 防护）', async () => {
    const staging = path.join(TMP, 'extract-limits');
    const zip = await validZip();
    await expect(extractRuntimeZip(zip, staging, { limits: { maxEntries: 2 } }))
      .rejects.toThrow(/条目数超出上限/);
    await expect(extractRuntimeZip(zip, staging, { limits: { maxEntryBytes: 8 } }))
      .rejects.toThrow(/解压大小无效或超出上限/);
    await expect(extractRuntimeZip(zip, staging, { limits: { maxTotalUncompressedBytes: 16 } }))
      .rejects.toThrow(/总解压大小超出上限/);
    // Claim an entry larger than the per-entry cap while storing tiny data.
    const bomb = patchDeclaredUncompressedSize(zip, 27, DEFAULT_RUNTIME_LIMITS.maxEntryBytes + 1);
    await expect(extractRuntimeZip(bomb, staging)).rejects.toThrow(/解压大小无效或超出上限/);
    // Claim a smaller actual size than the stored data.
    const understated = patchDeclaredUncompressedSize(zip, 27, 4);
    await expect(extractRuntimeZip(understated, staging)).rejects.toThrow();
    // Overstated but in-bounds declared size must also be caught by stream/size checks.
    const overstated = patchDeclaredUncompressedSize(zip, 27, 200);
    await expect(extractRuntimeZip(overstated, staging)).rejects.toThrow();
    // Invalid limit overrides are rejected and limits can never be raised above hard caps.
    await expect(extractRuntimeZip(zip, staging, { limits: { maxEntries: 0 } })).rejects.toThrow(/上限无效/);
    expect(DEFAULT_RUNTIME_LIMITS.maxTotalUncompressedBytes).toBe(1024 * 1024 * 1024);
    expect(() => validateAdoptiumAsset(makeAdoptiumAsset(makeRelease(zip, {
      size: DEFAULT_RUNTIME_LIMITS.maxDownloadBytes + 1,
    })), { major: 21, imageType: 'jre' })).toThrow(/大小/);
  });

  it('拒绝向已有符号链接目标解压，不触碰外部文件', async () => {
    const staging = path.join(TMP, 'extract-preexisting-symlink');
    const outside = path.join(TMP, 'symlink-outside.txt');
    fs.rmSync(staging, { recursive: true, force: true });
    fs.mkdirSync(path.join(staging, 'jdk-21.0.5+11-jre', 'bin'), { recursive: true });
    fs.writeFileSync(outside, 'sentinel');
    fs.symlinkSync(outside, path.join(staging, 'jdk-21.0.5+11-jre', 'bin', 'java.exe'));
    await expect(extractRuntimeZip(await validZip(), staging)).rejects.toThrow();
    expect(fs.readFileSync(outside, 'utf8')).toBe('sentinel');
    expect(fs.lstatSync(path.join(staging, 'jdk-21.0.5+11-jre', 'bin', 'java.exe')).isSymbolicLink()).toBe(true);
  });
});

describe('版本感知复用、原子发布、并发与取消', () => {
  it('按主版本安装，兼容复用，非兼容版本独立安装且旧安装保持不变', async () => {
    const roots = freshRoots('reuse');
    const zip21 = await validZip(21);
    const rel21 = makeRelease(zip21);
    setAssetRoute({ body: zip21 });
    const first = await ensureWindowsRuntime(roots, {
      major: 21, platform: 'win32', architecture: 'x64', adapter: makeAdapter({ release: rel21 }),
    });
    const java21Bytes = fs.readFileSync(first.javaPath);

    jsonCalls.length = 0;
    const reused = await ensureWindowsRuntime(roots, {
      major: 21, platform: 'win32', architecture: 'x64', adapter: makeAdapter({ release: rel21 }),
    });
    expect(reused.reused).toBe(true);
    expect(reused.javaPath).toBe(first.javaPath);
    expect(reused.release).toBeUndefined();
    expect(jsonCalls).toEqual([]);

    const discovered = await discoverManagedRuntimes(roots, { platform: 'win32', inspector: async (p, s) => makeAdapter({ release: rel21 }).inspectJava!(p, s) });
    expect(discovered).toHaveLength(1);
    expect(await findAcceptableManagedRuntime(roots, 21, { platform: 'win32', inspector: makeAdapter({ release: rel21 }).inspectJava }))
      .toMatchObject({ major: 21 });
    expect(await findAcceptableManagedRuntime(roots, 17, { platform: 'win32', inspector: makeAdapter({ release: rel21 }).inspectJava }))
      .toMatchObject({ major: 21 });
    expect(await findAcceptableManagedRuntime(roots, 17, {
      allowNewerMajor: false, platform: 'win32', inspector: makeAdapter({ release: rel21 }).inspectJava,
    })).toBeNull();

    const zip17 = await validZip(17);
    const rel17 = makeRelease(zip17, { major: 17, version: '17.0.13+11' });
    setAssetRoute({ body: zip17 });
    const installed17 = await ensureWindowsRuntime(roots, {
      major: 17, platform: 'win32', architecture: 'x64', allowNewerMajor: false,
      adapter: makeAdapter({ release: rel17, inspect: async (p, s) => ({
        path: p,
        version: p.includes('java-21-win-x64') ? '21.0.5' : '17.0.13',
        major: p.includes('java-21-win-x64') ? 21 : 17,
        architecture: 'x64', source: s, valid: true,
      }) }),
    });
    expect(installed17.reused).toBe(false);
    expect(installed17.installDir).toBe(path.join(roots.data, 'runtimes', 'java-17-win-x64'));
    expect(fs.readFileSync(first.javaPath)).toEqual(java21Bytes);
    expect(runtimeDirs(roots)).toEqual({ staged: [], backups: [], installs: ['java-17-win-x64', 'java-21-win-x64'] });
  });

  it('已有有效运行时在后续安装失败时完全不受影响，暂存目录清理完毕', async () => {
    const roots = freshRoots('atomic-failure');
    const zip = await validZip();
    const release = makeRelease(zip);
    setAssetRoute({ body: zip });
    const good = await ensureWindowsRuntime(roots, {
      major: 21, platform: 'win32', architecture: 'x64', adapter: makeAdapter({ release }),
    });
    const before = fs.readFileSync(good.javaPath);

    // Force a fresh (uncached) download so the tampered payload is actually fetched.
    fs.rmSync(path.join(roots.cache, 'runtimes'), { recursive: true, force: true });
    const tampered = Buffer.from(zip);
    tampered[tampered.length - 1] ^= 0xff;
    setAssetRoute({ body: tampered });
    await expect(ensureWindowsRuntime(roots, {
      major: 21, platform: 'win32', architecture: 'x64', forceInstall: true,
      adapter: makeAdapter({ release }),
    })).rejects.toThrow(/SHA-256 校验失败/);
    expect(fs.readFileSync(good.javaPath)).toEqual(before);
    expect(runtimeDirs(roots)).toEqual({ staged: [], backups: [], installs: ['java-21-win-x64'] });

    // Also fail during post-extraction Java verification: prior install still untouched.
    setAssetRoute({ body: zip });
    await expect(ensureWindowsRuntime(roots, {
      major: 21, platform: 'win32', architecture: 'x64', forceInstall: true,
      adapter: makeAdapter({ release, inspect: async () => null }),
    })).rejects.toThrow(/java -version 校验/);
    expect(fs.readFileSync(good.javaPath)).toEqual(before);
    expect(runtimeDirs(roots)).toEqual({ staged: [], backups: [], installs: ['java-21-win-x64'] });
  });

  it('JDK 回退安装后复用保留 imageType=jdk 标记', async () => {
    const roots = freshRoots('jdk-reuse');
    const zip = await validZip();
    const jdk = makeRelease(zip, { imageType: 'jdk' });
    const adapter: RuntimeAdapter = {
      ...makeAdapter({ release: jdk }),
      getJson: async (url) => url.includes('image_type=jre') ? [] : [makeAdoptiumAsset(jdk)],
    };
    setAssetRoute({ body: zip });
    const installed = await ensureWindowsRuntime(roots, {
      major: 21, platform: 'win32', architecture: 'x64', adapter,
    });
    expect(installed.imageType).toBe('jdk');
    const reused = await ensureWindowsRuntime(roots, {
      major: 21, platform: 'win32', architecture: 'x64', adapter,
    });
    expect(reused.reused).toBe(true);
    expect(reused.imageType).toBe('jdk');
  });

  it('在途请求按选项隔离，多等待者共享进度与单次元数据查询', async () => {
    const roots = freshRoots('inflight-options');
    const zip21 = await validZip(21);
    const rel21 = makeRelease(zip21);
    setAssetRoute({ body: zip21 });
    await ensureWindowsRuntime(roots, {
      major: 21, platform: 'win32', architecture: 'x64', adapter: makeAdapter({ release: rel21 }),
    });

    const zip17 = await validZip(17);
    const rel17 = makeRelease(zip17, { major: 17, version: '17.0.13+11' });
    setAssetRoute({ body: zip17 });
    const pathAware = async (p: string, s: JavaInfo['source']): Promise<JavaInfo> => ({
      path: p,
      version: p.includes('java-21-win-x64') ? '21.0.5' : '17.0.13',
      major: p.includes('java-21-win-x64') ? 21 : 17,
      architecture: 'x64', source: s, valid: true,
    });
    const [reusedNewer, strictInstall] = await Promise.all([
      ensureWindowsRuntime(roots, {
        major: 17, allowNewerMajor: true, platform: 'win32', architecture: 'x64',
        adapter: makeAdapter({ release: rel17, inspect: pathAware }),
      }),
      ensureWindowsRuntime(roots, {
        major: 17, allowNewerMajor: false, platform: 'win32', architecture: 'x64',
        adapter: makeAdapter({ release: rel17, inspect: pathAware }),
      }),
    ]);
    expect(reusedNewer).toMatchObject({ reused: true, major: 21 });
    expect(strictInstall).toMatchObject({ reused: false, major: 17 });

    const progressRoots = freshRoots('inflight-progress');
    setAssetRoute({ body: zip21 });
    jsonCalls.length = 0;
    const c1 = makeCtx();
    const c2 = makeCtx();
    const [a, b] = await Promise.all([
      ensureWindowsRuntime(progressRoots, {
        major: 21, platform: 'win32', architecture: 'x64', adapter: makeAdapter({ release: rel21 }),
      }, c1.ctx),
      ensureWindowsRuntime(progressRoots, {
        major: 21, platform: 'win32', architecture: 'x64', adapter: makeAdapter({ release: rel21 }),
      }, c2.ctx),
    ]);
    expect(jsonCalls).toHaveLength(1);
    expect(a.javaPath).toBe(b.javaPath);
    expect(c1.messages.length).toBeGreaterThan(0);
    expect(c2.messages.length).toBeGreaterThan(0);
    expect(runtimeDirs(roots)).toEqual({ staged: [], backups: [], installs: ['java-17-win-x64', 'java-21-win-x64'] });
  });

  it('同一主版本并发请求共享单次元数据查询与下载，不产生残留暂存', async () => {
    const roots = freshRoots('concurrent');
    const zip = await validZip();
    const release = makeRelease(zip);
    setAssetRoute({ body: zip });
    jsonCalls.length = 0;
    downloadCalls.length = 0;
    const adapter = makeAdapter({ release });
    const results = await Promise.all([0, 1, 2].map(() => ensureWindowsRuntime(roots, {
      major: 21, platform: 'win32', architecture: 'x64', adapter,
    })));
    expect(jsonCalls).toHaveLength(1);
    expect(downloadCalls).toHaveLength(1);
    expect(new Set(results.map((r) => r.javaPath)).size).toBe(1);
    expect(runtimeDirs(roots)).toEqual({ staged: [], backups: [], installs: ['java-21-win-x64'] });
  });

  it('Java 8 默认要求精确主版本复用，不会被 Java 21 复用；显式放宽才复用', async () => {
    const roots = freshRoots('java8-exact-reuse');
    const zip21 = await validZip(21);
    const rel21 = makeRelease(zip21);
    setAssetRoute({ body: zip21 });
    const pathAware = async (p: string, s: JavaInfo['source']): Promise<JavaInfo> =>
      (p.includes('java-21-win-x64') || p.includes('jdk-21.0.5+11-jre'))
        ? { path: p, version: '21.0.5', major: 21, architecture: 'x64', source: s, valid: true }
        : { path: p, version: '1.8.0_432', major: 8, architecture: 'x64', source: s, valid: true };
    await ensureWindowsRuntime(roots, {
      major: 21, platform: 'win32', architecture: 'x64',
      adapter: makeAdapter({ release: rel21, inspect: pathAware }),
    });

    const zip8 = await validZip(8);
    const rel8 = makeRelease(zip8, { major: 8, version: '8.0.432+6' });
    setAssetRoute({ body: zip8 });
    const adapter = makeAdapter({ release: rel8, inspect: pathAware });
    const loose = await ensureWindowsRuntime(roots, {
      major: 8, allowNewerMajor: true, platform: 'win32', architecture: 'x64', adapter,
    });
    expect(loose).toMatchObject({ reused: true, major: 21 });

    const strict = await ensureWindowsRuntime(roots, {
      major: 8, platform: 'win32', architecture: 'x64', adapter,
    });
    expect(strict).toMatchObject({ reused: false, major: 8 });
    expect(strict.installDir).toBe(path.join(roots.data, 'runtimes', 'java-8-win-x64'));
    expect(runtimeDirs(roots)).toEqual({ staged: [], backups: [], installs: ['java-21-win-x64', 'java-8-win-x64'] });
  });

  it('不同语义并发请求取消互不干扰，等待者结束后释放监听', async () => {
    const roots = freshRoots('cancel-isolation');
    const zip21 = await validZip(21);
    const rel21 = makeRelease(zip21);
    const zip17 = await validZip(17);
    const rel17 = makeRelease(zip17, { major: 17, version: '17.0.13+11' });
    const pathAware = async (p: string, s: JavaInfo['source']): Promise<JavaInfo> => {
      const is17 = p.includes('java-17-win-x64') || p.includes('jdk-17.');
      return {
        path: p,
        version: is17 ? '17.0.13' : '21.0.5',
        major: is17 ? 17 : 21,
        architecture: 'x64', source: s, valid: true,
      };
    };
    let holdJre21 = true;
    const adapter: RuntimeAdapter = {
      ...makeAdapter({ release: rel21, inspect: pathAware }),
      getJson: async (url, opts) => {
        jsonCalls.push(url);
        if (holdJre21 && url === adoptiumAssetsUrl(21, 'jre')) {
          return new Promise((_resolve, reject) => {
            opts?.signal?.addEventListener('abort', () => reject(new Error('已取消')), { once: true });
          });
        }
        return url === adoptiumAssetsUrl(17, 'jre') ? [makeAdoptiumAsset(rel17)] : [makeAdoptiumAsset(rel21)];
      },
    };
    setAssetRoute({ body: zip17 });
    jsonCalls.length = 0;
    const controller = new AbortController();
    const cancelled = ensureWindowsRuntime(roots, {
      major: 21, platform: 'win32', architecture: 'x64', adapter,
    }, makeCtx(controller.signal).ctx);
    const other = ensureWindowsRuntime(roots, {
      major: 17, platform: 'win32', architecture: 'x64', adapter,
    });
    await vi.waitFor(() => expect(jsonCalls).toContain(adoptiumAssetsUrl(17, 'jre')));
    controller.abort();
    await expectCancelled(cancelled);
    expect(await other).toMatchObject({ reused: false, major: 17 });
    expect(runtimeDirs(roots)).toEqual({ staged: [], backups: [], installs: ['java-17-win-x64'] });

    // Waiters on a shared request must detach their abort listeners when settled.
    setAssetRoute({ body: zip21 });
    holdJre21 = false;
    const c1Controller = new AbortController();
    const c1 = makeCtx(c1Controller.signal);
    const c2 = makeCtx();
    const addSpy = vi.spyOn(c1Controller.signal, 'addEventListener');
    const removeSpy = vi.spyOn(c1Controller.signal, 'removeEventListener');
    const [a, b] = await Promise.all([
      ensureWindowsRuntime(roots, { major: 21, platform: 'win32', architecture: 'x64', adapter }, c1.ctx),
      ensureWindowsRuntime(roots, { major: 21, platform: 'win32', architecture: 'x64', adapter }, c2.ctx),
    ]);
    expect(a.javaPath).toBe(b.javaPath);
    expect(addSpy).toHaveBeenCalled();
    expect(removeSpy).toHaveBeenCalledTimes(addSpy.mock.calls.length);
    c1Controller.abort(); // cancellation after completion must not disturb the published runtime
    expect(fs.existsSync(a.javaPath)).toBe(true);
    expect(runtimeDirs(roots)).toEqual({ staged: [], backups: [], installs: ['java-17-win-x64', 'java-21-win-x64'] });
  });

  it('已缓存的正确压缩包可在强制重装时复用且通过 SHA-256 校验', async () => {
    const roots = freshRoots('cache-hit');
    const zip = await validZip();
    const release = makeRelease(zip);
    setAssetRoute({ body: zip });
    const adapter = makeAdapter({ release });
    await ensureWindowsRuntime(roots, { major: 21, platform: 'win32', architecture: 'x64', adapter });
    setAssetRoute({ body: Buffer.from('should-not-be-fetched') });
    const hitsBefore = routes.get('/asset')?.hits ?? 0;
    await ensureWindowsRuntime(roots, { major: 21, platform: 'win32', architecture: 'x64', forceInstall: true, adapter });
    expect(routes.get('/asset')?.hits ?? 0).toBe(hitsBefore);
  });

  it('生产环境仅允许 Windows x64', async () => {
    const roots = freshRoots('host-guard');
    const spy = vi.spyOn(axios, 'request');
    try {
      // On non-Windows hosts, omitting platform exercises the real process.platform
      // guard; on actual Windows runners, inject a non-Windows platform so the guard
      // rejects before any Adoptium metadata request (which would hit HTTP 403).
      const hostRequest = process.platform === 'win32'
        ? { major: 21, platform: 'linux' as NodeJS.Platform }
        : { major: 21 };
      await expect(ensureWindowsRuntime(roots, hostRequest)).rejects.toThrow(/Windows x64/);
      await expect(ensureWindowsRuntime(roots, { major: 21, platform: 'win32', architecture: 'arm64' }))
        .rejects.toThrow(/Windows x64/);
      expect(spy).not.toHaveBeenCalled();
    } finally {
      spy.mockRestore();
    }
  });

  it('取消元数据、下载、解压与校验阶段均抛出精确已取消并清理暂存，保留旧安装', async () => {
    // 1a. Pre-cancelled signal.
    {
      const roots = freshRoots('cancel-metadata');
      const controller = new AbortController();
      controller.abort();
      const zip = await validZip();
      await expectCancelled(ensureWindowsRuntime(roots, {
        major: 21, platform: 'win32', architecture: 'x64', adapter: makeAdapter({ release: makeRelease(zip) }),
      }, makeCtx(controller.signal).ctx));
      expect(runtimeDirs(roots)).toEqual({ staged: [], backups: [], installs: [] });
    }

    // 1b. In-flight metadata fetch cancellation.
    {
      const roots = freshRoots('cancel-metadata-inflight');
      const controller = new AbortController();
      const zip = await validZip();
      const adapter = makeAdapter({ release: makeRelease(zip) });
      let metadataStarted = false;
      const custom: RuntimeAdapter = {
        ...adapter,
        getJson: (url, opts) => new Promise((_resolve, reject) => {
          metadataStarted = true;
          opts?.signal?.addEventListener('abort', () => reject(new Error('已取消')), { once: true });
        }),
      };
      const promise = ensureWindowsRuntime(roots, {
        major: 21, platform: 'win32', architecture: 'x64', adapter: custom,
      }, makeCtx(controller.signal).ctx);
      await vi.waitFor(() => expect(metadataStarted).toBe(true));
      controller.abort();
      await expectCancelled(promise);
      expect(runtimeDirs(roots)).toEqual({ staged: [], backups: [], installs: [] });
    }

    const zip = await validZip();
    const release = makeRelease(zip);
    const roots = freshRoots('cancel-stages');

    // Install a valid runtime first so we can verify it stays intact.
    setAssetRoute({ body: zip });
    const good = await ensureWindowsRuntime(roots, {
      major: 21, platform: 'win32', architecture: 'x64', adapter: makeAdapter({ release }),
    });
    const before = fs.readFileSync(good.javaPath);

    // 2. Cancel during network download.
    {
      const controller = new AbortController();
      fs.rmSync(path.join(roots.cache, 'runtimes'), { recursive: true, force: true });
      setAssetRoute({ hold: true });
      const promise = ensureWindowsRuntime(roots, {
        major: 21, platform: 'win32', architecture: 'x64', forceInstall: true,
        adapter: makeAdapter({ release }),
      }, makeCtx(controller.signal).ctx);
      await vi.waitFor(() => expect(routes.get('/asset')?.hits ?? 0).toBeGreaterThan(0));
      controller.abort();
      await expectCancelled(promise);
      expect(runtimeDirs(roots)).toEqual({ staged: [], backups: [], installs: ['java-21-win-x64'] });
      expect(fs.readFileSync(good.javaPath)).toEqual(before);
    }

    // 3. Cancel right after download (before SHA-256 / staging verification).
    {
      const controller = new AbortController();
      fs.rmSync(path.join(roots.cache, 'runtimes'), { recursive: true, force: true });
      setAssetRoute({ body: zip });
      await expectCancelled(ensureWindowsRuntime(roots, {
        major: 21, platform: 'win32', architecture: 'x64', forceInstall: true,
        adapter: makeAdapter({ release, onDownload: () => controller.abort() }),
      }, makeCtx(controller.signal).ctx));
      expect(runtimeDirs(roots)).toEqual({ staged: [], backups: [], installs: ['java-21-win-x64'] });
    }

    // 4. Cancel during extraction on a multi-entry archive.
    {
      const controller = new AbortController();
      fs.rmSync(path.join(roots.cache, 'runtimes'), { recursive: true, force: true });
      setAssetRoute({ body: zip });
      await expectCancelled(ensureWindowsRuntime(roots, {
        major: 21, platform: 'win32', architecture: 'x64', forceInstall: true,
        adapter: makeAdapter({ release }),
        extractionProgress: () => controller.abort(),
      }, makeCtx(controller.signal).ctx));
      expect(runtimeDirs(roots)).toEqual({ staged: [], backups: [], installs: ['java-21-win-x64'] });
      expect(fs.readFileSync(good.javaPath)).toEqual(before);
    }

    // 5. Cancel during Java version/arch verification inside the staged directory.
    {
      const controller = new AbortController();
      setAssetRoute({ body: zip }); // valid cached archive, no re-download needed
      const adapter = makeAdapter({
        release,
        inspect: async (p, s) => {
          controller.abort();
          return { path: p, version: '21.0.5', major: 21, architecture: 'x64', source: s, valid: true };
        },
      });
      await expectCancelled(ensureWindowsRuntime(roots, {
        major: 21, platform: 'win32', architecture: 'x64', forceInstall: true,
        adapter,
      }, makeCtx(controller.signal).ctx));
      expect(runtimeDirs(roots)).toEqual({ staged: [], backups: [], installs: ['java-21-win-x64'] });
      expect(fs.readFileSync(good.javaPath)).toEqual(before);
    }
  });
});
