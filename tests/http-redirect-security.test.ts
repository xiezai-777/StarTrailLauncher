import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';
import http from 'node:http';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { Readable } from 'node:stream';
import axios from 'axios';
import {
  describeHttpError, downloadFile, getJson, postJson, redactSecrets,
  resolveSafeRedirect, sanitizeUrlForLog,
} from '../src/main/http';

const TMP = path.join(process.cwd(), 'tests', '.tmp', 'http-redirect-security');
fs.rmSync(TMP, { recursive: true, force: true });
fs.mkdirSync(TMP, { recursive: true });

const PAYLOAD = Buffer.from('mock-cdn-payload-not-a-real-file-9876543210');
const PAYLOAD_SHA1 = crypto.createHash('sha1').update(PAYLOAD).digest('hex');
const FAKE_KEY = 'MOCK_X_API_KEY_VALUE_0123456789';

type SeenRequest = { method: string; url: string; headers: http.IncomingHttpHeaders };
const originSeen: SeenRequest[] = [];
const targetSeen: SeenRequest[] = [];

let originServer: http.Server;
let targetServer: http.Server;
let originUrl = '';
let targetUrl = '';

function record(req: http.IncomingMessage, sink: SeenRequest[]): void {
  sink.push({ method: req.method ?? '', url: req.url ?? '', headers: req.headers });
}

function servePayload(req: http.IncomingMessage, res: http.ServerResponse): void {
  res.writeHead(200, { 'Content-Length': String(PAYLOAD.length) });
  res.end(PAYLOAD);
}

beforeAll(async () => {
  originServer = http.createServer((req, res) => {
    record(req, originSeen);
    const u = new URL(req.url ?? '/', 'http://127.0.0.1');
    if (u.pathname === '/json-redirect') {
      res.writeHead(302, { Location: `${targetUrl}/json` });
      res.end();
      return;
    }
    if (u.pathname === '/same-origin-redirect') {
      res.writeHead(302, { Location: '/json' });
      res.end();
      return;
    }
    if (u.pathname === '/json') {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ ok: true }));
      return;
    }
    if (u.pathname === '/download-redirect') {
      res.writeHead(302, { Location: `${targetUrl}/file` });
      res.end();
      return;
    }
    if (u.pathname === '/blocked-host-redirect') {
      res.writeHead(302, { Location: `${targetUrl}/file` });
      res.end();
      return;
    }
    if (u.pathname === '/post-redirect') {
      res.writeHead(307, { Location: `${targetUrl}/echo` });
      res.end();
      return;
    }
    if (u.pathname === '/loop') {
      res.writeHead(302, { Location: '/loop' });
      res.end();
      return;
    }
    if (u.pathname === '/file') return servePayload(req, res);
    if (u.pathname === '/secret-404') {
      res.writeHead(404);
      res.end('nope');
      return;
    }
    if (u.pathname === '/forbidden') {
      res.writeHead(403);
      res.end('forbidden');
      return;
    }
    if (u.pathname === '/truncated') {
      res.writeHead(200, { 'Content-Length': String(PAYLOAD.length + 10) });
      res.write(PAYLOAD);
      res.socket?.destroy();
      return;
    }
    if (u.pathname === '/bad-length') {
      res.writeHead(200, { 'Content-Length': '5' });
      res.end(PAYLOAD.subarray(0, 5));
      return;
    }
    if (u.pathname === '/slow') {
      res.writeHead(200, { 'Content-Length': String(PAYLOAD.length) });
      res.write(PAYLOAD.subarray(0, 8));
      // intentionally never end; cancelled by the test
      return;
    }
    res.writeHead(404);
    res.end();
  });

  targetServer = http.createServer((req, res) => {
    record(req, targetSeen);
    if (req.url === '/file') return servePayload(req, res);
    if (req.url === '/json') {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ forwarded: true }));
      return;
    }
    if (req.url === '/echo') {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ method: req.method }));
      return;
    }
    res.writeHead(404);
    res.end();
  });

  await new Promise<void>((r) => originServer.listen(0, '127.0.0.1', r));
  await new Promise<void>((r) => targetServer.listen(0, '127.0.0.1', r));
  const a = originServer.address();
  const b = targetServer.address();
  if (!a || !b || typeof a === 'string' || typeof b === 'string') throw new Error('测试服务器启动失败');
  originUrl = `http://127.0.0.1:${a.port}`;
  targetUrl = `http://127.0.0.1:${b.port}`;
});

afterAll(async () => {
  await Promise.all([
    new Promise<void>((r) => originServer.close(() => r())),
    new Promise<void>((r) => targetServer.close(() => r())),
  ]);
});

describe('重定向与自定义认证头隔离', () => {
  it('GET 跨域重定向不会泄漏 x-api-key / authorization / cookie', async () => {
    targetSeen.length = 0;
    const data = await getJson<{ forwarded: boolean }>(`${originUrl}/json-redirect`, {
      headers: { 'x-api-key': FAKE_KEY, authorization: 'Bearer MOCK_TOKEN', cookie: 'session=MOCK' },
      context: '测试跨域重定向',
    });
    expect(data.forwarded).toBe(true);
    expect(targetSeen).toHaveLength(1);
    expect(targetSeen[0].headers['x-api-key']).toBeUndefined();
    expect(targetSeen[0].headers.authorization).toBeUndefined();
    expect(targetSeen[0].headers.cookie).toBeUndefined();
    expect(originSeen.at(-1)?.headers['x-api-key']).toBe(FAKE_KEY);
  });

  it('同源重定向保留自定义头，跨域 POST 307 不泄漏密钥', async () => {
    originSeen.length = 0;
    await getJson(`${originUrl}/same-origin-redirect`, { headers: { 'x-api-key': FAKE_KEY } });
    expect(originSeen.filter((r) => r.url === '/json')).toHaveLength(1);
    expect(originSeen.find((r) => r.url === '/json')?.headers['x-api-key']).toBe(FAKE_KEY);

    targetSeen.length = 0;
    await postJson(`${originUrl}/post-redirect`, { hello: 'mock' }, {
      headers: { 'x-api-key': FAKE_KEY },
    });
    expect(targetSeen).toHaveLength(1);
    expect(targetSeen[0].method).toBe('POST');
    expect(targetSeen[0].headers['x-api-key']).toBeUndefined();
  });

  it('拒绝 HTTPS 降级重定向与不支持的协议', () => {
    expect(() => resolveSafeRedirect(
      new URL('https://api.curseforge.com/v1/mods/files/1/download-url'),
      'http://cdn.invalid/file.jar',
      '测试',
    )).toThrow(/降级/);
    expect(() => resolveSafeRedirect(
      new URL('https://api.curseforge.com/v1/mods/files/1/download-url'),
      'file:///etc/passwd',
      '测试',
    )).toThrow(/不支持的协议/);
    const sameOrigin = resolveSafeRedirect(
      new URL('https://api.curseforge.com/v1/a'),
      '/v1/b',
      '测试',
    );
    expect(sameOrigin.keepCustomHeaders).toBe(true);
    const crossOrigin = resolveSafeRedirect(
      new URL('https://api.curseforge.com/v1/a'),
      'https://cdn.curseforge.net/b',
      '测试',
    );
    expect(crossOrigin.keepCustomHeaders).toBe(false);
  });

  it('downloadFile 跨域重定向剥离认证头，并支持主机白名单', async () => {
    targetSeen.length = 0;
    const dest = path.join(TMP, 'redirect.bin');
    const result = await downloadFile({
      url: `${originUrl}/download-redirect`,
      dest,
      expectedSha1: PAYLOAD_SHA1,
      expectedSize: PAYLOAD.length,
      headers: { 'x-api-key': FAKE_KEY },
      retries: 0,
    });
    expect(result.bytes).toBe(PAYLOAD.length);
    expect(result.sha1).toBe(PAYLOAD_SHA1);
    expect(targetSeen).toHaveLength(1);
    expect(targetSeen[0].headers['x-api-key']).toBeUndefined();

    const blocked = path.join(TMP, 'blocked.bin');
    await expect(downloadFile({
      url: `${originUrl}/blocked-host-redirect`,
      dest: blocked,
      allowedHosts: ['127.0.0.1'],
      retries: 0,
    })).resolves.toMatchObject({ bytes: PAYLOAD.length });

    await expect(downloadFile({
      url: `${originUrl}/blocked-host-redirect`,
      dest: path.join(TMP, 'blocked-other.bin'),
      allowedHosts: ['example.invalid'],
      retries: 0,
    })).rejects.toThrow(/不允许的主机/);
  });

  it('拒绝明文远程地址、内嵌凭据与内嵌凭据重定向', async () => {
    await expect(getJson('http://example.invalid/data')).rejects.toThrow(/HTTPS/);
    await expect(getJson('https://user:pass@example.invalid/data')).rejects.toThrow(/内嵌凭据/);
    expect(() => resolveSafeRedirect(
      new URL('https://cdn.example.com/a'),
      'https://user:pass@cdn.example.com/b',
      '测试',
    )).toThrow(/内嵌凭据/);
  });

  it('错误与日志脱敏，不泄漏查询密钥或认证密钥', async () => {
    const url = `${originUrl}/secret-404?apiKey=${FAKE_KEY}&token=MOCK_TOKEN_VALUE`;
    await expect(getJson(url, { context: '测试密钥脱敏' })).rejects.toThrow(/HTTP 404/);
    try {
      await getJson(url, { context: '测试密钥脱敏' });
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      expect(msg).not.toContain(FAKE_KEY);
      expect(msg).not.toContain('MOCK_TOKEN_VALUE');
    }
    expect(sanitizeUrlForLog(url)).toBe(`${originUrl}/secret-404`);
    expect(redactSecrets(`failed with x-api-key=${FAKE_KEY}`, [FAKE_KEY])).not.toContain(FAKE_KEY);
    expect(describeHttpError(new Error(`boom apiKey=${FAKE_KEY}`)).message).not.toContain(FAKE_KEY);
  });

  it('重定向次数过多时报错', async () => {
    await expect(getJson(`${originUrl}/loop`)).rejects.toThrow(/重定向次数过多/);
  });
});

describe('下载流校验、取消与原子写', () => {
  it('超出大小上限、长度不符与截断下载均拒绝并清理临时文件', async () => {
    const dest = path.join(TMP, 'limited.bin');
    await expect(downloadFile({
      url: `${originUrl}/file`, dest, maxBytes: 8, retries: 0,
    })).rejects.toThrow(/超出上限/);
    expect(fs.readdirSync(TMP).some((f) => f.startsWith('limited.bin') && f.endsWith('.part'))).toBe(false);

    await expect(downloadFile({
      url: `${originUrl}/bad-length`,
      dest: path.join(TMP, 'bad-length.bin'),
      expectedSize: PAYLOAD.length,
      retries: 0,
    })).rejects.toThrow(/大小不符/);

    await expect(downloadFile({
      url: `${originUrl}/truncated`, dest: path.join(TMP, 'truncated.bin'), retries: 0,
    })).rejects.toThrow(/不完整/);
  });

  it('403 不重试，避免重复请求受限地址', async () => {
    originSeen.length = 0;
    await expect(downloadFile({
      url: `${originUrl}/forbidden`, dest: path.join(TMP, 'forbidden.bin'), retries: 3,
    })).rejects.toThrow(/HTTP 403/);
    expect(originSeen.filter((r) => r.url === '/forbidden')).toHaveLength(1);
  });

  it('下载途中取消会中止流并清理 .part', async () => {
    const controller = new AbortController();
    const dest = path.join(TMP, 'aborted.bin');
    const pending = downloadFile({
      url: `${originUrl}/slow`,
      dest,
      signal: controller.signal,
      retries: 0,
      timeout: 5_000,
    });
    await new Promise((r) => setTimeout(r, 60));
    controller.abort();
    await expect(pending).rejects.toThrow(/已取消/);
    expect(fs.existsSync(dest)).toBe(false);
    expect(fs.readdirSync(TMP).some((f) => f.startsWith('aborted.bin') && f.endsWith('.part'))).toBe(false);
  });

  it('并发下载同一目标不互相破坏临时文件', async () => {
    const dest = path.join(TMP, 'concurrent.bin');
    const results = await Promise.all([0, 1, 2].map(() => downloadFile({
      url: `${originUrl}/file`, dest, expectedSha1: PAYLOAD_SHA1, expectedSize: PAYLOAD.length, retries: 0,
    })));
    expect(results.every((r) => r.sha1 === PAYLOAD_SHA1)).toBe(true);
    expect(fs.readFileSync(dest)).toEqual(PAYLOAD);
    expect(fs.readdirSync(TMP).some((f) => f.startsWith('concurrent.bin') && f.endsWith('.part'))).toBe(false);
  });

  it('目标为符号链接时不跟随写入外部文件', async () => {
    const outside = path.join(TMP, 'outside-secret.txt');
    fs.writeFileSync(outside, 'do-not-touch');
    const dest = path.join(TMP, 'symlink-dest.bin');
    fs.symlinkSync(outside, dest);
    await expect(downloadFile({
      url: `${originUrl}/file`, dest, retries: 0,
    })).resolves.toMatchObject({ bytes: PAYLOAD.length });
    expect(fs.lstatSync(dest).isSymbolicLink()).toBe(false);
    expect(fs.readFileSync(outside, 'utf8')).toBe('do-not-touch');
  });

  it('进度回调抛错不影响下载完整性', async () => {
    const dest = path.join(TMP, 'bad-progress.bin');
    const res = await downloadFile({
      url: `${originUrl}/file`,
      dest,
      expectedSha1: PAYLOAD_SHA1,
      expectedSize: PAYLOAD.length,
      retries: 0,
      onProgress: () => { throw new Error('UI callback crashed'); },
    });
    expect(res.sha1).toBe(PAYLOAD_SHA1);
    expect(fs.readFileSync(dest)).toEqual(PAYLOAD);
  });
});
