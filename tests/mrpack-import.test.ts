import { afterEach, describe, expect, it, vi } from 'vitest';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { Readable } from 'node:stream';
import axios, { type AxiosRequestConfig } from 'axios';
import yazl from 'yazl';
import {
  allowedRedirectHostsForFirstHop, createHttpMrpackDownloader, importMrpack,
  inspectMrpack, isMrpackError, MRPACK_FIRST_HOP_HOSTS, MRPACK_REDIRECT_HOSTS,
  MrpackError, validateMrpackDownloadUrl, type MrpackDownloadRequest,
  type MrpackDownloader,
} from '../src/main/modrinth/import';

const TMP = path.join(process.cwd(), 'tests', '.tmp', 'mrpack-import');
fs.rmSync(TMP, { recursive: true, force: true });
fs.mkdirSync(TMP, { recursive: true });

const PAYLOAD = Buffer.from('mrpack-local-fixture-payload-0123456789');
const OTHER_PAYLOAD = Buffer.from('second-candidate-payload-9876543210');
const sha1Of = (b: Buffer) => crypto.createHash('sha1').update(b).digest('hex');
const sha512Of = (b: Buffer) => crypto.createHash('sha512').update(b).digest('hex');
const GOOD_URL = 'https://cdn.modrinth.com/data/ABCdef/versions/1.0/mod.jar';
const GITHUB_URL = 'https://github.com/example/repo/releases/download/v1/mod.jar';

interface EntrySpec {
  name: string;
  content: string | Buffer;
  mode?: number;
  compress?: boolean;
}

async function makeZip(file: string, entries: EntrySpec[]): Promise<void> {
  const zip = new yazl.ZipFile();
  for (const e of entries) {
    const opts: yazl.Options = {};
    if (e.mode !== undefined) opts.mode = e.mode;
    if (e.compress === false) opts.compress = false;
    zip.addBuffer(Buffer.isBuffer(e.content) ? e.content : Buffer.from(e.content), e.name, opts);
  }
  zip.end();
  await new Promise<void>((resolve, reject) => {
    const out = fs.createWriteStream(file);
    zip.outputStream.on('error', reject);
    out.on('error', reject);
    out.on('finish', resolve);
    zip.outputStream.pipe(out);
  });
}

/** Patch equal-length filename bytes in both local and central ZIP headers. */
function patchZipName(raw: Buffer, safe: string, evil: string): Buffer {
  const a = Buffer.from(safe, 'utf8');
  const b = Buffer.from(evil, 'utf8');
  expect(b.length).toBe(a.length);
  const out = Buffer.from(raw);
  let pos = 0;
  let count = 0;
  while ((pos = out.indexOf(a, pos)) !== -1) {
    b.copy(out, pos);
    pos += b.length;
    count++;
  }
  expect(count).toBe(2);
  return out;
}

/** Set the DOS reparse-point bit on the central directory header of a named entry. */
function patchReparse(raw: Buffer, entryName: string): Buffer {
  const out = Buffer.from(raw);
  const needle = Buffer.from(entryName, 'utf8');
  for (let pos = out.indexOf(Buffer.from([0x50, 0x4b, 0x01, 0x02])); pos !== -1;
       pos = out.indexOf(Buffer.from([0x50, 0x4b, 0x01, 0x02]), pos + 4)) {
    const nameLen = out.readUInt16LE(pos + 28);
    if (out.subarray(pos + 46, pos + 46 + nameLen).equals(needle)) {
      out.writeUInt32LE((out.readUInt32LE(pos + 38) | 0x400) >>> 0, pos + 38);
      return out;
    }
  }
  throw new Error('central directory header not found');
}

function baseIndex(patch: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    formatVersion: 1,
    game: 'minecraft',
    versionId: 'test-pack-1.0',
    name: '测试整合包',
    summary: '本地测试用整合包',
    dependencies: { minecraft: '1.20.1', 'fabric-loader': '0.16.9' },
    files: [fileEntry('mods/mod.jar', PAYLOAD)],
    ...patch,
  };
}

function fileEntry(p: string, payload: Buffer, env?: Record<string, string>, extra: Record<string, unknown> = {}) {
  return {
    path: p,
    hashes: { sha1: sha1Of(payload), sha512: sha512Of(payload) },
    fileSize: payload.length,
    downloads: [GOOD_URL],
    ...(env ? { env } : {}),
    ...extra,
  };
}

async function fixture(name: string, index: unknown, extra: EntrySpec[] = []): Promise<string> {
  const file = path.join(TMP, name);
  await makeZip(file, [
    { name: 'modrinth.index.json', content: typeof index === 'string' ? index : JSON.stringify(index) },
    ...extra,
  ]);
  return file;
}

function mockDownloader(
  handler: (req: MrpackDownloadRequest) => Buffer | Promise<Buffer>,
): { downloader: MrpackDownloader; calls: MrpackDownloadRequest[] } {
  const calls: MrpackDownloadRequest[] = [];
  return {
    calls,
    downloader: async (req) => {
      calls.push(req);
      const payload = await handler(req);
      fs.writeFileSync(req.dest, payload, { flag: 'wx' });
    },
  };
}

const canary = (name: string) => path.join(TMP, name);
const targetFor = (name: string) => path.join(TMP, name);

/** A real directory on another filesystem, when available, for EXDEV commit tests. */
const OTHER_FS_ROOT = ['/dev/shm', '/tmp'].find((dir) => {
  try {
    return fs.statSync(dir).isDirectory() && fs.statSync(dir).dev !== fs.statSync(TMP).dev;
  } catch {
    return false;
  }
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe('下载地址与主机策略', () => {
  it('只接受严格 RFC 3986 HTTPS URL 与精确的允许主机', () => {
    expect(validateMrpackDownloadUrl(GOOD_URL)).toBe(GOOD_URL);
    expect(validateMrpackDownloadUrl('https://cdn.modrinth.com:443/a.jar?x=1%20y')).toContain('a.jar');
    expect(validateMrpackDownloadUrl(GITHUB_URL)).toBe(GITHUB_URL);
    expect(validateMrpackDownloadUrl('https://raw.githubusercontent.com/a/b')).toBe('https://raw.githubusercontent.com/a/b');
    expect(validateMrpackDownloadUrl('https://gitlab.com/a/b')).toBe('https://gitlab.com/a/b');
    expect(MRPACK_FIRST_HOP_HOSTS).toEqual([
      'cdn.modrinth.com', 'github.com', 'raw.githubusercontent.com', 'gitlab.com',
    ]);
    expect(MRPACK_REDIRECT_HOSTS).toContain('release-assets.githubusercontent.com');
    expect(MRPACK_REDIRECT_HOSTS).toContain('objects.githubusercontent.com');

    const bad = [
      'http://cdn.modrinth.com/a.jar',
      'https://user:pass@cdn.modrinth.com/a.jar',
      'https://cdn.modrinth.com.evil.invalid/a.jar',
      'https://cdn.modrinth.com./a.jar',
      'https://sub.cdn.modrinth.com/a.jar',
      'https://cdn.modrinth.com:8443/a.jar',
      'https://cdn.modrinth.com/a b.jar',
      'https://cdn.modrinth.com/a%ZZ.jar',
      'https://cdn.modrinth.com/a.jar#frag',
      'https://cdn.modrinth.com\\@evil.invalid/a.jar',
      'file:///etc/passwd',
      'cdn.modrinth.com/a.jar',
      'https://objects.githubusercontent.com/a.jar',
    ];
    for (const url of bad) {
      expect(() => validateMrpackDownloadUrl(url), url).toThrow(MrpackError);
    }
    expect(() => validateMrpackDownloadUrl('https://objects.githubusercontent.com/a.jar', MRPACK_REDIRECT_HOSTS)).not.toThrow();
  });

  it('按首跳主机收窄每一跳的允许主机集合', () => {
    expect(allowedRedirectHostsForFirstHop('cdn.modrinth.com')).toEqual(['cdn.modrinth.com']);
    expect(allowedRedirectHostsForFirstHop('gitlab.com')).toEqual(['gitlab.com']);
    expect(allowedRedirectHostsForFirstHop('raw.githubusercontent.com')).toEqual(['raw.githubusercontent.com']);
    expect(allowedRedirectHostsForFirstHop('github.com')).toEqual([...MRPACK_REDIRECT_HOSTS]);
    expect(() => allowedRedirectHostsForFirstHop('evil.invalid')).toThrow(/不允许的下载地址主机/);
  });
});

describe('inspectMrpack 本地解析（零网络、零写入）', () => {
  it('解析完整清单、依赖、文件分类与覆盖层优先级元数据', async () => {
    const index = baseIndex({
      files: [
        fileEntry('mods/required.jar', PAYLOAD, { client: 'required', server: 'unsupported' }),
        fileEntry('mods/optional.jar', OTHER_PAYLOAD, { client: 'optional', server: 'optional' }),
        fileEntry('mods/client-only.jar', PAYLOAD, { client: 'required', server: 'unsupported' }),
        fileEntry('mods/server-only.jar', PAYLOAD, { client: 'unsupported', server: 'required' }),
        fileEntry('mods/legacy.jar', PAYLOAD, undefined, { optional: true }),
      ],
    });
    const zip = await fixture('full.mrpack', index, [
      { name: 'overrides/config/common.cfg', content: 'common' },
      { name: 'overrides/config/same.cfg', content: 'from-common' },
      { name: 'client-overrides/config/same.cfg', content: 'from-client' },
      { name: 'server-overrides/config/same.cfg', content: 'from-server' },
      { name: 'server-overrides/config/server.cfg', content: 'server' },
      { name: 'modlist.html', content: '<html/>' },
    ]);
    const requestSpy = vi.spyOn(axios, 'request');
    const target = targetFor('should-not-exist-full');
    const info = await inspectMrpack(zip);

    expect(requestSpy).not.toHaveBeenCalled();
    expect(fs.existsSync(target)).toBe(false);
    expect(info.loader).toEqual({ loader: 'fabric', loaderId: 'fabric-loader', loaderVersion: '0.16.9', gameVersion: '1.20.1' });
    expect(info.metadata.name).toBe('测试整合包');
    expect(info.requiredFiles.map((f) => f.path)).toEqual(['mods/required.jar', 'mods/client-only.jar']);
    expect(info.optionalFiles.map((f) => f.path)).toEqual(['mods/optional.jar', 'mods/legacy.jar']);
    expect(info.skippedFiles.map((f) => f.path)).toEqual(['mods/server-only.jar']);
    expect(info.warnings.some((w) => w.includes('客户端不支持'))).toBe(true);
    expect(info.overrides.priority).toEqual(['overrides', 'client-overrides']);
    expect(info.overrides.common).toBe('overrides');
    expect(info.overrides.client).toBe('client-overrides');
    expect(info.overrides.server).toBe('server-overrides');
    expect(info.overrides.ignoredServerEntries).toBe(2);
    expect(info.overrides.overriddenByClient).toEqual(['config/same.cfg']);
    expect(info.overrides.entries).toEqual([
      { path: 'config/common.cfg', layer: 'overrides', size: 6, compressedSize: expect.any(Number) },
      { path: 'config/same.cfg', layer: 'client-overrides', size: 11, compressedSize: expect.any(Number) },
    ]);
  });

  it('清单不在 ZIP 首位且包含 UTF-8 路径时仍正确解析', async () => {
    const zip = path.join(TMP, 'late-utf8.mrpack');
    await makeZip(zip, [
      { name: 'client-overrides/config/中文.cfg', content: '中文内容' },
      { name: 'overrides/config/early.cfg', content: 'early' },
      { name: 'modrinth.index.json', content: JSON.stringify(baseIndex()) },
    ]);
    const info = await inspectMrpack(zip);
    expect(info.metadata.versionId).toBe('test-pack-1.0');
    expect(info.overrides.entries.map((e) => e.path)).toEqual(['config/early.cfg', 'config/中文.cfg']);
  });

  it.each([
    ['forge', { minecraft: '1.20.1', forge: '47.2.0' }, { loader: 'forge', loaderId: 'forge', loaderVersion: '47.2.0', gameVersion: '1.20.1' }],
    ['neoforge', { minecraft: '1.21.1', neoforge: '21.1.77' }, { loader: 'neoforge', loaderId: 'neoforge', loaderVersion: '21.1.77', gameVersion: '1.21.1' }],
    ['fabric-loader', { minecraft: '1.20.1', 'fabric-loader': '0.16.9' }, { loader: 'fabric', loaderId: 'fabric-loader', loaderVersion: '0.16.9', gameVersion: '1.20.1' }],
  ] as const)('支持依赖 %s', async (_label, deps, expected) => {
    const zip = await fixture(`loader-${_label}.mrpack`, baseIndex({ dependencies: deps }));
    expect((await inspectMrpack(zip)).loader).toEqual(expected);
  });

  it('仅含 minecraft 的官方原版依赖按 vanilla 处理，易与上层集成', async () => {
    const zip = await fixture('vanilla.mrpack', baseIndex({ dependencies: { minecraft: '1.21.4' } }));
    const info = await inspectMrpack(zip);
    expect(info.loader).toEqual({
      loader: 'vanilla',
      loaderId: null,
      loaderVersion: '',
      gameVersion: '1.21.4',
    });
    expect(info.warnings).toEqual([]);

    const { downloader } = mockDownloader(() => PAYLOAD);
    const target = targetFor('vanilla-target');
    await expect(importMrpack(zip, { targetDir: target, downloader }))
      .resolves.toMatchObject({ totalDownloadBytes: PAYLOAD.length });
    expect(fs.readFileSync(path.join(target, 'mods', 'mod.jar'))).toEqual(PAYLOAD);
  });

  it('拒绝 quilt、多加载器、缺少 minecraft、未知依赖与非法版本，不把未知加载器误认为 vanilla', async () => {
    const cases: Array<[string, Record<string, string>, RegExp, string]> = [
      ['quilt', { minecraft: '1.20.1', 'quilt-loader': '0.26.0' }, /Quilt|quilt-loader/, 'UNSUPPORTED_LOADER'],
      ['quilt-unknown', { minecraft: '1.20.1', 'quilt-loader': '0.26.0', 'future-loader': '1.0' }, /Quilt|quilt-loader/, 'UNSUPPORTED_LOADER'],
      ['multi', { minecraft: '1.20.1', forge: '47.2.0', 'fabric-loader': '0.16.9' }, /多个加载器/, 'UNSUPPORTED_LOADER'],
      ['no-mc', { 'fabric-loader': '0.16.9' }, /minecraft/, 'INVALID_MANIFEST'],
      ['bad-mc', { minecraft: '../1.20.1', 'fabric-loader': '0.16.9' }, /minecraft/, 'INVALID_MANIFEST'],
      ['bad-loader-version', { minecraft: '1.20.1', forge: '../../evil' }, /加载器版本无效/, 'INVALID_MANIFEST'],
      ['unknown-only', { minecraft: '1.20.1', 'future-loader': '1.0' }, /未识别的依赖/, 'UNSUPPORTED_LOADER'],
      ['unknown-with-loader', { minecraft: '1.20.1', 'fabric-loader': '0.16.9', 'future-loader': '1.0' }, /未识别的依赖/, 'UNSUPPORTED_LOADER'],
    ];
    for (const [name, deps, re, code] of cases) {
      const zip = await fixture(`dep-${name}.mrpack`, baseIndex({ dependencies: deps }));
      await expect(inspectMrpack(zip), name).rejects.toMatchObject({ code });
      await expect(inspectMrpack(zip), name).rejects.toThrow(re);
    }
    const unknownZip = await fixture('dep-unknown-install.mrpack', baseIndex({
      dependencies: { minecraft: '1.20.1', 'future-loader': '1.0' },
    }));
    const unknownTarget = targetFor('dep-unknown-target');
    await expect(importMrpack(unknownZip, {
      targetDir: unknownTarget,
      downloader: mockDownloader(() => PAYLOAD).downloader,
    })).rejects.toMatchObject({ code: 'UNSUPPORTED_LOADER' });
    expect(fs.existsSync(unknownTarget)).toBe(false);
  });

  it('严格校验清单字段、双哈希、fileSize、env、路径与候选 URL', async () => {
    const badIndexes: Array<[string, unknown]> = [
      ['formatVersion', baseIndex({ formatVersion: 2 })],
      ['game', baseIndex({ game: 'not-minecraft' })],
      ['versionId', baseIndex({ versionId: '' })],
      ['name', baseIndex({ name: 123 })],
      ['summary', baseIndex({ summary: 'x'.repeat(5000) })],
      ['sha1', baseIndex({ files: [{ ...fileEntry('mods/a.jar', PAYLOAD), hashes: { sha1: 'a'.repeat(39), sha512: sha512Of(PAYLOAD) } }] })],
      ['sha512', baseIndex({ files: [{ ...fileEntry('mods/a.jar', PAYLOAD), hashes: { sha1: sha1Of(PAYLOAD) } }] })],
      ['fileSize', baseIndex({ files: [{ ...fileEntry('mods/a.jar', PAYLOAD), fileSize: -1 }] })],
      ['floatSize', baseIndex({ files: [{ ...fileEntry('mods/a.jar', PAYLOAD), fileSize: 1.5 }] })],
      ['env', baseIndex({ files: [fileEntry('mods/a.jar', PAYLOAD, { client: 'maybe' })] })],
      ['envClientOnly', baseIndex({ files: [fileEntry('mods/a.jar', PAYLOAD, { client: 'required' })] })],
      ['envServerOnly', baseIndex({ files: [fileEntry('mods/a.jar', PAYLOAD, { server: 'optional' })] })],
      ['envBadServer', baseIndex({ files: [fileEntry('mods/a.jar', PAYLOAD, { client: 'required', server: 'maybe' })] })],
      ['envBadClient', baseIndex({ files: [fileEntry('mods/a.jar', PAYLOAD, { client: 'maybe', server: 'required' })] })],
      ['envNull', baseIndex({ files: [{ ...fileEntry('mods/a.jar', PAYLOAD), env: null }] })],
      ['emptyEnv', baseIndex({ files: [fileEntry('mods/a.jar', PAYLOAD, {})] })],
      ['path-slip', baseIndex({ files: [fileEntry('../evil.jar', PAYLOAD)] })],
      ['path-abs', baseIndex({ files: [fileEntry('/etc/evil.jar', PAYLOAD)] })],
      ['path-drive', baseIndex({ files: [fileEntry('C:/evil.jar', PAYLOAD)] })],
      ['path-device', baseIndex({ files: [fileEntry('CON.jar', PAYLOAD)] })],
      ['path-trailing-dot', baseIndex({ files: [fileEntry('mods/a.jar.', PAYLOAD)] })],
      ['dup-file', baseIndex({ files: [fileEntry('mods/a.jar', PAYLOAD), fileEntry('mods/A.JAR', PAYLOAD)] })],
      ['empty-downloads', baseIndex({ files: [{ ...fileEntry('mods/a.jar', PAYLOAD), downloads: [] }] })],
      ['bad-host', baseIndex({ files: [{ ...fileEntry('mods/a.jar', PAYLOAD), downloads: ['https://evil.invalid/a.jar'] }] })],
      ['bad-rfc3986', baseIndex({ files: [{ ...fileEntry('mods/a.jar', PAYLOAD), downloads: ['https://cdn.modrinth.com/a b.jar'] }] })],
    ];
    for (let i = 0; i < badIndexes.length; i++) {
      const [label, index] = badIndexes[i];
      const zip = await fixture(`bad-index-${i}.mrpack`, index);
      await expect(inspectMrpack(zip), label).rejects.toThrow(MrpackError);
    }
    const upper = await fixture('upper-hashes.mrpack', baseIndex({
      files: [{
        ...fileEntry('mods/a.jar', PAYLOAD),
        hashes: { sha1: sha1Of(PAYLOAD).toUpperCase(), sha512: sha512Of(PAYLOAD).toUpperCase() },
      }],
    }));
    const info = await inspectMrpack(upper);
    expect(info.requiredFiles[0].hashes.sha1).toBe(sha1Of(PAYLOAD));
    expect(info.requiredFiles[0].hashes.sha512).toBe(sha512Of(PAYLOAD));
  });

  it('env 兼容策略为 strict：存在时必须同时给出合法 client 与 server 两个值', async () => {
    const missingServer = await fixture('env-missing-server.mrpack', baseIndex({
      files: [fileEntry('mods/a.jar', PAYLOAD, { client: 'required' })],
    }));
    await expect(inspectMrpack(missingServer)).rejects.toMatchObject({ code: 'INVALID_MANIFEST' });
    await expect(inspectMrpack(missingServer)).rejects.toThrow(/server/);

    const missingClient = await fixture('env-missing-client.mrpack', baseIndex({
      files: [fileEntry('mods/a.jar', PAYLOAD, { server: 'required' })],
    }));
    await expect(inspectMrpack(missingClient)).rejects.toMatchObject({ code: 'INVALID_MANIFEST' });
    await expect(inspectMrpack(missingClient)).rejects.toThrow(/client/);

    const badServer = await fixture('env-invalid-server.mrpack', baseIndex({
      files: [fileEntry('mods/a.jar', PAYLOAD, { client: 'optional', server: 'unknown' })],
    }));
    await expect(inspectMrpack(badServer)).rejects.toMatchObject({ code: 'INVALID_MANIFEST' });

    const valid = await fixture('env-valid.mrpack', baseIndex({
      files: [fileEntry('mods/a.jar', PAYLOAD, { client: 'optional', server: 'unsupported' })],
    }));
    const info = await inspectMrpack(valid);
    expect(info.requiredFiles).toEqual([]);
    expect(info.optionalFiles[0].env).toEqual({ client: 'optional', server: 'unsupported' });
  });

  it('拒绝缺失、非 UTF-8、重复（含大小写变体）的 modrinth.index.json', async () => {
    const noIndex = path.join(TMP, 'really-no-index.mrpack');
    await makeZip(noIndex, [{ name: 'readme.txt', content: 'no index' }]);
    await expect(inspectMrpack(noIndex)).rejects.toThrow(/modrinth\.index\.json/);

    const dup = path.join(TMP, 'dup-index.mrpack');
    await makeZip(dup, [
      { name: 'modrinth.index.json', content: JSON.stringify(baseIndex()) },
      { name: 'modrinth.index.json', content: JSON.stringify(baseIndex()) },
    ]);
    await expect(inspectMrpack(dup)).rejects.toThrow(/重复/);

    const dupCase = path.join(TMP, 'dup-case-index.mrpack');
    await makeZip(dupCase, [
      { name: 'modrinth.index.json', content: JSON.stringify(baseIndex()) },
      { name: 'MODRINTH.INDEX.JSON', content: JSON.stringify(baseIndex()) },
    ]);
    await expect(inspectMrpack(dupCase)).rejects.toThrow(/重复/);

    const invalidUtf8 = path.join(TMP, 'non-utf8-index.mrpack');
    await makeZip(invalidUtf8, [{ name: 'modrinth.index.json', content: Buffer.from([0x7b, 0xff, 0xfe, 0x7d]) }]);
    await expect(inspectMrpack(invalidUtf8)).rejects.toThrow(/UTF-8/);
  });
});

describe('归档路径与压缩炸弹安全检查（含 server-overrides）', () => {
  async function patchedZip(name: string, safe: string, evil: string, index: unknown = baseIndex()): Promise<string> {
    const tmpZip = path.join(TMP, `${name}.base.zip`);
    const outZip = path.join(TMP, name);
    await makeZip(tmpZip, [
      { name: 'modrinth.index.json', content: JSON.stringify(index) },
      { name: safe, content: 'payload' },
    ]);
    fs.writeFileSync(outZip, patchZipName(fs.readFileSync(tmpZip), safe, evil));
    return outZip;
  }

  it.each([
    ['root', 'config/option.txt', '../xxxxxxxxxx.txt', canary('xxxxxxxxxx.txt')],
    ['overrides', 'overrides/config/option.txt', 'overrides/../../escaped.txt', canary('escaped.txt')],
    ['client-overrides', 'client-overrides/config/option.txt', 'client-overrides/../../escaped.txt', canary('escaped.txt')],
    ['server-overrides', 'server-overrides/config/option.txt', 'server-overrides/../../escaped.txt', canary('escaped.txt')],
    ['backslash', 'overrides/config/option.txt', 'overrides\\..\\..\\escaped.txt', canary('escaped.txt')],
    ['reserved-device', 'overrides/config/a.txt', 'overrides/CON.ab/a.txt', canary('target-device')],
    ['trailing-dot', 'overrides/config/ab.txt', 'overrides/config/a.txt ', canary('target-dot')],
  ])('拒绝归档任意位置的危险路径：%s', async (label, safe, evil, outside) => {
    const zip = await patchedZip(`slip-${label}.mrpack`, safe, evil);
    await expect(inspectMrpack(zip), label).rejects.toThrow(MrpackError);
    expect(fs.existsSync(outside)).toBe(false);
  });

  it('拒绝符号链接、FIFO 与 Windows reparse point', async () => {
    const symlink = await fixture('symlink.mrpack', baseIndex(), [
      { name: 'server-overrides/config/link', content: '/etc/passwd', mode: 0o120777 },
    ]);
    await expect(inspectMrpack(symlink)).rejects.toThrow(/符号链接|特殊文件/);

    const fifo = await fixture('fifo.mrpack', baseIndex(), [
      { name: 'client-overrides/config/fifo', content: '', mode: 0o010644 },
    ]);
    await expect(inspectMrpack(fifo)).rejects.toThrow(/符号链接|特殊文件/);

    const base = path.join(TMP, 'reparse.base.zip');
    await makeZip(base, [
      { name: 'modrinth.index.json', content: JSON.stringify(baseIndex()) },
      { name: 'overrides/config/link', content: 'x' },
    ]);
    const reparse = path.join(TMP, 'reparse.mrpack');
    fs.writeFileSync(reparse, patchReparse(fs.readFileSync(base), 'overrides/config/link'));
    await expect(inspectMrpack(reparse)).rejects.toThrow(/符号链接|重解析点|特殊文件/);
  });

  it('拒绝同层重复、Windows 大小写冲突与文件目录冲突', async () => {
    const dup = await fixture('layer-dup.mrpack', baseIndex(), [
      { name: 'overrides/config/a.txt', content: '1' },
      { name: 'overrides/config/a.txt', content: '2' },
    ]);
    await expect(inspectMrpack(dup)).rejects.toThrow(/重复条目/);

    const caseDup = await fixture('layer-case.mrpack', baseIndex(), [
      { name: 'client-overrides/Config/A.txt', content: '1' },
      { name: 'client-overrides/config/a.txt', content: '2' },
    ]);
    await expect(inspectMrpack(caseDup)).rejects.toThrow(/大小写冲突|重复条目/);

    const crossCase = await fixture('cross-case.mrpack', baseIndex(), [
      { name: 'overrides/config/A.txt', content: '1' },
      { name: 'client-overrides/config/a.txt', content: '2' },
    ]);
    await expect(inspectMrpack(crossCase)).rejects.toThrow(/大小写冲突/);

    const fileDir = await fixture('file-dir.mrpack', baseIndex(), [
      { name: 'overrides/config', content: 'a-file' },
      { name: 'client-overrides/config/nested.txt', content: 'nested' },
    ]);
    await expect(inspectMrpack(fileDir)).rejects.toThrow(/文件与目录冲突/);

    const manifestConflict = await fixture('manifest-dir.mrpack', baseIndex({
      files: [fileEntry('config', PAYLOAD)],
    }), [{ name: 'overrides/config/nested.txt', content: 'nested' }]);
    await expect(inspectMrpack(manifestConflict)).rejects.toThrow(/文件与目录冲突/);
  });

  it('拒绝压缩炸弹与超大声明条目', async () => {
    const bomb = await fixture('bomb.mrpack', baseIndex(), [
      { name: 'client-overrides/mods/filler.jar', content: Buffer.alloc(3 * 1024 * 1024, 'A') },
    ]);
    await expect(inspectMrpack(bomb)).rejects.toThrow(/压缩炸弹/);

    const base = path.join(TMP, 'huge-declared.base.zip');
    await makeZip(base, [
      { name: 'modrinth.index.json', content: JSON.stringify(baseIndex()) },
      { name: 'overrides/mods/small.jar', content: 'tiny' },
    ]);
    const huge = path.join(TMP, 'huge-declared.mrpack');
    const raw = fs.readFileSync(base);
    const local = raw.indexOf(Buffer.from('overrides/mods/small.jar'));
    expect(local).toBeGreaterThan(0);
    raw.writeUInt32LE(300 * 1024 * 1024, local + 22); // local header uncompressed size
    const cdh = raw.indexOf(Buffer.from([0x50, 0x4b, 0x01, 0x02]));
    expect(cdh).toBeGreaterThan(0);
    raw.writeUInt32LE(300 * 1024 * 1024, cdh + 24); // central directory uncompressed size
    fs.writeFileSync(huge, raw);
    await expect(inspectMrpack(huge)).rejects.toThrow(/单文件大小上限/);
  });
});

describe('importMrpack 安装、覆盖层与回滚', () => {
  it('默认仅下载必需文件，按顺序应用 common 与 client-overrides，忽略 server-overrides', async () => {
    const index = baseIndex({
      files: [
        fileEntry('mods/required.jar', PAYLOAD),
        fileEntry('mods/optional.jar', OTHER_PAYLOAD, { client: 'optional', server: 'optional' }),
        fileEntry('mods/server-only.jar', PAYLOAD, { client: 'unsupported', server: 'required' }),
      ],
    });
    const zip = await fixture('install-good.mrpack', index, [
      { name: 'overrides/config/common.cfg', content: 'common' },
      { name: 'overrides/config/same.cfg', content: 'from-common' },
      { name: 'client-overrides/config/same.cfg', content: 'from-client' },
      { name: 'server-overrides/config/same.cfg', content: 'from-server' },
      { name: 'server-overrides/config/server.cfg', content: 'server-only' },
    ]);
    const { downloader, calls } = mockDownloader(() => PAYLOAD);
    const target = targetFor('install-good-target');
    const result = await importMrpack(zip, { targetDir: target, downloader });

    expect(calls).toHaveLength(1);
    expect(calls[0]).toMatchObject({
      url: GOOD_URL,
      expectedSha1: sha1Of(PAYLOAD),
      expectedSha512: sha512Of(PAYLOAD),
      expectedSize: PAYLOAD.length,
      allowedHosts: ['cdn.modrinth.com'],
    });
    expect(calls[0].dest.startsWith(path.dirname(target))).toBe(true);
    expect(calls[0].dest).not.toContain(target);
    expect(fs.readFileSync(path.join(target, 'mods', 'required.jar'))).toEqual(PAYLOAD);
    expect(fs.existsSync(path.join(target, 'mods', 'optional.jar'))).toBe(false);
    expect(fs.existsSync(path.join(target, 'mods', 'server-only.jar'))).toBe(false);
    expect(fs.readFileSync(path.join(target, 'config', 'common.cfg'), 'utf8')).toBe('common');
    expect(fs.readFileSync(path.join(target, 'config', 'same.cfg'), 'utf8')).toBe('from-client');
    expect(fs.existsSync(path.join(target, 'config', 'server.cfg'))).toBe(false);
    expect(result.appliedOverrides).toBe(2);
    expect(result.optionalInstalled).toEqual([]);
    expect(result.totalDownloadBytes).toBe(PAYLOAD.length);
    expect(fs.readdirSync(path.dirname(target)).filter((f) => f.startsWith('.mrpack-stage-'))).toHaveLength(0);
  });

  it('按显式选择安装可选文件并拒绝未知或 unsupported 选择', async () => {
    const opt1Url = 'https://raw.githubusercontent.com/example/repo/main/opt1.jar';
    const index = baseIndex({
      files: [
        fileEntry('mods/a.jar', PAYLOAD),
        { ...fileEntry('mods/opt1.jar', OTHER_PAYLOAD, { client: 'optional', server: 'optional' }), downloads: [opt1Url] },
        fileEntry('mods/opt2.jar', PAYLOAD, { client: 'optional', server: 'optional' }),
        fileEntry('mods/unsupported.jar', PAYLOAD, { client: 'unsupported', server: 'required' }),
      ],
    });
    const zip = await fixture('install-optional.mrpack', index);
    const { downloader, calls } = mockDownloader((req) => req.url === opt1Url ? OTHER_PAYLOAD : PAYLOAD);
    const target = targetFor('install-optional-target');
    const result = await importMrpack(zip, {
      targetDir: target,
      selectedOptionalPaths: ['mods/opt1.jar'],
      downloader,
    });
    expect(result.optionalInstalled).toEqual(['mods/opt1.jar']);
    expect(calls.map((c) => c.url)).toEqual([GOOD_URL, opt1Url]);
    expect(fs.readFileSync(path.join(target, 'mods', 'opt1.jar'))).toEqual(OTHER_PAYLOAD);
    expect(fs.existsSync(path.join(target, 'mods', 'opt2.jar'))).toBe(false);
    expect(fs.existsSync(path.join(target, 'mods', 'unsupported.jar'))).toBe(false);

    await expect(importMrpack(zip, {
      targetDir: targetFor('install-bad-option'),
      selectedOptionalPaths: ['mods/not-listed.jar'],
      downloader,
    })).rejects.toThrow(/未知的可选文件路径/);
    await expect(importMrpack(zip, {
      targetDir: targetFor('install-unsupported-option'),
      selectedOptionalPaths: ['mods/unsupported.jar'],
      downloader,
    })).rejects.toThrow(/未知的可选文件路径/);
  });

  it('双哈希与大小校验失败时切换候选地址，所有候选失败时脱敏报错并回滚', async () => {
    const index = baseIndex({
      files: [{
        ...fileEntry('mods/a.jar', PAYLOAD),
        downloads: [GOOD_URL, GITHUB_URL],
      }],
    });
    const zip = await fixture('install-failover.mrpack', index);
    const { downloader, calls } = mockDownloader((req) => req.url === GOOD_URL ? OTHER_PAYLOAD : PAYLOAD);
    const target = targetFor('install-failover-target');
    await expect(importMrpack(zip, {
      targetDir: target,
      downloader,
      // first candidate has wrong sha1 and sha512, second succeeds
    })).resolves.toMatchObject({ totalDownloadBytes: PAYLOAD.length });
    expect(calls.map((c) => c.url)).toEqual([GOOD_URL, GITHUB_URL]);
    expect(calls[0].allowedHosts).toEqual(['cdn.modrinth.com']);
    expect(calls[1].allowedHosts).toEqual([...MRPACK_REDIRECT_HOSTS]);
    expect(fs.readFileSync(path.join(target, 'mods', 'a.jar'))).toEqual(PAYLOAD);

    // SHA-512 mismatch while SHA-1 and size are valid.
    const bad512 = baseIndex({
      files: [{ ...fileEntry('mods/a.jar', PAYLOAD), hashes: { sha1: sha1Of(PAYLOAD), sha512: 'f'.repeat(128) } }],
    });
    const badZip = await fixture('install-bad512.mrpack', bad512);
    const secretUrl = 'https://cdn.modrinth.com/data/ABC/mod.jar?apiKey=SUPER_SECRET_VALUE';
    const secretIndex = baseIndex({
      files: [{ ...fileEntry('mods/a.jar', PAYLOAD), downloads: [secretUrl] }],
    });
    const secretZip = await fixture('install-secret.mrpack', secretIndex);
    const secretTarget = targetFor('install-secret-target');
    await expect(importMrpack(badZip, {
      targetDir: targetFor('install-bad512-target'),
      downloader: mockDownloader(() => PAYLOAD).downloader,
    })).rejects.toThrow(/SHA-1 或 SHA-512 校验失败/);

    let caught: unknown;
    try {
      await importMrpack(secretZip, {
        targetDir: secretTarget,
        downloader: mockDownloader(() => OTHER_PAYLOAD).downloader,
      });
    } catch (e) { caught = e; }
    expect(isMrpackError(caught)).toBe(true);
    expect((caught as MrpackError).message).not.toContain('SUPER_SECRET_VALUE');
    expect(fs.existsSync(secretTarget)).toBe(false);
    expect(fs.readdirSync(path.dirname(secretTarget)).some((f) => f.startsWith('.mrpack-stage-'))).toBe(false);
  });

  it('生产 downloader 使用 downloadFile 并接受官方 GitHub 重定向，拒绝未认可主机', async () => {
    const index = baseIndex({
      files: [{
        ...fileEntry('mods/a.jar', PAYLOAD),
        downloads: [GITHUB_URL],
      }],
    });
    const zip = await fixture('install-http.mrpack', index);
    const requests: AxiosRequestConfig[] = [];
    const spy = vi.spyOn(axios, 'request').mockImplementation(async (cfg) => {
      requests.push(cfg);
      const url = String(cfg.url);
      if (url.startsWith('https://github.com/')) {
        return {
          status: 302,
          statusText: 'Found',
          headers: { location: 'https://release-assets.githubusercontent.com/release/mod.jar' },
          data: Readable.from([]),
          config: cfg,
        };
      }
      if (url.startsWith('https://release-assets.githubusercontent.com/')) {
        return {
          status: 200,
          statusText: 'OK',
          headers: { 'content-length': String(PAYLOAD.length) },
          data: Readable.from([PAYLOAD]),
          config: cfg,
        };
      }
      return { status: 404, statusText: 'Not Found', headers: {}, data: Readable.from([]), config: cfg };
    });
    const target = targetFor('install-http-target');
    await expect(importMrpack(zip, { targetDir: target, downloader: createHttpMrpackDownloader() }))
      .resolves.toMatchObject({ totalDownloadBytes: PAYLOAD.length });
    expect(requests.map((r) => r.url)).toEqual([
      GITHUB_URL,
      'https://release-assets.githubusercontent.com/release/mod.jar',
    ]);
    expect(requests.every((r) => r.maxRedirects === 0 && r.decompress === false)).toBe(true);
    expect(fs.readFileSync(path.join(target, 'mods', 'a.jar'))).toEqual(PAYLOAD);

    // Unrecognized redirect host must be rejected explicitly and never requested.
    const cdnZip = await fixture('install-http-evil.mrpack', baseIndex());
    requests.length = 0;
    spy.mockImplementation(async (cfg) => {
      requests.push(cfg);
      if (String(cfg.url).startsWith('https://cdn.modrinth.com/')) {
        return {
          status: 302,
          statusText: 'Found',
          headers: { location: 'https://evil.invalid/mod.jar' },
          data: Readable.from([]),
          config: cfg,
        };
      }
      return { status: 404, statusText: 'Not Found', headers: {}, data: Readable.from([]), config: cfg };
    });
    await expect(importMrpack(cdnZip, {
      targetDir: targetFor('install-evil-redirect'),
      downloader: createHttpMrpackDownloader(),
    })).rejects.toThrow(/不允许的主机/);
    expect(requests.every((r) => !String(r.url).includes('evil.invalid'))).toBe(true);
  });

  it('拒绝非空目标、符号链接目标与非空目标下的数据覆盖', async () => {
    const zip = await fixture('target-nonempty.mrpack', baseIndex(), [
      { name: 'overrides/config/common.cfg', content: 'new' },
    ]);
    const { downloader } = mockDownloader(() => PAYLOAD);
    const target = targetFor('target-nonempty-dir');
    fs.mkdirSync(target, { recursive: true });
    fs.writeFileSync(path.join(target, 'user-data.txt'), 'keep-me');
    await expect(importMrpack(zip, { targetDir: target, downloader })).rejects.toThrow(/非空/);
    expect(fs.readFileSync(path.join(target, 'user-data.txt'), 'utf8')).toBe('keep-me');
    expect(fs.existsSync(path.join(target, 'config'))).toBe(false);

    const linkTarget = targetFor('target-symlink');
    const outside = targetFor('target-symlink-outside');
    fs.mkdirSync(outside);
    fs.symlinkSync(outside, linkTarget, 'dir');
    await expect(importMrpack(zip, { targetDir: linkTarget, downloader })).rejects.toThrow(/符号链接/);
    expect(fs.readdirSync(outside)).toHaveLength(0);
  });

  it('中途失败或取消时完整回滚，不留下目标或 staging 残留', async () => {
    const index = baseIndex({
      files: [
        fileEntry('mods/a.jar', PAYLOAD),
        { ...fileEntry('mods/b.jar', OTHER_PAYLOAD), downloads: [GOOD_URL, GITHUB_URL] },
      ],
    });
    const zip = await fixture('rollback-download.mrpack', index, [
      { name: 'overrides/config/good.cfg', content: 'good' },
    ]);
    const target = targetFor('rollback-download-target');
    const { downloader, calls } = mockDownloader((req) => {
      if (calls.length === 2 && req.url === GOOD_URL) throw new Error(`boom ${GOOD_URL}?apiKey=SECRET_KEY_VALUE`);
      return PAYLOAD;
    });
    await expect(importMrpack(zip, { targetDir: target, downloader })).rejects.toThrow(/下载失败/);
    expect(fs.existsSync(target)).toBe(false);
    expect(fs.readdirSync(TMP).filter((f) => f.startsWith('.mrpack-stage-'))).toHaveLength(0);

    const badZip = await fixture('rollback-zip.mrpack', baseIndex(), [
      { name: 'overrides/config/good.cfg', content: 'good' },
      { name: 'client-overrides/config/link', content: '/etc/passwd', mode: 0o120777 },
    ]);
    const target2 = targetFor('rollback-zip-target');
    await expect(importMrpack(badZip, {
      targetDir: target2,
      downloader: mockDownloader(() => PAYLOAD).downloader,
    })).rejects.toThrow(/符号链接|特殊文件/);
    expect(fs.existsSync(target2)).toBe(false);

    const controller = new AbortController();
    controller.abort();
    const target3 = targetFor('rollback-cancel-target');
    await expect(importMrpack(zip, {
      targetDir: target3,
      signal: controller.signal,
      downloader: mockDownloader(() => PAYLOAD).downloader,
    })).rejects.toThrow(/已取消/);
    expect(fs.existsSync(target3)).toBe(false);
    expect(fs.readdirSync(TMP).filter((f) => f.startsWith('.mrpack-stage-'))).toHaveLength(0);
  });

  it('支持自定义 stagingRoot 并在下载途中取消时完整回滚', async () => {
    const zip = await fixture('staging-cancel.mrpack', baseIndex(), [
      { name: 'overrides/config/a.cfg', content: 'a' },
    ]);
    const stagingRoot = targetFor('custom-stage-root');
    fs.mkdirSync(stagingRoot, { recursive: true });
    const target = targetFor('staging-cancel-target');
    const { downloader } = mockDownloader(() => PAYLOAD);
    await expect(importMrpack(zip, {
      targetDir: target,
      stagingRoot,
      downloader,
    })).resolves.toMatchObject({ appliedOverrides: 1 });
    expect(fs.existsSync(path.join(target, 'config', 'a.cfg'))).toBe(true);
    expect(fs.readdirSync(stagingRoot)).toHaveLength(0);

    const controller = new AbortController();
    const target2 = targetFor('staging-cancel-target-2');
    await expect(importMrpack(zip, {
      targetDir: target2,
      signal: controller.signal,
      downloader: async () => { controller.abort(); throw new Error('已取消'); },
    })).rejects.toMatchObject({ code: 'CANCELLED' });
    expect(fs.existsSync(target2)).toBe(false);
    expect(fs.readdirSync(stagingRoot)).toHaveLength(0);
  });

  it('server-overrides 含危险条目时即使客户端不解压也拒绝', async () => {
    const zip = await fixture('server-danger.mrpack', baseIndex(), [
      { name: 'server-overrides/config/link', content: '/etc/passwd', mode: 0o120777 },
    ]);
    await expect(importMrpack(zip, {
      targetDir: targetFor('server-danger-target'),
      downloader: mockDownloader(() => PAYLOAD).downloader,
    })).rejects.toThrow(/符号链接|特殊文件/);
    expect(fs.existsSync(targetFor('server-danger-target'))).toBe(false);
  });

  it('已存在的空 target 允许正常安装', async () => {
    const zip = await fixture('empty-target.mrpack', baseIndex(), [
      { name: 'overrides/config/a.cfg', content: 'a' },
    ]);
    const target = targetFor('empty-target-dir');
    fs.mkdirSync(target);
    await expect(importMrpack(zip, {
      targetDir: target,
      downloader: mockDownloader(() => PAYLOAD).downloader,
    })).resolves.toMatchObject({ appliedOverrides: 1 });
    expect(fs.readFileSync(path.join(target, 'mods', 'mod.jar'))).toEqual(PAYLOAD);
    expect(fs.readFileSync(path.join(target, 'config', 'a.cfg'), 'utf8')).toBe('a');
  });

  it.skipIf(!OTHER_FS_ROOT)('stagingRoot 位于另一文件系统时提交前清楚报错，已存在的空 target 不被删除', async () => {
    const otherFs = OTHER_FS_ROOT!;
    const zip = await fixture('cross-dev.mrpack', baseIndex(), [
      { name: 'overrides/config/a.cfg', content: 'a' },
    ]);
    const stagingRoot = fs.mkdtempSync(path.join(otherFs, 'mrpack-cross-dev-'));
    const target = targetFor('cross-dev-empty-target');
    fs.mkdirSync(target);
    try {
      expect(fs.statSync(stagingRoot).dev).not.toBe(fs.statSync(path.dirname(target)).dev);
      await expect(importMrpack(zip, {
        targetDir: target,
        stagingRoot,
        downloader: mockDownloader(() => PAYLOAD).downloader,
      })).rejects.toThrow(/不同文件系统/);
      expect(fs.existsSync(target)).toBe(true);
      expect(fs.statSync(target).isDirectory()).toBe(true);
      expect(fs.readdirSync(target)).toEqual([]);
      expect(fs.readdirSync(stagingRoot)).toEqual([]);
    } finally {
      fs.rmSync(stagingRoot, { recursive: true, force: true });
    }
  });

  it('renameSync 失败时恢复先前移除的空 target，且完整清理 staging', async () => {
    // No overrides, so the first renameSync call is the commit itself.
    const zip = await fixture('commit-rename-fail.mrpack', baseIndex());
    const target = targetFor('commit-rename-fail-target');
    fs.mkdirSync(target);
    const rmdirSpy = vi.spyOn(fs, 'rmdirSync');
    vi.spyOn(fs, 'renameSync').mockImplementationOnce(() => {
      throw Object.assign(new Error('EXDEV: cross-device link'), { code: 'EXDEV' });
    });
    await expect(importMrpack(zip, {
      targetDir: target,
      downloader: mockDownloader(() => PAYLOAD).downloader,
    })).rejects.toThrow(/提交目录失败/);
    expect(rmdirSpy).toHaveBeenCalledTimes(1);
    expect(fs.existsSync(target)).toBe(true);
    expect(fs.statSync(target).isDirectory()).toBe(true);
    expect(fs.readdirSync(target)).toEqual([]);
    expect(fs.readdirSync(TMP).filter((f) => f.startsWith('.mrpack-stage-'))).toHaveLength(0);
  });

  it('回滚恢复空 target 时绝不覆盖并发创建的用户文件', async () => {
    const zip = await fixture('commit-concurrent.mrpack', baseIndex());
    const target = targetFor('commit-concurrent-target');
    fs.mkdirSync(target);
    vi.spyOn(fs, 'renameSync').mockImplementationOnce(() => {
      fs.writeFileSync(target, 'concurrent-user-data', { flag: 'wx' });
      throw Object.assign(new Error('EXDEV: cross-device link'), { code: 'EXDEV' });
    });
    await expect(importMrpack(zip, {
      targetDir: target,
      downloader: mockDownloader(() => PAYLOAD).downloader,
    })).rejects.toThrow(/提交目录失败/);
    expect(fs.readFileSync(target, 'utf8')).toBe('concurrent-user-data');
    expect(fs.readdirSync(TMP).filter((f) => f.startsWith('.mrpack-stage-'))).toHaveLength(0);
  });

  it('提交阶段取消时同样完整回滚并保留已存在的空 target', async () => {
    const zip = await fixture('commit-cancel.mrpack', baseIndex());
    const target = targetFor('commit-cancel-target');
    fs.mkdirSync(target);
    const controller = new AbortController();
    vi.spyOn(fs, 'renameSync').mockImplementationOnce(() => {
      controller.abort();
      throw new MrpackError('已取消', 'CANCELLED');
    });
    await expect(importMrpack(zip, {
      targetDir: target,
      signal: controller.signal,
      downloader: mockDownloader(() => PAYLOAD).downloader,
    })).rejects.toMatchObject({ code: 'CANCELLED' });
    expect(fs.existsSync(target)).toBe(true);
    expect(fs.readdirSync(target)).toEqual([]);
    expect(fs.readdirSync(TMP).filter((f) => f.startsWith('.mrpack-stage-'))).toHaveLength(0);
  });
});
