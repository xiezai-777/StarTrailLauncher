import { describe, expect, it, afterAll, beforeAll } from 'vitest';
import http from 'node:http';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import yazl from 'yazl';
import { downloadFile, sha1File, sha1Buffer, getJson, sanitizeUrlForLog } from '../src/main/http';
import { extractNatives, verifyVersionFiles } from '../src/main/mc/install';
import { initRoots } from '../src/main/paths';
import { writeVersionJson } from '../src/main/mc/version';

const TMP = path.join(process.cwd(), 'tests', '.tmp', 'download-integrity');
fs.rmSync(TMP, { recursive: true, force: true });
const roots = initRoots(path.join(TMP, 'data'));
const PAYLOAD = Buffer.from('startrail-integrity-test-payload-0123456789');
const PAYLOAD_SHA1 = crypto.createHash('sha1').update(PAYLOAD).digest('hex');

let server: http.Server;
let baseUrl = '';
let failOnce = true;

beforeAll(async () => {
  server = http.createServer((req, res) => {
    if (req.url === '/fail-once' && failOnce) {
      failOnce = false;
      res.writeHead(503);
      res.end('temporarily unavailable');
      return;
    }
    if (req.url === '/file' || req.url === '/fail-once') {
      res.writeHead(200, { 'Content-Length': String(PAYLOAD.length) });
      res.end(PAYLOAD);
      return;
    }
    if (req.url === '/json') {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ ok: true }));
      return;
    }
    res.writeHead(404);
    res.end('not found');
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const addr = server.address();
  if (!addr || typeof addr === 'string') throw new Error('无法启动测试服务器');
  baseUrl = `http://127.0.0.1:${addr.port}`;
});

afterAll(async () => {
  await new Promise<void>((resolve) => server.close(() => resolve()));
});

describe('下载完整性与缓存', () => {
  it('SHA-1 校验通过、缓存命中且进度回调触发', async () => {
    const dest = path.join(TMP, 'downloaded.bin');
    const progress: number[] = [];
    const first = await downloadFile({
      url: `${baseUrl}/file`,
      dest,
      expectedSha1: PAYLOAD_SHA1,
      expectedSize: PAYLOAD.length,
      retries: 0,
      onProgress: (done) => progress.push(done),
    });
    expect(first.cached).toBe(false);
    expect(first.sha1).toBe(PAYLOAD_SHA1);
    expect(first.bytes).toBe(PAYLOAD.length);
    expect(progress.at(-1)).toBe(PAYLOAD.length);
    expect(await sha1File(dest)).toBe(PAYLOAD_SHA1);

    const second = await downloadFile({
      url: `${baseUrl}/file`,
      dest,
      expectedSha1: PAYLOAD_SHA1,
      expectedSize: PAYLOAD.length,
      retries: 0,
    });
    expect(second.cached).toBe(true);
  });

  it('SHA-1 不匹配时拒绝并清理 .part 文件', async () => {
    const dest = path.join(TMP, 'corrupt.bin');
    await expect(downloadFile({
      url: `${baseUrl}/file`,
      dest,
      expectedSha1: '0'.repeat(40),
      retries: 0,
    })).rejects.toThrow(/SHA-1/);
    expect(fs.existsSync(dest)).toBe(false);
    expect(fs.existsSync(`${dest}.part`)).toBe(false);
  });

  it('失败后自动重试，取消时中止', async () => {
    const dest = path.join(TMP, 'retry.bin');
    const res = await downloadFile({
      url: `${baseUrl}/fail-once`,
      dest,
      expectedSha1: PAYLOAD_SHA1,
      retries: 2,
    });
    expect(res.bytes).toBe(PAYLOAD.length);
    expect(failOnce).toBe(false);

    const controller = new AbortController();
    controller.abort();
    await expect(downloadFile({
      url: `${baseUrl}/file`,
      dest: path.join(TMP, 'cancelled.bin'),
      signal: controller.signal,
      retries: 0,
    })).rejects.toThrow(/已取消/);
  });

  it('错误提示与日志不泄漏带密钥的查询参数', async () => {
    const safe = sanitizeUrlForLog('https://cdn.example.com/mod.jar?apiKey=SUPER_SECRET_VALUE');
    expect(safe).toBe('https://cdn.example.com/mod.jar');
    expect(safe).not.toContain('SUPER_SECRET_VALUE');
    await expect(getJson(`${baseUrl}/missing`, { context: '测试' })).rejects.toThrow(/HTTP 404/);
  });
});

describe('版本完整性与原生库提取', () => {
  it('提取 Windows .dll 并排除 META-INF 与非 Windows 文件', async () => {
    const jar = path.join(TMP, 'natives.jar');
    const zip = new yazl.ZipFile();
    zip.addBuffer(Buffer.from('dll-content'), 'org/lwjgl/glfw.dll');
    zip.addBuffer(Buffer.from('meta'), 'META-INF/MANIFEST.MF');
    zip.addBuffer(Buffer.from('so'), 'org/lwjgl/libglfw.so');
    zip.addBuffer(Buffer.from('dll2'), 'org/lwjgl/excluded.dll');
    zip.end();
    await new Promise<void>((resolve, reject) => {
      const out = fs.createWriteStream(jar);
      zip.outputStream.pipe(out);
      out.on('finish', resolve);
      out.on('error', reject);
    });
    const target = path.join(TMP, 'natives-out');
    await extractNatives(jar, target, ['excluded']);
    expect(fs.readdirSync(target)).toEqual(['glfw.dll']);
  });

  it('verifyVersionFiles 能检出缺失或损坏的文件', async () => {
    const indexText = JSON.stringify({ objects: {} });
    const indexSha1 = sha1Buffer(Buffer.from(indexText, 'utf8'));
    writeVersionJson(roots, '1.20.1', {
      id: '1.20.1',
      mainClass: 'net.minecraft.client.main.Main',
      assets: '1.20',
      assetIndex: { id: '1.20', sha1: indexSha1, size: indexText.length, url: 'https://example.invalid/idx' },
      downloads: { client: { sha1: PAYLOAD_SHA1, size: PAYLOAD.length, url: 'https://example.invalid/client' } },
      libraries: [],
    });
    const bad = await verifyVersionFiles(roots, '1.20.1');
    expect(bad.ok).toBe(false);
    expect(bad.problems.some((p) => p.includes('客户端 JAR'))).toBe(true);

    const jar = path.join(roots.versions, '1.20.1', '1.20.1.jar');
    fs.mkdirSync(path.dirname(jar), { recursive: true });
    fs.writeFileSync(jar, PAYLOAD);
    fs.writeFileSync(path.join(roots.assetIndexes, '1.20.json'), indexText);
    const good = await verifyVersionFiles(roots, '1.20.1');
    expect(good.ok).toBe(true);

    fs.writeFileSync(jar, Buffer.from('tampered'));
    const tampered = await verifyVersionFiles(roots, '1.20.1');
    expect(tampered.problems.some((p) => p.includes('SHA-1'))).toBe(true);
    fs.writeFileSync(jar, PAYLOAD);
    fs.writeFileSync(path.join(roots.assetIndexes, '1.20.json'), '{}');
    const badIndex = await verifyVersionFiles(roots, '1.20.1');
    expect(badIndex.problems.some((p) => p.includes('资源索引 SHA-1'))).toBe(true);
  });
});

describe('缓存与校验边界', () => {
  it('同大小但哈希不符的缓存文件会被重新下载', async () => {
    const dest = path.join(TMP, 'same-size-corrupt.bin');
    fs.writeFileSync(dest, Buffer.from('X'.repeat(PAYLOAD.length)));
    const res = await downloadFile({
      url: `${baseUrl}/file`,
      dest,
      expectedSha1: PAYLOAD_SHA1,
      expectedSize: PAYLOAD.length,
      retries: 0,
    });
    expect(res.cached).toBe(false);
    expect(res.sha1).toBe(PAYLOAD_SHA1);
    expect(fs.readFileSync(dest)).toEqual(PAYLOAD);
  });

  it('拒绝无效期望 SHA-1 与不允许的主机', async () => {
    await expect(downloadFile({
      url: `${baseUrl}/file`,
      dest: path.join(TMP, 'invalid-hash.bin'),
      expectedSha1: 'not-a-sha1',
      retries: 0,
    })).rejects.toThrow(/SHA-1 格式无效/);

    await expect(downloadFile({
      url: `${baseUrl}/file`,
      dest: path.join(TMP, 'wrong-host.bin'),
      allowedHosts: ['cdn.example.invalid'],
      retries: 0,
    })).rejects.toThrow(/不允许的主机/);
  });
});
