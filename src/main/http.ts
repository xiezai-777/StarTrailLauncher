import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { Transform } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import axios, { type AxiosError, type AxiosRequestConfig, type AxiosResponse } from 'axios';
import { LAUNCHER_NAME, LAUNCHER_VERSION } from '../shared/constants';

export class HttpError extends Error {
  readonly status?: number;
  readonly code?: string;
  constructor(message: string, status?: number, code?: string) {
    super(message);
    this.name = 'HttpError';
    this.status = status;
    this.code = code;
  }
}

/** Never expose query strings (CurseForge download URLs carry apiKey in query). */
export function sanitizeUrlForLog(raw: string): string {
  try {
    const u = new URL(raw);
    return `${u.protocol}//${u.host}${u.pathname}`;
  } catch {
    return '<无效 URL>';
  }
}

function statusHint(status: number): string {
  if (status === 401 || status === 403) return '无权限或 API key 无效/受限，请检查密钥与授权';
  if (status === 404) return '资源不存在或已被移除';
  if (status === 429) return '请求过于频繁，请稍后重试';
  if (status >= 500) return '服务器暂时不可用';
  return '';
}

/** Remove query-string credentials and any known secret values from error text. */
export function redactSecrets(text: string, secrets: Array<string | undefined> = []): string {
  let out = text.replace(
    /((?:[?&]|^|\s)(?:api[_-]?key|key|token|secret|auth|access_token)\s*[=:]\s*)[^&\s"')]+/gi,
    '$1<redacted>',
  );
  for (const secret of secrets) {
    if (secret && secret.length >= 6 && out.includes(secret)) {
      out = out.split(secret).join('<redacted>');
    }
  }
  return out;
}

export function describeHttpError(err: unknown, context = '请求'): HttpError {
  if (err instanceof HttpError) return err;
  if (axios.isAxiosError(err)) {
    const ae = err as AxiosError;
    const status = ae.response?.status;
    const code = ae.code;
    let text = `${context}失败`;
    if (status) {
      const hint = statusHint(status);
      text += `（HTTP ${status}${hint ? `：${hint}` : ''}）`;
    } else if (code === 'ECONNABORTED' || code === 'ETIMEDOUT') {
      text += '（连接超时，请检查网络或代理）';
    } else if (code === 'ECONNRESET' || /aborted|premature close/i.test(ae.message)) {
      text += `（连接中断或响应不完整，地址：${sanitizeUrlForLog(ae.config?.url ?? '')}）`;
    } else if (code) {
      text += `（${code}，地址：${sanitizeUrlForLog(ae.config?.url ?? '')}）`;
    }
    return new HttpError(redactSecrets(text), status, code);
  }
  const raw = err instanceof Error ? err.message : String(err);
  if (/^aborted$|premature close|ECONNRESET/i.test(raw)) {
    return new HttpError(`${context}失败：连接中断或响应不完整`);
  }
  return new HttpError(redactSecrets(`${context}失败：${raw}`));
}

const DEFAULT_HEADERS = {
  'User-Agent': `${LAUNCHER_NAME}/${LAUNCHER_VERSION} (+Minecraft Java Launcher)`,
  Accept: 'application/json, */*;q=0.8',
};

const MAX_REDIRECTS = 5;
const MAX_JSON_BYTES = 64 * 1024 * 1024;
const DEFAULT_MAX_DOWNLOAD_BYTES = 2 * 1024 * 1024 * 1024;

function isRedirectStatus(status: number): boolean {
  return status === 301 || status === 302 || status === 303 || status === 307 || status === 308;
}

function parseRequestUrl(raw: string, context: string): URL {
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    throw new HttpError(`${context}失败：地址无效`);
  }
  if (url.protocol !== 'https:' && url.protocol !== 'http:') {
    throw new HttpError(`${context}失败：不支持的协议 ${url.protocol}`);
  }
  if (url.username || url.password) {
    throw new HttpError(`${context}失败：地址不得包含内嵌凭据`);
  }
  const loopback = url.hostname === 'localhost' || url.hostname === '127.0.0.1' || url.hostname === '::1' || url.hostname === '[::1]';
  if (url.protocol === 'http:' && !loopback) {
    throw new HttpError(`${context}失败：拒绝非 HTTPS 的明文地址（${sanitizeUrlForLog(raw)}）`);
  }
  return url;
}

/**
 * Resolve a redirect without allowing protocol downgrades or credentialed URLs.
 * Custom headers may only be retained on a same-origin, non-downgrading hop.
 */
export function resolveSafeRedirect(
  current: URL,
  location: string,
  context: string,
  allowedHosts?: string[],
): { url: URL; keepCustomHeaders: boolean } {
  let next: URL;
  try {
    next = new URL(location, current);
  } catch {
    throw new HttpError(`${context}失败：重定向地址无效`);
  }
  if (next.protocol !== 'https:' && next.protocol !== 'http:') {
    throw new HttpError(`${context}失败：拒绝重定向到不支持的协议 ${next.protocol}`);
  }
  if (current.protocol === 'https:' && next.protocol !== 'https:') {
    throw new HttpError(`${context}失败：拒绝 HTTPS 降级重定向（目标：${sanitizeUrlForLog(next.toString())}）`);
  }
  if (next.username || next.password) {
    throw new HttpError(`${context}失败：拒绝包含内嵌凭据的重定向地址`);
  }
  const loopback = next.hostname === 'localhost' || next.hostname === '127.0.0.1' || next.hostname === '::1' || next.hostname === '[::1]';
  if (next.protocol === 'http:' && !loopback) {
    throw new HttpError(`${context}失败：拒绝重定向到非 HTTPS 的明文地址（${sanitizeUrlForLog(next.toString())}）`);
  }
  if (allowedHosts && !allowedHosts.some((h) => h.toLowerCase() === next.hostname.toLowerCase())) {
    throw new HttpError(`${context}失败：拒绝重定向到不允许的主机 ${next.hostname}`);
  }
  return {
    url: next,
    keepCustomHeaders: next.origin === current.origin && next.protocol === current.protocol,
  };
}

function composeDeadline(signal: AbortSignal | undefined, timeoutMs: number): AbortSignal {
  const deadline = AbortSignal.timeout(timeoutMs);
  return signal ? AbortSignal.any([signal, deadline]) : deadline;
}

function makeHeaders(custom: Record<string, string>, hasBody: boolean): Record<string, string> {
  const headers: Record<string, string> = { ...DEFAULT_HEADERS, ...custom };
  if (!hasBody) delete headers['content-type'];
  return headers;
}

interface SafeRequestOptions {
  url: string;
  method: 'GET' | 'POST';
  data?: unknown;
  headers?: Record<string, string>;
  signal?: AbortSignal;
  deadlineSignal?: AbortSignal;
  timeout: number;
  context: string;
  responseType: 'json' | 'stream';
  proxy?: boolean;
  maxContentLength?: number;
  allowedHosts?: string[];
}

/** Follow redirects manually so custom auth headers never reach another origin. */
async function openSafeRequest(opts: SafeRequestOptions): Promise<AxiosResponse> {
  let current = parseRequestUrl(opts.url, opts.context);
  if (opts.allowedHosts && !opts.allowedHosts.some((h) => h.toLowerCase() === current.hostname.toLowerCase())) {
    throw new HttpError(`${opts.context}失败：不允许的主机 ${current.hostname}`);
  }
  let method = opts.method;
  let data = opts.data;
  let custom = opts.headers ? { ...opts.headers } : {};
  let headers = makeHeaders(custom, data !== undefined);

  for (let hop = 0; hop <= MAX_REDIRECTS; hop++) {
    if (opts.signal?.aborted) throw new Error('已取消');
    const cfg: AxiosRequestConfig = {
      url: current.toString(),
      method,
      headers,
      data,
      signal: opts.deadlineSignal ?? opts.signal,
      timeout: opts.timeout,
      responseType: opts.responseType,
      // We enforce our own redirect policy and header-stripping rules.
      maxRedirects: 0,
      maxContentLength: opts.maxContentLength,
      // Byte-exact streams: no transparent decompression that would break size/hash checks.
      ...(opts.responseType === 'stream' ? { decompress: false } : {}),
      ...(opts.proxy === false ? { proxy: false } : {}),
      validateStatus: () => true,
    };
    let res: AxiosResponse;
    try {
      res = await axios.request(cfg);
    } catch (err) {
      if (opts.signal?.aborted) throw new Error('已取消');
      throw err;
    }
    if (isRedirectStatus(res.status) && res.headers.location) {
      if (opts.responseType === 'stream') {
        try { (res.data as unknown as { destroy?: () => void } | undefined)?.destroy?.(); } catch { /* ignore */ }
      }
      if (hop === MAX_REDIRECTS) {
        throw new HttpError(`${opts.context}失败：重定向次数过多`, res.status);
      }
      const next = resolveSafeRedirect(current, String(res.headers.location), opts.context, opts.allowedHosts);
      if (!next.keepCustomHeaders) custom = {};
      // 301/302/303 from POST downgrade to GET (RFC 7231), 307/308 keep method & body.
      if ((res.status === 301 || res.status === 302 || res.status === 303) && method !== 'GET') {
        method = 'GET';
        data = undefined;
      }
      current = next.url;
      headers = makeHeaders(custom, data !== undefined);
      continue;
    }
    if (res.status < 200 || res.status >= 300) {
      throw new HttpError(
        `${opts.context}失败（HTTP ${res.status}${statusHint(res.status) ? `：${statusHint(res.status)}` : ''}，地址：${sanitizeUrlForLog(current.toString())}）`,
        res.status,
      );
    }
    return res;
  }
  throw new HttpError(`${opts.context}失败：重定向次数过多`);
}

export async function getJson<T>(
  url: string,
  opts: { headers?: Record<string, string>; signal?: AbortSignal; timeout?: number; context?: string; proxy?: boolean } = {},
): Promise<T> {
  try {
    const res = await openSafeRequest({
      url,
      method: 'GET',
      headers: opts.headers,
      signal: opts.signal,
      deadlineSignal: composeDeadline(opts.signal, opts.timeout ?? 20_000),
      timeout: opts.timeout ?? 20_000,
      context: opts.context ?? '获取数据',
      responseType: 'json',
      proxy: opts.proxy,
      maxContentLength: MAX_JSON_BYTES,
    });
    return res.data as T;
  } catch (err) {
    if (opts.signal?.aborted) throw new Error('已取消');
    if (axios.isCancel(err)) throw new HttpError(`${opts.context ?? '获取数据'}失败：请求超时`);
    throw describeHttpError(err, opts.context ?? '获取数据');
  }
}

export async function postJson<T>(
  url: string,
  body: unknown,
  opts: { headers?: Record<string, string>; signal?: AbortSignal; timeout?: number; context?: string; proxy?: boolean } = {},
): Promise<T> {
  try {
    const res = await openSafeRequest({
      url,
      method: 'POST',
      data: body,
      headers: opts.headers,
      signal: opts.signal,
      deadlineSignal: composeDeadline(opts.signal, opts.timeout ?? 20_000),
      timeout: opts.timeout ?? 20_000,
      context: opts.context ?? '提交数据',
      responseType: 'json',
      proxy: opts.proxy,
      maxContentLength: MAX_JSON_BYTES,
    });
    return res.data as T;
  } catch (err) {
    if (opts.signal?.aborted) throw new Error('已取消');
    if (axios.isCancel(err)) throw new HttpError(`${opts.context ?? '提交数据'}失败：请求超时`);
    throw describeHttpError(err, opts.context ?? '提交数据');
  }
}

export function sha1File(filePath: string): Promise<string> {
  return new Promise((resolve, reject) => {
    const hash = crypto.createHash('sha1');
    const stream = fs.createReadStream(filePath);
    stream.on('data', (chunk) => hash.update(chunk));
    stream.on('error', reject);
    stream.on('end', () => resolve(hash.digest('hex')));
  });
}

export function sha1Buffer(buf: Buffer): string {
  return crypto.createHash('sha1').update(buf).digest('hex');
}

export interface DownloadOptions {
  url: string;
  dest: string;
  expectedSha1?: string;
  expectedSize?: number;
  signal?: AbortSignal;
  onProgress?: (done: number, total: number) => void;
  retries?: number;
  headers?: Record<string, string>;
  context?: string;
  maxBytes?: number;
  timeout?: number;
  allowedHosts?: string[];
}

export interface DownloadResult {
  path: string;
  bytes: number;
  cached: boolean;
  sha1: string;
}

function lstatOrNull(filePath: string): fs.Stats | null {
  try {
    return fs.lstatSync(filePath);
  } catch {
    return null;
  }
}

async function matchesExisting(dest: string, expectedSha1?: string, expectedSize?: number): Promise<boolean> {
  const stat = lstatOrNull(dest);
  // Never trust a symlink at the destination: it may point outside the allowed directory.
  if (!stat || !stat.isFile()) return false;
  if (expectedSize !== undefined && expectedSize >= 0 && stat.size !== expectedSize) return false;
  if (expectedSha1) {
    const actual = await sha1File(dest);
    return actual.toLowerCase() === expectedSha1.toLowerCase();
  }
  return expectedSize === undefined || stat.size > 0;
}

function abortableDelay(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) return reject(new Error('已取消'));
    const timer = setTimeout(() => {
      signal?.removeEventListener('abort', onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(timer);
      reject(new Error('已取消'));
    };
    signal?.addEventListener('abort', onAbort, { once: true });
  });
}

function isNonRetryable(err: unknown): boolean {
  if (err instanceof HttpError && err.status !== undefined && [400, 401, 403, 404, 410].includes(err.status)) return true;
  if (err instanceof Error && /格式无效|超出上限|目标不是普通文件|已取消/.test(err.message)) return true;
  return false;
}

export async function downloadFile(opts: DownloadOptions): Promise<DownloadResult> {
  const { url, dest, signal, onProgress, retries = 2 } = opts;
  const context = opts.context ?? '下载文件';
  const maxBytes = opts.maxBytes ?? DEFAULT_MAX_DOWNLOAD_BYTES;

  let expectedSha1: string | undefined;
  if (opts.expectedSha1 !== undefined) {
    const trimmed = opts.expectedSha1.trim();
    if (!/^[a-fA-F0-9]{40}$/.test(trimmed)) {
      throw new HttpError(`${context}失败：期望 SHA-1 格式无效`);
    }
    expectedSha1 = trimmed.toLowerCase();
  }
  const expectedSize = opts.expectedSize;
  if (expectedSize !== undefined && (!Number.isSafeInteger(expectedSize) || expectedSize < 0)) {
    throw new HttpError(`${context}失败：期望文件大小无效`);
  }
  if (!Number.isSafeInteger(maxBytes) || maxBytes <= 0) {
    throw new HttpError(`${context}失败：下载大小上限无效`);
  }

  if (await matchesExisting(dest, expectedSha1, expectedSize)) {
    try {
      const stat = lstatOrNull(dest);
      if (!stat || !stat.isFile()) throw new Error('cache disappeared');
      const hash = await sha1File(dest);
      onProgress?.(stat.size, stat.size);
      return { path: dest, bytes: stat.size, cached: true, sha1: hash };
    } catch {
      // Destination changed during verification; fall through to a fresh download.
    }
  }

  fs.mkdirSync(path.dirname(dest), { recursive: true });
  // Unique part file created with O_EXCL prevents concurrent downloads and symlink attacks.
  const part = `${dest}.${crypto.randomBytes(6).toString('hex')}.part`;
  const timeoutMs = opts.timeout ?? 120_000;
  const deadline = composeDeadline(signal, timeoutMs);
  let partCreated = false;
  let lastError: unknown;

  for (let attempt = 0; attempt <= retries; attempt++) {
    if (signal?.aborted) throw new Error('已取消');
    try {
      const res = await openSafeRequest({
        url,
        method: 'GET',
        headers: opts.headers,
        signal,
        deadlineSignal: deadline,
        timeout: timeoutMs,
        context,
        responseType: 'stream',
        allowedHosts: opts.allowedHosts,
      });
      const rawLength = Number(res.headers['content-length']);
      const declaredLength = Number.isSafeInteger(rawLength) && rawLength > 0 ? rawLength : 0;
      if (expectedSize !== undefined && expectedSize > 0 && declaredLength > 0 && declaredLength !== expectedSize) {
        throw new HttpError(`${context}校验失败：服务器声明大小不符（期望 ${expectedSize}，实际 ${declaredLength}）`);
      }
      if (declaredLength > maxBytes) {
        throw new HttpError(`${context}失败：文件大小超出上限（${maxBytes} 字节）`);
      }
      if (expectedSize !== undefined && expectedSize > maxBytes) {
        throw new HttpError(`${context}失败：期望文件大小超出上限（${maxBytes} 字节）`);
      }

      const reportedTotal = declaredLength || expectedSize || 0;
      let done = 0;
      const limiter = new Transform({
        transform(chunk: Buffer, _enc, cb) {
          done += chunk.length;
          if (done > maxBytes) {
            return cb(new HttpError(`${context}失败：下载大小超出上限（${maxBytes} 字节）`));
          }
          if (declaredLength > 0 && done > declaredLength) {
            return cb(new HttpError(`${context}校验失败：实际数据超出服务器声明长度`));
          }
          try {
            onProgress?.(Math.min(done, reportedTotal || done), reportedTotal);
          } catch {
            // UI/progress callback failures must never corrupt the download.
          }
          cb(null, chunk);
        },
      });
      const fd = fs.openSync(part, 'wx', 0o600);
      partCreated = true;
      await pipeline(res.data as NodeJS.ReadableStream, limiter, fs.createWriteStream(part, { fd }), { signal: deadline });
      if (signal?.aborted) throw new Error('已取消');
      if (deadline.aborted) throw new HttpError(`${context}失败：下载超时`);

      if (declaredLength > 0 && done !== declaredLength) {
        throw new HttpError(`${context}校验失败：下载不完整（声明 ${declaredLength}，实际 ${done}）`);
      }
      if (expectedSize !== undefined && expectedSize > 0 && done !== expectedSize) {
        throw new HttpError(`${context}校验失败：文件大小不符（期望 ${expectedSize}，实际 ${done}）`);
      }
      const actualSha1 = await sha1File(part);
      if (expectedSha1 && actualSha1 !== expectedSha1) {
        throw new HttpError(`${context}校验失败：SHA-1 不匹配（期望 ${expectedSha1}，实际 ${actualSha1}）`);
      }

      const existing = lstatOrNull(dest);
      if (existing?.isSymbolicLink()) fs.unlinkSync(dest);
      else if (existing && !existing.isFile()) {
        throw new HttpError(`${context}失败：目标不是普通文件`);
      }
      try {
        fs.renameSync(part, dest);
      } catch (err) {
        // Windows cannot rename over an existing file.
        if (existing && process.platform === 'win32' && (err as NodeJS.ErrnoException).code === 'EPERM') {
          fs.unlinkSync(dest);
          fs.renameSync(part, dest);
        } else {
          throw err;
        }
      }
      return { path: dest, bytes: done, cached: false, sha1: actualSha1 };
    } catch (err) {
      if (partCreated) {
        try {
          if (lstatOrNull(part)) fs.unlinkSync(part);
        } catch {
          // ignore cleanup failure
        }
        partCreated = false;
      }
      lastError = err;
      if (signal?.aborted || (err instanceof Error && err.message === '已取消')) {
        throw new Error('已取消');
      }
      if (deadline.aborted) {
        throw new HttpError(`${context}失败：下载超时`);
      }
      if (attempt < retries && !isNonRetryable(err)) {
        try {
          await abortableDelay(400 * Math.pow(2, attempt), deadline);
        } catch {
          if (deadline.aborted) throw new HttpError(`${context}失败：下载超时`);
          throw new Error('已取消');
        }
      } else {
        break;
      }
    }
  }
  throw describeHttpError(lastError, context);
}
